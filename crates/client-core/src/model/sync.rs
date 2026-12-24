//! Pure domain models and deterministic merge rules for ZephyrPass cloud sync
//! (`desktop.settings` portable preferences and `desktop.servers` saved server registry).

use crate::model::{
    ActivityPrivacy, ClientSettings, CloseWindowAction, CloseWindowBehavior, DesktopQuickSource,
    LocalInputMode, LocalNoiseSuppressionLevel, ServerCard, ThemePreference,
    UpdateSourcePreference,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// ZephyrPass cloud-sync namespace for portable desktop preferences.
pub const SYNC_NAMESPACE_SETTINGS: &str = "desktop.settings";

/// ZephyrPass cloud-sync namespace for the saved community server list.
pub const SYNC_NAMESPACE_SERVERS: &str = "desktop.servers";

/// Current monotonic schema version for [`SYNC_NAMESPACE_SETTINGS`].
pub const SYNC_SCHEMA_VERSION_SETTINGS: i32 = 1;

/// Current monotonic schema version for [`SYNC_NAMESPACE_SERVERS`].
pub const SYNC_SCHEMA_VERSION_SERVERS: i32 = 1;

/// Per-device cloud synchronization preferences persisted locally in `settings.json`.
///
/// Kept strictly machine-local so disabling sync on one workstation does not affect other devices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CloudSyncPreferences {
    /// Whether automatic ZephyrPass cloud sync is enabled on this device.
    pub enabled: bool,
    /// Whether portable application settings (`desktop.settings`) are synchronized.
    pub sync_settings: bool,
    /// Whether the saved community server list (`desktop.servers`) is synchronized.
    pub sync_servers: bool,
}

impl Default for CloudSyncPreferences {
    fn default() -> Self {
        Self {
            enabled: false,
            sync_settings: true,
            sync_servers: true,
        }
    }
}

/// Lifecycle state of the desktop ZephyrPass cloud-sync coordinator.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CloudSyncPhase {
    /// Idle (either disabled or waiting for the first sync cycle).
    #[default]
    Idle,
    /// Active pull/merge/push round-trip in flight.
    Syncing,
    /// Last synchronization cycle completed cleanly.
    Synced,
    /// The signed-in ZephyrPass token lacks the live `sync` scope.
    ScopeRequired,
    /// A newer client version wrote a higher `schema_version` than this client understands.
    SchemaTooNew,
    /// Last synchronization cycle failed with a recoverable error message.
    Error(String),
}

/// Read-only cloud-sync status projection displayed in App Settings and the bottom-left popover.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CloudSyncStatus {
    /// Current synchronization phase.
    pub phase: CloudSyncPhase,
    /// Unix millisecond timestamp of the most recent successful sync cycle, if any.
    pub last_synced_at_ms: Option<i64>,
    /// Last synced server revision for [`SYNC_NAMESPACE_SETTINGS`] (`0` when unsynced).
    pub settings_revision: i64,
    /// Last synced server revision for [`SYNC_NAMESPACE_SERVERS`] (`0` when unsynced).
    pub servers_revision: i64,
}

/// Portable subset of [`crate::model::LocalAudioSettings`] safe to synchronize across devices.
///
/// Excludes OS-specific hardware device GUIDs (`input_device`, `output_device`) and ephemeral
/// live voice session flags (`mute_state`, `desktop_source`, `local_desktop_audio_sharing`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SyncedAudioSettings {
    /// Pinned common software presets for quick desktop audio capture.
    #[serde(default = "DesktopQuickSource::default_presets")]
    pub desktop_quick_sources: Vec<DesktopQuickSource>,
    /// Microphone capture gain (`0.0..=150.0`).
    pub input_volume: f32,
    /// Speaker/headphone playback volume (`0.0..=150.0`).
    pub output_volume: f32,
    /// Shared desktop audio capture volume (`0.0..=100.0`).
    pub desktop_volume: f32,
    /// Voice capture mode (`Vad` or `PushToTalk`).
    pub input_mode: LocalInputMode,
    /// Voice Activity Detection threshold in dBFS.
    pub vad_threshold: f32,
    /// Push-to-Talk hotkey binding.
    pub ptt_hotkey: String,
    /// Global microphone mute toggle hotkey binding.
    pub mute_hotkey: String,
    /// Global deafen toggle hotkey binding.
    pub deafen_hotkey: String,
    /// Preferred Opus frame duration in milliseconds (`10`, `20`, `40`, or `60`).
    pub opus_ptime_ms: u16,
    /// Whether to lower frame rate automatically during network overload.
    pub auto_overload_downgrade: bool,
    /// Acoustic echo cancellation toggle.
    pub aec_enabled: bool,
    /// Standard background noise suppression strength.
    pub noise_suppression: LocalNoiseSuppressionLevel,
    /// Automatic gain control toggle.
    pub agc_enabled: bool,
}

