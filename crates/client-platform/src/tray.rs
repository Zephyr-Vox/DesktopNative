//! Native OS system tray icon, tooltip, and context menu capability.

use crate::PlatformError;
use client_core::runtime::{EventSender, TrayRuntimeAction};

/// Snapshot of client voice/connection state reflected in the OS system tray tooltip and menu.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TrayState {
    /// Display name of the currently active community server, if any.
    pub connected_server: Option<String>,
    /// Whether this client currently owns an active voice session.
    pub in_voice: bool,
    /// Whether the local microphone is muted.
    pub muted: bool,
    /// Whether local speaker playback is deafened.
    pub deafened: bool,
}

/// Platform capability managing the native OS system tray icon and menu.
///
/// Platform agents implement this trait for:
/// - **Windows**: `Shell_NotifyIconW` + hidden message-only window (`HWND_MESSAGE`)
/// - **macOS**: `NSStatusItem` + `NSMenu` on the main run loop
/// - **Linux**: `org.kde.StatusNotifierItem` over D-Bus (with optional AppIndicator fallback)
///
/// Implementations push user clicks (restore window, toggle mute, toggle deafen, quit) through
/// the [`EventSender<TrayRuntimeAction>`] provided to [`Self::start`].
pub trait SystemTray: Send + Sync + 'static {
    /// Returns `true` when a real native tray icon is available on this desktop session.
    ///
    /// When `false`, the GPUI window host safely falls back to taskbar minimization instead of
    /// hiding the window without a tray icon to reopen it.
    fn is_supported(&self) -> bool;

    /// Initializes the native tray icon and registers `action_tx` for menu/click callbacks.
    fn start(&self, action_tx: EventSender<TrayRuntimeAction>) -> Result<(), PlatformError>;

    /// Updates the tray tooltip, badge icon, and toggle menu checkmarks to reflect `state`.
    fn update_state(&self, state: &TrayState);

    /// Tears down the native tray icon cleanly during process shutdown.
    fn shutdown(&self);
}

/// Default no-op [`SystemTray`] used until a native platform tray backend is attached.
#[derive(Debug, Default)]
pub struct NoopSystemTray;

impl SystemTray for NoopSystemTray {
    fn is_supported(&self) -> bool {
        false
    }

    fn start(&self, _action_tx: EventSender<TrayRuntimeAction>) -> Result<(), PlatformError> {
        Ok(())
    }

    fn update_state(&self, _state: &TrayState) {}

    fn shutdown(&self) {}
}
