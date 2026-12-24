//! Production [`AudioEngine`] adapter backed by `audiokit-engine`.

use crate::audio_engine::cues::LazyCueBank;
use crate::audio_engine::denoise_models::load_denoise_model;
use crate::audio_engine::mapping::{
    DEFAULT_MAX_PAYLOAD_BYTES, effective_ai_noise_suppression, map_device_id, map_recorder_config,
    map_recording_finished, map_recording_status, map_settings, parse_desktop_capture_target,
    percent_to_gain, ptime_ms_for, source_key_for, stream_kind_for, stream_type_for,
    user_id_from_voice_source_key,
};
use crate::audio_engine::{AudioEngine, AudioRuntimeCallback};
use crate::downlink_stats::{DownlinkDiagnostics, DownlinkStatsSnapshot};
use audiokit::{PacketDuration, SourceKey, StreamEpoch};
use audiokit_engine::{
    AudioEngine as KitEngine, AudioHost, EngineCommand, EngineDeviceDirection, EngineError,
    EngineEvent, EngineEventSink, EngineTelemetry, InboundPacket, ModelArch, NativeAudioHost,
    OutboundPacket,
};
use bytes::Bytes;
use client_core::model::{
    LocalAiNoiseSuppressionMode, LocalAudioSettings, LocalInputMode, LocalUserAudio,
    RecordingSettings, RecordingStatus, SnowflakeId, SoundCue,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex as StdMutex, RwLock};
use std::time::{Duration, Instant};
use tokio::runtime::Handle as TokioHandle;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use zephyrvox_sdk::{CodecId, OutboundMedia, StreamTypeId, VoiceSession};

// Minimum dB delta required before forwarding a new local/remote voice level sample to UI telemetry.
const INPUT_METER_DELTA_DB: f32 = 0.4;

fn encode_opt_dbfs(value: Option<f32>) -> u32 {
    match value {
        Some(v) if v.is_finite() => v.to_bits(),
        _ => f32::NAN.to_bits(),
    }
}

fn decode_opt_dbfs(bits: u32) -> Option<f32> {
    let v = f32::from_bits(bits);
    v.is_finite().then_some(v)
}

// Per-stream outbound ZVX2 epoch tracker bumping whenever encoded packet duration changes.
#[derive(Default)]
struct OutboundStreamEpochs {
    by_stream: HashMap<u8, (u8, u16)>,
}

impl OutboundStreamEpochs {
    fn next_epoch(&mut self, stream_type: StreamTypeId, ptime_ms: u8) -> u16 {
        let entry = self
            .by_stream
            .entry(stream_type.get())
            .or_insert((ptime_ms, 1));
        if entry.0 != ptime_ms {
            entry.0 = ptime_ms;
            entry.1 = entry.1.wrapping_add(1).max(1);
        }
        entry.1
    }

    fn reset(&mut self) {
        self.by_stream.clear();
    }
}

// Shared nonblocking state accessed from AudioKit's worker thread callbacks.
struct BridgeShared {
    active_session: RwLock<Option<VoiceSession>>,
    outbound_epochs: StdMutex<OutboundStreamEpochs>,
    callback: RwLock<Option<Arc<dyn AudioRuntimeCallback>>>,
    last_local_speaking: AtomicBool,
    last_local_input_dbfs_bits: AtomicU32,
    last_remote_voice_dbfs: StdMutex<BTreeMap<SnowflakeId, f32>>,
    last_downlink_stats: StdMutex<DownlinkStatsSnapshot>,
}

impl BridgeShared {
    fn new() -> Self {
        Self {
            active_session: RwLock::new(None),
            outbound_epochs: StdMutex::new(OutboundStreamEpochs::default()),
            callback: RwLock::new(None),
            last_local_speaking: AtomicBool::new(false),
            last_local_input_dbfs_bits: AtomicU32::new(f32::NAN.to_bits()),
            last_remote_voice_dbfs: StdMutex::new(BTreeMap::new()),
            last_downlink_stats: StdMutex::new(DownlinkStatsSnapshot::default()),
        }
    }

    fn update_downlink_stats(&self, next: DownlinkStatsSnapshot) {
        let changed = {
            let mut guard = self
                .last_downlink_stats
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if guard.display_key() == next.display_key() {
                false
            } else {
                *guard = next;
                true
            }
        };
        if changed
            && let Some(cb) = self
                .callback
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        {
            cb.on_downlink_stats_changed(next);
        }
    }

