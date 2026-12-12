//! Launch-at-login / OS autostart registration capability.

use crate::PlatformError;

/// Platform capability registering or unregistering ZephyrVox for OS login autostart.
///
/// Platform agents implement this trait for:
/// - **Windows**: `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` registry value
/// - **macOS**: `SMAppService::mainAppService` (macOS 13+) or LaunchAgent plist
/// - **Linux**: `$XDG_CONFIG_HOME/autostart/zephyrvox.desktop`
pub trait AutostartManager: Send + Sync + 'static {
    /// Returns `true` when OS autostart configuration is supported.
    fn is_supported(&self) -> bool;

    /// Reports whether launch-at-login is currently enabled.
    fn is_enabled(&self) -> Result<bool, PlatformError>;

    /// Enables or disables launch-at-login for the current user.
    fn set_enabled(&self, enabled: bool) -> Result<(), PlatformError>;
}

/// Default no-op [`AutostartManager`] used until platform agents implement OS login registration.
#[derive(Debug, Default)]
pub struct NoopAutostartManager;

impl AutostartManager for NoopAutostartManager {
    fn is_supported(&self) -> bool {
        false
    }

    fn is_enabled(&self) -> Result<bool, PlatformError> {
        Ok(false)
    }

    fn set_enabled(&self, _enabled: bool) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported("autostart"))
    }
}
