//! Full [`ClientRuntime`] Protocol v2 RPC implementation backed by `zephyrvox-sdk`.

use crate::SdkRuntime;
use crate::convert::{
    core_channel_mode_to_sdk, core_mute_kind_to_sdk, core_permission_to_sdk, core_principal_to_sdk,
    core_scope_to_sdk, core_snowflake_to_sdk, core_visibility_to_sdk, http_error_to_app_error,
    parse_etag, parse_role_key, sdk_access_entry_to_core, sdk_channel_to_core,
    sdk_created_invite_to_core, sdk_error_to_app_error, sdk_group_to_core, sdk_invite_to_core,
    sdk_mute_to_core, sdk_permission_config_to_core, sdk_role_binding_to_core, sdk_role_to_core,
    sdk_server_metrics_to_core, sdk_user_detail_to_core,
};
use crate::persistence::generate_server_id;
use crate::server_actor::{
    ProbeOutcome, RuntimeShared, ServerSlot, ServerSlotState, VOICE_LEAVE_TIMEOUT,
};
use bytes::Bytes;
use client_core::model::{
    AccessEntry, AccessPrincipal, ActivityPrivacy, AppError, AppUpdateState, AudioDeviceEntry,
    AvatarAsset, AvatarUploadInput, Channel, ChannelGroup, ClearRecordingsReport, ClientSettings,
    CloudSyncStatus, CreateChannelInput, CreateGroupInput, CreateInviteInput, CreateMuteInput,
    CreatedInvite, DesktopAudioSourceEntry, GLOBAL_MEDIA_SCOPE, Invite, Mute, MuteKind, Permission,
    PermissionConfigView, PresenceStatus, RecordingStatus, RecordingStorageStats, Role,
    RoleBinding, ScopeRef, ServerCard, ServerConnectionState, ServerMetrics, ServerProfile,
    ServerSnapshot, SnowflakeId, SyncedSettingsPayload, UpdateChannelInput, UpdateGroupInput,
    UserDetail, VoiceStats, ZephyrPassSessionSummary,
};
use client_core::runtime::{BoxFuture, ClientRuntime, LocalAudioCommand, RuntimeEvent};
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::sync::{Notify, oneshot, watch};
use zephyrvox_sdk as sdk;

/// Default keyset page size used when collecting full administrative lists.
const PAGE_LIMIT: u64 = 100;

/// Maximum pages collected in a single list RPC to bound memory against pathological responses.
const MAX_PAGES: usize = 100;

/// Maximum time auth RPCs wait for initial WS live sync before returning and letting the skeleton finish.
const AUTH_LIVE_WAIT_TIMEOUT: Duration = Duration::from_secs(12);

/// Converts positive minutes into milliseconds (`None` when `None` or `Some(0)`).
fn minutes_to_duration_ms(minutes: Option<u64>) -> Option<i64> {
    minutes
        .filter(|&m| m > 0)
        .map(|m| i64::try_from(m).unwrap_or(i64::MAX).saturating_mul(60_000))
}

/// Converts positive hours into milliseconds (`None` when `None` or `Some(0)`).
fn hours_to_duration_ms(hours: Option<u32>) -> Option<i64> {
    hours
        .filter(|&h| h > 0)
        .map(|h| i64::from(h).saturating_mul(3_600_000))
}

/// Collects all pages from a keyset-paginated Protocol v2 HTTP endpoint into one contiguous `Vec`.
async fn collect_all_pages<T, F, Fut>(mut fetch: F) -> Result<Vec<T>, AppError>
where
    F: FnMut(sdk::PageQuery) -> Fut,
    Fut: Future<Output = Result<sdk::ApiResponse<sdk::Page<T>>, sdk::HttpError>>,
{
    let mut all = Vec::new();
    let mut query = sdk::PageQuery::first(PAGE_LIMIT);

    for _ in 0..MAX_PAGES {
        let resp = fetch(query)
            .await
            .map_err(|err| http_error_to_app_error(&err))?;
        let page = resp.data;
        let received = page.items.len();
        all.extend(page.items);
        if received == 0 {
            break;
        }
        match page.next_cursor {
            Some(cursor) => {
                query = sdk::PageQuery::next(PAGE_LIMIT, cursor);
            }
            None => break,
        }
    }

    Ok(all)
}

/// Runs an async block on the dedicated Tokio runtime so GPUI's foreground executor can `await`
/// any Tokio-dependent SDK/HTTP/WS future cleanly without a thread-local Tokio context.
fn on_tokio<T, F>(shared: &Arc<RuntimeShared>, fut: F) -> BoxFuture<'static, Result<T, AppError>>
where
    T: Send + 'static,
    F: Future<Output = Result<T, AppError>> + Send + 'static,
{
    let handle = shared.tokio.clone();
    Box::pin(async move {
        handle
            .spawn(fut)
            .await
            .map_err(|err| AppError::Internal(format!("runtime task failed: {err}")))?
    })
}

/// Helper fetching the live `sdk::Client` for `server_id`.
fn client_for(
    shared: &RuntimeShared,
    server_id: &str,
) -> Result<(Arc<ServerSlot>, sdk::Client), AppError> {
    let slot = shared.slot(server_id)?;
    let client = slot
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .client
        .clone();
    Ok((slot, client))
}

/// Resolves the authoritative Protocol v2 tenant [`sdk::ServerId`] for `slot`.
fn resolve_server_id(slot: &ServerSlot, client: &sdk::Client) -> Result<sdk::ServerId, AppError> {
    if let Some(sid) = client.server_id() {
        return Ok(sid);
    }
    let st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
    let raw = st
        .profile
        .canonical_server_id
        .as_deref()
        .or(st.profile.metadata.default_server_id.as_deref())
        .or(st.profile.card.server_id.as_deref())
        .ok_or(AppError::NotConnected)?;
    sdk::ServerId::new(raw).map_err(|_| AppError::InvalidInput)
}

/// Connects WS after authentication and waits up to [`AUTH_LIVE_WAIT_TIMEOUT`] for `Live`.
async fn connect_after_auth(
    shared: &Arc<RuntimeShared>,
    slot: &Arc<ServerSlot>,
    client: &sdk::Client,
) -> Result<(), AppError> {
    shared.set_initial_syncing(slot, true);
    {
        let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
        st.profile.connection = ServerConnectionState::Syncing;
        st.last_synced_zp_profile = None;
        st.zp_account_mismatch = None;
    }
    shared.emit_servers_changed();

    if let Err(err) = client.connect().await {
        let app_err = sdk_error_to_app_error(&err);
        shared.set_initial_syncing(slot, false);
        {
            let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.profile.connection == ServerConnectionState::Syncing {
                st.profile.connection = if matches!(
                    app_err,
                    AppError::InvalidCredentials | AppError::SessionExpired | AppError::Banned
                ) {
                    ServerConnectionState::Unauthenticated
                } else {
                    ServerConnectionState::Offline {
                        reason: app_err.to_string(),
                    }
                };
            }
        }
        shared.emit_servers_changed();
        return Err(app_err);
    }

    match tokio::time::timeout(AUTH_LIVE_WAIT_TIMEOUT, client.wait_until_live()).await {
        Ok(Ok(())) => {
            shared.set_initial_syncing(slot, false);
            shared.refresh_slot_snapshot(slot, false);
            Ok(())
        }
        Ok(Err(err)) => {
            let app_err = sdk_error_to_app_error(&err);
            shared.set_initial_syncing(slot, false);
            {
                let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.profile.connection == ServerConnectionState::Syncing {
                    st.profile.connection = ServerConnectionState::Offline {
                        reason: app_err.to_string(),
                    };
                }
            }
            shared.emit_servers_changed();
            Err(app_err)
        }
        Err(_) => Ok(()),
    }
}

