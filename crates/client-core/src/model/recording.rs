//! Client-local voice channel recording preferences, live status, and storage statistics.

use crate::model::SnowflakeId;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Minimum rolling pre-record window length in seconds.
pub const MIN_PRE_RECORD_SECS: u32 = 5;
/// Maximum rolling pre-record window length in seconds (`5 minutes`).
pub const MAX_PRE_RECORD_SECS: u32 = 300;
/// Default rolling pre-record window length in seconds (`60 seconds`).
pub const DEFAULT_PRE_RECORD_SECS: u32 = 60;
/// Standard preset options offered in Recording Settings for pre-record lead time (seconds).
pub const PRE_RECORD_SECS_OPTIONS: [u32; 6] = [15, 30, 60, 120, 180, 300];

/// Minimum Opus recording bitrate in kbps.
pub const MIN_RECORDING_BITRATE_KBPS: u16 = 24;
/// Maximum Opus recording bitrate in kbps.
pub const MAX_RECORDING_BITRATE_KBPS: u16 = 256;
/// Default Opus recording bitrate in kbps.
pub const DEFAULT_RECORDING_BITRATE_KBPS: u16 = 64;
/// Standard preset options offered in Recording Settings for Opus bitrate (kbps).
pub const RECORDING_BITRATE_OPTIONS_KBPS: [u16; 6] = [32, 48, 64, 96, 128, 192];

/// Minimum max single recording duration in seconds (`1 minute`).
pub const MIN_RECORDING_DURATION_SECS: u32 = 60;
/// Maximum max single recording duration in seconds (`8 hours`).
pub const MAX_RECORDING_DURATION_SECS: u32 = 8 * 3_600;
/// Default max single recording duration in seconds (`2 hours`).
pub const DEFAULT_RECORDING_DURATION_SECS: u32 = 2 * 3_600;
/// Standard preset options offered in Recording Settings for max recording duration (seconds).
pub const RECORDING_DURATION_OPTIONS_SECS: [u32; 5] = [1_800, 3_600, 7_200, 14_400, 28_800];

/// Minimum recording folder disk quota in MiB (`64 MiB`).
pub const MIN_RECORDING_STORAGE_MB: u64 = 64;
/// Maximum recording folder disk quota in MiB (`100 GiB`).
pub const MAX_RECORDING_STORAGE_MB: u64 = 100 * 1_024;
/// Default recording folder disk quota in MiB (`2 GiB`).
pub const DEFAULT_RECORDING_STORAGE_MB: u64 = 2 * 1_024;
/// Standard preset options offered in Recording Settings for max folder disk space (MiB).
pub const RECORDING_STORAGE_OPTIONS_MB: [u64; 7] = [256, 512, 1_024, 2_048, 5_120, 10_240, 51_200];

/// Device-local voice channel recording preferences persisted in `settings.json`.
///
/// Intentionally excluded from ZephyrPass cloud sync because save directories, disk quotas,
/// and per-channel auto-record preferences are specific to each local machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecordingSettings {
    /// Custom directory path where `.opus` recordings are saved (`None` = default `data_dir/recordings`).
    pub save_dir: Option<String>,
    /// Whether rolling in-memory Opus pre-recording is enabled while inside a voice channel.
    pub pre_record_enabled: bool,
    /// Pre-record rolling buffer window length in seconds (`5..=300`, default `60`).
    pub pre_record_secs: u32,
    /// Target Opus encoding bitrate in kbps (`24..=256`, default `64`).
    pub bitrate_kbps: u16,
    /// Maximum single recording file duration in seconds (`60..=28800`, default `7200`).
    pub max_duration_secs: u32,
    /// Maximum total disk space for app-managed `.opus` recordings in `save_dir`, in MiB.
    pub max_storage_mb: u64,
    /// Whether shared desktop audio (remote + local) is mixed into stereo recordings.
    pub include_desktop_audio: bool,
    /// Per-server set of voice channel IDs that automatically start recording upon entry.
    pub auto_record_channels: BTreeMap<String, BTreeSet<SnowflakeId>>,
}

impl Default for RecordingSettings {
    fn default() -> Self {
        Self {
            save_dir: None,
            pre_record_enabled: false,
            pre_record_secs: DEFAULT_PRE_RECORD_SECS,
            bitrate_kbps: DEFAULT_RECORDING_BITRATE_KBPS,
            max_duration_secs: DEFAULT_RECORDING_DURATION_SECS,
            max_storage_mb: DEFAULT_RECORDING_STORAGE_MB,
            include_desktop_audio: false,
            auto_record_channels: BTreeMap::new(),
        }
    }
}

