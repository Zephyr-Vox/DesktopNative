//! Desktop ZephyrPass OAuth 2.0 + PKCE session manager and cross-service ticket minter.

use crate::convert::zephyrpass_error_to_app_error;
use client_core::model::{AppError, ZephyrPassProfile, ZephyrPassSessionSummary};
use client_core::runtime::{EventSender, RuntimeEvent};
use client_platform::{SecretStore, StoredZephyrPassSession, open_url};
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
use zephyrvox_sdk::transport::http::HttpTransport;

const ZP_HTTP_TIMEOUT: Duration = Duration::from_secs(15);
const ZP_CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);
const ZP_REFRESH_LEEWAY_MS: i64 = 60_000;

/// Manages persisted desktop ZephyrPass OAuth 2.0 sessions keyed by canonical issuer URL.
pub(crate) struct ZephyrPassManager {
    secrets: Arc<dyn SecretStore>,
    device_id: String,
    http_transport: Option<Arc<dyn HttpTransport>>,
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
                for entry in loaded {
                    let key = normalize_issuer_key(&entry.issuer);
                    if !key.is_empty() {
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
            avatar_url: profile.avatar_url.filter(|s| !s.trim().is_empty()),
            email: (!profile.email.trim().is_empty()).then_some(profile.email),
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
    ) -> Result<sdk::SecretString, AppError> {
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

        match client
            .exchange_ticket(&access_token, audience, server_fp)
            .await
        {
            Ok(ticket) => Ok(ticket.token),
            Err(err) if err.is_token_expired() => {
                let refreshed = self.refresh_session(&key, &client_id).await?;
                let next_access = sdk::AccessToken::new(refreshed.access_token)
                    .map_err(|_| AppError::SessionExpired)?;
                let ticket = client
                    .exchange_ticket(&next_access, audience, server_fp)
                    .await
                    .map_err(|retry_err| self.map_and_handle_error(&key, &retry_err))?;
                Ok(ticket.token)
            }
            Err(err) => Err(self.map_and_handle_error(&key, &err)),
        }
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
                .map(|p| p.avatar_url.clone().filter(|s| !s.trim().is_empty()))
                .unwrap_or(current.avatar_url),
            email: refreshed_profile
                .as_ref()
                .map(|p| (!p.email.trim().is_empty()).then_some(p.email.clone()))
                .unwrap_or(current.email),
        };
        let _ = self.save_session(next.clone());
        Ok(next)
    }

    fn build_client(&self, issuer: &str, client_id: &str) -> Result<ZephyrPassClient, AppError> {
        self.build_client_raw(issuer, client_id)
            .map_err(|err| zephyrpass_error_to_app_error(&err))
    }

    fn build_client_raw(
        &self,
        issuer: &str,
        client_id: &str,
    ) -> Result<ZephyrPassClient, ZephyrPassError> {
        match &self.http_transport {
            Some(transport) => ZephyrPassClient::with_transport(
                issuer,
                client_id,
                Arc::clone(transport),
                Some(self.tokio.clone()),
            ),
            None => {
                ZephyrPassClient::new(issuer, client_id, ZP_HTTP_TIMEOUT, Some(self.tokio.clone()))
            }
        }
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
