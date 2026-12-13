//! Per-server SDK client lifecycle, metadata probing, and realtime event pumping.

use crate::activity_fsm::PublishedActivity;
use crate::audio_engine::AudioEngine;
use crate::avatar_cache::AvatarCache;
use crate::convert::{
    card_to_sdk, sdk_auth_revoked_reason, sdk_error_to_app_error, sdk_metadata_to_core,
    sdk_state_to_snapshot, sdk_voice_stats_to_core,
};
use crate::credentials::PlatformCredentialStore;
use crate::persistence::{PersistedRegistry, PersistedServerEntry, SettingsStore, save_registry};
use crate::presence_sync::spawn_server_presence_sync;
use client_core::model::{
    ActivityPrivacy, AppError, AuthStatus, DEFAULT_AVATAR_BASE_PATH, DesktopAudioSourceEntry,
    PresenceStatus, RegistrationMode, ServerCard, ServerConnectionState, ServerMetadata,
    ServerProfile, ServerSnapshot, SnowflakeId, UserPresence, VoiceEndpoint, VoiceStats,
};
use client_core::runtime::{EventSender, RuntimeEvent, VoiceTelemetry, WatchSender};
use client_platform::{AudioDeviceInventory, PlatformBundle};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex, RwLock};
use tokio::runtime::Handle as TokioHandle;
use tokio::sync::{Notify, oneshot};
use tokio::task::JoinHandle;
use zephyrvox_sdk as sdk;
use zephyrvox_sdk::transport::http::HttpTransport;
use zephyrvox_sdk::transport::realtime::WebSocketConnector;

/// Shared state coordinated across [`crate::SdkRuntime`], per-server pumps, and platform bridges.
pub struct RuntimeShared {
    /// Handle to the dedicated lean Tokio worker runtime.
    pub tokio: TokioHandle,
    /// Platform capability bundle (storage, secrets, tray, hotkeys, capture, activity, power).
    pub platform: PlatformBundle,
    /// Abstract local audio engine (stubbed until AudioKit lands).
    pub audio: Arc<dyn AudioEngine>,
    /// Stable client device identifier persisted in `servers.json`.
    pub device_id: String,
    /// Path to `servers.json` for atomic profile persistence (`None` if storage unavailable).
    pub registry_path: Option<PathBuf>,
    /// Coalesced persistence store for client-local preferences (`settings.json`).
    pub(crate) settings: Arc<SettingsStore>,
    /// Disk-backed, singleflight-deduplicated cache for downloaded avatar images.
    pub(crate) avatar_cache: Arc<AvatarCache>,
    /// Optional injected HTTP transport override (used by `zephyrvox-testkit` tests).
    pub http_transport: Option<Arc<dyn HttpTransport>>,
    /// Optional injected WebSocket connector override (used by `zephyrvox-testkit` tests).
    pub ws_connector: Option<Arc<dyn WebSocketConnector>>,
    /// Reliable ordered event channel feeding the GPUI foreground actor.
    pub event_tx: EventSender<RuntimeEvent>,
    /// Latest-only droppable telemetry watch feeding the GPUI voice HUD.
    pub telemetry_tx: WatchSender<VoiceTelemetry>,
    /// Ordered registry of saved servers and the currently focused server ID.
    pub registry: RwLock<ServerRegistryState>,
    /// Serializes atomic `servers.json` writes across background tasks.
    pub persist_lock: StdMutex<()>,
    /// Latest snapshot of OS audio input and output endpoints (hydrated on boot and hot-plug).
    pub audio_devices: RwLock<AudioDeviceInventory>,
    /// Global throttled activity output from the cross-platform `ActivityFsm`.
    pub published_activity: RwLock<Option<PublishedActivity>>,
    /// Coordinator command channel used to forward power/wake transitions to `ActivityFsm`.
    pub activity_cmd_tx: StdMutex<
        Option<tokio::sync::mpsc::UnboundedSender<crate::presence_sync::ActivityCoordinatorCmd>>,
    >,
    /// Latest enumerated running desktop windows eligible for process loopback capture.
    pub running_audio_windows: RwLock<Vec<DesktopAudioSourceEntry>>,
}

/// In-memory ordered map of live [`ServerSlot`] entries.
#[derive(Default)]
pub struct ServerRegistryState {
    /// Display order of saved server IDs.
    pub order: Vec<String>,
    /// Live server slots indexed by local server ID.
    pub slots: BTreeMap<String, Arc<ServerSlot>>,
    /// Currently focused server ID reported by the UI shell.
    pub active_server_id: Option<String>,
}

