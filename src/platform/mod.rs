//! Desktop platform host boundary for window lifecycle and system tray integration.
//!
//! Bridges GPUI window operations (`remove_window`, `minimize_window`, `App::quit`) with the
//! OS-agnostic [`client_platform::SystemTray`] capability so the UI shell and
//! [`crate::app::AppStore`] remain decoupled from native OS tray crates.

use client_platform::{SystemTray, TrayState};
use gpui_kit::{App, Window};
use std::sync::Arc;

/// Reports whether a real OS system tray icon is registered to restore a hidden window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraySupport {
    /// Native OS system tray is active and can reopen/restore the main window on demand.
    NativeTray,
    /// No native tray icon is active; hiding falls back to taskbar minimization so the user is
    /// never locked out of a windowless process.
    MinimizeFallback,
}

/// Outcome returned by [`DesktopWindowHost::hide_to_tray`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HideToTrayOutcome {
    /// Window was hidden/closed into the native system tray while the process remains alive.
    HiddenToTray,
    /// Window was minimized to the taskbar as a safe fallback until a native tray is attached.
    MinimizedFallback,
}

/// Runtime boundary bridging the UI shell to platform window and tray lifecycle operations.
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

/// Production [`DesktopWindowHost`] backed by [`client_platform::SystemTray`].
///
/// When a native OS tray backend reports `is_supported() == true`, [`hide_to_tray`](Self::hide_to_tray)
/// closes the GPUI window under `QuitMode::Explicit` (releasing GPU surfaces while keeping Tokio
/// WebSocket and UDP voice sessions resident). When using the default `NoopSystemTray`, it safely
/// minimizes the window to the taskbar instead.
pub struct PlatformWindowHost {
    tray: Arc<dyn SystemTray>,
}

impl PlatformWindowHost {
    /// Constructs a [`PlatformWindowHost`] delegating tray status and visibility to `tray`.
    pub fn new(tray: Arc<dyn SystemTray>) -> Self {
        Self { tray }
    }
}

impl DesktopWindowHost for PlatformWindowHost {
    fn tray_support(&self) -> TraySupport {
        if self.tray.is_supported() {
            TraySupport::NativeTray
        } else {
            TraySupport::MinimizeFallback
        }
    }

    fn hide_to_tray(&self, window: &mut Window, _cx: &mut App) -> HideToTrayOutcome {
        if self.tray.is_supported() {
            tracing::info!(
                target: "desktop_native::platform",
                "hiding main window into active native system tray"
            );
            window.remove_window();
            HideToTrayOutcome::HiddenToTray
        } else {
            tracing::info!(
                target: "desktop_native::platform",
                "hide-to-tray requested without native tray backend; minimizing to taskbar fallback"
            );
            window.minimize_window();
            HideToTrayOutcome::MinimizedFallback
        }
    }

    fn quit_application(&self, _window: &mut Window, cx: &mut App) {
        self.tray.shutdown();
        cx.quit();
    }

    fn sync_tray_state(&self, in_voice: bool, muted: bool, deafened: bool) {
        self.tray.update_state(&TrayState {
            connected_server: None,
            in_voice,
            muted,
            deafened,
        });
    }
}
