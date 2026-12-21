//! Desktop ZephyrPass OAuth 2.0 + PKCE session manager and cross-service ticket minter.

use crate::convert::zephyrpass_error_to_app_error;
use client_core::model::{AppError, ZephyrPassProfile, ZephyrPassSessionSummary};
use client_core::runtime::{EventSender, RuntimeEvent};
use client_platform::{SecretStore, StoredZephyrPassSession, open_url};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex as StdMutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::runtime::Handle as TokioHandle;
use tokio::sync::{Mutex as AsyncMutex, oneshot};
use zephyrvox_sdk as sdk;
use zephyrvox_sdk::pass::{
    DEFAULT_DESKTOP_SCOPES, DESKTOP_SYNC_SCOPES, LoopbackAuthServer, OFFICIAL_DESKTOP_CLIENT_ID,
    PkceChallenge, ZephyrPassClient, ZephyrPassError,
};
use zephyrvox_sdk::transport::http::{HttpTransport, ReqwestTransport};

const ZP_HTTP_TIMEOUT: Duration = Duration::from_secs(15);
const ZP_CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);
const ZP_REFRESH_LEEWAY_MS: i64 = 60_000;

/// Freshly minted ZephyrPass cross-service ticket paired with the exact identity claims embedded
/// inside its payload so callers can record synced state without racing local session updates.
pub(crate) struct MintedTicket {
    /// Signed EdDSA `zephyrpass-ticket+jwt`.
    pub token: sdk::SecretString,
    /// ZephyrPass user ID (`sub`) captured inside the ticket.
    pub user_id: String,
    /// Monotonic ZephyrPass `pver` captured inside the ticket.
    pub profile_version: i64,
}

/// Manages persisted desktop ZephyrPass OAuth 2.0 sessions keyed by canonical issuer URL.
pub(crate) struct ZephyrPassManager {
    secrets: Arc<dyn SecretStore>,
    device_id: String,
    http_transport: Option<Arc<dyn HttpTransport>>,
    lazy_http_transport: StdMutex<Option<Arc<dyn HttpTransport>>>,
    tokio: TokioHandle,
    event_tx: EventSender<RuntimeEvent>,
    sessions: RwLock<BTreeMap<String, StoredZephyrPassSession>>,
    pending_cancels: StdMutex<BTreeMap<String, oneshot::Sender<()>>>,
    refresh_locks: StdMutex<BTreeMap<String, Arc<AsyncMutex<()>>>>,
}

impl ZephyrPassManager {
    /// Loads all persisted ZephyrPass sessions from `secrets` at runtime startup.
    pub fn new(
        secrets: Arc<dyn SecretStore>,
        device_id: String,
        http_transport: Option<Arc<dyn HttpTransport>>,
        tokio: TokioHandle,
        event_tx: EventSender<RuntimeEvent>,
    ) -> Arc<Self> {
        let mut sessions = BTreeMap::new();
        match secrets.load_zephyrpass_sessions() {
            Ok(loaded) => {
                for mut entry in loaded {
                    let key = normalize_issuer_key(&entry.issuer);
                    if !key.is_empty() {
                        entry.issuer = key.clone();
                        sessions.insert(key, entry);
                    }
                }
            }
            Err(err) => {
                tracing::warn!(
                    target: "client_runtime::zephyrpass",
                    %err,
                    "failed to load persisted ZephyrPass sessions"
                );
            }
        }
        Arc::new(Self {
            secrets,
            device_id,
            http_transport,
            lazy_http_transport: StdMutex::new(None),
            tokio,
            event_tx,
            sessions: RwLock::new(sessions),
            pending_cancels: StdMutex::new(BTreeMap::new()),
            refresh_locks: StdMutex::new(BTreeMap::new()),
        })
    }

    /// Returns read-only summaries of all signed-in ZephyrPass sessions sorted by issuer.
    pub fn summaries(&self) -> Vec<ZephyrPassSessionSummary> {
        self.sessions
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(stored_to_summary)
            .collect()
    }

    /// Returns cloned snapshots of all signed-in ZephyrPass sessions sorted by issuer.
    pub fn all_sessions(&self) -> Vec<StoredZephyrPassSession> {
        self.sessions
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect()
    }

    /// Looks up the signed-in ZephyrPass session for `issuer` (canonicalized).
    pub fn session_for(&self, issuer: &str) -> Option<StoredZephyrPassSession> {
        let key = normalize_issuer_key(issuer);
        self.get_session(&key)
    }

    /// Returns the shared pooled WebPKI [`HttpTransport`] (or injected test transport) used for
    /// ZephyrPass API requests and server-independent external media fetches.
    pub fn http_transport(&self) -> Result<Arc<dyn HttpTransport>, AppError> {
        self.resolve_http_transport()
            .map_err(|err| AppError::Internal(err.to_string()))
    }