impl RecordingSettings {
    /// Clamps numeric fields into safe bounds and cleans empty strings/maps after loading.
    pub fn sanitize(&mut self) {
        self.save_dir = self
            .save_dir
            .take()
            .map(|p| p.trim().to_owned())
            .filter(|p| !p.is_empty());
        self.pre_record_secs = self
            .pre_record_secs
            .clamp(MIN_PRE_RECORD_SECS, MAX_PRE_RECORD_SECS);
        self.bitrate_kbps = self
            .bitrate_kbps
            .clamp(MIN_RECORDING_BITRATE_KBPS, MAX_RECORDING_BITRATE_KBPS);
        self.max_duration_secs = self
            .max_duration_secs
            .clamp(MIN_RECORDING_DURATION_SECS, MAX_RECORDING_DURATION_SECS);
        self.max_storage_mb = self
            .max_storage_mb
            .clamp(MIN_RECORDING_STORAGE_MB, MAX_RECORDING_STORAGE_MB);
        self.auto_record_channels.retain(|_, set| !set.is_empty());
    }

    /// Returns `true` when all parameters consumed by the audio recorder engine (`output_dir`,
    /// pre-record window, bitrate, duration/storage limits, desktop mix) match `other`.
    ///
    /// Excludes `auto_record_channels`, which is evaluated exclusively by the session coordinator
    /// on voice channel entry and never needs to reconfigure the recorder thread.
    pub fn engine_config_eq(&self, other: &Self) -> bool {
        self.save_dir == other.save_dir
            && self.pre_record_enabled == other.pre_record_enabled
            && self.pre_record_secs == other.pre_record_secs
            && self.bitrate_kbps == other.bitrate_kbps
            && self.max_duration_secs == other.max_duration_secs
            && self.max_storage_mb == other.max_storage_mb
            && self.include_desktop_audio == other.include_desktop_audio
    }

    /// Returns the configured maximum storage quota in bytes.
    pub const fn max_storage_bytes(&self) -> u64 {
        self.max_storage_mb.saturating_mul(1024 * 1024)
    }

    /// Returns `true` when entering `(server_id, channel_id)` should automatically start recording.
    pub fn is_auto_record_channel(&self, server_id: &str, channel_id: SnowflakeId) -> bool {
        self.auto_record_channels
            .get(server_id)
            .is_some_and(|channels| channels.contains(&channel_id))
    }

    /// Enables or disables automatic recording when entering `(server_id, channel_id)`.
    pub fn set_auto_record_channel(
        &mut self,
        server_id: &str,
        channel_id: SnowflakeId,
        enabled: bool,
    ) {
        if enabled {
            self.auto_record_channels
                .entry(server_id.to_owned())
                .or_default()
                .insert(channel_id);
        } else if let Some(channels) = self.auto_record_channels.get_mut(server_id) {
            channels.remove(&channel_id);
            if channels.is_empty() {
                self.auto_record_channels.remove(server_id);
            }
        }
    }

    /// Drops any auto-record channel preferences saved for a removed server.
    pub fn remove_server(&mut self, server_id: &str) {
        self.auto_record_channels.remove(server_id);
    }
}

/// Current operational phase of the local voice channel recorder.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum RecordingPhase {
    /// Recorder is idle.
    #[default]
    Idle,
    /// Recorder is buffering rolling Opus pre-record packets in memory while in a voice channel.
    PreRecording {
        /// Whole seconds currently buffered in memory.
        buffered_secs: u32,
    },
    /// Recorder is actively writing an Ogg Opus file to disk.
    Recording {
        /// Total recorded duration (including any prepended pre-record audio), in milliseconds.
        elapsed_ms: u64,
        /// Container bytes written to disk so far.
        bytes_written: u64,
        /// Whole seconds of pre-recorded audio prepended at recording start.
        pre_recorded_secs: u32,
    },
}

/// Live local recorder status projected from the runtime to the UI shell.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordingStatus {
    /// Current recording phase.
    pub phase: RecordingPhase,
    /// Path to the active `.opus` recording file while [`RecordingPhase::Recording`].
    pub active_file: Option<String>,
    /// Whether the active (or configured) recorder includes shared desktop audio (stereo).
    pub include_desktop_audio: bool,
    /// Active (or configured) Opus target bitrate in kbps.
    pub bitrate_kbps: u16,
}

