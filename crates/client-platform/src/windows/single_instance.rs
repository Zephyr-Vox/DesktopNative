//! Windows single-instance lock and activation IPC built on a session-local Named Mutex and
//! overlapped Named Pipe (`PIPE_REJECT_REMOTE_CLIENTS`).

use crate::PlatformError;
use crate::single_instance::{
    MAX_ACTIVATION_PAYLOAD_BYTES, SingleInstanceAcquire, SingleInstanceActivation,
    SingleInstanceGuard, SingleInstanceScope, decode_activation_payload, encode_activation_payload,
};
use crate::windows::win32::{last_win32_error, to_wide_null};
use client_core::runtime::{EventSender, event_channel};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING,
    ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, GENERIC_WRITE, GetLastError, HANDLE, WAIT_OBJECT_0,
    WIN32_ERROR,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED,
    FILE_SHARE_NONE, FlushFileBuffers, OPEN_EXISTING, PIPE_ACCESS_INBOUND, ReadFile, WriteFile,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT, WaitNamedPipeW,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, INFINITE, ResetEvent, SetEvent, WaitForMultipleObjects,
};
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
use windows::core::PCWSTR;

const PIPE_BUFFER_SIZE: u32 = 4096;
const PIPE_READ_CHUNK_SIZE: usize = 4096;
const PIPE_READ_TIMEOUT_MS: u32 = 2_000;
const PIPE_WAIT_STEP_MS: u32 = 100;
const NOTIFY_TIMEOUT: Duration = Duration::from_secs(1);
const NOTIFY_RETRY_DELAY: Duration = Duration::from_millis(25);

// Thread-safe RAII wrapper around a Win32 kernel object handle (mutex, event, or named pipe).
#[derive(Debug)]
struct KernelHandle(HANDLE);

// SAFETY: Win32 kernel object handles (mutexes, manual-reset events, named pipes) can be moved
// across threads and signaled or closed from any thread once synchronized by ownership/Arc.
unsafe impl Send for KernelHandle {}
// SAFETY: Shared references only invoke thread-safe kernel operations (`SetEvent`, `WaitForMultipleObjects`).
unsafe impl Sync for KernelHandle {}

