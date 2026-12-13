//! Shared Win32 primitives, RAII handle guards, and reusable hidden message-window host.

use crate::PlatformError;
use std::collections::HashMap;
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicIsize, AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, STILL_ACTIVE,
    WIN32_ERROR, WPARAM,
};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow,
    DispatchMessageW, EnumChildWindows, EnumWindows, GW_OWNER, GWL_EXSTYLE, GWL_STYLE,
    GWLP_USERDATA, GetMessageW, GetWindow, GetWindowLongPtrW, GetWindowLongW, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, HHOOK, HICON, HMENU, IsWindowVisible, MSG,
    PostMessageW, PostQuitMessage, RegisterClassExW, SetWindowLongPtrW, TranslateMessage,
    UnhookWindowsHookEx, UnregisterClassW, WM_CLOSE, WM_DESTROY, WM_NCCREATE, WM_NCDESTROY,
    WNDCLASSEXW, WS_CHILD, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW, WS_OVERLAPPED,
};
use windows::core::{BOOL, PCWSTR, PWSTR};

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

// RAII guard owning a Win32 `HANDLE` and closing it on drop.
pub(crate) struct OwnedHandle(pub(crate) HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is a valid kernel handle owned exclusively by this guard.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

// RAII guard owning a Win32 `HWINEVENTHOOK` and unhooking it on drop.
pub(crate) struct OwnedWinEventHook(pub(crate) HWINEVENTHOOK);

impl Drop for OwnedWinEventHook {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` was registered on the owning message thread via `SetWinEventHook`.
            let _ = unsafe { UnhookWinEvent(self.0) };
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

/// Snapshot metadata for an eligible visible top-level application window.
#[derive(Debug, Clone)]
pub(crate) struct VisibleWindowInfo {
    pub(crate) hwnd: HWND,
    pub(crate) pid: u32,
    pub(crate) title: String,
}

/// Process hierarchy entry captured via ToolHelp snapshot.
#[derive(Debug, Clone)]
pub(crate) struct ProcessEntry {
    pub(crate) parent_pid: u32,
    pub(crate) exe_name: String,
}

/// Queries the full Win32 executable image path for `pid`.
pub(crate) fn query_process_image_path(pid: u32) -> Option<PathBuf> {
    if pid == 0 {
        return None;
    }
    // SAFETY: Requests limited query rights only; fails cleanly for protected processes.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let _guard = OwnedHandle(handle);
    let mut buf = vec![0_u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` has capacity `len` UTF-16 code units.
    unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
    }
    .ok()?;
    if len == 0 {
        return None;
    }
    Some(PathBuf::from(String::from_utf16_lossy(
        &buf[..len as usize],
    )))
}

/// Queries the normalized lowercase executable filename (e.g. `"cloudmusic.exe"`) for `pid`.
pub(crate) fn query_process_basename(pid: u32) -> Option<String> {
    let path = query_process_image_path(pid)?;
    let name = path.file_name()?.to_string_lossy().to_ascii_lowercase();
    (!name.is_empty()).then_some(name)
}

/// Captures `pid -> (parent_pid, lowercase exe_name)` across active OS processes.
pub(crate) fn snapshot_process_map() -> HashMap<u32, ProcessEntry> {
    let mut map = HashMap::new();
    // SAFETY: Creates a ToolHelp process snapshot.
    let Ok(snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return map;
    };
    let _guard = OwnedHandle(snap);
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: `entry.dwSize` is initialized before calling `Process32FirstW`.
    if unsafe { Process32FirstW(snap, &mut entry) }.is_err() {
        return map;
    }
    loop {
        let nul = entry
            .szExeFile
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.szExeFile.len());
        let exe_name = String::from_utf16_lossy(&entry.szExeFile[..nul]).to_ascii_lowercase();
        if !exe_name.is_empty() {
            map.insert(
                entry.th32ProcessID,
                ProcessEntry {
                    parent_pid: entry.th32ParentProcessID,
                    exe_name,
                },
            );
        }
        // SAFETY: Iterates next snapshot entry.
        if unsafe { Process32NextW(snap, &mut entry) }.is_err() {
            break;
        }
    }
    map
}

/// Captures `pid -> lowercase_exe_filename` across active OS processes.
pub(crate) fn snapshot_process_names() -> HashMap<u32, String> {
    snapshot_process_map()
        .into_iter()
        .map(|(pid, entry)| (pid, entry.exe_name))
        .collect()
}

/// Reads the UTF-16 window title for `hwnd`.
pub(crate) fn read_window_title(hwnd: HWND) -> String {
    // SAFETY: Queries title length of valid `hwnd`.
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0_u16; (len as usize) + 1];
    // SAFETY: `buf` holds `len + 1` code units.
    let copied = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if copied <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..copied as usize])
}

/// Returns `true` when DWM marks `hwnd` as cloaked (hidden UWP shells, inactive virtual desktop).
pub(crate) fn is_window_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0_u32;
    // SAFETY: `cloaked` is a valid stack `u32` matching `DWMWA_CLOAKED`.
    let res = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast::<c_void>(),
            size_of::<u32>() as u32,
        )
    };
    res.is_ok() && cloaked != 0
}