impl Default for SyncedAudioSettings {
    fn default() -> Self {
        let d = crate::model::LocalAudioSettings::default();
        Self {
            desktop_quick_sources: d.desktop_quick_sources,
            input_volume: d.input_volume,
            output_volume: d.output_volume,
            desktop_volume: d.desktop_volume,
            input_mode: d.input_mode,
            vad_threshold: d.vad_threshold,
            ptt_hotkey: d.ptt_hotkey,
            mute_hotkey: d.mute_hotkey,
            deafen_hotkey: d.deafen_hotkey,
            opus_ptime_ms: d.opus_ptime_ms,
            auto_overload_downgrade: d.auto_overload_downgrade,
            aec_enabled: d.aec_enabled,
            noise_suppression: d.noise_suppression,
            agc_enabled: d.agc_enabled,
        }
    }
}

/// Portable desktop settings payload stored in [`SYNC_NAMESPACE_SETTINGS`].
///
/// Intentionally omits device-local audio hardware IDs, diagnostic logging toggles,
/// machine-specific active server profile IDs, per-device cloud-sync switches, and local peer mixes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SyncedSettingsPayload {
    /// UI color scheme preference.
    pub theme: ThemePreference,
    /// Explicit UI locale (`"en"` or `"zh-CN"`), or `None` to follow OS preferences.
    pub locale: Option<String>,
    /// Main window close behavior preference.
    pub close_window_behavior: CloseWindowBehavior,
    /// Last confirmed close-dialog action.
    pub last_close_action: CloseWindowAction,
    /// Whether the right-hand member directory sidebar is open.
    pub right_sidebar_open: bool,
    /// Whether UI sound cues are enabled.
    pub ui_sounds_enabled: bool,
    /// Preferred download source for application updates.
    pub update_source: UpdateSourcePreference,
    /// Portable voice/audio preferences and hotkey bindings.
    pub audio: SyncedAudioSettings,
}

impl Default for SyncedSettingsPayload {
    fn default() -> Self {
        Self::from_client_settings(&ClientSettings::default())
    }
}

impl SyncedSettingsPayload {
    /// Projects the portable fields of `settings` into a cloud-sync payload.
    pub fn from_client_settings(settings: &ClientSettings) -> Self {
        let mut clean = settings.clone();
        clean.sanitize();
        Self {
            theme: clean.theme,
            locale: clean.locale,
            close_window_behavior: clean.close_window_behavior,
            last_close_action: clean.last_close_action,
            right_sidebar_open: clean.right_sidebar_open,
            ui_sounds_enabled: clean.ui_sounds_enabled,
            update_source: clean.update_source,
            audio: SyncedAudioSettings {
                desktop_quick_sources: clean.audio.desktop_quick_sources,
                input_volume: clean.audio.input_volume,
                output_volume: clean.audio.output_volume,
                desktop_volume: clean.audio.desktop_volume,
                input_mode: clean.audio.input_mode,
                vad_threshold: clean.audio.vad_threshold,
                ptt_hotkey: clean.audio.ptt_hotkey,
                mute_hotkey: clean.audio.mute_hotkey,
                deafen_hotkey: clean.audio.deafen_hotkey,
                opus_ptime_ms: clean.audio.opus_ptime_ms,
                auto_overload_downgrade: clean.audio.auto_overload_downgrade,
                aec_enabled: clean.audio.aec_enabled,
                noise_suppression: clean.audio.noise_suppression,
                agc_enabled: clean.audio.agc_enabled,
            },
        }
    }

