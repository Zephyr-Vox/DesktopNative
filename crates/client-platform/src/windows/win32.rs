//! Shared Win32 primitives, RAII handle guards, and reusable hidden message-window host.

use crate::PlatformError;
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;
use std::sync::atomic::{AtomicIsize, AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WIN32_ERROR, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow,
    DispatchMessageW, GWLP_USERDATA, GetMessageW, GetWindowLongPtrW, HHOOK, HICON, HMENU, MSG,
    PostMessageW, PostQuitMessage, RegisterClassExW, SetWindowLongPtrW, TranslateMessage,
    UnhookWindowsHookEx, UnregisterClassW, WM_CLOSE, WM_DESTROY, WM_NCCREATE, WM_NCDESTROY,
    WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_OVERLAPPED,
};
use windows::core::PCWSTR;

static NEXT_WINDOW_CLASS_SEQ: AtomicU64 = AtomicU64::new(1);

// Converts a Rust UTF-8 string into a null-terminated UTF-16 buffer for Win32 `W` APIs.
pub(crate) fn to_wide_null(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

// Copies `text` into a fixed-size UTF-16 buffer with null termination, preserving surrogate pairs.
pub(crate) fn copy_wide_fixed<const N: usize>(text: &str, dest: &mut [u16; N]) {
    dest.fill(0);
    if N <= 1 {
        return;
    }

    let limit = N - 1;
    let mut written = 0;
    for ch in text.chars() {
        let mut units = [0_u16; 2];
        let encoded = ch.encode_utf16(&mut units);
        if written + encoded.len() > limit {
            break;
        }
        dest[written..written + encoded.len()].copy_from_slice(encoded);
        written += encoded.len();
    }
    dest[written] = 0;
}

// Formats the active thread's Win32 error code into `PlatformError::Native`.
pub(crate) fn last_win32_error(context: &str) -> PlatformError {
    PlatformError::Native(format!(
        "{context}: {}",
        windows::core::Error::from_thread()
    ))
}

// Formats an explicit `WIN32_ERROR` code into `PlatformError::Native`.
pub(crate) fn win32_error(code: WIN32_ERROR, context: &str) -> PlatformError {
    PlatformError::Native(format!("{context}: Win32 error {}", code.0))
}

// Returns the current executable module handle cast to `HINSTANCE`.
pub(crate) fn current_hinstance() -> Result<HINSTANCE, PlatformError> {
    // SAFETY: Passing `None` queries the process's own executable module handle without borrowing strings.
    let module = unsafe { GetModuleHandleW(None) }
        .map_err(|err| PlatformError::Native(format!("GetModuleHandleW: {err}")))?;
    Ok(HINSTANCE::from(module))
}

// RAII guard owning an `HICON` handle and destroying it on drop.
pub(crate) struct OwnedIcon(pub(crate) HICON);

impl Drop for OwnedIcon {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is an exclusively owned `HICON` created via `CreateIconIndirect` or `CopyIcon`.
            let _ = unsafe { DestroyIcon(self.0) };
        }
    }
}

// RAII guard owning a Win32 popup `HMENU` handle and destroying it on drop.
pub(crate) struct OwnedMenu(pub(crate) HMENU);

impl Drop for OwnedMenu {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is a valid popup menu handle not attached to any persistent window menu bar.
            let _ = unsafe { DestroyMenu(self.0) };
        }
    }
}

// RAII guard owning a Win32 `HHOOK` handle and unhooking it on drop.
pub(crate) struct OwnedHook(pub(crate) HHOOK);

impl Drop for OwnedHook {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is an active hook installed on the owning hook thread.
            let _ = unsafe { UnhookWindowsHookEx(self.0) };
        }
    }
}

// Callback contract implemented by Win32 services that run inside a hidden top-level message window.
pub(crate) trait WindowMessageHandler: 'static {
    // Initializes Win32 resources bound to `hwnd` before entering the message pump.
    fn on_created(&mut self, hwnd: HWND) -> Result<(), PlatformError>;

    // Processes an incoming Win32 message; returns `Some(lresult)` when handled instead of `DefWindowProcW`.
    fn on_message(
        &mut self,
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> Option<LRESULT>;

    // Releases Win32 resources bound to `hwnd` during `WM_DESTROY`.
    fn on_destroy(&mut self, hwnd: HWND);
}

