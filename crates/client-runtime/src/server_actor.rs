//! Per-server SDK client lifecycle, metadata probing, and realtime event pumping.

use crate::activity_fsm::PublishedActivity;
use crate::audio_engine::AudioEngine;
use crate::avatar_cache::AvatarCache;
use crate::cloud_sync::CloudSyncController;
use crate::convert::{
    card_to_sdk, sdk_auth_revoked_reason, sdk_error_to_app_error, sdk_metadata_to_core,
    sdk_state_to_snapshot, sdk_voice_stats_to_core, state_event_invalidations,
};
use crate::credentials::PlatformCredentialStore;
use crate::downlink_stats::DownlinkStatsSnapshot;
use crate::persistence::{
    PersistedRegistry, PersistedServerEntry, REGISTRY_VERSION, SettingsStore, save_registry,
};
use crate::presence_sync::spawn_server_presence_sync;
use crate::updater::UpdaterController;
use crate::zephyrpass::{MintedTicket, ZephyrPassManager, normalize_issuer_key};
use client_core::model::{
    ActivityPrivacy, AppError, AuthMode, AuthSource, AuthStatus, DEFAULT_MEDIA_BASE_URL,
    DesktopAudioSourceEntry, PresenceStatus, RegistrationMode, ServerCard, ServerConnectionState,
    ServerMetadata, ServerProfile, ServerSnapshot, SnowflakeId, Topology, UserPresence, VoiceStats,
};
use client_core::runtime::{EventSender, RuntimeEvent, VoiceTelemetry, WatchSender};
use client_platform::{AudioDeviceInventory, PlatformBundle, StoredZephyrPassSession};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex as StdMutex, RwLock};
use std::time::{Duration, Instant};
use tokio::runtime::Handle as TokioHandle;
use tokio::sync::{Mutex as AsyncMutex, Notify, oneshot};
use tokio::task::{JoinHandle, JoinSet};
use zephyrvox_sdk as sdk;
use zephyrvox_sdk::transport::http::HttpTransport;
use zephyrvox_sdk::transport::realtime::WebSocketConnector;

/// Shared state coordinated across [`crate::SdkRuntime`], per-server pumps, and platform bridges.
pub struct RuntimeShared {
    /// Handle to the dedicated lean Tokio worker runtime.
    pub tokio: TokioHandle,
    /// Platform capability bundle (storage, secrets, tray, hotkeys, capture, activity, power).
    pub platform: PlatformBundle,
    /// Abstract local audio engine (`AudioKitEngine` in production, `StubAudioEngine` in tests).
    pub audio: Arc<dyn AudioEngine>,
    /// Stable client device identifier persisted in `servers.json`.
    pub device_id: String,
    /// Path to `servers.json` for atomic profile persistence (`None` if storage unavailable).
    pub registry_path: Option<PathBuf>,
    /// Default client-local directory for saved Ogg Opus recordings (`data_dir/recordings`).
    pub default_recordings_dir: PathBuf,
    /// Client-local directory for imported custom workspace background images (`data_dir/backgrounds`).
    pub backgrounds_dir: PathBuf,
    /// Coalesced persistence store for client-local preferences (`settings.json`).
    pub(crate) settings: Arc<SettingsStore>,
    /// Disk-backed, singleflight-deduplicated cache for downloaded avatars and server icons.
    pub(crate) avatar_cache: Arc<AvatarCache>,
    /// Single-flight ZephyrPass cloud-sync coordinator for settings and server profiles.
    pub(crate) cloud_sync: Arc<CloudSyncController>,
    /// Desktop ZephyrPass OAuth 2.0 session manager and ticket exchange controller.
    pub(crate) zephyrpass: Arc<ZephyrPassManager>,
    /// Timestamp of the last automatic ZephyrPass profile refresh check.
    pub last_zp_profile_check: StdMutex<Option<Instant>>,
    /// Single-flight lock serializing automatic ZephyrPass profile refresh & multi-server fan-out.
    pub zp_profile_refresh_lock: AsyncMutex<()>,
    /// Background Velopack update checker and staged installer controller.
    pub(crate) updater: Arc<UpdaterController>,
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
    /// Active desktop capture window-watcher forwarding task (present only while in voice).
    pub desktop_capture_watcher: StdMutex<Option<JoinHandle<()>>>,
    /// Serializes voice attach/detach/channel-switch transitions across Tokio tasks without
    /// blocking re-entrant reads of [`Self::voice_owner`] from synchronous audio callbacks.
    pub voice_transition_lock: StdMutex<()>,
    /// `(server_id, channel_id)` currently owning [`Self::audio`]'s attached `VoiceSession`.
    pub voice_owner: StdMutex<Option<(String, SnowflakeId)>>,
    /// Latest client-local `(self_muted, self_deafened)` flags synchronized from `LocalAudioSettings`.
    pub audio_self_state: StdMutex<(bool, bool)>,
    /// Whether the local microphone capture gate is currently actively transmitting speech.
    pub local_speaking: AtomicBool,
    /// Filtered post-APM local microphone RMS level in dBFS (`f32::NAN` sentinel = unavailable).
    pub local_input_dbfs_bits: AtomicU32,
    /// Latest audible post-gain remote voice RMS levels in dBFS keyed by participant Snowflake ID.
    pub remote_voice_dbfs: StdMutex<BTreeMap<SnowflakeId, f32>>,
    /// Latest client-measured rolling downlink voice diagnostics for the active voice owner.
    pub downlink_stats: StdMutex<DownlinkStatsSnapshot>,
    /// Guard ensuring [`Self::shutdown_async`] executes at most once.
    pub shutdown_started: AtomicBool,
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
    /// Serializes manual and background `POST /api/v2/me/profile/sync` calls on this server slot.
    pub zp_profile_sync_lock: AsyncMutex<()>,
}

/// Last server-confirmed ZephyrPass profile synchronization record for one `(zp_sub, server_user)` pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncedZpProfile {
    /// Desktop ZephyrPass user ID (`sub`) that minted the synced ticket.
    pub zp_user_id: String,
    /// Server-local Snowflake user ID on this community server.
    pub server_user_id: SnowflakeId,
    /// Monotonic ZephyrPass `pver` carried by the synced ticket.
    pub profile_version: i64,
    /// Server-confirmed avatar SHA-256 digest returned by `sync_profile` (or observed on snapshot).
    pub avatar_hash: Option<String>,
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
    /// Desired voluntary `(self_muted, self_deafened)` state to synchronize while in voice on this server.
    pub desired_voice_self_state: Option<(bool, bool)>,
    /// Last voluntary `(self_muted, self_deafened)` tuple confirmed by `voice.join` or `voice.state.set`.
    pub last_synced_voice_self_state: Option<(bool, bool)>,
    /// Whether the initial snapshot has been inspected for orphaned detached voice authority
    /// left behind by a previous crashed process on this same `device_id`.
    pub cold_start_orphan_checked: bool,
    /// Last `(zp_user_id, server_user_id, profile_version, avatar_hash)` confirmed synced to this
    /// server via `POST /api/v2/me/profile/sync`, avoiding redundant ticket exchanges when unchanged.
    pub last_synced_zp_profile: Option<SyncedZpProfile>,
    /// Records `(zp_user_id, server_user_id)` when a ready slot rejected background profile sync
    /// with 401 (different ZephyrPass account signed in on this server vs desktop) to prevent retry loops.
    pub zp_account_mismatch: Option<(String, SnowflakeId)>,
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

