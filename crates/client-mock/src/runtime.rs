//! Asynchronous mock runtime implementing [`ClientRuntime`] and [`DebugRuntime`] over the
//! in-memory [`MockBackend`] state engine.
//!
//! Owns all Stage-1 simulation timers (configurable round-trip latency, cold-start initial sync
//! skeleton delay, two-phase voice path validation, determinate avatar upload progress, and the
//! periodic 1200ms speaking/telemetry tick) on a single lightweight scheduler thread so the UI Shell
//! contains zero mock-delay or timer simulation code.

use crate::MockBackend;
use client_core::model::*;
use client_core::runtime::{
    BoxFuture, ClientRuntime, DebugRuntime, EventSender, LocalAudioCommand, RuntimeChannels,
    RuntimeEvent, RuntimeHandle, VoiceTelemetry, WatchSender, event_channel, oneshot,
    watch_channel,
};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Default simulated round-trip network latency in milliseconds for interactive UI verification.
pub const DEFAULT_MOCK_LATENCY_MS: u64 = 600;

/// Interval for simulated speaking-indicator pulses and `voice.stats` fluctuations.
const TELEMETRY_TICK_INTERVAL: Duration = Duration::from_millis(1200);

// ---------------------------------------------------------------------------
// Single-Thread Delayed Task Scheduler (Zero External Async Runtime Needed)
// ---------------------------------------------------------------------------

struct ScheduledJob {
    run_at: Instant,
    seq: u64,
    job: Box<dyn FnOnce() + Send>,
}

impl PartialEq for ScheduledJob {
    fn eq(&self, other: &Self) -> bool {
        self.run_at == other.run_at && self.seq == other.seq
    }
}

impl Eq for ScheduledJob {}

impl PartialOrd for ScheduledJob {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

// Reversed order so `BinaryHeap` pops the earliest deadline first.
impl Ord for ScheduledJob {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .run_at
            .cmp(&self.run_at)
            .then_with(|| other.seq.cmp(&self.seq))
    }
}

struct SchedulerQueue {
    jobs: BinaryHeap<ScheduledJob>,
    next_seq: u64,
    shutdown: bool,
}

