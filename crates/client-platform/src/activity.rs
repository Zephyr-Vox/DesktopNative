//! Client-side foreground game and music playback observation for automatic presence updates.
//!
//! Platform backends report low-level OS facts ([`ActivitySignal`]) without owning warm-up timers,
//! debounce policies, or multi-server synchronization. `client-runtime` feeds these observations
//! into a pure cross-platform state machine that arbitrates `Playing > Listening`, handles warmup
//! and pause grace windows, anchors `started_at`, and projects per-server updates.

use crate::PlatformError;
use client_core::runtime::EventSender;

/// Observed foreground game candidate supplied by the host OS detector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForegroundGameObservation {
    /// OS process identifier for lifecycle tracking across focus switches.
    pub pid: u32,
    /// Human-readable game title resolved from catalogs, manifests, or executable metadata.
    pub name: String,
    /// Normalized executable or bundle identifier for deduplication.
    pub process_name: String,
}

/// Playback status reported by the host OS media session bus (`listening` slot).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaPlaybackState {
    /// Actively playing music right now.
    Playing,
    /// Temporarily paused (enters pause grace before clearing).
    Paused,
}

/// Ranked best eligible music playback observation from the host OS media bus (SMTC / MPRIS2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaListeningObservation {
    /// Stable player identifier (e.g. AUMID or normalized player executable).
    pub player_id: String,
    /// Clean formatted track/artist label (e.g. `"Song - Artist"`).
    pub display_name: String,
    /// Current playback state (`Playing` or `Paused`).
    pub state: MediaPlaybackState,
}

/// Synchronous point-in-time snapshot sampled by [`ActivityDetector::snapshot`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActivitySnapshot {
    /// Current foreground process if classified as an eligible game (`None` for non-games).
    pub foreground_game: Option<ForegroundGameObservation>,
    /// Verified games already running with visible top-level windows when sampled on startup/wake.
    pub background_games: Vec<ForegroundGameObservation>,
    /// Best eligible music playback session after adapter-level filtering and ranking.
    pub media_listening: Option<MediaListeningObservation>,
    /// Whether the desktop session is currently locked (`WTS_SESSION_LOCK` / lock screen).
    pub session_locked: bool,
}

/// Normalized OS observation events emitted by [`ActivityDetector::start`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActivitySignal {
    /// Foreground window focus changed (`Some` = identified game, `None` = non-game / launcher).
    ForegroundChanged(Option<ForegroundGameObservation>),
    /// A previously observed game process exited on the host OS.
    GameProcessExited {
        /// Process identifier that terminated.
        pid: u32,
    },
    /// OS media bus snapshot changed after adapter ranking (`Playing > Paused`, standalone > browser).
    MediaChanged(Option<MediaListeningObservation>),
    /// Desktop lock-screen state changed (`true` = locked, `false` = unlocked).
    SessionLockChanged(bool),
}

/// Platform capability observing foreground games, music media sessions, and session locks.
///
/// Platform agents implement this trait for:
/// - **Windows**: `WinEventHook` foreground game matching + SMTC media bus + `WTS` session lock
/// - **macOS**: `NSWorkspace::runningApplications` games + Now Playing listening monitor
/// - **Linux**: `/proc` foreground game scanner + MPRIS2 D-Bus media bus
pub trait ActivityDetector: Send + Sync + 'static {
    /// Returns `true` when automatic activity detection is implemented for this OS.
    fn is_supported(&self) -> bool;

    /// Starts event-driven activity monitoring, pushing normalized [`ActivitySignal`] updates
    /// into `event_tx`.
    fn start(&self, event_tx: EventSender<ActivitySignal>) -> Result<(), PlatformError>;

    /// Captures a synchronous point-in-time [`ActivitySnapshot`] (used on startup and wake).
    fn snapshot(&self) -> ActivitySnapshot;

    /// Stops any background hooks, media listeners, or process watches.
    fn shutdown(&self);
}

/// Default no-op [`ActivityDetector`] used when OS detection is unsupported or disabled in tests.
#[derive(Debug, Default)]
pub struct NoopActivityDetector;

impl ActivityDetector for NoopActivityDetector {
    fn is_supported(&self) -> bool {
        false
    }

    fn start(&self, _event_tx: EventSender<ActivitySignal>) -> Result<(), PlatformError> {
        Ok(())
    }

    fn snapshot(&self) -> ActivitySnapshot {
        ActivitySnapshot::default()
    }

    fn shutdown(&self) {}
}
