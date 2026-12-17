//! High-frequency, droppable voice telemetry GPUI entity isolated from the primary `AppStore`.
//!
//! Updating speaking indicators and `voice.stats` in a dedicated entity allows full-screen
//! settings and onboarding overlays to ignore 30Hz voice telemetry ticks completely while the
//! live workspace stays responsive.

use client_core::model::{SnowflakeId, VoiceStats, dbfs_to_speaking_level};
use client_core::runtime::VoiceTelemetry;
use gpui_kit::Context;

/// GPUI entity storing the latest voice diagnostic and speaking-activity telemetry projection.
pub struct VoiceTelemetryStore {
    current: VoiceTelemetry,
}

impl VoiceTelemetryStore {
    /// Creates a new [`VoiceTelemetryStore`] seeded with `initial` telemetry.
    pub fn new(initial: VoiceTelemetry) -> Self {
        Self { current: initial }
    }

    /// Replaces the stored telemetry snapshot and notifies observers only when content changed.
    pub fn update_telemetry(&mut self, next: VoiceTelemetry, cx: &mut Context<Self>) {
        if self.current != next {
            self.current = next;
            cx.notify();
        }
    }

    /// Returns `true` when `user_id` is currently reported as speaking on `server_id`.
    pub fn is_speaking(&self, server_id: &str, user_id: SnowflakeId) -> bool {
        self.current.server_id == server_id && self.current.speaking_users.contains(&user_id)
    }

    /// Returns the normalized perceptual speaking loudness (`0.0..=1.0`) for `user_id` on
    /// `server_id`, if live post-APM (local) or post-gain (remote) metering is available.
    pub fn speaking_level(&self, server_id: &str, user_id: SnowflakeId) -> Option<f32> {
        if self.current.server_id != server_id {
            return None;
        }
        self.current
            .speaking_levels
            .get(&user_id)
            .copied()
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 1.0))
    }

    /// Returns the normalized perceptual speaking loudness (`0.0..=1.0`) for `user_id` on
    /// `server_id`, falling back to live local microphone RMS for `is_self` (e.g. during Push-to-Talk
    /// onset before `local_speaking` round-trips).
    pub fn speaking_level_for(
        &self,
        server_id: &str,
        user_id: SnowflakeId,
        is_self: bool,
    ) -> Option<f32> {
        self.speaking_level(server_id, user_id).or_else(|| {
            is_self
                .then(|| self.local_input_dbfs())
                .flatten()
                .map(dbfs_to_speaking_level)
        })
    }

    /// Returns `true` when `user_id` is currently streaming remote desktop audio on `server_id`.
    pub fn has_desktop_audio(&self, server_id: &str, user_id: SnowflakeId) -> bool {
        self.current.server_id == server_id && self.current.desktop_audio_users.contains(&user_id)
    }

    /// Returns the filtered post-APM local microphone RMS level in dBFS while capturing, if any.
    pub fn local_input_dbfs(&self) -> Option<f32> {
        self.current.local_input_dbfs
    }

    /// Returns the latest `voice.stats` telemetry payload for `server_id`, if active.
    pub fn voice_stats(&self, server_id: &str) -> Option<&VoiceStats> {
        (self.current.server_id == server_id)
            .then_some(self.current.stats.as_ref())
            .flatten()
    }
}