    /// Cancels any in-flight interactive browser login waiting on `issuer`.
    pub fn cancel_login(&self, issuer: &str) {
        let key = normalize_issuer_key(issuer);
        if let Some(tx) = self
            .pending_cancels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key)
        {
            let _ = tx.send(());
        }
    }

    /// Cancels every in-flight browser login waiter during runtime shutdown.
    pub fn cancel_all_logins(&self) {
        let pending = std::mem::take(
            &mut *self
                .pending_cancels
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        );
        for (_, tx) in pending {
            let _ = tx.send(());
        }
    }

    /// Returns the preferred signed-in ZephyrPass session for desktop cloud sync
    /// (`(issuer, user_id, has_sync_scope)`), prioritizing the official default issuer.
    pub fn primary_sync_account(&self) -> Option<(String, String, bool)> {
        let default_key = normalize_issuer_key(client_core::model::DEFAULT_ZEPHYRPASS_ISSUER);
        let guard = self.sessions.read().unwrap_or_else(|e| e.into_inner());
        let chosen = guard.get(&default_key).or_else(|| guard.values().next())?;
        let has_sync = chosen.scopes.iter().any(|s| s == "sync");
        Some((chosen.issuer.clone(), chosen.user_id.clone(), has_sync))
    }

    /// Removes `"sync"` from the cached scope set for `issuer` when the server reports
    /// `403 insufficient scope`, persisting and emitting an updated session list.
    pub fn mark_sync_scope_revoked(&self, issuer: &str) {
        let key = normalize_issuer_key(issuer);
        let updated = {
            let mut guard = self.sessions.write().unwrap_or_else(|e| e.into_inner());
            let Some(sess) = guard.get_mut(&key) else {
                return;
            };
            let before = sess.scopes.len();
            sess.scopes.retain(|s| s != "sync");
            if sess.scopes.len() == before {
                return;
            }
            sess.clone()
        };
        let _ = self.secrets.save_zephyrpass_session(&updated);
        self.emit_sessions_changed();
    }

    /// Executes an authenticated ZephyrPass `/api/v1/*` closure against `issuer`, proactively
    /// refreshing expired access tokens and retrying once on `401`.
    pub async fn run_authed<T, F, Fut>(&self, issuer: &str, op: F) -> Result<T, ZephyrPassError>
    where
        F: Fn(ZephyrPassClient, sdk::AccessToken) -> Fut,
        Fut: std::future::Future<Output = Result<T, ZephyrPassError>>,
    {
        let key = normalize_issuer_key(issuer);
        let mut session = self
            .get_session(&key)
            .ok_or_else(|| ZephyrPassError::OAuth {
                error: "invalid_grant".to_owned(),
                description: Some("no active ZephyrPass session".to_owned()),
            })?;
        let client_id = session.client_id.clone();

        if now_unix_ms().saturating_add(ZP_REFRESH_LEEWAY_MS) >= session.expires_at_ms {
            session = self.refresh_session_raw(&key, &client_id).await?;
        }

        let client = self.build_client_raw(&key, &client_id)?;
        let access_token = sdk::AccessToken::new(session.access_token.clone()).map_err(|_| {
            ZephyrPassError::OAuth {
                error: "invalid_grant".to_owned(),
                description: Some("stored access token invalid".to_owned()),
            }
        })?;

        match op(client.clone(), access_token).await {
            Ok(val) => Ok(val),
            Err(err) if err.is_token_expired() => {
                let refreshed = self.refresh_session_raw(&key, &client_id).await?;
                let next_access = sdk::AccessToken::new(refreshed.access_token).map_err(|_| {
                    ZephyrPassError::OAuth {
                        error: "invalid_grant".to_owned(),
                        description: Some("refreshed access token invalid".to_owned()),
                    }
                })?;
                op(client, next_access).await
            }
            Err(err) => Err(err),
        }
    }

    /// Executes RFC 7636 PKCE + RFC 8252 §7.3 loopback browser login against `issuer`.
    pub async fn start_login(
        &self,
        issuer: &str,
        client_id: Option<&str>,
        include_sync_scope: bool,
    ) -> Result<ZephyrPassSessionSummary, AppError> {
        let normalized_issuer = normalize_issuer_key(issuer);
        if normalized_issuer.is_empty() {
            return Err(AppError::InvalidInput);
        }
        let effective_client_id = client_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(OFFICIAL_DESKTOP_CLIENT_ID);
        let client = self.build_client(&normalized_issuer, effective_client_id)?;

        let loopback = LoopbackAuthServer::bind()
            .await
            .map_err(|err| zephyrpass_error_to_app_error(&err))?;
        let redirect_uri = loopback.redirect_uri();
        let pkce = PkceChallenge::generate();
        let scopes = if include_sync_scope {
            DESKTOP_SYNC_SCOPES
        } else {
            DEFAULT_DESKTOP_SCOPES
        };
        let authorize_url = client
            .authorize_url(&redirect_uri, scopes, &pkce)
            .map_err(|err| zephyrpass_error_to_app_error(&err))?;

        let (cancel_tx, cancel_rx) = oneshot::channel();
        {
            let mut cancels = self
                .pending_cancels
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(prev) = cancels.insert(normalized_issuer.clone(), cancel_tx) {
                let _ = prev.send(());
            }
        }

        let url_to_open = authorize_url.as_str().to_owned();
        let open_res = tokio::task::spawn_blocking(move || open_url(&url_to_open))
            .await
            .map_err(|err| AppError::ZephyrPassAuthFailed(err.to_string()))
            .and_then(|res| res.map_err(|err| AppError::ZephyrPassAuthFailed(err.to_string())));
        if let Err(err) = open_res {
            self.pending_cancels
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&normalized_issuer);
            return Err(err);
        }

        let code_res = loopback
            .wait_for_code(&pkce.state, ZP_CALLBACK_TIMEOUT, Some(cancel_rx))
            .await;
        self.pending_cancels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&normalized_issuer);

        let code = code_res.map_err(|err| zephyrpass_error_to_app_error(&err))?;
        let tokens = client
            .exchange_authorization_code(
                &code,
                &redirect_uri,
                &pkce.verifier,
                Some(&self.device_id),
                Some(device_display_name()),
            )
            .await
            .map_err(|err| zephyrpass_error_to_app_error(&err))?;

        let profile = client
            .get_profile(&tokens.access_token)
            .await
            .map_err(|err| zephyrpass_error_to_app_error(&err))?;

        let expires_at_ms = now_unix_ms().saturating_add(
            i64::try_from(tokens.expires_in_secs)
                .unwrap_or(900)
                .saturating_mul(1000),
        );
        let scopes: Vec<String> = tokens
            .scope
            .split_whitespace()
            .map(ToOwned::to_owned)
            .collect();

        let stored = StoredZephyrPassSession {
            issuer: normalized_issuer.clone(),
            client_id: effective_client_id.to_owned(),
            access_token: tokens.access_token.as_str().to_owned(),
            refresh_token: tokens.refresh_token.map(|rt| rt.as_str().to_owned()),
            expires_at_ms,
            scopes,
            user_id: profile.id,
            username: profile.username,
            nickname: profile.nickname,
            avatar_url: normalize_opt_string(profile.avatar_url),
            email: (!profile.email.trim().is_empty()).then_some(profile.email),
            profile_version: profile.profile_version,
            avatar_hash: normalize_opt_string(profile.avatar_hash),
        };

        self.save_session(stored.clone())?;
        Ok(stored_to_summary(&stored))
    }

    /// Signs out of the local ZephyrPass session for `issuer` and revokes the token upstream.
    pub async fn logout(&self, issuer: &str) -> Result<(), AppError> {
        let key = normalize_issuer_key(issuer);
        self.cancel_login(&key);
        let removed = {
            let mut map = self.sessions.write().unwrap_or_else(|e| e.into_inner());
            map.remove(&key)
        };
        if let Err(err) = self.secrets.clear_zephyrpass_session(&key) {
            tracing::warn!(
                target: "client_runtime::zephyrpass",
                issuer = %key,
                %err,
                "failed to clear persisted ZephyrPass session"
            );
        }
        self.emit_sessions_changed();

        if let Some(session) = removed
            && let Ok(client) = self.build_client(&session.issuer, &session.client_id)
        {
            let token_to_revoke = session
                .refresh_token
                .as_deref()
                .unwrap_or(session.access_token.as_str());
            if let Err(err) = client.revoke_token(token_to_revoke).await {
                tracing::debug!(
                    target: "client_runtime::zephyrpass",
                    issuer = %key,
                    %err,
                    "best-effort ZephyrPass token revocation failed"
                );
            }
        }
        Ok(())
    }

    /// Mints a short-lived cross-service ticket for `(issuer, audience, optional server_fp)`,
    /// transparently refreshing the ZephyrPass access token under a per-issuer single-flight lock.
    pub async fn mint_ticket(
        &self,
        issuer: &str,
        client_id_hint: Option<&str>,
        audience: &str,
        server_fp: Option<sdk::Fingerprint>,
    ) -> Result<MintedTicket, AppError> {
        let key = normalize_issuer_key(issuer);
        let mut session = self.get_session(&key).ok_or(AppError::SessionExpired)?;
        let client_id = client_id_hint
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(session.client_id.as_str())
            .to_owned();

        if now_unix_ms().saturating_add(ZP_REFRESH_LEEWAY_MS) >= session.expires_at_ms {
            session = self.refresh_session(&key, &client_id).await?;
        }

        let client = self.build_client(&key, &client_id)?;
        let access_token = sdk::AccessToken::new(session.access_token.clone())
            .map_err(|_| AppError::SessionExpired)?;

        let raw_token = match client
            .exchange_ticket(&access_token, audience, server_fp)
            .await
        {
            Ok(ticket) => ticket.token,
            Err(err) if err.is_token_expired() => {
                let refreshed = self.refresh_session(&key, &client_id).await?;
                let next_access = sdk::AccessToken::new(refreshed.access_token)
                    .map_err(|_| AppError::SessionExpired)?;
                client
                    .exchange_ticket(&next_access, audience, server_fp)
                    .await
                    .map_err(|retry_err| self.map_and_handle_error(&key, &retry_err))?
                    .token
            }
            Err(err) => return Err(self.map_and_handle_error(&key, &err)),
        };

        let (user_id, profile_version) =
            self.apply_ticket_profile_snapshot(&key, raw_token.as_str(), &session);
        Ok(MintedTicket {
            token: raw_token,
            user_id,
            profile_version,
        })
    }

    /// Fetches the latest ZephyrPass profile (`GET /api/v1/me`) for `issuer`, persisting and
    /// broadcasting [`RuntimeEvent::ZephyrPassSessionsChanged`] only when fields changed.
    ///
    /// Returns `(latest_session, public_profile_changed)` where `public_profile_changed` is `true`
    /// only when community-visible fields (`username`, `nickname`, `avatar_*`, `profile_version`)
    /// changed (excluding email-only changes).
    pub async fn refresh_profile(
        &self,
        issuer: &str,
    ) -> Result<(StoredZephyrPassSession, bool), AppError> {
        let key = normalize_issuer_key(issuer);
        let profile = self
            .run_authed(&key, |client, token| async move {
                client.get_profile(&token).await
            })
            .await
            .map_err(|err| self.map_and_handle_error(&key, &err))?;

        let next_avatar_url = normalize_opt_string(profile.avatar_url);
        let next_avatar_hash = normalize_opt_string(profile.avatar_hash);
        let next_email = (!profile.email.trim().is_empty()).then_some(profile.email);

        let (updated, persisted_changed, public_changed) = {
            let mut guard = self.sessions.write().unwrap_or_else(|e| e.into_inner());
            let Some(sess) = guard.get_mut(&key) else {
                return Err(AppError::SessionExpired);
            };
            // Reject responses from a different account (e.g. logout A -> login B while in flight).
            if !profile.id.trim().is_empty()
                && !sess.user_id.is_empty()
                && profile.id != sess.user_id
            {
                return Ok((sess.clone(), false));
            }
            // Ignore stale or unversioned profile revisions that would downgrade local state.
            if profile.profile_version < sess.profile_version {
                return Ok((sess.clone(), false));
            }
            let mut public_changed = false;
            let mut persisted_changed = false;
            if sess.user_id.is_empty() && !profile.id.trim().is_empty() {
                sess.user_id = profile.id;
                persisted_changed = true;
            }
            if !profile.username.trim().is_empty() && sess.username != profile.username {
                sess.username = profile.username;
                public_changed = true;
            }
            if sess.nickname != profile.nickname {
                sess.nickname = profile.nickname;
                public_changed = true;
            }
            if sess.avatar_url != next_avatar_url {
                sess.avatar_url = next_avatar_url;
                public_changed = true;
            }
            if sess.avatar_hash != next_avatar_hash {
                sess.avatar_hash = next_avatar_hash;
                public_changed = true;
            }
            if profile.profile_version > sess.profile_version {
                sess.profile_version = profile.profile_version;
                public_changed = true;
            }
            if sess.email != next_email {
                sess.email = next_email;
                persisted_changed = true;
            }
            (
                sess.clone(),
                persisted_changed || public_changed,
                public_changed,
            )
        };

        if persisted_changed {
            if let Err(err) = self.secrets.save_zephyrpass_session(&updated) {
                tracing::warn!(
                    target: "client_runtime::zephyrpass",
                    issuer = %key,
                    %err,
                    "failed to persist refreshed ZephyrPass profile"
                );
            }
            self.emit_sessions_changed();
        }
        Ok((updated, public_changed))
    }

    // Updates the cached local profile from a freshly minted `zephyrpass-ticket+jwt` payload
    // without an extra `/api/v1/me` HTTP round trip, returning the `(sub, pver)` embedded in the
    // ticket (falling back to `fallback_session` if the payload could not be decoded).
    fn apply_ticket_profile_snapshot(
        &self,
        issuer_key: &str,
        raw_ticket: &str,
        fallback_session: &StoredZephyrPassSession,
    ) -> (String, i64) {
        let Some(claims) = decode_ticket_profile_payload(raw_ticket) else {
            return (
                fallback_session.user_id.clone(),
                fallback_session.profile_version,
            );
        };
        let ticket_sub = claims
            .sub
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(fallback_session.user_id.as_str())
            .to_owned();
        let ticket_pver = claims.pver;
        let next_avatar_url = normalize_opt_string(claims.profile.avatar_url);
        let next_avatar_hash = normalize_opt_string(claims.profile.avatar_hash);

        let updated = {
            let mut guard = self.sessions.write().unwrap_or_else(|e| e.into_inner());
            let Some(sess) = guard.get_mut(issuer_key) else {
                return (ticket_sub, ticket_pver);
            };
            if let Some(sub) = claims.sub.as_deref()
                && !sub.is_empty()
                && !sess.user_id.is_empty()
                && sub != sess.user_id
            {
                return (ticket_sub, ticket_pver);
            }
            if claims.pver < sess.profile_version {
                return (ticket_sub, ticket_pver);
            }
            let mut changed = false;
            if claims.pver > sess.profile_version {
                sess.profile_version = claims.pver;
                changed = true;
            }
            if !claims.profile.username.trim().is_empty()
                && sess.username != claims.profile.username
            {
                sess.username = claims.profile.username;
                changed = true;
            }
            if sess.nickname != claims.profile.nickname {
                sess.nickname = claims.profile.nickname;
                changed = true;
            }
            if sess.avatar_url != next_avatar_url {
                sess.avatar_url = next_avatar_url;
                changed = true;
            }
            if sess.avatar_hash != next_avatar_hash {
                sess.avatar_hash = next_avatar_hash;
                changed = true;
            }
            if !changed {
                return (ticket_sub, ticket_pver);
            }
            sess.clone()
        };

        if let Err(err) = self.secrets.save_zephyrpass_session(&updated) {
            tracing::warn!(
                target: "client_runtime::zephyrpass",
                issuer = %issuer_key,
                %err,
                "failed to persist ticket-derived ZephyrPass profile"
            );
        }
        self.emit_sessions_changed();
        (ticket_sub, ticket_pver)
    }

    async fn refresh_session(
        &self,
        issuer: &str,
        client_id: &str,
    ) -> Result<StoredZephyrPassSession, AppError> {
        self.refresh_session_raw(issuer, client_id)
            .await
            .map_err(|err| self.map_and_handle_error(issuer, &err))
    }

    async fn refresh_session_raw(
        &self,
        issuer: &str,
        client_id: &str,
    ) -> Result<StoredZephyrPassSession, ZephyrPassError> {
        let lock = self.refresh_lock_for(issuer);
        let _guard = lock.lock().await;

        let current = self
            .get_session(issuer)
            .ok_or_else(|| ZephyrPassError::OAuth {
                error: "invalid_grant".to_owned(),
                description: Some("session missing".to_owned()),
            })?;
        if now_unix_ms().saturating_add(ZP_REFRESH_LEEWAY_MS) < current.expires_at_ms {
            return Ok(current);
        }

        let Some(raw_refresh) = current.refresh_token.clone() else {
            self.clear_session(issuer);
            return Err(ZephyrPassError::OAuth {
                error: "invalid_grant".to_owned(),
                description: Some("missing refresh token".to_owned()),
            });
        };
        let refresh_token = sdk::RefreshToken::new(raw_refresh).map_err(|_| {
            self.clear_session(issuer);
            ZephyrPassError::OAuth {
                error: "invalid_grant".to_owned(),
                description: Some("invalid refresh token".to_owned()),
            }
        })?;

        let client = self.build_client_raw(issuer, client_id)?;
        let tokens = match client.refresh_tokens(&refresh_token).await {
            Ok(tokens) => tokens,
            Err(err) => {
                if err.is_invalid_grant() {
                    self.clear_session(issuer);
                }
                return Err(err);
            }
        };

        let refreshed_profile = client.get_profile(&tokens.access_token).await.ok();
        let expires_at_ms = now_unix_ms().saturating_add(
            i64::try_from(tokens.expires_in_secs)
                .unwrap_or(900)
                .saturating_mul(1000),
        );
        let scopes: Vec<String> = if tokens.scope.trim().is_empty() {
            current.scopes.clone()
        } else {
            tokens
                .scope
                .split_whitespace()
                .map(ToOwned::to_owned)
                .collect()
        };

        let next = StoredZephyrPassSession {
            issuer: issuer.to_owned(),
            client_id: client_id.to_owned(),
            access_token: tokens.access_token.as_str().to_owned(),
            refresh_token: tokens
                .refresh_token
                .map(|rt| rt.as_str().to_owned())
                .or(current.refresh_token),
            expires_at_ms,
            scopes,
            user_id: refreshed_profile
                .as_ref()
                .map(|p| p.id.clone())
                .unwrap_or(current.user_id),
            username: refreshed_profile
                .as_ref()
                .map(|p| p.username.clone())
                .unwrap_or(current.username),
            nickname: refreshed_profile
                .as_ref()
                .map(|p| p.nickname.clone())
                .unwrap_or(current.nickname),
            avatar_url: refreshed_profile
                .as_ref()
                .map(|p| normalize_opt_string(p.avatar_url.clone()))
                .unwrap_or(current.avatar_url),
            email: refreshed_profile
                .as_ref()
                .map(|p| (!p.email.trim().is_empty()).then_some(p.email.clone()))
                .unwrap_or(current.email),
            profile_version: refreshed_profile
                .as_ref()
                .map(|p| p.profile_version)
                .unwrap_or(current.profile_version),
            avatar_hash: refreshed_profile
                .as_ref()
                .map(|p| normalize_opt_string(p.avatar_hash.clone()))
                .unwrap_or(current.avatar_hash),
        };
        let _ = self.save_session(next.clone());
        Ok(next)
    }

    fn build_client(&self, issuer: &str, client_id: &str) -> Result<ZephyrPassClient, AppError> {
        self.build_client_raw(issuer, client_id)
            .map_err(|err| zephyrpass_error_to_app_error(&err))
    }

    fn resolve_http_transport(&self) -> Result<Arc<dyn HttpTransport>, ZephyrPassError> {
        if let Some(transport) = &self.http_transport {
            return Ok(Arc::clone(transport));
        }
        let mut guard = self
            .lazy_http_transport
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.as_ref() {
            return Ok(Arc::clone(existing));
        }
        let built: Arc<dyn HttpTransport> = Arc::new(ReqwestTransport::webpki(ZP_HTTP_TIMEOUT)?);
        *guard = Some(Arc::clone(&built));
        Ok(built)
    }

    fn build_client_raw(
        &self,
        issuer: &str,
        client_id: &str,
    ) -> Result<ZephyrPassClient, ZephyrPassError> {
        let transport = self.resolve_http_transport()?;
        ZephyrPassClient::with_transport(issuer, client_id, transport, Some(self.tokio.clone()))
    }

    pub(crate) fn map_and_handle_error(&self, issuer: &str, err: &ZephyrPassError) -> AppError {
        if err.is_invalid_grant() {
            self.clear_session(issuer);
            return AppError::SessionExpired;
        }
        zephyrpass_error_to_app_error(err)
    }

    fn get_session(&self, issuer: &str) -> Option<StoredZephyrPassSession> {
        self.sessions
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(issuer)
            .cloned()
    }

    fn save_session(&self, session: StoredZephyrPassSession) -> Result<(), AppError> {
        self.secrets
            .save_zephyrpass_session(&session)
            .map_err(|err| AppError::Internal(err.to_string()))?;
        self.sessions
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(session.issuer.clone(), session);
        self.emit_sessions_changed();
        Ok(())
    }

    fn clear_session(&self, issuer: &str) {
        self.sessions
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(issuer);
        let _ = self.secrets.clear_zephyrpass_session(issuer);
        self.emit_sessions_changed();
    }

    fn refresh_lock_for(&self, issuer: &str) -> Arc<AsyncMutex<()>> {
        let mut guard = self.refresh_locks.lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(
            guard
                .entry(issuer.to_owned())
                .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
        )
    }

    fn emit_sessions_changed(&self) {
        self.event_tx
            .send(RuntimeEvent::ZephyrPassSessionsChanged(self.summaries()));
    }
}

