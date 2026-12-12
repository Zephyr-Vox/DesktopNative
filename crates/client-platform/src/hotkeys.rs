//! OS-global keyboard shortcut listener for Push-to-Talk (press/release edges), Mute, and Deafen.

use crate::PlatformError;
use client_core::runtime::EventSender;

/// Configured global keybinding expressions synchronized from `LocalAudioSettings`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HotkeyBindings {
    /// Push-to-talk key expression (requires press AND release edge detection).
    pub ptt: String,
    /// Global microphone mute toggle shortcut (e.g. `"Ctrl+Shift+M"`).
    pub mute: String,
    /// Global speaker deafen toggle shortcut (e.g. `"Ctrl+Shift+D"`).
    pub deafen: String,
}

/// Edge-triggered global hotkey event emitted by the OS keyboard hook.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyEvent {
    /// Configured push-to-talk key was pressed down.
    PushToTalkPressed,
    /// Configured push-to-talk key was released.
    PushToTalkReleased,
    /// Configured global mute shortcut was triggered.
    ToggleMute,
    /// Configured global deafen shortcut was triggered.
    ToggleDeafen,
}

/// Platform capability listening for global hotkeys even when ZephyrVox is unfocused or in tray.
///
/// Platform agents implement this trait for:
/// - **Windows**: `SetWindowsHookExW(WH_KEYBOARD_LL)` or Raw Input (`WM_INPUT`) for PTT key-up
/// - **macOS**: `CGEventTapCreate` (Accessibility / Input Monitoring permission aware)
/// - **Linux**: X11 `XGrabKey`/`XI2` or Wayland `org.freedesktop.portal.GlobalShortcuts`
pub trait GlobalHotkeyService: Send + Sync + 'static {
    /// Returns `true` when global hotkey registration is supported on the active session.
    fn is_supported(&self) -> bool;

    /// Starts the background hotkey listener forwarding events into `event_tx`.
    fn start(&self, event_tx: EventSender<HotkeyEvent>) -> Result<(), PlatformError>;

    /// Applies updated hotkey bindings dynamically without restarting the application.
    fn update_bindings(&self, bindings: &HotkeyBindings) -> Result<(), PlatformError>;

    /// Releases all OS hotkey registrations and stops any listener thread.
    fn shutdown(&self);
}

/// Default no-op [`GlobalHotkeyService`] used until a platform agent provides a native hook.
#[derive(Debug, Default)]
pub struct NoopHotkeyService;

impl GlobalHotkeyService for NoopHotkeyService {
    fn is_supported(&self) -> bool {
        false
    }

    fn start(&self, _event_tx: EventSender<HotkeyEvent>) -> Result<(), PlatformError> {
        Ok(())
    }

    fn update_bindings(&self, _bindings: &HotkeyBindings) -> Result<(), PlatformError> {
        Ok(())
    }

    fn shutdown(&self) {}
}