impl ClientRuntime for SdkRuntime {
    // -----------------------------------------------------------------------
    // Synchronous Bootstrap Reads
    // -----------------------------------------------------------------------

    fn initial_servers(&self) -> Vec<ServerProfile> {
        self.shared.all_profiles()
    }

    fn initial_snapshot(&self, server_id: &str) -> Option<Arc<ServerSnapshot>> {
        self.shared.slot(server_id).ok().and_then(|slot| {
            slot.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .snapshot
                .clone()
        })
    }

    fn initial_input_devices(&self) -> Vec<AudioDeviceEntry> {
        self.shared
            .audio_devices
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .inputs
            .clone()
    }

    fn initial_output_devices(&self) -> Vec<AudioDeviceEntry> {
        self.shared
            .audio_devices
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .outputs
            .clone()
    }

    fn initial_desktop_sources(&self) -> Vec<DesktopAudioSourceEntry> {
        self.shared.platform.desktop_capture.primary_sources()
    }

    fn desktop_audio_supported(&self) -> bool {
        let plat = self.shared.platform.desktop_capture.capabilities();
        (plat.system_loopback || plat.per_app_loopback)
            && self.shared.audio.desktop_capture_supported()
    }

    fn initial_running_windows(&self) -> Vec<DesktopAudioSourceEntry> {
        self.shared
            .running_audio_windows
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn refresh_running_audio_windows(&self) {
        self.shared.refresh_running_audio_windows();
    }

    fn initial_activity_privacy(&self, server_id: &str) -> ActivityPrivacy {
        self.shared
            .slot(server_id)
            .map(|slot| {
                slot.state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .activity_privacy
            })
            .unwrap_or(ActivityPrivacy::Public)
    }

    fn initial_settings(&self) -> ClientSettings {
        self.shared.settings.snapshot()
    }

    fn initial_zephyrpass_sessions(&self) -> Vec<ZephyrPassSessionSummary> {
        self.shared.zephyrpass.summaries()
    }

    fn initial_cloud_sync_status(&self) -> CloudSyncStatus {
        self.shared.cloud_sync.status()
    }

    fn initial_recording_status(&self) -> RecordingStatus {
        self.shared.audio.recording_status()
    }

    fn default_recordings_dir(&self) -> String {
        self.shared
            .default_recordings_dir
            .to_string_lossy()
            .into_owned()
    }

    fn backgrounds_dir(&self) -> String {
        self.shared.backgrounds_dir.to_string_lossy().into_owned()
    }

    fn recording_storage_stats(&self) -> BoxFuture<'_, Result<RecordingStorageStats, AppError>> {
        let dir = self.shared.effective_recordings_dir();
        on_tokio(&self.shared, async move {
            tokio::task::spawn_blocking(move || {
                let stats = audiokit_engine::scan_recording_storage(&dir);
                Ok(RecordingStorageStats {
                    file_count: stats.file_count,
                    total_bytes: stats.total_bytes,
                })
            })
            .await
            .map_err(|err| AppError::Internal(err.to_string()))?
        })
    }