struct MockScheduler {
    state: Arc<(Mutex<SchedulerQueue>, Condvar)>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl MockScheduler {
    fn new() -> Self {
        let state = Arc::new((
            Mutex::new(SchedulerQueue {
                jobs: BinaryHeap::new(),
                next_seq: 0,
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let worker_state = state.clone();
        let handle = thread::Builder::new()
            .name("zephyr-mock-runtime".to_string())
            .spawn(move || Self::run_loop(worker_state))
            .expect("failed to spawn mock runtime scheduler thread");

        Self {
            state,
            worker: Mutex::new(Some(handle)),
        }
    }

    fn schedule(&self, delay: Duration, job: impl FnOnce() + Send + 'static) {
        let (lock, cvar) = &*self.state;
        let mut queue = lock.lock().expect("mock scheduler mutex poisoned");
        if queue.shutdown {
            return;
        }
        let seq = queue.next_seq;
        queue.next_seq = queue.next_seq.wrapping_add(1);
        queue.jobs.push(ScheduledJob {
            run_at: Instant::now() + delay,
            seq,
            job: Box::new(job),
        });
        cvar.notify_one();
    }

    fn run_loop(state: Arc<(Mutex<SchedulerQueue>, Condvar)>) {
        let (lock, cvar) = &*state;
        loop {
            let next_job = {
                let mut queue = lock.lock().expect("mock scheduler mutex poisoned");
                loop {
                    if queue.shutdown {
                        return;
                    }
                    let Some(peek) = queue.jobs.peek() else {
                        queue = cvar.wait(queue).expect("mock scheduler condvar poisoned");
                        continue;
                    };
                    let now = Instant::now();
                    if peek.run_at <= now {
                        break queue.jobs.pop();
                    }
                    let wait = peek.run_at.saturating_duration_since(now);
                    let (updated, _) = cvar
                        .wait_timeout(queue, wait)
                        .expect("mock scheduler condvar poisoned");
                    queue = updated;
                }
            };
            if let Some(scheduled) = next_job {
                (scheduled.job)();
            }
        }
    }
}

impl Drop for MockScheduler {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.state;
        {
            let mut queue = lock.lock().expect("mock scheduler mutex poisoned");
            queue.shutdown = true;
            queue.jobs.clear();
            cvar.notify_all();
        }
        if let Some(handle) = self
            .worker
            .lock()
            .expect("mock worker mutex poisoned")
            .take()
        {
            let _ = handle.join();
        }
    }
}

// ---------------------------------------------------------------------------
// MockRuntime Implementation
// ---------------------------------------------------------------------------

struct MockRuntimeInner {
    backend: Mutex<MockBackend>,
    settings: Mutex<ClientSettings>,
    recording_status: Mutex<RecordingStatus>,
    recording_gen: AtomicU64,
    recording_stats: Mutex<RecordingStorageStats>,
    active_voice_channel: Mutex<Option<(String, SnowflakeId)>>,
    zephyrpass_sessions: Mutex<BTreeMap<String, ZephyrPassSessionSummary>>,
    cloud_sync_status: Mutex<CloudSyncStatus>,
    avatars: Mutex<BTreeMap<(String, String), AvatarAsset>>,
    avatar_seq: AtomicU64,
    active_server_id: Mutex<String>,
    simulated_latency_ms: AtomicU64,
    sync_gen: AtomicU64,
    voice_val_gen: AtomicU64,
    events_tx: EventSender<RuntimeEvent>,
    telemetry_tx: WatchSender<VoiceTelemetry>,
    scheduler: MockScheduler,
}

fn normalize_issuer_key(issuer: &str) -> String {
    issuer.trim().trim_end_matches('/').to_owned()
}

impl MockRuntimeInner {
    // Builds a `VoiceTelemetry` projection from the current backend state for `server_id`.
    fn extract_telemetry(backend: &MockBackend, server_id: &str) -> VoiceTelemetry {
        let Some(snap) = backend.snapshot(server_id) else {
            return VoiceTelemetry {
                server_id: server_id.to_string(),
                ..VoiceTelemetry::default()
            };
        };
        let speaking_levels = snap
            .speaking_users
            .iter()
            .enumerate()
            .map(|(idx, &uid)| {
                let phase = (snap.voice_stats.latency_ms as f32 * 0.45) + (idx as f32 * 1.7);
                let wave = 0.5 + 0.5 * phase.sin();
                (uid, 0.30 + 0.65 * wave)
            })
            .collect();
        VoiceTelemetry {
            server_id: server_id.to_string(),
            speaking_users: snap.speaking_users,
            speaking_levels,
            desktop_audio_users: snap.desktop_audio_users,
            local_input_dbfs: None,
            stats: Some(snap.voice_stats),
        }
    }

    fn apply_recording_settings(self: &Arc<Self>, rec: &RecordingSettings) {
        let in_voice = self
            .active_voice_channel
            .lock()
            .expect("mock active voice mutex poisoned")
            .is_some();
        let next_status = {
            let mut status = self
                .recording_status
                .lock()
                .expect("mock recording status mutex poisoned");
            status.include_desktop_audio = rec.include_desktop_audio;
            status.bitrate_kbps = rec.bitrate_kbps;
            if !status.is_recording() {
                status.phase = if in_voice && rec.pre_record_enabled {
                    RecordingPhase::PreRecording { buffered_secs: 0 }
                } else {
                    RecordingPhase::Idle
                };
            }
            status.clone()
        };
        self.events_tx
            .send(RuntimeEvent::RecordingStatusChanged(next_status));
    }

    fn start_recording(self: &Arc<Self>, channel_id: SnowflakeId) {
        let in_voice = self
            .active_voice_channel
            .lock()
            .expect("mock active voice mutex poisoned")
            .is_some();
        if !in_voice {
            return;
        }
        let rec_cfg = self
            .settings
            .lock()
            .expect("mock settings mutex poisoned")
            .recording
            .clone();
        let started = {
            let mut status = self
                .recording_status
                .lock()
                .expect("mock recording status mutex poisoned");
            if status.is_recording() {
                return;
            }
            let pre_recorded_secs = if rec_cfg.pre_record_enabled {
                rec_cfg.pre_record_secs.min(15)
            } else {
                0
            };
            let path = format!("mock-recording-{}.opus", channel_id.raw());
            *status = RecordingStatus {
                phase: RecordingPhase::Recording {
                    elapsed_ms: u64::from(pre_recorded_secs) * 1_000,
                    bytes_written: 4_096,
                    pre_recorded_secs,
                },
                active_file: Some(path),
                include_desktop_audio: rec_cfg.include_desktop_audio,
                bitrate_kbps: rec_cfg.bitrate_kbps,
            };
            status.clone()
        };
        let rec_gen = self
            .recording_gen
            .fetch_add(1, AtomicOrdering::SeqCst)
            .wrapping_add(1);
        self.events_tx
            .send(RuntimeEvent::RecordingStatusChanged(started));

        fn schedule_tick(weak: std::sync::Weak<MockRuntimeInner>, rec_gen: u64) {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let weak_next = weak.clone();
            inner.scheduler.schedule(Duration::from_secs(1), move || {
                let Some(inner) = weak_next.upgrade() else {
                    return;
                };
                if inner.recording_gen.load(AtomicOrdering::SeqCst) != rec_gen {
                    return;
                }
                let max_ms = u64::from(
                    inner
                        .settings
                        .lock()
                        .expect("mock settings mutex poisoned")
                        .recording
                        .max_duration_secs,
                ) * 1_000;
                let (updated, hit_limit) = {
                    let mut status = inner
                        .recording_status
                        .lock()
                        .expect("mock recording status mutex poisoned");
                    if let RecordingPhase::Recording {
                        elapsed_ms,
                        bytes_written,
                        ..
                    } = &mut status.phase
                    {
                        *elapsed_ms += 1_000;
                        *bytes_written += 8_000;
                        let reached = *elapsed_ms >= max_ms;
                        (Some(status.clone()), reached)
                    } else {
                        (None, false)
                    }
                };
                if hit_limit {
                    inner.stop_recording(RecordingStopReason::MaxDurationReached, true);
                } else if let Some(st) = updated {
                    inner
                        .events_tx
                        .send(RuntimeEvent::RecordingStatusChanged(st));
                    schedule_tick(weak_next, rec_gen);
                }
            });
        }
        schedule_tick(Arc::downgrade(self), rec_gen);
    }

    fn stop_recording(self: &Arc<Self>, reason: RecordingStopReason, still_in_channel: bool) {
        self.recording_gen.fetch_add(1, AtomicOrdering::SeqCst);
        let rec_cfg = self
            .settings
            .lock()
            .expect("mock settings mutex poisoned")
            .recording
            .clone();
        let (finished, next_status) = {
            let mut status = self
                .recording_status
                .lock()
                .expect("mock recording status mutex poisoned");
            let fin = match status.phase {
                RecordingPhase::Recording {
                    elapsed_ms,
                    bytes_written,
                    pre_recorded_secs,
                } => status
                    .active_file
                    .take()
                    .map(|file_path| RecordingFinishedReport {
                        file_path,
                        duration_ms: elapsed_ms,
                        bytes_written,
                        pre_recorded_secs,
                        stop_reason: reason,
                    }),
                _ => None,
            };
            status.phase = if still_in_channel && rec_cfg.pre_record_enabled {
                RecordingPhase::PreRecording { buffered_secs: 0 }
            } else {
                RecordingPhase::Idle
            };
            (fin, status.clone())
        };
        if let Some(report) = finished {
            let mut stats = self
                .recording_stats
                .lock()
                .expect("mock recording stats mutex poisoned");
            stats.file_count += 1;
            stats.total_bytes += report.bytes_written;
            self.events_tx.send(RuntimeEvent::RecordingFinished(report));
        }
        self.events_tx
            .send(RuntimeEvent::RecordingStatusChanged(next_status));
    }

    fn on_voice_channel_joined(self: &Arc<Self>, server_id: &str, channel_id: SnowflakeId) {
        let changed = {
            let mut active = self
                .active_voice_channel
                .lock()
                .expect("mock active voice mutex poisoned");
            let next = Some((server_id.to_owned(), channel_id));
            let changed = *active != next;
            *active = next;
            changed
        };
        if changed {
            self.stop_recording(RecordingStopReason::ChannelLeft, true);
            let auto_record = self
                .settings
                .lock()
                .expect("mock settings mutex poisoned")
                .recording
                .is_auto_record_channel(server_id, channel_id);
            if auto_record {
                self.start_recording(channel_id);
            }
        }
    }

    fn on_voice_channel_left(self: &Arc<Self>, server_id: &str) {
        let was_owner = {
            let mut active = self
                .active_voice_channel
                .lock()
                .expect("mock active voice mutex poisoned");
            if active.as_ref().is_some_and(|(sid, _)| sid == server_id) {
                *active = None;
                true
            } else {
                false
            }
        };
        if was_owner {
            self.stop_recording(RecordingStopReason::ChannelLeft, false);
        }
    }

    // Publishes the current list of mock ZephyrPass sessions.
    fn emit_zephyrpass_sessions(&self) {
        let sessions = self
            .zephyrpass_sessions
            .lock()
            .expect("mock zephyrpass mutex poisoned")
            .values()
            .cloned()
            .collect();
        self.events_tx
            .send(RuntimeEvent::ZephyrPassSessionsChanged(sessions));
    }

    // Resolves the signed-in mock ZephyrPass profile for `server_id`'s configured issuer.
    fn zephyrpass_profile_for_server(
        &self,
        server_id: &str,
    ) -> Result<ZephyrPassProfile, AppError> {
        let issuer = {
            let backend = self.backend.lock().expect("mock backend mutex poisoned");
            let profile = backend
                .list_servers()
                .into_iter()
                .find(|s| s.id == server_id)
                .ok_or(AppError::NotFound)?;
            if !profile.auth_status.mode.allows_zephyrpass() {
                return Err(AppError::AuthMethodDisabled);
            }
            profile
                .auth_status
                .zephyrpass
                .ok_or(AppError::AuthMethodDisabled)?
                .issuer
        };
        let key = normalize_issuer_key(&issuer);
        let sessions = self
            .zephyrpass_sessions
            .lock()
            .expect("mock zephyrpass mutex poisoned");
        let session = sessions.get(&key).ok_or(AppError::SessionExpired)?;
        if !session.has_services_scope {
            return Err(AppError::ZephyrPassInsufficientScope);
        }
        Ok(session.profile.clone())
    }

    // Publishes fresh server list, snapshot, telemetry, and debug state for `server_id`.
    fn emit_full_state(&self, server_id: &str) {
        let (servers, snapshot, telemetry, debug_state) = {
            let backend = self.backend.lock().expect("mock backend mutex poisoned");
            let servers = backend.list_servers();
            let snapshot = backend.snapshot(server_id).map(Arc::new);
            let telemetry = Self::extract_telemetry(&backend, server_id);
            let debug_state = backend.debug_state(server_id);
            (servers, snapshot, telemetry, debug_state)
        };
        self.events_tx.send(RuntimeEvent::ServersChanged(servers));
        self.events_tx.send(RuntimeEvent::SnapshotUpdated {
            server_id: server_id.to_string(),
            snapshot,
        });
        if let Some(state) = debug_state {
            self.events_tx.send(RuntimeEvent::DebugStateChanged {
                server_id: server_id.to_string(),
                state,
            });
        }
        self.telemetry_tx.send_replace(telemetry);
    }

    // Schedules the recurring 1200ms speaking/stats tick that publishes ONLY `VoiceTelemetry`
    // over the droppable `WatchChannel` (never re-sending full snapshots).
    fn schedule_next_telemetry_tick(weak: std::sync::Weak<Self>) {
        let Some(inner) = weak.upgrade() else {
            return;
        };
        let weak_next = weak.clone();
        inner.scheduler.schedule(TELEMETRY_TICK_INTERVAL, move || {
            let Some(inner) = weak_next.upgrade() else {
                return;
            };
            let active_id = inner
                .active_server_id
                .lock()
                .expect("active server mutex poisoned")
                .clone();
            let updated_telemetry = {
                let mut backend = inner.backend.lock().expect("mock backend mutex poisoned");
                if backend.tick(&active_id) {
                    Some(Self::extract_telemetry(&backend, &active_id))
                } else {
                    None
                }
            };
            if let Some(telemetry) = updated_telemetry {
                inner.telemetry_tx.send_replace(telemetry);
            }
            Self::schedule_next_telemetry_tick(weak_next);
        });
    }

    // Runs `op` after the configured simulated network latency (synchronously when `latency == 0`),
    // returning an executor-agnostic `BoxFuture`.
    fn run_rpc<T, F>(self: &Arc<Self>, op: F) -> BoxFuture<'static, Result<T, AppError>>
    where
        T: Send + 'static,
        F: FnOnce(&Arc<Self>) -> Result<T, AppError> + Send + 'static,
    {
        let delay_ms = self.simulated_latency_ms.load(AtomicOrdering::Relaxed);
        if delay_ms == 0 {
            let result = op(self);
            return Box::pin(async move { result });
        }
        let inner = self.clone();
        let (tx, rx) = oneshot();
        self.scheduler
            .schedule(Duration::from_millis(delay_ms), move || {
                tx.send(op(&inner));
            });
        Box::pin(async move { rx.await.unwrap_or(Err(AppError::Conflict)) })
    }
}

/// Asynchronous mock implementation of [`ClientRuntime`] and [`DebugRuntime`].
///
/// Retained permanently alongside future production runtimes so UI work, edge-case testing,
/// and the F12 Debug Panel continue operating offline without a live server.
pub struct MockRuntime {
    inner: Arc<MockRuntimeInner>,
}

impl MockRuntime {
    /// Spawns a new [`MockRuntime`] with the default interactive latency (`600ms`) and returns
    /// its [`RuntimeHandle`] paired with startup [`RuntimeChannels`].
    pub fn spawn() -> (RuntimeHandle, RuntimeChannels) {
        Self::spawn_with_latency(DEFAULT_MOCK_LATENCY_MS)
    }

    /// Spawns a new [`MockRuntime`] with an explicit simulated latency (`0ms` for instant tests).
    pub fn spawn_with_latency(latency_ms: u64) -> (RuntimeHandle, RuntimeChannels) {
        let backend = MockBackend::new();
        let initial_server_id = backend
            .list_servers()
            .first()
            .map(|srv| srv.id.clone())
            .unwrap_or_default();
        let initial_telemetry = MockRuntimeInner::extract_telemetry(&backend, &initial_server_id);
        let (events_tx, events_rx) = event_channel();
        let (telemetry_tx, telemetry_rx) = watch_channel(initial_telemetry);

        let inner = Arc::new(MockRuntimeInner {
            backend: Mutex::new(backend),
            settings: Mutex::new(ClientSettings::default()),
            recording_status: Mutex::new(RecordingStatus::default()),
            recording_gen: AtomicU64::new(0),
            recording_stats: Mutex::new(RecordingStorageStats::default()),
            active_voice_channel: Mutex::new(None),
            zephyrpass_sessions: Mutex::new(BTreeMap::new()),
            cloud_sync_status: Mutex::new(CloudSyncStatus::default()),
            avatars: Mutex::new(BTreeMap::new()),
            avatar_seq: AtomicU64::new(1),
            active_server_id: Mutex::new(initial_server_id),
            simulated_latency_ms: AtomicU64::new(latency_ms),
            sync_gen: AtomicU64::new(0),
            voice_val_gen: AtomicU64::new(0),
            events_tx,
            telemetry_tx,
            scheduler: MockScheduler::new(),
        });

        MockRuntimeInner::schedule_next_telemetry_tick(Arc::downgrade(&inner));

        let handle: RuntimeHandle = Arc::new(Self { inner });
        let channels = RuntimeChannels {
            events: events_rx,
            telemetry: telemetry_rx,
        };
        (handle, channels)
    }
}

impl ClientRuntime for MockRuntime {
    fn initial_servers(&self) -> Vec<ServerProfile> {
        self.inner
            .backend
            .lock()
            .expect("mock backend mutex poisoned")
            .list_servers()
    }

    fn initial_snapshot(&self, server_id: &str) -> Option<Arc<ServerSnapshot>> {
        self.inner
            .backend
            .lock()
            .expect("mock backend mutex poisoned")
            .snapshot(server_id)
            .map(Arc::new)
    }

    fn initial_input_devices(&self) -> Vec<AudioDeviceEntry> {
        AudioDeviceEntry::default_input_devices()
    }

    fn initial_output_devices(&self) -> Vec<AudioDeviceEntry> {
        AudioDeviceEntry::default_output_devices()
    }

    fn initial_desktop_sources(&self) -> Vec<DesktopAudioSourceEntry> {
        DesktopAudioSourceEntry::default_primary_sources()
    }

    fn initial_running_windows(&self) -> Vec<DesktopAudioSourceEntry> {
        DesktopAudioSourceEntry::default_running_windows()
    }

    fn initial_activity_privacy(&self, server_id: &str) -> ActivityPrivacy {
        self.inner
            .backend
            .lock()
            .expect("mock backend mutex poisoned")
            .activity_privacy(server_id)
    }

    fn initial_settings(&self) -> ClientSettings {
        self.inner
            .settings
            .lock()
            .expect("mock settings mutex poisoned")
            .clone()
    }

    fn initial_zephyrpass_sessions(&self) -> Vec<ZephyrPassSessionSummary> {
        self.inner
            .zephyrpass_sessions
            .lock()
            .expect("mock zephyrpass mutex poisoned")
            .values()
            .cloned()
            .collect()
    }

    fn initial_cloud_sync_status(&self) -> CloudSyncStatus {
        self.inner
            .cloud_sync_status
            .lock()
            .expect("mock cloud sync mutex poisoned")
            .clone()
    }

    fn initial_recording_status(&self) -> RecordingStatus {
        self.inner
            .recording_status
            .lock()
            .expect("mock recording status mutex poisoned")
            .clone()
    }

    fn default_recordings_dir(&self) -> String {
        std::env::temp_dir()
            .join("ZephyrVox")
            .join("recordings")
            .to_string_lossy()
            .into_owned()
    }

    fn backgrounds_dir(&self) -> String {
        std::env::temp_dir()
            .join("ZephyrVox")
            .join("backgrounds")
            .to_string_lossy()
            .into_owned()
    }

    fn recording_storage_stats(&self) -> BoxFuture<'_, Result<RecordingStorageStats, AppError>> {
        let stats = *self
            .inner
            .recording_stats
            .lock()
            .expect("mock recording stats mutex poisoned");
        Box::pin(async move { Ok(stats) })
    }

    fn clear_recordings(&self) -> BoxFuture<'_, Result<ClearRecordingsReport, AppError>> {
        let mut stats = self
            .inner
            .recording_stats
            .lock()
            .expect("mock recording stats mutex poisoned");
        let report = ClearRecordingsReport {
            deleted_files: stats.file_count as usize,
            freed_bytes: stats.total_bytes,
            remaining: RecordingStorageStats::default(),
        };
        *stats = RecordingStorageStats::default();
        Box::pin(async move { Ok(report) })
    }

    fn send_audio_command(&self, command: LocalAudioCommand) {
        match command {
            LocalAudioCommand::StartRecording { channel_id, .. } => {
                self.inner.start_recording(channel_id);
            }
            LocalAudioCommand::StopRecording => {
                let in_voice = self
                    .inner
                    .active_voice_channel
                    .lock()
                    .expect("mock active voice mutex poisoned")
                    .is_some();
                self.inner
                    .stop_recording(RecordingStopReason::Manual, in_voice);
            }
            _ => {}
        }
    }

    fn save_settings(&self, mut settings: ClientSettings) {
        settings.sanitize();
        let rec_changed = {
            let mut guard = self
                .inner
                .settings
                .lock()
                .expect("mock settings mutex poisoned");
            let changed = !guard.recording.engine_config_eq(&settings.recording);
            *guard = settings.clone();
            changed
        };
        if rec_changed {
            self.inner.apply_recording_settings(&settings.recording);
        }
    }

    fn flush_settings(&self) {}

    fn shutdown(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }

    fn open_external_url(&self, url: String) -> BoxFuture<'_, Result<(), AppError>> {
        Box::pin(async move {
            if url.bytes().any(|b| b.is_ascii_control()) {
                return Err(AppError::InvalidInput);
            }
            let trimmed = url.trim();
            if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
                Ok(())
            } else {
                Err(AppError::InvalidInput)
            }
        })
    }