/// Live container owning one saved server's `zephyrvox_sdk::Client` and projected UI state.
pub struct ServerSlot {
    /// Stable local profile identifier (`srv-...`).
    pub id: String,
    /// Synchronized mutable state (short critical sections; never held across `.await`).
    pub state: StdMutex<ServerSlotState>,
    /// Wakes the per-server presence reconciler whenever config, status, activity, or link changes.
    pub presence_notify: Notify,
}

/// Mutable state stored inside [`ServerSlot`].
pub struct ServerSlotState {
    /// Current public profile projected to the UI server rail and onboarding screens.
    pub profile: ServerProfile,
    /// Active SDK client handle for this server.
    pub client: sdk::Client,
    /// Monotonic client generation preventing stale event pumps from clobbering rebuilt clients.
    pub client_gen: u64,
    /// Server SPKI fingerprint observed on the last `TlsPinMismatch` failure.
    pub presented_fingerprint: Option<String>,
    /// Latest immutable projected UI snapshot (`None` when unauthenticated or syncing cold).
    pub snapshot: Option<Arc<ServerSnapshot>>,
    /// Known visible channel IDs used to detect `ChannelVisibilityRevoked` on snapshot replacement.
    pub known_channel_ids: BTreeSet<SnowflakeId>,
    /// Most recent merged `voice.stats` payload for this server.
    pub last_voice_stats: VoiceStats,
    /// Whether initial cold-start sync skeleton is currently active.
    pub initial_syncing: bool,
    /// Whether post-join UDP path validation indicator is currently active.
    pub voice_path_validating: bool,
    /// Background event pump task for the active `client`.
    pub pump_task: Option<JoinHandle<()>>,
    /// Sequential per-server `presence.set` reconciliation task for the active `client`.
    pub presence_task: Option<JoinHandle<()>>,
    /// User-configured activity visibility preference for this server (persisted in `servers.json`).
    pub activity_privacy: ActivityPrivacy,
    /// Explicitly chosen online availability status (`None` tracks initial snapshot status).
    pub desired_status: Option<PresenceStatus>,
    /// One-shot callers awaiting confirmation for an explicit `set_presence_status` update.
    pub status_ack_waiters: Vec<oneshot::Sender<Result<(), AppError>>>,
    /// Last presence payload confirmed by `command.ok` (or matched to initial snapshot) on this WS session.
    pub last_synced_projection: Option<UserPresence>,
}

impl ServerSlotState {
    /// Resolves the desired [`PresenceStatus`] to project for this server.
    pub fn effective_status(&self) -> PresenceStatus {
        self.desired_status
            .or_else(|| self.snapshot.as_ref().map(|s| s.self_state.presence.status))
            .unwrap_or(PresenceStatus::Online)
    }

    /// Fails all pending explicit status callers with `err` (for disconnects/teardown).
    pub fn fail_status_waiters(&mut self, err: AppError) {
        for tx in self.status_ack_waiters.drain(..) {
            let _ = tx.send(Err(err.clone()));
        }
    }

    /// Aborts background event pump and presence reconciliation tasks owned by this slot generation.
    pub fn abort_tasks(&mut self) {
        self.fail_status_waiters(AppError::NotConnected);
        if let Some(task) = self.pump_task.take() {
            task.abort();
        }
        if let Some(task) = self.presence_task.take() {
            task.abort();
        }
    }
}

/// Outcome of probing a server's `GET /api/v1/metadata` endpoint.
#[derive(Debug)]
pub enum ProbeOutcome {
    /// Metadata matched Protocol v1 and was installed on the profile.
    Ok(Arc<sdk::Metadata>),
    /// Server reported an incompatible protocol version; profile marked `ProtocolMismatch`.
    ProtocolMismatch,
    /// TLS SPKI pin verification failed; profile marked `FingerprintMismatch`.
    FingerprintMismatch,
    /// Generic transport, DNS, or HTTP error.
    Failed(AppError),
}

