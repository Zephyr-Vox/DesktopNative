//! Local audio engine boundary and `AudioKit` adapter for `client-runtime`.
//!
//! Keeps [`crate::SdkRuntime`] decoupled behind the [`AudioEngine`] trait so production runs
//! bind directly to `audiokit-engine` via [`AudioKitEngine`] while headless unit/integration
//! tests can inject [`StubAudioEngine`] or virtual-host [`AudioKitEngine`] instances.

mod audiokit_adapter;
pub mod cues;
pub mod denoise_models;
pub mod mapping;

pub use audiokit_adapter::AudioKitEngine;

use crate::downlink_stats::DownlinkStatsSnapshot;
use client_core::model::{
    LocalAudioSettings, LocalUserAudio, RecordingFinishedReport, RecordingSettings,
    RecordingStatus, SnowflakeId, SoundCue,
};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::runtime::Handle as TokioHandle;
use zephyrvox_sdk::VoiceSession;

/// Asynchronous callbacks emitted by an [`AudioEngine`] back into [`crate::SdkRuntime`].
///
/// Implementations may be invoked directly from the real-time audio worker thread and must
/// remain fast and nonblocking.
pub trait AudioRuntimeCallback: Send + Sync + 'static {
    /// Notifies the runtime when the local microphone transmission gate flips speaking state.
    fn on_local_speaking_changed(&self, speaking: bool);

    /// Notifies the runtime when the filtered local microphone input level (in dBFS) changes
    /// significantly or clears to `None` on detach/loss.
    fn on_local_input_level_changed(&self, input_dbfs: Option<f32>) {
        let _ = input_dbfs;
    }

    /// Notifies the runtime when audible post-gain remote voice loudness (in dBFS) changes
    /// significantly for any participant, or clears to an empty map on detach.
    fn on_remote_voice_levels_changed(&self, levels: BTreeMap<SnowflakeId, f32>) {
        let _ = levels;
    }

    /// Notifies the runtime when client-measured rolling downlink voice diagnostics change
    /// significantly, or reset to zeros on voice session detach.
    fn on_downlink_stats_changed(&self, stats: DownlinkStatsSnapshot) {
        let _ = stats;
    }

    /// Notifies the runtime when local desktop audio capture stops (explicitly, on failed start,
    /// or because the target process exited).
    fn on_desktop_capture_ended(&self, reason: Option<String>);

    /// Surfaces a non-fatal audio hardware degradation or device-lost warning to the UI shell.
    fn on_audio_warning(&self, message: String);

    /// Notifies the runtime when the local voice recorder transitions state or publishes a timer tick.
    fn on_recording_status_changed(&self, status: RecordingStatus) {
        let _ = status;
    }

    /// Notifies the runtime when a local `.opus` recording finalized cleanly to disk.
    fn on_recording_finished(&self, report: RecordingFinishedReport) {
        let _ = report;
    }

    /// Surfaces a recoverable local recording error to the UI shell.
    fn on_recording_error(&self, message: String) {
        let _ = message;
    }
}