    /// Applies portable cloud settings onto `target` while preserving all device-local fields.
    ///
    /// Returns `true` if `target` changed after sanitization.
    pub fn apply_to_client_settings(&self, target: &mut ClientSettings) -> bool {
        let before = target.clone();
        target.theme = self.theme;
        target.locale = self.locale.clone();
        target.close_window_behavior = self.close_window_behavior;
        target.last_close_action = self.last_close_action;
        target.right_sidebar_open = self.right_sidebar_open;
        target.ui_sounds_enabled = self.ui_sounds_enabled;
        target.update_source = self.update_source;
        target.audio.desktop_quick_sources = self.audio.desktop_quick_sources.clone();
        target.audio.input_volume = self.audio.input_volume;
        target.audio.output_volume = self.audio.output_volume;
        target.audio.desktop_volume = self.audio.desktop_volume;
        target.audio.input_mode = self.audio.input_mode;
        target.audio.vad_threshold = self.audio.vad_threshold;
        target.audio.ptt_hotkey = self.audio.ptt_hotkey.clone();
        target.audio.mute_hotkey = self.audio.mute_hotkey.clone();
        target.audio.deafen_hotkey = self.audio.deafen_hotkey.clone();
        target.audio.opus_ptime_ms = self.audio.opus_ptime_ms;
        target.audio.auto_overload_downgrade = self.audio.auto_overload_downgrade;
        target.audio.aec_enabled = self.audio.aec_enabled;
        target.audio.noise_suppression = self.audio.noise_suppression;
        target.audio.agc_enabled = self.audio.agc_enabled;
        target.sanitize();
        *target != before
    }

    /// Returns a deterministic content fingerprint for change detection against the last synced copy.
    pub fn content_fingerprint(&self) -> String {
        let bytes = serde_json::to_vec(self).unwrap_or_default();
        fnv1a_128_hex(&bytes)
    }
}

/// One saved community server record stored inside [`SYNC_NAMESPACE_SERVERS`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncedServerEntry {
    /// Canonical Protocol v2 `ServerCard` URL with any single-use invite stripped.
    pub card_url: String,
    /// Last known server display name for instant placeholder rendering on new devices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// Per-server auto-detected activity visibility preference.
    #[serde(default)]
    pub activity_privacy: ActivityPrivacy,
}

impl SyncedServerEntry {
    /// Builds a normalized [`SyncedServerEntry`] from a parsed [`ServerCard`] and local metadata.
    pub fn from_card(
        card: &ServerCard,
        display_name: Option<String>,
        activity_privacy: ActivityPrivacy,
    ) -> Self {
        let cleaned_name = display_name.and_then(|n| {
            let trimmed = n.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        });
        Self {
            card_url: card.without_invite().to_canonical_url(),
            display_name: cleaned_name,
            activity_privacy,
        }
    }

    /// Parses [`Self::card_url`] and derives its canonical merge identity key.
    pub fn sync_key(&self) -> Option<String> {
        ServerCard::parse(&self.card_url)
            .ok()
            .map(|card| server_sync_key(&card))
    }
}

/// Complete saved server list payload stored in [`SYNC_NAMESPACE_SERVERS`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SyncedServersPayload {
    /// Ordered list of saved community servers.
    #[serde(default)]
    pub servers: Vec<SyncedServerEntry>,
}

impl SyncedServersPayload {
    /// Returns a deterministic content fingerprint for change detection.
    pub fn content_fingerprint(&self) -> String {
        let bytes = serde_json::to_vec(self).unwrap_or_default();
        fnv1a_128_hex(&bytes)
    }
}

/// Deterministic merge identity key for a community server, stable across SPKI fingerprint
/// rotations and single-use invite codes.
pub fn server_sync_key(card: &ServerCard) -> String {
    let scheme = if card.tls { "zephyrvoxs" } else { "zephyrvox" };
    let host = card.host.trim().to_ascii_lowercase();
    let tenant = card.server_id.as_deref().unwrap_or("");
    format!("{scheme}://{host}:{}{}#{tenant}", card.port, card.base_path)
}

/// Outcome of a deterministic 3-way merge between local and remote synced server lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerMergeOutcome {
    /// Resulting merged server list in deterministic order.
    pub merged: Vec<SyncedServerEntry>,
    /// Whether the local registry differs from `merged` and should be reconciled.
    pub local_changed: bool,
    /// Whether `merged` differs from `remote` and should be pushed back to ZephyrPass.
    pub needs_push: bool,
}