impl RuntimeShared {
    /// Builds a default placeholder [`ServerProfile`] before metadata has been fetched.
    pub fn placeholder_profile(
        id: String,
        display_name: Option<String>,
        card: ServerCard,
        initial_connection: ServerConnectionState,
    ) -> ServerProfile {
        let fallback_name = display_name
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| format!("{}:{}", card.host, card.port));
        ServerProfile {
            id,
            display_name: fallback_name,
            card: card.clone(),
            connection: initial_connection,
            auth_status: AuthStatus {
                registration_mode: RegistrationMode::Open,
                activation_required: false,
            },
            metadata: ServerMetadata {
                protocol_version: u32::from(sdk::PROTOCOL_VERSION),
                avatar_base_path: DEFAULT_AVATAR_BASE_PATH.to_owned(),
                voice_endpoint: VoiceEndpoint {
                    host: card.host,
                    port: card.port,
                },
                features: Vec::new(),
            },
        }
    }

    /// Constructs a fresh `(sdk::Client, sdk::EventStream)` wired to `PlatformCredentialStore`,
    /// the lean Tokio handle, and any test transport overrides.
    pub fn build_sdk_client(
        &self,
        server_id: &str,
        card: &ServerCard,
    ) -> Result<(sdk::Client, sdk::EventStream), AppError> {
        let sdk_card = card_to_sdk(card)?;
        let cred_store = Arc::new(PlatformCredentialStore::new(
            server_id.to_owned(),
            Arc::clone(&self.platform.secrets),
        ));
        let mut cfg = sdk::ClientConfig::new(sdk_card)
            .with_device_id(self.device_id.clone())
            .with_credential_store(cred_store)
            .with_runtime(self.tokio.clone())
            .with_auto_rejoin_voice(true);
        if let Some(transport) = &self.http_transport {
            cfg = cfg.with_http_transport(Arc::clone(transport));
        }
        if let Some(connector) = &self.ws_connector {
            cfg = cfg.with_ws_connector(Arc::clone(connector));
        }
        sdk::Client::new(cfg).map_err(|err| sdk_error_to_app_error(&err))
    }

    /// Looks up a live [`ServerSlot`] by local `server_id`.
    pub fn slot(&self, server_id: &str) -> Result<Arc<ServerSlot>, AppError> {
        self.registry
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .slots
            .get(server_id)
            .cloned()
            .ok_or(AppError::NotFound)
    }

    /// Returns all saved [`ServerProfile`] values in display order without nesting locks.
    pub fn all_profiles(&self) -> Vec<ServerProfile> {
        let ordered_slots: Vec<Arc<ServerSlot>> = {
            let reg = self.registry.read().unwrap_or_else(|e| e.into_inner());
            reg.order
                .iter()
                .filter_map(|id| reg.slots.get(id).cloned())
                .collect()
        };
        ordered_slots
            .into_iter()
            .map(|slot| {
                slot.state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .profile
                    .clone()
            })
            .collect()
    }

    /// Returns all currently active [`ServerSlot`] handles in display order.
    pub fn all_slots(&self) -> Vec<Arc<ServerSlot>> {
        let reg = self.registry.read().unwrap_or_else(|e| e.into_inner());
        reg.order
            .iter()
            .filter_map(|id| reg.slots.get(id).cloned())
            .collect()
    }

    /// Broadcasts the current ordered [`ServerProfile`] list to the UI shell.
    pub fn emit_servers_changed(&self) {
        self.event_tx
            .send(RuntimeEvent::ServersChanged(self.all_profiles()));
    }

    /// Persists the current ordered server list and `device_id` atomically to `servers.json`.
    pub fn persist_registry(&self) {
        let Some(path) = &self.registry_path else {
            return;
        };
        let _guard = self.persist_lock.lock().unwrap_or_else(|e| e.into_inner());
        let ordered_slots = self.all_slots();
        let servers = ordered_slots
            .into_iter()
            .map(|slot| {
                let st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                PersistedServerEntry {
                    id: st.profile.id.clone(),
                    display_name: Some(st.profile.display_name.clone()),
                    card: st.profile.card.clone(),
                    activity_privacy: st.activity_privacy,
                }
            })
            .collect();
        let persisted = PersistedRegistry {
            version: 1,
            device_id: self.device_id.clone(),
            servers,
        };
        if let Err(err) = save_registry(path, &persisted) {
            tracing::warn!(
                target: "client_runtime::persistence",
                %err,
                "failed to persist servers.json"
            );
        }
    }

    /// Reports whether `server_id` is currently focused in the UI shell.
    pub fn is_active_server(&self, server_id: &str) -> bool {
        self.registry
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .active_server_id
            .as_deref()
            == Some(server_id)
    }

    /// Emits latest [`VoiceTelemetry`] for `slot` if it is currently the focused server.
    pub fn emit_telemetry_if_active(&self, slot: &ServerSlot) {
        if !self.is_active_server(&slot.id) {
            return;
        }
        let telemetry = build_voice_telemetry(slot);
        self.telemetry_tx.send_replace(telemetry);
    }

    /// Emits an empty [`VoiceTelemetry`] frame when no server is active or the active server was removed.
    pub fn emit_empty_telemetry(&self) {
        self.telemetry_tx.send_replace(VoiceTelemetry::default());
    }

    /// Re-projects `client.snapshot()` into `slot.state.snapshot`, updates `profile.display_name`
    /// if changed, and emits `SnapshotUpdated` (plus `ServersChanged` if server name changed).
    pub fn refresh_slot_snapshot(&self, slot: &ServerSlot, detect_revoked: bool) {
        let mut revoked_channels = Vec::new();
        let mut name_changed = false;
        let projected_opt = {
            let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            let sdk_snap = st.client.snapshot();
            let projected = sdk_snap.map(|client_state| {
                let voice_session = st.client.voice_session();
                let voice_status = st.client.voice_status();
                let active_streams = st.client.active_voice_streams();
                let control_id = st.client.control_connection_id();
                let snap = sdk_state_to_snapshot(
                    &client_state,
                    control_id,
                    &self.device_id,
                    voice_session.as_ref(),
                    voice_status,
                    &active_streams,
                    &st.last_voice_stats,
                );
                Arc::new(snap)
            });

            if let Some(snap) = &projected {
                let next_channel_ids: BTreeSet<SnowflakeId> =
                    snap.channels.iter().map(|c| c.id).collect();
                if detect_revoked && st.snapshot.is_some() {
                    for old_id in &st.known_channel_ids {
                        if !next_channel_ids.contains(old_id) {
                            revoked_channels.push(*old_id);
                        }
                    }
                }
                st.known_channel_ids = next_channel_ids;
                if !snap.server_name.trim().is_empty()
                    && st.profile.display_name != snap.server_name
                {
                    st.profile.display_name = snap.server_name.clone();
                    name_changed = true;
                }
            } else {
                st.known_channel_ids.clear();
            }

            st.snapshot = projected.clone();
            projected
        };

        for channel_id in revoked_channels {
            self.event_tx.send(RuntimeEvent::ChannelVisibilityRevoked {
                server_id: slot.id.clone(),
                channel_id,
            });
        }
        self.event_tx.send(RuntimeEvent::SnapshotUpdated {
            server_id: slot.id.clone(),
            snapshot: projected_opt,
        });
        if name_changed {
            self.persist_registry();
            self.emit_servers_changed();
        }
    }

    /// Updates `initial_syncing` for `slot` and emits `InitialSyncChanged` only on transition.
    pub fn set_initial_syncing(&self, slot: &ServerSlot, syncing: bool) {
        let changed = {
            let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.initial_syncing == syncing {
                false
            } else {
                st.initial_syncing = syncing;
                true
            }
        };
        if changed {
            self.event_tx.send(RuntimeEvent::InitialSyncChanged {
                server_id: slot.id.clone(),
                syncing,
            });
        }
    }

    /// Updates `voice_path_validating` for `slot` and emits `VoicePathValidatingChanged` only on transition.
    pub fn set_voice_path_validating(&self, slot: &ServerSlot, validating: bool) {
        let changed = {
            let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.voice_path_validating == validating {
                false
            } else {
                st.voice_path_validating = validating;
                true
            }
        };
        if changed {
            self.event_tx
                .send(RuntimeEvent::VoicePathValidatingChanged {
                    server_id: slot.id.clone(),
                    validating,
                });
        }
    }

    /// Spawns the background Tokio pump bridging `EventStream`, `active_voice_streams_rx`, and
    /// `voice_status_rx` into `RuntimeEvent` and `VoiceTelemetry` for `slot`.
    pub fn spawn_server_pump(
        self: &Arc<Self>,
        slot: Arc<ServerSlot>,
        my_gen: u64,
        client: sdk::Client,
        mut events: sdk::EventStream,
    ) {
        let shared = Arc::clone(self);
        let slot_for_task = Arc::clone(&slot);
        let sync_client = client.clone();
        let handle = self.tokio.spawn(async move {
            let mut active_streams_rx = client.active_voice_streams_rx();
            let mut voice_status_rx = client.voice_status_rx();
            // Mark current watch values as seen so the loop only wakes on genuine transitions.
            active_streams_rx.borrow_and_update();
            voice_status_rx.borrow_and_update();

            loop {
                tokio::select! {
                    maybe_ev = events.recv() => {
                        let Some(ev) = maybe_ev else {
                            break;
                        };
                        if !is_current_gen(&slot_for_task, my_gen) {
                            break;
                        }
                        handle_client_event(&shared, &slot_for_task, my_gen, ev);
                    }
                    changed = active_streams_rx.changed() => {
                        if changed.is_err() || !is_current_gen(&slot_for_task, my_gen) {
                            break;
                        }
                        active_streams_rx.borrow_and_update();
                        shared.emit_telemetry_if_active(&slot_for_task);
                    }
                    changed = voice_status_rx.changed() => {
                        if changed.is_err() || !is_current_gen(&slot_for_task, my_gen) {
                            break;
                        }
                        let status = *voice_status_rx.borrow_and_update();
                        let validating = matches!(
                            status,
                            sdk::VoiceStatus::Connecting
                                | sdk::VoiceStatus::ValidatingPath
                                | sdk::VoiceStatus::Migrating
                        );
                        shared.set_voice_path_validating(&slot_for_task, validating);
                        shared.refresh_slot_snapshot(&slot_for_task, false);
                        shared.emit_telemetry_if_active(&slot_for_task);
                    }
                }
            }
        });

        let presence_handle =
            spawn_server_presence_sync(self, Arc::clone(&slot), my_gen, sync_client);
        let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.client_gen == my_gen {
            if let Some(prev) = st.pump_task.replace(handle) {
                prev.abort();
            }
            if let Some(prev) = st.presence_task.replace(presence_handle) {
                prev.abort();
            }
        } else {
            handle.abort();
            presence_handle.abort();
        }
    }

    /// Probes `GET /api/v1/metadata` on `slot`, enforces [`sdk::PROTOCOL_VERSION`], captures any
    /// TLS SPKI pin mismatch, and updates `slot.state.profile`.
    pub async fn probe_slot(&self, slot: &Arc<ServerSlot>) -> ProbeOutcome {
        let (client, my_gen) = {
            let st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            (st.client.clone(), st.client_gen)
        };

        match client.probe().await {
            Ok(meta) => {
                if meta.protocol_version != sdk::PROTOCOL_VERSION {
                    let server_version = u32::from(meta.protocol_version);
                    let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                    if st.client_gen == my_gen {
                        let (auth_status, server_meta) = sdk_metadata_to_core(&meta);
                        if !meta.server.name.trim().is_empty() {
                            st.profile.display_name = meta.server.name.clone();
                        }
                        st.profile.auth_status = auth_status;
                        st.profile.metadata = server_meta;
                        st.profile.connection =
                            ServerConnectionState::ProtocolMismatch { server_version };
                        st.presented_fingerprint = None;
                    }
                    return ProbeOutcome::ProtocolMismatch;
                }

                let (auth_status, server_meta) = sdk_metadata_to_core(&meta);
                let mut name_updated = false;
                {
                    let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                    if st.client_gen == my_gen {
                        if !meta.server.name.trim().is_empty()
                            && st.profile.display_name != meta.server.name
                        {
                            st.profile.display_name = meta.server.name.clone();
                            name_updated = true;
                        }
                        st.profile.auth_status = auth_status.clone();
                        st.profile.metadata = server_meta;
                        st.presented_fingerprint = None;
                        if auth_status.activation_required {
                            st.profile.connection = ServerConnectionState::ActivationRequired;
                        } else if matches!(
                            st.profile.connection,
                            ServerConnectionState::ActivationRequired
                                | ServerConnectionState::FingerprintMismatch { .. }
                                | ServerConnectionState::ProtocolMismatch { .. }
                        ) {
                            st.profile.connection = ServerConnectionState::Unauthenticated;
                        }
                    }
                }
                if name_updated {
                    self.persist_registry();
                }
                ProbeOutcome::Ok(meta)
            }
            Err(err) => {
                if let Some((expected, actual)) = err.tls_pin_mismatch() {
                    let expected_hex = expected.to_hex();
                    let received_hex = actual.to_hex();
                    {
                        let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                        if st.client_gen == my_gen {
                            st.presented_fingerprint = Some(received_hex.clone());
                            st.profile.connection = ServerConnectionState::FingerprintMismatch {
                                expected: expected_hex.clone(),
                                received: received_hex.clone(),
                            };
                            st.snapshot = None;
                        }
                    }
                    return ProbeOutcome::FingerprintMismatch;
                }
                ProbeOutcome::Failed(sdk_error_to_app_error(&err))
            }
        }
    }

    /// Runs cold-start probe + automatic session resumption for a persisted server slot.
    pub async fn bootstrap_persisted_slot(self: Arc<Self>, slot: Arc<ServerSlot>) {
        match self.probe_slot(&slot).await {
            ProbeOutcome::Ok(meta) => {
                if meta.auth.activation_required {
                    self.set_initial_syncing(&slot, false);
                    self.emit_servers_changed();
                    return;
                }
                let client = {
                    let st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.client.clone()
                };
                match client.api().current_token_pair().await {
                    Ok(Some(_)) => {
                        self.set_initial_syncing(&slot, true);
                        {
                            let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                            st.profile.connection = ServerConnectionState::Syncing;
                        }
                        self.emit_servers_changed();
                        if let Err(err) = client.connect().await {
                            tracing::warn!(
                                target: "client_runtime::bootstrap",
                                server_id = %slot.id,
                                %err,
                                "failed to resume persisted session"
                            );
                            self.set_initial_syncing(&slot, false);
                            let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                            st.profile.connection = ServerConnectionState::Unauthenticated;
                            drop(st);
                            self.emit_servers_changed();
                        }
                    }
                    Ok(None) | Err(_) => {
                        self.set_initial_syncing(&slot, false);
                        {
                            let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                            st.profile.connection = ServerConnectionState::Unauthenticated;
                        }
                        self.emit_servers_changed();
                    }
                }
            }
            ProbeOutcome::ProtocolMismatch | ProbeOutcome::FingerprintMismatch => {
                self.set_initial_syncing(&slot, false);
                self.emit_servers_changed();
            }
            ProbeOutcome::Failed(err) => {
                tracing::warn!(
                    target: "client_runtime::bootstrap",
                    server_id = %slot.id,
                    %err,
                    "initial metadata probe failed; server remains offline"
                );
                self.set_initial_syncing(&slot, false);
                let has_tokens = self
                    .platform
                    .secrets
                    .load_tokens(&slot.id)
                    .ok()
                    .flatten()
                    .is_some();
                {
                    let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.profile.connection = if has_tokens {
                        ServerConnectionState::Reconnecting
                    } else {
                        ServerConnectionState::Unauthenticated
                    };
                }
                self.emit_servers_changed();
            }
        }
    }

    /// Replaces `slot`'s underlying `zephyrvox_sdk::Client` with a newly configured card, tearing
    /// down the prior pump and client safely.
    pub fn rebuild_slot_client(
        self: &Arc<Self>,
        slot: &Arc<ServerSlot>,
        new_card: ServerCard,
    ) -> Result<(), AppError> {
        let (new_client, new_events) = self.build_sdk_client(&slot.id, &new_card)?;
        let (old_client, new_gen) = {
            let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            st.client_gen = st.client_gen.wrapping_add(1).max(1);
            let next_gen = st.client_gen;
            st.abort_tasks();
            let old_client = std::mem::replace(&mut st.client, new_client.clone());
            st.profile.card = new_card;
            st.profile.connection = ServerConnectionState::Unauthenticated;
            st.presented_fingerprint = None;
            st.snapshot = None;
            st.known_channel_ids.clear();
            st.last_voice_stats = VoiceStats::default();
            st.initial_syncing = false;
            st.voice_path_validating = false;
            st.last_synced_projection = None;
            (old_client, next_gen)
        };
        self.audio.attach_voice_session(None);
        drop(old_client);

        self.spawn_server_pump(Arc::clone(slot), new_gen, new_client, new_events);
        self.event_tx.send(RuntimeEvent::SnapshotUpdated {
            server_id: slot.id.clone(),
            snapshot: None,
        });
        Ok(())
    }
}

