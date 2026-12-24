//! Persisted client-local application settings domain model.

use crate::model::{
    CloseWindowAction, CloseWindowBehavior, CloudSyncPreferences, LocalAudioSettings,
    LocalUserAudio, MAX_AUDIO_VOLUME_PERCENT, MAX_DESKTOP_AUDIO_VOLUME_PERCENT, RecordingSettings,
    SnowflakeId,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Persisted UI color theme preference independent of UI framework types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    /// Dark desktop theme (default).
    #[default]
    Dark,
    /// Light desktop theme.
    Light,
}

/// Persisted device-local desktop UI scale factor (`100%`, `125%`, `150%`, `200%`).
///
/// Intentionally excluded from ZephyrPass cloud sync because optimal UI zoom depends on the
/// local display resolution, viewing distance, and OS DPI scaling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub enum UiScalePreference {
    /// Native 100% scale (`1rem = 16px`, default).
    #[default]
    #[serde(rename = "100")]
    Scale100,
    /// 125% scale (`1rem = 20px`).
    #[serde(rename = "125")]
    Scale125,
    /// 150% scale (`1rem = 24px`).
    #[serde(rename = "150")]
    Scale150,
    /// 200% scale (`1rem = 32px`).
    #[serde(rename = "200")]
    Scale200,
}

impl UiScalePreference {
    /// All selectable UI scale presets in ascending display order.
    pub const ALL: [Self; 4] = [
        Self::Scale100,
        Self::Scale125,
        Self::Scale150,
        Self::Scale200,
    ];

    /// Returns the canonical persisted string key (`"100"`, `"125"`, `"150"`, or `"200"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Scale100 => "100",
            Self::Scale125 => "125",
            Self::Scale150 => "150",
            Self::Scale200 => "200",
        }
    }

    /// Returns the human-readable percentage label (identical across locales).
    pub const fn label(self) -> &'static str {
        match self {
            Self::Scale100 => "100%",
            Self::Scale125 => "125%",
            Self::Scale150 => "150%",
            Self::Scale200 => "200%",
        }
    }

    /// Returns the integer scale percentage (`100`, `125`, `150`, or `200`).
    pub const fn percent(self) -> u16 {
        match self {
            Self::Scale100 => 100,
            Self::Scale125 => 125,
            Self::Scale150 => 150,
            Self::Scale200 => 200,
        }
    }

    /// Returns the linear UI scale multiplier (`1.0`, `1.25`, `1.5`, or `2.0`).
    pub const fn factor(self) -> f32 {
        match self {
            Self::Scale100 => 1.0,
            Self::Scale125 => 1.25,
            Self::Scale150 => 1.5,
            Self::Scale200 => 2.0,
        }
    }

    /// Parses a persisted or UI key, defaulting unrecognized values safely to [`Self::Scale100`].
    pub fn from_str_key(key: &str) -> Self {
        match key.trim().trim_end_matches('%') {
            "125" => Self::Scale125,
            "150" => Self::Scale150,
            "200" => Self::Scale200,
            _ => Self::Scale100,
        }
    }
}

impl<'de> Deserialize<'de> for UiScalePreference {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Ok(Self::from_str_key(&raw))
    }
}

/// Persisted client diagnostic logging verbosity preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LogLevelPreference {
    /// Standard production logging (`info` for ZephyrVox crates, `warn` for noisy third-party crates).
    #[default]
    Info,
    /// Verbose diagnostic logging (`debug` for ZephyrVox crates, `warn` for noisy third-party crates).
    Debug,
}

impl LogLevelPreference {
    /// Returns the canonical persisted string key.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Debug => "debug",
        }
    }

    /// Parses a persisted or UI key, defaulting unrecognized values safely to [`Self::Info`].
    pub fn from_str_key(key: &str) -> Self {
        match key.trim().to_ascii_lowercase().as_str() {
            "debug" | "verbose" => Self::Debug,
            _ => Self::Info,
        }
    }

    /// Returns `true` when verbose debug logging is enabled.
    pub const fn is_debug(self) -> bool {
        matches!(self, Self::Debug)
    }
}

