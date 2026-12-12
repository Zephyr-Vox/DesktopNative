//! Windows native system tray icon, tooltip, and context menu built on `Shell_NotifyIconW`.

use crate::PlatformError;
use crate::tray::{SystemTray, TrayAction, TrayState};
use crate::windows::win32::{
    MessageWindowThread, OwnedIcon, OwnedMenu, WindowMessageHandler, copy_wide_fixed,
    last_win32_error, to_wide_null,
};
use client_core::runtime::EventSender;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_BITFIELDS, BITMAPINFO, BITMAPV5HEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
    DeleteObject, HBITMAP, HGDIOBJ,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION,
    NIN_SELECT, NOTIFYICON_VERSION_4, NOTIFYICONDATAW, NOTIFYICONDATAW_0, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, GetCursorPos, HICON, ICONINFO, MF_CHECKED,
    MF_SEPARATOR, MF_STRING, MF_UNCHECKED, PostMessageW, RegisterWindowMessageW,
    SetForegroundWindow, SetMenuDefaultItem, TPM_BOTTOMALIGN, TPM_NONOTIFY, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, TrackPopupMenuEx, WM_APP, WM_CONTEXTMENU, WM_LBUTTONDBLCLK, WM_LBUTTONUP,
    WM_NULL, WM_RBUTTONUP,
};
use windows::core::{BOOL, PCWSTR};

const TRAY_ICON_UID: u32 = 1;
const WM_APP_TRAY_CALLBACK: u32 = WM_APP + 1;
const WM_APP_SYNC_STATE: u32 = WM_APP + 2;
// `shellapi.h` defines `NIN_KEYSELECT` as `NIN_SELECT | NINF_KEY` (`WM_USER + 1`).
const NIN_KEYSELECT: u32 = NIN_SELECT + 1;

const CMD_OPEN_WINDOW: usize = 1001;
const CMD_TOGGLE_MUTE: usize = 1002;
const CMD_TOGGLE_DEAFEN: usize = 1003;
const CMD_QUIT: usize = 1004;

const TRAY_ICON_SIZE: usize = 32;

/// Visual badge state reflected on the Windows tray icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrayBadgeKind {
    Idle,
    InVoiceLive,
    Muted,
    Deafened,
}

impl TrayBadgeKind {
    fn from_state(state: &TrayState) -> Self {
        if state.deafened {
            Self::Deafened
        } else if state.muted {
            Self::Muted
        } else if state.in_voice {
            Self::InVoiceLive
        } else {
            Self::Idle
        }
    }
}

/// Windows [`SystemTray`] implementation using `Shell_NotifyIconW`, dynamic ARGB badge icons,
/// `TaskbarCreated` Explorer-restart recovery, and a Win32 popup context menu.
#[derive(Debug)]
pub struct WindowsSystemTray {
    latest_state: Arc<Mutex<TrayState>>,
    window: Mutex<Option<MessageWindowThread>>,
    supported: AtomicBool,
}

impl Default for WindowsSystemTray {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowsSystemTray {
    /// Creates an inactive [`WindowsSystemTray`].
    pub fn new() -> Self {
        Self {
            latest_state: Arc::new(Mutex::new(TrayState::default())),
            window: Mutex::new(None),
            supported: AtomicBool::new(true),
        }
    }
}

impl Drop for WindowsSystemTray {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl SystemTray for WindowsSystemTray {
    fn is_supported(&self) -> bool {
        self.supported.load(Ordering::Acquire)
    }

    fn start(&self, action_tx: EventSender<TrayAction>) -> Result<(), PlatformError> {
        self.shutdown();

        let shared_state = Arc::clone(&self.latest_state);
        match MessageWindowThread::spawn("zv-win-tray", "Tray", move || TrayWindowHandler {
            action_tx,
            shared_state,
            taskbar_created_msg: 0,
            icon_registered: false,
            version_v4: true,
            current_badge: None,
            current_icon: None,
            menu_open: false,
        }) {
            Ok(thread) => {
                let mut guard = self.window.lock().unwrap_or_else(|e| e.into_inner());
                *guard = Some(thread);
                self.supported.store(true, Ordering::Release);
                tracing::debug!(target: "client_platform::windows::tray", "Windows system tray started");
                Ok(())
            }
            Err(err) => {
                // Disable `is_supported()` when Shell tray registration fails (e.g. headless or
                // Explorer-less sessions) so the window host falls back to taskbar minimization.
                self.supported.store(false, Ordering::Release);
                Err(err)
            }
        }
    }

