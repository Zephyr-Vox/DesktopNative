//! Single-flight ZephyrPass cloud-sync coordinator for portable desktop settings
//! (`desktop.settings`) and the saved community server list (`desktop.servers`).

use crate::persistence::{generate_server_id, write_bytes_atomic};
use crate::server_actor::{RuntimeShared, ServerSlot, ServerSlotState, VOICE_LEAVE_TIMEOUT};
use crate::zephyrpass::normalize_issuer_key;
use client_core::model::{
    AppError, CloudSyncPhase, CloudSyncStatus, SYNC_NAMESPACE_SERVERS, SYNC_NAMESPACE_SETTINGS,
    SYNC_SCHEMA_VERSION_SERVERS, SYNC_SCHEMA_VERSION_SETTINGS, ServerCard, ServerConnectionState,
    SyncedServerEntry, SyncedServersPayload, SyncedSettingsPayload, VoiceStats,
    merge_synced_servers, server_sync_key,
};
use client_core::runtime::RuntimeEvent;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{Mutex as AsyncMutex, Notify};
use zephyrvox_sdk::pass::{PutSyncDocumentRequest, SyncGetResult, SyncPutResult, ZephyrPassError};

const MAX_CONFLICT_RETRIES: usize = 2;
const CLIENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Machine-local synchronization cursor persisted to `data_dir/sync_state.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct PersistedSyncCursor {
    issuer: String,
    user_id: String,
    settings_revision: i64,
    settings_etag: Option<String>,
    settings_fingerprint: Option<String>,
    servers_revision: i64,
    servers_etag: Option<String>,
    servers_base_keys: BTreeSet<String>,
    servers_fingerprint: Option<String>,
    last_synced_at_ms: Option<i64>,
}

/// Coordinates debounced automatic sync, manual sync, conflict retries, and cloud data clearing.
pub(crate) struct CloudSyncController {
    state_path: Option<PathBuf>,
    cursor: StdMutex<PersistedSyncCursor>,
    status: StdMutex<CloudSyncStatus>,
    sync_lock: AsyncMutex<()>,
    debounce_gen: AtomicU64,
}

impl CloudSyncController {
    /// Loads persisted cursor metadata from `state_path` (if present) and constructs the controller.
    pub fn load(state_path: Option<PathBuf>) -> Arc<Self> {
        let cursor = state_path
            .as_deref()
            .and_then(load_cursor)
            .unwrap_or_default();
        let initial_status = CloudSyncStatus {
            phase: CloudSyncPhase::Idle,
            last_synced_at_ms: cursor.last_synced_at_ms,
            settings_revision: cursor.settings_revision,
            servers_revision: cursor.servers_revision,
        };
        Arc::new(Self {
            state_path,
            cursor: StdMutex::new(cursor),
            status: StdMutex::new(initial_status),
            sync_lock: AsyncMutex::new(()),
            debounce_gen: AtomicU64::new(0),
        })
    }

    /// Returns the latest cached [`CloudSyncStatus`] snapshot for instant UI rendering.
    pub fn status(&self) -> CloudSyncStatus {
        self.status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Schedules a coalesced background sync after `delay` when cloud sync is enabled.
    pub fn schedule_debounced(self: &Arc<Self>, shared: &Arc<RuntimeShared>, delay: Duration) {
        if shared.is_shutdown() {
            return;
        }
        let prefs = shared.settings.snapshot().cloud_sync;
        if !prefs.enabled || (!prefs.sync_settings && !prefs.sync_servers) {
            return;
        }
        let Some((_, _, has_sync)) = shared.zephyrpass.primary_sync_account() else {
            return;
        };
        if !has_sync {
            return;
        }

        let generation = self.debounce_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let controller = Arc::clone(self);
        let tokio = shared.tokio.clone();
        let shared = Arc::clone(shared);
        tokio.spawn(async move {
            tokio::time::sleep(delay).await;
            if shared.is_shutdown() || controller.debounce_gen.load(Ordering::SeqCst) != generation
            {
                return;
            }
            if !shared.settings.snapshot().cloud_sync.enabled {
                return;
            }
            if let Err(err) = controller.sync_now(&shared, false).await {
                tracing::debug!(
                    target: "client_runtime::cloud_sync",
                    %err,
                    "background cloud sync finished without updating"
                );
            }
        });
    }

    /// Resets the local cursor when the synced ZephyrPass account signs out.
    pub fn on_session_signed_out(&self, issuer: &str, shared: &RuntimeShared) {
        let key = normalize_issuer_key(issuer);
        let mut cursor = self.cursor.lock().unwrap_or_else(|e| e.into_inner());
        if normalize_issuer_key(&cursor.issuer) == key {
            *cursor = PersistedSyncCursor::default();
            drop(cursor);
            self.persist_cursor();
            self.set_status(CloudSyncStatus::default(), shared);
        }
    }

    /// Clears the local sync cursor and updates status when cloud sync is toggled off.
    pub fn on_sync_disabled(&self, shared: &RuntimeShared) {
        self.debounce_gen.fetch_add(1, Ordering::SeqCst);
        let current = self.status();
        self.set_status(
            CloudSyncStatus {
                phase: CloudSyncPhase::Idle,
                ..current
            },
            shared,
        );
    }

    /// Executes one full pull/merge/push synchronization cycle across enabled namespaces.
    pub async fn sync_now(
        &self,
        shared: &Arc<RuntimeShared>,
        explicit: bool,
    ) -> Result<CloudSyncStatus, AppError> {
        let _guard = self.sync_lock.lock().await;

        let prefs = shared.settings.snapshot().cloud_sync;
        if !explicit && !prefs.enabled {
            return Ok(self.status());
        }

        let Some((issuer, user_id, has_sync_scope)) = shared.zephyrpass.primary_sync_account()
        else {
            let next = CloudSyncStatus::default();
            self.set_status(next, shared);
            return Err(AppError::SessionExpired);
        };

        if !has_sync_scope {
            let mut next = self.status();
            next.phase = CloudSyncPhase::ScopeRequired;
            self.set_status(next, shared);
            return Err(AppError::ZephyrPassSyncInsufficientScope);
        }

        // Reset local baseline whenever the signed-in ZephyrPass account changes so we never
        // apply one user's deletion tombstones to another account.
        {
            let mut cursor = self.cursor.lock().unwrap_or_else(|e| e.into_inner());
            if cursor.issuer != issuer || cursor.user_id != user_id {
                *cursor = PersistedSyncCursor {
                    issuer: issuer.clone(),
                    user_id: user_id.clone(),
                    ..PersistedSyncCursor::default()
                };
            }
        }

        let mut working = self.status();
        working.phase = CloudSyncPhase::Syncing;
        self.set_status(working, shared);

        let sync_res = async {
            if prefs.sync_settings {
                self.sync_settings_namespace(shared, &issuer).await?;
            }
            if prefs.sync_servers {
                self.sync_servers_namespace(shared, &issuer).await?;
            }
            Ok::<(), SyncStepError>(())
        }
        .await;

        match sync_res {
            Ok(()) => {
                let now = now_unix_ms();
                let (settings_rev, servers_rev) = {
                    let mut cursor = self.cursor.lock().unwrap_or_else(|e| e.into_inner());
                    cursor.last_synced_at_ms = Some(now);
                    (cursor.settings_revision, cursor.servers_revision)
                };
                self.persist_cursor();
                let next = CloudSyncStatus {
                    phase: CloudSyncPhase::Synced,
                    last_synced_at_ms: Some(now),
                    settings_revision: settings_rev,
                    servers_revision: servers_rev,
                };
                self.set_status(next.clone(), shared);
                Ok(next)
            }
            Err(SyncStepError::ScopeRequired) => {
                shared.zephyrpass.mark_sync_scope_revoked(&issuer);
                let mut next = self.status();
                next.phase = CloudSyncPhase::ScopeRequired;
                self.set_status(next, shared);
                Err(AppError::ZephyrPassSyncInsufficientScope)
            }
            Err(SyncStepError::SchemaTooNew) => {
                let mut next = self.status();
                next.phase = CloudSyncPhase::SchemaTooNew;
                self.set_status(next, shared);
                Err(AppError::ZephyrPassSyncSchemaTooNew)
            }
            Err(SyncStepError::Other(err)) => {
                let mut next = self.status();
                next.phase = CloudSyncPhase::Error(err.to_string());
                self.set_status(next, shared);
                Err(err)
            }
        }
    }

    /// Deletes all remote ZephyrPass sync buckets (`DELETE /api/v1/me/sync`) and resets local cursor.
    pub async fn clear_cloud_data(&self, shared: &Arc<RuntimeShared>) -> Result<(), AppError> {
        let _guard = self.sync_lock.lock().await;
        self.debounce_gen.fetch_add(1, Ordering::SeqCst);

        let Some((issuer, _, has_sync_scope)) = shared.zephyrpass.primary_sync_account() else {
            return Err(AppError::SessionExpired);
        };
        if !has_sync_scope {
            let mut next = self.status();
            next.phase = CloudSyncPhase::ScopeRequired;
            self.set_status(next, shared);
            return Err(AppError::ZephyrPassSyncInsufficientScope);
        }

        let res = shared
            .zephyrpass
            .run_authed(&issuer, |client, token| async move {
                client.delete_all_sync_documents(&token).await
            })
            .await;

        if let Err(err) = res {
            if err.is_insufficient_scope() {
                shared.zephyrpass.mark_sync_scope_revoked(&issuer);
                let mut next = self.status();
                next.phase = CloudSyncPhase::ScopeRequired;
                self.set_status(next, shared);
                return Err(AppError::ZephyrPassSyncInsufficientScope);
            }
            return Err(shared.zephyrpass.map_and_handle_error(&issuer, &err));
        }

        {
            let mut cursor = self.cursor.lock().unwrap_or_else(|e| e.into_inner());
            *cursor = PersistedSyncCursor::default();
        }
        self.persist_cursor();
        self.set_status(CloudSyncStatus::default(), shared);
        Ok(())
    }

    async fn sync_settings_namespace(
        &self,
        shared: &Arc<RuntimeShared>,
        issuer: &str,
    ) -> Result<(), SyncStepError> {
        let local_settings = shared.settings.snapshot();
        let local_payload = SyncedSettingsPayload::from_client_settings(&local_settings);
        let local_fp = local_payload.content_fingerprint();
        let (base_rev, etag, last_fp) = {
            let c = self.cursor.lock().unwrap_or_else(|e| e.into_inner());
            (
                c.settings_revision,
                c.settings_etag.clone(),
                c.settings_fingerprint.clone(),
            )
        };

        let fetched = shared
            .zephyrpass
            .run_authed(issuer, |client, token| {
                let etag = etag.clone();
                async move {
                    client
                        .get_sync_document(&token, SYNC_NAMESPACE_SETTINGS, etag.as_deref())
                        .await
                }
            })
            .await
            .map_err(|err| classify_sync_error(shared, issuer, err))?;

        match fetched {
            SyncGetResult::NotFound => {
                let doc = self
                    .put_with_retry(
                        shared,
                        issuer,
                        SYNC_NAMESPACE_SETTINGS,
                        SYNC_SCHEMA_VERSION_SETTINGS,
                        0,
                        &local_payload,
                    )
                    .await?;
                self.record_settings_cursor(doc.summary.revision, doc.summary.etag, local_fp);
                Ok(())
            }
            SyncGetResult::NotModified => {
                if last_fp.as_deref() == Some(local_fp.as_str()) {
                    return Ok(());
                }
                let doc = self
                    .put_with_retry(
                        shared,
                        issuer,
                        SYNC_NAMESPACE_SETTINGS,
                        SYNC_SCHEMA_VERSION_SETTINGS,
                        base_rev,
                        &local_payload,
                    )
                    .await?;
                self.record_settings_cursor(doc.summary.revision, doc.summary.etag, local_fp);
                Ok(())
            }
            SyncGetResult::Document(remote_doc) => {
                if remote_doc.summary.schema_version > SYNC_SCHEMA_VERSION_SETTINGS {
                    return Err(SyncStepError::SchemaTooNew);
                }
                let remote_payload: SyncedSettingsPayload =
                    serde_json::from_value(remote_doc.payload)
                        .map_err(|err| SyncStepError::Other(AppError::Internal(err.to_string())))?;
                let remote_fp = remote_payload.content_fingerprint();
                let local_dirty = base_rev > 0 && last_fp.as_deref() != Some(local_fp.as_str());

                if !local_dirty {
                    let mut updated = shared.settings.snapshot();
                    if remote_payload.apply_to_client_settings(&mut updated) {
                        shared.settings.update(updated.clone());
                        shared.audio.apply_settings(updated.audio.clone());
                        shared
                            .event_tx
                            .send(RuntimeEvent::SettingsSynced(Box::new(updated)));
                    }
                    self.record_settings_cursor(
                        remote_doc.summary.revision,
                        remote_doc.summary.etag,
                        remote_fp,
                    );
                    Ok(())
                } else {
                    let doc = self
                        .put_with_retry(
                            shared,
                            issuer,
                            SYNC_NAMESPACE_SETTINGS,
                            SYNC_SCHEMA_VERSION_SETTINGS,
                            remote_doc.summary.revision,
                            &local_payload,
                        )
                        .await?;
                    self.record_settings_cursor(doc.summary.revision, doc.summary.etag, local_fp);
                    Ok(())
                }
            }
        }
    }

    async fn sync_servers_namespace(
        &self,
        shared: &Arc<RuntimeShared>,
        issuer: &str,
    ) -> Result<(), SyncStepError> {
        let local_entries = snapshot_local_synced_servers(shared);
        let local_payload = SyncedServersPayload {
            servers: local_entries.clone(),
        };
        let local_fp = local_payload.content_fingerprint();
        let (base_rev, etag, base_keys, last_fp) = {
            let c = self.cursor.lock().unwrap_or_else(|e| e.into_inner());
            (
                c.servers_revision,
                c.servers_etag.clone(),
                c.servers_base_keys.clone(),
                c.servers_fingerprint.clone(),
            )
        };

        let fetched = shared
            .zephyrpass
            .run_authed(issuer, |client, token| {
                let etag = etag.clone();
                async move {
                    client
                        .get_sync_document(&token, SYNC_NAMESPACE_SERVERS, etag.as_deref())
                        .await
                }
            })
            .await
            .map_err(|err| classify_sync_error(shared, issuer, err))?;

        match fetched {
            SyncGetResult::NotFound => {
                let doc = self
                    .put_servers_with_merge(shared, issuer, 0, &base_keys, &local_entries)
                    .await?;
                let keys = collect_server_keys(&doc.merged);
                let fp = SyncedServersPayload {
                    servers: doc.merged,
                }
                .content_fingerprint();
                self.record_servers_cursor(doc.revision, doc.etag, keys, fp);
                Ok(())
            }
            SyncGetResult::NotModified => {
                if last_fp.as_deref() == Some(local_fp.as_str()) {
                    return Ok(());
                }
                let doc = self
                    .put_servers_with_merge(shared, issuer, base_rev, &base_keys, &local_entries)
                    .await?;
                let keys = collect_server_keys(&doc.merged);
                let fp = SyncedServersPayload {
                    servers: doc.merged,
                }
                .content_fingerprint();
                self.record_servers_cursor(doc.revision, doc.etag, keys, fp);
                Ok(())
            }
            SyncGetResult::Document(remote_doc) => {
                if remote_doc.summary.schema_version > SYNC_SCHEMA_VERSION_SERVERS {
                    return Err(SyncStepError::SchemaTooNew);
                }
                let remote_payload: SyncedServersPayload =
                    serde_json::from_value(remote_doc.payload)
                        .map_err(|err| SyncStepError::Other(AppError::Internal(err.to_string())))?;
                let local_dirty = base_rev > 0 && last_fp.as_deref() != Some(local_fp.as_str());
                let outcome = merge_synced_servers(
                    &base_keys,
                    &local_entries,
                    &remote_payload.servers,
                    !local_dirty,
                );
                if outcome.local_changed {
                    reconcile_local_servers(shared, &outcome.merged).await;
                }
                if outcome.needs_push {
                    let doc = self
                        .put_servers_with_merge(
                            shared,
                            issuer,
                            remote_doc.summary.revision,
                            &base_keys,
                            &outcome.merged,
                        )
                        .await?;
                    let keys = collect_server_keys(&doc.merged);
                    let fp = SyncedServersPayload {
                        servers: doc.merged,
                    }
                    .content_fingerprint();
                    self.record_servers_cursor(doc.revision, doc.etag, keys, fp);
                } else {
                    let keys = collect_server_keys(&outcome.merged);
                    let fp = SyncedServersPayload {
                        servers: outcome.merged,
                    }
                    .content_fingerprint();
                    self.record_servers_cursor(
                        remote_doc.summary.revision,
                        remote_doc.summary.etag,
                        keys,
                        fp,
                    );
                }
                Ok(())
            }
        }
    }

    async fn put_with_retry<T: Serialize>(
        &self,
        shared: &Arc<RuntimeShared>,
        issuer: &str,
        namespace: &str,
        schema_version: i32,
        mut base_revision: i64,
        payload: &T,
    ) -> Result<zephyrvox_sdk::pass::SyncDocument, SyncStepError> {
        let payload_value = serde_json::to_value(payload)
            .map_err(|err| SyncStepError::Other(AppError::Internal(err.to_string())))?;
        for _ in 0..=MAX_CONFLICT_RETRIES {
            let req = PutSyncDocumentRequest {
                schema_version,
                base_revision,
                client_version: CLIENT_VERSION.to_owned(),
                device_id: shared.device_id.clone(),
                payload: payload_value.clone(),
            };
            let result = shared
                .zephyrpass
                .run_authed(issuer, |client, token| {
                    let req = req.clone();
                    let ns = namespace.to_owned();
                    async move { client.put_sync_document(&token, &ns, &req).await }
                })
                .await
                .map_err(|err| classify_sync_error(shared, issuer, err))?;

            match result {
                SyncPutResult::Updated(doc) => return Ok(*doc),
                SyncPutResult::RevisionConflict { current } => {
                    base_revision = current.map(|d| d.summary.revision).unwrap_or(0);
                }
                SyncPutResult::SchemaDowngrade { .. } => return Err(SyncStepError::SchemaTooNew),
            }
        }
        Err(SyncStepError::Other(AppError::Conflict))
    }

    async fn put_servers_with_merge(
        &self,
        shared: &Arc<RuntimeShared>,
        issuer: &str,
        mut base_revision: i64,
        base_keys: &BTreeSet<String>,
        initial_merged: &[SyncedServerEntry],
    ) -> Result<PushedServersDoc, SyncStepError> {
        let mut candidate = initial_merged.to_vec();
        for _ in 0..=MAX_CONFLICT_RETRIES {
            let payload_value = serde_json::to_value(SyncedServersPayload {
                servers: candidate.clone(),
            })
            .map_err(|err| SyncStepError::Other(AppError::Internal(err.to_string())))?;
            let req = PutSyncDocumentRequest {
                schema_version: SYNC_SCHEMA_VERSION_SERVERS,
                base_revision,
                client_version: CLIENT_VERSION.to_owned(),
                device_id: shared.device_id.clone(),
                payload: payload_value,
            };
            let result = shared
                .zephyrpass
                .run_authed(issuer, |client, token| {
                    let req = req.clone();
                    async move {
                        client
                            .put_sync_document(&token, SYNC_NAMESPACE_SERVERS, &req)
                            .await
                    }
                })
                .await
                .map_err(|err| classify_sync_error(shared, issuer, err))?;

            match result {
                SyncPutResult::Updated(doc) => {
                    return Ok(PushedServersDoc {
                        revision: doc.summary.revision,
                        etag: doc.summary.etag,
                        merged: candidate,
                    });
                }
                SyncPutResult::RevisionConflict { current } => {
                    if let Some(remote_doc) = current {
                        if remote_doc.summary.schema_version > SYNC_SCHEMA_VERSION_SERVERS {
                            return Err(SyncStepError::SchemaTooNew);
                        }
                        let remote_payload: SyncedServersPayload =
                            serde_json::from_value(remote_doc.payload).map_err(|err| {
                                SyncStepError::Other(AppError::Internal(err.to_string()))
                            })?;
                        let merged = merge_synced_servers(
                            base_keys,
                            &candidate,
                            &remote_payload.servers,
                            false,
                        );
                        if merged.local_changed {
                            reconcile_local_servers(shared, &merged.merged).await;
                        }
                        candidate = merged.merged;
                        base_revision = remote_doc.summary.revision;
                        if !merged.needs_push {
                            return Ok(PushedServersDoc {
                                revision: remote_doc.summary.revision,
                                etag: remote_doc.summary.etag,
                                merged: candidate,
                            });
                        }
                    } else {
                        base_revision = 0;
                    }
                }
                SyncPutResult::SchemaDowngrade { .. } => return Err(SyncStepError::SchemaTooNew),
            }
        }
        Err(SyncStepError::Other(AppError::Conflict))
    }

    fn record_settings_cursor(&self, revision: i64, etag: String, fingerprint: String) {
        let mut cursor = self.cursor.lock().unwrap_or_else(|e| e.into_inner());
        cursor.settings_revision = revision;
        cursor.settings_etag = Some(etag);
        cursor.settings_fingerprint = Some(fingerprint);
    }

    fn record_servers_cursor(
        &self,
        revision: i64,
        etag: String,
        base_keys: BTreeSet<String>,
        fingerprint: String,
    ) {
        let mut cursor = self.cursor.lock().unwrap_or_else(|e| e.into_inner());
        cursor.servers_revision = revision;
        cursor.servers_etag = Some(etag);
        cursor.servers_base_keys = base_keys;
        cursor.servers_fingerprint = Some(fingerprint);
    }

    fn persist_cursor(&self) {
        let Some(path) = self.state_path.as_deref() else {
            return;
        };
        let snapshot = self
            .cursor
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Ok(bytes) = serde_json::to_vec_pretty(&snapshot)
            && let Err(err) = write_bytes_atomic(path, &bytes)
        {
            tracing::warn!(
                target: "client_runtime::cloud_sync",
                path = %path.display(),
                %err,
                "failed to persist sync_state.json"
            );
        }
    }

    fn set_status(&self, next: CloudSyncStatus, shared: &RuntimeShared) {
        let changed = {
            let mut guard = self.status.lock().unwrap_or_else(|e| e.into_inner());
            if *guard == next {
                false
            } else {
                *guard = next.clone();
                true
            }
        };
        if changed {
            shared
                .event_tx
                .send(RuntimeEvent::CloudSyncStatusChanged(next));
        }
    }
}

struct PushedServersDoc {
    revision: i64,
    etag: String,
    merged: Vec<SyncedServerEntry>,
}

enum SyncStepError {
    ScopeRequired,
    SchemaTooNew,
    Other(AppError),
}

fn classify_sync_error(
    shared: &RuntimeShared,
    issuer: &str,
    err: ZephyrPassError,
) -> SyncStepError {
    if err.is_insufficient_scope() {
        return SyncStepError::ScopeRequired;
    }
    SyncStepError::Other(shared.zephyrpass.map_and_handle_error(issuer, &err))
}

fn snapshot_local_synced_servers(shared: &RuntimeShared) -> Vec<SyncedServerEntry> {
    let ordered_slots: Vec<Arc<ServerSlot>> = {
        let reg = shared.registry.read().unwrap_or_else(|e| e.into_inner());
        reg.order
            .iter()
            .filter_map(|id| reg.slots.get(id).cloned())
            .collect()
    };
    ordered_slots
        .into_iter()
        .map(|slot| {
            let st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            let name = (!st.profile.display_name.trim().is_empty())
                .then(|| st.profile.display_name.clone());
            SyncedServerEntry::from_card(&st.profile.card, name, st.activity_privacy)
        })
        .collect()
}

fn collect_server_keys(entries: &[SyncedServerEntry]) -> BTreeSet<String> {
    entries
        .iter()
        .filter_map(SyncedServerEntry::sync_key)
        .collect()
}

// Reconciles the live in-memory `ServerRegistryState` and persisted `servers.json` against a
// merged cloud server list without disturbing untouched live connections.
async fn reconcile_local_servers(shared: &Arc<RuntimeShared>, target: &[SyncedServerEntry]) {
    let mut existing_by_key = BTreeMap::<String, (String, Arc<ServerSlot>)>::new();
    {
        let reg = shared.registry.read().unwrap_or_else(|e| e.into_inner());
        for id in &reg.order {
            if let Some(slot) = reg.slots.get(id) {
                let key = {
                    let st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                    server_sync_key(&st.profile.card)
                };
                existing_by_key
                    .entry(key)
                    .or_insert_with(|| (id.clone(), Arc::clone(slot)));
            }
        }
    }

    let mut new_order = Vec::<String>::with_capacity(target.len());
    let mut newly_added_slots = Vec::<Arc<ServerSlot>>::new();
    let mut updated_card_slots = Vec::<(Arc<ServerSlot>, ServerCard)>::new();

    for entry in target {
        let Ok(card) = ServerCard::parse(&entry.card_url) else {
            continue;
        };
        let key = server_sync_key(&card);
        if let Some((existing_id, slot)) = existing_by_key.remove(&key) {
            let mut card_changed = false;
            let mut privacy_changed = false;
            {
                let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.activity_privacy != entry.activity_privacy {
                    st.activity_privacy = entry.activity_privacy;
                    privacy_changed = true;
                }
                if st.profile.card.without_invite() != card.without_invite() {
                    card_changed = true;
                }
            }
            if privacy_changed {
                slot.presence_notify.notify_one();
            }
            if card_changed {
                updated_card_slots.push((Arc::clone(&slot), card));
            }
            new_order.push(existing_id);
        } else {
            let server_id = generate_server_id();
            let Ok((client, events)) = shared.build_sdk_client(&server_id, &card) else {
                continue;
            };
            let profile = RuntimeShared::placeholder_profile(
                server_id.clone(),
                card.server_id.clone(),
                entry.display_name.clone(),
                None,
                None,
                card,
                ServerConnectionState::Unauthenticated,
            );
            let slot = Arc::new(ServerSlot {
                id: server_id.clone(),
                state: StdMutex::new(ServerSlotState {
                    profile,
                    client: client.clone(),
                    client_gen: 1,
                    presented_fingerprint: None,
                    snapshot: None,
                    known_channel_ids: BTreeSet::new(),
                    last_voice_stats: VoiceStats::default(),
                    initial_syncing: false,
                    voice_path_validating: false,
                    pump_task: None,
                    presence_task: None,
                    activity_privacy: entry.activity_privacy,
                    desired_status: None,
                    status_ack_waiters: Vec::new(),
                    last_synced_projection: None,
                    desired_voice_self_state: None,
                    last_synced_voice_self_state: None,
                    cold_start_orphan_checked: false,
                    last_synced_zp_profile: None,
                    zp_account_mismatch: None,
                }),
                presence_notify: Notify::new(),
                zp_profile_sync_lock: tokio::sync::Mutex::new(()),
            });
            shared.spawn_server_pump(Arc::clone(&slot), 1, client, events);
            {
                let mut reg = shared.registry.write().unwrap_or_else(|e| e.into_inner());
                reg.slots.insert(server_id.clone(), Arc::clone(&slot));
            }
            new_order.push(server_id);
            newly_added_slots.push(slot);
        }
    }

    // Remaining entries in `existing_by_key` were removed remotely; tear them down cleanly.
    let removed_slots: Vec<(String, Arc<ServerSlot>)> = existing_by_key.into_values().collect();
    let (was_active_removed, next_active_slot) = {
        let mut reg = shared.registry.write().unwrap_or_else(|e| e.into_inner());
        for (id, _) in &removed_slots {
            reg.slots.remove(id);
        }
        reg.order = new_order;
        let active_missing = reg
            .active_server_id
            .as_ref()
            .is_some_and(|id| !reg.slots.contains_key(id));
        if active_missing {
            let next_id = reg.order.first().cloned();
            reg.active_server_id = next_id.clone();
            (true, next_id.and_then(|id| reg.slots.get(&id).cloned()))
        } else {
            if reg.active_server_id.is_none() && !reg.order.is_empty() {
                reg.active_server_id = reg.order.first().cloned();
            }
            (false, None)
        }
    };

    for (removed_id, slot) in removed_slots {
        let (client, had_voice) = {
            let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            st.abort_tasks();
            let had_voice = st.client.voice_session().is_some();
            (st.client.clone(), had_voice)
        };
        shared.detach_voice_session_for(&removed_id);
        if had_voice {
            let _ = tokio::time::timeout(VOICE_LEAVE_TIMEOUT, client.leave_voice()).await;
        }
        let _ = client.shutdown().await;
        let _ = shared.platform.secrets.clear_tokens(&removed_id);
        let cache = Arc::clone(&shared.avatar_cache);
        let sid_for_cache = removed_id;
        let _ = tokio::task::spawn_blocking(move || cache.remove_server(&sid_for_cache)).await;
    }

    // Rebuild slots whose pinned SPKI fingerprint changed remotely.
    for (slot, next_card) in updated_card_slots {
        let server_id = slot.id.clone();
        if let Ok(probed) = shared.probe_candidate_card(&server_id, next_card).await {
            let _ = shared.replace_slot_with_probed(&slot, probed, false).await;
        }
    }

    shared.persist_registry();
    shared.emit_servers_changed();
    if was_active_removed {
        if let Some(next_slot) = next_active_slot {
            shared.emit_active_server_state(&next_slot);
        } else {
            shared.emit_empty_telemetry();
        }
    }

    for slot in newly_added_slots {
        let shared_clone = Arc::clone(shared);
        shared.tokio.spawn(async move {
            let _ = shared_clone.bootstrap_persisted_slot(slot).await;
        });
    }
}

fn load_cursor(path: &Path) -> Option<PersistedSyncCursor> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(raw.trim()).ok()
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
    use crate::{SdkRuntime, SdkRuntimeConfig, StubAudioEngine};
    use client_core::model::{
        ClientSettings, CloudSyncPreferences, DEFAULT_ZEPHYRPASS_ISSUER, ThemePreference,
    };
    use client_platform::{PlatformBundle, StoredZephyrPassSession};
    use std::collections::HashMap;
    use zephyrvox_sdk::transport::http::{
        BoxFuture, HttpError, HttpMethod, HttpRequest, HttpResponse, HttpTransport,
    };

    #[derive(Clone)]
    struct StoredDoc {
        schema_version: i32,
        revision: i64,
        etag: String,
        payload: serde_json::Value,
    }

    #[derive(Default)]
    struct MockSyncTransport {
        docs: StdMutex<HashMap<String, StoredDoc>>,
    }

    impl HttpTransport for MockSyncTransport {
        fn send(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, HttpError>> {
            let path = req.url.path().to_owned();
            if path == "/api/v2/metadata" {
                let body = serde_json::json!({
                    "code": "ok",
                    "data": zephyrvox_testkit::fixtures::sample_metadata()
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

            if let Some(ns) = path.strip_prefix("/api/v1/me/sync/") {
                let ns = ns.to_owned();
                let mut docs = self.docs.lock().unwrap_or_else(|e| e.into_inner());
                let resp = match req.method {
                    HttpMethod::Get => {
                        let inm = req
                            .headers
                            .iter()
                            .find(|(k, _)| k.eq_ignore_ascii_case("if-none-match"))
                            .map(|(_, v)| v.as_str());
                        match docs.get(&ns) {
                            None => HttpResponse {
                                status: 404,
                                headers: vec![],
                                body: bytes::Bytes::from_static(
                                    br#"{"code":"sync.not_found","message":"not found","retryable":false}"#,
                                ),
                            },
                            Some(doc) if inm == Some(doc.etag.as_str()) => HttpResponse {
                                status: 304,
                                headers: vec![],
                                body: bytes::Bytes::new(),
                            },
                            Some(doc) => {
                                let body = serde_json::json!({
                                    "code": "ok",
                                    "data": {
                                        "namespace": ns,
                                        "schema_version": doc.schema_version,
                                        "revision": doc.revision,
                                        "etag": doc.etag,
                                        "payload_sha256": "000000000000",
                                        "size_bytes": 128,
                                        "client_id": "zephyrvox-desktop",
                                        "client_version": "0.0.1",
                                        "device_id": "dev-test",
                                        "updated_at": 1_765_865_000_000_i64,
                                        "created_at": 1_765_864_000_000_i64,
                                        "payload": doc.payload,
                                    }
                                });
                                HttpResponse {
                                    status: 200,
                                    headers: vec![("etag".into(), doc.etag.clone())],
                                    body: bytes::Bytes::from(serde_json::to_vec(&body).unwrap()),
                                }
                            }
                        }
                    }
                    HttpMethod::Put => {
                        let parsed: serde_json::Value =
                            serde_json::from_slice(req.body.as_ref().unwrap()).unwrap();
                        let schema_version = parsed["schema_version"].as_i64().unwrap() as i32;
                        let base_rev = parsed["base_revision"].as_i64().unwrap();
                        let cur_rev = docs.get(&ns).map(|d| d.revision).unwrap_or(0);
                        assert_eq!(
                            base_rev, cur_rev,
                            "expected matching optimistic base_revision"
                        );
                        let next_rev = cur_rev + 1;
                        let etag = format!("\"r{next_rev}-mock\"");
                        let stored = StoredDoc {
                            schema_version,
                            revision: next_rev,
                            etag: etag.clone(),
                            payload: parsed["payload"].clone(),
                        };
                        docs.insert(ns.clone(), stored.clone());
                        let body = serde_json::json!({
                            "code": "ok",
                            "data": {
                                "namespace": ns,
                                "schema_version": stored.schema_version,
                                "revision": stored.revision,
                                "etag": stored.etag,
                                "payload_sha256": "000000000000",
                                "size_bytes": 128,
                                "client_id": "zephyrvox-desktop",
                                "client_version": "0.0.1",
                                "device_id": "dev-test",
                                "updated_at": 1_765_865_000_000_i64,
                                "created_at": 1_765_864_000_000_i64,
                                "payload": stored.payload,
                            }
                        });
                        HttpResponse {
                            status: 200,
                            headers: vec![("etag".into(), etag)],
                            body: bytes::Bytes::from(serde_json::to_vec(&body).unwrap()),
                        }
                    }
                    _ => HttpResponse {
                        status: 405,
                        headers: vec![],
                        body: bytes::Bytes::new(),
                    },
                };
                return Box::pin(async move { Ok(resp) });
            }

            if path == "/api/v1/me/sync" && req.method == HttpMethod::Delete {
                self.docs.lock().unwrap_or_else(|e| e.into_inner()).clear();
                return Box::pin(async {
                    Ok(HttpResponse {
                        status: 204,
                        headers: vec![],
                        body: bytes::Bytes::new(),
                    })
                });
            }

            Box::pin(async move { Err(HttpError::Transport(format!("unexpected path: {path}"))) })
        }
    }

    fn seed_zp_session(platform: &PlatformBundle) {
        platform
            .secrets
            .save_zephyrpass_session(&StoredZephyrPassSession {
                issuer: DEFAULT_ZEPHYRPASS_ISSUER.to_owned(),
                client_id: "zephyrvox-desktop".to_owned(),
                access_token: "at-sync-valid".to_owned(),
                refresh_token: Some("rt-sync-valid".to_owned()),
                expires_at_ms: now_unix_ms() + 600_000,
                scopes: vec![
                    "openid".into(),
                    "profile".into(),
                    "services".into(),
                    "sync".into(),
                    "offline_access".into(),
                ],
                user_id: "usr-sync-1".into(),
                username: "alice".into(),
                nickname: "Alice".into(),
                avatar_url: None,
                email: None,
                profile_version: 1,
                avatar_hash: None,
            })
            .expect("seed zp session");
    }

    #[tokio::test]
    async fn cloud_sync_round_trips_settings_and_servers_between_two_devices() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir_a = std::env::temp_dir().join(format!("zephyrvox-sync-a-{nanos}"));
        let dir_b = std::env::temp_dir().join(format!("zephyrvox-sync-b-{nanos}"));
        let transport: Arc<dyn HttpTransport> = Arc::new(MockSyncTransport::default());

        // Device A: configure portable preferences + add one server -> push to ZephyrPass cloud.
        let platform_a = PlatformBundle::for_testing(&dir_a);
        seed_zp_session(&platform_a);
        let (rt_a, _ch_a) = SdkRuntime::spawn_with_config(
            SdkRuntimeConfig::new(platform_a)
                .with_audio_engine(Arc::new(StubAudioEngine))
                .with_http_transport(Arc::clone(&transport)),
        );
        let mut settings_a = ClientSettings {
            theme: ThemePreference::Light,
            locale: Some("zh-CN".into()),
            cloud_sync: CloudSyncPreferences {
                enabled: true,
                sync_settings: true,
                sync_servers: true,
            },
            ..ClientSettings::default()
        };
        settings_a.audio.input_device = "device-a-mic".into();
        settings_a.audio.ptt_hotkey = "F14".into();
        rt_a.save_settings(settings_a);
        let card = ServerCard::parse("zephyrvoxs://alpha.example.com:8745?v=2").unwrap();
        rt_a.add_server(card).await.expect("add server on A");

        let status_a = rt_a.sync_cloud_now().await.expect("sync A");
        assert_eq!(status_a.phase, CloudSyncPhase::Synced);
        assert_eq!(status_a.settings_revision, 1);
        assert_eq!(status_a.servers_revision, 1);

        // Device B: fresh install with its own local mic -> sync pulls Light theme, zh-CN, F14,
        // and Alpha server while preserving Device B's local mic ID.
        let platform_b = PlatformBundle::for_testing(&dir_b);
        seed_zp_session(&platform_b);
        let (rt_b, mut ch_b) = SdkRuntime::spawn_with_config(
            SdkRuntimeConfig::new(platform_b)
                .with_audio_engine(Arc::new(StubAudioEngine))
                .with_http_transport(Arc::clone(&transport)),
        );
        let mut settings_b = ClientSettings {
            cloud_sync: CloudSyncPreferences {
                enabled: true,
                sync_settings: true,
                sync_servers: true,
            },
            ..ClientSettings::default()
        };
        settings_b.audio.input_device = "device-b-mic".into();
        rt_b.save_settings(settings_b);

        let status_b = rt_b.sync_cloud_now().await.expect("sync B");
        assert_eq!(status_b.phase, CloudSyncPhase::Synced);
        let synced_settings = rt_b.initial_settings();
        assert_eq!(synced_settings.theme, ThemePreference::Light);
        assert_eq!(synced_settings.locale.as_deref(), Some("zh-CN"));
        assert_eq!(synced_settings.audio.ptt_hotkey, "F14");
        assert_eq!(synced_settings.audio.input_device, "device-b-mic");
        let synced_servers = rt_b.initial_servers();
        assert_eq!(synced_servers.len(), 1);
        assert_eq!(synced_servers[0].card.host, "alpha.example.com");

        // Verify RuntimeEvent::SettingsSynced was emitted for live UI application.
        let mut saw_settings_synced = false;
        while let Ok(Some(ev)) =
            tokio::time::timeout(Duration::from_millis(50), ch_b.events.recv()).await
        {
            if matches!(ev, RuntimeEvent::SettingsSynced(_)) {
                saw_settings_synced = true;
                break;
            }
        }
        assert!(saw_settings_synced, "expected RuntimeEvent::SettingsSynced");

        // Clearing cloud data deletes remote buckets while leaving local servers intact.
        rt_b.clear_cloud_sync_data()
            .await
            .expect("clear cloud data");
        assert_eq!(rt_b.initial_servers().len(), 1);

        rt_a.shutdown().await;
        rt_b.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }
}
