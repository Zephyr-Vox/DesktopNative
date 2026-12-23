//! Windows platform capability implementations (`#[cfg(target_os = "windows")]`).
//!
//! Phase 1 implements native sleep/wake + IP interface monitoring, system tray icon + menu,
//! and global low-level hotkey capture behind shared Win32 window and lifecycle abstractions.
//! Phase 2 adds Windows foreground game (`WinEventHook` + Steam/Epic/Xbox/PE catalog),
//! SMTC/CoreAudio music-session observation ([`WindowsActivityDetector`]), WASAPI audio device
//! enumeration & hot-plug monitoring ([`WindowsAudioDeviceEnumerator`]), and desktop audio capture
//! window/session enumeration ([`WindowsDesktopCaptureEnumerator`]).
//! Remaining capabilities (`DesktopNotificationService`, `AutostartManager`, optional
//! `SecretStore` upgrade) retain their safe defaults until wired.

mod activity;
mod audio_devices;
pub(crate) mod console;
mod desktop_capture;
mod game_catalog;
mod hotkeys;
mod power;
pub(crate) mod single_instance;
mod smtc;
mod tray;
pub(crate) mod uninstall;
mod win32;

pub(crate) use activity::WindowsActivityDetector;
pub(crate) use audio_devices::WindowsAudioDeviceEnumerator;
pub(crate) use desktop_capture::WindowsDesktopCaptureEnumerator;
pub(crate) use hotkeys::WindowsGlobalHotkeyService;
pub(crate) use power::WindowsPowerNetworkMonitor;
pub(crate) use tray::WindowsSystemTray;

use crate::{PlatformBundle, StoragePaths};
use std::sync::Arc;

/// Builds the Windows [`PlatformBundle`] using currently implemented native backends and safe
/// fallbacks for unimplemented slots.
pub(crate) fn build_bundle(storage: Arc<dyn StoragePaths>) -> PlatformBundle {
    let mut bundle = PlatformBundle::with_defaults(storage);
    bundle.tray = Arc::new(WindowsSystemTray::new());
    bundle.hotkeys = Arc::new(WindowsGlobalHotkeyService::new());
    bundle.audio_devices = Arc::new(WindowsAudioDeviceEnumerator::new());
    bundle.desktop_capture = Arc::new(WindowsDesktopCaptureEnumerator::new());
    bundle.power = Arc::new(WindowsPowerNetworkMonitor::new());
    bundle.activity = Arc::new(WindowsActivityDetector::new());
    bundle
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_bundle_wires_native_capabilities() {
        let bundle = PlatformBundle::for_current_os();
        assert!(bundle.tray.is_supported());
        assert!(bundle.hotkeys.is_supported());
        assert!(bundle.audio_devices.is_supported());
        assert!(bundle.desktop_capture.capabilities().system_loopback);
        assert!(bundle.power.is_supported());
        assert!(bundle.activity.is_supported());
        assert!(!bundle.notifications.is_supported());
        assert!(!bundle.autostart.is_supported());
        bundle.shutdown_all();
    }
}