    fn update_state(&self, state: &TrayState) {
        {
            let mut guard = self.latest_state.lock().unwrap_or_else(|e| e.into_inner());
            *guard = state.clone();
        }
        let guard = self.window.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(window) = guard.as_ref() {
            window.post_message(WM_APP_SYNC_STATE, WPARAM(0), LPARAM(0));
        }
    }

    fn shutdown(&self) {
        let existing = self.window.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(window) = existing {
            tracing::debug!(target: "client_platform::windows::tray", "shutting down Windows system tray");
            window.shutdown();
        }
    }
}

// Per-window state owned exclusively by the `zv-win-tray` thread.
struct TrayWindowHandler {
    action_tx: EventSender<TrayAction>,
    shared_state: Arc<Mutex<TrayState>>,
    taskbar_created_msg: u32,
    icon_registered: bool,
    version_v4: bool,
    current_badge: Option<TrayBadgeKind>,
    current_icon: Option<OwnedIcon>,
    menu_open: bool,
}

impl TrayWindowHandler {
    fn snapshot_state(&self) -> TrayState {
        self.shared_state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    // Ensures `current_icon` matches `badge` and returns the raw `HICON`.
    fn ensure_icon(&mut self, badge: TrayBadgeKind) -> Result<HICON, PlatformError> {
        if self.current_badge == Some(badge)
            && let Some(icon) = self.current_icon.as_ref()
        {
            return Ok(icon.0);
        }

        let new_icon = create_tray_icon(badge)?;
        let hicon = new_icon.0;
        self.current_icon = Some(new_icon);
        self.current_badge = Some(badge);
        Ok(hicon)
    }

    // Builds a `NOTIFYICONDATAW` structure populated with the current tooltip and optional icon.
    fn build_notify_data(hwnd: HWND, state: &TrayState, hicon: Option<HICON>) -> NOTIFYICONDATAW {
        let mut flags = NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
        if hicon.is_some() {
            flags |= NIF_ICON;
        }
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_UID,
            uFlags: flags,
            uCallbackMessage: WM_APP_TRAY_CALLBACK,
            hIcon: hicon.unwrap_or_default(),
            Anonymous: NOTIFYICONDATAW_0 {
                uVersion: NOTIFYICON_VERSION_4,
            },
            ..Default::default()
        };
        let tip = format_tray_tooltip(state);
        copy_wide_fixed(&tip, &mut data.szTip);
        data
    }

    // Registers the tray icon in the notification area and selects `NOTIFYICON_VERSION_4`.
    fn register_icon(&mut self, hwnd: HWND) -> Result<(), PlatformError> {
        let state = self.snapshot_state();
        let badge = TrayBadgeKind::from_state(&state);
        let hicon = self.ensure_icon(badge)?;
        let data = Self::build_notify_data(hwnd, &state, Some(hicon));

        // SAFETY: `data` has `cbSize` set and `hwnd` is a live window owned by this thread.
        if !unsafe { Shell_NotifyIconW(NIM_ADD, &data) }.as_bool() {
            return Err(last_win32_error("Shell_NotifyIconW(NIM_ADD)"));
        }
        // SAFETY: Sets `NOTIFYICON_VERSION_4` so `NIN_SELECT` and `WM_CONTEXTMENU` arrive cleanly.
        self.version_v4 = unsafe { Shell_NotifyIconW(NIM_SETVERSION, &data) }.as_bool();
        self.icon_registered = true;
        tracing::debug!(
            target: "client_platform::windows::tray",
            hwnd = ?hwnd.0,
            version_v4 = self.version_v4,
            "registered Windows tray icon"
        );
        Ok(())
    }