impl<'de> Deserialize<'de> for LogLevelPreference {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Ok(Self::from_str_key(&raw))
    }
}

/// Preferred remote source for checking and downloading desktop client updates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateSourcePreference {
    /// Direct GitHub Releases (`github.com/Zephyr-Vox/native-desktop`, default).
    #[default]
    GithubDirect,
    /// China-friendly GitHub release proxy (`gh-proxy.com`).
    GhProxyMirror,
}

impl UpdateSourcePreference {
    /// All selectable update source modes in display order.
    pub const ALL: [Self; 2] = [Self::GithubDirect, Self::GhProxyMirror];

    /// Returns the canonical persisted string key.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GithubDirect => "github_direct",
            Self::GhProxyMirror => "gh_proxy_mirror",
        }
    }

    /// Parses a persisted or UI key, defaulting unrecognized values safely to [`Self::GithubDirect`].
    pub fn from_str_key(key: &str) -> Self {
        match key.trim().to_ascii_lowercase().as_str() {
            "gh_proxy_mirror" | "gh_proxy" | "mirror" => Self::GhProxyMirror,
            _ => Self::GithubDirect,
        }
    }
}

impl<'de> Deserialize<'de> for UpdateSourcePreference {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Ok(Self::from_str_key(&raw))
    }
}

/// Default setting for hiding the OS console window launched with the desktop binary on Windows.
pub const DEFAULT_HIDE_STARTUP_CONSOLE: bool = true;

/// Default initial desktop window logical width (`1440px`) on first launch.
pub const DEFAULT_WINDOW_WIDTH: f32 = 1440.0;

/// Default initial desktop window logical height (`800px`) on first launch.
pub const DEFAULT_WINDOW_HEIGHT: f32 = 800.0;

/// Minimum supported desktop window logical width (`1360px`).
pub const MIN_WINDOW_WIDTH: f32 = 1360.0;

/// Minimum supported desktop window logical height (`736px`), fitting three full rows of voice
/// participant cards alongside the title bar, stage header, and floating voice control bar at 100% scale.
pub const MIN_WINDOW_HEIGHT: f32 = 736.0;

/// Upper sanity bound for persisted desktop window logical width (`7680px` / 8K).
pub const MAX_WINDOW_WIDTH: f32 = 7680.0;

/// Upper sanity bound for persisted desktop window logical height (`4320px` / 8K).
pub const MAX_WINDOW_HEIGHT: f32 = 4320.0;

/// Device-local persisted main window logical dimensions and maximized state.
///
/// Intentionally excluded from [`crate::model::SyncedSettingsPayload`] because display resolutions
/// and DPI scaling differ across machines.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowGeometry {
    /// Logical windowed width in device-independent pixels.
    pub width: f32,
    /// Logical windowed height in device-independent pixels.
    pub height: f32,
    /// Whether the window should reopen maximized while retaining `(width, height)` as its
    /// un-maximized restore size.
    #[serde(default)]
    pub maximized: bool,
}

impl WindowGeometry {
    /// Validates, rounds to integer logical pixels, and clamps dimensions to supported bounds.
    ///
    /// Returns `None` when either dimension is non-finite or non-positive.
    pub fn normalized(self) -> Option<Self> {
        if !self.width.is_finite()
            || !self.height.is_finite()
            || self.width <= 0.0
            || self.height <= 0.0
        {
            return None;
        }
        Some(Self {
            width: self.width.round().clamp(MIN_WINDOW_WIDTH, MAX_WINDOW_WIDTH),
            height: self
                .height
                .round()
                .clamp(MIN_WINDOW_HEIGHT, MAX_WINDOW_HEIGHT),
            maximized: self.maximized,
        })
    }
}

