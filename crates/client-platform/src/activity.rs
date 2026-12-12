//! Client-side foreground game and application detection for automatic presence activity updates.

use crate::PlatformError;
use client_core::runtime::EventSender;

/// Locally detected user activity emitted by [`ActivityDetector`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedActivity {
    /// Semantic activity category (`"playing"`, `"listening"`, `"watching"`, `"streaming"`).
    pub activity_type: String,
    /// Human-readable application or game title.
    pub name: String,
    /// Underlying executable or bundle identifier for deduplication.
    pub process_name: String,
}

/// Platform capability detecting active games, media players, or creative apps on the host OS.
///
/// Platform agents implement this trait for:
/// - **Windows**: process snapshot (`CreateToolhelp32Snapshot`) / foreground window title
/// - **macOS**: `NSWorkspace::runningApplications` / active app bundle ID
/// - **Linux**: `/proc` process inspection + MPRIS2 D-Bus media metadata
///
/// `client-runtime` automatically converts detected activities into `presence.set` updates
/// while honoring the user's configured [`client_core::model::ActivityPrivacy`].
pub trait ActivityDetector: Send + Sync + 'static {
    /// Returns `true` when automatic activity detection is implemented for this OS.
    fn is_supported(&self) -> bool;

    /// Starts periodic or event-driven activity detection, pushing updates into `event_tx`.
    fn start(&self, event_tx: EventSender<Option<DetectedActivity>>) -> Result<(), PlatformError>;

    /// Returns the most recently detected activity, if any.
    fn current_activity(&self) -> Option<DetectedActivity>;

    /// Stops any background polling or OS notification subscription.
    fn shutdown(&self);
}

/// Default no-op [`ActivityDetector`] used until platform agents implement OS process detection.
#[derive(Debug, Default)]
pub struct NoopActivityDetector;

impl ActivityDetector for NoopActivityDetector {
    fn is_supported(&self) -> bool {
        false
    }

    fn start(&self, _event_tx: EventSender<Option<DetectedActivity>>) -> Result<(), PlatformError> {
        Ok(())
    }

    fn current_activity(&self) -> Option<DetectedActivity> {
        None
    }

    fn shutdown(&self) {}
}