    fn start_zephyrpass_login(
        &self,
        issuer: String,
        _client_id: Option<String>,
        include_sync_scope: bool,
    ) -> BoxFuture<'_, Result<ZephyrPassSessionSummary, AppError>> {
        self.inner.run_rpc(move |inner| {
            let key = normalize_issuer_key(&issuer);
            if key.is_empty() {
                return Err(AppError::InvalidInput);
            }
            let mut scopes = vec![
                "openid".to_owned(),
                "profile".to_owned(),
                "services".to_owned(),
                "offline_access".to_owned(),
            ];
            if include_sync_scope {
                scopes.push("sync".to_owned());
            }
            let session = ZephyrPassSessionSummary {
                issuer: key.clone(),
                profile: ZephyrPassProfile {
                    user_id: "zp-mock-carol".to_owned(),
                    username: "carol".to_owned(),
                    nickname: "Carol (ZephyrPass)".to_owned(),
                    avatar_url: None,
                    email: Some("carol@zephyrvox.top".to_owned()),
                },
                scopes,
                has_services_scope: true,
                has_sync_scope: include_sync_scope,
            };
            inner
                .zephyrpass_sessions
                .lock()
                .expect("mock zephyrpass mutex poisoned")
                .insert(key, session.clone());
            inner.emit_zephyrpass_sessions();
            Ok(session)
        })
    }

    fn cancel_zephyrpass_login(&self, _issuer: String) {}

    fn logout_zephyrpass(&self, issuer: String) -> BoxFuture<'_, Result<(), AppError>> {
        self.inner.run_rpc(move |inner| {
            let key = normalize_issuer_key(&issuer);
            inner
                .zephyrpass_sessions
                .lock()
                .expect("mock zephyrpass mutex poisoned")
                .remove(&key);
            let next = CloudSyncStatus::default();
            *inner
                .cloud_sync_status
                .lock()
                .expect("mock cloud sync mutex poisoned") = next.clone();
            inner
                .events_tx
                .send(RuntimeEvent::CloudSyncStatusChanged(next));
            inner.emit_zephyrpass_sessions();
            Ok(())
        })
    }

    fn sync_cloud_now(&self) -> BoxFuture<'_, Result<CloudSyncStatus, AppError>> {
        self.inner.run_rpc(move |inner| {
            let sessions = inner
                .zephyrpass_sessions
                .lock()
                .expect("mock zephyrpass mutex poisoned");
            let Some(session) = sessions
                .get(DEFAULT_ZEPHYRPASS_ISSUER)
                .or_else(|| sessions.values().next())
                .cloned()
            else {
                return Err(AppError::SessionExpired);
            };
            drop(sessions);

            if !session.has_sync_scope {
                let mut status = inner
                    .cloud_sync_status
                    .lock()
                    .expect("mock cloud sync mutex poisoned");
                status.phase = CloudSyncPhase::ScopeRequired;
                let snapshot = status.clone();
                inner
                    .events_tx
                    .send(RuntimeEvent::CloudSyncStatusChanged(snapshot));
                return Err(AppError::ZephyrPassSyncInsufficientScope);
            }

            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
                .unwrap_or(0);
            let prefs = inner
                .settings
                .lock()
                .expect("mock settings mutex poisoned")
                .cloud_sync
                .clone();
            let mut status = inner
                .cloud_sync_status
                .lock()
                .expect("mock cloud sync mutex poisoned");
            status.phase = CloudSyncPhase::Synced;
            status.last_synced_at_ms = Some(now_ms);
            if prefs.sync_settings {
                status.settings_revision += 1;
            }
            if prefs.sync_servers {
                status.servers_revision += 1;
            }
            let snapshot = status.clone();
            inner
                .events_tx
                .send(RuntimeEvent::CloudSyncStatusChanged(snapshot.clone()));
            Ok(snapshot)
        })
    }

    fn clear_cloud_sync_data(&self) -> BoxFuture<'_, Result<(), AppError>> {
        self.inner.run_rpc(move |inner| {
            let next = CloudSyncStatus::default();
            *inner
                .cloud_sync_status
                .lock()
                .expect("mock cloud sync mutex poisoned") = next.clone();
            inner
                .events_tx
                .send(RuntimeEvent::CloudSyncStatusChanged(next));
            Ok(())
        })
    }

    fn set_active_server(&self, server_id: &str) {
        let server_id = server_id.to_string();
        *self
            .inner
            .active_server_id
            .lock()
            .expect("active server mutex poisoned") = server_id.clone();

        let generation = self
            .inner
            .sync_gen
            .fetch_add(1, AtomicOrdering::SeqCst)
            .wrapping_add(1);
        let delay_ms = self
            .inner
            .simulated_latency_ms
            .load(AtomicOrdering::Relaxed);

        let target_has_workspace = {
            let backend = self
                .inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned");
            backend.snapshot(&server_id).is_some()
                && backend
                    .list_servers()
                    .iter()
                    .find(|s| s.id == server_id)
                    .is_some_and(|p| {
                        matches!(
                            p.connection,
                            ServerConnectionState::Ready
                                | ServerConnectionState::Syncing
                                | ServerConnectionState::Reconnecting
                        )
                    })
        };

        if target_has_workspace && delay_ms > 0 {
            // Simulate cold-start workspace snapshot sync skeleton before pushing the snapshot.
            let (servers, debug_state) = {
                let backend = self
                    .inner
                    .backend
                    .lock()
                    .expect("mock backend mutex poisoned");
                (backend.list_servers(), backend.debug_state(&server_id))
            };
            self.inner
                .events_tx
                .send(RuntimeEvent::ServersChanged(servers));
            self.inner.events_tx.send(RuntimeEvent::InitialSyncChanged {
                server_id: server_id.clone(),
                syncing: true,
            });
            self.inner.events_tx.send(RuntimeEvent::SnapshotUpdated {
                server_id: server_id.clone(),
                snapshot: None,
            });
            if let Some(state) = debug_state {
                self.inner.events_tx.send(RuntimeEvent::DebugStateChanged {
                    server_id: server_id.clone(),
                    state,
                });
            }

            let inner = self.inner.clone();
            self.inner
                .scheduler
                .schedule(Duration::from_millis(delay_ms), move || {
                    if inner.sync_gen.load(AtomicOrdering::SeqCst) != generation {
                        return;
                    }
                    inner.events_tx.send(RuntimeEvent::InitialSyncChanged {
                        server_id: server_id.clone(),
                        syncing: false,
                    });
                    inner.emit_full_state(&server_id);
                });
            return;
        }

        self.inner.events_tx.send(RuntimeEvent::InitialSyncChanged {
            server_id: server_id.clone(),
            syncing: false,
        });
        self.inner.emit_full_state(&server_id);
    }

    fn add_server(&self, card: ServerCard) -> BoxFuture<'_, Result<ServerProfile, AppError>> {
        self.inner.run_rpc(move |inner| {
            let profile = inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .add_server(card)?;
            *inner
                .active_server_id
                .lock()
                .expect("active server mutex poisoned") = profile.id.clone();
            inner.emit_full_state(&profile.id);
            Ok(profile)
        })
    }

    fn update_server_card(
        &self,
        server_id: String,
        card: ServerCard,
    ) -> BoxFuture<'_, Result<ServerProfile, AppError>> {
        self.inner.run_rpc(move |inner| {
            let profile = inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .update_server_card(&server_id, card)?;
            let active_id = inner
                .active_server_id
                .lock()
                .expect("active server mutex poisoned")
                .clone();
            inner.emit_full_state(&active_id);
            Ok(profile)
        })
    }

    fn remove_server(&self, server_id: String) -> BoxFuture<'_, Result<(), AppError>> {
        self.inner.run_rpc(move |inner| {
            let next_active = {
                let mut backend = inner.backend.lock().expect("mock backend mutex poisoned");
                backend.remove_server(&server_id)?;
                let mut active = inner
                    .active_server_id
                    .lock()
                    .expect("active server mutex poisoned");
                if *active == server_id {
                    *active = backend
                        .list_servers()
                        .first()
                        .map(|s| s.id.clone())
                        .unwrap_or_default();
                }
                active.clone()
            };
            inner.emit_full_state(&next_active);
            Ok(())
        })
    }

    fn reconnect(&self, server_id: String) -> BoxFuture<'_, Result<(), AppError>> {
        self.inner.run_rpc(move |inner| {
            let exists = inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .list_servers()
                .iter()
                .any(|s| s.id == server_id);
            if !exists {
                return Err(AppError::NotFound);
            }
            inner.emit_full_state(&server_id);
            Ok(())
        })
    }

    fn accept_presented_fingerprint(
        &self,
        server_id: String,
    ) -> BoxFuture<'_, Result<ServerProfile, AppError>> {
        self.inner.run_rpc(move |inner| {
            let profile = inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .accept_presented_fingerprint(&server_id)?;
            inner.emit_full_state(&server_id);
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
        self.inner.run_rpc(move |inner| {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .activate_owner(&server_id, &code, &username, &password, nickname.as_deref())?;
            inner.emit_full_state(&server_id);
            Ok(())
        })
    }

    fn activate_owner_with_zephyrpass(
        &self,
        server_id: String,
        code: String,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        self.inner.run_rpc(move |inner| {
            let profile = inner.zephyrpass_profile_for_server(&server_id)?;
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .activate_owner_with_zephyrpass(&server_id, &code, &profile)?;
            inner.emit_full_state(&server_id);
            Ok(())
        })
    }

    fn login(
        &self,
        server_id: String,
        username: String,
        password: String,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        self.inner.run_rpc(move |inner| {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .login(&server_id, &username, &password)?;
            inner.emit_full_state(&server_id);
            Ok(())
        })
    }

    fn login_with_zephyrpass(
        &self,
        server_id: String,
        invite: Option<String>,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        self.inner.run_rpc(move |inner| {
            let profile = inner.zephyrpass_profile_for_server(&server_id)?;
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .login_with_zephyrpass(&server_id, &profile, invite.as_deref())?;
            inner.emit_full_state(&server_id);
            Ok(())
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
        self.inner.run_rpc(move |inner| {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .register(
                    &server_id,
                    &username,
                    &password,
                    nickname.as_deref(),
                    invite.as_deref(),
                )?;
            inner.emit_full_state(&server_id);
            Ok(())
        })
    }

    fn logout(&self, server_id: String) -> BoxFuture<'_, Result<(), AppError>> {
        self.inner.run_rpc(move |inner| {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .logout(&server_id)?;
            inner.voice_val_gen.fetch_add(1, AtomicOrdering::SeqCst);
            inner
                .events_tx
                .send(RuntimeEvent::VoicePathValidatingChanged {
                    server_id: server_id.clone(),
                    validating: false,
                });
            inner.emit_full_state(&server_id);
            Ok(())
        })
    }

    fn update_server_profile(
        &self,
        server_id: String,
        if_match: String,
        name: String,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        self.inner.run_rpc(move |inner| {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .update_server_profile(&server_id, &if_match, &name)?;
            inner.emit_full_state(&server_id);
            Ok(())
        })
    }

    fn set_server_icon(
        &self,
        server_id: String,
        icon: Option<AvatarUploadInput>,
    ) -> BoxFuture<'_, Result<Option<String>, AppError>> {
        let Some(upload) = icon else {
            return self.inner.run_rpc(move |inner| {
                inner
                    .backend
                    .lock()
                    .expect("mock backend mutex poisoned")
                    .set_server_icon(&server_id, None)?;
                inner.emit_full_state(&server_id);
                Ok(None)
            });
        };
        let ext = AvatarImageFormat::from_mime(&upload.content_type)
            .map(AvatarImageFormat::extension)
            .unwrap_or("png");
        let seq = self.inner.avatar_seq.fetch_add(1, AtomicOrdering::Relaxed);
        let stored_filename = format!("mock-server-icon-{seq}.{ext}");
        let asset = AvatarAsset::Bytes {
            content_type: upload.content_type,
            data: Arc::from(upload.data),
        };
        let delay_ms = self
            .inner
            .simulated_latency_ms
            .load(AtomicOrdering::Relaxed);
        let inner = self.inner.clone();

        if delay_ms == 0 {
            let res = inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .set_server_icon(&server_id, Some(stored_filename.clone()));
            if res.is_ok() {
                inner
                    .avatars
                    .lock()
                    .expect("mock avatars mutex poisoned")
                    .insert((server_id.clone(), stored_filename.clone()), asset);
                inner.emit_full_state(&server_id);
            }
            return Box::pin(async move { res.map(|()| Some(stored_filename)) });
        }

        let step_ms = (delay_ms / 4).max(120);
        inner
            .events_tx
            .send(RuntimeEvent::ServerIconUploadProgress {
                server_id: server_id.clone(),
                progress: Some(15.0),
            });
        for (idx, pct) in [45.0_f32, 78.0_f32, 95.0_f32].into_iter().enumerate() {
            let inner_step = inner.clone();
            let sid = server_id.clone();
            inner.scheduler.schedule(
                Duration::from_millis(step_ms * (idx as u64 + 1)),
                move || {
                    inner_step
                        .events_tx
                        .send(RuntimeEvent::ServerIconUploadProgress {
                            server_id: sid,
                            progress: Some(pct),
                        });
                },
            );
        }

        let (tx, rx) = oneshot();
        let inner_done = inner.clone();
        inner
            .scheduler
            .schedule(Duration::from_millis(step_ms * 4), move || {
                let res = inner_done
                    .backend
                    .lock()
                    .expect("mock backend mutex poisoned")
                    .set_server_icon(&server_id, Some(stored_filename.clone()));
                inner_done
                    .events_tx
                    .send(RuntimeEvent::ServerIconUploadProgress {
                        server_id: server_id.clone(),
                        progress: None,
                    });
                if res.is_ok() {
                    inner_done
                        .avatars
                        .lock()
                        .expect("mock avatars mutex poisoned")
                        .insert((server_id.clone(), stored_filename.clone()), asset);
                    inner_done.emit_full_state(&server_id);
                }
                tx.send(res.map(|()| Some(stored_filename)));
            });
        Box::pin(async move { rx.await.unwrap_or(Err(AppError::Conflict)) })
    }

    fn set_presence_status(
        &self,
        server_id: String,
        status: PresenceStatus,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        // Presence over WS is low-latency and applied immediately in mock mode.
        let inner = self.inner.clone();
        Box::pin(async move {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .set_presence_status(&server_id, status)?;
            inner.emit_full_state(&server_id);
            Ok(())
        })
    }

    fn set_activity_privacy(
        &self,
        server_id: String,
        privacy: ActivityPrivacy,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .set_activity_privacy(&server_id, privacy)?;
            inner.emit_full_state(&server_id);
            Ok(())
        })
    }

    fn join_voice_channel(
        &self,
        server_id: String,
        channel_id: SnowflakeId,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        let delay_ms = self
            .inner
            .simulated_latency_ms
            .load(AtomicOrdering::Relaxed);
        let inner = self.inner.clone();

        if delay_ms == 0 {
            let result = {
                let mut backend = inner.backend.lock().expect("mock backend mutex poisoned");
                backend.join_voice_channel(&server_id, channel_id)
            };
            if result.is_ok() {
                inner.voice_val_gen.fetch_add(1, AtomicOrdering::SeqCst);
                inner.on_voice_channel_joined(&server_id, channel_id);
                inner
                    .events_tx
                    .send(RuntimeEvent::VoicePathValidatingChanged {
                        server_id: server_id.clone(),
                        validating: false,
                    });
                inner.emit_full_state(&server_id);
            }
            return Box::pin(async move { result });
        }

        // Two-phase simulation: Phase 1 simulates HTTP `/voice/join` control-plane latency;
        // Phase 2 simulates UDP path validation (`VoicePathValidatingChanged: true -> false`).
        let phase1_ms = (delay_ms / 2).max(160);
        let phase2_ms = (delay_ms - delay_ms / 2).max(220);
        let (tx, rx) = oneshot();

        self.inner
            .scheduler
            .schedule(Duration::from_millis(phase1_ms), move || {
                let res = {
                    let mut backend = inner.backend.lock().expect("mock backend mutex poisoned");
                    backend.join_voice_channel(&server_id, channel_id)
                };
                match res {
                    Ok(()) => {
                        let generation = inner
                            .voice_val_gen
                            .fetch_add(1, AtomicOrdering::SeqCst)
                            .wrapping_add(1);
                        inner.on_voice_channel_joined(&server_id, channel_id);
                        inner
                            .events_tx
                            .send(RuntimeEvent::VoicePathValidatingChanged {
                                server_id: server_id.clone(),
                                validating: true,
                            });
                        inner.emit_full_state(&server_id);

                        let inner_p2 = inner.clone();
                        let server_p2 = server_id.clone();
                        inner
                            .scheduler
                            .schedule(Duration::from_millis(phase2_ms), move || {
                                if inner_p2.voice_val_gen.load(AtomicOrdering::SeqCst) != generation
                                {
                                    return;
                                }
                                inner_p2
                                    .events_tx
                                    .send(RuntimeEvent::VoicePathValidatingChanged {
                                        server_id: server_p2,
                                        validating: false,
                                    });
                            });
                        tx.send(Ok(()));
                    }
                    Err(err) => tx.send(Err(err)),
                }
            });

        Box::pin(async move { rx.await.unwrap_or(Err(AppError::Conflict)) })
    }

    fn leave_voice_channel(&self, server_id: String) -> BoxFuture<'_, Result<(), AppError>> {
        self.inner.run_rpc(move |inner| {
            inner.voice_val_gen.fetch_add(1, AtomicOrdering::SeqCst);
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .leave_voice_channel(&server_id)?;
            inner.on_voice_channel_left(&server_id);
            inner
                .events_tx
                .send(RuntimeEvent::VoicePathValidatingChanged {
                    server_id: server_id.clone(),
                    validating: false,
                });
            inner.emit_full_state(&server_id);
            Ok(())
        })
    }

    fn update_self_nickname(
        &self,
        server_id: String,
        nickname: String,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        self.inner.run_rpc(move |inner| {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .update_self_nickname(&server_id, &nickname)?;
            inner.emit_full_state(&server_id);
            Ok(())
        })
    }

    fn set_self_avatar(
        &self,
        server_id: String,
        avatar: Option<AvatarUploadInput>,
    ) -> BoxFuture<'_, Result<Option<String>, AppError>> {
        let Some(upload) = avatar else {
            return self.inner.run_rpc(move |inner| {
                inner
                    .backend
                    .lock()
                    .expect("mock backend mutex poisoned")
                    .set_self_avatar(&server_id, None)?;
                inner.emit_full_state(&server_id);
                Ok(None)
            });
        };
        let ext = AvatarImageFormat::from_mime(&upload.content_type)
            .map(AvatarImageFormat::extension)
            .unwrap_or("png");
        let seq = self.inner.avatar_seq.fetch_add(1, AtomicOrdering::Relaxed);
        let stored_filename = format!("mock-avatar-{seq}.{ext}");
        let asset = AvatarAsset::Bytes {
            content_type: upload.content_type,
            data: Arc::from(upload.data),
        };

        let delay_ms = self
            .inner
            .simulated_latency_ms
            .load(AtomicOrdering::Relaxed);
        let inner = self.inner.clone();

        if delay_ms == 0 {
            let res = inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .set_self_avatar(&server_id, Some(stored_filename.clone()));
            if res.is_ok() {
                inner
                    .avatars
                    .lock()
                    .expect("mock avatars mutex poisoned")
                    .insert((server_id.clone(), stored_filename.clone()), asset);
                inner.emit_full_state(&server_id);
            }
            return Box::pin(async move { res.map(|()| Some(stored_filename)) });
        }

        // Stream determinate multipart upload progress updates (`15% -> 42% -> 74% -> 94% -> done`).
        let step_ms = (delay_ms / 4).max(120);
        inner.events_tx.send(RuntimeEvent::AvatarUploadProgress {
            server_id: server_id.clone(),
            progress: Some(15.0),
        });
        for (idx, pct) in [42.0_f32, 74.0_f32, 94.0_f32].into_iter().enumerate() {
            let inner_step = inner.clone();
            let sid = server_id.clone();
            inner.scheduler.schedule(
                Duration::from_millis(step_ms * (idx as u64 + 1)),
                move || {
                    inner_step
                        .events_tx
                        .send(RuntimeEvent::AvatarUploadProgress {
                            server_id: sid,
                            progress: Some(pct),
                        });
                },
            );
        }

        let (tx, rx) = oneshot();
        let inner_done = inner.clone();
        inner
            .scheduler
            .schedule(Duration::from_millis(step_ms * 4), move || {
                let res = inner_done
                    .backend
                    .lock()
                    .expect("mock backend mutex poisoned")
                    .set_self_avatar(&server_id, Some(stored_filename.clone()));
                inner_done
                    .events_tx
                    .send(RuntimeEvent::AvatarUploadProgress {
                        server_id: server_id.clone(),
                        progress: None,
                    });
                if res.is_ok() {
                    inner_done
                        .avatars
                        .lock()
                        .expect("mock avatars mutex poisoned")
                        .insert((server_id.clone(), stored_filename.clone()), asset);
                    inner_done.emit_full_state(&server_id);
                }
                tx.send(res.map(|()| Some(stored_filename)));
            });
        Box::pin(async move { rx.await.unwrap_or(Err(AppError::Conflict)) })
    }

    fn sync_self_profile(&self, server_id: String) -> BoxFuture<'_, Result<(), AppError>> {
        self.inner.run_rpc(move |inner| {
            let profile = inner.zephyrpass_profile_for_server(&server_id)?;
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .sync_self_profile(&server_id, &profile)?;
            inner.emit_full_state(&server_id);
            Ok(())
        })
    }

    fn fetch_media(
        &self,
        server_id: String,
        media_ref: String,
    ) -> BoxFuture<'_, Result<AvatarAsset, AppError>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            if !is_valid_media_ref(&media_ref) {
                return Err(AppError::InvalidInput);
            }
            inner
                .avatars
                .lock()
                .expect("mock avatars mutex poisoned")
                .get(&(server_id, media_ref))
                .cloned()
                .ok_or(AppError::NotFound)
        })
    }

    fn change_self_password(
        &self,
        server_id: String,
        old_password: String,
        new_password: String,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        self.inner.run_rpc(move |inner| {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .change_self_password(&server_id, &old_password, &new_password)?;
            inner.emit_full_state(&server_id);
            Ok(())
        })
    }

    fn create_group(
        &self,
        server_id: String,
        input: CreateGroupInput,
    ) -> BoxFuture<'_, Result<ChannelGroup, AppError>> {
        self.inner.run_rpc(move |inner| {
            let group = inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .create_group(&server_id, input)?;
            inner.emit_full_state(&server_id);
            Ok(group)
        })
    }

    fn update_group(
        &self,
        server_id: String,
        input: UpdateGroupInput,
    ) -> BoxFuture<'_, Result<ChannelGroup, AppError>> {
        self.inner.run_rpc(move |inner| {
            let group = inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .update_group(&server_id, input)?;
            inner.emit_full_state(&server_id);
            Ok(group)
        })
    }

    fn delete_group(
        &self,
        server_id: String,
        group_id: SnowflakeId,
        if_match: String,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        self.inner.run_rpc(move |inner| {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .delete_group(&server_id, group_id, &if_match)?;
            inner.emit_full_state(&server_id);
            Ok(())
        })
    }

    fn list_group_access(
        &self,
        server_id: String,
        group_id: SnowflakeId,
    ) -> BoxFuture<'_, Result<Vec<AccessEntry>, AppError>> {
        self.inner.run_rpc(move |inner| {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .list_group_access(&server_id, group_id)
        })
    }

    fn add_group_access(
        &self,
        server_id: String,
        group_id: SnowflakeId,
        if_match: String,
        principal: AccessPrincipal,
    ) -> BoxFuture<'_, Result<AccessEntry, AppError>> {
        self.inner.run_rpc(move |inner| {
            let entry = inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .add_group_access(&server_id, group_id, &if_match, principal)?;
            inner.emit_full_state(&server_id);
            Ok(entry)
        })
    }

    fn delete_group_access(
        &self,
        server_id: String,
        group_id: SnowflakeId,
        access_id: SnowflakeId,
        if_match: String,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        self.inner.run_rpc(move |inner| {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .delete_group_access(&server_id, group_id, access_id, &if_match)?;
            inner.emit_full_state(&server_id);
            Ok(())
        })
    }

    fn create_channel(
        &self,
        server_id: String,
        input: CreateChannelInput,
    ) -> BoxFuture<'_, Result<Channel, AppError>> {
        self.inner.run_rpc(move |inner| {
            let ch = inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .create_channel(&server_id, input)?;
            inner.emit_full_state(&server_id);
            Ok(ch)
        })
    }

    fn update_channel(
        &self,
        server_id: String,
        input: UpdateChannelInput,
    ) -> BoxFuture<'_, Result<Channel, AppError>> {
        self.inner.run_rpc(move |inner| {
            let ch = inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .update_channel(&server_id, input)?;
            inner.emit_full_state(&server_id);
            Ok(ch)
        })
    }

    fn delete_channel(
        &self,
        server_id: String,
        channel_id: SnowflakeId,
        if_match: String,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        self.inner.run_rpc(move |inner| {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .delete_channel(&server_id, channel_id, &if_match)?;
            inner.emit_full_state(&server_id);
            Ok(())
        })
    }

    fn list_channel_access(
        &self,
        server_id: String,
        channel_id: SnowflakeId,
    ) -> BoxFuture<'_, Result<Vec<AccessEntry>, AppError>> {
        self.inner.run_rpc(move |inner| {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .list_channel_access(&server_id, channel_id)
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
        self.inner.run_rpc(move |inner| {
            let entry = inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .add_channel_access(&server_id, channel_id, &if_match, principal, grant_parent)?;
            inner.emit_full_state(&server_id);
            Ok(entry)
        })
    }

    fn delete_channel_access(
        &self,
        server_id: String,
        channel_id: SnowflakeId,
        access_id: SnowflakeId,
        if_match: String,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        self.inner.run_rpc(move |inner| {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .delete_channel_access(&server_id, channel_id, access_id, &if_match)?;
            inner.emit_full_state(&server_id);
            Ok(())
        })
    }

    fn list_users(&self, server_id: String) -> BoxFuture<'_, Result<Vec<UserDetail>, AppError>> {
        self.inner.run_rpc(move |inner| {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .list_users(&server_id)
        })
    }

    fn admin_update_nickname(
        &self,
        server_id: String,
        user_id: SnowflakeId,
        nickname: String,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        self.inner.run_rpc(move |inner| {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .admin_update_nickname(&server_id, user_id, &nickname)?;
            inner.emit_full_state(&server_id);
            Ok(())
        })
    }

    fn admin_reset_password(
        &self,
        server_id: String,
        user_id: SnowflakeId,
        new_password: String,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        self.inner.run_rpc(move |inner| {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .admin_reset_password(&server_id, user_id, &new_password)?;
            inner.emit_full_state(&server_id);
            Ok(())
        })
    }

    fn kick_channel_member(
        &self,
        server_id: String,
        channel_id: SnowflakeId,
        user_id: SnowflakeId,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        self.inner.run_rpc(move |inner| {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .kick_channel_member(&server_id, channel_id, user_id)?;
            inner.emit_full_state(&server_id);
            Ok(())
        })
    }

    fn admin_ban_user(
        &self,
        server_id: String,
        user_id: SnowflakeId,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        self.inner.run_rpc(move |inner| {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .admin_ban_user(&server_id, user_id)?;
            inner.emit_full_state(&server_id);
            Ok(())
        })
    }

    fn admin_unban_user(
        &self,
        server_id: String,
        user_id: SnowflakeId,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        self.inner.run_rpc(move |inner| {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .admin_unban_user(&server_id, user_id)?;
            inner.emit_full_state(&server_id);
            Ok(())
        })
    }

    fn admin_delete_user(
        &self,
        server_id: String,
        user_id: SnowflakeId,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        self.inner.run_rpc(move |inner| {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .admin_delete_user(&server_id, user_id)?;
            inner.emit_full_state(&server_id);
            Ok(())
        })
    }

    fn list_invites(&self, server_id: String) -> BoxFuture<'_, Result<Vec<Invite>, AppError>> {
        self.inner.run_rpc(move |inner| {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .list_invites(&server_id)
        })
    }

    fn create_invite(
        &self,
        server_id: String,
        input: CreateInviteInput,
    ) -> BoxFuture<'_, Result<CreatedInvite, AppError>> {
        self.inner.run_rpc(move |inner| {
            let invite = inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .create_invite(&server_id, input)?;
            inner.emit_full_state(&server_id);
            Ok(invite)
        })
    }

    fn delete_invite(
        &self,
        server_id: String,
        invite_id: SnowflakeId,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        self.inner.run_rpc(move |inner| {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .delete_invite(&server_id, invite_id)?;
            inner.emit_full_state(&server_id);
            Ok(())
        })
    }

    fn create_role(
        &self,
        server_id: String,
        key: String,
        display_name: String,
        rank: i64,
    ) -> BoxFuture<'_, Result<Role, AppError>> {
        self.inner.run_rpc(move |inner| {
            let role = inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .create_role(&server_id, &key, &display_name, rank)?;
            inner.emit_full_state(&server_id);
            Ok(role)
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
        self.inner.run_rpc(move |inner| {
            let role = inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .update_role(&server_id, &key, &if_match, &display_name, rank)?;
            inner.emit_full_state(&server_id);
            Ok(role)
        })
    }

    fn delete_role(
        &self,
        server_id: String,
        key: String,
        if_match: String,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        self.inner.run_rpc(move |inner| {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .delete_role(&server_id, &key, &if_match)?;
            inner.emit_full_state(&server_id);
            Ok(())
        })
    }

    fn list_bindings(
        &self,
        server_id: String,
    ) -> BoxFuture<'_, Result<Vec<RoleBinding>, AppError>> {
        self.inner.run_rpc(move |inner| {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .list_bindings(&server_id)
        })
    }

    fn create_binding(
        &self,
        server_id: String,
        user_id: SnowflakeId,
        role_key: String,
        scope: ScopeRef,
    ) -> BoxFuture<'_, Result<RoleBinding, AppError>> {
        self.inner.run_rpc(move |inner| {
            let binding = inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .create_binding(&server_id, user_id, &role_key, scope)?;
            inner.emit_full_state(&server_id);
            Ok(binding)
        })
    }

    fn delete_binding(
        &self,
        server_id: String,
        binding_id: SnowflakeId,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        self.inner.run_rpc(move |inner| {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .delete_binding(&server_id, binding_id)?;
            inner.emit_full_state(&server_id);
            Ok(())
        })
    }

    fn get_permission_config(
        &self,
        server_id: String,
        scope: ScopeRef,
    ) -> BoxFuture<'_, Result<PermissionConfigView, AppError>> {
        self.inner.run_rpc(move |inner| {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .get_permission_config(&server_id, scope)
        })
    }

    fn update_permission_config(
        &self,
        server_id: String,
        scope: ScopeRef,
        if_match: String,
        config: BTreeMap<String, BTreeSet<Permission>>,
    ) -> BoxFuture<'_, Result<PermissionConfigView, AppError>> {
        self.inner.run_rpc(move |inner| {
            let view = inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .update_permission_config(&server_id, scope, &if_match, config)?;
            inner.emit_full_state(&server_id);
            Ok(view)
        })
    }

    fn reset_permission_config(
        &self,
        server_id: String,
        scope: ScopeRef,
        if_match: String,
    ) -> BoxFuture<'_, Result<PermissionConfigView, AppError>> {
        self.inner.run_rpc(move |inner| {
            let view = inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .reset_permission_config(&server_id, scope, &if_match)?;
            inner.emit_full_state(&server_id);
            Ok(view)
        })
    }

    fn transfer_ownership(
        &self,
        server_id: String,
        target_user_id: SnowflakeId,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        self.inner.run_rpc(move |inner| {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .transfer_ownership(&server_id, target_user_id)?;
            inner.emit_full_state(&server_id);
            Ok(())
        })
    }

    fn list_mutes(
        &self,
        server_id: String,
        scope: ScopeRef,
        kind_filter: Option<MuteKind>,
    ) -> BoxFuture<'_, Result<Vec<Mute>, AppError>> {
        self.inner.run_rpc(move |inner| {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .list_mutes(&server_id, scope, kind_filter)
        })
    }

    fn create_mute(
        &self,
        server_id: String,
        input: CreateMuteInput,
    ) -> BoxFuture<'_, Result<Mute, AppError>> {
        self.inner.run_rpc(move |inner| {
            let mute = inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .create_mute(&server_id, input)?;
            inner.emit_full_state(&server_id);
            Ok(mute)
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
        self.inner.run_rpc(move |inner| {
            let mute = inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .update_mute(&server_id, mute_id, &if_match, duration_minutes, &reason)?;
            inner.emit_full_state(&server_id);
            Ok(mute)
        })
    }

    fn delete_mute(
        &self,
        server_id: String,
        mute_id: SnowflakeId,
        if_match: String,
    ) -> BoxFuture<'_, Result<(), AppError>> {
        self.inner.run_rpc(move |inner| {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .delete_mute(&server_id, mute_id, &if_match)?;
            inner.emit_full_state(&server_id);
            Ok(())
        })
    }

    fn get_metrics(&self, server_id: String) -> BoxFuture<'_, Result<ServerMetrics, AppError>> {
        self.inner.run_rpc(move |inner| {
            inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned")
                .get_metrics(&server_id)
        })
    }

    fn debug(&self) -> Option<&dyn DebugRuntime> {
        Some(self)
    }
}