/// Default background wallpaper opacity (`0.55` = 55% wallpaper blended over theme background).
pub const DEFAULT_BACKGROUND_OPACITY: f32 = 0.55;
/// Minimum selectable background wallpaper opacity (`0.10` = 10%).
pub const MIN_BACKGROUND_OPACITY: f32 = 0.10;
/// Maximum selectable background wallpaper opacity (`1.0` = 100%).
pub const MAX_BACKGROUND_OPACITY: f32 = 1.0;
/// Default background wallpaper blur radius in logical pixels (`0.0` = sharp original).
pub const DEFAULT_BACKGROUND_BLUR_PX: f32 = 0.0;
/// Maximum selectable background wallpaper blur radius in logical pixels (`24.0` px).
pub const MAX_BACKGROUND_BLUR_PX: f32 = 24.0;

/// Device-local custom workspace background image settings (never cloud-synced).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackgroundSettings {
    /// Local filename stored under the client's `backgrounds/` directory (e.g. `"wallpaper.png"`),
    /// or `None` when no custom background is active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_file: Option<String>,
    /// Wallpaper visibility blended over the active theme background (`0.10..=1.0`).
    pub opacity: f32,
    /// Pre-baked blur radius in logical pixels (`0.0..=24.0`).
    pub blur_px: f32,
}

impl Default for BackgroundSettings {
    fn default() -> Self {
        Self {
            image_file: None,
            opacity: DEFAULT_BACKGROUND_OPACITY,
            blur_px: DEFAULT_BACKGROUND_BLUR_PX,
        }
    }
}

impl BackgroundSettings {
    /// Returns whether a valid local background image filename is configured.
    pub fn has_image(&self) -> bool {
        self.image_file
            .as_deref()
            .is_some_and(is_safe_background_filename)
    }

    /// Clamps numeric sliders to valid bounds and clears invalid or path-traversing filenames.
    pub fn sanitize(&mut self) {
        self.image_file = self
            .image_file
            .take()
            .map(|name| name.trim().to_owned())
            .filter(|name| is_safe_background_filename(name));
        self.opacity = clamp_finite(
            self.opacity,
            MIN_BACKGROUND_OPACITY,
            MAX_BACKGROUND_OPACITY,
            DEFAULT_BACKGROUND_OPACITY,
        );
        self.blur_px = clamp_finite(
            self.blur_px,
            0.0,
            MAX_BACKGROUND_BLUR_PX,
            DEFAULT_BACKGROUND_BLUR_PX,
        )
        .round();
    }
}

// Accepts only plain filenames inside `backgrounds/` (no directory separators, drive prefixes,
// NUL bytes, or `.` / `..` traversal components).
fn is_safe_background_filename(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', ':', '\0'])
        && !name.contains("..")
}

/// Complete client-local preferences persisted across restarts in `settings.json`.
///
/// Server-scoped account data (profiles, avatars, roles) lives on each community server, while
/// per-server connection cards and activity privacy live in `servers.json`. This model captures
/// strictly local desktop preferences and per-server local playback mixes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientSettings {
    /// UI color scheme preference.
    pub theme: ThemePreference,
    /// Device-local UI scale factor (`100%`, `125%`, `150%`, or `200%`; not cloud-synced).
    pub ui_scale: UiScalePreference,
    /// Device-local persisted main window size and maximized state (not cloud-synced).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_geometry: Option<WindowGeometry>,
    /// Device-local custom workspace background image, opacity, and blur (not cloud-synced).
    pub background: BackgroundSettings,
    /// Explicit BCP 47 locale tag (`"en"` or `"zh-CN"`), or `None` to follow OS detection.
    pub locale: Option<String>,
    /// Main window close behavior (`Ask`, `HideToTray`, or `Quit`).
    pub close_window_behavior: CloseWindowBehavior,
    /// Last action confirmed in the close confirmation dialog.
    pub last_close_action: CloseWindowAction,
    /// Last focused community server profile ID, if any.
    pub active_server_id: Option<String>,
    /// Whether the right-hand member directory sidebar is open.
    pub right_sidebar_open: bool,
    /// Whether UI voice/mute/channel sound cues are enabled.
    pub ui_sounds_enabled: bool,
    /// Persisted diagnostic logging verbosity (`info` or `debug`).
    pub log_level: LogLevelPreference,
    /// Whether to hide the startup command-line console window (effective on Windows).
    pub hide_startup_console: bool,
    /// Preferred remote download source for automatic application updates.
    pub update_source: UpdateSourcePreference,
    /// Per-device ZephyrPass cloud-sync preferences (`enabled`, `sync_settings`, `sync_servers`).
    pub cloud_sync: CloudSyncPreferences,
    /// Client-local audio devices, volumes, VAD/PTT, hotkeys, Opus ptime, and DSP toggles.
    pub audio: LocalAudioSettings,
    /// Device-local voice channel recording settings (not cloud-synced).
    pub recording: RecordingSettings,
    /// Per-server, per-user local playback mix overrides (`server_id -> user_id -> mix`).
    pub user_audio: BTreeMap<String, BTreeMap<SnowflakeId, LocalUserAudio>>,
}