    fn clear_local_speaking(&self) {
        let speaking_changed = self.last_local_speaking.swap(false, Ordering::AcqRel);
        let prev_dbfs = decode_opt_dbfs(
            self.last_local_input_dbfs_bits
                .swap(f32::NAN.to_bits(), Ordering::AcqRel),
        );
        let remote_cleared = {
            let mut guard = self
                .last_remote_voice_dbfs
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let had_any = !guard.is_empty();
            guard.clear();
            had_any
        };
        let downlink_cleared = {
            let mut guard = self
                .last_downlink_stats
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let had_any = *guard != DownlinkStatsSnapshot::default();
            *guard = DownlinkStatsSnapshot::default();
            had_any
        };
        if (speaking_changed || prev_dbfs.is_some() || remote_cleared || downlink_cleared)
            && let Some(cb) = self
                .callback
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        {
            if speaking_changed {
                cb.on_local_speaking_changed(false);
            }
            if prev_dbfs.is_some() {
                cb.on_local_input_level_changed(None);
            }
            if remote_cleared {
                cb.on_remote_voice_levels_changed(BTreeMap::new());
            }
            if downlink_cleared {
                cb.on_downlink_stats_changed(DownlinkStatsSnapshot::default());
            }
        }
    }
}

// Push-mode `EngineEventSink` forwarding encoded packets and lifecycle events off AudioKit's worker.
struct AudioKitSink {
    shared: Arc<BridgeShared>,
}

impl EngineEventSink for AudioKitSink {
    fn on_outbound_packet(&self, packet: OutboundPacket) {
        let Some(stream_type) = stream_type_for(packet.kind) else {
            return;
        };
        let session = self
            .shared
            .active_session
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(session) = session else {
            return;
        };
        if !session.is_current() {
            return;
        }
        let ptime_ms = ptime_ms_for(packet.duration);
        let stream_epoch = self
            .shared
            .outbound_epochs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .next_epoch(stream_type, ptime_ms);
        let frame = OutboundMedia {
            stream_type,
            codec_id: CodecId::OPUS,
            ptime_ms,
            media_flags: 0,
            stream_epoch,
            channel_seq: packet.sequence,
            payload: Bytes::from(packet.payload),
        };
        if let Err(err) = session.try_send_media(frame) {
            tracing::trace!(
                target: "client_runtime::audio",
                %err,
                stream = stream_type.get(),
                "dropped outbound voice packet"
            );
        }
    }

    fn on_telemetry(&self, telemetry: EngineTelemetry) {
        let speaking = telemetry.local_speaking && !telemetry.server_voice_muted;
        let prev_speaking = self
            .shared
            .last_local_speaking
            .swap(speaking, Ordering::AcqRel);
        let speaking_changed = prev_speaking != speaking;
        if speaking_changed {
            tracing::debug!(
                target: "client_runtime::audio",
                speaking,
                input_dbfs = ?telemetry.local_input_dbfs,
                speech_prob = ?telemetry.local_speech_probability,
                "local speaking state changed"
            );
        }

        let next_dbfs = if telemetry.server_voice_muted {
            None
        } else {
            telemetry.local_input_dbfs.filter(|v| v.is_finite())
        };
        let prev_dbfs = decode_opt_dbfs(
            self.shared
                .last_local_input_dbfs_bits
                .load(Ordering::Acquire),
        );
        let level_changed = match (prev_dbfs, next_dbfs) {
            (None, None) => false,
            (Some(a), Some(b)) => (a - b).abs() >= INPUT_METER_DELTA_DB,
            _ => true,
        };
        if level_changed {
            self.shared
                .last_local_input_dbfs_bits
                .store(encode_opt_dbfs(next_dbfs), Ordering::Release);
        }

        let mut next_remote: BTreeMap<SnowflakeId, f32> = BTreeMap::new();
        for (key, db) in telemetry.remote_voice_levels {
            if db.is_finite()
                && let Some(uid) = user_id_from_voice_source_key(key)
            {
                next_remote.insert(uid, db);
            }
        }
        let remote_changed = {
            let mut prev = self
                .shared
                .last_remote_voice_dbfs
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let changed = prev.len() != next_remote.len()
                || next_remote.iter().any(|(uid, &db)| {
                    prev.get(uid)
                        .is_none_or(|&old| (old - db).abs() >= INPUT_METER_DELTA_DB)
                });
            if changed {
                *prev = next_remote.clone();
            }
            changed
        };

        if (speaking_changed || level_changed || remote_changed)
            && let Some(cb) = self
                .shared
                .callback
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        {
            if speaking_changed {
                cb.on_local_speaking_changed(speaking);
            }
            if level_changed {
                cb.on_local_input_level_changed(next_dbfs);
            }
            if remote_changed {
                cb.on_remote_voice_levels_changed(next_remote);
            }
        }
    }