impl RecordingStatus {
    /// Returns `true` when actively writing a recording file.
    pub const fn is_recording(&self) -> bool {
        matches!(self.phase, RecordingPhase::Recording { .. })
    }

    /// Returns elapsed duration in milliseconds while actively recording.
    pub const fn elapsed_ms(&self) -> Option<u64> {
        match self.phase {
            RecordingPhase::Recording { elapsed_ms, .. } => Some(elapsed_ms),
            _ => None,
        }
    }
}

/// Reason why an active local recording stopped and finalized.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", content = "detail", rename_all = "snake_case")]
pub enum RecordingStopReason {
    /// Stopped explicitly by the user.
    Manual,
    /// Stopped automatically when leaving or switching voice channels, or on app quit.
    ChannelLeft,
    /// Stopped automatically upon reaching the configured maximum single recording duration.
    MaxDurationReached,
    /// Stopped automatically upon reaching the configured folder disk quota.
    StorageLimitReached,
    /// Stopped due to a filesystem write failure.
    IoError(String),
}

/// Completion summary emitted when a local `.opus` recording closes cleanly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordingFinishedReport {
    /// Saved `.opus` file path on disk.
    pub file_path: String,
    /// Total recorded duration in milliseconds.
    pub duration_ms: u64,
    /// Final file size in bytes.
    pub bytes_written: u64,
    /// Whole seconds of pre-recorded audio prepended at the start.
    pub pre_recorded_secs: u32,
    /// Why recording stopped.
    pub stop_reason: RecordingStopReason,
}

/// Disk usage summary for app-managed `.opus` recordings in the configured recordings directory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordingStorageStats {
    /// Count of app-managed `.opus` recording files.
    pub file_count: u64,
    /// Cumulative size in bytes of app-managed `.opus` recording files.
    pub total_bytes: u64,
}

/// Result summary returned after clearing managed recording files.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClearRecordingsReport {
    /// Number of managed `.opus` recording files deleted.
    pub deleted_files: usize,
    /// Total disk space reclaimed, in bytes.
    pub freed_bytes: u64,
    /// Updated storage stats after cleanup (including any active file skipped during clear).
    pub remaining: RecordingStorageStats,
}

/// Formats a recording duration in milliseconds as tabular `MM:SS` or `H:MM:SS`.
pub fn format_recording_duration(elapsed_ms: u64) -> String {
    let total_secs = elapsed_ms / 1_000;
    let hours = total_secs / 3_600;
    let mins = (total_secs % 3_600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours}:{mins:02}:{secs:02}")
    } else {
        format!("{mins:02}:{secs:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_settings_sanitize_clamps_all_bounds_and_prunes_empty_maps() {
        let mut settings = RecordingSettings {
            save_dir: Some("   ".into()),
            pre_record_enabled: true,
            pre_record_secs: 9_999,
            bitrate_kbps: 8,
            max_duration_secs: 10,
            max_storage_mb: 1,
            include_desktop_audio: true,
            auto_record_channels: BTreeMap::from([
                ("srv-empty".into(), BTreeSet::new()),
                ("srv-1".into(), BTreeSet::from([SnowflakeId::new(101)])),
            ]),
        };
        settings.sanitize();

        assert_eq!(settings.save_dir, None);
        assert_eq!(settings.pre_record_secs, MAX_PRE_RECORD_SECS);
        assert_eq!(settings.bitrate_kbps, MIN_RECORDING_BITRATE_KBPS);
        assert_eq!(settings.max_duration_secs, MIN_RECORDING_DURATION_SECS);
        assert_eq!(settings.max_storage_mb, MIN_RECORDING_STORAGE_MB);
        assert!(!settings.auto_record_channels.contains_key("srv-empty"));
        assert!(settings.is_auto_record_channel("srv-1", SnowflakeId::new(101)));

        settings.set_auto_record_channel("srv-1", SnowflakeId::new(101), false);
        assert!(!settings.auto_record_channels.contains_key("srv-1"));
    }

    #[test]
    fn format_recording_duration_renders_mm_ss_and_h_mm_ss() {
        assert_eq!(format_recording_duration(0), "00:00");
        assert_eq!(format_recording_duration(65_400), "01:05");
        assert_eq!(format_recording_duration(3_661_000), "1:01:01");
    }
}