fn is_current_gen(slot: &ServerSlot, expected_gen: u64) -> bool {
    slot.state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .client_gen
        == expected_gen
}

fn build_voice_telemetry(slot: &ServerSlot) -> VoiceTelemetry {
    let (client, stats) = {
        let st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
        (st.client.clone(), st.last_voice_stats.clone())
    };
    let active = client.active_voice_streams();
    let speaking_users = active
        .speakers(sdk::StreamTypeId::MIC)
        .map(|set| {
            set.iter()
                .copied()
                .map(crate::convert::sdk_snowflake_to_core)
                .collect()
        })
        .unwrap_or_default();
    let desktop_audio_users = active
        .speakers(sdk::StreamTypeId::DESKTOP_AUDIO)
        .map(|set| {
            set.iter()
                .copied()
                .map(crate::convert::sdk_snowflake_to_core)
                .collect()
        })
        .unwrap_or_default();
    let stats_opt = client.voice_session().map(|sess| {
        let mut merged = stats;
        if merged.latency_ms == 0
            && let Some(rtt) = sess.metrics().rtt_ms
        {
            merged.latency_ms = i64::from(rtt);
        }
        merged
    });
    VoiceTelemetry {
        server_id: slot.id.clone(),
        speaking_users,
        desktop_audio_users,
        stats: stats_opt,
    }
}