/// Resolves the hosted UWP child `(pid, executable_path)` beneath `ApplicationFrameHost.exe`.
pub(crate) fn resolve_uwp_child_process(parent: HWND, host_pid: u32) -> Option<(u32, PathBuf)> {
    struct Probe {
        host_pid: u32,
        found: Option<(u32, PathBuf)>,
    }

    unsafe extern "system" fn enum_child(child: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: Caller guarantees `lparam` points to live `Probe` for synchronous `EnumChildWindows`.
        let probe = unsafe { &mut *(lparam.0 as *mut Probe) };
        let mut child_pid = 0_u32;
        // SAFETY: Valid child window handle supplied by `EnumChildWindows`.
        unsafe { GetWindowThreadProcessId(child, Some(&mut child_pid)) };
        if child_pid != 0
            && child_pid != probe.host_pid
            && let Some(path) = query_process_image_path(child_pid)
        {
            let is_host = path.file_name().is_some_and(|name| {
                name.to_string_lossy()
                    .eq_ignore_ascii_case("applicationframehost.exe")
            });
            if !is_host {
                probe.found = Some((child_pid, path));
                return BOOL(0);
            }
        }
        BOOL(1)
    }

    let mut probe = Probe {
        host_pid,
        found: None,
    };
    // SAFETY: `probe` remains pinned on stack during synchronous `EnumChildWindows`.
    let _ = unsafe {
        EnumChildWindows(
            Some(parent),
            Some(enum_child),
            LPARAM((&mut probe as *mut Probe) as isize),
        )
    };
    probe.found
}

/// Enumerates visible, non-tool top-level windows with non-empty titles.
pub(crate) fn enumerate_visible_windows() -> Vec<VisibleWindowInfo> {
    enum_top_windows(false)
}

/// Enumerates visible, non-cloaked, non-tool top-level application windows (filtering transient owned popups).
pub(crate) fn enumerate_app_windows() -> Vec<VisibleWindowInfo> {
    enum_top_windows(true)
}

// Shared `EnumWindows` collector used by both activity observation and desktop capture enumeration.
fn enum_top_windows(strict_app_filter: bool) -> Vec<VisibleWindowInfo> {
    struct EnumState {
        strict_app_filter: bool,
        out: Vec<VisibleWindowInfo>,
    }

    unsafe extern "system" fn enum_top(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: Caller guarantees `lparam` points to live `EnumState` during `EnumWindows`.
        let state = unsafe { &mut *(lparam.0 as *mut EnumState) };
        // SAFETY: `hwnd` is supplied synchronously by `EnumWindows`.
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return BOOL(1);
        }
        if state.strict_app_filter && is_window_cloaked(hwnd) {
            return BOOL(1);
        }
        // SAFETY: Reads window style bitmasks.
        let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
        if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
            return BOOL(1);
        }
        if state.strict_app_filter {
            // SAFETY: Reads primary style bitmask for child-window exclusion.
            let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32;
            if (style & WS_CHILD.0) != 0 {
                return BOOL(1);
            }
            if (ex_style & WS_EX_APPWINDOW.0) == 0 {
                // Skip owned transient dialogs/tool popups unless promoted explicitly as app windows.
                // SAFETY: Queries owner window handle.
                if unsafe { GetWindow(hwnd, GW_OWNER) }.is_ok() {
                    return BOOL(1);
                }
            }
        }
        let title = read_window_title(hwnd);
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return BOOL(1);
        }
        let mut pid = 0_u32;
        // SAFETY: Queries window owning process.
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid != 0 {
            state.out.push(VisibleWindowInfo {
                hwnd,
                pid,
                title: if state.strict_app_filter {
                    trimmed.to_owned()
                } else {
                    title
                },
            });
        }
        BOOL(1)
    }

    let mut state = EnumState {
        strict_app_filter,
        out: Vec::new(),
    };
    // SAFETY: `state` remains pinned on stack for the synchronous duration of `EnumWindows`.
    let _ = unsafe {
        EnumWindows(
            Some(enum_top),
            LPARAM((&mut state as *mut EnumState) as isize),
        )
    };
    state.out
}

/// Checks whether `pid` is still running, falling back to ToolHelp snapshot when anti-cheat denies access.
pub(crate) fn is_process_alive(pid: u32) -> bool {
    // SAFETY: Queries exit status via limited handle when permitted.
    match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
        Ok(handle) => {
            let _guard = OwnedHandle(handle);
            let mut exit_code = 0_u32;
            // SAFETY: `handle` is valid for `GetExitCodeProcess`.
            unsafe { GetExitCodeProcess(handle, &mut exit_code) }.is_ok()
                && exit_code == STILL_ACTIVE.0 as u32
        }
        Err(err) if err.code() == ERROR_ACCESS_DENIED.to_hresult() => {
            snapshot_process_names().contains_key(&pid)
        }
        Err(_) => false,
    }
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