// Dedicated background thread hosting a hidden top-level Win32 window so OS broadcasts
// (`WM_POWERBROADCAST`, `TaskbarCreated`) and shell callbacks arrive without blocking GPUI.
#[derive(Debug)]
pub(crate) struct MessageWindowThread {
    hwnd: AtomicIsize,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl MessageWindowThread {
    // Spawns `thread_name`, registers a unique window class prefixed by `class_prefix`, creates
    // the hidden top-level window, and waits synchronously for `on_created` completion.
    pub(crate) fn spawn<H: WindowMessageHandler>(
        thread_name: &'static str,
        class_prefix: &'static str,
        make_handler: impl FnOnce() -> H + Send + 'static,
    ) -> Result<Self, PlatformError> {
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<isize, PlatformError>>(1);
        let seq = NEXT_WINDOW_CLASS_SEQ.fetch_add(1, Ordering::Relaxed);
        let class_name = format!("ZephyrVox.{class_prefix}.{seq}");

        let join = thread::Builder::new()
            .name(thread_name.to_string())
            .spawn(move || run_window_thread(class_name, make_handler, ready_tx))
            .map_err(|err| {
                PlatformError::Native(format!("spawn message window thread {thread_name}: {err}"))
            })?;

        match ready_rx.recv() {
            Ok(Ok(hwnd_raw)) => Ok(Self {
                hwnd: AtomicIsize::new(hwnd_raw),
                join: Mutex::new(Some(join)),
            }),
            Ok(Err(err)) => {
                let _ = join.join();
                Err(err)
            }
            Err(_) => {
                let _ = join.join();
                Err(PlatformError::Native(format!(
                    "message window thread {thread_name} exited before initialization"
                )))
            }
        }
    }

    // Posts a message asynchronously to the managed hidden window if it is still alive.
    pub(crate) fn post_message(&self, msg: u32, wparam: WPARAM, lparam: LPARAM) {
        let raw = self.hwnd.load(Ordering::Acquire);
        if raw == 0 {
            return;
        }
        let hwnd = HWND(raw as *mut c_void);
        // SAFETY: `hwnd` remains valid until `WM_CLOSE` tears down the worker thread in `shutdown`.
        let _ = unsafe { PostMessageW(Some(hwnd), msg, wparam, lparam) };
    }

    // Closes the hidden window cleanly and joins its message pump thread (idempotent).
    pub(crate) fn shutdown(&self) {
        let raw = self.hwnd.swap(0, Ordering::AcqRel);
        if raw != 0 {
            let hwnd = HWND(raw as *mut c_void);
            // SAFETY: Posting `WM_CLOSE` causes `DefWindowProcW` to destroy the window on its owning thread.
            let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }

        let handle = self.join.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(handle) = handle
            && handle.thread().id() != thread::current().id()
        {
            let _ = handle.join();
        }
    }
}

impl Drop for MessageWindowThread {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// Worker thread entry point registering the window class, creating the hidden window, and pumping messages.
fn run_window_thread<H: WindowMessageHandler>(
    class_name: String,
    make_handler: impl FnOnce() -> H,
    ready_tx: mpsc::SyncSender<Result<isize, PlatformError>>,
) {
    let handler = make_handler();
    let hinstance = match current_hinstance() {
        Ok(inst) => inst,
        Err(err) => {
            let _ = ready_tx.send(Err(err));
            return;
        }
    };

    let class_wide = to_wide_null(&class_name);
    let title_wide = to_wide_null("ZephyrVoxHiddenHost");
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(window_proc::<H>),
        hInstance: hinstance,
        lpszClassName: PCWSTR(class_wide.as_ptr()),
        ..Default::default()
    };

    // SAFETY: `class_wide` stays alive for the duration of `RegisterClassExW` and `window_proc` is `extern "system"`.
    let atom = unsafe { RegisterClassExW(&wc) };
    if atom == 0 {
        let _ = ready_tx.send(Err(last_win32_error("RegisterClassExW")));
        return;
    }

    let boxed_handler = Box::new(handler);
    let handler_ptr = Box::into_raw(boxed_handler);