/// Non-destructive probe result for a candidate [`ServerCard`] before replacing a live slot.
pub enum CandidateProbeOutcome {
    /// Metadata matched Protocol v1.
    Ok(Arc<sdk::Metadata>),
    /// Server reported an incompatible protocol version.
    ProtocolMismatch(Arc<sdk::Metadata>),
    /// TLS SPKI pin verification failed.
    FingerprintMismatch {
        /// Pinned 64-char hex SPKI fingerprint stored on the candidate card.
        expected: String,
        /// Presented 64-char hex SPKI fingerprint from the server.
        received: String,
    },
}

/// Verified candidate client and event stream ready to atomically replace an existing slot.
pub struct ProbedCandidate {
    /// Candidate connection card.
    pub card: ServerCard,
    /// Newly constructed SDK client that successfully completed probing (or pin/protocol check).
    pub client: sdk::Client,
    /// Event stream paired with `client`.
    pub events: sdk::EventStream,
    /// Structured probe outcome.
    pub outcome: CandidateProbeOutcome,
}

/// Timeout bounding graceful `voice.leave` during shutdown or cross-server switches.
pub(crate) const VOICE_LEAVE_TIMEOUT: Duration = Duration::from_millis(1500);

/// Timeout bounding `sdk::Client::shutdown` during runtime teardown.
const CLIENT_SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(500);

/// Minimum interval between automatic non-forced ZephyrPass profile refresh checks (e.g. Alt-Tab).
const ZP_PROFILE_AUTO_COOLDOWN: Duration = Duration::from_secs(30);

/// Shorter backoff after transient refresh failures so reconnect/focus recovers promptly.
const ZP_PROFILE_FAILURE_BACKOFF: Duration = Duration::from_secs(5);

impl RuntimeShared {
    /// Builds a default placeholder [`ServerProfile`] before metadata has been fetched.
    pub fn placeholder_profile(
        id: String,
        canonical_server_id: Option<String>,
        display_name: Option<String>,
        icon: Option<String>,
        icon_hash: Option<String>,
        card: ServerCard,
        initial_connection: ServerConnectionState,
    ) -> ServerProfile {
        let fallback_name = display_name
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| format!("{}:{}", card.host, card.port));
        let default_server_id = canonical_server_id
            .clone()
            .or_else(|| card.server_id.clone());
        ServerProfile {
            id,
            canonical_server_id: default_server_id.clone(),
            display_name: fallback_name,
            icon,
            icon_hash,
            card,
            connection: initial_connection,
            auth_status: AuthStatus {
                mode: AuthMode::Hybrid,
                registration_mode: RegistrationMode::Open,
                activation_required: false,
                zephyrpass: None,
            },
            metadata: ServerMetadata {
                protocol_version: u32::from(sdk::PROTOCOL_VERSION),
                gateway_version: String::new(),
                topology: Topology::Community,
                default_server_id,
                media_base_url: DEFAULT_MEDIA_BASE_URL.to_owned(),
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

    /// Returns a shared WebPKI [`HttpTransport`] (or test override) for server-independent
    /// external media fetches such as desktop ZephyrPass avatars.
    pub fn external_http_transport(&self) -> Result<Arc<dyn HttpTransport>, AppError> {
        self.zephyrpass.http_transport()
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
                    canonical_server_id: st.profile.canonical_server_id.clone(),
                    display_name: Some(st.profile.display_name.clone()),
                    icon: st.profile.icon.clone(),
                    icon_hash: st.profile.icon_hash.clone(),
                    card: st.profile.card.clone(),
                    activity_privacy: st.activity_privacy,
                }
            })
            .collect();
        let persisted = PersistedRegistry {
            version: REGISTRY_VERSION,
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
        let telemetry = build_voice_telemetry(self, slot);
        self.telemetry_tx.send_replace(telemetry);
    }

    /// Emits an empty [`VoiceTelemetry`] frame when no server is active or the active server was removed.
    pub fn emit_empty_telemetry(&self) {
        self.telemetry_tx.send_replace(VoiceTelemetry::default());
    }

    /// Emits complete synchronization, voice-validation, snapshot, and telemetry state for `slot`
    /// so the UI shell converges immediately upon switching or adding servers.
    pub fn emit_active_server_state(&self, slot: &ServerSlot) {
        let (syncing, validating, snapshot) = {
            let st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            (
                st.initial_syncing,
                st.voice_path_validating,
                st.snapshot.clone(),
            )
        };
        self.event_tx.send(RuntimeEvent::InitialSyncChanged {
            server_id: slot.id.clone(),
            syncing,
        });
        self.event_tx
            .send(RuntimeEvent::VoicePathValidatingChanged {
                server_id: slot.id.clone(),
                validating,
            });
        self.event_tx.send(RuntimeEvent::SnapshotUpdated {
            server_id: slot.id.clone(),
            snapshot,
        });
        self.emit_telemetry_if_active(slot);
    }

    /// Returns whether graceful runtime shutdown has already begun.
    pub fn is_shutdown(&self) -> bool {
        self.shutdown_started.load(Ordering::Acquire)
    }

