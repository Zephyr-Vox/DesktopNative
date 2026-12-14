//! Production ZephyrVox DesktopNative runtime wired to `zephyrvox-sdk` and `client-platform`.
//!
//! Runs a lean multi-threaded Tokio worker pool (`2` worker threads by default) isolated from
//! GPUI's UI thread. Exposes the [`client_core::runtime::ClientRuntime`] trait so the GPUI
//! shell stays 100% decoupled from Tokio, HTTP/WS/UDP transports, and OS platform services.

pub mod activity_fsm;
pub mod audio_engine;
mod avatar_cache;
pub mod convert;
mod credentials;
mod persistence;
pub mod presence_sync;
mod rpc;
mod server_actor;

pub use audio_engine::{AudioEngine, StubAudioEngine};

use crate::avatar_cache::AvatarCache;
use crate::persistence::{SettingsStore, load_registry};
use crate::presence_sync::{
    ActivityCoordinatorCmd, empty_signal_receiver, spawn_activity_coordinator,
};
use crate::server_actor::{RuntimeShared, ServerRegistryState, ServerSlot, ServerSlotState};
use client_core::model::{ServerConnectionState, VoiceStats};
use client_core::runtime::{
    RuntimeChannels, RuntimeEvent, RuntimeHandle, VoiceTelemetry, event_channel, watch_channel,
};
use client_platform::{AudioDeviceInventory, PlatformBundle, PowerNetworkEvent};
use std::collections::BTreeSet;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Condvar, Mutex as StdMutex, RwLock};
use std::time::Duration;
use tokio::runtime::{Builder as TokioBuilder, Runtime as TokioRuntime};
use tokio::sync::Notify;
use zephyrvox_sdk::transport::http::HttpTransport;
use zephyrvox_sdk::transport::realtime::WebSocketConnector;

/// Configuration options for constructing an [`SdkRuntime`].
pub struct SdkRuntimeConfig {
    /// OS platform capabilities (storage, secrets, tray, hotkeys, capture, activity, power).
    pub platform: PlatformBundle,
    /// Abstract audio engine (`StubAudioEngine` until `AudioKit` lands).
    pub audio_engine: Arc<dyn AudioEngine>,
    /// Number of Tokio worker threads dedicated to background I/O (default: `2`).
    pub worker_threads: usize,
    /// Optional injected HTTP transport (used by `zephyrvox-testkit` integration tests).
    pub http_transport: Option<Arc<dyn HttpTransport>>,
    /// Optional injected WebSocket connector (used by `zephyrvox-testkit` integration tests).
    pub ws_connector: Option<Arc<dyn WebSocketConnector>>,
}

impl SdkRuntimeConfig {
    /// Creates a production [`SdkRuntimeConfig`] using `platform` and [`StubAudioEngine`].
    pub fn new(platform: PlatformBundle) -> Self {
        Self {
            platform,
            audio_engine: Arc::new(StubAudioEngine),
            worker_threads: 2,
            http_transport: None,
            ws_connector: None,
        }
    }

    /// Replaces the [`AudioEngine`] implementation (e.g. with `AudioKit` once ready).
    pub fn with_audio_engine(mut self, engine: Arc<dyn AudioEngine>) -> Self {
        self.audio_engine = engine;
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
    /// Spawns a production [`SdkRuntime`] using `platform` and [`StubAudioEngine`].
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

        let persisted = registry_path
            .as_deref()
            .map(load_registry)
            .unwrap_or_else(|| persistence::PersistedRegistry {
                version: 1,
                device_id: persistence::generate_device_id(),
                servers: Vec::new(),
            });
        let settings = SettingsStore::load(settings_path);
        settings.spawn_writer(&tokio_handle);
        let initial_audio = settings.snapshot().audio;
        let initial_audio_self_state = (initial_audio.is_mic_muted(), initial_audio.is_deafened());
        let avatar_cache = AvatarCache::new(avatars_dir);

        let shared = Arc::new(RuntimeShared {
            tokio: tokio_handle,
            platform: config.platform,
            audio: config.audio_engine,
            device_id: persisted.device_id,
            registry_path,
            settings,
            avatar_cache,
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
            voice_owner_server_id: StdMutex::new(None),
            audio_self_state: StdMutex::new(initial_audio_self_state),
            shutdown_started: AtomicBool::new(false),
        });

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
                    entry.display_name,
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
                        server_clock_offset_ms: 0,
                    }),
                    presence_notify: Notify::new(),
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

        // Start OS platform capability listeners.
        start_platform_bridges(&shared);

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
                    let (inputs_changed, outputs_changed) = {
                        let mut guard = shared
                            .audio_devices
                            .write()
                            .unwrap_or_else(|e| e.into_inner());
                        let inputs_changed = (guard.inputs != next.inputs).then(|| {
                            guard.inputs = next.inputs.clone();
                            next.inputs
                        });
                        let outputs_changed = (guard.outputs != next.outputs).then(|| {
                            guard.outputs = next.outputs.clone();
                            next.outputs
                        });
                        (inputs_changed, outputs_changed)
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