    fn clear_recordings(&self) -> BoxFuture<'_, Result<ClearRecordingsReport, AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            tokio::task::spawn_blocking(move || {
                // Capture directory and active file right before scanning so recording starts
                // raced onto the worker pool cannot be missed and the UI thread never blocks on
                // the audio engine mutex.
                let dir = shared.effective_recordings_dir();
                let active_file = shared
                    .audio
                    .recording_status()
                    .active_file
                    .map(std::path::PathBuf::from);
                let (deleted_files, freed_bytes) =
                    audiokit_engine::clear_managed_recordings(&dir, active_file.as_deref())
                        .map_err(AppError::Internal)?;
                let rem = audiokit_engine::scan_recording_storage(&dir);
                Ok(ClearRecordingsReport {
                    deleted_files,
                    freed_bytes,
                    remaining: RecordingStorageStats {
                        file_count: rem.file_count,
                        total_bytes: rem.total_bytes,
                    },
                })
            })
            .await
            .map_err(|err| AppError::Internal(err.to_string()))?
        })
    }

    // -----------------------------------------------------------------------
    // Fire-and-Forget Local Controls & Active Context Hints
    // -----------------------------------------------------------------------

    fn send_audio_command(&self, command: LocalAudioCommand) {
        match command {
            LocalAudioCommand::UpdateAudioSettings(settings) => {
                let next_self_state = (settings.is_mic_muted(), settings.is_deafened());
                {
                    let mut guard = self
                        .shared
                        .audio_self_state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    *guard = next_self_state;
                }
                self.shared.audio.apply_settings(settings);
                if let Some(owner_sid) = self.shared.voice_owner_server_id()
                    && let Ok(slot) = self.shared.slot(&owner_sid)
                {
                    let should_notify = {
                        let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                        st.desired_voice_self_state = Some(next_self_state);
                        st.last_synced_voice_self_state != Some(next_self_state)
                    };
                    if should_notify {
                        slot.presence_notify.notify_one();
                    }
                }
            }
            LocalAudioCommand::UpdateUserAudio {
                server_id,
                user_id,
                audio,
            } => {
                let owner = self.shared.voice_owner_server_id();
                if owner.is_none() || owner.as_deref() == Some(server_id.as_str()) {
                    self.shared.audio.update_peer_mix(user_id, audio);
                }
            }
            LocalAudioCommand::StartDesktopAudio { source_id } => {
                self.shared.audio.start_desktop_capture(source_id);
            }
            LocalAudioCommand::StopDesktopAudio => {
                self.shared.audio.stop_desktop_capture();
            }
            LocalAudioCommand::SetPushToTalkActive(active) => {
                self.shared.audio.set_ptt_active(active);
            }
            LocalAudioCommand::PlaySoundCue(cue) => {
                self.shared.audio.play_cue(cue);
            }
            LocalAudioCommand::StartRecording {
                server_id,
                channel_id,
            } => {
                self.shared.start_recording_for(&server_id, channel_id);
            }
            LocalAudioCommand::StopRecording => {
                self.shared.audio.stop_recording();
            }
        }
    }

    fn save_settings(&self, settings: ClientSettings) {
        let previous = self.shared.settings.snapshot();
        let prev_portable = SyncedSettingsPayload::from_client_settings(&previous);
        let next_portable = SyncedSettingsPayload::from_client_settings(&settings);
        let sync_disabled = previous.cloud_sync.enabled && !settings.cloud_sync.enabled;
        let portable_changed = prev_portable != next_portable;
        let recording_engine_changed = !previous.recording.engine_config_eq(&settings.recording);
        let next_recording = settings.recording.clone();
        self.shared.settings.update(settings);
        if recording_engine_changed {
            self.shared.audio.apply_recording_settings(
                next_recording,
                self.shared.default_recordings_dir.clone(),
            );
        }
        if sync_disabled {
            self.shared.cloud_sync.on_sync_disabled(&self.shared);
        } else if portable_changed {
            self.shared
                .cloud_sync
                .schedule_debounced(&self.shared, Duration::from_secs(2));
        }
    }

    fn flush_settings(&self) {
        self.shared.settings.flush();
    }

    fn shutdown(&self) -> BoxFuture<'_, ()> {
        let shared = Arc::clone(&self.shared);
        let handle = shared.tokio.clone();
        Box::pin(async move {
            let _ = handle
                .spawn(async move {
                    shared.shutdown_async().await;
                })
                .await;
        })
    }

    fn set_active_server(&self, server_id: &str) {
        let slot = {
            let mut reg = self
                .shared
                .registry
                .write()
                .unwrap_or_else(|e| e.into_inner());
            reg.active_server_id = Some(server_id.to_owned());
            reg.slots.get(server_id).cloned()
        };
        if let Some(slot) = slot {
            self.shared.emit_active_server_state(&slot);
        } else {
            self.shared.emit_empty_telemetry();
        }
    }

    fn open_external_url(&self, url: String) -> BoxFuture<'_, Result<(), AppError>> {
        on_tokio(&self.shared, async move {
            tokio::task::spawn_blocking(move || client_platform::open_url(&url))
                .await
                .map_err(|err| AppError::Internal(err.to_string()))?
                .map_err(|err| AppError::Internal(err.to_string()))
        })
    }

    // -----------------------------------------------------------------------
    // ZephyrPass OAuth 2.0 & Server Onboarding RPCs
    // -----------------------------------------------------------------------

    fn start_zephyrpass_login(
        &self,
        issuer: String,
        client_id: Option<String>,
        include_sync_scope: bool,
    ) -> BoxFuture<'_, Result<ZephyrPassSessionSummary, AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            shared
                .zephyrpass
                .start_login(&issuer, client_id.as_deref(), include_sync_scope)
                .await
        })
    }

    fn cancel_zephyrpass_login(&self, issuer: String) {
        self.shared.zephyrpass.cancel_login(&issuer);
    }

    fn logout_zephyrpass(&self, issuer: String) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let res = shared.zephyrpass.logout(&issuer).await;
            shared.cloud_sync.on_session_signed_out(&issuer, &shared);
            res
        })
    }

    fn refresh_zephyrpass_profiles(&self, force: bool) {
        self.shared.spawn_refresh_zephyrpass_profiles(force);
    }

    fn sync_cloud_now(&self) -> BoxFuture<'_, Result<CloudSyncStatus, AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            shared.cloud_sync.sync_now(&shared, true).await
        })
    }

    fn clear_cloud_sync_data(&self) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            shared.cloud_sync.clear_cloud_data(&shared).await
        })
    }

    fn add_server(&self, card: ServerCard) -> BoxFuture<'_, Result<ServerProfile, AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let server_id = generate_server_id();
            let (client, events) = shared.build_sdk_client(&server_id, &card)?;
            let profile = RuntimeShared::placeholder_profile(
                server_id.clone(),
                card.server_id.clone(),
                None,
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
                    activity_privacy: ActivityPrivacy::Public,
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

            match shared.probe_slot(&slot).await {
                ProbeOutcome::Ok(_)
                | ProbeOutcome::ProtocolMismatch
                | ProbeOutcome::FingerprintMismatch => {}
                ProbeOutcome::Failed(err) => {
                    let _ = client.shutdown().await;
                    return Err(err);
                }
            }

            shared.spawn_server_pump(Arc::clone(&slot), 1, client, events);
            {
                let mut reg = shared.registry.write().unwrap_or_else(|e| e.into_inner());
                reg.order.push(server_id.clone());
                reg.slots.insert(server_id.clone(), Arc::clone(&slot));
                reg.active_server_id = Some(server_id);
            }
            shared.persist_registry();
            shared.emit_servers_changed();
            shared.emit_active_server_state(&slot);
            shared
                .cloud_sync
                .schedule_debounced(&shared, Duration::from_secs(1));

            let result = slot
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .profile
                .clone();
            Ok(result)
        })
    }

    fn update_server_card(
        &self,
        server_id: String,
        card: ServerCard,
    ) -> BoxFuture<'_, Result<ServerProfile, AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let slot = shared.slot(&server_id)?;
            let (endpoint_changed, pin_changed) = {
                let st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                let old = &st.profile.card;
                let ep = old.tls != card.tls
                    || old.host != card.host
                    || old.port != card.port
                    || old.base_path != card.base_path
                    || old.server_id != card.server_id;
                let pin = old.fingerprint != card.fingerprint;
                (ep, pin)
            };

            if !endpoint_changed && !pin_changed {
                let profile = {
                    let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.profile.card.invite = card.invite;
                    st.profile.clone()
                };
                shared.persist_registry();
                shared.emit_servers_changed();
                return Ok(profile);
            }

            let probed = shared.probe_candidate_card(&server_id, card).await?;
            let should_resume_auth = shared
                .replace_slot_with_probed(&slot, probed, endpoint_changed)
                .await;

            if should_resume_auth {
                let client = slot
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .client
                    .clone();
                if matches!(client.api().current_token_pair().await, Ok(Some(_))) {
                    let _ = connect_after_auth(&shared, &slot, &client).await;
                }
            }

            let profile = slot
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .profile
                .clone();
            shared
                .cloud_sync
                .schedule_debounced(&shared, Duration::from_secs(1));
            Ok(profile)
        })
    }

    fn remove_server(&self, server_id: String) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (removed_slot, next_active_slot, was_active) = {
                let mut reg = shared.registry.write().unwrap_or_else(|e| e.into_inner());
                reg.order.retain(|id| id != &server_id);
                let removed = reg.slots.remove(&server_id);
                let was_active = reg.active_server_id.as_deref() == Some(server_id.as_str());
                let next_slot = if was_active {
                    let next_id = reg.order.first().cloned();
                    reg.active_server_id = next_id.clone();
                    next_id.and_then(|id| reg.slots.get(&id).cloned())
                } else {
                    None
                };
                (removed, next_slot, was_active)
            };
            let Some(slot) = removed_slot else {
                return Err(AppError::NotFound);
            };
            let (client, had_voice) = {
                let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                st.abort_tasks();
                let had_voice = st.client.voice_session().is_some();
                (st.client.clone(), had_voice)
            };
            shared.detach_voice_session_for(&server_id);
            if had_voice {
                let _ = tokio::time::timeout(VOICE_LEAVE_TIMEOUT, client.leave_voice()).await;
            }
            let _ = client.shutdown().await;
            let _ = shared.platform.secrets.clear_tokens(&server_id);
            let cache = Arc::clone(&shared.avatar_cache);
            let sid_for_cache = server_id.clone();
            let _ = tokio::task::spawn_blocking(move || cache.remove_server(&sid_for_cache)).await;

            shared.persist_registry();
            shared.emit_servers_changed();
            if was_active {
                if let Some(next_slot) = next_active_slot {
                    shared.emit_active_server_state(&next_slot);
                } else {
                    shared.emit_empty_telemetry();
                }
            }
            shared
                .cloud_sync
                .schedule_debounced(&shared, Duration::from_secs(1));
            Ok(())
        })
    }

    fn reconnect(&self, server_id: String) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let slot = shared.slot(&server_id)?;
            shared.bootstrap_persisted_slot(slot).await
        })
    }

    fn accept_presented_fingerprint(
        &self,
        server_id: String,
    ) -> BoxFuture<'_, Result<ServerProfile, AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let slot = shared.slot(&server_id)?;
            let updated_card = {
                let st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                let received = st
                    .presented_fingerprint
                    .clone()
                    .or_else(|| match &st.profile.connection {
                        ServerConnectionState::FingerprintMismatch { received, .. } => {
                            Some(received.clone())
                        }
                        _ => None,
                    })
                    .ok_or(AppError::InvalidInput)?;
                let mut card = st.profile.card.clone();
                card.tls = true;
                card.fingerprint = Some(received);
                card
            };

            let probed = shared
                .probe_candidate_card(&server_id, updated_card)
                .await?;
            let should_resume_auth = shared.replace_slot_with_probed(&slot, probed, false).await;

            if should_resume_auth {
                let client = slot
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .client
                    .clone();
                if matches!(client.api().current_token_pair().await, Ok(Some(_))) {
                    let _ = connect_after_auth(&shared, &slot, &client).await;
                }
            }

            let profile = slot
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .profile
                .clone();
            shared
                .cloud_sync
                .schedule_debounced(&shared, Duration::from_secs(1));
            Ok(profile)
        })
    }

    fn activate_owner(
        &self,
        server_id: String,
        code: String,
        username: String,
        password: String,
        nickname: Option<String>,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let mut req =
                sdk::ActivateLocalRequest::new(code, username, password, shared.device_id.clone());
            if let Some(nick) = nickname.filter(|n| !n.trim().is_empty()) {
                req = req.with_nickname(nick);
            }
            client
                .activate_local(req)
                .await
                .map_err(|err| sdk_error_to_app_error(&err))?;

            let _ = shared.probe_slot(&slot).await;
            connect_after_auth(&shared, &slot, &client).await
        })
    }

    fn activate_owner_with_zephyrpass(
        &self,
        server_id: String,
        code: String,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let ticket = shared.mint_server_ticket(&slot).await?.token;
            let req = sdk::ActivateZephyrPassRequest::new(code, ticket, shared.device_id.clone());
            client
                .activate_zephyrpass(req)
                .await
                .map_err(|err| sdk_error_to_app_error(&err))?;

            let _ = shared.probe_slot(&slot).await;
            connect_after_auth(&shared, &slot, &client).await
        })
    }

    fn login(
        &self,
        server_id: String,
        username: String,
        password: String,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            client
                .login_with_password(username, password)
                .await
                .map_err(|err| sdk_error_to_app_error(&err))?;
            connect_after_auth(&shared, &slot, &client).await
        })
    }

    fn login_with_zephyrpass(
        &self,
        server_id: String,
        invite: Option<String>,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let ticket = shared.mint_server_ticket(&slot).await?.token;
            let clean_invite = invite
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            client
                .login_with_ticket(ticket, clean_invite)
                .await
                .map_err(|err| sdk_error_to_app_error(&err))?;
            connect_after_auth(&shared, &slot, &client).await
        })
    }

    fn register(
        &self,
        server_id: String,
        username: String,
        password: String,
        nickname: Option<String>,
        invite: Option<String>,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let mut req =
                sdk::RegisterLocalRequest::new(username, password, shared.device_id.clone());
            if let Some(nick) = nickname.filter(|n| !n.trim().is_empty()) {
                req = req.with_nickname(nick);
            }
            if let Some(inv) = invite.filter(|i| !i.trim().is_empty()) {
                req = req.with_invite(inv);
            }
            client
                .register_local(req)
                .await
                .map_err(|err| sdk_error_to_app_error(&err))?;
            connect_after_auth(&shared, &slot, &client).await
        })
    }

    fn logout(&self, server_id: String) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            shared.detach_voice_session_for(&server_id);
            if let Err(err) = client.logout().await {
                tracing::warn!(
                    target: "client_runtime::auth",
                    server_id = %server_id,
                    %err,
                    "remote logout request failed; forcing local credential and session teardown"
                );
                let _ = shared.platform.secrets.clear_tokens(&server_id);
            }
            {
                let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                st.snapshot = None;
                st.known_channel_ids.clear();
                st.last_voice_stats = VoiceStats::default();
                st.profile.connection = ServerConnectionState::Unauthenticated;
                st.desired_status = None;
                st.last_synced_projection = None;
                st.desired_voice_self_state = None;
                st.last_synced_voice_self_state = None;
                st.last_synced_zp_profile = None;
                st.zp_account_mismatch = None;
                st.fail_status_waiters(AppError::NotConnected);
            }
            shared.set_initial_syncing(&slot, false);
            shared.set_voice_path_validating(&slot, false);
            shared.event_tx.send(RuntimeEvent::SnapshotUpdated {
                server_id,
                snapshot: None,
            });
            shared.emit_servers_changed();
            shared.emit_telemetry_if_active(&slot);
            Ok(())
        })
    }

    fn update_server_profile(
        &self,
        server_id: String,
        if_match: String,
        name: String,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let etag = parse_etag(&if_match)?;
            let resp = client
                .api()
                .server(&sid)
                .update(&etag, sdk::UpdateServerRequest { name })
                .await
                .map_err(|err| http_error_to_app_error(&err))?;
            {
                let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                st.profile.display_name = resp.data.name;
            }
            shared.persist_registry();
            shared.emit_servers_changed();
            Ok(())
        })
    }

    fn set_server_icon(
        &self,
        server_id: String,
        icon: Option<AvatarUploadInput>,
    ) -> BoxFuture<'_, Result<Option<String>, AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let Some(upload) = icon else {
                client
                    .api()
                    .server(&sid)
                    .delete_icon()
                    .await
                    .map_err(|err| http_error_to_app_error(&err))?;
                {
                    let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.profile.icon = None;
                    st.profile.icon_hash = None;
                }
                shared.persist_registry();
                shared.emit_servers_changed();
                return Ok(None);
            };

            let total_bytes = upload.data.len() as u64;
            let (progress_tx, mut progress_rx) = watch::channel(sdk::UploadProgress {
                sent_bytes: 0,
                total_bytes,
            });

            shared
                .event_tx
                .send(RuntimeEvent::ServerIconUploadProgress {
                    server_id: server_id.clone(),
                    progress: Some(0.0),
                });

            let event_tx = shared.event_tx.clone();
            let sid_for_prog = server_id.clone();
            let forwarder = shared.tokio.spawn(async move {
                while progress_rx.changed().await.is_ok() {
                    let pct = progress_rx.borrow_and_update().fraction() * 100.0;
                    event_tx.send(RuntimeEvent::ServerIconUploadProgress {
                        server_id: sid_for_prog.clone(),
                        progress: Some(pct),
                    });
                }
            });

            let res = client
                .api()
                .server(&sid)
                .upload_icon(
                    &upload.filename,
                    &upload.content_type,
                    Bytes::from(upload.data),
                    Some(progress_tx),
                )
                .await
                .map_err(|err| http_error_to_app_error(&err));

            let _ = forwarder.await;
            shared
                .event_tx
                .send(RuntimeEvent::ServerIconUploadProgress {
                    server_id: server_id.clone(),
                    progress: None,
                });

            let updated = res?.data;
            let next_icon = updated.icon.clone();
            {
                let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                st.profile.icon = updated.icon;
                st.profile.icon_hash = updated.icon_hash;
            }
            shared.persist_registry();
            shared.emit_servers_changed();

            if let Some(ref media_ref) = next_icon {
                let media_base_url = slot
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .profile
                    .metadata
                    .media_base_url
                    .clone();
                let _ = shared
                    .avatar_cache
                    .fetch(&server_id, media_ref, &media_base_url, &client)
                    .await;
            }

            Ok(next_icon)
        })
    }

    // -----------------------------------------------------------------------
    // Self Presence, Voice & Account RPCs
    // -----------------------------------------------------------------------

    fn set_presence_status(
        &self,
        server_id: String,
        status: PresenceStatus,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            if status == PresenceStatus::Offline {
                return Err(AppError::InvalidInput);
            }
            let slot = shared.slot(&server_id)?;
            let rx = {
                let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.client.connection_status() != sdk::ConnectionStatus::Live {
                    return Err(AppError::NotConnected);
                }
                st.desired_status = Some(status);
                let (tx, rx) = oneshot::channel();
                st.status_ack_waiters.push(tx);
                rx
            };
            slot.presence_notify.notify_one();
            rx.await.unwrap_or(Err(AppError::NotConnected))
        })
    }

    fn set_activity_privacy(
        &self,
        server_id: String,
        privacy: ActivityPrivacy,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let slot = shared.slot(&server_id)?;
            {
                let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                st.activity_privacy = privacy;
            }
            shared.persist_registry();
            slot.presence_notify.notify_one();
            shared
                .cloud_sync
                .schedule_debounced(&shared, Duration::from_secs(1));
            Ok(())
        })
    }

    fn join_voice_channel(
        &self,
        server_id: String,
        channel_id: SnowflakeId,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let cid = core_snowflake_to_sdk(channel_id)?;

            if let Some(prev_server_id) = shared.voice_owner_server_id()
                && prev_server_id != server_id
                && let Ok(prev_slot) = shared.slot(&prev_server_id)
            {
                let _ = shared.leave_slot_voice(&prev_slot).await;
            }

            let should_force = {
                let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                st.cold_start_orphan_checked = true;
                st.snapshot
                    .as_ref()
                    .is_some_and(|snap| snap.other_device_owns_voice())
            };

            let (self_muted, self_deafened) = shared.current_audio_self_state();
            let join_opts = sdk::VoiceJoinOptions::new()
                .with_force_new(should_force)
                .with_self_state(self_muted, self_deafened);
            let session = match client.join_voice(cid, join_opts).await {
                Ok(sess) => sess,
                Err(err)
                    if !should_force
                        && matches!(
                            err.error_code(),
                            Some(sdk::ErrorCode::VoiceTakeoverRequired)
                        ) =>
                {
                    let (retry_muted, retry_deafened) = shared.current_audio_self_state();
                    client
                        .join_voice(
                            cid,
                            sdk::VoiceJoinOptions::new()
                                .with_force_new(true)
                                .with_self_state(retry_muted, retry_deafened),
                        )
                        .await
                        .map_err(|retry_err| sdk_error_to_app_error(&retry_err))?
                }
                Err(err) => return Err(sdk_error_to_app_error(&err)),
            };

            let validating = matches!(
                session.status(),
                sdk::VoiceStatus::Connecting
                    | sdk::VoiceStatus::ValidatingPath
                    | sdk::VoiceStatus::Migrating
            );
            shared.attach_voice_session_for(&server_id, session);
            shared.set_voice_path_validating(&slot, validating);
            let latest_self_state = shared.current_audio_self_state();
            let needs_reconcile = {
                let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                st.desired_voice_self_state = Some(latest_self_state);
                st.last_synced_voice_self_state = Some((self_muted, self_deafened));
                latest_self_state != (self_muted, self_deafened)
            };
            if needs_reconcile {
                slot.presence_notify.notify_one();
            }
            shared.refresh_slot_snapshot(&slot, false);
            shared.emit_telemetry_if_active(&slot);
            Ok(())
        })
    }

    fn leave_voice_channel(&self, server_id: String) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let slot = shared.slot(&server_id)?;
            shared.leave_slot_voice(&slot).await
        })
    }

    fn update_self_nickname(
        &self,
        server_id: String,
        nickname: String,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (_, client) = client_for(&shared, &server_id)?;
            client
                .api()
                .me()
                .update(sdk::UpdateProfileRequest { nickname })
                .await
                .map(|_| ())
                .map_err(|err| http_error_to_app_error(&err))
        })
    }

    fn set_self_avatar(
        &self,
        server_id: String,
        avatar: Option<AvatarUploadInput>,
    ) -> BoxFuture<'_, Result<Option<String>, AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let Some(upload) = avatar else {
                client
                    .api()
                    .me()
                    .delete_avatar()
                    .await
                    .map_err(|err| http_error_to_app_error(&err))?;
                return Ok(None);
            };

            let total_bytes = upload.data.len() as u64;
            let (progress_tx, mut progress_rx) = watch::channel(sdk::UploadProgress {
                sent_bytes: 0,
                total_bytes,
            });

            shared.event_tx.send(RuntimeEvent::AvatarUploadProgress {
                server_id: server_id.clone(),
                progress: Some(0.0),
            });

            let event_tx = shared.event_tx.clone();
            let sid_for_prog = server_id.clone();
            let forwarder = shared.tokio.spawn(async move {
                while progress_rx.changed().await.is_ok() {
                    let pct = progress_rx.borrow_and_update().fraction() * 100.0;
                    event_tx.send(RuntimeEvent::AvatarUploadProgress {
                        server_id: sid_for_prog.clone(),
                        progress: Some(pct),
                    });
                }
            });

            let res = client
                .api()
                .me()
                .upload_avatar(
                    &upload.filename,
                    &upload.content_type,
                    Bytes::from(upload.data),
                    Some(progress_tx),
                )
                .await
                .map(|resp| resp.data.avatar)
                .map_err(|err| http_error_to_app_error(&err));

            let _ = forwarder.await;
            shared.event_tx.send(RuntimeEvent::AvatarUploadProgress {
                server_id: server_id.clone(),
                progress: None,
            });

            if let Ok(Some(ref media_ref)) = res {
                let media_base_url = slot
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .profile
                    .metadata
                    .media_base_url
                    .clone();
                let _ = shared
                    .avatar_cache
                    .fetch(&server_id, media_ref, &media_base_url, &client)
                    .await;
            }

            res
        })
    }

    fn sync_self_profile(&self, server_id: String) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let slot = shared.slot(&server_id)?;
            let issuer = slot
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .profile
                .auth_status
                .zephyrpass
                .as_ref()
                .map(|z| crate::zephyrpass::normalize_issuer_key(&z.issuer));
            let _ = shared.sync_slot_zephyrpass_profile(&slot).await?;
            if let Some(issuer) = issuer
                && let Some(session) = shared.zephyrpass.session_for(&issuer)
            {
                let shared_bg = Arc::clone(&shared);
                let exclude = server_id.clone();
                shared.tokio.spawn(async move {
                    shared_bg
                        .fan_out_zephyrpass_profile_sync(&session, false, Some(exclude.as_str()))
                        .await;
                });
            }
            Ok(())
        })
    }

    fn fetch_media(
        &self,
        server_id: String,
        media_ref: String,
    ) -> BoxFuture<'_, Result<AvatarAsset, AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            if server_id == GLOBAL_MEDIA_SCOPE {
                let transport = shared.external_http_transport()?;
                return shared
                    .avatar_cache
                    .fetch_external(&server_id, &media_ref, &transport)
                    .await;
            }
            let (slot, client) = client_for(&shared, &server_id)?;
            let media_base_url = slot
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .profile
                .metadata
                .media_base_url
                .clone();
            shared
                .avatar_cache
                .fetch(&server_id, &media_ref, &media_base_url, &client)
                .await
        })
    }

    fn change_self_password(
        &self,
        server_id: String,
        old_password: String,
        new_password: String,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            client
                .change_password(sdk::ChangePasswordRequest::new(old_password, new_password))
                .await
                .map_err(|err| sdk_error_to_app_error(&err))?;

            shared.detach_voice_session_for(&server_id);
            {
                let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                st.snapshot = None;
                st.known_channel_ids.clear();
                st.last_voice_stats = VoiceStats::default();
                st.profile.connection = ServerConnectionState::Revoked(
                    client_core::model::AuthRevokedReason::PasswordChanged,
                );
            }
            shared.set_initial_syncing(&slot, false);
            shared.set_voice_path_validating(&slot, false);
            shared.event_tx.send(RuntimeEvent::SnapshotUpdated {
                server_id,
                snapshot: None,
            });
            shared.emit_servers_changed();
            shared.emit_telemetry_if_active(&slot);
            Ok(())
        })
    }

    // -----------------------------------------------------------------------
    // Channel Groups, Channels & Private ACL RPCs
    // -----------------------------------------------------------------------

    fn create_group(
        &self,
        server_id: String,
        input: CreateGroupInput,
    ) -> BoxFuture<'_, Result<ChannelGroup, AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let resp = client
                .api()
                .server(&sid)
                .groups()
                .create(sdk::CreateGroupRequest {
                    name: input.name,
                    position: i64::from(input.position),
                    visibility: core_visibility_to_sdk(input.visibility),
                })
                .await
                .map_err(|err| http_error_to_app_error(&err))?;
            Ok(sdk_group_to_core(&resp.data))
        })
    }

    fn update_group(
        &self,
        server_id: String,
        input: UpdateGroupInput,
    ) -> BoxFuture<'_, Result<ChannelGroup, AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let gid = core_snowflake_to_sdk(input.group_id)?;
            let etag = parse_etag(&input.if_match)?;
            let resp = client
                .api()
                .server(&sid)
                .groups()
                .update(
                    gid,
                    &etag,
                    sdk::UpdateGroupRequest {
                        name: Some(input.name),
                        position: Some(i64::from(input.position)),
                        visibility: Some(core_visibility_to_sdk(input.visibility)),
                    },
                )
                .await
                .map_err(|err| http_error_to_app_error(&err))?;
            Ok(sdk_group_to_core(&resp.data))
        })
    }

    fn delete_group(
        &self,
        server_id: String,
        group_id: SnowflakeId,
        if_match: String,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let gid = core_snowflake_to_sdk(group_id)?;
            let etag = parse_etag(&if_match)?;
            client
                .api()
                .server(&sid)
                .groups()
                .delete(gid, &etag)
                .await
                .map(|_| ())
                .map_err(|err| http_error_to_app_error(&err))
        })
    }

    fn list_group_access(
        &self,
        server_id: String,
        group_id: SnowflakeId,
    ) -> BoxFuture<'_, Result<Vec<AccessEntry>, AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let gid = core_snowflake_to_sdk(group_id)?;
            let entries = collect_all_pages(|page| {
                let api = client.api().clone();
                let sid = sid.clone();
                async move { api.server(&sid).groups().list_access(gid, page).await }
            })
            .await?;
            Ok(entries.into_iter().map(sdk_access_entry_to_core).collect())
        })
    }

    fn add_group_access(
        &self,
        server_id: String,
        group_id: SnowflakeId,
        if_match: String,
        principal: AccessPrincipal,
    ) -> BoxFuture<'_, Result<AccessEntry, AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let gid = core_snowflake_to_sdk(group_id)?;
            let etag = parse_etag(&if_match)?;
            let principal = core_principal_to_sdk(principal)?;
            let resp = client
                .api()
                .server(&sid)
                .groups()
                .add_access(gid, &etag, principal)
                .await
                .map_err(|err| http_error_to_app_error(&err))?;
            Ok(sdk_access_entry_to_core(resp.data))
        })
    }

    fn delete_group_access(
        &self,
        server_id: String,
        group_id: SnowflakeId,
        access_id: SnowflakeId,
        if_match: String,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let gid = core_snowflake_to_sdk(group_id)?;
            let aid = core_snowflake_to_sdk(access_id)?;
            let etag = parse_etag(&if_match)?;
            client
                .api()
                .server(&sid)
                .groups()
                .delete_access(gid, aid, &etag)
                .await
                .map(|_| ())
                .map_err(|err| http_error_to_app_error(&err))
        })
    }

    fn create_channel(
        &self,
        server_id: String,
        input: CreateChannelInput,
    ) -> BoxFuture<'_, Result<Channel, AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let group_id = input.group_id.map(core_snowflake_to_sdk).transpose()?;
            let resp = client
                .api()
                .server(&sid)
                .channels()
                .create(sdk::CreateChannelRequest {
                    group_id,
                    name: input.name,
                    mode: core_channel_mode_to_sdk(input.mode),
                    temporary: input.temporary,
                    visibility: core_visibility_to_sdk(input.visibility),
                    capacity: Some(i64::from(input.capacity)),
                    position: i64::from(input.position),
                    pinned: input.pinned,
                })
                .await
                .map_err(|err| http_error_to_app_error(&err))?;
            Ok(sdk_channel_to_core(&resp.data))
        })
    }

    fn update_channel(
        &self,
        server_id: String,
        input: UpdateChannelInput,
    ) -> BoxFuture<'_, Result<Channel, AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let cid = core_snowflake_to_sdk(input.channel_id)?;
            let etag = parse_etag(&input.if_match)?;
            let group_id = input.group_id.map(core_snowflake_to_sdk).transpose()?;
            let resp = client
                .api()
                .server(&sid)
                .channels()
                .update(
                    cid,
                    &etag,
                    sdk::UpdateChannelRequest {
                        group_id: Some(group_id),
                        name: Some(input.name),
                        visibility: Some(core_visibility_to_sdk(input.visibility)),
                        capacity: Some(i64::from(input.capacity)),
                        position: Some(i64::from(input.position)),
                        pinned: Some(input.pinned),
                    },
                )
                .await
                .map_err(|err| http_error_to_app_error(&err))?;
            Ok(sdk_channel_to_core(&resp.data))
        })
    }

    fn delete_channel(
        &self,
        server_id: String,
        channel_id: SnowflakeId,
        if_match: String,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let cid = core_snowflake_to_sdk(channel_id)?;
            let etag = parse_etag(&if_match)?;
            client
                .api()
                .server(&sid)
                .channels()
                .delete(cid, &etag)
                .await
                .map(|_| ())
                .map_err(|err| http_error_to_app_error(&err))
        })
    }

    fn list_channel_access(
        &self,
        server_id: String,
        channel_id: SnowflakeId,
    ) -> BoxFuture<'_, Result<Vec<AccessEntry>, AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let cid = core_snowflake_to_sdk(channel_id)?;
            let entries = collect_all_pages(|page| {
                let api = client.api().clone();
                let sid = sid.clone();
                async move { api.server(&sid).channels().list_access(cid, page).await }
            })
            .await?;
            Ok(entries.into_iter().map(sdk_access_entry_to_core).collect())
        })
    }

    fn add_channel_access(
        &self,
        server_id: String,
        channel_id: SnowflakeId,
        if_match: String,
        principal: AccessPrincipal,
        grant_parent: bool,
    ) -> BoxFuture<'_, Result<AccessEntry, AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let cid = core_snowflake_to_sdk(channel_id)?;
            let etag = parse_etag(&if_match)?;
            let principal = core_principal_to_sdk(principal)?;
            let resp = client
                .api()
                .server(&sid)
                .channels()
                .add_access(cid, &etag, principal, grant_parent)
                .await
                .map_err(|err| http_error_to_app_error(&err))?;
            Ok(sdk_access_entry_to_core(resp.data))
        })
    }

    fn delete_channel_access(
        &self,
        server_id: String,
        channel_id: SnowflakeId,
        access_id: SnowflakeId,
        if_match: String,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let cid = core_snowflake_to_sdk(channel_id)?;
            let aid = core_snowflake_to_sdk(access_id)?;
            let etag = parse_etag(&if_match)?;
            client
                .api()
                .server(&sid)
                .channels()
                .delete_access(cid, aid, &etag)
                .await
                .map(|_| ())
                .map_err(|err| http_error_to_app_error(&err))
        })
    }

    // -----------------------------------------------------------------------
    // Members, Moderation & Invites RPCs
    // -----------------------------------------------------------------------

    fn list_users(&self, server_id: String) -> BoxFuture<'_, Result<Vec<UserDetail>, AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let users = collect_all_pages(|page| {
                let api = client.api().clone();
                let sid = sid.clone();
                async move { api.server(&sid).users().list(page).await }
            })
            .await?;
            Ok(users.into_iter().map(sdk_user_detail_to_core).collect())
        })
    }

    fn admin_update_nickname(
        &self,
        server_id: String,
        user_id: SnowflakeId,
        nickname: String,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let uid = core_snowflake_to_sdk(user_id)?;
            client
                .api()
                .server(&sid)
                .users()
                .update(
                    uid,
                    sdk::UpdateUserRequest {
                        nickname: Some(nickname),
                    },
                )
                .await
                .map(|_| ())
                .map_err(|err| http_error_to_app_error(&err))
        })
    }

    fn admin_reset_password(
        &self,
        server_id: String,
        user_id: SnowflakeId,
        new_password: String,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let uid = core_snowflake_to_sdk(user_id)?;
            client
                .api()
                .server(&sid)
                .users()
                .reset_password(uid, sdk::ResetPasswordRequest::new(new_password))
                .await
                .map(|_| ())
                .map_err(|err| http_error_to_app_error(&err))
        })
    }

    fn kick_channel_member(
        &self,
        server_id: String,
        channel_id: SnowflakeId,
        user_id: SnowflakeId,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let ch_id = core_snowflake_to_sdk(channel_id)?;
            let uid = core_snowflake_to_sdk(user_id)?;
            client
                .api()
                .server(&sid)
                .channels()
                .kick_member(ch_id, uid)
                .await
                .map(|_| ())
                .map_err(|err| http_error_to_app_error(&err))
        })
    }

    fn admin_ban_user(
        &self,
        server_id: String,
        user_id: SnowflakeId,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let uid = core_snowflake_to_sdk(user_id)?;
            client
                .api()
                .server(&sid)
                .users()
                .ban(uid)
                .await
                .map(|_| ())
                .map_err(|err| http_error_to_app_error(&err))
        })
    }

    fn admin_unban_user(
        &self,
        server_id: String,
        user_id: SnowflakeId,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let uid = core_snowflake_to_sdk(user_id)?;
            client
                .api()
                .server(&sid)
                .users()
                .unban(uid)
                .await
                .map(|_| ())
                .map_err(|err| http_error_to_app_error(&err))
        })
    }

    fn admin_delete_user(
        &self,
        server_id: String,
        user_id: SnowflakeId,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let uid = core_snowflake_to_sdk(user_id)?;
            client
                .api()
                .server(&sid)
                .users()
                .delete(uid)
                .await
                .map(|_| ())
                .map_err(|err| http_error_to_app_error(&err))
        })
    }

    fn list_invites(&self, server_id: String) -> BoxFuture<'_, Result<Vec<Invite>, AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let invites = collect_all_pages(|page| {
                let api = client.api().clone();
                let sid = sid.clone();
                async move { api.server(&sid).invites().list(page).await }
            })
            .await?;
            Ok(invites.into_iter().map(sdk_invite_to_core).collect())
        })
    }

    fn create_invite(
        &self,
        server_id: String,
        input: CreateInviteInput,
    ) -> BoxFuture<'_, Result<CreatedInvite, AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let role_key = if input.role_key.trim().is_empty() {
                None
            } else {
                Some(parse_role_key(&input.role_key)?)
            };
            let max_uses = (input.uses > 0).then(|| i64::from(input.uses));
            let duration_ms = hours_to_duration_ms(input.expires_in_hours);
            let resp = client
                .api()
                .server(&sid)
                .invites()
                .create(sdk::CreateInviteRequest {
                    role_key,
                    max_uses,
                    duration_ms,
                })
                .await
                .map_err(|err| http_error_to_app_error(&err))?;
            Ok(sdk_created_invite_to_core(resp.data))
        })
    }

    fn delete_invite(
        &self,
        server_id: String,
        invite_id: SnowflakeId,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let iid = core_snowflake_to_sdk(invite_id)?;
            client
                .api()
                .server(&sid)
                .invites()
                .delete(iid)
                .await
                .map(|_| ())
                .map_err(|err| http_error_to_app_error(&err))
        })
    }

    // -----------------------------------------------------------------------
    // RBAC Roles, Bindings, Permission Matrix & Ownership Transfer RPCs
    // -----------------------------------------------------------------------

    fn create_role(
        &self,
        server_id: String,
        key: String,
        display_name: String,
        rank: i64,
    ) -> BoxFuture<'_, Result<Role, AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let role_key = parse_role_key(&key)?;
            let resp = client
                .api()
                .server(&sid)
                .rbac()
                .create_role(sdk::CreateRoleRequest {
                    key: role_key,
                    display_name,
                    rank,
                })
                .await
                .map_err(|err| http_error_to_app_error(&err))?;
            Ok(sdk_role_to_core(&resp.data))
        })
    }

    fn update_role(
        &self,
        server_id: String,
        key: String,
        if_match: String,
        display_name: String,
        rank: Option<i64>,
    ) -> BoxFuture<'_, Result<Role, AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let role_key = parse_role_key(&key)?;
            let etag = parse_etag(&if_match)?;
            let resp = client
                .api()
                .server(&sid)
                .rbac()
                .update_role(
                    &role_key,
                    &etag,
                    sdk::UpdateRoleRequest {
                        display_name: Some(display_name),
                        rank,
                    },
                )
                .await
                .map_err(|err| http_error_to_app_error(&err))?;
            Ok(sdk_role_to_core(&resp.data))
        })
    }

    fn delete_role(
        &self,
        server_id: String,
        key: String,
        if_match: String,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let role_key = parse_role_key(&key)?;
            let etag = parse_etag(&if_match)?;
            client
                .api()
                .server(&sid)
                .rbac()
                .delete_role(&role_key, &etag)
                .await
                .map(|_| ())
                .map_err(|err| http_error_to_app_error(&err))
        })
    }

    fn list_bindings(
        &self,
        server_id: String,
    ) -> BoxFuture<'_, Result<Vec<RoleBinding>, AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let bindings = collect_all_pages(|page| {
                let api = client.api().clone();
                let sid = sid.clone();
                async move {
                    api.server(&sid)
                        .rbac()
                        .list_bindings(sdk::ListBindingsQuery {
                            user_id: None,
                            scope: None,
                            page,
                        })
                        .await
                }
            })
            .await?;
            Ok(bindings.into_iter().map(sdk_role_binding_to_core).collect())
        })
    }

    fn create_binding(
        &self,
        server_id: String,
        user_id: SnowflakeId,
        role_key: String,
        scope: ScopeRef,
    ) -> BoxFuture<'_, Result<RoleBinding, AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let uid = core_snowflake_to_sdk(user_id)?;
            let role_key = parse_role_key(&role_key)?;
            let scope = core_scope_to_sdk(scope)?;
            let resp = client
                .api()
                .server(&sid)
                .rbac()
                .create_binding(sdk::CreateBindingRequest {
                    user_id: uid,
                    role_key,
                    scope,
                })
                .await
                .map_err(|err| http_error_to_app_error(&err))?;
            Ok(sdk_role_binding_to_core(resp.data))
        })
    }

    fn delete_binding(
        &self,
        server_id: String,
        binding_id: SnowflakeId,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let bid = core_snowflake_to_sdk(binding_id)?;
            client
                .api()
                .server(&sid)
                .rbac()
                .delete_binding(bid)
                .await
                .map(|_| ())
                .map_err(|err| http_error_to_app_error(&err))
        })
    }

    fn get_permission_config(
        &self,
        server_id: String,
        scope: ScopeRef,
    ) -> BoxFuture<'_, Result<PermissionConfigView, AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let scope = core_scope_to_sdk(scope)?;
            let resp = client
                .api()
                .server(&sid)
                .rbac()
                .get_config(scope)
                .await
                .map_err(|err| http_error_to_app_error(&err))?;
            Ok(sdk_permission_config_to_core(resp.data))
        })
    }

    fn update_permission_config(
        &self,
        server_id: String,
        scope: ScopeRef,
        if_match: String,
        config: BTreeMap<String, BTreeSet<Permission>>,
    ) -> BoxFuture<'_, Result<PermissionConfigView, AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let scope = core_scope_to_sdk(scope)?;
            let etag = parse_etag(&if_match)?;
            let mut mapped: BTreeMap<sdk::RoleKey, Vec<sdk::Permission>> = BTreeMap::new();
            for (role, perms) in config {
                let role_key = parse_role_key(&role)?;
                let list = perms.into_iter().map(core_permission_to_sdk).collect();
                mapped.insert(role_key, list);
            }
            let resp = client
                .api()
                .server(&sid)
                .rbac()
                .update_config(scope, &etag, mapped)
                .await
                .map_err(|err| http_error_to_app_error(&err))?;
            Ok(sdk_permission_config_to_core(resp.data))
        })
    }

    fn reset_permission_config(
        &self,
        server_id: String,
        scope: ScopeRef,
        if_match: String,
    ) -> BoxFuture<'_, Result<PermissionConfigView, AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let scope = core_scope_to_sdk(scope)?;
            let etag = parse_etag(&if_match)?;
            let resp = client
                .api()
                .server(&sid)
                .rbac()
                .reset_config(scope, &etag)
                .await
                .map_err(|err| http_error_to_app_error(&err))?;
            Ok(sdk_permission_config_to_core(resp.data))
        })
    }

    fn transfer_ownership(
        &self,
        server_id: String,
        target_user_id: SnowflakeId,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let uid = core_snowflake_to_sdk(target_user_id)?;
            client
                .api()
                .server(&sid)
                .rbac()
                .transfer_owner(uid)
                .await
                .map(|_| ())
                .map_err(|err| http_error_to_app_error(&err))
        })
    }

    // -----------------------------------------------------------------------
    // Moderation Mutes & Server Metrics RPCs
    // -----------------------------------------------------------------------

    fn list_mutes(
        &self,
        server_id: String,
        scope: ScopeRef,
        kind_filter: Option<MuteKind>,
    ) -> BoxFuture<'_, Result<Vec<Mute>, AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let scope = core_scope_to_sdk(scope)?;
            let kind = kind_filter.map(core_mute_kind_to_sdk);
            let mutes = collect_all_pages(|page| {
                let api = client.api().clone();
                let sid = sid.clone();
                let kind = kind.clone();
                async move {
                    api.server(&sid)
                        .moderation()
                        .list(sdk::ListMutesQuery {
                            scope,
                            user_id: None,
                            kind,
                            page,
                        })
                        .await
                }
            })
            .await?;
            Ok(mutes.into_iter().map(sdk_mute_to_core).collect())
        })
    }

    fn create_mute(
        &self,
        server_id: String,
        input: CreateMuteInput,
    ) -> BoxFuture<'_, Result<Mute, AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let scope = core_scope_to_sdk(input.scope)?;
            let user_id = core_snowflake_to_sdk(input.user_id)?;
            let reason = (!input.reason.trim().is_empty()).then_some(input.reason);
            let resp = client
                .api()
                .server(&sid)
                .moderation()
                .create(sdk::CreateMuteRequest {
                    scope,
                    user_id,
                    kind: core_mute_kind_to_sdk(input.kind),
                    duration_ms: minutes_to_duration_ms(input.duration_minutes),
                    reason,
                })
                .await
                .map_err(|err| http_error_to_app_error(&err))?;
            Ok(sdk_mute_to_core(resp.data))
        })
    }

    fn update_mute(
        &self,
        server_id: String,
        mute_id: SnowflakeId,
        if_match: String,
        duration_minutes: Option<u64>,
        reason: String,
    ) -> BoxFuture<'_, Result<Mute, AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let mid = core_snowflake_to_sdk(mute_id)?;
            let etag = parse_etag(&if_match)?;
            let duration_ms = minutes_to_duration_ms(duration_minutes);
            let resp = client
                .api()
                .server(&sid)
                .moderation()
                .update(
                    mid,
                    &etag,
                    sdk::UpdateMuteRequest {
                        reason: Some(reason),
                        duration_ms,
                        clear_expiry: duration_ms.is_none(),
                    },
                )
                .await
                .map_err(|err| http_error_to_app_error(&err))?;
            Ok(sdk_mute_to_core(resp.data))
        })
    }

    fn delete_mute(
        &self,
        server_id: String,
        mute_id: SnowflakeId,
        if_match: String,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (slot, client) = client_for(&shared, &server_id)?;
            let sid = resolve_server_id(&slot, &client)?;
            let mid = core_snowflake_to_sdk(mute_id)?;
            let etag = parse_etag(&if_match)?;
            client
                .api()
                .server(&sid)
                .moderation()
                .delete(mid, &etag)
                .await
                .map(|_| ())
                .map_err(|err| http_error_to_app_error(&err))
        })
    }

    fn get_metrics(&self, server_id: String) -> BoxFuture<'_, Result<ServerMetrics, AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let (_, client) = client_for(&shared, &server_id)?;
            let resp = client
                .api()
                .admin_metrics()
                .await
                .map_err(|err| http_error_to_app_error(&err))?;
            Ok(sdk_server_metrics_to_core(&resp.data))
        })
    }

    fn update_state(&self) -> AppUpdateState {
        self.shared.updater.state()
    }

    fn check_for_updates(&self) {
        self.shared.updater.trigger_check(&self.shared);
    }

    fn schedule_apply_pending_update_and_restart(&self) -> BoxFuture<'_, Result<(), AppError>> {
        let shared = Arc::clone(&self.shared);
        on_tokio(&self.shared, async move {
            let preference = shared.settings.snapshot().update_source;
            let updater = Arc::clone(&shared.updater);
            tokio::task::spawn_blocking(move || {
                updater.schedule_apply_pending_update_and_restart(preference)
            })
            .await
            .map_err(|err| AppError::Internal(err.to_string()))?
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_helpers_convert_relative_minutes_and_hours_and_skip_zero() {
        assert_eq!(minutes_to_duration_ms(None), None);
        assert_eq!(minutes_to_duration_ms(Some(0)), None);
        assert_eq!(minutes_to_duration_ms(Some(10)), Some(600_000));

        assert_eq!(hours_to_duration_ms(None), None);
        assert_eq!(hours_to_duration_ms(Some(0)), None);
        assert_eq!(hours_to_duration_ms(Some(2)), Some(7_200_000));
    }
}
