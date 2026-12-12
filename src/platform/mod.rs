//! Desktop platform host boundary for window lifecycle and system tray integration.
//!
//! Isolates OS-specific tray and background-window mechanisms (`Shell_NotifyIconW`,
//! `NSStatusItem`, Linux `StatusNotifierItem`) behind [`DesktopWindowHost`] so the UI shell
//! and [`crate::app::AppStore`] remain decoupled from native platform crates.

use gpui_kit::{App, Window};

/// Reports whether a real OS system tray icon is registered to restore a hidden window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraySupport {
    /// Native OS system tray is active and can reopen/restore the main window on demand.
    NativeTray,
    /// UI-shell mode without a native tray runtime; hiding falls back to taskbar minimization
    /// so the user is never locked out of a windowless process.
    MinimizeFallback,
}

/// Outcome returned by [`DesktopWindowHost::hide_to_tray`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HideToTrayOutcome {
    /// Window was hidden/closed into the native system tray while the process remains alive.
    HiddenToTray,
    /// Window was minimized to the taskbar as a safe fallback until native tray attaches.
    MinimizedFallback,
}

/// Runtime boundary bridging the UI shell to platform window and tray lifecycle operations.
///
/// The desktop runtime injects a concrete implementation at startup (`AppStore::new_with_host`).
/// Once native tray integration is attached, `hide_to_tray` can close the GPUI window under
/// `QuitMode::Explicit` (releasing GPU resources while keeping voice and WS sessions alive) and
/// reopen it when the user clicks the system tray icon.
pub trait DesktopWindowHost: 'static {
    /// Returns the active tray capability level.
    fn tray_support(&self) -> TraySupport;

    /// Hides the main window into the background tray (or minimizes it when no tray is attached).
    fn hide_to_tray(&self, window: &mut Window, cx: &mut App) -> HideToTrayOutcome;

    /// Explicitly terminates the application process, bypassing window close confirmation.
    fn quit_application(&self, window: &mut Window, cx: &mut App);

    /// Synchronizes tray tooltip/menu state with local voice status when a native tray is active.
    fn sync_tray_state(&self, _in_voice: bool, _muted: bool, _deafened: bool) {}
}

/// Default Stage-1 UI-shell implementation of [`DesktopWindowHost`].
///
/// Safely minimizes the window to the taskbar on [`hide_to_tray`](Self::hide_to_tray) because
/// no native system tray icon is registered yet, and exits cleanly via [`App::quit`] on
/// [`quit_application`](Self::quit_application).
#[derive(Debug, Default)]
pub struct UiShellWindowHost;

impl DesktopWindowHost for UiShellWindowHost {
    fn tray_support(&self) -> TraySupport {
        TraySupport::MinimizeFallback
    }

    fn hide_to_tray(&self, window: &mut Window, _cx: &mut App) -> HideToTrayOutcome {
        tracing::info!(
            target: "desktop_native::platform",
            "hide-to-tray requested in UI shell mode; minimizing window to taskbar fallback"
        );
        window.minimize_window();
        HideToTrayOutcome::MinimizedFallback
    }

    fn quit_application(&self, _window: &mut Window, cx: &mut App) {
        cx.quit();
    }
}
