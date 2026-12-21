//! Win32 startup console allocation and visibility control.

use crate::windows::win32::to_wide_null;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Console::{
    AllocConsole, CONSOLE_MODE, ENABLE_VIRTUAL_TERMINAL_PROCESSING, FreeConsole, GetConsoleMode,
    GetConsoleWindow, GetStdHandle, STD_ERROR_HANDLE, STD_HANDLE, STD_INPUT_HANDLE,
    STD_OUTPUT_HANDLE, SetConsoleCP, SetConsoleMode, SetConsoleOutputCP, SetConsoleTitleW,
    SetStdHandle,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DeleteMenu, GetSystemMenu, MF_BYCOMMAND, SC_CLOSE, SW_HIDE, SW_SHOW, ShowWindow,
};
use windows::core::PCWSTR;

const UTF8_CODE_PAGE: u32 = 65001;

struct ConsoleState {
    allocated_by_app: bool,
}

static CONSOLE_STATE: Mutex<ConsoleState> = Mutex::new(ConsoleState {
    allocated_by_app: false,
});
static DESIRED_HIDE: AtomicBool = AtomicBool::new(false);

/// Records the latest requested startup console visibility synchronously on the caller thread
/// before dispatching [`sync_hide_startup_console`] to a background worker.
pub(crate) fn set_desired_hide_startup_console(hide: bool) {
    DESIRED_HIDE.store(hide, Ordering::Release);
}

/// Applies the most recently recorded startup console visibility on Windows.
///
/// Serialized by `CONSOLE_STATE` so concurrent background tasks always converge to the latest
/// value stored by [`set_desired_hide_startup_console`].
pub(crate) fn sync_hide_startup_console() {
    let mut state = CONSOLE_STATE.lock().unwrap_or_else(|e| e.into_inner());
    if DESIRED_HIDE.load(Ordering::Acquire) {
        hide_console(&mut state);
    } else {
        show_console(&mut state);
    }
}

/// Shows or hides the process console window on Windows synchronously.
pub(crate) fn apply_hide_startup_console(hide: bool) {
    set_desired_hide_startup_console(hide);
    sync_hide_startup_console();
}

fn show_console(state: &mut ConsoleState) {
    // SAFETY: Win32 console query has no preconditions.
    let existing = unsafe { GetConsoleWindow() };
    if existing.is_invalid() {
        // SAFETY: Allocates a fresh console attached to the current GUI process.
        if let Err(err) = unsafe { AllocConsole() } {
            tracing::warn!(
                target: "client_platform::windows::console",
                %err,
                "failed to allocate Windows debug console"
            );
            return;
        }
        state.allocated_by_app = true;
        configure_allocated_console();
    } else {
        // SAFETY: `existing` is a valid console HWND owned by/attached to this process.
        unsafe {
            let _ = ShowWindow(existing, SW_SHOW);
        }
    }
}

fn hide_console(state: &mut ConsoleState) {
    if state.allocated_by_app {
        // SAFETY: Clear process PEB standard handles before closing the console so concurrent
        // logger threads immediately stop writing to the handle being freed, then detach/close
        // the console previously allocated by this process.
        unsafe {
            let _ = SetStdHandle(STD_INPUT_HANDLE, HANDLE::default());
            let _ = SetStdHandle(STD_OUTPUT_HANDLE, HANDLE::default());
            let _ = SetStdHandle(STD_ERROR_HANDLE, HANDLE::default());
            let _ = FreeConsole();
        }
        state.allocated_by_app = false;
        return;
    }

    // Fallback when running under an externally attached console (e.g., dev harness).
    // SAFETY: `GetConsoleWindow` returns a null handle if no console is attached.
    let existing = unsafe { GetConsoleWindow() };
    if !existing.is_invalid() {
        // SAFETY: `existing` is a non-null HWND returned by `GetConsoleWindow`.
        unsafe {
            let _ = ShowWindow(existing, SW_HIDE);
        }
    }
}

fn configure_allocated_console() {
    let title = to_wide_null("ZephyrVox Console");
    // SAFETY: All Win32 console configuration calls operate on the freshly allocated console;
    // `title` is null-terminated UTF-16 valid for the duration of `SetConsoleTitleW`.
    unsafe {
        let _ = SetConsoleOutputCP(UTF8_CODE_PAGE);
        let _ = SetConsoleCP(UTF8_CODE_PAGE);
        let _ = SetConsoleTitleW(PCWSTR(title.as_ptr()));
    }
    enable_vt_processing(STD_OUTPUT_HANDLE);
    enable_vt_processing(STD_ERROR_HANDLE);

    // Disable the console window's Close (`X`) button on classic conhost so accidentally closing
    // the debug console does not abruptly terminate the GUI application via `CTRL_CLOSE_EVENT`.
    // SAFETY: `GetConsoleWindow` / `GetSystemMenu` / `DeleteMenu` guard against invalid handles.
    unsafe {
        let hwnd = GetConsoleWindow();
        if !hwnd.is_invalid() {
            let menu = GetSystemMenu(hwnd, false);
            if !menu.is_invalid() {
                let _ = DeleteMenu(menu, SC_CLOSE, MF_BYCOMMAND);
            }
        }
    }
}

fn enable_vt_processing(std_handle: STD_HANDLE) {
    // SAFETY: Queries and updates the console mode on a valid standard handle.
    unsafe {
        let Ok(handle) = GetStdHandle(std_handle) else {
            return;
        };
        if handle.is_invalid() {
            return;
        }
        let mut mode = CONSOLE_MODE(0);
        if GetConsoleMode(handle, &mut mode).is_ok() {
            let _ = SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
        }
    }
}