/// Performs a 3-way set merge over `local` and `remote` server lists using `base_keys` from the
/// last successfully synchronized baseline.
///
/// - When `base_keys` is empty (initial sync on a device), performs a non-destructive union merge.
/// - Items present in `base_keys` but absent from `local` were locally deleted and stay deleted.
/// - Items present in `base_keys` but absent from `remote` were remotely deleted and are removed.
/// - Items present in both preserve metadata from `remote` when `prefer_remote_metadata` holds
///   (e.g. remote changed while local stayed clean), otherwise keep `local` metadata.
pub fn merge_synced_servers(
    base_keys: &BTreeSet<String>,
    local: &[SyncedServerEntry],
    remote: &[SyncedServerEntry],
    prefer_remote_metadata: bool,
) -> ServerMergeOutcome {
    let mut remote_by_key = BTreeMap::<String, &SyncedServerEntry>::new();
    let mut remote_order = Vec::<(String, &SyncedServerEntry)>::new();
    for entry in remote {
        if let Some(key) = entry.sync_key()
            && !remote_by_key.contains_key(&key)
        {
            remote_by_key.insert(key.clone(), entry);
            remote_order.push((key, entry));
        }
    }

    let mut merged = Vec::<SyncedServerEntry>::new();
    let mut included_keys = BTreeSet::<String>::new();

    for local_entry in local {
        let Some(key) = local_entry.sync_key() else {
            continue;
        };
        if !included_keys.insert(key.clone()) {
            continue;
        }
        if let Some(&remote_entry) = remote_by_key.get(&key) {
            let chosen = if prefer_remote_metadata {
                SyncedServerEntry {
                    card_url: remote_entry.card_url.clone(),
                    display_name: remote_entry
                        .display_name
                        .clone()
                        .or_else(|| local_entry.display_name.clone()),
                    activity_privacy: remote_entry.activity_privacy,
                }
            } else {
                SyncedServerEntry {
                    card_url: local_entry.card_url.clone(),
                    display_name: local_entry
                        .display_name
                        .clone()
                        .or_else(|| remote_entry.display_name.clone()),
                    activity_privacy: local_entry.activity_privacy,
                }
            };
            merged.push(chosen);
        } else if !base_keys.contains(&key) {
            // Locally added since the last synchronized baseline: preserve and push.
            merged.push(local_entry.clone());
        }
        // Else: existed in baseline and removed remotely -> drop locally.
    }

    for (key, remote_entry) in remote_order {
        if included_keys.contains(&key) {
            continue;
        }
        if !base_keys.contains(&key) {
            // Added on another device since baseline (or initial union sync): add locally.
            included_keys.insert(key);
            merged.push(remote_entry.clone());
        }
        // Else: existed in baseline and removed locally -> keep deleted.
    }

    let local_changed = merged != local;
    let needs_push = merged != remote;
    ServerMergeOutcome {
        merged,
        local_changed,
        needs_push,
    }
}