    fn on_event(&self, event: EngineEvent) {
        let cb = self
            .shared
            .callback
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        match event {
            EngineEvent::LifecycleChanged(state) => {
                tracing::debug!(
                    target: "client_runtime::audio",
                    ?state,
                    "AudioKit engine lifecycle transitioned"
                );
            }
            EngineEvent::CaptureDegraded { reason } => {
                tracing::warn!(
                    target: "client_runtime::audio",
                    %reason,
                    "microphone unavailable; voice session running in listen-only mode"
                );
                if let Some(cb) = cb {
                    cb.on_audio_warning(reason);
                }
            }
            EngineEvent::DeviceLost { direction, reason } => {
                tracing::warn!(
                    target: "client_runtime::audio",
                    ?direction,
                    %reason,
                    "active audio hardware stream lost"
                );
                if let Some(cb) = cb {
                    cb.on_audio_warning(reason);
                }
            }
            EngineEvent::DesktopCaptureEnded { reason } => {
                if let Some(ref detail) = reason {
                    tracing::warn!(
                        target: "client_runtime::audio",
                        reason = %detail,
                        "desktop audio capture ended unexpectedly"
                    );
                } else {
                    tracing::debug!(
                        target: "client_runtime::audio",
                        "desktop audio capture stopped"
                    );
                }
                if let Some(cb) = cb {
                    cb.on_desktop_capture_ended(reason);
                }
            }
            EngineEvent::Error(detail) => {
                tracing::warn!(
                    target: "client_runtime::audio",
                    %detail,
                    "AudioKit recoverable pipeline error"
                );
            }
            EngineEvent::RecordingStatusChanged(status) => {
                if let Some(cb) = cb {
                    cb.on_recording_status_changed(map_recording_status(status));
                }
            }
            EngineEvent::RecordingFinished(report) => {
                tracing::info!(
                    target: "client_runtime::audio",
                    path = %report.file_path.display(),
                    duration_ms = report.duration_ms,
                    bytes = report.bytes_written,
                    reason = ?report.stop_reason,
                    "local voice recording finalized"
                );
                if let Some(cb) = cb {
                    cb.on_recording_finished(map_recording_finished(report));
                }
            }
            EngineEvent::RecordingError(message) => {
                tracing::warn!(
                    target: "client_runtime::audio",
                    %message,
                    "local voice recording error"
                );
                if let Some(cb) = cb {
                    cb.on_recording_error(message);
                }
            }
        }
    }
}

// Mutable control-plane state protected by a short mutex (never held across `.await`).
struct AdapterState {
    tokio: Option<TokioHandle>,
    local_settings: LocalAudioSettings,
    ptt_active: bool,
    overloaded: bool,
    game_active: bool,
    max_payload_bytes: usize,
    session_attached: bool,
    session_gen: u64,
    desired_denoise_arch: Option<ModelArch>,
    loaded_denoise_arch: Option<ModelArch>,
    denoise_load_gen: u64,
    applied_peer_mixes: BTreeMap<SnowflakeId, LocalUserAudio>,
    inbound_task: Option<JoinHandle<()>>,
    tracked_remote_sources: Arc<StdMutex<BTreeSet<SourceKey>>>,
}

/// Live [`AudioEngine`] implementation powered by `audiokit-engine`.
///
/// Boots in zero-CPU [`audiokit_engine::EngineLifecycleState::Standby`] without opening any
/// hardware microphone or speaker until a voice session attaches or a UI sound cue plays.
pub struct AudioKitEngine {
    engine: Arc<StdMutex<Option<KitEngine>>>,
    shared: Arc<BridgeShared>,
    cues: LazyCueBank,
    state: Arc<StdMutex<AdapterState>>,
}

impl AudioKitEngine {
    /// Creates a production standby [`AudioKitEngine`] backed by [`NativeAudioHost`].
    pub fn new_native(initial_settings: LocalAudioSettings) -> Result<Self, EngineError> {
        Self::new_with_host(Arc::new(NativeAudioHost), initial_settings)
    }