    /// Returns the server ID that currently owns [`Self::audio`]'s attached voice session.
    pub fn voice_owner_server_id(&self) -> Option<String> {
        self.voice_owner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|(sid, _)| sid.clone())
    }

    /// Resolves the effective local recordings directory (custom override or `data_dir/recordings`).
    pub fn effective_recordings_dir(&self) -> PathBuf {
        self.settings
            .snapshot()
            .recording
            .save_dir
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| self.default_recordings_dir.clone())
    }

    fn recording_labels_for(&self, server_id: &str, channel_id: SnowflakeId) -> (String, String) {
        self.slot(server_id)
            .map(|slot| {
                let st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                let srv_name = st.profile.display_name.clone();
                let ch_name = st
                    .snapshot
                    .as_ref()
                    .and_then(|snap| snap.channel_by_id(channel_id))
                    .map(|ch| ch.name.clone())
                    .unwrap_or_else(|| format!("channel-{}", channel_id.raw()));
                (srv_name, ch_name)
            })
            .unwrap_or_else(|_| {
                (
                    server_id.to_owned(),
                    format!("channel-{}", channel_id.raw()),
                )
            })
    }

    /// Starts local Ogg Opus recording for `(server_id, channel_id)` using human-readable server
    /// and channel labels plus a local wall-clock `YYYYMMDD-HHMMSS` timestamp.
    ///
    /// Ignores stale requests that no longer match the currently attached voice channel owner (for
    /// example a UI click racing with a disconnect or channel switch).
    pub fn start_recording_for(&self, server_id: &str, channel_id: SnowflakeId) {
        let (server_name, channel_name) = self.recording_labels_for(server_id, channel_id);
        let _tx = self
            .voice_transition_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let matches_owner = self
            .voice_owner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|(sid, cid)| sid == server_id && *cid == channel_id);
        if !matches_owner {
            tracing::debug!(
                target: "client_runtime::audio",
                %server_id,
                channel_id = channel_id.raw(),
                "ignoring stale StartRecording command for inactive voice channel"
            );
            return;
        }
        let ts = local_recording_timestamp();
        self.audio
            .start_recording(server_name, channel_name, Some(ts));
    }

    // Updates `running_audio_windows` and emits `RunningAudioWindowsChanged` only on actual delta.
    pub fn apply_running_audio_windows(&self, windows: Vec<DesktopAudioSourceEntry>) {
        let changed = {
            let mut guard = self
                .running_audio_windows
                .write()
                .unwrap_or_else(|e| e.into_inner());
            if *guard == windows {
                false
            } else {
                *guard = windows.clone();
                true
            }
        };
        if changed {
            self.event_tx
                .send(RuntimeEvent::RunningAudioWindowsChanged(windows));
        }
    }

    /// Runs a one-shot background enumeration of running desktop audio windows without keeping
    /// OS window-event hooks active while idle.
    pub fn refresh_running_audio_windows(self: &Arc<Self>) {
        if self.is_shutdown() {
            return;
        }
        let weak_shared = Arc::downgrade(self);
        self.tokio.spawn_blocking(move || {
            let Some(shared) = weak_shared.upgrade() else {
                return;
            };
            if shared.is_shutdown() {
                return;
            }
            if let Ok(windows) = shared.platform.desktop_capture.list_running_windows() {
                shared.apply_running_audio_windows(windows);
            }
        });
    }

    /// Starts the OS desktop audio window watcher if not already running and refreshes the window
    /// list asynchronously. Called only while a voice session is attached.
    pub fn ensure_desktop_capture_watcher_started(self: &Arc<Self>) {
        let mut slot = self
            .desktop_capture_watcher
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if slot.is_some() || self.is_shutdown() {
            return;
        }
        let (tx, mut rx) = client_core::runtime::event_channel();
        match self.platform.desktop_capture.start_watcher(tx) {
            Ok(()) => {
                let weak_shared = Arc::downgrade(self);
                let task = self.tokio.spawn(async move {
                    while let Some(windows) = rx.recv().await {
                        let Some(shared) = weak_shared.upgrade() else {
                            break;
                        };
                        shared.apply_running_audio_windows(windows);
                    }
                });
                *slot = Some(task);
                drop(slot);
                self.refresh_running_audio_windows();
            }
            Err(err) => {
                tracing::debug!(
                    target: "client_runtime::platform",
                    %err,
                    "desktop capture watcher inactive"
                );
            }
        }
    }

    /// Stops the OS desktop audio window watcher and aborts its forwarding task when returning
    /// to Standby outside voice channels.
    pub fn stop_desktop_capture_watcher(&self) {
        let existing = self
            .desktop_capture_watcher
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(task) = existing {
            task.abort();
            self.platform.desktop_capture.shutdown();
        }
    }

    /// Claims ownership of [`Self::audio`] for `server_id`, loads its persisted per-user playback
    /// mix overrides, attaches `session`, resets recorder state on channel switches, and triggers
    /// per-channel auto-recording when configured.
    pub fn attach_voice_session_for(self: &Arc<Self>, server_id: &str, session: sdk::VoiceSession) {
        let next_channel_id = crate::convert::sdk_snowflake_to_core(session.channel_id());
        // Read settings and server/channel labels BEFORE acquiring `voice_owner` so lock order
        // stays strictly `voice_owner -> audio` with zero inversion risk.
        let snapshot_settings = self.settings.snapshot();
        let mixes = snapshot_settings
            .user_audio
            .get(server_id)
            .cloned()
            .unwrap_or_default();
        let auto_record = snapshot_settings
            .recording
            .is_auto_record_channel(server_id, next_channel_id);
        let auto_labels =
            auto_record.then(|| self.recording_labels_for(server_id, next_channel_id));

        let _tx = self
            .voice_transition_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (channel_changed, had_previous_channel) = {
            let mut owner = self.voice_owner.lock().unwrap_or_else(|e| e.into_inner());
            let next = Some((server_id.to_owned(), next_channel_id));
            let had_prev = owner.is_some();
            let changed = *owner != next;
            *owner = next;
            (changed, had_prev)
        };
        if channel_changed && had_previous_channel {
            self.audio.reset_recorder_for_channel_switch();
        }
        self.audio.replace_peer_mixes(&mixes);
        self.audio.attach_voice_session(Some(session));
        self.ensure_desktop_capture_watcher_started();
        if channel_changed && let Some((server_name, channel_name)) = auto_labels {
            let ts = local_recording_timestamp();
            self.audio
                .start_recording(server_name, channel_name, Some(ts));
        }
    }

    /// Returns the latest client-local `(self_muted, self_deafened)` audio state.
    pub fn current_audio_self_state(&self) -> (bool, bool) {
        *self
            .audio_self_state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Detaches [`Self::audio`]'s active voice session ONLY if `server_id` currently owns it.
    pub fn detach_voice_session_for(&self, server_id: &str) {
        let _tx = self
            .voice_transition_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let was_owner = {
            let mut owner = self.voice_owner.lock().unwrap_or_else(|e| e.into_inner());
            if owner.as_ref().is_some_and(|(sid, _)| sid == server_id) {
                *owner = None;
                true
            } else {
                false
            }
        };
        if was_owner {
            self.local_speaking.store(false, Ordering::Release);
            self.local_input_dbfs_bits
                .store(f32::NAN.to_bits(), Ordering::Release);
            self.remote_voice_dbfs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            *self
                .downlink_stats
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = DownlinkStatsSnapshot::default();
            self.audio.set_server_mute_state(false, false);
            self.audio.set_server_overloaded(false);
            self.audio.attach_voice_session(None);
            self.stop_desktop_capture_watcher();
        }
    }

    /// Gracefully leaves any active voice session on `slot` (bounded by [`VOICE_LEAVE_TIMEOUT`]),
    /// detaches audio if owned by `slot`, and refreshes `slot`'s projected UI state.
    pub async fn leave_slot_voice(&self, slot: &Arc<ServerSlot>) -> Result<(), AppError> {
        let client = {
            let st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            st.client.clone()
        };
        self.detach_voice_session_for(&slot.id);
        let res = match tokio::time::timeout(VOICE_LEAVE_TIMEOUT, client.leave_voice()).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(err)) => Err(sdk_error_to_app_error(&err)),
            Err(_) => Err(AppError::Network("voice leave timed out".into())),
        };
        {
            let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            st.last_voice_stats = VoiceStats::default();
        }
        self.set_voice_path_validating(slot, false);
        self.refresh_slot_snapshot(slot, false);
        self.emit_telemetry_if_active(slot);
        res
    }

    /// Gracefully leaves any active voice sessions across all live servers, shuts down every
    /// `sdk::Client`, stops platform listeners and the audio engine, and flushes pending settings.
    pub async fn shutdown_async(self: &Arc<Self>) {
        if self.shutdown_started.swap(true, Ordering::AcqRel) {
            return;
        }
        self.updater.shutdown();
        self.zephyrpass.cancel_all_logins();
        self.settings.flush();

        if let Some(cmd_tx) = self
            .activity_cmd_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = cmd_tx.send(crate::presence_sync::ActivityCoordinatorCmd::Shutdown);
        }

        let slots = {
            let mut reg = self.registry.write().unwrap_or_else(|e| e.into_inner());
            let ids = std::mem::take(&mut reg.order);
            let ordered: Vec<Arc<ServerSlot>> = ids
                .into_iter()
                .filter_map(|id| reg.slots.remove(&id))
                .collect();
            reg.slots.clear();
            reg.active_server_id = None;
            ordered
        };

        let mut leave_tasks = Vec::new();
        let mut clients_to_shutdown = Vec::with_capacity(slots.len());
        for slot in slots {
            let (client, has_voice) = {
                let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                st.abort_tasks();
                let has_local_voice = st.client.voice_session().is_some()
                    || st.snapshot.as_ref().is_some_and(|snap| {
                        snap.self_state
                            .voice_authority
                            .as_ref()
                            .is_some_and(|auth| auth.device_id == self.device_id)
                    });
                (st.client.clone(), has_local_voice)
            };
            if has_voice {
                let leave_client = client.clone();
                let sid = slot.id.clone();
                leave_tasks.push(self.tokio.spawn(async move {
                    if let Err(err) =
                        tokio::time::timeout(VOICE_LEAVE_TIMEOUT, leave_client.leave_voice()).await
                    {
                        tracing::debug!(
                            target: "client_runtime::shutdown",
                            server_id = %sid,
                            %err,
                            "voice.leave timed out during graceful shutdown"
                        );
                    }
                }));
            }
            clients_to_shutdown.push(client);
        }

        for task in leave_tasks {
            let _ = task.await;
        }

        {
            let _tx = self
                .voice_transition_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *self.voice_owner.lock().unwrap_or_else(|e| e.into_inner()) = None;
            self.audio.attach_voice_session(None);
            self.stop_desktop_capture_watcher();
        }

        let shutdown_tasks: Vec<_> = clients_to_shutdown
            .into_iter()
            .map(|client| {
                self.tokio.spawn(async move {
                    let _ = tokio::time::timeout(CLIENT_SHUTDOWN_TIMEOUT, client.shutdown()).await;
                })
            })
            .collect();
        for task in shutdown_tasks {
            let _ = task.await;
        }

        self.platform.shutdown_runtime_listeners();
        self.audio.shutdown();
        self.settings.flush();
    }

    /// Re-projects `client.snapshot()` into `slot.state.snapshot`, updates server profile metadata
    /// (`display_name`, `icon`, `icon_hash`, `canonical_server_id`) if changed, and emits updates.
    pub fn refresh_slot_snapshot(&self, slot: &ServerSlot, detect_revoked: bool) {
        let mut revoked_channels = Vec::new();
        let mut departed_voice_peers = Vec::new();
        let mut profile_changed = false;
        let projected_opt = {
            let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            let prev_voice_peers = st
                .snapshot
                .as_deref()
                .map(local_channel_remote_peers)
                .unwrap_or_default();
            let sdk_snap = st.client.snapshot();
            let projected = sdk_snap.map(|client_state| {
                let voice_session = st.client.voice_session();
                let voice_status = st.client.voice_status();
                let active_streams = st.client.active_voice_streams();
                let control_id = st.client.control_connection_id();
                let snap = sdk_state_to_snapshot(
                    &client_state,
                    &st.profile.metadata.gateway_version,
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
                let next_voice_peers = local_channel_remote_peers(snap);
                for peer_id in prev_voice_peers {
                    if !next_voice_peers.contains(&peer_id) {
                        departed_voice_peers.push(peer_id);
                    }
                }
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
                if !snap.server_id.trim().is_empty()
                    && st.profile.canonical_server_id.as_deref() != Some(snap.server_id.as_str())
                {
                    st.profile.canonical_server_id = Some(snap.server_id.clone());
                    profile_changed = true;
                }
                if !snap.server_name.trim().is_empty()
                    && st.profile.display_name != snap.server_name
                {
                    st.profile.display_name = snap.server_name.clone();
                    profile_changed = true;
                }
                if st.profile.icon != snap.server_icon
                    || st.profile.icon_hash != snap.server_icon_hash
                {
                    st.profile.icon = snap.server_icon.clone();
                    st.profile.icon_hash = snap.server_icon_hash.clone();
                    profile_changed = true;
                }
            } else {
                departed_voice_peers.extend(prev_voice_peers);
                st.known_channel_ids.clear();
            }

            st.snapshot = projected.clone();
            projected
        };

        if self.voice_owner_server_id().as_deref() == Some(slot.id.as_str()) {
            for peer_id in departed_voice_peers {
                self.audio.remove_peer(peer_id);
            }
            let (voice_muted, desktop_muted) = projected_opt
                .as_ref()
                .map(|snap| {
                    (
                        snap.is_self_server_muted_voice(),
                        snap.is_self_server_muted_desktop(),
                    )
                })
                .unwrap_or((false, false));
            self.audio.set_server_mute_state(voice_muted, desktop_muted);
            if desktop_muted {
                self.audio.stop_desktop_capture();
            }
        }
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
        if profile_changed {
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
                        if status == sdk::VoiceStatus::Unreachable {
                            shared.detach_voice_session_for(&slot_for_task.id);
                        }
                        let validating = matches!(
                            status,
                            sdk::VoiceStatus::Connecting
                                | sdk::VoiceStatus::ValidatingPath
                                | sdk::VoiceStatus::Migrating
                        );
                        shared.refresh_slot_snapshot(&slot_for_task, false);
                        shared.set_voice_path_validating(&slot_for_task, validating);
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

    /// Probes `GET /api/v2/metadata` on `slot`, enforces [`sdk::PROTOCOL_VERSION`], captures any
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
                        apply_metadata_to_profile(&mut st.profile, &meta);
                        st.profile.connection =
                            ServerConnectionState::ProtocolMismatch { server_version };
                        st.presented_fingerprint = None;
                    }
                    return ProbeOutcome::ProtocolMismatch;
                }

                let mut profile_updated = false;
                {
                    let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                    if st.client_gen == my_gen {
                        profile_updated = apply_metadata_to_profile(&mut st.profile, &meta);
                        st.presented_fingerprint = None;
                        if st.profile.auth_status.activation_required {
                            st.profile.connection = ServerConnectionState::ActivationRequired;
                        } else if matches!(
                            st.profile.connection,
                            ServerConnectionState::ActivationRequired
                                | ServerConnectionState::FingerprintMismatch { .. }
                                | ServerConnectionState::ProtocolMismatch { .. }
                                | ServerConnectionState::Offline { .. }
                        ) {
                            st.profile.connection = ServerConnectionState::Unauthenticated;
                        }
                    }
                }
                if profile_updated {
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

    /// Runs cold-start probe + automatic session resumption for a persisted or offline server slot.
    pub async fn bootstrap_persisted_slot(
        self: Arc<Self>,
        slot: Arc<ServerSlot>,
    ) -> Result<(), AppError> {
        match self.probe_slot(&slot).await {
            ProbeOutcome::Ok(meta) => {
                if meta.auth.activation_required {
                    self.set_initial_syncing(&slot, false);
                    self.emit_servers_changed();
                    return Ok(());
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
                            let app_err = sdk_error_to_app_error(&err);
                            self.set_initial_syncing(&slot, false);
                            let next_conn = if matches!(
                                app_err,
                                AppError::InvalidCredentials
                                    | AppError::SessionExpired
                                    | AppError::Banned
                            ) {
                                ServerConnectionState::Unauthenticated
                            } else {
                                ServerConnectionState::Offline {
                                    reason: app_err.to_string(),
                                }
                            };
                            {
                                let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                                st.profile.connection = next_conn;
                            }
                            self.emit_servers_changed();
                            return Err(app_err);
                        }
                        Ok(())
                    }
                    Ok(None) | Err(_) => {
                        self.set_initial_syncing(&slot, false);
                        {
                            let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                            st.profile.connection = ServerConnectionState::Unauthenticated;
                        }
                        self.emit_servers_changed();
                        Ok(())
                    }
                }
            }
            ProbeOutcome::ProtocolMismatch | ProbeOutcome::FingerprintMismatch => {
                self.set_initial_syncing(&slot, false);
                self.emit_servers_changed();
                Ok(())
            }
            ProbeOutcome::Failed(err) => {
                tracing::warn!(
                    target: "client_runtime::bootstrap",
                    server_id = %slot.id,
                    %err,
                    "initial metadata probe failed; server remains offline"
                );
                self.set_initial_syncing(&slot, false);
                {
                    let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.profile.connection = ServerConnectionState::Offline {
                        reason: err.to_string(),
                    };
                }
                self.emit_servers_changed();
                Err(err)
            }
        }
    }

    /// Probes a candidate [`ServerCard`] on an isolated client WITHOUT mutating any existing slot
    /// or persisted registry so unreachable edits leave working sessions untouched.
    pub async fn probe_candidate_card(
        &self,
        server_id: &str,
        card: ServerCard,
    ) -> Result<ProbedCandidate, AppError> {
        let (client, events) = self.build_sdk_client(server_id, &card)?;
        match client.probe().await {
            Ok(meta) => {
                let outcome = if meta.protocol_version != sdk::PROTOCOL_VERSION {
                    CandidateProbeOutcome::ProtocolMismatch(meta)
                } else {
                    CandidateProbeOutcome::Ok(meta)
                };
                Ok(ProbedCandidate {
                    card,
                    client,
                    events,
                    outcome,
                })
            }
            Err(err) => {
                if let Some((expected, actual)) = err.tls_pin_mismatch() {
                    Ok(ProbedCandidate {
                        card,
                        client,
                        events,
                        outcome: CandidateProbeOutcome::FingerprintMismatch {
                            expected: expected.to_hex(),
                            received: actual.to_hex(),
                        },
                    })
                } else {
                    let _ = client.shutdown().await;
                    Err(sdk_error_to_app_error(&err))
                }
            }
        }
    }

    /// Atomically installs a verified [`ProbedCandidate`] onto `slot`, clearing stored tokens when
    /// `clear_tokens` is `true` (e.g. when host, port, or TLS mode changed), gracefully leaving
    /// voice and shutting down the old client, and starting the new generation's event pump.
    ///
    /// Returns `true` when the newly installed client is eligible for automatic session resumption.
    pub async fn replace_slot_with_probed(
        self: &Arc<Self>,
        slot: &Arc<ServerSlot>,
        probed: ProbedCandidate,
        clear_tokens: bool,
    ) -> bool {
        if clear_tokens {
            let _ = self.platform.secrets.clear_tokens(&slot.id);
        }

        let ProbedCandidate {
            card: new_card,
            client: new_client,
            events: new_events,
            outcome,
        } = probed;

        let (old_client, old_had_voice, new_gen, should_resume_auth) = {
            let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            st.client_gen = st.client_gen.wrapping_add(1).max(1);
            let next_gen = st.client_gen;
            st.abort_tasks();
            let had_voice = st.client.voice_session().is_some();
            let old_client = std::mem::replace(&mut st.client, new_client.clone());
            st.profile.card = new_card;
            st.snapshot = None;
            st.known_channel_ids.clear();
            st.last_voice_stats = VoiceStats::default();
            st.initial_syncing = false;
            st.voice_path_validating = false;
            st.last_synced_projection = None;
            st.desired_status = None;
            st.desired_voice_self_state = None;
            st.last_synced_voice_self_state = None;
            st.cold_start_orphan_checked = false;
            st.last_synced_zp_profile = None;
            st.zp_account_mismatch = None;

            let resume = match &outcome {
                CandidateProbeOutcome::Ok(meta) => {
                    apply_metadata_to_profile(&mut st.profile, meta);
                    st.presented_fingerprint = None;
                    st.profile.connection = if st.profile.auth_status.activation_required {
                        ServerConnectionState::ActivationRequired
                    } else {
                        ServerConnectionState::Unauthenticated
                    };
                    !clear_tokens && !st.profile.auth_status.activation_required
                }
                CandidateProbeOutcome::ProtocolMismatch(meta) => {
                    apply_metadata_to_profile(&mut st.profile, meta);
                    st.presented_fingerprint = None;
                    st.profile.connection = ServerConnectionState::ProtocolMismatch {
                        server_version: u32::from(meta.protocol_version),
                    };
                    false
                }
                CandidateProbeOutcome::FingerprintMismatch { expected, received } => {
                    st.presented_fingerprint = Some(received.clone());
                    st.profile.connection = ServerConnectionState::FingerprintMismatch {
                        expected: expected.clone(),
                        received: received.clone(),
                    };
                    false
                }
            };

            (old_client, had_voice, next_gen, resume)
        };

        self.detach_voice_session_for(&slot.id);
        if old_had_voice {
            let _ = tokio::time::timeout(VOICE_LEAVE_TIMEOUT, old_client.leave_voice()).await;
        }
        let _ = tokio::time::timeout(CLIENT_SHUTDOWN_TIMEOUT, old_client.shutdown()).await;

        self.spawn_server_pump(Arc::clone(slot), new_gen, new_client, new_events);
        self.persist_registry();
        self.event_tx.send(RuntimeEvent::SnapshotUpdated {
            server_id: slot.id.clone(),
            snapshot: None,
        });
        self.emit_servers_changed();
        self.emit_telemetry_if_active(slot);
        should_resume_auth
    }

    /// Mints a short-lived ZephyrPass cross-service ticket targeting `slot`'s configured audience
    /// and optional pinned SPKI fingerprint (`require_server_fp`).
    pub(crate) async fn mint_server_ticket(
        &self,
        slot: &ServerSlot,
    ) -> Result<MintedTicket, AppError> {
        let (zp_meta, card_fp) = {
            let st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.profile.auth_status.mode.allows_zephyrpass() {
                return Err(AppError::AuthMethodDisabled);
            }
            let zp = st
                .profile
                .auth_status
                .zephyrpass
                .clone()
                .ok_or(AppError::AuthMethodDisabled)?;
            (zp, st.profile.card.fingerprint.clone())
        };

        let server_fp = if zp_meta.require_server_fp {
            let raw_fp = card_fp.ok_or(AppError::InvalidInput)?;
            Some(sdk::Fingerprint::parse(&raw_fp).map_err(|_| AppError::InvalidInput)?)
        } else {
            None
        };

        self.zephyrpass
            .mint_ticket(&zp_meta.issuer, None, &zp_meta.audience, server_fp)
            .await
    }

    /// Pushes the latest ZephyrPass profile to `slot` via `POST /api/v2/me/profile/sync`,
    /// records the server-confirmed revision on `slot`, and prefetches any mirrored avatar into
    /// the local disk cache so the UI renders it without an extra network wait.
    ///
    /// Coordinated via `slot.zp_profile_sync_lock` so manual and background syncs never overlap.
    pub async fn sync_slot_zephyrpass_profile(
        &self,
        slot: &Arc<ServerSlot>,
    ) -> Result<sdk::UserAccount, AppError> {
        let _sync_guard = slot.zp_profile_sync_lock.lock().await;
        {
            let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            st.zp_account_mismatch = None;
        }
        self.sync_slot_zephyrpass_profile_locked(slot, false).await
    }

    async fn sync_slot_zephyrpass_profile_locked(
        &self,
        slot: &Arc<ServerSlot>,
        background: bool,
    ) -> Result<sdk::UserAccount, AppError> {
        let (my_gen, client, media_base_url, server_user_id) = {
            let st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            if background && st.profile.connection != ServerConnectionState::Ready {
                return Err(AppError::NotConnected);
            }
            (
                st.client_gen,
                st.client.clone(),
                st.profile.metadata.media_base_url.clone(),
                st.snapshot.as_ref().map(|snap| snap.self_state.id),
            )
        };

        let minted = self.mint_server_ticket(slot).await?;
        let user = match client.sync_profile(&minted.token).await {
            Ok(user) => user,
            Err(err) => {
                let app_err = sdk_error_to_app_error(&err);
                if background
                    && matches!(
                        app_err,
                        AppError::InvalidCredentials | AppError::SessionExpired
                    )
                    && !minted.user_id.is_empty()
                    && let Some(uid) = server_user_id
                {
                    let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                    if st.client_gen == my_gen
                        && st.profile.connection == ServerConnectionState::Ready
                    {
                        st.zp_account_mismatch = Some((minted.user_id, uid));
                    }
                }
                return Err(app_err);
            }
        };

        let confirmed_uid = crate::convert::sdk_snowflake_to_core(user.id);
        let confirmed_avatar_hash = normalize_opt_str(user.avatar_hash.as_deref());
        if minted.profile_version > 0 && !minted.user_id.is_empty() {
            let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.client_gen == my_gen {
                st.zp_account_mismatch = None;
                st.last_synced_zp_profile = Some(SyncedZpProfile {
                    zp_user_id: minted.user_id,
                    server_user_id: confirmed_uid,
                    profile_version: minted.profile_version,
                    avatar_hash: confirmed_avatar_hash,
                });
            }
        }

        if let Some(ref avatar_ref) = user.avatar
            && !avatar_ref.trim().is_empty()
        {
            let _ = self
                .avatar_cache
                .fetch(&slot.id, avatar_ref, &media_base_url, &client)
                .await;
        }
        Ok(user)
    }

    // Best-effort single-slot background profile sync guarded by `slot.zp_profile_sync_lock`.
    async fn sync_slot_zephyrpass_profile_bg(&self, slot: &Arc<ServerSlot>) {
        let Ok(_sync_guard) = slot.zp_profile_sync_lock.try_lock() else {
            return;
        };
        if let Err(err) = self.sync_slot_zephyrpass_profile_locked(slot, true).await {
            tracing::debug!(
                target: "client_runtime::zephyrpass",
                server_id = %slot.id,
                %err,
                "background ZephyrPass profile sync skipped or failed"
            );
        }
    }

    /// Concurrently fans out `POST /api/v2/me/profile/sync` to every connected ZephyrPass server
    /// slot matching `session.issuer` whose cached profile is stale relative to `session`.
    pub async fn fan_out_zephyrpass_profile_sync(
        self: &Arc<Self>,
        session: &StoredZephyrPassSession,
        profile_changed: bool,
        exclude_server_id: Option<&str>,
    ) {
        let target_hash = normalize_opt_str(session.avatar_hash.as_deref());
        let mut targets = Vec::new();
        for slot in self.all_slots() {
            if exclude_server_id == Some(slot.id.as_str()) {
                continue;
            }
            let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            if slot_needs_zephyrpass_sync(&st, session, profile_changed) {
                targets.push(Arc::clone(&slot));
            } else if session.profile_version > 0
                && !session.user_id.is_empty()
                && st.last_synced_zp_profile.is_none()
                && slot_matches_zephyrpass_issuer(&st, &session.issuer)
                && let Some(snap) = st.snapshot.as_ref()
                && st.zp_account_mismatch.as_ref()
                    != Some(&(session.user_id.clone(), snap.self_state.id))
            {
                st.last_synced_zp_profile = Some(SyncedZpProfile {
                    zp_user_id: session.user_id.clone(),
                    server_user_id: snap.self_state.id,
                    profile_version: session.profile_version,
                    avatar_hash: target_hash.clone(),
                });
            }
        }
        if targets.is_empty() {
            return;
        }
        let mut join_set = JoinSet::new();
        for slot in targets {
            let shared = Arc::clone(self);
            join_set.spawn(async move {
                shared.sync_slot_zephyrpass_profile_bg(&slot).await;
            });
        }
        while join_set.join_next().await.is_some() {}
    }

    /// Spawns a non-blocking background pass refreshing all signed-in ZephyrPass accounts via
    /// `GET /api/v1/me` and fanning out stale profile updates to connected community servers.
    ///
    /// Non-forced calls respect [`ZP_PROFILE_AUTO_COOLDOWN`] and drop if another refresh is
    /// already in progress; forced calls bypass cooldown and queue behind any in-flight pass.
    pub fn spawn_refresh_zephyrpass_profiles(self: &Arc<Self>, force: bool) {
        if self.is_shutdown() || self.zephyrpass.all_sessions().is_empty() {
            return;
        }
        if !force {
            let within_cooldown = self
                .last_zp_profile_check
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some_and(|at| at.elapsed() < ZP_PROFILE_AUTO_COOLDOWN);
            if within_cooldown {
                return;
            }
        }

        let shared = Arc::clone(self);
        self.tokio.spawn(async move {
            let _refresh_guard = if force {
                shared.zp_profile_refresh_lock.lock().await
            } else {
                match shared.zp_profile_refresh_lock.try_lock() {
                    Ok(guard) => guard,
                    Err(_) => return,
                }
            };
            if shared.is_shutdown() {
                return;
            }
            if !force {
                let within_cooldown = shared
                    .last_zp_profile_check
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .is_some_and(|at| at.elapsed() < ZP_PROFILE_AUTO_COOLDOWN);
                if within_cooldown {
                    return;
                }
            }

            let mut any_succeeded = false;
            for session in shared.zephyrpass.all_sessions() {
                if shared.is_shutdown() {
                    break;
                }
                match shared.zephyrpass.refresh_profile(&session.issuer).await {
                    Ok((updated, changed)) => {
                        any_succeeded = true;
                        shared
                            .fan_out_zephyrpass_profile_sync(&updated, changed, None)
                            .await;
                    }
                    Err(err) => {
                        tracing::debug!(
                            target: "client_runtime::zephyrpass",
                            issuer = %session.issuer,
                            %err,
                            "background ZephyrPass profile refresh failed"
                        );
                    }
                }
            }

            // Stamp full cooldown after a successful check, or a brief failure backoff on transient errors.
            let next_stamp = if any_succeeded {
                Some(Instant::now())
            } else {
                Instant::now().checked_sub(
                    ZP_PROFILE_AUTO_COOLDOWN.saturating_sub(ZP_PROFILE_FAILURE_BACKOFF),
                )
            };
            *shared
                .last_zp_profile_check
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = next_stamp;
        });
    }
}