impl Default for ClientSettings {
    fn default() -> Self {
        Self {
            theme: ThemePreference::Dark,
            ui_scale: UiScalePreference::default(),
            window_geometry: None,
            background: BackgroundSettings::default(),
            locale: None,
            close_window_behavior: CloseWindowBehavior::default(),
            last_close_action: CloseWindowAction::default(),
            active_server_id: None,
            right_sidebar_open: true,
            ui_sounds_enabled: true,
            log_level: LogLevelPreference::default(),
            hide_startup_console: DEFAULT_HIDE_STARTUP_CONSOLE,
            update_source: UpdateSourcePreference::default(),
            cloud_sync: CloudSyncPreferences::default(),
            audio: LocalAudioSettings::default(),
            recording: RecordingSettings::default(),
            user_audio: BTreeMap::new(),
        }
    }
}

impl ClientSettings {
    /// Returns the effective local playback override for `(server_id, user_id)`, or defaults.
    pub fn user_audio_for(&self, server_id: &str, user_id: SnowflakeId) -> LocalUserAudio {
        self.user_audio
            .get(server_id)
            .and_then(|server_map| server_map.get(&user_id))
            .copied()
            .unwrap_or_default()
    }

    /// Updates the per-user local audio override for `(server_id, user_id)`, pruning entries that
    /// return to default values so persisted JSON remains compact.
    pub fn set_user_audio(
        &mut self,
        server_id: &str,
        user_id: SnowflakeId,
        mut audio: LocalUserAudio,
    ) -> LocalUserAudio {
        audio.mic_volume = audio.mic_volume.clamp(0.0, MAX_AUDIO_VOLUME_PERCENT);
        audio.desktop_volume = audio.desktop_volume.clamp(0.0, MAX_AUDIO_VOLUME_PERCENT);
        if audio == LocalUserAudio::default() {
            if let Some(server_map) = self.user_audio.get_mut(server_id) {
                server_map.remove(&user_id);
                if server_map.is_empty() {
                    self.user_audio.remove(server_id);
                }
            }
        } else {
            self.user_audio
                .entry(server_id.to_owned())
                .or_default()
                .insert(user_id, audio);
        }
        audio
    }

    /// Removes any per-server local preferences associated with `server_id`.
    pub fn remove_server(&mut self, server_id: &str) {
        self.user_audio.remove(server_id);
        self.recording.remove_server(server_id);
        if self.active_server_id.as_deref() == Some(server_id) {
            self.active_server_id = None;
        }
    }