    /// Creates a standby [`AudioKitEngine`] backed by an explicit [`AudioHost`] (such as
    /// [`audiokit_engine::VirtualAudioHost`] for automated tests).
    pub fn new_with_host(
        host: Arc<dyn AudioHost>,
        mut initial_settings: LocalAudioSettings,
    ) -> Result<Self, EngineError> {
        initial_settings.enforce_noise_suppression_exclusivity();
        let shared = Arc::new(BridgeShared::new());
        let sink: Arc<dyn EngineEventSink> = Arc::new(AudioKitSink {
            shared: Arc::clone(&shared),
        });
        let kit_settings = map_settings(
            &initial_settings,
            false,
            false,
            false,
            DEFAULT_MAX_PAYLOAD_BYTES,
        );
        let engine = KitEngine::start_standby_with_host(host, kit_settings, Some(sink))?;
        let cues = LazyCueBank::new();

        Ok(Self {
            engine: Arc::new(StdMutex::new(Some(engine))),
            shared,
            cues,
            state: Arc::new(StdMutex::new(AdapterState {
                tokio: None,
                local_settings: initial_settings,
                ptt_active: false,
                overloaded: false,
                game_active: false,
                max_payload_bytes: DEFAULT_MAX_PAYLOAD_BYTES,
                session_attached: false,
                session_gen: 0,
                desired_denoise_arch: None,
                loaded_denoise_arch: None,
                denoise_load_gen: 0,
                applied_peer_mixes: BTreeMap::new(),
                inbound_task: None,
                tracked_remote_sources: Arc::new(StdMutex::new(BTreeSet::new())),
            })),
        })
    }

    /// Returns a snapshot of the underlying `audiokit-engine` telemetry, if still running.
    pub fn engine_telemetry(&self) -> Option<EngineTelemetry> {
        self.engine
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(KitEngine::telemetry)
    }

    /// Returns the neural denoiser architecture currently loaded on the audio worker, or `None`
    /// while idle in Standby, disabled, or loading on a background thread.
    pub fn active_denoise_model_arch(&self) -> Option<ModelArch> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .loaded_denoise_arch
    }

    // Dispatches a single nonblocking control command to the live `audiokit-engine` worker.
    fn send_cmd(&self, cmd: EngineCommand) {
        send_engine_cmd(&self.engine, cmd);
    }

    // Recomputes and forwards `EngineAudioSettings` from the current `AdapterState`.
    fn push_settings(&self, st: &AdapterState) {
        let mapped = map_settings(
            &st.local_settings,
            st.ptt_active,
            st.overloaded,
            st.game_active,
            st.max_payload_bytes,
        );
        self.send_cmd(EngineCommand::UpdateSettings(mapped));
    }

    // Reconciles the resident neural denoiser weight archive with current session/tier state.
    // Loads `.zvdenoise` weights asynchronously on a Tokio blocking worker only while a voice
    // session is attached, and drops weights immediately when leaving voice or disabling AI NS.
    fn sync_denoise_model(&self, st: &mut AdapterState) {
        let target_arch = if st.session_attached {
            effective_ai_noise_suppression(st.local_settings.ai_noise_suppression, st.game_active)
                .expected_model_arch()
        } else {
            None
        };

        if st.desired_denoise_arch == target_arch {
            return;
        }

        st.denoise_load_gen = st.denoise_load_gen.wrapping_add(1).max(1);
        let load_gen = st.denoise_load_gen;

        match target_arch {
            None => {
                st.desired_denoise_arch = None;
                let had_loaded = st.loaded_denoise_arch.take().is_some();
                if had_loaded {
                    tracing::debug!(
                        target: "client_runtime::audio",
                        "releasing neural denoiser model weights"
                    );
                }
                self.send_cmd(EngineCommand::SetDenoiseModel(None));
            }
            Some(arch) => {
                let Some(tokio) = st.tokio.clone() else {
                    // Defer loading until `bind_runtime` attaches the Tokio handle.
                    st.desired_denoise_arch = None;
                    st.loaded_denoise_arch = None;
                    return;
                };
                st.desired_denoise_arch = Some(arch);
                if st.loaded_denoise_arch != Some(arch) {
                    st.loaded_denoise_arch = None;
                }

                let state_ref = Arc::clone(&self.state);
                let engine_ref = Arc::clone(&self.engine);
                let shared_ref = Arc::clone(&self.shared);
                tokio.spawn_blocking(move || {
                    let started = Instant::now();
                    let result = load_denoise_model(arch);

                    // Hold `state_ref` while dispatching `SetDenoiseModel` so command ordering
                    // strictly matches `AttachSession`/`DetachSession` and stale loads can never
                    // leak weights into Standby.
                    let warning = {
                        let mut st = state_ref.lock().unwrap_or_else(|e| e.into_inner());
                        if st.denoise_load_gen != load_gen
                            || !st.session_attached
                            || st.desired_denoise_arch != Some(arch)
                        {
                            // Stale load: drop `result` on this blocking thread.
                            return;
                        }
                        match result {
                            Ok(model) => {
                                let bytes = model.resident_bytes();
                                let delay_samples = model.delay_samples();
                                st.loaded_denoise_arch = Some(arch);
                                send_engine_cmd(
                                    &engine_ref,
                                    EngineCommand::SetDenoiseModel(Some(model)),
                                );
                                tracing::info!(
                                    target: "client_runtime::audio",
                                    arch = arch.as_str(),
                                    resident_bytes = bytes,
                                    delay_samples,
                                    elapsed_ms = started.elapsed().as_millis() as u64,
                                    "loaded neural denoiser model weights"
                                );
                                None
                            }
                            Err(msg) => {
                                st.loaded_denoise_arch = None;
                                tracing::warn!(
                                    target: "client_runtime::audio",
                                    arch = arch.as_str(),
                                    error = %msg,
                                    "failed to load neural denoiser model weights"
                                );
                                Some(msg)
                            }
                        }
                    };

                    if let Some(msg) = warning
                        && let Some(cb) = shared_ref
                            .callback
                            .read()
                            .unwrap_or_else(|e| e.into_inner())
                            .clone()
                    {
                        cb.on_audio_warning(msg);
                    }
                });
            }
        }
    }

    // Applies per-stream local playback gain and mute overrides for one participant.
    fn send_peer_mix(&self, user_id: SnowflakeId, audio: LocalUserAudio) {
        if let Some(mic_key) = source_key_for(user_id, StreamTypeId::MIC) {
            self.send_cmd(EngineCommand::SetRemoteSourceGain {
                key: mic_key,
                gain: percent_to_gain(audio.mic_volume),
                locally_muted: audio.mic_muted,
            });
        }
        if let Some(desk_key) = source_key_for(user_id, StreamTypeId::DESKTOP_AUDIO) {
            self.send_cmd(EngineCommand::SetRemoteSourceGain {
                key: desk_key,
                gain: percent_to_gain(audio.desktop_volume),
                locally_muted: audio.desktop_muted,
            });
        }
    }
}