fn normalize_opt_str(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn slot_matches_zephyrpass_issuer(st: &ServerSlotState, issuer: &str) -> bool {
    if st.profile.connection != ServerConnectionState::Ready
        || !st.profile.auth_status.mode.allows_zephyrpass()
    {
        return false;
    }
    let Some(zp) = st.profile.auth_status.zephyrpass.as_ref() else {
        return false;
    };
    if normalize_issuer_key(&zp.issuer) != issuer {
        return false;
    }
    st.snapshot
        .as_ref()
        .is_some_and(|snap| snap.self_state.auth_source == AuthSource::ZephyrPass)
}

fn slot_needs_zephyrpass_sync(
    st: &ServerSlotState,
    session: &StoredZephyrPassSession,
    profile_changed: bool,
) -> bool {
    if !slot_matches_zephyrpass_issuer(st, &session.issuer) {
        return false;
    }
    let Some(snap) = st.snapshot.as_ref() else {
        return false;
    };
    if !session.user_id.is_empty()
        && st
            .zp_account_mismatch
            .as_ref()
            .is_some_and(|(zp_uid, srv_uid)| {
                zp_uid == &session.user_id && *srv_uid == snap.self_state.id
            })
    {
        return false;
    }
    let target_hash = normalize_opt_str(session.avatar_hash.as_deref());
    if session.profile_version > 0
        && !session.user_id.is_empty()
        && st.last_synced_zp_profile.as_ref().is_some_and(|synced| {
            synced.zp_user_id == session.user_id
                && synced.server_user_id == snap.self_state.id
                && synced.profile_version == session.profile_version
                && synced.avatar_hash == target_hash
        })
    {
        return false;
    }
    if profile_changed {
        return true;
    }
    let desired_nick = if session.nickname.trim().is_empty() {
        session.username.trim()
    } else {
        session.nickname.trim()
    };
    let nick_differs = !desired_nick.is_empty() && snap.self_state.nickname.trim() != desired_nick;
    let user_differs = !session.username.trim().is_empty()
        && snap.self_state.username.trim() != session.username.trim();
    let avatar_differs = session.profile_version > 0
        && normalize_opt_str(snap.self_state.avatar_hash.as_deref()) != target_hash;
    nick_differs || user_differs || avatar_differs
}

fn local_recording_timestamp() -> String {
    let z = jiff::ZonedDateTime::new(jiff::Timestamp::now(), jiff::tz::TimeZone::system());
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        z.year(),
        z.month(),
        z.day(),
        z.hour(),
        z.minute(),
        z.second()
    )
}