impl DebugRuntime for MockRuntime {
    fn debug_state(&self, server_id: &str) -> Option<DebugSimulationState> {
        self.inner
            .backend
            .lock()
            .expect("mock backend mutex poisoned")
            .debug_state(server_id)
    }

    fn simulated_latency_ms(&self) -> u64 {
        self.inner
            .simulated_latency_ms
            .load(AtomicOrdering::Relaxed)
    }

    fn set_simulated_latency_ms(&self, ms: u64) {
        self.inner
            .simulated_latency_ms
            .store(ms, AtomicOrdering::Relaxed);
    }

    fn set_persona(&self, server_id: &str, persona: MockPersona) {
        self.inner
            .backend
            .lock()
            .expect("mock backend mutex poisoned")
            .set_persona(server_id, persona);
        self.inner.emit_full_state(server_id);
    }

    fn toggle_speaking_pulse(&self, server_id: &str) {
        self.inner
            .backend
            .lock()
            .expect("mock backend mutex poisoned")
            .toggle_speaking_pulse(server_id);
        self.inner.emit_full_state(server_id);
    }

    fn toggle_remote_desktop_audio(&self, server_id: &str) {
        self.inner
            .backend
            .lock()
            .expect("mock backend mutex poisoned")
            .toggle_remote_desktop_audio(server_id);
        self.inner.emit_full_state(server_id);
    }

