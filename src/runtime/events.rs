//! Event, telemetry, and local control message contracts between Runtime and UI Shell.

use crate::model::{
    AudioDeviceEntry, DebugSimulationState, DesktopAudioSourceEntry, LocalAudioSettings,
    LocalUserAudio, ServerProfile, ServerSnapshot, SnowflakeId, VoiceStats,
};
use std::collections::BTreeSet;
use std::sync::Arc;

/// High-frequency, droppable voice diagnostic and speaking-activity projection.
///
/// Delivered over a latest-only [`crate::runtime::WatchReceiver`] so speaking pulses and
/// `voice.stats` updates never backlog state events or force unrelated UI subtrees to re-render.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct VoiceTelemetry {
    /// Local server profile identifier that owns this telemetry snapshot.
    pub server_id: String,
    /// User IDs currently detected as speaking in the active voice channel.
    pub speaking_users: BTreeSet<SnowflakeId>,
    /// User IDs currently streaming desktop audio (`channel_type = 2`) in the active voice channel.
    pub desktop_audio_users: BTreeSet<SnowflakeId>,
    /// Latest `voice.stats` telemetry payload when local voice is active.
    pub stats: Option<VoiceStats>,
}

/// Reliable, ordered control-plane and platform events pushed from Runtime to the UI Shell.
#[derive(Debug, Clone)]
pub enum RuntimeEvent {
    /// Saved server list or a server's connection/bootstrap state changed.
    ServersChanged(Vec<ServerProfile>),
    /// Authoritative immutable server state snapshot updated for `server_id`.
    SnapshotUpdated {
        /// Local server profile identifier.
        server_id: String,
        /// Latest shared snapshot (`None` when unauthenticated or during cold-start sync).
        snapshot: Option<Arc<ServerSnapshot>>,
    },
    /// Cold-start initial snapshot sync skeleton state changed for `server_id`.
    InitialSyncChanged {
        /// Local server profile identifier.
        server_id: String,
        /// Whether initial sync is still in progress.
        syncing: bool,
    },
    /// Post-join UDP voice path validation indicator changed for `server_id`.
    VoicePathValidatingChanged {
        /// Local server profile identifier.
        server_id: String,
        /// Whether UDP handshake / path verification is still in progress.
        validating: bool,
    },
    /// Live upload progress for the local user's avatar upload (`0.0..=100.0`, `None` when idle).
    AvatarUploadProgress {
        /// Local server profile identifier.
        server_id: String,
        /// Percentage upload progress (`0.0..=100.0`), or `None` once finished/cleared.
        progress: Option<f32>,
    },
    /// Enumerated OS microphone input devices changed (hot-plug).
    InputDevicesChanged(Vec<AudioDeviceEntry>),
    /// Enumerated OS speaker/headphone output devices changed (hot-plug).
    OutputDevicesChanged(Vec<AudioDeviceEntry>),
    /// Enumerated running desktop windows eligible for process loopback changed.
    RunningAudioWindowsChanged(Vec<DesktopAudioSourceEntry>),
    /// Live `visibility.*` update revoked access to a previously visible private channel.
    ChannelVisibilityRevoked {
        /// Local server profile identifier.
        server_id: String,
        /// Revoked channel Snowflake ID.
        channel_id: SnowflakeId,
    },
    /// Updated mock/debug simulation flags for the active server.
    DebugStateChanged {
        /// Local server profile identifier.
        server_id: String,
        /// Current simulation flags.
        state: DebugSimulationState,
    },
    /// Platform system tray interaction forwarded into the UI shell.
    TrayAction(TrayRuntimeAction),
}

/// Actions emitted by a native system tray runtime into the UI shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayRuntimeAction {
    /// Restore or reopen the main desktop window.
    RestoreWindow,
    /// Toggle local microphone mute from the tray menu.
    ToggleMute,
    /// Toggle local speaker deafen from the tray menu.
    ToggleDeafen,
    /// Explicitly quit the application from the tray menu.
    QuitApplication,
}

/// Low-latency, fire-and-forget local audio commands dispatched from UI Shell to Runtime/AudioKit.
#[derive(Debug, Clone)]
pub enum LocalAudioCommand {
    /// Applies updated local audio settings (devices, VAD/PTT, DSP toggles, volumes, ptime).
    UpdateAudioSettings(LocalAudioSettings),
    /// Applies updated per-user local playback volume or mute override.
    UpdateUserAudio {
        /// Target participant Snowflake ID.
        user_id: SnowflakeId,
        /// Updated local audio controls.
        audio: LocalUserAudio,
    },
    /// Starts local desktop audio capture for `source_id`.
    StartDesktopAudio {
        /// Stable capture source identifier.
        source_id: String,
    },
    /// Stops local desktop audio capture.
    StopDesktopAudio,
}