fn apply_metadata_to_profile(profile: &mut ServerProfile, meta: &sdk::Metadata) -> bool {
    let (auth_status, server_meta) = sdk_metadata_to_core(meta);
    let mut persisted_fields_changed = false;

    if let Some(default_server) = &meta.default_server {
        let sid = default_server.id.as_str();
        if profile.canonical_server_id.as_deref() != Some(sid) {
            profile.canonical_server_id = Some(sid.to_owned());
            persisted_fields_changed = true;
        }
        if !default_server.name.trim().is_empty() && profile.display_name != default_server.name {
            profile.display_name = default_server.name.clone();
            persisted_fields_changed = true;
        }
        if profile.icon != default_server.icon || profile.icon_hash != default_server.icon_hash {
            profile.icon = default_server.icon.clone();
            profile.icon_hash = default_server.icon_hash.clone();
            persisted_fields_changed = true;
        }
    } else if !meta.gateway.name.trim().is_empty() && profile.display_name != meta.gateway.name {
        profile.display_name = meta.gateway.name.clone();
        persisted_fields_changed = true;
    }

    profile.auth_status = auth_status;
    profile.metadata = server_meta;
    persisted_fields_changed
}

fn is_current_gen(slot: &ServerSlot, expected_gen: u64) -> bool {
    slot.state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .client_gen
        == expected_gen
}