    /// Normalizes numeric ranges and strips ephemeral session fields after loading from disk.
    pub fn sanitize(&mut self) {
        self.audio.desktop_source = None;
        self.audio.local_desktop_audio_sharing = false;
        self.audio.enforce_noise_suppression_exclusivity();
        self.audio.input_volume = clamp_finite(
            self.audio.input_volume,
            0.0,
            MAX_AUDIO_VOLUME_PERCENT,
            100.0,
        );
        self.audio.output_volume = clamp_finite(
            self.audio.output_volume,
            0.0,
            MAX_AUDIO_VOLUME_PERCENT,
            100.0,
        );
        self.audio.desktop_volume = clamp_finite(
            self.audio.desktop_volume,
            0.0,
            MAX_DESKTOP_AUDIO_VOLUME_PERCENT,
            100.0,
        );
        self.audio.vad_threshold =
            crate::model::normalize_vad_threshold_dbfs(self.audio.vad_threshold);
        if !matches!(self.audio.opus_ptime_ms, 10 | 20 | 40 | 60) {
            self.audio.opus_ptime_ms = 20;
        }
        if self.audio.input_device.trim().is_empty() {
            self.audio.input_device = crate::model::SYSTEM_DEFAULT_DEVICE_ID.to_owned();
        }
        if self.audio.output_device.trim().is_empty() {
            self.audio.output_device = crate::model::SYSTEM_DEFAULT_DEVICE_ID.to_owned();
        }
        crate::model::sanitize_desktop_quick_sources(&mut self.audio.desktop_quick_sources);
        self.recording.sanitize();
        self.window_geometry = self.window_geometry.and_then(WindowGeometry::normalized);
        self.background.sanitize();
        for server_map in self.user_audio.values_mut() {
            server_map.retain(|_, mix| {
                mix.mic_volume = clamp_finite(mix.mic_volume, 0.0, MAX_AUDIO_VOLUME_PERCENT, 100.0);
                mix.desktop_volume =
                    clamp_finite(mix.desktop_volume, 0.0, MAX_AUDIO_VOLUME_PERCENT, 100.0);
                *mix != LocalUserAudio::default()
            });
        }
        self.user_audio
            .retain(|_, server_map| !server_map.is_empty());
    }
}

