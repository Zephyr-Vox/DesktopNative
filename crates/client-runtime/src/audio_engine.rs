//! Local audio engine boundary separating `client-runtime` from `AudioKit`.
//!
//! While `AudioKit` is undergoing its own refactor, [`StubAudioEngine`] provides a clean,
//! zero-mock-hardware fallback that reports only the OS default endpoints and accepts voice
//! session handles safely without dropping control-plane or UDP path validation functionality.

use client_core::model::{LocalAudioSettings, LocalUserAudio, SnowflakeId};
use zephyrvox_sdk::VoiceSession;

/// Abstract audio pipeline contract consumed by [`crate::SdkRuntime`].
///
/// Once the refactored `AudioKit` crate lands, a real implementation will bind microphone
/// capture, DSP/VAD/PTT, Opus encode/decode, per-user mixing, and desktop loopback capture
/// directly to the active [`VoiceSession`] without modifying `client-runtime` or the UI shell.
/// OS endpoint enumeration and hot-plug discovery stay isolated in
/// [`client_platform::AudioDeviceEnumerator`].
pub trait AudioEngine: Send + Sync + 'static {
    /// Applies updated client-local audio settings (devices, volumes, VAD/PTT, DSP, mute state).
    fn apply_settings(&self, settings: LocalAudioSettings);

    /// Applies updated per-participant playback mix settings.
    fn update_peer_mix(&self, user_id: SnowflakeId, audio: LocalUserAudio);

    /// Attaches or detaches the live UDP [`VoiceSession`] carrying encoded media frames.
    fn attach_voice_session(&self, session: Option<VoiceSession>);

    /// Begins capturing desktop/process loopback audio for `source_id` onto stream type `2`.
    fn start_desktop_capture(&self, source_id: String);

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

    /// Releases hardware audio streams cleanly during application shutdown.
    fn shutdown(&self);
}

/// Safe placeholder [`AudioEngine`] used until `AudioKit` integration is wired in.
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
            "audio settings updated (AudioKit stub)"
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
            "peer audio mix updated (AudioKit stub)"
        );
    }

    fn attach_voice_session(&self, session: Option<VoiceSession>) {
        match session {
            Some(sess) => tracing::debug!(
                target: "client_runtime::audio",
                session_id = %sess.session_id(),
                channel_id = %sess.channel_id(),
                encrypted = sess.is_encrypted(),
                "voice session attached to AudioEngine stub"
            ),
            None => tracing::debug!(
                target: "client_runtime::audio",
                "voice session detached from AudioEngine stub"
            ),
        }
    }

    fn start_desktop_capture(&self, source_id: String) {
        tracing::debug!(
            target: "client_runtime::audio",
            %source_id,
            "desktop audio capture requested (AudioKit stub)"
        );
    }

    fn stop_desktop_capture(&self) {
        tracing::debug!(
            target: "client_runtime::audio",
            "desktop audio capture stopped (AudioKit stub)"
        );
    }

    fn set_ptt_active(&self, active: bool) {
        tracing::trace!(
            target: "client_runtime::audio",
            active,
            "push-to-talk state updated (AudioKit stub)"
        );
    }

    fn set_server_mute_state(&self, voice_muted: bool, desktop_muted: bool) {
        tracing::debug!(
            target: "client_runtime::audio",
            voice_muted,
            desktop_muted,
            "server moderation mute state updated (AudioKit stub)"
        );
    }

    fn shutdown(&self) {}
}