fn stored_to_summary(stored: &StoredZephyrPassSession) -> ZephyrPassSessionSummary {
    let has_services_scope = stored.scopes.iter().any(|s| s == "services");
    let has_sync_scope = stored.scopes.iter().any(|s| s == "sync");
    ZephyrPassSessionSummary {
        issuer: stored.issuer.clone(),
        profile: ZephyrPassProfile {
            user_id: stored.user_id.clone(),
            username: stored.username.clone(),
            nickname: stored.nickname.clone(),
            avatar_url: stored.avatar_url.clone(),
            email: stored.email.clone(),
        },
        scopes: stored.scopes.clone(),
        has_services_scope,
        has_sync_scope,
    }
}

pub(crate) fn normalize_issuer_key(issuer: &str) -> String {
    issuer.trim().trim_end_matches('/').to_owned()
}

fn normalize_opt_string(value: Option<String>) -> Option<String> {
    value.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

#[derive(Debug, Deserialize)]
struct TicketProfilePayload {
    #[serde(default)]
    sub: Option<String>,
    #[serde(default)]
    pver: i64,
    profile: TicketProfileClaim,
}

#[derive(Debug, Deserialize)]
struct TicketProfileClaim {
    #[serde(default)]
    username: String,
    #[serde(default)]
    nickname: String,
    #[serde(default)]
    avatar_url: Option<String>,
    #[serde(default)]
    avatar_hash: Option<String>,
}

fn decode_ticket_profile_payload(raw_jwt: &str) -> Option<TicketProfilePayload> {
    let mut parts = raw_jwt.split('.');
    let _header = parts.next()?;
    let payload_b64 = parts.next()?;
    let _sig = parts.next()?;
    if parts.next().is_some() || payload_b64.is_empty() {
        return None;
    }
    let decoded = decode_base64url(payload_b64)?;
    serde_json::from_slice(&decoded).ok()
}

// Decodes RFC 4648 URL-safe base64 (with or without `=` padding) for local JWT payload inspection.
fn decode_base64url(input: &str) -> Option<Vec<u8>> {
    let bytes = input.trim_end_matches('=').as_bytes();
    let mut out = Vec::with_capacity((bytes.len() * 3) / 4);
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;
    for &b in bytes {
        let val = match b {
            b'A'..=b'Z' => (b - b'A') as u32,
            b'a'..=b'z' => (b - b'a' + 26) as u32,
            b'0'..=b'9' => (b - b'0' + 52) as u32,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        };
        buf = (buf << 6) | val;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    if bits > 0 && (buf & ((1 << bits) - 1)) != 0 {
        return None;
    }
    Some(out)
}

fn device_display_name() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "ZephyrVox Desktop (Windows)"
    }
    #[cfg(target_os = "macos")]
    {
        "ZephyrVox Desktop (macOS)"
    }
    #[cfg(target_os = "linux")]
    {
        "ZephyrVox Desktop (Linux)"
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        "ZephyrVox Desktop"
    }
}

fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use client_core::runtime::event_channel;
    use client_platform::MemorySecretStore;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use zephyrvox_sdk::transport::http::{
        BoxFuture, HttpError, HttpMethod, HttpRequest, HttpResponse,
    };

    fn encode_base64url(input: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::with_capacity((input.len() * 4).div_ceil(3));
        let mut i = 0;
        while i < input.len() {
            let b0 = input[i];
            let b1 = *input.get(i + 1).unwrap_or(&0);
            let b2 = *input.get(i + 2).unwrap_or(&0);
            let triple = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);
            out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
            if i + 1 < input.len() {
                out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
            }
            if i + 2 < input.len() {
                out.push(TABLE[(triple & 0x3f) as usize] as char);
            }
            i += 3;
        }
        out
    }

    fn fake_ticket(payload: serde_json::Value) -> String {
        let header = encode_base64url(br#"{"alg":"EdDSA","typ":"zephyrpass-ticket+jwt"}"#);
        let body = encode_base64url(&serde_json::to_vec(&payload).unwrap());
        format!("{header}.{body}.fakesig")
    }

    #[test]
    fn decode_ticket_profile_payload_extracts_claims() {
        let jwt = fake_ticket(serde_json::json!({
            "sub": "usr_42",
            "ver": 1,
            "pver": 7,
            "profile": {
                "username": "alice",
                "nickname": "Alice ✨",
                "avatar_url": "https://cdn.zephyrvox.top/a7.webp",
                "avatar_hash": "abcdef012345"
            }
        }));
        let parsed = decode_ticket_profile_payload(&jwt).expect("valid ticket payload");
        assert_eq!(parsed.sub.as_deref(), Some("usr_42"));
        assert_eq!(parsed.pver, 7);
        assert_eq!(parsed.profile.username, "alice");
        assert_eq!(parsed.profile.nickname, "Alice ✨");
        assert_eq!(
            parsed.profile.avatar_url.as_deref(),
            Some("https://cdn.zephyrvox.top/a7.webp")
        );
        assert_eq!(parsed.profile.avatar_hash.as_deref(), Some("abcdef012345"));
    }

    struct MockZpTransport {
        me_payload: StdMutex<serde_json::Value>,
        ticket_payload: StdMutex<serde_json::Value>,
        me_calls: AtomicUsize,
    }

    impl HttpTransport for MockZpTransport {
        fn send(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, HttpError>> {
            let path = req.url.path().to_owned();
            if path == "/api/v1/me" && req.method == HttpMethod::Get {
                self.me_calls.fetch_add(1, Ordering::Relaxed);
                let data = self
                    .me_payload
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                let body = serde_json::json!({ "code": "ok", "data": data });
                let bytes = bytes::Bytes::from(serde_json::to_vec(&body).unwrap());
                return Box::pin(async move {
                    Ok(HttpResponse {
                        status: 200,
                        headers: vec![],
                        body: bytes,
                    })
                });
            }
            if path == "/api/v1/tokens/exchange" && req.method == HttpMethod::Post {
                let payload = self
                    .ticket_payload
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                let jwt = fake_ticket(payload);
                let body = serde_json::json!({
                    "code": "ok",
                    "data": {
                        "token": jwt,
                        "audience": "srv-inst-1",
                        "expires_in_ms": 60_000,
                        "expires_at": now_unix_ms() + 60_000,
                        "server_time": now_unix_ms(),
                    }
                });
                let bytes = bytes::Bytes::from(serde_json::to_vec(&body).unwrap());
                return Box::pin(async move {
                    Ok(HttpResponse {
                        status: 200,
                        headers: vec![],
                        body: bytes,
                    })
                });
            }
            Box::pin(async move { Err(HttpError::Transport(format!("unexpected {path}"))) })
        }
    }

    fn seed_session(store: &MemorySecretStore) {
        store
            .save_zephyrpass_session(&StoredZephyrPassSession {
                issuer: "https://pass.zephyrvox.top".to_owned(),
                client_id: "zephyrvox-desktop".to_owned(),
                access_token: "at-valid".to_owned(),
                refresh_token: Some("rt-valid".to_owned()),
                expires_at_ms: now_unix_ms() + 600_000,
                scopes: vec!["openid".into(), "profile".into(), "services".into()],
                user_id: "usr_42".to_owned(),
                username: "alice".to_owned(),
                nickname: "Alice Old".to_owned(),
                avatar_url: None,
                email: None,
                profile_version: 1,
                avatar_hash: None,
            })
            .unwrap();
    }

    #[tokio::test]
    async fn refresh_profile_and_mint_ticket_keep_local_cache_fresh() {
        let store = Arc::new(MemorySecretStore::new());
        seed_session(&store);
        let transport = Arc::new(MockZpTransport {
            me_payload: StdMutex::new(serde_json::json!({
                "id": "usr_42",
                "username": "alice",
                "nickname": "Alice New",
                "email": "",
                "avatar_url": "https://cdn.zephyrvox.top/v2.webp",
                "avatar_hash": "hashv2",
                "profile_version": 2,
            })),
            ticket_payload: StdMutex::new(serde_json::json!({
                "sub": "usr_42",
                "ver": 1,
                "pver": 3,
                "profile": {
                    "username": "alice",
                    "nickname": "Alice Ticket",
                    "avatar_url": "https://cdn.zephyrvox.top/v3.webp",
                    "avatar_hash": "hashv3",
                }
            })),
            me_calls: AtomicUsize::new(0),
        });
        let (tx, mut rx) = event_channel::<RuntimeEvent>();
        let mgr = ZephyrPassManager::new(
            store,
            "dev-1".to_owned(),
            Some(transport.clone()),
            tokio::runtime::Handle::current(),
            tx,
        );

        let (updated, changed) = mgr
            .refresh_profile("https://pass.zephyrvox.top")
            .await
            .expect("refresh profile");
        assert!(changed);
        assert_eq!(updated.profile_version, 2);
        assert_eq!(updated.nickname, "Alice New");
        assert_eq!(updated.avatar_hash.as_deref(), Some("hashv2"));
        assert!(matches!(
            rx.recv().await,
            Some(RuntimeEvent::ZephyrPassSessionsChanged(_))
        ));

        // Second refresh with identical profile returns changed == false and emits no duplicate event.
        let (_, changed_again) = mgr
            .refresh_profile("https://pass.zephyrvox.top")
            .await
            .expect("second refresh");
        assert!(!changed_again);
        assert_eq!(transport.me_calls.load(Ordering::Relaxed), 2);

        // Minting a ticket with pver 3 updates the cached profile immediately without calling /api/v1/me.
        let minted = mgr
            .mint_ticket("https://pass.zephyrvox.top", None, "srv-inst-1", None)
            .await
            .expect("mint ticket");
        assert_eq!(minted.user_id, "usr_42");
        assert_eq!(minted.profile_version, 3);
        assert_eq!(transport.me_calls.load(Ordering::Relaxed), 2);
        let after_ticket = mgr
            .session_for("https://pass.zephyrvox.top")
            .expect("session exists");
        assert_eq!(after_ticket.profile_version, 3);
        assert_eq!(after_ticket.nickname, "Alice Ticket");
        assert_eq!(after_ticket.avatar_hash.as_deref(), Some("hashv3"));
        assert!(matches!(
            rx.recv().await,
            Some(RuntimeEvent::ZephyrPassSessionsChanged(_))
        ));

        // Stale pver 0 response or mismatched user_id response must never downgrade/corrupt session.
        *transport.me_payload.lock().unwrap() = serde_json::json!({
            "id": "usr_other",
            "username": "mallory",
            "nickname": "Mallory",
            "email": "m@example.com",
            "profile_version": 99,
        });
        let (unchanged, pub_changed) = mgr
            .refresh_profile("https://pass.zephyrvox.top")
            .await
            .expect("mismatched sub ignored");
        assert!(!pub_changed);
        assert_eq!(unchanged.user_id, "usr_42");
        assert_eq!(unchanged.nickname, "Alice Ticket");

        *transport.me_payload.lock().unwrap() = serde_json::json!({
            "id": "usr_42",
            "username": "alice",
            "nickname": "Stale Zero",
            "email": "",
            "profile_version": 0,
        });
        let (unchanged, pub_changed) = mgr
            .refresh_profile("https://pass.zephyrvox.top")
            .await
            .expect("zero pver ignored");
        assert!(!pub_changed);
        assert_eq!(unchanged.profile_version, 3);
        assert_eq!(unchanged.nickname, "Alice Ticket");

        // Email-only update persists and emits session change without reporting public profile change.
        *transport.me_payload.lock().unwrap() = serde_json::json!({
            "id": "usr_42",
            "username": "alice",
            "nickname": "Alice Ticket",
            "email": "alice@example.com",
            "avatar_url": "https://cdn.zephyrvox.top/v3.webp",
            "avatar_hash": "hashv3",
            "profile_version": 3,
        });
        let (with_email, pub_changed) = mgr
            .refresh_profile("https://pass.zephyrvox.top")
            .await
            .expect("email update");
        assert!(!pub_changed);
        assert_eq!(with_email.email.as_deref(), Some("alice@example.com"));
        assert!(matches!(
            rx.recv().await,
            Some(RuntimeEvent::ZephyrPassSessionsChanged(_))
        ));
    }
}
