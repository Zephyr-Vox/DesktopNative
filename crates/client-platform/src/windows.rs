//! Windows platform capability slot (`#[cfg(target_os = "windows")]`).
//!
//! Platform implementation roadmap for Windows agents:
//! - [`crate::SystemTray`] — `Shell_NotifyIconW` + hidden `HWND_MESSAGE` loop + context menu
//! - [`crate::GlobalHotkeyService`] — Raw Input (`WM_INPUT`) / `SetWindowsHookExW(WH_KEYBOARD_LL)` for PTT press/release
//! - [`crate::DesktopCaptureEnumerator`] — `EnumWindows` + WASAPI Process Loopback (Win10 20348+)
//! - [`crate::ActivityDetector`] — `CreateToolhelp32Snapshot` + foreground window title matcher
//! - [`crate::PowerNetworkMonitor`] — `WM_POWERBROADCAST` + `NotifyIpInterfaceChange`
//! - [`crate::DesktopNotificationService`] — WinRT `ToastNotificationManager`
//! - [`crate::AutostartManager`] — `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
//! - [`crate::SecretStore`] — optional Windows Credential Manager (`CredReadW`/`CredWriteW`) replacing `FileSecretStore`

use crate::{PlatformBundle, StoragePaths};
use std::sync::Arc;

/// Builds the Windows [`PlatformBundle`] using currently implemented native backends and safe
/// fallbacks for unimplemented slots.
pub(crate) fn build_bundle(storage: Arc<dyn StoragePaths>) -> PlatformBundle {
    PlatformBundle::with_defaults(storage)
}