    // Create a hidden top-level tool window (not `HWND_MESSAGE`) so OS broadcasts such as
    // `TaskbarCreated` and `WM_POWERBROADCAST` are delivered reliably.
    // SAFETY: `class_wide` and `title_wide` are null-terminated UTF-16 slices; `handler_ptr` is reclaimed on `WM_NCDESTROY` or below on error.
    let hwnd = match unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            PCWSTR(class_wide.as_ptr()),
            PCWSTR(title_wide.as_ptr()),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinstance),
            Some(handler_ptr as *const c_void),
        )
    } {
        Ok(hwnd) => hwnd,
        Err(err) => {
            // SAFETY: `CreateWindowExW` failed; reclaim `handler_ptr` if `WM_NCCREATE` never stored/freed it.
            let _ = unsafe { Box::from_raw(handler_ptr) };
            // SAFETY: `class_wide` was registered above with `hinstance`.
            let _ = unsafe { UnregisterClassW(PCWSTR(class_wide.as_ptr()), Some(hinstance)) };
            let _ = ready_tx.send(Err(PlatformError::Native(format!(
                "CreateWindowExW: {err}"
            ))));
            return;
        }
    };

    // Invoke `on_created` directly on the window thread before signaling readiness to the caller.
    // SAFETY: `hwnd` was just created on this thread and `GWLP_USERDATA` points to `H` until `WM_NCDESTROY`.
    let init_res = unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut H;
        if ptr.is_null() {
            Err(PlatformError::Native(
                "missing GWLP_USERDATA handler pointer".to_string(),
            ))
        } else {
            (*ptr).on_created(hwnd)
        }
    };

    if let Err(err) = init_res {
        // SAFETY: `hwnd` was created on this thread; destroying it drives `WM_DESTROY` and `WM_NCDESTROY`.
        let _ = unsafe { DestroyWindow(hwnd) };
        let _ = ready_tx.send(Err(err));
    } else {
        let _ = ready_tx.send(Ok(hwnd.0 as isize));

        // Pump thread messages until `WM_DESTROY` posts `WM_QUIT`.
        let mut msg = MSG::default();
        loop {
            // SAFETY: `&mut msg` is valid writable memory on the window thread.
            let status = unsafe { GetMessageW(&mut msg, None, 0, 0) };
            if status.0 <= 0 {
                break;
            }
            // SAFETY: `msg` was returned by `GetMessageW` for this thread.
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    // SAFETY: The window has been destroyed and `class_wide` was registered with `hinstance`.
    let _ = unsafe { UnregisterClassW(PCWSTR(class_wide.as_ptr()), Some(hinstance)) };
}

// Win32 window procedure bridging `GWLP_USERDATA` state to `WindowMessageHandler`.
unsafe extern "system" fn window_proc<H: WindowMessageHandler>(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        if msg == WM_NCCREATE {
            let cs = lparam.0 as *const CREATESTRUCTW;
            if !cs.is_null() {
                // SAFETY: `lparam` points to a valid `CREATESTRUCTW` during `WM_NCCREATE`, whose `lpCreateParams` is `Box<H>`.
                let ptr = unsafe { (*cs).lpCreateParams as isize };
                // SAFETY: Stores the handler pointer in `GWLP_USERDATA` for subsequent messages on `hwnd`.
                unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr) };
            }
            // SAFETY: Delegate standard non-client creation to `DefWindowProcW`.
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }

        // SAFETY: Reads the handler pointer stored during `WM_NCCREATE` (zero once cleared on `WM_NCDESTROY`).
        let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut H };
        if ptr.is_null() {
            // SAFETY: No handler attached yet or already destroyed.
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }

        if msg == WM_NCDESTROY {
            // SAFETY: Clear `GWLP_USERDATA` first, then reclaim the exclusively owned `Box<H>`.
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
            }
            // SAFETY: Forward final non-client teardown to `DefWindowProcW`.
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }

        // SAFETY: `ptr` remains exclusively owned by this window thread until `WM_NCDESTROY`.
        let handler = unsafe { &mut *ptr };
        if msg == WM_DESTROY {
            tracing::debug!(
                target: "client_platform::windows",
                hwnd = ?hwnd.0,
                "hidden message window received WM_DESTROY"
            );
            handler.on_destroy(hwnd);
            // SAFETY: Terminate the thread's `GetMessageW` loop once the hidden host window closes.
            unsafe { PostQuitMessage(0) };
            return LRESULT(0);
        }

        if let Some(result) = handler.on_message(hwnd, msg, wparam, lparam) {
            return result;
        }

        // SAFETY: Forward unhandled messages to `DefWindowProcW`.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }));

    outcome.unwrap_or_else(|_| {
        tracing::error!(
            target: "client_platform::windows",
            msg,
            "panic intercepted at Win32 window_proc FFI boundary"
        );
        // SAFETY: Fallback to default window processing without unwinding across FFI.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_wide_fixed_preserves_surrogate_pairs_and_null_terminates() {
        let mut exact = [0xFFFF_u16; 4];
        // "😀" occupies 2 UTF-16 code units; buffer of 4 leaves 3 chars + NUL, so "a😀" fits cleanly.
        copy_wide_fixed("a😀b", &mut exact);
        assert_eq!(exact, [b'a' as u16, 0xD83D, 0xDE00, 0]);

        let mut split_guard = [0xFFFF_u16; 3];
        // Buffer of 3 leaves 2 chars + NUL; "a" + half of "😀" would split surrogate, so it stops at "a".
        copy_wide_fixed("a😀", &mut split_guard);
        assert_eq!(split_guard, [b'a' as u16, 0, 0]);
    }
}
