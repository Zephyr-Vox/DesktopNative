//! Event, telemetry, and local control message contracts between Runtime and UI Shell.

use crate::model::{
    AppError, AppUpdateState, AudioDeviceEntry, ClientSettings, CloudSyncStatus,
    DebugSimulationState, DesktopAudioSourceEntry, LocalAudioSettings, LocalUserAudio,
    RecordingFinishedReport, RecordingSettings, RecordingStatus, ScopeRef, ServerProfile,
    ServerSnapshot, SnowflakeId, SoundCue, VoiceStats, ZephyrPassSessionSummary,
};
use std::collections::{BTreeMap, BTreeSet};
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
    /// Per-speaker normalized perceptual loudness in `0.0..=1.0` for audio-reactive speaking UI.
    ///
    /// Local user reflects post-APM microphone RMS; remote peers reflect heard post-gain RMS
    /// (locally muted or deafened peers are omitted so UI can fall back cleanly).
    pub speaking_levels: BTreeMap<SnowflakeId, f32>,
    /// User IDs currently streaming desktop audio (`channel_type = 2`) in the active voice channel.
    pub desktop_audio_users: BTreeSet<SnowflakeId>,
    /// Filtered post-APM local microphone RMS level in dBFS while an active voice session owns capture.
    pub local_input_dbfs: Option<f32>,
    /// Latest `voice.stats` telemetry payload when local voice is active.
    pub stats: Option<VoiceStats>,
}

/// Targeted administrative cache domain invalidated by a realtime server state event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AdminCacheInvalidation {
    /// Server member directory (`GET /users`).
    Users,
    /// Registration invite list (`GET /admin/invites`).
    Invites,
    /// Scoped RBAC role bindings (`GET /rbac/bindings`).
    Bindings,
    /// Scoped RBAC permission configuration for a specific scope (or all scopes when `None`).
    PermissionConfig(Option<ScopeRef>),
    /// Moderation mutes list (`GET /mutes`).
    Mutes,
    /// Private group ACL allowlist for `SnowflakeId`.
    GroupAccess(SnowflakeId),
    /// Private channel ACL allowlist for `SnowflakeId`.
    ChannelAccess(SnowflakeId),
    /// Broad invalidation (e.g. ownership transfer).
    All,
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
    /// Active desktop ZephyrPass OAuth sessions changed (sign-in, profile refresh, or sign-out).
    ZephyrPassSessionsChanged(Vec<ZephyrPassSessionSummary>),
    /// Desktop ZephyrPass cloud-sync status changed.
    CloudSyncStatusChanged(CloudSyncStatus),
    /// Portable desktop settings were updated from ZephyrPass cloud sync and should be live-applied.
    SettingsSynced(Box<ClientSettings>),
    /// Live upload progress for the local user's avatar upload (`0.0..=100.0`, `None` when idle).
    AvatarUploadProgress {
        /// Local server profile identifier.
        server_id: String,
        /// Percentage upload progress (`0.0..=100.0`), or `None` once finished/cleared.
        progress: Option<f32>,
    },
    /// Live upload progress for a server custom icon upload (`0.0..=100.0`, `None` when idle).
    ServerIconUploadProgress {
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
    /// Local desktop audio loopback capture stopped (explicitly, on failed start, or on target exit).
    DesktopAudioStopped {
        /// Human-readable reason when capture failed to open or terminated unexpectedly.
        reason: Option<String>,
    },
    /// Live `visibility.*` update revoked access to a previously visible private channel.
    ChannelVisibilityRevoked {
        /// Local server profile identifier.
        server_id: String,
        /// Revoked channel Snowflake ID.
        channel_id: SnowflakeId,
    },
    /// Realtime state events invalidated one or more cached administrative resources.
    AdminCacheInvalidated {
        /// Local server profile identifier.
        server_id: String,
        /// Affected administrative cache domains to revalidate if loaded.
        targets: Vec<AdminCacheInvalidation>,
    },
    /// Background SDK or voice-recovery failure to surface via non-blocking toast notification.
    BackgroundError {
        /// Local server profile identifier.
        server_id: String,
        /// Mapped domain error.
        error: AppError,
    },
    /// Updated mock/debug simulation flags for the active server.
    DebugStateChanged {
        /// Local server profile identifier.
        server_id: String,
        /// Current simulation flags.
        state: DebugSimulationState,
    },
    /// Application auto-updater lifecycle or download progress changed.
    UpdateStateChanged(AppUpdateState),
    /// Local voice channel recorder status changed (idle, pre-recording, or live recording tick).
    RecordingStatusChanged(RecordingStatus),
    /// An active local voice recording finalized and closed on disk.
    RecordingFinished(RecordingFinishedReport),
    /// Recoverable local recording error (e.g. failed to open file or invalid path).
    RecordingFailed(String),
}

/// Low-latency, fire-and-forget local audio commands dispatched from UI Shell to Runtime/AudioKit.
#[derive(Debug, Clone)]
pub enum LocalAudioCommand {
    /// Applies updated local audio settings (devices, VAD/PTT, DSP toggles, volumes, ptime).
    UpdateAudioSettings(LocalAudioSettings),
    /// Applies updated per-user local playback volume or mute override.
    UpdateUserAudio {
        /// Local server profile identifier owning the target participant.
        server_id: String,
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
    /// Updates live Push-to-Talk key press state (`true` while held, `false` when released).
    SetPushToTalkActive(bool),
    /// Plays a discrete UI sound cue through the runtime's unified output audio device.
    PlaySoundCue(SoundCue),
    /// Applies updated client-local voice recording settings to the audio recorder worker.
    UpdateRecordingSettings(RecordingSettings),
    /// Starts local Ogg Opus recording for the active voice channel on `(server_id, channel_id)`.
    StartRecording {
        /// Local server profile identifier owning the active voice channel.
        server_id: String,
        /// Active voice channel Snowflake ID.
        channel_id: SnowflakeId,
    },
    /// Stops any active local voice recording and finalizes the `.opus` file.
    StopRecording,
}