    // Updates the registered tray icon tooltip and status badge image.
    fn sync_icon(&mut self, hwnd: HWND) {
        if !self.icon_registered {
            let _ = self.register_icon(hwnd);
            return;
        }

        let state = self.snapshot_state();
        let badge = TrayBadgeKind::from_state(&state);
        let hicon = if self.current_badge != Some(badge) {
            self.ensure_icon(badge).ok()
        } else {
            None
        };
        let data = Self::build_notify_data(hwnd, &state, hicon);
        // SAFETY: `data` modifies the existing icon identified by `(hwnd, TRAY_ICON_UID)`.
        if !unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) }.as_bool() {
            self.icon_registered = false;
            let _ = self.register_icon(hwnd);
        }
    }

    // Removes the tray icon cleanly from the Windows notification area.
    fn delete_icon(&mut self, hwnd: HWND) {
        if !self.icon_registered {
            return;
        }
        let data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_UID,
            ..Default::default()
        };
        // SAFETY: Deletes the icon previously registered for `(hwnd, TRAY_ICON_UID)`.
        let removed = unsafe { Shell_NotifyIconW(NIM_DELETE, &data) }.as_bool();
        tracing::debug!(
            target: "client_platform::windows::tray",
            hwnd = ?hwnd.0,
            removed,
            "deleted Windows tray icon"
        );
        self.icon_registered = false;
    }

    // Displays the localized Win32 context menu at the cursor and emits the selected action.
    fn show_context_menu(&mut self, hwnd: HWND) {
        if self.menu_open {
            return;
        }
        self.menu_open = true;

        let state = self.snapshot_state();
        let menu_result = (|| -> Result<Option<TrayAction>, PlatformError> {
            // SAFETY: Creates a temporary popup menu owned and freed by `OwnedMenu`.
            let hmenu = OwnedMenu(
                unsafe { CreatePopupMenu() }
                    .map_err(|err| PlatformError::Native(format!("CreatePopupMenu: {err}")))?,
            );

            let open_w = to_wide_null(&state.labels.open_window);
            let mute_w = to_wide_null(&state.labels.mute_mic);
            let deafen_w = to_wide_null(&state.labels.deafen_speaker);
            let quit_w = to_wide_null(&state.labels.quit);

            let mute_flags = MF_STRING
                | if state.muted {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                };
            let deafen_flags = MF_STRING
                | if state.deafened {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                };

            // SAFETY: All `PCWSTR` pointers remain valid throughout `AppendMenuW` calls.
            unsafe {
                AppendMenuW(hmenu.0, MF_STRING, CMD_OPEN_WINDOW, PCWSTR(open_w.as_ptr()))
                    .map_err(|err| PlatformError::Native(format!("AppendMenuW(open): {err}")))?;
                let _ = SetMenuDefaultItem(hmenu.0, CMD_OPEN_WINDOW as u32, 0);
                AppendMenuW(hmenu.0, MF_SEPARATOR, 0, PCWSTR::null())
                    .map_err(|err| PlatformError::Native(format!("AppendMenuW(sep1): {err}")))?;
                AppendMenuW(
                    hmenu.0,
                    mute_flags,
                    CMD_TOGGLE_MUTE,
                    PCWSTR(mute_w.as_ptr()),
                )
                .map_err(|err| PlatformError::Native(format!("AppendMenuW(mute): {err}")))?;
                AppendMenuW(
                    hmenu.0,
                    deafen_flags,
                    CMD_TOGGLE_DEAFEN,
                    PCWSTR(deafen_w.as_ptr()),
                )
                .map_err(|err| PlatformError::Native(format!("AppendMenuW(deafen): {err}")))?;
                AppendMenuW(hmenu.0, MF_SEPARATOR, 0, PCWSTR::null())
                    .map_err(|err| PlatformError::Native(format!("AppendMenuW(sep2): {err}")))?;
                AppendMenuW(hmenu.0, MF_STRING, CMD_QUIT, PCWSTR(quit_w.as_ptr()))
                    .map_err(|err| PlatformError::Native(format!("AppendMenuW(quit): {err}")))?;
            }

            let mut pt = POINT::default();
            // SAFETY: Queries cursor coordinates into stack-allocated `POINT`.
            unsafe { GetCursorPos(&mut pt) }
                .map_err(|err| PlatformError::Native(format!("GetCursorPos: {err}")))?;

            // Bring the hidden tray window to foreground before `TrackPopupMenuEx` and post
            // `WM_NULL` afterward so clicking outside always dismisses the popup cleanly.
            // SAFETY: `hwnd` is a valid top-level window on this thread.
            let selected = unsafe {
                let _ = SetForegroundWindow(hwnd);
                let cmd = TrackPopupMenuEx(
                    hmenu.0,
                    (TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_RETURNCMD | TPM_NONOTIFY).0,
                    pt.x,
                    pt.y,
                    hwnd,
                    None,
                );
                let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
                cmd.0 as usize
            };

            let action = match selected {
                CMD_OPEN_WINDOW => Some(TrayAction::RestoreWindow),
                CMD_TOGGLE_MUTE => Some(TrayAction::ToggleMute),
                CMD_TOGGLE_DEAFEN => Some(TrayAction::ToggleDeafen),
                CMD_QUIT => Some(TrayAction::QuitApplication),
                _ => None,
            };
            Ok(action)
        })();

        self.menu_open = false;
        match menu_result {
            Ok(Some(action)) => {
                let _ = self.action_tx.send(action);
            }
            Ok(None) => {}
            Err(err) => {
                tracing::warn!(target: "client_platform::windows::tray", %err, "tray context menu failed");
            }
        }
    }
}

