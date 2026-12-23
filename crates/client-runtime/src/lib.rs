//! Production ZephyrVox DesktopNative runtime wired to `zephyrvox-sdk` and `client-platform`.
//!
//! Runs a lean multi-threaded Tokio worker pool (`2` worker threads by default) isolated from
//! GPUI's UI thread. Exposes the [`client_core::runtime::ClientRuntime`] trait so the GPUI
//! shell stays 100% decoupled from Tokio, HTTP/WS/UDP transports, and OS platform services.

pub mod activity_fsm;
pub mod audio_engine;
mod avatar_cache;
mod cloud_sync;
pub mod convert;
mod credentials;
pub mod downlink_stats;
mod persistence;
pub mod presence_sync;
mod rpc;
mod server_actor;
pub mod updater;
mod zephyrpass;

pub use audio_engine::{AudioEngine, AudioKitEngine, AudioRuntimeCallback, StubAudioEngine};

use crate::avatar_cache::AvatarCache;
use crate::cloud_sync::CloudSyncController;
use crate::downlink_stats::DownlinkStatsSnapshot;
use crate::persistence::{REGISTRY_VERSION, SettingsStore, load_registry};
use crate::presence_sync::{
    ActivityCoordinatorCmd, empty_signal_receiver, spawn_activity_coordinator,
};
use crate::server_actor::{RuntimeShared, ServerRegistryState, ServerSlot, ServerSlotState};
use crate::updater::UpdaterController;
use crate::zephyrpass::ZephyrPassManager;
use client_core::model::{
    AppError, RecordingFinishedReport, RecordingStatus, ServerConnectionState, SnowflakeId,
    VoiceStats,
};
use client_core::runtime::{
    RuntimeChannels, RuntimeEvent, RuntimeHandle, VoiceTelemetry, event_channel, watch_channel,
};
use client_platform::{AudioDeviceInventory, PlatformBundle, PowerNetworkEvent};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex as StdMutex, RwLock, Weak};
use std::time::Duration;
use tokio::runtime::{Builder as TokioBuilder, Runtime as TokioRuntime};
use tokio::sync::Notify;
use zephyrvox_sdk::transport::http::HttpTransport;
use zephyrvox_sdk::transport::realtime::WebSocketConnector;

/// Configuration options for constructing an [`SdkRuntime`].
pub struct SdkRuntimeConfig {
    /// OS platform capabilities (storage, secrets, tray, hotkeys, capture, activity, power).
    pub platform: PlatformBundle,
    /// Optional custom audio engine (`None` initializes a standby native [`AudioKitEngine`]).
    pub audio_engine: Option<Arc<dyn AudioEngine>>,
    /// Number of Tokio worker threads dedicated to background I/O (default: `2`).
    pub worker_threads: usize,
    /// Optional injected HTTP transport (used by `zephyrvox-testkit` integration tests).
    pub http_transport: Option<Arc<dyn HttpTransport>>,
    /// Optional injected WebSocket connector (used by `zephyrvox-testkit` integration tests).
    pub ws_connector: Option<Arc<dyn WebSocketConnector>>,
}

impl SdkRuntimeConfig {
    /// Creates a production [`SdkRuntimeConfig`] using `platform` and the native [`AudioKitEngine`].
    pub fn new(platform: PlatformBundle) -> Self {
        Self {
            platform,
            audio_engine: None,
            worker_threads: 2,
            http_transport: None,
            ws_connector: None,
        }
    }

    /// Replaces the default [`AudioKitEngine`] with an explicit [`AudioEngine`] implementation
    /// (for example [`StubAudioEngine`] or a virtual-host [`AudioKitEngine`] in tests).
    pub fn with_audio_engine(mut self, engine: Arc<dyn AudioEngine>) -> Self {
        self.audio_engine = Some(engine);
        self
    }

    /// Overrides the number of background Tokio worker threads (minimum `1`).
    pub fn with_worker_threads(mut self, threads: usize) -> Self {
        self.worker_threads = threads.max(1);
        self
    }