// Collects remote participant IDs currently sharing the local user's active voice channel.
fn local_channel_remote_peers(snap: &ServerSnapshot) -> BTreeSet<SnowflakeId> {
    let Some(channel_id) = snap.local_voice_channel_id() else {
        return BTreeSet::new();
    };
    let self_id = snap.self_state.id;
    snap.voice_memberships
        .iter()
        .filter(|m| m.channel_id == channel_id && m.user_id != self_id)
        .map(|m| m.user_id)
        .collect()
}

fn build_voice_telemetry(shared: &RuntimeShared, slot: &ServerSlot) -> VoiceTelemetry {
    let (client, stats, self_voice_id) = {
        let st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
        let has_live_session = st.client.voice_session().is_some();
        let self_id = st
            .snapshot
            .as_ref()
            .filter(|snap| {
                (snap.local_voice_channel_id().is_some() || has_live_session)
                    && !snap.is_self_server_muted_voice()
            })
            .map(|snap| snap.self_state.id);
        (st.client.clone(), st.last_voice_stats.clone(), self_id)
    };
    let active = client.active_voice_streams();
    let mut speaking_users: BTreeSet<SnowflakeId> = active
        .speakers(sdk::StreamTypeId::MIC)
        .map(|set| {
            set.iter()
                .copied()
                .map(crate::convert::sdk_snowflake_to_core)
                .collect()
        })
        .unwrap_or_default();
    let owns_voice = shared.voice_owner_server_id().as_deref() == Some(slot.id.as_str());
    if owns_voice
        && shared.local_speaking.load(Ordering::Acquire)
        && let Some(self_id) = self_voice_id
    {
        speaking_users.insert(self_id);
    }
    let local_input_dbfs = if owns_voice && self_voice_id.is_some() {
        let v = f32::from_bits(shared.local_input_dbfs_bits.load(Ordering::Acquire));
        v.is_finite().then_some(v)
    } else {
        None
    };
    let mut speaking_levels: BTreeMap<SnowflakeId, f32> = BTreeMap::new();
    if owns_voice {
        let remote_dbfs = shared
            .remote_voice_dbfs
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for &uid in &speaking_users {
            if Some(uid) == self_voice_id {
                if let Some(db) = local_input_dbfs {
                    speaking_levels.insert(uid, client_core::model::dbfs_to_speaking_level(db));
                }
            } else if let Some(&db) = remote_dbfs.get(&uid) {
                speaking_levels.insert(uid, client_core::model::dbfs_to_speaking_level(db));
            }
        }
    }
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
        if owns_voice {
            let dl = *shared
                .downlink_stats
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            merged.downlink_packet_loss_percent = dl.packet_loss_percent;
            merged.downlink_bitrate_bps = dl.bitrate_bps;
            merged.downlink_jitter_ms = dl.jitter_ms;
        }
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
        speaking_levels,
        desktop_audio_users,
        local_input_dbfs,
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
                        | ServerConnectionState::ProtocolMismatch { .. }
                        | ServerConnectionState::Offline { .. } => None,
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
                tracing::info!(
                    target: "client_runtime::connection",
                    server_id = %slot.id,
                    ?status,
                    "realtime connection status changed"
                );
                shared.emit_servers_changed();
            }
            if status == sdk::ConnectionStatus::Live {
                slot.presence_notify.notify_one();
                maybe_clear_orphaned_voice(shared, slot, my_gen);
                maybe_sync_slot_zephyrpass_profile(shared, slot, my_gen);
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
            maybe_clear_orphaned_voice(shared, slot, my_gen);
            maybe_sync_slot_zephyrpass_profile(shared, slot, my_gen);
        }
        sdk::ClientEvent::State(state_ev) => {
            shared.refresh_slot_snapshot(slot, false);
            let targets = state_event_invalidations(&state_ev.kind);
            if !targets.is_empty() {
                shared.event_tx.send(RuntimeEvent::AdminCacheInvalidated {
                    server_id: slot.id.clone(),
                    targets,
                });
            }
        }
        sdk::ClientEvent::Voice(voice_ev) => match voice_ev {
            sdk::VoiceEvent::Joined { session, .. } | sdk::VoiceEvent::Moved { session, .. } => {
                let validating = matches!(
                    session.status(),
                    sdk::VoiceStatus::Connecting
                        | sdk::VoiceStatus::ValidatingPath
                        | sdk::VoiceStatus::Migrating
                );
                shared.attach_voice_session_for(&slot.id, session);
                shared.set_voice_path_validating(slot, validating);
                shared.refresh_slot_snapshot(slot, false);
                shared.emit_telemetry_if_active(slot);
            }
            sdk::VoiceEvent::Attached { session, .. } => {
                let validating = matches!(
                    session.status(),
                    sdk::VoiceStatus::Connecting
                        | sdk::VoiceStatus::ValidatingPath
                        | sdk::VoiceStatus::Migrating
                );
                shared.attach_voice_session_for(&slot.id, session);
                shared.set_voice_path_validating(slot, validating);
                let latest = shared.current_audio_self_state();
                {
                    let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.desired_voice_self_state = Some(latest);
                    st.last_synced_voice_self_state = None;
                }
                slot.presence_notify.notify_one();
                shared.refresh_slot_snapshot(slot, false);
                shared.emit_telemetry_if_active(slot);
            }
            sdk::VoiceEvent::Left { .. } | sdk::VoiceEvent::Revoked { .. } => {
                shared.detach_voice_session_for(&slot.id);
                {
                    let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.last_voice_stats = VoiceStats::default();
                    st.desired_voice_self_state = None;
                    st.last_synced_voice_self_state = None;
                }
                shared.refresh_slot_snapshot(slot, false);
                shared.set_voice_path_validating(slot, false);
                shared.emit_telemetry_if_active(slot);
            }
            sdk::VoiceEvent::StatusChanged { status, .. } => {
                if status == sdk::VoiceStatus::Unreachable {
                    shared.detach_voice_session_for(&slot.id);
                }
                let validating = matches!(
                    status,
                    sdk::VoiceStatus::Connecting
                        | sdk::VoiceStatus::ValidatingPath
                        | sdk::VoiceStatus::Migrating
                );
                shared.refresh_slot_snapshot(slot, false);
                shared.set_voice_path_validating(slot, validating);
                shared.emit_telemetry_if_active(slot);
            }
        },
        sdk::ClientEvent::VoiceStats(stats) => {
            if shared.voice_owner_server_id().as_deref() == Some(slot.id.as_str()) {
                let overloaded = matches!(
                    stats.congestion_level,
                    Some(sdk::CongestionLevel::Overloaded)
                );
                shared.audio.set_server_overloaded(overloaded);
            }
            {
                let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                let rtt_ms = st.client.voice_session().and_then(|s| s.metrics().rtt_ms);
                st.last_voice_stats = sdk_voice_stats_to_core(&stats, rtt_ms);
            }
            shared.emit_telemetry_if_active(slot);
        }
        sdk::ClientEvent::Disconnected { will_reconnect, .. } => {
            tracing::warn!(
                target: "client_runtime::connection",
                server_id = %slot.id,
                will_reconnect,
                "realtime connection disconnected"
            );
            {
                let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.client_gen != my_gen {
                    return;
                }
                st.last_synced_projection = None;
                st.last_synced_voice_self_state = None;
                st.fail_status_waiters(AppError::NotConnected);
            }
            if will_reconnect {
                shared.set_initial_syncing(slot, false);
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
            shared.detach_voice_session_for(&slot.id);
            let mapped = sdk_auth_revoked_reason(&reason);
            tracing::warn!(
                target: "client_runtime::connection",
                server_id = %slot.id,
                reason = ?mapped,
                "server authentication revoked"
            );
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
                st.desired_status = None;
                st.desired_voice_self_state = None;
                st.last_synced_voice_self_state = None;
                st.last_synced_zp_profile = None;
                st.zp_account_mismatch = None;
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
            match &close_reason {
                sdk::CloseReason::ClientDisconnected | sdk::CloseReason::Shutdown => {
                    tracing::info!(
                        target: "client_runtime::connection",
                        server_id = %slot.id,
                        reason = ?close_reason,
                        "realtime connection closed"
                    );
                }
                _ => {
                    tracing::warn!(
                        target: "client_runtime::connection",
                        server_id = %slot.id,
                        reason = ?close_reason,
                        "realtime connection closed unexpectedly"
                    );
                }
            }
            let mut clear_snapshot = false;
            let mut changed = false;
            {
                let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.client_gen != my_gen {
                    return;
                }
                st.last_synced_projection = None;
                st.last_synced_voice_self_state = None;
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
                        st.desired_status = None;
                        Some(ServerConnectionState::Revoked(sdk_auth_revoked_reason(
                            reason,
                        )))
                    }
                    sdk::CloseReason::AuthExpired(_) => {
                        clear_snapshot = true;
                        st.desired_status = None;
                        Some(ServerConnectionState::Unauthenticated)
                    }
                    sdk::CloseReason::ClientDisconnected | sdk::CloseReason::Shutdown => None,
                    sdk::CloseReason::ServerClosed(reason) => {
                        clear_snapshot = true;
                        Some(ServerConnectionState::Offline {
                            reason: reason.clone(),
                        })
                    }
                    sdk::CloseReason::TlsInvalidCertificate => {
                        clear_snapshot = true;
                        Some(ServerConnectionState::Offline {
                            reason: "tls_invalid_certificate".to_owned(),
                        })
                    }
                    sdk::CloseReason::ProtocolError(detail) => {
                        clear_snapshot = true;
                        Some(ServerConnectionState::Offline {
                            reason: detail.clone(),
                        })
                    }
                    sdk::CloseReason::ReconnectExhausted => {
                        clear_snapshot = true;
                        Some(ServerConnectionState::Offline {
                            reason: String::new(),
                        })
                    }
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
                    st.desired_voice_self_state = None;
                    st.last_synced_voice_self_state = None;
                    st.last_synced_zp_profile = None;
                    st.zp_account_mismatch = None;
                }
            }
            shared.set_initial_syncing(slot, false);
            if clear_snapshot {
                shared.detach_voice_session_for(&slot.id);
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
            shared.event_tx.send(RuntimeEvent::BackgroundError {
                server_id: slot.id.clone(),
                error: sdk_error_to_app_error(&err),
            });
        }
    }
}