// Clamps `value` into `[min, max]`, substituting `fallback` for NaN/Inf.
fn clamp_finite(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{LocalInputMode, LocalVoiceMuteState};

    #[test]
    fn settings_json_round_trip_skips_ephemeral_desktop_capture_state() {
        use crate::model::{DesktopAudioSourceKind, DesktopQuickSource};

        let mut settings = ClientSettings {
            theme: ThemePreference::Light,
            locale: Some("zh-CN".into()),
            close_window_behavior: CloseWindowBehavior::HideToTray,
            last_close_action: CloseWindowAction::HideToTray,
            active_server_id: Some("srv-abc".into()),
            right_sidebar_open: false,
            ..ClientSettings::default()
        };
        settings.audio.input_mode = LocalInputMode::PushToTalk;
        settings.audio.ptt_hotkey = "F13".into();
        settings.audio.mute_state = LocalVoiceMuteState::SelfMuted;
        settings.audio.desktop_source = Some("system_loopback".into());
        settings.audio.local_desktop_audio_sharing = true;
        settings.audio.desktop_quick_sources = vec![
            DesktopQuickSource {
                executable: "  \"C:\\Apps\\OBS\\obs64.exe\" ".into(),
                label: " OBS Studio ".into(),
                kind: DesktopAudioSourceKind::ApplicationWindow,
            },
            DesktopQuickSource {
                executable: "obs64.exe".into(),
                label: "Duplicate".into(),
                kind: DesktopAudioSourceKind::ApplicationWindow,
            },
        ];
        settings.set_user_audio(
            "srv-abc",
            SnowflakeId::new(42),
            LocalUserAudio {
                mic_volume: 135.0,
                desktop_volume: 60.0,
                mic_muted: true,
                desktop_muted: true,
            },
        );

        let json = serde_json::to_string_pretty(&settings).expect("serialize settings");
        let mut decoded: ClientSettings =
            serde_json::from_str(&json).expect("deserialize settings");
        decoded.sanitize();

        assert_eq!(decoded.theme, ThemePreference::Light);
        assert_eq!(decoded.locale.as_deref(), Some("zh-CN"));
        assert_eq!(
            decoded.close_window_behavior,
            CloseWindowBehavior::HideToTray
        );
        assert_eq!(decoded.active_server_id.as_deref(), Some("srv-abc"));
        assert!(!decoded.right_sidebar_open);
        assert_eq!(decoded.audio.input_mode, LocalInputMode::PushToTalk);
        assert_eq!(decoded.audio.ptt_hotkey, "F13");
        assert_eq!(decoded.audio.mute_state, LocalVoiceMuteState::SelfMuted);
        assert_eq!(decoded.audio.desktop_source, None);
        assert!(!decoded.audio.local_desktop_audio_sharing);
        assert_eq!(
            decoded.audio.desktop_quick_sources,
            vec![DesktopQuickSource {
                executable: "obs64.exe".into(),
                label: "OBS Studio".into(),
                kind: DesktopAudioSourceKind::ApplicationWindow,
            }]
        );
        assert_eq!(
            decoded.user_audio_for("srv-abc", SnowflakeId::new(42)),
            LocalUserAudio {
                mic_volume: 135.0,
                desktop_volume: 60.0,
                mic_muted: true,
                desktop_muted: true,
            }
        );
    }

    #[test]
    fn set_user_audio_prunes_default_entries_and_remove_server_cleans_up() {
        let mut settings = ClientSettings::default();
        let uid = SnowflakeId::new(7);
        settings.set_user_audio(
            "srv-1",
            uid,
            LocalUserAudio {
                mic_volume: 50.0,
                desktop_volume: 100.0,
                mic_muted: false,
                desktop_muted: false,
            },
        );
        assert!(settings.user_audio.contains_key("srv-1"));

        settings.set_user_audio("srv-1", uid, LocalUserAudio::default());
        assert!(!settings.user_audio.contains_key("srv-1"));

        settings.active_server_id = Some("srv-2".into());
        settings.set_user_audio(
            "srv-2",
            uid,
            LocalUserAudio {
                mic_muted: true,
                ..LocalUserAudio::default()
            },
        );
        settings.remove_server("srv-2");
        assert_eq!(settings.active_server_id, None);
        assert!(!settings.user_audio.contains_key("srv-2"));
    }

    #[test]
    fn peer_mute_three_way_linkage_stays_consistent() {
        let mut mix = LocalUserAudio::default();
        assert!(!mix.is_mic_muted());
        assert!(!mix.is_desktop_muted());
        assert!(!mix.is_all_muted());

        // Muting both streams individually activates master muted state.
        mix.toggle_mic_muted();
        assert!(mix.is_mic_muted());
        assert!(!mix.is_all_muted());
        mix.toggle_desktop_muted();
        assert!(mix.is_desktop_muted());
        assert!(mix.is_all_muted());

        // Unmuting one stream clears master muted while keeping the other muted.
        mix.toggle_mic_muted();
        assert!(!mix.is_mic_muted());
        assert!(mix.is_desktop_muted());
        assert!(!mix.is_all_muted());

        // Master toggle mutes both from partial state, then unmutes both.
        mix.toggle_all_muted();
        assert!(mix.is_all_muted());
        assert!(mix.is_mic_muted());
        assert!(mix.is_desktop_muted());

        mix.toggle_all_muted();
        assert!(!mix.is_all_muted());
        assert!(!mix.is_mic_muted());
        assert!(!mix.is_desktop_muted());
    }

    #[test]
    fn sanitize_resolves_hand_edited_noise_suppression_conflict_in_favor_of_ai() {
        use crate::model::{LocalAiNoiseSuppressionMode, LocalNoiseSuppressionLevel};

        let raw = r#"{
            "audio": {
                "ai_noise_suppression": "quality",
                "noise_suppression": "very_high"
            }
        }"#;
        let mut decoded: ClientSettings = serde_json::from_str(raw).expect("parse settings");
        decoded.sanitize();
        assert_eq!(
            decoded.audio.ai_noise_suppression,
            LocalAiNoiseSuppressionMode::Quality
        );
        assert_eq!(
            decoded.audio.noise_suppression,
            LocalNoiseSuppressionLevel::Off
        );

        let legacy_false = r#"{
            "audio": {
                "ai_noise_suppression": false,
                "noise_suppression": "high"
            }
        }"#;
        let mut decoded_legacy: ClientSettings =
            serde_json::from_str(legacy_false).expect("parse legacy bool settings");
        decoded_legacy.sanitize();
        assert_eq!(
            decoded_legacy.audio.ai_noise_suppression,
            LocalAiNoiseSuppressionMode::Off
        );
        assert_eq!(
            decoded_legacy.audio.noise_suppression,
            LocalNoiseSuppressionLevel::High
        );
    }

    #[test]
    fn log_level_preference_round_trips_and_falls_back_to_info() {
        let mut settings = ClientSettings::default();
        assert_eq!(settings.log_level, LogLevelPreference::Info);
        assert!(!settings.log_level.is_debug());

        settings.log_level = LogLevelPreference::Debug;
        let json = serde_json::to_string(&settings).expect("serialize settings");
        let decoded: ClientSettings = serde_json::from_str(&json).expect("deserialize settings");
        assert_eq!(decoded.log_level, LogLevelPreference::Debug);
        assert!(decoded.log_level.is_debug());

        let unknown: ClientSettings =
            serde_json::from_str(r#"{"log_level":"trace"}"#).expect("fallback unknown log_level");
        assert_eq!(unknown.log_level, LogLevelPreference::Info);

        let missing: ClientSettings =
            serde_json::from_str(r#"{}"#).expect("default missing log_level");
        assert_eq!(missing.log_level, LogLevelPreference::Info);
        assert!(missing.hide_startup_console);

        let visible: ClientSettings = serde_json::from_str(r#"{"hide_startup_console":false}"#)
            .expect("parse hide_startup_console=false");
        assert!(!visible.hide_startup_console);
    }

    #[test]
    fn update_source_preference_round_trips_and_defaults_to_github_direct() {
        let mut settings = ClientSettings::default();
        assert_eq!(settings.update_source, UpdateSourcePreference::GithubDirect);

        settings.update_source = UpdateSourcePreference::GhProxyMirror;
        let json = serde_json::to_string(&settings).expect("serialize settings");
        let decoded: ClientSettings = serde_json::from_str(&json).expect("deserialize settings");
        assert_eq!(decoded.update_source, UpdateSourcePreference::GhProxyMirror);

        let unknown: ClientSettings =
            serde_json::from_str(r#"{"update_source":"unknown_mirror"}"#).expect("fallback");
        assert_eq!(unknown.update_source, UpdateSourcePreference::GithubDirect);
    }

    #[test]
    fn ui_scale_preference_round_trips_and_defaults_to_100() {
        let mut settings = ClientSettings::default();
        assert_eq!(settings.ui_scale, UiScalePreference::Scale100);
        assert_eq!(settings.ui_scale.percent(), 100);
        assert!((settings.ui_scale.factor() - 1.0).abs() < f32::EPSILON);

        for (scale, key, label, factor) in [
            (UiScalePreference::Scale100, "100", "100%", 1.0),
            (UiScalePreference::Scale125, "125", "125%", 1.25),
            (UiScalePreference::Scale150, "150", "150%", 1.5),
            (UiScalePreference::Scale200, "200", "200%", 2.0),
        ] {
            assert_eq!(scale.as_str(), key);
            assert_eq!(scale.label(), label);
            assert!((scale.factor() - factor).abs() < f32::EPSILON);
            assert_eq!(UiScalePreference::from_str_key(label), scale);

            settings.ui_scale = scale;
            let json = serde_json::to_string(&settings).expect("serialize settings");
            let decoded: ClientSettings =
                serde_json::from_str(&json).expect("deserialize settings");
            assert_eq!(decoded.ui_scale, scale);
        }

        let unknown: ClientSettings =
            serde_json::from_str(r#"{"ui_scale":"175"}"#).expect("fallback unknown ui_scale");
        assert_eq!(unknown.ui_scale, UiScalePreference::Scale100);

        let missing: ClientSettings =
            serde_json::from_str(r#"{}"#).expect("default missing ui_scale");
        assert_eq!(missing.ui_scale, UiScalePreference::Scale100);
    }

    #[test]
    fn window_geometry_round_trips_and_sanitizes_invalid_bounds() {
        let mut settings = ClientSettings::default();
        assert_eq!(settings.window_geometry, None);

        // Omitted from JSON when unset.
        let default_json = serde_json::to_string(&settings).expect("serialize default settings");
        assert!(!default_json.contains("window_geometry"));

        settings.window_geometry = Some(WindowGeometry {
            width: 1728.4,
            height: 972.6,
            maximized: true,
        });
        settings.sanitize();
        assert_eq!(
            settings.window_geometry,
            Some(WindowGeometry {
                width: 1728.0,
                height: 973.0,
                maximized: true,
            })
        );

        let json = serde_json::to_string(&settings).expect("serialize settings");
        let decoded: ClientSettings = serde_json::from_str(&json).expect("deserialize settings");
        assert_eq!(decoded.window_geometry, settings.window_geometry);

        // Clamps undersized and oversized dimensions while preserving maximized flag.
        assert_eq!(
            WindowGeometry {
                width: 640.0,
                height: 480.0,
                maximized: false,
            }
            .normalized(),
            Some(WindowGeometry {
                width: MIN_WINDOW_WIDTH,
                height: MIN_WINDOW_HEIGHT,
                maximized: false,
            })
        );
        assert_eq!(
            WindowGeometry {
                width: 99_999.0,
                height: 50_000.0,
                maximized: true,
            }
            .normalized(),
            Some(WindowGeometry {
                width: MAX_WINDOW_WIDTH,
                height: MAX_WINDOW_HEIGHT,
                maximized: true,
            })
        );

        // Drops NaN, Inf, zero, and negative sizes.
        for bad in [
            WindowGeometry {
                width: f32::NAN,
                height: 800.0,
                maximized: false,
            },
            WindowGeometry {
                width: 1440.0,
                height: f32::INFINITY,
                maximized: false,
            },
            WindowGeometry {
                width: 0.0,
                height: 800.0,
                maximized: false,
            },
            WindowGeometry {
                width: 1440.0,
                height: -10.0,
                maximized: true,
            },
        ] {
            let mut s = ClientSettings {
                window_geometry: Some(bad),
                ..ClientSettings::default()
            };
            s.sanitize();
            assert_eq!(s.window_geometry, None);
        }
    }

    #[test]
    fn background_settings_sanitize_clamps_ranges_and_rejects_path_traversal() {
        let mut bg = BackgroundSettings {
            image_file: Some("  wallpaper.png  ".into()),
            opacity: 1.5,
            blur_px: 11.6,
        };
        bg.sanitize();
        assert_eq!(bg.image_file.as_deref(), Some("wallpaper.png"));
        assert_eq!(bg.opacity, MAX_BACKGROUND_OPACITY);
        assert_eq!(bg.blur_px, 12.0);
        assert!(bg.has_image());

        let mut bad = BackgroundSettings {
            image_file: Some("../secret.png".into()),
            opacity: f32::NAN,
            blur_px: -4.0,
        };
        bad.sanitize();
        assert_eq!(bad.image_file, None);
        assert!(!bad.has_image());
        assert_eq!(bad.opacity, DEFAULT_BACKGROUND_OPACITY);
        assert_eq!(bad.blur_px, 0.0);

        for invalid in ["", ".", "..", "a/b.png", "a\\b.png", "C:img.png"] {
            let mut entry = BackgroundSettings {
                image_file: Some(invalid.into()),
                opacity: 0.01,
                blur_px: 99.0,
            };
            entry.sanitize();
            assert_eq!(entry.image_file, None, "must reject {invalid:?}");
            assert_eq!(entry.opacity, MIN_BACKGROUND_OPACITY);
            assert_eq!(entry.blur_px, MAX_BACKGROUND_BLUR_PX);
        }
    }
}
