//! OS desktop audio capture target enumeration (system loopback + per-application windows).

use crate::PlatformError;
use client_core::model::{DesktopAudioSourceEntry, DesktopAudioSourceKind};
use client_core::runtime::EventSender;

/// Feature matrix describing which desktop audio capture modes the current OS supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DesktopCaptureCapabilities {
    /// Whether full system audio loopback capture is available.
    pub system_loopback: bool,
    /// Whether isolated per-application/window audio loopback is available
    /// (Windows 10 20348+ WASAPI Process Loopback, macOS 13+ ScreenCaptureKit, Linux PipeWire).
    pub per_app_loopback: bool,
}

/// Platform capability enumerating eligible desktop audio sources and watching window churn.
///
/// Actual PCM capture and Opus encoding live in `AudioKit` once integrated; this trait owns
/// OS window discovery and metadata presentation for the floating voice bar flyout.
pub trait DesktopCaptureEnumerator: Send + Sync + 'static {
    /// Reports which desktop capture modes are supported on this OS version.
    fn capabilities(&self) -> DesktopCaptureCapabilities;

    /// Returns the quick-pick primary desktop audio sources for the current OS.
    fn primary_sources(&self) -> Vec<DesktopAudioSourceEntry>;

    /// Enumerates currently running audio-eligible application windows.
    fn list_running_windows(&self) -> Result<Vec<DesktopAudioSourceEntry>, PlatformError>;

    /// Starts watching for newly launched or closed audio-producing windows.
    fn start_watcher(
        &self,
        changes_tx: EventSender<Vec<DesktopAudioSourceEntry>>,
    ) -> Result<(), PlatformError>;

    /// Stops any background window enumeration watcher.
    fn shutdown(&self);
}

/// Default stub [`DesktopCaptureEnumerator`] returning only the system loopback entry until
/// platform agents wire native OS window/process enumeration.
#[derive(Debug, Default)]
pub struct StubDesktopCaptureEnumerator;

impl DesktopCaptureEnumerator for StubDesktopCaptureEnumerator {
    fn capabilities(&self) -> DesktopCaptureCapabilities {
        DesktopCaptureCapabilities {
            system_loopback: false,
            per_app_loopback: false,
        }
    }

    fn primary_sources(&self) -> Vec<DesktopAudioSourceEntry> {
        vec![DesktopAudioSourceEntry {
            id: "system_loopback".to_string(),
            kind: DesktopAudioSourceKind::SystemLoopback,
            raw_name: String::new(),
        }]
    }

    fn list_running_windows(&self) -> Result<Vec<DesktopAudioSourceEntry>, PlatformError> {
        Ok(Vec::new())
    }

    fn start_watcher(
        &self,
        _changes_tx: EventSender<Vec<DesktopAudioSourceEntry>>,
    ) -> Result<(), PlatformError> {
        Ok(())
    }

    fn shutdown(&self) {}
}