impl Drop for AudioKitEngine {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl AudioEngine for AudioKitEngine {
    fn bind_runtime(&self, tokio: TokioHandle, callback: Arc<dyn AudioRuntimeCallback>) {
        *self
            .shared
            .callback
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(callback);
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.tokio = Some(tokio);
        self.sync_denoise_model(&mut st);
    }

    fn apply_settings(&self, mut settings: LocalAudioSettings) {
        settings.enforce_noise_suppression_exclusivity();
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mode_changed = st.local_settings.input_mode != settings.input_mode;
        let device_changed = st.local_settings.input_device != settings.input_device
            || st.local_settings.output_device != settings.output_device;
        let ai_ns_changed = st.local_settings.ai_noise_suppression != settings.ai_noise_suppression;
        if mode_changed
            || settings.input_mode != LocalInputMode::PushToTalk
            || settings.is_mic_muted()
        {
            st.ptt_active = false;
        }
        st.local_settings = settings;
        if mode_changed || device_changed || ai_ns_changed {
            tracing::info!(
                target: "client_runtime::audio",
                input_device = %st.local_settings.input_device,
                output_device = %st.local_settings.output_device,
                input_mode = ?st.local_settings.input_mode,
                ai_noise_suppression = ?st.local_settings.ai_noise_suppression,
                "updated audio configuration"
            );
        }
        tracing::debug!(
            target: "client_runtime::audio",
            input_mode = ?st.local_settings.input_mode,
            mic_muted = st.local_settings.is_mic_muted(),
            ptt_active = st.ptt_active,
            vad_threshold = st.local_settings.vad_threshold,
            "applying updated audio settings to AudioKit"
        );
        self.push_settings(&st);
        self.sync_denoise_model(&mut st);
    }

    fn update_peer_mix(&self, user_id: SnowflakeId, audio: LocalUserAudio) {
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if audio == LocalUserAudio::default() {
                st.applied_peer_mixes.remove(&user_id);
            } else {
                st.applied_peer_mixes.insert(user_id, audio);
            }
        }
        self.send_peer_mix(user_id, audio);
    }

