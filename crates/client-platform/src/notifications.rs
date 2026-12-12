//! Native OS desktop notifications when the main window is hidden in the system tray.

use crate::PlatformError;

/// Visual urgency level for an OS desktop notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NotificationUrgency {
    /// Standard informational desktop toast.
    #[default]
    Normal,
    /// High-priority security or disconnection alert (e.g., kicked, banned, fingerprint mismatch).
    Critical,
}

/// Payload dispatched to [`DesktopNotificationService::notify`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopNotification {
    /// Short notification heading.
    pub title: String,
    /// Concise notification body text.
    pub body: String,
    /// Requested urgency level.
    pub urgency: NotificationUrgency,
}

/// Platform capability displaying native OS notifications outside the GPUI window.
///
/// Platform agents implement this trait for:
/// - **Windows**: WinRT `ToastNotificationManager`
/// - **macOS**: `UNUserNotificationCenter`
/// - **Linux**: `org.freedesktop.Notifications` D-Bus service
pub trait DesktopNotificationService: Send + Sync + 'static {
    /// Returns `true` when native OS notifications are available.
    fn is_supported(&self) -> bool;

    /// Displays `notification` via the host OS notification center.
    fn notify(&self, notification: DesktopNotification) -> Result<(), PlatformError>;
}

/// Default no-op [`DesktopNotificationService`] used until platform agents attach a native backend.
#[derive(Debug, Default)]
pub struct NoopNotificationService;

impl DesktopNotificationService for NoopNotificationService {
    fn is_supported(&self) -> bool {
        false
    }

    fn notify(&self, _notification: DesktopNotification) -> Result<(), PlatformError> {
        Ok(())
    }
}