    fn simulate_other_device_voice(&self, server_id: &str) {
        self.inner
            .backend
            .lock()
            .expect("mock backend mutex poisoned")
            .simulate_other_device_voice(server_id);
        self.inner.emit_full_state(server_id);
    }

    fn toggle_overload(&self, server_id: &str) {
        self.inner
            .backend
            .lock()
            .expect("mock backend mutex poisoned")
            .toggle_overload(server_id);
        self.inner.emit_full_state(server_id);
    }

    fn toggle_syncing_banner(&self, server_id: &str) {
        self.inner
            .backend
            .lock()
            .expect("mock backend mutex poisoned")
            .toggle_syncing_banner(server_id);
        self.inner.emit_full_state(server_id);
    }

    fn arm_next_write_412(&self, server_id: &str) {
        self.inner
            .backend
            .lock()
            .expect("mock backend mutex poisoned")
            .arm_next_write_412(server_id);
        self.inner.emit_full_state(server_id);
    }

    fn hot_revoke_private_channel(&self, server_id: &str) {
        let revoked = self
            .inner
            .backend
            .lock()
            .expect("mock backend mutex poisoned")
            .hot_revoke_private_channel(server_id);
        self.inner.emit_full_state(server_id);
        if let Some(channel_id) = revoked {
            self.inner
                .events_tx
                .send(RuntimeEvent::ChannelVisibilityRevoked {
                    server_id: server_id.to_string(),
                    channel_id,
                });
        }
    }