/// Abstract audio pipeline contract consumed by [`crate::SdkRuntime`].
///
/// Binds microphone capture, DSP/VAD/PTT, Opus encode/decode, per-user mixing, desktop loopback
/// capture, and UI sound cues without leaking `audiokit` types into `client-core` or the UI shell.
/// OS endpoint enumeration and hot-plug discovery remain in [`client_platform::AudioDeviceEnumerator`].
pub trait AudioEngine: Send + Sync + 'static {
    /// Binds the runtime's Tokio worker handle and event callback before sessions attach.
    fn bind_runtime(&self, tokio: TokioHandle, callback: Arc<dyn AudioRuntimeCallback>) {
        let _ = (tokio, callback);
    }

    /// Applies updated client-local audio settings (devices, volumes, VAD/PTT, DSP, mute state).
    fn apply_settings(&self, settings: LocalAudioSettings);

    /// Applies updated per-participant playback mix settings for both voice and desktop streams.
    fn update_peer_mix(&self, user_id: SnowflakeId, audio: LocalUserAudio);

    /// Replaces the active per-participant mix table (used when switching or attaching servers).
    fn replace_peer_mixes(&self, mixes: &BTreeMap<SnowflakeId, LocalUserAudio>) {
        for (&user_id, &audio) in mixes {
            self.update_peer_mix(user_id, audio);
        }
    }

    /// Retires decoder and jitter-buffer state for a participant who left the active voice channel.
    fn remove_peer(&self, user_id: SnowflakeId) {
        let _ = user_id;
    }

    /// Attaches or detaches the live UDP [`VoiceSession`] carrying encoded media frames.
    fn attach_voice_session(&self, session: Option<VoiceSession>);

    /// Begins capturing desktop/process loopback audio for `source_id` onto stream type `2`.
    fn start_desktop_capture(&self, source_id: String);

    /// Reports whether the underlying audio engine supports desktop/process loopback capture.
    fn desktop_capture_supported(&self) -> bool {
        false
    }

    /// Stops active desktop/process loopback audio capture.
    fn stop_desktop_capture(&self);

    /// Updates active Push-to-Talk key state (`true` while held, `false` on release).
    fn set_ptt_active(&self, active: bool) {
        let _ = active;
    }

    /// Applies server-side moderation mute enforcement for the currently attached voice channel
    /// (`voice_muted` blocks mic capture/send; `desktop_muted` blocks desktop audio capture/send).
    fn set_server_mute_state(&self, voice_muted: bool, desktop_muted: bool) {
        let _ = (voice_muted, desktop_muted);
    }

    /// Updates server overload congestion status for automatic frame-rate downgrade.
    fn set_server_overloaded(&self, overloaded: bool) {
        let _ = overloaded;
    }

    /// Updates whether a detected game is currently active so `Auto` AI noise suppression can
    /// switch dynamically between lightweight GTCRN while gaming and DeepFilterNet3-LL otherwise.
    fn set_game_active(&self, active: bool) {
        let _ = active;
    }

    /// Notifies the audio engine that the operating system's default input and/or output endpoint
    /// changed so streams configured to follow `"default"` can seamlessly hot-reopen onto the new
    /// hardware endpoint.
    fn on_os_default_device_changed(&self, input_changed: bool, output_changed: bool) {
        let _ = (input_changed, output_changed);
    }

    /// Plays a discrete UI sound cue through the unified audio output stream.
    fn play_cue(&self, cue: SoundCue) {
        let _ = cue;
    }

    /// Applies updated local recording settings and fallback output directory to the recorder.
    fn apply_recording_settings(&self, settings: RecordingSettings, default_dir: PathBuf) {
        let _ = (settings, default_dir);
    }

    /// Starts local Ogg Opus recording for the currently attached voice channel.
    fn start_recording(
        &self,
        server_name: String,
        channel_name: String,
        timestamp_label: Option<String>,
    ) {
        let _ = (server_name, channel_name, timestamp_label);
    }

    /// Stops any active local recording and finalizes the `.opus` file.
    fn stop_recording(&self) {}

    /// Stops any active recording with `ChannelLeft` and clears pre-record state on an in-session
    /// channel switch without closing hardware audio streams.
    fn reset_recorder_for_channel_switch(&self) {}

    /// Returns the latest local voice recorder status snapshot.
    fn recording_status(&self) -> RecordingStatus {
        RecordingStatus::default()
    }

    /// Releases hardware audio streams and stops background workers cleanly during shutdown.
    fn shutdown(&self);
}

/// Headless no-op [`AudioEngine`] used in deterministic control-plane tests and hardware-free
/// fallback scenarios.
#[derive(Debug, Default)]
pub struct StubAudioEngine;

impl AudioEngine for StubAudioEngine {
    fn apply_settings(&self, settings: LocalAudioSettings) {
        tracing::trace!(
            target: "client_runtime::audio",
            input = %settings.input_device,
            output = %settings.output_device,
            mic_muted = settings.is_mic_muted(),
            deafened = settings.is_deafened(),
            "audio settings updated (stub engine)"
        );
    }

    fn update_peer_mix(&self, user_id: SnowflakeId, audio: LocalUserAudio) {
        tracing::trace!(
            target: "client_runtime::audio",
            %user_id,
            mic_volume = audio.mic_volume,
            desktop_volume = audio.desktop_volume,
            mic_muted = audio.mic_muted,
            desktop_muted = audio.desktop_muted,
            "peer audio mix updated (stub engine)"
        );
    }

    fn attach_voice_session(&self, session: Option<VoiceSession>) {
        match session {
            Some(sess) => tracing::debug!(
                target: "client_runtime::audio",
                session_id = %sess.session_id(),
                channel_id = %sess.channel_id(),
                encrypted = sess.is_encrypted(),
                "voice session attached (stub engine)"
            ),
            None => tracing::debug!(
                target: "client_runtime::audio",
                "voice session detached (stub engine)"
            ),
        }
    }

    fn start_desktop_capture(&self, source_id: String) {
        tracing::debug!(
            target: "client_runtime::audio",
            %source_id,
            "desktop audio capture requested (stub engine)"
        );
    }

    fn stop_desktop_capture(&self) {
        tracing::debug!(
            target: "client_runtime::audio",
            "desktop audio capture stopped (stub engine)"
        );
    }

    fn set_ptt_active(&self, active: bool) {
        tracing::trace!(
            target: "client_runtime::audio",
            active,
            "push-to-talk state updated (stub engine)"
        );
    }

    fn set_server_mute_state(&self, voice_muted: bool, desktop_muted: bool) {
        tracing::debug!(
            target: "client_runtime::audio",
            voice_muted,
            desktop_muted,
            "server moderation mute state updated (stub engine)"
        );
    }

    fn set_server_overloaded(&self, overloaded: bool) {
        tracing::trace!(
            target: "client_runtime::audio",
            overloaded,
            "server overload state updated (stub engine)"
        );
    }

    fn set_game_active(&self, active: bool) {
        tracing::trace!(
            target: "client_runtime::audio",
            active,
            "detected game activity state updated (stub engine)"
        );
    }

    fn play_cue(&self, cue: SoundCue) {
        tracing::trace!(
            target: "client_runtime::audio",
            ?cue,
            "UI sound cue ignored (stub engine)"
        );
    }

    fn shutdown(&self) {}
}