    /// Injects a custom [`HttpTransport`] for deterministic automated testing.
    pub fn with_http_transport(mut self, transport: Arc<dyn HttpTransport>) -> Self {
        self.http_transport = Some(transport);
        self
    }

    /// Injects a custom [`WebSocketConnector`] for deterministic automated testing.
    pub fn with_ws_connector(mut self, connector: Arc<dyn WebSocketConnector>) -> Self {
        self.ws_connector = Some(connector);
        self
    }
}

/// Production [`client_core::runtime::ClientRuntime`] owning a lean Tokio runtime, per-server
/// `zephyrvox_sdk::Client` instances, [`PlatformBundle`], and [`AudioEngine`].
pub struct SdkRuntime {
    pub(crate) shared: Arc<RuntimeShared>,
    tokio_runtime: StdMutex<Option<TokioRuntime>>,
}

impl SdkRuntime {
    /// Spawns a production [`SdkRuntime`] using `platform` and a standby native [`AudioKitEngine`].
    pub fn spawn(platform: PlatformBundle) -> (RuntimeHandle, RuntimeChannels) {
        Self::spawn_with_config(SdkRuntimeConfig::new(platform))
    }

    /// Spawns an [`SdkRuntime`] with custom audio engine, thread count, or test transport overrides.
    pub fn spawn_with_config(config: SdkRuntimeConfig) -> (RuntimeHandle, RuntimeChannels) {
        let tokio_runtime = TokioBuilder::new_multi_thread()
            .worker_threads(config.worker_threads.max(1))
            .thread_name("zephyr-rt")
            .enable_all()
            .build()
            .expect("failed to initialize ZephyrVox Tokio runtime");
        let tokio_handle = tokio_runtime.handle().clone();

        let (event_tx, event_rx) = event_channel::<RuntimeEvent>();
        let (telemetry_tx, telemetry_rx) = watch_channel(VoiceTelemetry::default());

        let app_dirs = config.platform.storage.directories().ok();
        let registry_path = app_dirs.as_ref().map(|dirs| dirs.servers_file());
        let settings_path = app_dirs.as_ref().map(|dirs| dirs.settings_file());
        let avatars_dir = app_dirs.as_ref().map(|dirs| dirs.avatars_dir());
        let sync_state_path = app_dirs.as_ref().map(|dirs| dirs.sync_state_file());
        let default_recordings_dir = app_dirs
            .as_ref()
            .map(|dirs| dirs.recordings_dir())
            .unwrap_or_else(|| std::env::temp_dir().join("ZephyrVox").join("recordings"));

        let persisted = registry_path
            .as_deref()
            .map(load_registry)
            .unwrap_or_else(|| persistence::PersistedRegistry {
                version: REGISTRY_VERSION,
                device_id: persistence::generate_device_id(),
                servers: Vec::new(),
            });
        let settings = SettingsStore::load(settings_path);
        settings.spawn_writer(&tokio_handle);
        let initial_settings = settings.snapshot();
        let initial_audio = initial_settings.audio;
        let initial_recording = initial_settings.recording;
        let initial_cloud_sync_enabled = initial_settings.cloud_sync.enabled;
        let initial_audio_self_state = (initial_audio.is_mic_muted(), initial_audio.is_deafened());
        let avatar_cache = AvatarCache::new(avatars_dir);
        let cloud_sync = CloudSyncController::load(sync_state_path);
        let zephyrpass = ZephyrPassManager::new(
            Arc::clone(&config.platform.secrets),
            persisted.device_id.clone(),
            config.http_transport.clone(),
            tokio_handle.clone(),
            event_tx.clone(),
        );
        let updater = Arc::new(UpdaterController::new(initial_settings.update_source));

        let audio: Arc<dyn AudioEngine> = match config.audio_engine {
            Some(engine) => engine,
            None => match AudioKitEngine::new_native(initial_audio.clone()) {
                Ok(engine) => Arc::new(engine),
                Err(err) => {
                    tracing::error!(
                        target: "client_runtime::audio",
                        %err,
                        "failed to initialize AudioKitEngine; falling back to StubAudioEngine"
                    );
                    Arc::new(StubAudioEngine)
                }
            },
        };

        let shared = Arc::new(RuntimeShared {
            tokio: tokio_handle,
            platform: config.platform,
            audio,
            device_id: persisted.device_id,
            registry_path,
            default_recordings_dir: default_recordings_dir.clone(),
            settings,
            avatar_cache,
            cloud_sync,
            zephyrpass,
            last_zp_profile_check: StdMutex::new(None),
            zp_profile_refresh_lock: tokio::sync::Mutex::new(()),
            updater,
            http_transport: config.http_transport,
            ws_connector: config.ws_connector,
            event_tx,
            telemetry_tx,
            registry: RwLock::new(ServerRegistryState::default()),
            persist_lock: StdMutex::new(()),
            audio_devices: RwLock::new(AudioDeviceInventory::default_only()),
            published_activity: RwLock::new(None),
            activity_cmd_tx: StdMutex::new(None),
            running_audio_windows: RwLock::new(Vec::new()),
            voice_transition_lock: StdMutex::new(()),
            voice_owner: StdMutex::new(None),
            audio_self_state: StdMutex::new(initial_audio_self_state),
            local_speaking: AtomicBool::new(false),
            local_input_dbfs_bits: AtomicU32::new(f32::NAN.to_bits()),
            remote_voice_dbfs: StdMutex::new(BTreeMap::new()),
            downlink_stats: StdMutex::new(DownlinkStatsSnapshot::default()),
            shutdown_started: AtomicBool::new(false),
        });

        let audio_callback: Arc<dyn AudioRuntimeCallback> = Arc::new(RuntimeAudioCallback {
            shared: Arc::downgrade(&shared),
        });
        shared
            .audio
            .bind_runtime(shared.tokio.clone(), audio_callback);
        shared.audio.apply_settings(initial_audio);
        shared
            .audio
            .apply_recording_settings(initial_recording, default_recordings_dir);

        // Hydrate persisted servers synchronously so `initial_servers()` has zero cold-start delay,
        // then kick off background probes and session resumptions on the Tokio pool.
        let mut bootstrap_slots = Vec::new();
        {
            let mut reg = shared.registry.write().unwrap_or_else(|e| e.into_inner());
            for entry in persisted.servers {
                let has_tokens = shared
                    .platform
                    .secrets
                    .load_tokens(&entry.id)
                    .ok()
                    .flatten()
                    .is_some();
                let initial_conn = if has_tokens {
                    ServerConnectionState::Syncing
                } else {
                    ServerConnectionState::Unauthenticated
                };
                let (client, events) = match shared.build_sdk_client(&entry.id, &entry.card) {
                    Ok(pair) => pair,
                    Err(err) => {
                        tracing::warn!(
                            target: "client_runtime",
                            server_id = %entry.id,
                            %err,
                            "skipping persisted server with invalid card"
                        );
                        continue;
                    }
                };
                let profile = RuntimeShared::placeholder_profile(
                    entry.id.clone(),
                    entry.canonical_server_id,
                    entry.display_name,
                    entry.icon,
                    entry.icon_hash,
                    entry.card,
                    initial_conn,
                );
                let slot = Arc::new(ServerSlot {
                    id: entry.id.clone(),
                    state: StdMutex::new(ServerSlotState {
                        profile,
                        client: client.clone(),
                        client_gen: 1,
                        presented_fingerprint: None,
                        snapshot: None,
                        known_channel_ids: BTreeSet::new(),
                        last_voice_stats: VoiceStats::default(),
                        initial_syncing: has_tokens,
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
                reg.order.push(entry.id.clone());
                reg.slots.insert(entry.id, Arc::clone(&slot));
                bootstrap_slots.push(slot);
            }
            reg.active_server_id = reg.order.first().cloned();
        }

        for slot in bootstrap_slots {
            let shared_clone = Arc::clone(&shared);
            shared.tokio.spawn(async move {
                let _ = shared_clone.bootstrap_persisted_slot(slot).await;
            });
        }

        // Start OS platform capability listeners, background auto-update loop, and cloud sync.
        start_platform_bridges(&shared);
        shared.updater.start_background_loop(&shared);
        if initial_cloud_sync_enabled {
            shared
                .cloud_sync
                .schedule_debounced(&shared, Duration::from_millis(800));
        }
        if !shared.zephyrpass.all_sessions().is_empty() {
            let shared_clone = Arc::clone(&shared);
            shared.tokio.spawn(async move {
                tokio::time::sleep(Duration::from_millis(1500)).await;
                if !shared_clone.is_shutdown() {
                    shared_clone.spawn_refresh_zephyrpass_profiles(false);
                }
            });
        }

        let runtime: RuntimeHandle = Arc::new(Self {
            shared,
            tokio_runtime: StdMutex::new(Some(tokio_runtime)),
        });
        let channels = RuntimeChannels {
            events: event_rx,
            telemetry: telemetry_rx,
        };
        (runtime, channels)
    }
}

impl Drop for SdkRuntime {
    fn drop(&mut self) {
        if let Some(rt) = self
            .tokio_runtime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            if !self.shared.is_shutdown() {
                let shared = Arc::clone(&self.shared);
                let done = Arc::new((StdMutex::new(false), Condvar::new()));
                let done_clone = Arc::clone(&done);
                rt.handle().spawn(async move {
                    shared.shutdown_async().await;
                    let (lock, cvar) = &*done_clone;
                    *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
                    cvar.notify_all();
                });
                let (lock, cvar) = &*done;
                let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                if !*guard {
                    let _ = cvar.wait_timeout(guard, Duration::from_secs(2));
                }
            }
            rt.shutdown_background();
        }
    }
}

/// Forwards nonblocking callbacks from [`AudioEngine`] into [`RuntimeShared`] without introducing
/// an `Arc` reference cycle.
struct RuntimeAudioCallback {
    shared: Weak<RuntimeShared>,
}

impl AudioRuntimeCallback for RuntimeAudioCallback {
    fn on_local_speaking_changed(&self, speaking: bool) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        shared.local_speaking.store(speaking, Ordering::Release);
        if let Some(owner_sid) = shared.voice_owner_server_id()
            && let Ok(slot) = shared.slot(&owner_sid)
        {
            shared.emit_telemetry_if_active(&slot);
        }
    }

    fn on_local_input_level_changed(&self, input_dbfs: Option<f32>) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        let bits = match input_dbfs {
            Some(v) if v.is_finite() => v.to_bits(),
            _ => f32::NAN.to_bits(),
        };
        shared.local_input_dbfs_bits.store(bits, Ordering::Release);
        if let Some(owner_sid) = shared.voice_owner_server_id()
            && let Ok(slot) = shared.slot(&owner_sid)
        {
            shared.emit_telemetry_if_active(&slot);
        }
    }

    fn on_remote_voice_levels_changed(&self, levels: BTreeMap<SnowflakeId, f32>) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        *shared
            .remote_voice_dbfs
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = levels;
        if let Some(owner_sid) = shared.voice_owner_server_id()
            && let Ok(slot) = shared.slot(&owner_sid)
        {
            shared.emit_telemetry_if_active(&slot);
        }
    }

