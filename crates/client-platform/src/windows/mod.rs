//! Windows platform capability implementations (`#[cfg(target_os = "windows")]`).
//!
//! Phase 1 implements native sleep/wake + IP interface monitoring, system tray icon + menu,
//! and global low-level hotkey capture behind shared Win32 window and lifecycle abstractions.
//! Remaining Phase 2/3 capabilities (`DesktopCaptureEnumerator`, `ActivityDetector`,
//! `DesktopNotificationService`, `AutostartManager`, optional `SecretStore` DPAPI/Credential
//! Manager upgrade) retain their safe cross-platform defaults until their corresponding runtime
//! and AudioKit integrations land.

mod hotkeys;
mod power;
mod tray;
mod win32;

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
    bundle.power = Arc::new(WindowsPowerNetworkMonitor::new());
    bundle
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_bundle_wires_phase_one_native_capabilities() {
        let bundle = PlatformBundle::for_current_os();
        assert!(bundle.tray.is_supported());
        assert!(bundle.hotkeys.is_supported());
        assert!(bundle.power.is_supported());
        assert!(!bundle.activity.is_supported());
        assert!(!bundle.notifications.is_supported());
        assert!(!bundle.autostart.is_supported());
        bundle.shutdown_all();
    }
}
