//! Linux platform capability slot (`#[cfg(target_os = "linux")]`).
//!
//! Platform implementation roadmap for Linux agents:
//! - [`crate::SystemTray`] — `org.kde.StatusNotifierItem` over D-Bus (`zbus`)
//! - [`crate::GlobalHotkeyService`] — X11 `XInput2` / Wayland `org.freedesktop.portal.GlobalShortcuts`
//! - [`crate::DesktopCaptureEnumerator`] — PipeWire audio node graph enumeration (`pw-registry`)
//! - [`crate::ActivityDetector`] — `/proc` foreground game scanner + MPRIS2 (`org.mpris.MediaPlayer2`) D-Bus listening monitor
//! - [`crate::PowerNetworkMonitor`] — `org.freedesktop.login1.Manager::PrepareForSleep` + Netlink route monitor
//! - [`crate::DesktopNotificationService`] — `org.freedesktop.Notifications` D-Bus service
//! - [`crate::AutostartManager`] — `$XDG_CONFIG_HOME/autostart/zephyrvox.desktop`
//! - [`crate::SecretStore`] — optional `org.freedesktop.secrets` (`oo7`) replacing `FileSecretStore`

use crate::{CpalAudioDeviceEnumerator, PlatformBundle, StoragePaths};
use std::sync::Arc;

/// Builds the Linux [`PlatformBundle`] using currently implemented native backends and safe
/// fallbacks for unimplemented slots.
pub(crate) fn build_bundle(storage: Arc<dyn StoragePaths>) -> PlatformBundle {
    let mut bundle = PlatformBundle::with_defaults(storage);
    bundle.audio_devices = Arc::new(CpalAudioDeviceEnumerator);
    bundle
}