    fn on_downlink_stats_changed(&self, stats: DownlinkStatsSnapshot) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        *shared
            .downlink_stats
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = stats;
        if let Some(owner_sid) = shared.voice_owner_server_id()
            && let Ok(slot) = shared.slot(&owner_sid)
        {
            shared.emit_telemetry_if_active(&slot);
        }
    }

    fn on_desktop_capture_ended(&self, reason: Option<String>) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        shared
            .event_tx
            .send(RuntimeEvent::DesktopAudioStopped { reason });
    }

    fn on_audio_warning(&self, message: String) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        shared.event_tx.send(RuntimeEvent::BackgroundError {
            server_id: String::new(),
            error: AppError::Audio(message),
        });
    }

    fn on_recording_status_changed(&self, status: RecordingStatus) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        shared
            .event_tx
            .send(RuntimeEvent::RecordingStatusChanged(status));
    }

    fn on_recording_finished(&self, report: RecordingFinishedReport) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        shared
            .event_tx
            .send(RuntimeEvent::RecordingFinished(report));
    }

    fn on_recording_error(&self, message: String) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        shared.event_tx.send(RuntimeEvent::RecordingFailed(message));
    }
}

/// Hooks `PlatformBundle` background listeners into `RuntimeShared` event and SDK reconnect loops.
///
/// Each no-op capability drops its [`client_core::runtime::EventSender`] immediately upon `start`,
/// causing the corresponding lightweight forwarding task to exit cleanly with zero idle overhead.
fn start_platform_bridges(shared: &Arc<RuntimeShared>) {
    // 1. Desktop audio window enumeration -> GPUI shell.
    {
        // Subscribe before capturing the baseline snapshot so window churn during startup is never dropped.
        let (tx, mut rx) = event_channel();
        let watcher_active = match shared.platform.desktop_capture.start_watcher(tx) {
            Ok(()) => true,
            Err(err) => {
                tracing::debug!(
                    target: "client_runtime::platform",
                    %err,
                    "desktop capture watcher inactive"
                );
                false
            }
        };

        let initial_windows = shared
            .platform
            .desktop_capture
            .list_running_windows()
            .unwrap_or_default();
        *shared
            .running_audio_windows
            .write()
            .unwrap_or_else(|e| e.into_inner()) = initial_windows;

        if watcher_active {
            let weak_shared = Arc::downgrade(shared);
            shared.tokio.spawn(async move {
                while let Some(windows) = rx.recv().await {
                    let Some(shared) = weak_shared.upgrade() else {
                        break;
                    };
                    let changed = {
                        let mut guard = shared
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
                        shared
                            .event_tx
                            .send(RuntimeEvent::RunningAudioWindowsChanged(windows));
                    }
                }
            });
        }
    }

    // 2. Audio input/output endpoint enumeration and hot-plug monitor -> GPUI shell.
    {
        // Register the OS hot-plug watcher before capturing the initial inventory so plug/unplug
        // transitions during startup are never lost between listing and subscribing.
        let (tx, mut rx) = event_channel();
        let watcher_active = match shared.platform.audio_devices.start_watcher(tx) {
            Ok(()) => true,
            Err(err) => {
                tracing::debug!(
                    target: "client_runtime::platform",
                    %err,
                    "audio device hot-plug watcher inactive"
                );
                false
            }
        };

        let initial = match shared.platform.audio_devices.list_devices() {
            Ok(inv) => inv,
            Err(err) => {
                tracing::warn!(
                    target: "client_runtime::platform",
                    %err,
                    "failed to enumerate initial audio devices; falling back to defaults"
                );
                AudioDeviceInventory::default_only()
            }
        };
        *shared
            .audio_devices
            .write()
            .unwrap_or_else(|e| e.into_inner()) = initial;

        if watcher_active {
            let weak_shared = Arc::downgrade(shared);
            shared.tokio.spawn(async move {
                while let Some(next) = rx.recv().await {
                    let Some(shared) = weak_shared.upgrade() else {
                        break;
                    };
                    let (
                        inputs_changed,
                        outputs_changed,
                        default_input_changed,
                        default_output_changed,
                    ) = {
                        let mut guard = shared
                            .audio_devices
                            .write()
                            .unwrap_or_else(|e| e.into_inner());
                        let default_input_changed = guard.default_input_id != next.default_input_id;
                        let default_output_changed =
                            guard.default_output_id != next.default_output_id;
                        guard.default_input_id = next.default_input_id;
                        guard.default_output_id = next.default_output_id;
                        let inputs_changed = (guard.inputs != next.inputs).then(|| {
                            guard.inputs = next.inputs.clone();
                            next.inputs
                        });
                        let outputs_changed = (guard.outputs != next.outputs).then(|| {
                            guard.outputs = next.outputs.clone();
                            next.outputs
                        });
                        (
                            inputs_changed,
                            outputs_changed,
                            default_input_changed,
                            default_output_changed,
                        )
                    };
                    if let Some(inputs) = inputs_changed {
                        shared
                            .event_tx
                            .send(RuntimeEvent::InputDevicesChanged(inputs));
                    }
                    if let Some(outputs) = outputs_changed {
                        shared
                            .event_tx
                            .send(RuntimeEvent::OutputDevicesChanged(outputs));
                    }
                    if default_input_changed || default_output_changed {
                        shared.audio.on_os_default_device_changed(
                            default_input_changed,
                            default_output_changed,
                        );
                    }
                }
            });
        }
    }

    // 3. Activity FSM coordinator (OS foreground games + music sessions + sleep/wake coordination).
    let activity_cmd_tx = {
        let supported = shared.platform.activity.is_supported();
        let (signal_tx, signal_rx) = event_channel();
        let detector_active = if supported {
            match shared.platform.activity.start(signal_tx) {
                Ok(()) => true,
                Err(err) => {
                    tracing::debug!(
                        target: "client_runtime::platform",
                        %err,
                        "activity detector failed to start"
                    );
                    false
                }
            }
        } else {
            false
        };
        let rx = if detector_active {
            signal_rx
        } else {
            empty_signal_receiver()
        };
        let tx = spawn_activity_coordinator(shared, rx, detector_active);
        *shared
            .activity_cmd_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(tx.clone());
        tx
    };

    // 4. Sleep/wake & network changes -> proactive WS reconnect, UDP migration, and FSM sleep guard.
    {
        let (tx, mut rx) = event_channel();
        match shared.platform.power.start(tx) {
            Ok(()) => {
                let weak_shared = Arc::downgrade(shared);
                shared.tokio.spawn(async move {
                    while let Some(event) = rx.recv().await {
                        match event {
                            PowerNetworkEvent::SystemDidWake => {
                                if let Some(shared) = weak_shared.upgrade() {
                                    for slot in shared.all_slots() {
                                        let (client, is_offline) = {
                                            let st = slot
                                                .state
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner());
                                            (
                                                st.client.clone(),
                                                matches!(
                                                    st.profile.connection,
                                                    ServerConnectionState::Offline { .. }
                                                ),
                                            )
                                        };
                                        if is_offline {
                                            let shared_retry = Arc::clone(&shared);
                                            shared.tokio.spawn(async move {
                                                let _ = shared_retry
                                                    .bootstrap_persisted_slot(slot)
                                                    .await;
                                            });
                                        } else {
                                            client.reconnect_now();
                                            if let Some(session) = client.voice_session() {
                                                session.trigger_migration();
                                            }
                                        }
                                    }
                                    let _ = activity_cmd_tx.send(ActivityCoordinatorCmd::Power(
                                        PowerNetworkEvent::SystemDidWake,
                                    ));
                                }
                            }
                            PowerNetworkEvent::NetworkChanged => {
                                if let Some(shared) = weak_shared.upgrade() {
                                    for slot in shared.all_slots() {
                                        let (client, is_offline) = {
                                            let st = slot
                                                .state
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner());
                                            (
                                                st.client.clone(),
                                                matches!(
                                                    st.profile.connection,
                                                    ServerConnectionState::Offline { .. }
                                                ),
                                            )
                                        };
                                        if is_offline {
                                            let shared_retry = Arc::clone(&shared);
                                            shared.tokio.spawn(async move {
                                                let _ = shared_retry
                                                    .bootstrap_persisted_slot(slot)
                                                    .await;
                                            });
                                        } else {
                                            client.reconnect_now();
                                            if let Some(session) = client.voice_session() {
                                                session.trigger_migration();
                                            }
                                        }
                                    }
                                }
                            }
                            PowerNetworkEvent::SystemWillSleep => {
                                tracing::debug!(
                                    target: "client_runtime::platform",
                                    "system entering sleep"
                                );
                                let _ = activity_cmd_tx.send(ActivityCoordinatorCmd::Power(
                                    PowerNetworkEvent::SystemWillSleep,
                                ));
                            }
                        }
                    }
                });
            }
            Err(err) => tracing::debug!(
                target: "client_runtime::platform",
                %err,
                "power/network watcher inactive"
            ),
        }
    }
}