fn fnv1a_128_hex(bytes: &[u8]) -> String {
    const OFFSET_BASIS: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;
    let mut hash = OFFSET_BASIS;
    for &b in bytes {
        hash ^= u128::from(b);
        hash = hash.wrapping_mul(PRIME);
    }
    format!("{hash:032x}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        BackgroundSettings, LocalUserAudio, LogLevelPreference, SnowflakeId, UiScalePreference,
        WindowGeometry,
    };

    fn entry(url: &str, name: Option<&str>, privacy: ActivityPrivacy) -> SyncedServerEntry {
        let card = ServerCard::parse(url).expect("valid card");
        SyncedServerEntry::from_card(&card, name.map(str::to_owned), privacy)
    }

    #[test]
    fn portable_settings_round_trip_preserves_device_local_fields() {
        let mut source = ClientSettings {
            theme: ThemePreference::Light,
            ui_scale: UiScalePreference::Scale200,
            window_geometry: Some(WindowGeometry {
                width: 1920.0,
                height: 1080.0,
                maximized: true,
            }),
            background: BackgroundSettings {
                image_file: Some("source-bg.png".into()),
                opacity: 0.85,
                blur_px: 12.0,
            },
            locale: Some("zh-CN".into()),
            close_window_behavior: CloseWindowBehavior::HideToTray,
            last_close_action: CloseWindowAction::HideToTray,
            active_server_id: Some("srv-source".into()),
            right_sidebar_open: false,
            ui_sounds_enabled: false,
            log_level: LogLevelPreference::Debug,
            hide_startup_console: false,
            update_source: UpdateSourcePreference::GhProxyMirror,
            cloud_sync: CloudSyncPreferences {
                enabled: true,
                sync_settings: true,
                sync_servers: false,
            },
            ..ClientSettings::default()
        };
        source.audio.input_device = "wasapi-source-mic".into();
        source.audio.output_device = "wasapi-source-spk".into();
        source.audio.input_mode = LocalInputMode::PushToTalk;
        source.audio.ptt_hotkey = "F15".into();
        source.audio.output_volume = 72.0;

        let portable = SyncedSettingsPayload::from_client_settings(&source);

        let mut target = ClientSettings {
            ui_scale: UiScalePreference::Scale125,
            window_geometry: Some(WindowGeometry {
                width: 1520.0,
                height: 860.0,
                maximized: false,
            }),
            background: BackgroundSettings {
                image_file: Some("target-bg.png".into()),
                opacity: 0.40,
                blur_px: 6.0,
            },
            active_server_id: Some("srv-target".into()),
            log_level: LogLevelPreference::Info,
            hide_startup_console: true,
            cloud_sync: CloudSyncPreferences {
                enabled: false,
                sync_settings: true,
                sync_servers: true,
            },
            ..ClientSettings::default()
        };
        target.audio.input_device = "pulse-target-mic".into();
        target.audio.output_device = "pulse-target-spk".into();
        target.set_user_audio(
            "srv-target",
            SnowflakeId::new(9),
            LocalUserAudio {
                mic_volume: 60.0,
                ..LocalUserAudio::default()
            },
        );

        assert!(portable.apply_to_client_settings(&mut target));
        assert_eq!(target.theme, ThemePreference::Light);
        assert_eq!(target.locale.as_deref(), Some("zh-CN"));
        assert_eq!(
            target.close_window_behavior,
            CloseWindowBehavior::HideToTray
        );
        assert!(!target.right_sidebar_open);
        assert!(!target.ui_sounds_enabled);
        assert_eq!(target.update_source, UpdateSourcePreference::GhProxyMirror);
        assert_eq!(target.audio.input_mode, LocalInputMode::PushToTalk);
        assert_eq!(target.audio.ptt_hotkey, "F15");
        assert_eq!(target.audio.output_volume, 72.0);

        // Machine-local fields must stay untouched.
        assert_eq!(target.ui_scale, UiScalePreference::Scale125);
        assert_eq!(
            target.window_geometry,
            Some(WindowGeometry {
                width: 1520.0,
                height: 860.0,
                maximized: false,
            })
        );
        assert_eq!(
            target.background,
            BackgroundSettings {
                image_file: Some("target-bg.png".into()),
                opacity: 0.40,
                blur_px: 6.0,
            }
        );
        assert_eq!(target.audio.input_device, "pulse-target-mic");
        assert_eq!(target.audio.output_device, "pulse-target-spk");
        assert_eq!(target.active_server_id.as_deref(), Some("srv-target"));
        assert_eq!(target.log_level, LogLevelPreference::Info);
        assert!(target.hide_startup_console);
        assert!(!target.cloud_sync.enabled);
        assert_eq!(
            target
                .user_audio_for("srv-target", SnowflakeId::new(9))
                .mic_volume,
            60.0
        );
        // Applying again is idempotent.
        assert!(!portable.apply_to_client_settings(&mut target));
    }

    #[test]
    fn three_way_server_merge_handles_union_adds_and_deletes() {
        let s1 = entry(
            "zephyrvoxs://a.example.com:8745?v=2",
            Some("Alpha"),
            ActivityPrivacy::Public,
        );
        let s2 = entry(
            "zephyrvoxs://b.example.com:8745?v=2",
            Some("Beta"),
            ActivityPrivacy::Private,
        );
        let s3 = entry(
            "zephyrvoxs://c.example.com:8745?v=2",
            Some("Gamma"),
            ActivityPrivacy::Public,
        );

        // Initial union merge (empty baseline) preserves both local and remote servers.
        let initial = merge_synced_servers(
            &BTreeSet::new(),
            std::slice::from_ref(&s1),
            std::slice::from_ref(&s2),
            true,
        );
        assert_eq!(initial.merged, vec![s1.clone(), s2.clone()]);
        assert!(initial.local_changed);
        assert!(initial.needs_push);

        // Baseline contains {s1, s2}. Local deletes s2, remote adds s3 -> result is {s1, s3}.
        let base: BTreeSet<String> = [s1.sync_key().unwrap(), s2.sync_key().unwrap()]
            .into_iter()
            .collect();
        let outcome = merge_synced_servers(
            &base,
            std::slice::from_ref(&s1),
            &[s1.clone(), s2.clone(), s3.clone()],
            false,
        );
        assert_eq!(outcome.merged, vec![s1.clone(), s3.clone()]);
        assert!(outcome.local_changed);
        assert!(outcome.needs_push);

        // Remote deletes s2 while local is untouched -> s2 is removed locally without push.
        let remote_del = merge_synced_servers(
            &base,
            &[s1.clone(), s2.clone()],
            std::slice::from_ref(&s1),
            true,
        );
        assert_eq!(remote_del.merged, vec![s1]);
        assert!(remote_del.local_changed);
        assert!(!remote_del.needs_push);
    }
}