impl KernelHandle {
    fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for KernelHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is a valid kernel handle exclusively owned by this guard.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

// Active Named Mutex handle and background pipe server thread owned by the Windows backend.
#[derive(Debug)]
struct WindowsLockState {
    mutex: KernelHandle,
    join: Option<JoinHandle<()>>,
}

// Windows backend holding the Named Mutex handle and overlapped Named Pipe listener thread.
#[derive(Debug)]
pub(crate) struct WindowsSingleInstanceBackend {
    shutdown: Arc<AtomicBool>,
    shutdown_event: Arc<KernelHandle>,
    state: Mutex<Option<WindowsLockState>>,
}

impl WindowsSingleInstanceBackend {
    // Signals the pipe server thread to stop, joins it, and releases the Named Mutex.
    pub(crate) fn shutdown(&self) {
        self.shutdown.store(true, Ordering::Release);
        // SAFETY: `shutdown_event` stays valid for the lifetime of this backend; setting it
        // wakes `WaitForMultipleObjects` on the pipe server thread immediately.
        let _ = unsafe { SetEvent(self.shutdown_event.raw()) };

        let Some(mut state) = self.state.lock().unwrap_or_else(|e| e.into_inner()).take() else {
            return;
        };
        if let Some(handle) = state.join.take()
            && handle.thread().id() != thread::current().id()
        {
            let _ = handle.join();
        }
        // Release the Named Mutex only after the pipe listener thread has exited and closed the pipe.
        drop(state.mutex);
    }
}

// Acquires the session-local Named Mutex or forwards `activation` over the primary Named Pipe.
pub(crate) fn acquire(
    scope: &SingleInstanceScope,
    activation: &SingleInstanceActivation,
) -> Result<SingleInstanceAcquire, PlatformError> {
    let mutex_name = format!("Local\\ZephyrVox.SingleInstance.Lock.{}", scope.scope_key());
    let pipe_name = format!(
        r"\\.\pipe\ZephyrVox.SingleInstance.Ipc.{}",
        scope.scope_key()
    );

    // Create or open the session-local Named Mutex to establish single-instance ownership.
    let mutex_wide = to_wide_null(&mutex_name);
    // SAFETY: `mutex_wide` is a valid null-terminated UTF-16 string for the duration of the call.
    let mutex_raw = unsafe { CreateMutexW(None, false, PCWSTR(mutex_wide.as_ptr())) }
        .map_err(|err| PlatformError::Native(format!("CreateMutexW: {err}")))?;
    // SAFETY: `GetLastError` reads this thread's last-error slot set by `CreateMutexW`.
    let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    let mutex = KernelHandle(mutex_raw);

    if already_exists {
        drop(mutex);
        let notified = notify_primary(&pipe_name, activation);
        return Ok(SingleInstanceAcquire::Secondary { notified });
    }

    // Bind the local Named Pipe synchronously before returning so rapid secondary launches find
    // an active endpoint immediately.
    let pipe_wide = to_wide_null(&pipe_name);
    let pipe = create_server_pipe(&pipe_wide)?;
    let shutdown_event = Arc::new(create_manual_reset_event()?);
    let io_event = create_manual_reset_event()?;

    let (tx, rx) = event_channel::<SingleInstanceActivation>();
    let shutdown = Arc::new(AtomicBool::new(false));
    let thread_shutdown = Arc::clone(&shutdown);
    let thread_shutdown_event = Arc::clone(&shutdown_event);

    let join = thread::Builder::new()
        .name("zv-win-single-inst".to_owned())
        .spawn(move || {
            run_pipe_server_loop(pipe, io_event, thread_shutdown_event, tx, thread_shutdown);
        })
        .map_err(|err| {
            PlatformError::Native(format!("spawn Windows single-instance listener: {err}"))
        })?;

    let backend = WindowsSingleInstanceBackend {
        shutdown,
        shutdown_event,
        state: Mutex::new(Some(WindowsLockState {
            mutex,
            join: Some(join),
        })),
    };
    Ok(SingleInstanceAcquire::Primary(SingleInstanceGuard::new(
        rx, backend,
    )))
}

// Creates a single-instance inbound overlapped Named Pipe rejecting remote SMB clients.
fn create_server_pipe(pipe_wide: &[u16]) -> Result<KernelHandle, PlatformError> {
    let open_mode = PIPE_ACCESS_INBOUND | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE;
    let pipe_mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;

    // SAFETY: `pipe_wide` is a valid null-terminated UTF-16 pipe name with no security descriptor pointer.
    let handle = unsafe {
        CreateNamedPipeW(
            PCWSTR(pipe_wide.as_ptr()),
            open_mode,
            pipe_mode,
            1,
            0,
            PIPE_BUFFER_SIZE,
            0,
            None,
        )
    };
    if handle.is_invalid() {
        return Err(last_win32_error("CreateNamedPipeW"));
    }
    Ok(KernelHandle(handle))
}

// Creates an unnamed manual-reset Win32 event initialized to the non-signaled state.
fn create_manual_reset_event() -> Result<KernelHandle, PlatformError> {
    // SAFETY: Creating an unnamed manual-reset event takes no borrowed buffers.
    let handle = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
        .map_err(|err| PlatformError::Native(format!("CreateEventW: {err}")))?;
    Ok(KernelHandle(handle))
}

// Outcome of waiting for a single client connection on the server Named Pipe.
enum ConnectOutcome {
    Connected,
    Retry,
    Shutdown,
}

// Accepts secondary Named Pipe connections using overlapped I/O until `shutdown_event` fires.
fn run_pipe_server_loop(
    pipe: KernelHandle,
    io_event: KernelHandle,
    shutdown_event: Arc<KernelHandle>,
    tx: EventSender<SingleInstanceActivation>,
    shutdown: Arc<AtomicBool>,
) {
    while !shutdown.load(Ordering::Acquire) {
        match wait_for_client_connection(&pipe, &io_event, &shutdown_event, &shutdown) {
            ConnectOutcome::Connected => {}
            ConnectOutcome::Retry => {
                // SAFETY: `pipe` is a valid server-side Named Pipe handle; reset before retrying.
                let _ = unsafe { DisconnectNamedPipe(pipe.raw()) };
                continue;
            }
            ConnectOutcome::Shutdown => break,
        }

        let payload = read_pipe_payload(&pipe, &io_event, &shutdown_event, &shutdown);
        // SAFETY: `pipe` is a valid server-side Named Pipe handle; disconnecting resets it for the next client.
        let _ = unsafe { DisconnectNamedPipe(pipe.raw()) };

        if shutdown.load(Ordering::Acquire) {
            break;
        }
        if let Some(bytes) = payload
            && let Some(activation) = decode_activation_payload(&bytes)
        {
            tx.send(activation);
        }
    }
}

// Waits for a secondary instance to connect to `pipe`.
fn wait_for_client_connection(
    pipe: &KernelHandle,
    io_event: &KernelHandle,
    shutdown_event: &KernelHandle,
    shutdown: &AtomicBool,
) -> ConnectOutcome {
    // SAFETY: `io_event` is a valid manual-reset event owned exclusively by this server loop.
    let _ = unsafe { ResetEvent(io_event.raw()) };
    let mut overlapped = OVERLAPPED {
        hEvent: io_event.raw(),
        ..Default::default()
    };

    // SAFETY: `pipe` is an overlapped Named Pipe handle and `overlapped` stays pinned on the stack
    // until either synchronous completion or `GetOverlappedResult(..., true)` after cancellation.
    let connect_result = unsafe { ConnectNamedPipe(pipe.raw(), Some(&mut overlapped)) };
    match connect_result {
        Ok(()) => ConnectOutcome::Connected,
        Err(err) => match WIN32_ERROR::from_error(&err) {
            Some(ERROR_PIPE_CONNECTED) => ConnectOutcome::Connected,
            Some(ERROR_IO_PENDING) => {
                let handles = [shutdown_event.raw(), io_event.raw()];
                // SAFETY: Both handles remain valid throughout the wait.
                let wait = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
                if wait.0 == WAIT_OBJECT_0.0 + 1 && !shutdown.load(Ordering::Acquire) {
                    let mut transferred = 0u32;
                    // SAFETY: `overlapped` completed via `io_event` and remains valid on the stack.
                    if unsafe {
                        GetOverlappedResult(pipe.raw(), &overlapped, &mut transferred, false)
                    }
                    .is_ok()
                    {
                        ConnectOutcome::Connected
                    } else {
                        ConnectOutcome::Retry
                    }
                } else {
                    cancel_overlapped(pipe, &overlapped);
                    ConnectOutcome::Shutdown
                }
            }
            _ => {
                tracing::debug!(
                    target: "client_platform::windows::single_instance",
                    %err,
                    "ConnectNamedPipe failed; stopping single-instance pipe server"
                );
                ConnectOutcome::Shutdown
            }
        },
    }
}

// Reads a bounded activation payload from the connected client pipe until EOF, timeout, or shutdown.
fn read_pipe_payload(
    pipe: &KernelHandle,
    io_event: &KernelHandle,
    shutdown_event: &KernelHandle,
    shutdown: &AtomicBool,
) -> Option<Vec<u8>> {
    let mut payload = Vec::new();
    let max_read = MAX_ACTIVATION_PAYLOAD_BYTES + 1;
    let mut chunk = [0u8; PIPE_READ_CHUNK_SIZE];

    while payload.len() < max_read && !shutdown.load(Ordering::Acquire) {
        let remaining = max_read - payload.len();
        let read_len = remaining.min(chunk.len());

        // SAFETY: `io_event` is owned exclusively by this server thread.
        let _ = unsafe { ResetEvent(io_event.raw()) };
        let mut overlapped = OVERLAPPED {
            hEvent: io_event.raw(),
            ..Default::default()
        };

        // SAFETY: `pipe` is overlapped; both `chunk[..read_len]` and `overlapped` stay alive on the
        // stack until completion or synchronous cancellation via `cancel_overlapped`.
        let read_result = unsafe {
            ReadFile(
                pipe.raw(),
                Some(&mut chunk[..read_len]),
                None,
                Some(&mut overlapped),
            )
        };

        let bytes_read = match read_result {
            Ok(()) => {
                let mut transferred = 0u32;
                // SAFETY: `ReadFile` completed synchronously; query transferred count via `GetOverlappedResult`.
                match unsafe {
                    GetOverlappedResult(pipe.raw(), &overlapped, &mut transferred, false)
                } {
                    Ok(()) => transferred as usize,
                    Err(err) if WIN32_ERROR::from_error(&err) == Some(ERROR_BROKEN_PIPE) => break,
                    Err(_) => return None,
                }
            }
            Err(err) => match WIN32_ERROR::from_error(&err) {
                Some(ERROR_BROKEN_PIPE) => break,
                Some(ERROR_IO_PENDING) => {
                    let handles = [shutdown_event.raw(), io_event.raw()];
                    // SAFETY: Both handles remain valid throughout the bounded wait.
                    let wait =
                        unsafe { WaitForMultipleObjects(&handles, false, PIPE_READ_TIMEOUT_MS) };
                    if wait.0 != WAIT_OBJECT_0.0 + 1 || shutdown.load(Ordering::Acquire) {
                        cancel_overlapped(pipe, &overlapped);
                        return None;
                    }
                    let mut transferred = 0u32;
                    // SAFETY: `io_event` signaled completion of `overlapped`.
                    match unsafe {
                        GetOverlappedResult(pipe.raw(), &overlapped, &mut transferred, false)
                    } {
                        Ok(()) => transferred as usize,
                        Err(res_err)
                            if WIN32_ERROR::from_error(&res_err) == Some(ERROR_BROKEN_PIPE) =>
                        {
                            break;
                        }
                        Err(_) => return None,
                    }
                }
                _ => return None,
            },
        };

        if bytes_read == 0 {
            break;
        }
        payload.extend_from_slice(&chunk[..bytes_read]);
    }

    Some(payload)
}

// Cancels an in-flight overlapped operation and waits for the kernel to release `overlapped`.
fn cancel_overlapped(pipe: &KernelHandle, overlapped: &OVERLAPPED) {
    // SAFETY: `pipe` and `overlapped` belong to the pending I/O on this thread; waiting for
    // `GetOverlappedResult(..., true)` ensures the kernel no longer references stack memory.
    let _ = unsafe { CancelIoEx(pipe.raw(), Some(overlapped)) };
    let mut transferred = 0u32;
    let _ = unsafe { GetOverlappedResult(pipe.raw(), overlapped, &mut transferred, true) };
}

// Grants foreground permission and sends `activation` to the primary instance over its Named Pipe.
fn notify_primary(pipe_name: &str, activation: &SingleInstanceActivation) -> bool {
    // Allow the running primary process to restore and focus its window cleanly without being
    // blocked by Windows's foreground lock.
    // SAFETY: `AllowSetForegroundWindow(ASFW_ANY)` has no pointer or lifetime preconditions.
    let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };

    let pipe_wide = to_wide_null(pipe_name);
    let payload = encode_activation_payload(activation);
    let deadline = Instant::now() + NOTIFY_TIMEOUT;

    loop {
        // SAFETY: `pipe_wide` is a valid null-terminated UTF-16 pipe path.
        let open_result = unsafe {
            CreateFileW(
                PCWSTR(pipe_wide.as_ptr()),
                GENERIC_WRITE.0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        };

        match open_result {
            Ok(handle) => {
                let pipe = KernelHandle(handle);
                return write_all_pipe(&pipe, &payload);
            }
            Err(err) if Instant::now() < deadline => match WIN32_ERROR::from_error(&err) {
                Some(ERROR_PIPE_BUSY) => {
                    // SAFETY: `pipe_wide` is null-terminated UTF-16; waits briefly for a free pipe slot.
                    let _ =
                        unsafe { WaitNamedPipeW(PCWSTR(pipe_wide.as_ptr()), PIPE_WAIT_STEP_MS) };
                }
                Some(ERROR_FILE_NOT_FOUND) => {
                    thread::sleep(NOTIFY_RETRY_DELAY);
                }
                _ => {
                    tracing::debug!(
                        target: "client_platform::windows::single_instance",
                        %err,
                        "unable to connect to primary instance Named Pipe"
                    );
                    return false;
                }
            },
            Err(err) => {
                tracing::debug!(
                    target: "client_platform::windows::single_instance",
                    %err,
                    "timed out notifying primary instance over Named Pipe"
                );
                return false;
            }
        }
    }
}

// Writes the full encoded activation payload to the connected client Named Pipe and flushes it.
fn write_all_pipe(pipe: &KernelHandle, payload: &[u8]) -> bool {
    let mut written = 0usize;
    while written < payload.len() {
        let mut chunk_written = 0u32;
        // SAFETY: `pipe` is a valid synchronous client handle and `payload[written..]` stays live.
        let result = unsafe {
            WriteFile(
                pipe.raw(),
                Some(&payload[written..]),
                Some(&mut chunk_written),
                None,
            )
        };
        if result.is_err() || chunk_written == 0 {
            return false;
        }
        written += chunk_written as usize;
    }
    // SAFETY: `pipe` is a valid writable pipe handle.
    let _ = unsafe { FlushFileBuffers(pipe.raw()) };
    true
}