impl WindowMessageHandler for TrayWindowHandler {
    fn on_created(&mut self, hwnd: HWND) -> Result<(), PlatformError> {
        let taskbar_msg = to_wide_null("TaskbarCreated");
        // SAFETY: `taskbar_msg` is a null-terminated UTF-16 string.
        self.taskbar_created_msg = unsafe { RegisterWindowMessageW(PCWSTR(taskbar_msg.as_ptr())) };
        self.register_icon(hwnd)
    }

    fn on_message(
        &mut self,
        hwnd: HWND,
        msg: u32,
        _wparam: WPARAM,
        lparam: LPARAM,
    ) -> Option<LRESULT> {
        if self.taskbar_created_msg != 0 && msg == self.taskbar_created_msg {
            self.icon_registered = false;
            if let Err(err) = self.register_icon(hwnd) {
                tracing::warn!(
                    target: "client_platform::windows::tray",
                    %err,
                    "failed to re-register tray icon after Explorer restart"
                );
            }
            return Some(LRESULT(0));
        }

        match msg {
            WM_APP_SYNC_STATE => {
                self.sync_icon(hwnd);
                Some(LRESULT(0))
            }
            WM_APP_TRAY_CALLBACK => {
                let event = (lparam.0 as u32) & 0xFFFF;
                match (self.version_v4, event) {
                    (true, NIN_SELECT | NIN_KEYSELECT) => {
                        let _ = self.action_tx.send(TrayAction::RestoreWindow);
                    }
                    (true, WM_CONTEXTMENU) => {
                        self.show_context_menu(hwnd);
                    }
                    (false, WM_LBUTTONUP | WM_LBUTTONDBLCLK) => {
                        let _ = self.action_tx.send(TrayAction::RestoreWindow);
                    }
                    (false, WM_RBUTTONUP) => {
                        self.show_context_menu(hwnd);
                    }
                    _ => {}
                }
                Some(LRESULT(0))
            }
            _ => None,
        }
    }

    fn on_destroy(&mut self, hwnd: HWND) {
        self.delete_icon(hwnd);
        self.current_icon = None;
        self.current_badge = None;
    }
}