/// Cold-start crash recovery: once a fresh slot reaches `Live` with its initial snapshot,
/// if the server still reports a detached `VoiceAuthority` owned by this exact `device_id`
/// while this process has no active local `VoiceSession`, explicitly issues `voice.leave`
/// so the user starts out of voice cleanly without disturbing other devices.
fn maybe_clear_orphaned_voice(shared: &Arc<RuntimeShared>, slot: &Arc<ServerSlot>, my_gen: u64) {
    let orphan_client = {
        let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.client_gen != my_gen
            || st.cold_start_orphan_checked
            || st.client.connection_status() != sdk::ConnectionStatus::Live
            || st.snapshot.is_none()
        {
            return;
        }
        st.cold_start_orphan_checked = true;
        let is_local_orphan = st.client.voice_session().is_none()
            && st.snapshot.as_ref().is_some_and(|snap| {
                snap.self_state
                    .voice_authority
                    .as_ref()
                    .is_some_and(|auth| auth.detached && auth.device_id == shared.device_id)
            });
        is_local_orphan.then(|| st.client.clone())
    };
    if let Some(client) = orphan_client {
        let sid = slot.id.clone();
        shared.tokio.spawn(async move {
            tracing::info!(
                target: "client_runtime::voice",
                server_id = %sid,
                "clearing orphaned detached voice authority left by a previous process"
            );
            let _ = client.leave_voice().await;
        });
    }
}