    fn replace_peer_mixes(&self, mixes: &BTreeMap<SnowflakeId, LocalUserAudio>) {
        let stale_ids: Vec<SnowflakeId> = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let stale: Vec<SnowflakeId> = st
                .applied_peer_mixes
                .keys()
                .copied()
                .filter(|uid| {
                    mixes
                        .get(uid)
                        .is_none_or(|audio| *audio == LocalUserAudio::default())
                })
                .collect();
            st.applied_peer_mixes = mixes
                .iter()
                .filter(|(_, audio)| **audio != LocalUserAudio::default())
                .map(|(&uid, &audio)| (uid, audio))
                .collect();
            stale
        };
        for stale_uid in stale_ids {
            self.send_peer_mix(stale_uid, LocalUserAudio::default());
        }
        for (&user_id, &audio) in mixes {
            if audio != LocalUserAudio::default() {
                self.send_peer_mix(user_id, audio);
            }
        }
    }

    fn remove_peer(&self, user_id: SnowflakeId) {
        let saved_mix = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.applied_peer_mixes.get(&user_id).copied()
        };
        for stream_type in [StreamTypeId::MIC, StreamTypeId::DESKTOP_AUDIO] {
            if let Some(key) = source_key_for(user_id, stream_type) {
                self.send_cmd(EngineCommand::RemoveRemoteSource(key));
            }
        }
        if let Some(audio) = saved_mix {
            self.send_peer_mix(user_id, audio);
        }
    }

    fn attach_voice_session(&self, session: Option<VoiceSession>) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());

        // Stop any previous inbound UDP bridge before mutating session ownership.
        if let Some(prev_task) = st.inbound_task.take() {
            prev_task.abort();
        }

        match session {
            Some(sess) => {
                // Flush stale remote tracks when switching channels while keeping hardware open,
                // then immediately re-apply active local peer mix overrides before inbound media
                // resumes so muted or attenuated peers can never briefly unmute.
                let stale_keys: Vec<SourceKey> = {
                    let mut tracked = st
                        .tracked_remote_sources
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    std::mem::take(&mut *tracked).into_iter().collect()
                };
                if st.session_attached {
                    for key in &stale_keys {
                        self.send_cmd(EngineCommand::RemoveRemoteSource(*key));
                    }
                    if !stale_keys.is_empty() {
                        for (&user_id, &audio) in &st.applied_peer_mixes {
                            self.send_peer_mix(user_id, audio);
                        }
                    }
                }

                // Publish the new session for outbound Opus framing and sync payload MTU.
                self.shared
                    .outbound_epochs
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .reset();
                *self
                    .shared
                    .active_session
                    .write()
                    .unwrap_or_else(|e| e.into_inner()) = Some(sess.clone());
                let next_payload = sess.max_payload().clamp(64, 4000);
                if st.max_payload_bytes != next_payload {
                    st.max_payload_bytes = next_payload;
                    self.push_settings(&st);
                }

                // Spawn inbound UDP media pump translating ZVX2 frames into AudioKit packets.
                self.shared
                    .update_downlink_stats(DownlinkStatsSnapshot::default());
                st.session_gen = st.session_gen.wrapping_add(1).max(1);
                let base_epoch = st.session_gen.saturating_mul(1 << 16);
                if let Some(tokio) = st.tokio.as_ref() {
                    let engine_ref = Arc::clone(&self.engine);
                    let tracked_ref = Arc::clone(&st.tracked_remote_sources);
                    let shared_ref = Arc::clone(&self.shared);
                    let inbound_sess = sess;
                    st.inbound_task = Some(tokio.spawn(run_inbound_media_bridge(
                        inbound_sess,
                        engine_ref,
                        tracked_ref,
                        shared_ref,
                        base_epoch,
                    )));
                } else {
                    tracing::warn!(
                        target: "client_runtime::audio",
                        "voice session attached before Tokio handle was bound; inbound media inactive"
                    );
                }

                let was_attached = st.session_attached;
                if !st.session_attached {
                    st.session_attached = true;
                    self.send_cmd(EngineCommand::AttachSession);
                }
                self.sync_denoise_model(&mut st);
                tracing::info!(
                    target: "client_runtime::audio",
                    session_gen = st.session_gen,
                    max_payload_bytes = next_payload,
                    channel_switch = was_attached,
                    "attached audio engine voice session"
                );
            }
            None => {
                *self
                    .shared
                    .active_session
                    .write()
                    .unwrap_or_else(|e| e.into_inner()) = None;
                st.tracked_remote_sources
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clear();
                st.applied_peer_mixes.clear();
                self.shared.clear_local_speaking();
                if st.overloaded {
                    st.overloaded = false;
                    self.push_settings(&st);
                }
                if st.session_attached {
                    st.session_attached = false;
                    self.sync_denoise_model(&mut st);
                    self.send_cmd(EngineCommand::DetachSession);
                    tracing::info!(
                        target: "client_runtime::audio",
                        "detached audio engine voice session"
                    );
                } else {
                    self.sync_denoise_model(&mut st);
                }
            }
        }
    }

    fn start_desktop_capture(&self, source_id: String) {
        let output_device_id = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            map_device_id(&st.local_settings.output_device)
        };
        match parse_desktop_capture_target(&source_id, output_device_id) {
            Ok(target) => self.send_cmd(EngineCommand::StartDesktopCapture(target)),
            Err(reason) => {
                tracing::warn!(
                    target: "client_runtime::audio",
                    %source_id,
                    %reason,
                    "rejected invalid desktop audio capture source"
                );
                if let Some(cb) = self
                    .shared
                    .callback
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone()
                {
                    cb.on_desktop_capture_ended(Some(reason));
                }
            }
        }
    }

    fn desktop_capture_supported(&self) -> bool {
        self.engine
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|engine| {
                let caps = engine.desktop_capabilities();
                caps.system_loopback || caps.process_loopback
            })
    }

    fn stop_desktop_capture(&self) {
        self.send_cmd(EngineCommand::StopDesktopCapture);
    }

    fn set_ptt_active(&self, active: bool) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let effective = active
            && st.local_settings.input_mode == LocalInputMode::PushToTalk
            && !st.local_settings.is_mic_muted();
        if st.ptt_active == effective {
            return;
        }
        st.ptt_active = effective;
        tracing::debug!(
            target: "client_runtime::audio",
            requested = active,
            effective,
            "updating AudioKit Push-to-Talk state"
        );
        self.send_cmd(EngineCommand::SetPttActive(effective));
    }

    fn set_server_mute_state(&self, voice_muted: bool, desktop_muted: bool) {
        self.send_cmd(EngineCommand::SetServerMute {
            voice_muted,
            desktop_muted,
        });
    }

    fn set_server_overloaded(&self, overloaded: bool) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.overloaded == overloaded {
            return;
        }
        st.overloaded = overloaded;
        if st.local_settings.auto_overload_downgrade {
            self.push_settings(&st);
        }
    }

    fn set_game_active(&self, active: bool) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.game_active == active {
            return;
        }
        st.game_active = active;
        if st.local_settings.ai_noise_suppression == LocalAiNoiseSuppressionMode::Auto {
            tracing::info!(
                target: "client_runtime::audio",
                game_active = active,
                tier = if active { "gtcrn_split_band" } else { "deepfilternet3_ll" },
                "auto AI noise suppression switching tier"
            );
            self.push_settings(&st);
            self.sync_denoise_model(&mut st);
        }
    }

    fn on_os_default_device_changed(&self, input_changed: bool, output_changed: bool) {
        let (reopen_input, reopen_output) = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (
                input_changed && map_device_id(&st.local_settings.input_device).is_none(),
                output_changed && map_device_id(&st.local_settings.output_device).is_none(),
            )
        };
        if reopen_input {
            tracing::info!(
                target: "client_runtime::audio",
                "OS default input device changed while following system default; reopening capture"
            );
            self.send_cmd(EngineCommand::ReopenDevice(EngineDeviceDirection::Input));
        }
        if reopen_output {
            tracing::info!(
                target: "client_runtime::audio",
                "OS default output device changed while following system default; reopening playback"
            );
            self.send_cmd(EngineCommand::ReopenDevice(EngineDeviceDirection::Output));
            self.send_cmd(EngineCommand::ReopenDevice(
                EngineDeviceDirection::DesktopLoopback,
            ));
        }
    }

    fn play_cue(&self, cue: SoundCue) {
        if let Some(pcm) = self.cues.get_or_load(cue) {
            // AudioKit multiplies cue gain by `settings.output_gain` inside the render bus.
            self.send_cmd(EngineCommand::PlayCue {
                cue: pcm,
                gain: 1.0,
            });
        }
    }

    fn apply_recording_settings(&self, settings: RecordingSettings, default_dir: PathBuf) {
        let cfg = map_recorder_config(&settings, &default_dir);
        self.send_cmd(EngineCommand::UpdateRecorderConfig(cfg));
    }

    fn start_recording(
        &self,
        server_name: String,
        channel_name: String,
        timestamp_label: Option<String>,
    ) {
        self.send_cmd(EngineCommand::StartRecording {
            server_name,
            channel_name,
            timestamp_label,
        });
    }

    fn stop_recording(&self) {
        self.send_cmd(EngineCommand::StopRecording);
    }

    fn reset_recorder_for_channel_switch(&self) {
        self.send_cmd(EngineCommand::ResetRecorderChannel);
    }

    fn recording_status(&self) -> RecordingStatus {
        self.engine
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|engine| map_recording_status(engine.recording_status()))
            .unwrap_or_default()
    }

    fn shutdown(&self) {
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(task) = st.inbound_task.take() {
                task.abort();
            }
            st.session_attached = false;
            st.denoise_load_gen = st.denoise_load_gen.wrapping_add(1).max(1);
            st.desired_denoise_arch = None;
            st.loaded_denoise_arch = None;
            st.tracked_remote_sources
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
        }
        *self
            .shared
            .active_session
            .write()
            .unwrap_or_else(|e| e.into_inner()) = None;
        self.shared.clear_local_speaking();

        let existing = self.engine.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(mut engine) = existing {
            engine.stop();
        }
    }
}