// Formats the tray tooltip string concisely while preserving server name and localized voice status.
fn format_tray_tooltip(state: &TrayState) -> String {
    let mut base = match state
        .connected_server
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
    {
        Some(server) => format!("ZephyrVox — {server}"),
        None => "ZephyrVox".to_string(),
    };

    let status = if state.deafened {
        Some(state.labels.deafened.as_str())
    } else if state.muted {
        Some(state.labels.muted.as_str())
    } else if state.in_voice {
        Some(state.labels.in_voice.as_str())
    } else {
        None
    };

    if let Some(status) = status
        && !status.trim().is_empty()
    {
        base.push_str(&format!(" ({status})"));
    }
    base
}

// RAII guard deleting a temporary GDI `HBITMAP` after `CreateIconIndirect` copies its pixels.
struct OwnedBitmap(HBITMAP);

impl Drop for OwnedBitmap {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is an exclusively owned temporary GDI bitmap not selected into a DC.
            let _ = unsafe { DeleteObject(HGDIOBJ(self.0.0)) };
        }
    }
}

// Renders a 32x32 BGRA premultiplied-alpha badge pixel buffer (`Z` monogram + status dot).
fn render_tray_icon_pixels(badge: TrayBadgeKind) -> Vec<u8> {
    let size = TRAY_ICON_SIZE;
    let mut pixels = vec![0_u8; size * size * 4];

    // Base rounded-square badge geometry in pixel coordinates.
    let center = (size as f32 - 1.0) * 0.5;
    let half = 13.5_f32;
    let radius = 6.0_f32;

    for y in 0..size {
        for x in 0..size {
            let px = x as f32;
            let py = y as f32;

            // Signed distance to rounded rectangle for smooth anti-aliased edges.
            let qx = (px - center).abs() - (half - radius);
            let qy = (py - center).abs() - (half - radius);
            let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
            let inside = qx.max(qy).min(0.0);
            let sdf = outside + inside - radius;
            let bg_alpha = (0.5 - sdf).clamp(0.0, 1.0);

            if bg_alpha <= 0.001 {
                continue;
            }

            // Brand indigo-blue background (`#3B5BDB`) with subtle vertical gradient.
            let grad = py / (size as f32 - 1.0);
            let mut r = 74.0 - 18.0 * grad;
            let mut g = 104.0 - 22.0 * grad;
            let mut b = 242.0 - 24.0 * grad;
            let mut a = bg_alpha;

            // Crisp geometric "Z" glyph inside `9..=22` bounds.
            let in_top_bar = (8.5..=22.5).contains(&px) && (8.5..=11.5).contains(&py);
            let in_bottom_bar = (8.5..=22.5).contains(&px) && (20.5..=23.5).contains(&py);
            let diag_x = 22.0 - ((py - 10.0) / 12.0) * 13.0;
            let in_diag = (10.0..=22.0).contains(&py) && (px - diag_x).abs() <= 1.7;
            if in_top_bar || in_bottom_bar || in_diag {
                r = 248.0;
                g = 250.0;
                b = 252.0;
            }

            // Optional bottom-right status indicator dot with dark cutout ring.
            if let Some((dot_r, dot_g, dot_b)) = match badge {
                TrayBadgeKind::Idle => None,
                TrayBadgeKind::InVoiceLive => Some((34.0_f32, 197.0_f32, 94.0_f32)),
                TrayBadgeKind::Muted => Some((245.0_f32, 158.0_f32, 11.0_f32)),
                TrayBadgeKind::Deafened => Some((239.0_f32, 68.0_f32, 68.0_f32)),
            } {
                let dx = px - 25.0;
                let dy = py - 25.0;
                let dist = (dx * dx + dy * dy).sqrt();
                if dist <= 6.2 {
                    if dist <= 4.3 {
                        let edge = (4.8 - dist).clamp(0.0, 1.0);
                        r = dot_r;
                        g = dot_g;
                        b = dot_b;
                        a = a.max(edge);
                    } else {
                        // Dark ring separating the status dot from the badge body.
                        r = 24.0;
                        g = 24.0;
                        b = 32.0;
                        a = a.max((6.2 - dist).clamp(0.0, 1.0));
                    }
                }
            }

            // Win32 32bpp alpha icons expect premultiplied BGRA byte order.
            let idx = (y * size + x) * 4;
            pixels[idx] = (b * a).round().clamp(0.0, 255.0) as u8;
            pixels[idx + 1] = (g * a).round().clamp(0.0, 255.0) as u8;
            pixels[idx + 2] = (r * a).round().clamp(0.0, 255.0) as u8;
            pixels[idx + 3] = (a * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }

    pixels
}

// Converts the rendered 32x32 BGRA pixel buffer into an `OwnedIcon` via `CreateIconIndirect`.
fn create_tray_icon(badge: TrayBadgeKind) -> Result<OwnedIcon, PlatformError> {
    let pixels = render_tray_icon_pixels(badge);
    let size = TRAY_ICON_SIZE as i32;

    let header = BITMAPV5HEADER {
        bV5Size: size_of::<BITMAPV5HEADER>() as u32,
        bV5Width: size,
        bV5Height: -size, // Negative height denotes top-down DIB orientation.
        bV5Planes: 1,
        bV5BitCount: 32,
        bV5Compression: BI_BITFIELDS,
        bV5RedMask: 0x00FF_0000,
        bV5GreenMask: 0x0000_FF00,
        bV5BlueMask: 0x0000_00FF,
        bV5AlphaMask: 0xFF00_0000,
        bV5CSType: 0x7352_4742, // LCS_sRGB
        ..Default::default()
    };

    let mut bits_ptr: *mut c_void = null_mut();
    // SAFETY: `header` is a valid `BITMAPV5HEADER` (`BITMAPINFO` prefix) and `bits_ptr` receives the DIB pixel buffer.
    let color_bmp = OwnedBitmap(
        unsafe {
            CreateDIBSection(
                None,
                (&header as *const BITMAPV5HEADER).cast::<BITMAPINFO>(),
                DIB_RGB_COLORS,
                &mut bits_ptr,
                None,
                0,
            )
        }
        .map_err(|err| PlatformError::Native(format!("CreateDIBSection: {err}")))?,
    );

    if bits_ptr.is_null() {
        return Err(PlatformError::Native(
            "CreateDIBSection returned null pixel pointer".to_string(),
        ));
    }

    // SAFETY: `CreateDIBSection` allocated `size * size * 4` writable bytes at `bits_ptr`.
    unsafe {
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits_ptr.cast::<u8>(), pixels.len());
    }

    // All-zero 1bpp AND mask instructs Windows to composite using the color bitmap alpha channel.
    let mask_bytes = [0_u8; (TRAY_ICON_SIZE * TRAY_ICON_SIZE) / 8];
    // SAFETY: `mask_bytes` has exact 1bpp size `(32 * 32) / 8 = 128` bytes.
    let mask_bmp =
        OwnedBitmap(unsafe { CreateBitmap(size, size, 1, 1, Some(mask_bytes.as_ptr().cast())) });
    if mask_bmp.0.is_invalid() {
        return Err(last_win32_error("CreateBitmap"));
    }

    let info = ICONINFO {
        fIcon: BOOL(1),
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask_bmp.0,
        hbmColor: color_bmp.0,
    };
    // SAFETY: `info` points to valid mask/color bitmaps; `CreateIconIndirect` copies them so `OwnedBitmap` drops safely afterward.
    let hicon = unsafe { CreateIconIndirect(&info) }
        .map_err(|err| PlatformError::Native(format!("CreateIconIndirect: {err}")))?;
    Ok(OwnedIcon(hicon))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tray::TrayLabels;
    use client_core::runtime::event_channel;

    #[test]
    fn tray_tooltip_formats_server_and_voice_status_states() {
        let mut state = TrayState::default();
        assert_eq!(format_tray_tooltip(&state), "ZephyrVox");

        state.connected_server = Some("Lab Server".to_string());
        state.in_voice = true;
        assert_eq!(
            format_tray_tooltip(&state),
            "ZephyrVox — Lab Server (In Voice)"
        );

        state.muted = true;
        state.labels.muted = "已闭麦".to_string();
        assert_eq!(
            format_tray_tooltip(&state),
            "ZephyrVox — Lab Server (已闭麦)"
        );

        state.deafened = true;
        state.labels.deafened = "已闭耳".to_string();
        assert_eq!(
            format_tray_tooltip(&state),
            "ZephyrVox — Lab Server (已闭耳)"
        );
    }

    #[test]
    fn tray_badge_icon_renders_distinct_status_pixels_and_builds_win32_hicon() {
        let idle = render_tray_icon_pixels(TrayBadgeKind::Idle);
        let live = render_tray_icon_pixels(TrayBadgeKind::InVoiceLive);
        let muted = render_tray_icon_pixels(TrayBadgeKind::Muted);
        let deafened = render_tray_icon_pixels(TrayBadgeKind::Deafened);

        assert_eq!(idle.len(), TRAY_ICON_SIZE * TRAY_ICON_SIZE * 4);
        assert_ne!(idle, live);
        assert_ne!(live, muted);
        assert_ne!(muted, deafened);

        // Verify actual GDI `HICON` creation and RAII cleanup on Windows.
        for badge in [
            TrayBadgeKind::Idle,
            TrayBadgeKind::InVoiceLive,
            TrayBadgeKind::Muted,
            TrayBadgeKind::Deafened,
        ] {
            let icon = create_tray_icon(badge).expect("create Win32 HICON");
            assert!(!icon.0.is_invalid());
        }
    }

    #[test]
    fn tray_handler_dispatches_restore_actions_from_callback_messages() {
        let (tx, mut rx) = event_channel();
        let mut handler = TrayWindowHandler {
            action_tx: tx,
            shared_state: Arc::new(Mutex::new(TrayState::default())),
            taskbar_created_msg: 0,
            icon_registered: false,
            version_v4: true,
            current_badge: None,
            current_icon: None,
            menu_open: false,
        };

        assert!(
            handler
                .on_message(
                    HWND::default(),
                    WM_APP_TRAY_CALLBACK,
                    WPARAM(0),
                    LPARAM(NIN_SELECT as isize)
                )
                .is_some()
        );
        assert!(
            handler
                .on_message(
                    HWND::default(),
                    WM_APP_TRAY_CALLBACK,
                    WPARAM(0),
                    LPARAM(NIN_KEYSELECT as isize)
                )
                .is_some()
        );

        assert_eq!(rx.try_recv(), Some(TrayAction::RestoreWindow));
        assert_eq!(rx.try_recv(), Some(TrayAction::RestoreWindow));
        assert_eq!(rx.try_recv(), None);

        // Legacy notification version fallback still restores on left click / double click.
        handler.version_v4 = false;
        assert!(
            handler
                .on_message(
                    HWND::default(),
                    WM_APP_TRAY_CALLBACK,
                    WPARAM(0),
                    LPARAM(WM_LBUTTONUP as isize)
                )
                .is_some()
        );
        assert_eq!(rx.try_recv(), Some(TrayAction::RestoreWindow));
    }

    #[test]
    fn windows_system_tray_handles_registration_or_headless_fallback_cleanly() {
        let tray = WindowsSystemTray::new();
        assert!(tray.is_supported());

        let (tx, _rx) = event_channel();
        match tray.start(tx) {
            Ok(()) => {
                assert!(tray.is_supported());
                tray.update_state(&TrayState {
                    connected_server: Some("Test Guild".to_string()),
                    in_voice: true,
                    muted: false,
                    deafened: false,
                    labels: TrayLabels::default(),
                });
                tray.update_state(&TrayState {
                    connected_server: Some("Test Guild".to_string()),
                    in_voice: true,
                    muted: true,
                    deafened: true,
                    labels: TrayLabels::default(),
                });
            }
            Err(_) => {
                // Restricted/headless desktops without `Shell_TrayWnd` mark tray unavailable so
                // the window host falls back safely to taskbar minimization.
                assert!(!tray.is_supported());
            }
        }
        tray.shutdown();
        tray.shutdown();
    }
}