/// After a ZephyrPass-authenticated server finishes cold-start or reconnect sync, checks whether
/// the local ZephyrPass session already holds a newer profile than the server snapshot and pushes
/// an immediate `POST /api/v2/me/profile/sync` when stale.
fn maybe_sync_slot_zephyrpass_profile(
    shared: &Arc<RuntimeShared>,
    slot: &Arc<ServerSlot>,
    my_gen: u64,
) {
    let issuer = {
        let st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.client_gen != my_gen
            || st.profile.connection != ServerConnectionState::Ready
            || !st.profile.auth_status.mode.allows_zephyrpass()
        {
            return;
        }
        let is_zp_user = st
            .snapshot
            .as_ref()
            .is_some_and(|snap| snap.self_state.auth_source == AuthSource::ZephyrPass);
        if !is_zp_user {
            return;
        }
        st.profile
            .auth_status
            .zephyrpass
            .as_ref()
            .map(|z| normalize_issuer_key(&z.issuer))
    };
    let Some(issuer) = issuer else {
        return;
    };
    let Some(session) = shared.zephyrpass.session_for(&issuer) else {
        return;
    };
    if session.profile_version <= 0 {
        return;
    }
    let needs_sync = {
        let st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
        st.client_gen == my_gen && slot_needs_zephyrpass_sync(&st, &session, false)
    };
    if !needs_sync {
        return;
    }
    let shared_clone = Arc::clone(shared);
    let slot_clone = Arc::clone(slot);
    shared.tokio.spawn(async move {
        shared_clone
            .sync_slot_zephyrpass_profile_bg(&slot_clone)
            .await;
    });
}