fn send_engine_cmd(engine_slot: &StdMutex<Option<KitEngine>>, cmd: EngineCommand) {
    if let Some(engine) = engine_slot
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        && !engine.send_command(cmd)
    {
        tracing::debug!(
            target: "client_runtime::audio",
            "AudioKit command queue full or worker stopped"
        );
    }
}

// Per-source observed ZVX2 stream epoch and packet duration mapped to AudioKit's StreamEpoch.
struct SourceEpochState {
    wire_epoch: u16,
    duration: PacketDuration,
    epoch: u64,
}

// Streams inbound authenticated ZVX2 UDP media frames from `session` into `audiokit-engine`
// while tracking rolling-window downlink bitrate, packet loss, and jitter at 1 Hz.
async fn run_inbound_media_bridge(
    session: VoiceSession,
    engine_slot: Arc<StdMutex<Option<KitEngine>>>,
    tracked_sources: Arc<StdMutex<BTreeSet<SourceKey>>>,
    shared: Arc<BridgeShared>,
    base_epoch: u64,
) {
    let mut rx = session.subscribe_media();
    let mut source_states: HashMap<SourceKey, SourceEpochState> = HashMap::new();
    let mut downlink_diag = DownlinkDiagnostics::new();
    let mut stats_tick = tokio::time::interval(Duration::from_secs(1));
    stats_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            _ = stats_tick.tick() => {
                if !session.is_current() {
                    break;
                }
                shared.update_downlink_stats(downlink_diag.snapshot_at(Instant::now()));
            }
            recv = rx.recv() => match recv {
                Ok(media) => {
                    if !session.is_current() {
                        break;
                    }
                    downlink_diag.observe_at(
                        Instant::now(),
                        media.speaker_id.get(),
                        media.stream_type.get(),
                        media.stream_epoch,
                        media.channel_seq,
                        media.ptime_ms,
                        media.payload.len(),
                    );
                    if media.codec_id != CodecId::OPUS {
                        tracing::trace!(
                            target: "client_runtime::audio",
                            speaker = media.speaker_id.get(),
                            codec = media.codec_id.get(),
                            "skipping inbound media with unsupported codec_id"
                        );
                        continue;
                    }
                    let Some(kind) = stream_kind_for(media.stream_type) else {
                        continue;
                    };
                    let Some(source) = source_key_for(
                        crate::convert::sdk_snowflake_to_core(media.speaker_id),
                        media.stream_type,
                    ) else {
                        continue;
                    };
                    let Ok(duration) = PacketDuration::try_from(u16::from(media.ptime_ms)) else {
                        tracing::trace!(
                            target: "client_runtime::audio",
                            speaker = media.speaker_id.get(),
                            stream = media.stream_type.get(),
                            ptime_ms = media.ptime_ms,
                            "skipping inbound voice packet with unsupported ZVX2 ptime_ms"
                        );
                        continue;
                    };

                    // Bump AudioKit `StreamEpoch` whenever a peer's ZVX2 `stream_epoch` or `ptime_ms`
                    // changes so the decoder resets cleanly without dropping packets.
                    let epoch = match source_states.get_mut(&source) {
                        Some(entry) => {
                            if entry.wire_epoch != media.stream_epoch || entry.duration != duration {
                                entry.wire_epoch = media.stream_epoch;
                                entry.duration = duration;
                                entry.epoch = entry.epoch.saturating_add(1);
                            }
                            entry.epoch
                        }
                        None => {
                            let initial_epoch = base_epoch.saturating_add(1);
                            source_states.insert(
                                source,
                                SourceEpochState {
                                    wire_epoch: media.stream_epoch,
                                    duration,
                                    epoch: initial_epoch,
                                },
                            );
                            tracked_sources
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(source);
                            initial_epoch
                        }
                    };

                    let packet = InboundPacket {
                        source,
                        epoch: StreamEpoch(epoch),
                        kind,
                        sequence: media.channel_seq,
                        duration,
                        arrival_ns: 0,
                        payload: media.payload.to_vec(),
                    };
                    let guard = engine_slot.lock().unwrap_or_else(|e| e.into_inner());
                    let Some(engine) = guard.as_ref() else {
                        break;
                    };
                    if !engine.push_inbound_packet(packet) {
                        tracing::trace!(
                            target: "client_runtime::audio",
                            speaker = media.speaker_id.get(),
                            "inbound audio queue full; dropped packet"
                        );
                    }
                }
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    tracing::debug!(
                        target: "client_runtime::audio",
                        skipped,
                        "inbound voice media bridge lagged behind UDP receiver"
                    );
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    }

    shared.update_downlink_stats(DownlinkStatsSnapshot::default());
}
