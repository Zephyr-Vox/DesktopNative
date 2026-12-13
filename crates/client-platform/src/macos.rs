//! macOS platform capability slot (`#[cfg(target_os = "macos")]`).
//!
//! Platform implementation roadmap for macOS agents:
//! - [`crate::SystemTray`] — `NSStatusBar::systemStatusBar` (`NSStatusItem` + `NSMenu`)
//! - [`crate::GlobalHotkeyService`] — `CGEventTapCreate` (with Accessibility/Input Monitoring prompt)
//! - [`crate::DesktopCaptureEnumerator`] — `SCShareableContent` (`ScreenCaptureKit`, macOS 13+)
//! - [`crate::ActivityDetector`] — `NSWorkspace::runningApplications` games + Now Playing listening monitor
//! - [`crate::PowerNetworkMonitor`] — `NSWorkspaceDidWakeNotification` + `NWPathMonitor`
//! - [`crate::DesktopNotificationService`] — `UNUserNotificationCenter`
//! - [`crate::AutostartManager`] — `SMAppService::mainAppService` (macOS 13+)
//! - [`crate::SecretStore`] — optional macOS Keychain (`SecItemAdd`/`SecItemCopyMatching`) replacing `FileSecretStore`

use crate::{CpalAudioDeviceEnumerator, PlatformBundle, StoragePaths};
use std::sync::Arc;

/// Builds the macOS [`PlatformBundle`] using currently implemented native backends and safe
/// fallbacks for unimplemented slots.
pub(crate) fn build_bundle(storage: Arc<dyn StoragePaths>) -> PlatformBundle {
    let mut bundle = PlatformBundle::with_defaults(storage);
    bundle.audio_devices = Arc::new(CpalAudioDeviceEnumerator);
    bundle
}