    fn trigger_auth_revoked(&self, server_id: &str, reason: AuthRevokedReason) {
        self.inner
            .backend
            .lock()
            .expect("mock backend mutex poisoned")
            .trigger_auth_revoked(server_id, reason);
        self.inner.emit_full_state(server_id);
    }

    fn reset_all(&self) {
        let active_id = {
            let mut backend = self
                .inner
                .backend
                .lock()
                .expect("mock backend mutex poisoned");
            backend.reset_all();
            let first = backend
                .list_servers()
                .first()
                .map(|s| s.id.clone())
                .unwrap_or_default();
            *self
                .inner
                .active_server_id
                .lock()
                .expect("active server mutex poisoned") = first.clone();
            first
        };
        self.inner.sync_gen.fetch_add(1, AtomicOrdering::SeqCst);
        self.inner
            .voice_val_gen
            .fetch_add(1, AtomicOrdering::SeqCst);
        self.inner.emit_full_state(&active_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::task::{Context, Poll, Wake, Waker};

    struct ThreadUnparkWaker(thread::Thread);
    impl Wake for ThreadUnparkWaker {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
        fn wake_by_ref(self: &Arc<Self>) {
            self.0.unpark();
        }
    }

    fn block_on<F: Future>(fut: F) -> F::Output {
        let mut fut = std::pin::pin!(fut);
        let waker = Waker::from(Arc::new(ThreadUnparkWaker(thread::current())));
        let mut cx = Context::from_waker(&waker);
        loop {
            match fut.as_mut().poll(&mut cx) {
                Poll::Ready(out) => return out,
                Poll::Pending => thread::park(),
            }
        }
    }

    #[test]
    fn mock_runtime_emits_snapshot_and_telemetry_events() {
        let (runtime, mut channels) = MockRuntime::spawn_with_latency(0);
        let servers = runtime.initial_servers();
        assert!(!servers.is_empty());
        let sid = servers[0].id.clone();

        // Initial voice telemetry is already populated for the primary server.
        let initial_telemetry = channels.telemetry.borrow_cloned();
        assert_eq!(initial_telemetry.server_id, sid);

        // Creating a group emits ServersChanged + SnapshotUpdated through EventReceiver.
        let created = block_on(runtime.create_group(
            sid.clone(),
            CreateGroupInput {
                name: "Runtime Squad".to_string(),
                position: 50,
                visibility: Visibility::Public,
            },
        ))
        .expect("create group succeeds");
        assert_eq!(created.name, "Runtime Squad");

        let mut saw_snapshot = false;
        while let Some(ev) = channels.events.try_recv() {
            if let RuntimeEvent::SnapshotUpdated {
                server_id,
                snapshot: Some(snap),
            } = ev
                && server_id == sid
                && snap.groups.iter().any(|g| g.id == created.id)
            {
                saw_snapshot = true;
            }
        }
        assert!(saw_snapshot);

        // Hot-revoking private channel emits ChannelVisibilityRevoked.
        runtime
            .debug()
            .expect("mock exposes debug runtime")
            .hot_revoke_private_channel(&sid);
        let mut saw_revoked = false;
        while let Some(ev) = channels.events.try_recv() {
            if matches!(ev, RuntimeEvent::ChannelVisibilityRevoked { .. }) {
                saw_revoked = true;
            }
        }
        assert!(saw_revoked);
    }

    #[test]
    fn mock_runtime_delayed_rpc_completes_and_shuts_down_cleanly() {
        let (runtime, _channels) = MockRuntime::spawn_with_latency(25);
        let sid = runtime.initial_servers()[0].id.clone();
        let users = block_on(runtime.list_users(sid)).expect("delayed list_users succeeds");
        assert!(!users.is_empty());
        // Dropping `runtime` joins the scheduler thread cleanly without hanging.
        drop(runtime);
    }
}