fn handle_client_event(
    shared: &Arc<RuntimeShared>,
    slot: &Arc<ServerSlot>,
    my_gen: u64,
    event: sdk::ClientEvent,
) {
    match event {
        sdk::ClientEvent::ConnectionStatusChanged(status) => {
            let (conn_changed, syncing_now) = {
                let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.client_gen != my_gen {
                    return;
                }
                let next_conn = match status {
                    sdk::ConnectionStatus::Live => Some(ServerConnectionState::Ready),
                    sdk::ConnectionStatus::Connecting | sdk::ConnectionStatus::Syncing => {
                        Some(ServerConnectionState::Syncing)
                    }
                    sdk::ConnectionStatus::Reconnecting => {
                        Some(ServerConnectionState::Reconnecting)
                    }
                    sdk::ConnectionStatus::Disconnected => match st.profile.connection {
                        ServerConnectionState::Revoked(_)
                        | ServerConnectionState::ActivationRequired
                        | ServerConnectionState::FingerprintMismatch { .. }
                        | ServerConnectionState::ProtocolMismatch { .. } => None,
                        _ => Some(ServerConnectionState::Unauthenticated),
                    },
                    sdk::ConnectionStatus::Closed => None,
                };
                let conn_changed = if let Some(next) = next_conn
                    && st.profile.connection != next
                {
                    st.profile.connection = next;
                    true
                } else {
                    false
                };
                let syncing_now = matches!(
                    status,
                    sdk::ConnectionStatus::Connecting | sdk::ConnectionStatus::Syncing
                ) && st.snapshot.is_none();
                (conn_changed, syncing_now)
            };
            shared.set_initial_syncing(slot, syncing_now);
            if conn_changed {
                shared.emit_servers_changed();
            }
            if status == sdk::ConnectionStatus::Live {
                slot.presence_notify.notify_one();
            }
        }
        sdk::ClientEvent::Ready { .. } => {
            shared.refresh_slot_snapshot(slot, false);
            slot.presence_notify.notify_one();
        }
        sdk::ClientEvent::SnapshotReplaced => {
            shared.set_initial_syncing(slot, false);
            shared.refresh_slot_snapshot(slot, true);
            shared.emit_telemetry_if_active(slot);
            slot.presence_notify.notify_one();
        }
        sdk::ClientEvent::State(_) => {
            shared.refresh_slot_snapshot(slot, false);
        }
        sdk::ClientEvent::Voice(voice_ev) => match voice_ev {
            sdk::VoiceEvent::Joined { session, .. }
            | sdk::VoiceEvent::Moved { session, .. }
            | sdk::VoiceEvent::Attached { session, .. } => {
                let validating = matches!(
                    session.status(),
                    sdk::VoiceStatus::Connecting
                        | sdk::VoiceStatus::ValidatingPath
                        | sdk::VoiceStatus::Migrating
                );
                shared.audio.attach_voice_session(Some(session));
                shared.set_voice_path_validating(slot, validating);
                shared.refresh_slot_snapshot(slot, false);
                shared.emit_telemetry_if_active(slot);
            }
            sdk::VoiceEvent::Left { .. } | sdk::VoiceEvent::Revoked { .. } => {
                shared.audio.attach_voice_session(None);
                {
                    let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.last_voice_stats = VoiceStats::default();
                }
                shared.set_voice_path_validating(slot, false);
                shared.refresh_slot_snapshot(slot, false);
                shared.emit_telemetry_if_active(slot);
            }
            sdk::VoiceEvent::StatusChanged { status, .. } => {
                let validating = matches!(
                    status,
                    sdk::VoiceStatus::Connecting
                        | sdk::VoiceStatus::ValidatingPath
                        | sdk::VoiceStatus::Migrating
                );
                shared.set_voice_path_validating(slot, validating);
                shared.refresh_slot_snapshot(slot, false);
                shared.emit_telemetry_if_active(slot);
            }
        },
        sdk::ClientEvent::VoiceStats(stats) => {
            {
                let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                let rtt_ms = st.client.voice_session().and_then(|s| s.metrics().rtt_ms);
                st.last_voice_stats = sdk_voice_stats_to_core(&stats, rtt_ms);
            }
            shared.emit_telemetry_if_active(slot);
        }
        sdk::ClientEvent::Disconnected { will_reconnect, .. } => {
            {
                let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.client_gen != my_gen {
                    return;
                }
                st.last_synced_projection = None;
                st.fail_status_waiters(AppError::NotConnected);
            }
            if will_reconnect {
                let changed = {
                    let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                    if st.profile.connection != ServerConnectionState::Reconnecting {
                        st.profile.connection = ServerConnectionState::Reconnecting;
                        true
                    } else {
                        false
                    }
                };
                if changed {
                    shared.emit_servers_changed();
                }
            }
        }
        sdk::ClientEvent::AuthRevoked(reason) => {
            shared.audio.attach_voice_session(None);
            let mapped = sdk_auth_revoked_reason(&reason);
            {
                let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.client_gen != my_gen {
                    return;
                }
                st.profile.connection = ServerConnectionState::Revoked(mapped);
                st.snapshot = None;
                st.known_channel_ids.clear();
                st.last_voice_stats = VoiceStats::default();
                st.last_synced_projection = None;
                st.fail_status_waiters(AppError::NotConnected);
            }
            shared.set_initial_syncing(slot, false);
            shared.set_voice_path_validating(slot, false);
            shared.event_tx.send(RuntimeEvent::SnapshotUpdated {
                server_id: slot.id.clone(),
                snapshot: None,
            });
            shared.emit_servers_changed();
            shared.emit_telemetry_if_active(slot);
        }
        sdk::ClientEvent::Closed(close_reason) => {
            let mut clear_snapshot = false;
            let mut changed = false;
            {
                let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.client_gen != my_gen {
                    return;
                }
                st.last_synced_projection = None;
                st.fail_status_waiters(AppError::NotConnected);
                let next_conn = match &close_reason {
                    sdk::CloseReason::TlsPinMismatch { expected, actual } => {
                        let expected_hex = expected.to_hex();
                        let received_hex = actual.to_hex();
                        st.presented_fingerprint = Some(received_hex.clone());
                        clear_snapshot = true;
                        Some(ServerConnectionState::FingerprintMismatch {
                            expected: expected_hex,
                            received: received_hex,
                        })
                    }
                    sdk::CloseReason::AuthRevoked(reason) => {
                        clear_snapshot = true;
                        Some(ServerConnectionState::Revoked(sdk_auth_revoked_reason(
                            reason,
                        )))
                    }
                    sdk::CloseReason::AuthExpired(_) => {
                        clear_snapshot = true;
                        Some(ServerConnectionState::Unauthenticated)
                    }
                    sdk::CloseReason::ClientDisconnected | sdk::CloseReason::Shutdown => None,
                    _ => Some(ServerConnectionState::Reconnecting),
                };
                if let Some(next) = next_conn
                    && st.profile.connection != next
                {
                    st.profile.connection = next;
                    changed = true;
                }
                if clear_snapshot {
                    st.snapshot = None;
                    st.known_channel_ids.clear();
                    st.last_voice_stats = VoiceStats::default();
                }
            }
            shared.set_initial_syncing(slot, false);
            if clear_snapshot {
                shared.audio.attach_voice_session(None);
                shared.set_voice_path_validating(slot, false);
                shared.event_tx.send(RuntimeEvent::SnapshotUpdated {
                    server_id: slot.id.clone(),
                    snapshot: None,
                });
                shared.emit_telemetry_if_active(slot);
            }
            if changed {
                shared.emit_servers_changed();
            }
        }
        sdk::ClientEvent::Error(err) => {
            tracing::warn!(
                target: "client_runtime::pump",
                server_id = %slot.id,
                %err,
                "background SDK error"
            );
        }
    }
}
