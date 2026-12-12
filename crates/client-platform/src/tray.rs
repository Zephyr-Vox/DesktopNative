//! Native OS system tray icon, tooltip, and context menu capability.

use crate::PlatformError;
use client_core::runtime::EventSender;

/// Actions emitted by a native OS system tray icon or context menu into the UI shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    /// Restore or reopen the main desktop window.
    RestoreWindow,
    /// Toggle local microphone mute from the tray menu.
    ToggleMute,
    /// Toggle local speaker deafen from the tray menu.
    ToggleDeafen,
    /// Explicitly quit the application from the tray menu.
    QuitApplication,
}

/// Localized display strings rendered by the native OS system tray icon and context menu.
///
/// Allows the UI shell to drive OS-native tray labels from its active locale without coupling
/// `client-platform` to any localization crate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayLabels {
    /// Menu label for restoring or opening the main application window.
    pub open_window: String,
    /// Menu label for toggling local microphone mute.
    pub mute_mic: String,
    /// Menu label for toggling local speaker deafen.
    pub deafen_speaker: String,
    /// Menu label for exiting the application completely.
    pub quit: String,
    /// Short status fragment shown in the tray tooltip when connected to voice.
    pub in_voice: String,
    /// Short status fragment shown in the tray tooltip when microphone is muted.
    pub muted: String,
    /// Short status fragment shown in the tray tooltip when speaker output is deafened.
    pub deafened: String,
}

impl Default for TrayLabels {
    fn default() -> Self {
        Self {
            open_window: "Open ZephyrVox".to_string(),
            mute_mic: "Mute Microphone".to_string(),
            deafen_speaker: "Mute Speaker".to_string(),
            quit: "Quit ZephyrVox".to_string(),
            in_voice: "In Voice".to_string(),
            muted: "Muted".to_string(),
            deafened: "Deafened".to_string(),
        }
    }
}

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
    /// Localized labels for the tray tooltip and context menu items.
    pub labels: TrayLabels,
}

/// Platform capability managing the native OS system tray icon and menu.
///
/// Platform agents implement this trait for:
/// - **Windows**: `Shell_NotifyIconW` + hidden message-only window (`HWND_MESSAGE`)
/// - **macOS**: `NSStatusItem` + `NSMenu` on the main run loop
/// - **Linux**: `org.kde.StatusNotifierItem` over D-Bus (with optional AppIndicator fallback)
///
/// Implementations push user clicks (restore window, toggle mute, toggle deafen, quit) through
/// the [`EventSender<TrayAction>`] provided to [`Self::start`].
pub trait SystemTray: Send + Sync + 'static {
    /// Returns `true` when the current OS desktop session supports native system tray integration.
    fn is_supported(&self) -> bool;

    /// Initializes the native tray icon and registers `action_tx` for menu/click callbacks.
    fn start(&self, action_tx: EventSender<TrayAction>) -> Result<(), PlatformError>;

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

    fn start(&self, _action_tx: EventSender<TrayAction>) -> Result<(), PlatformError> {
        Ok(())
    }

    fn update_state(&self, _state: &TrayState) {}

    fn shutdown(&self) {}
}
