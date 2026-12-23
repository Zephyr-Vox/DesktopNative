//! Cross-platform single-instance process lock and activation forwarding.
//!
//! Ensures only one desktop instance owns a given data-directory scope at a time while
//! forwarding activation payloads (including secondary CLI arguments) from secondary launches
//! to the running primary instance:
//! - **Windows**: session-local Named Mutex (`CreateMutexW`) paired with a local Named Pipe
//!   (`CreateNamedPipeW` with `PIPE_REJECT_REMOTE_CLIENTS` and overlapped I/O) plus
//!   `AllowSetForegroundWindow(ASFW_ANY)` so the primary window can focus cleanly.
//! - **Unix (Linux / macOS)**: advisory exclusive file lock (`File::try_lock`) paired with a
//!   `0600` Unix Domain Socket placed in `$XDG_RUNTIME_DIR` (or temp dir) to stay well within
//!   `sun_path` length limits.
//!
//! Both backends rely on OS kernel handle reclamation so abnormal termination (including
//! `panic = "abort"` in release builds) never leaves behind a stale lock.

use crate::PlatformError;
use crate::storage::{APP_DIR_NAME, DefaultStoragePaths, StoragePaths as _};
use client_core::runtime::EventReceiver;
use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

/// Maximum serialized activation payload accepted over the local IPC channel (64 KiB).
pub(crate) const MAX_ACTIVATION_PAYLOAD_BYTES: usize = 64 * 1024;

/// Activation payload sent from a secondary launch attempt to the active primary instance.
///
/// Carries secondary command-line arguments (excluding `argv[0]`) over the local IPC channel.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SingleInstanceActivation {
    /// Command-line arguments passed to the secondary launch (excluding the executable path).
    #[serde(default)]
    pub args: Vec<String>,
}

impl SingleInstanceActivation {
    /// Captures the current process's command-line arguments (excluding `argv[0]`).
    pub fn from_current_env() -> Self {
        Self {
            args: std::env::args().skip(1).collect(),
        }
    }

    /// Creates an activation payload carrying explicit command-line arguments.
    pub fn with_args(args: Vec<String>) -> Self {
        Self { args }
    }
}

/// Canonical single-instance isolation scope derived from the application's data directory.
///
/// Normal installations share a single OS data directory and therefore resolve to the same
/// scope key, while isolated or portable launches overriding `ZEPHYRVOX_DATA_DIR` obtain
/// independent scopes that do not collide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SingleInstanceScope {
    data_dir: PathBuf,
    scope_key: String,
}

impl SingleInstanceScope {
    /// Derives a deterministic [`SingleInstanceScope`] from `data_dir`.
    pub fn for_data_dir(data_dir: impl AsRef<Path>) -> Self {
        let data_dir = data_dir.as_ref().to_path_buf();
        let normalized = normalize_scope_path(&data_dir);
        let scope_key = fnv1a_128_hex(normalized.as_bytes());
        Self {
            data_dir,
            scope_key,
        }
    }

    /// Resolves the default [`SingleInstanceScope`] for the current OS user session,
    /// falling back to a per-app temporary directory if standard OS paths are unavailable.
    pub fn default_for_current_os() -> Self {
        let data_dir = DefaultStoragePaths
            .directories()
            .map(|dirs| dirs.data_dir)
            .unwrap_or_else(|_| std::env::temp_dir().join(APP_DIR_NAME));
        Self::for_data_dir(data_dir)
    }

    /// Returns the data directory backing this scope.
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Returns the deterministic lowercase hex identifier derived from the canonical data path.
    pub fn scope_key(&self) -> &str {
        &self.scope_key
    }
}

/// Outcome returned by [`acquire_single_instance`].
#[derive(Debug)]
pub enum SingleInstanceAcquire {
    /// Current process acquired exclusive ownership and started listening for peer activations.
    Primary(SingleInstanceGuard),
    /// Another instance already owns this scope; `notified` reports whether activation IPC succeeded.
    Secondary {
        /// `true` when the activation payload was delivered to the primary instance.
        notified: bool,
    },
}

/// RAII ownership guard keeping the single-instance lock and local IPC listener alive.
///
/// Call [`Self::take_activations`] once when attaching to the UI event loop, and call
/// [`Self::shutdown`] (or drop the guard) during application exit to stop the listener thread
/// and release the OS lock cleanly.
pub struct SingleInstanceGuard {
    activations: Mutex<Option<EventReceiver<SingleInstanceActivation>>>,
    backend: PlatformLockBackend,
}

impl std::fmt::Debug for SingleInstanceGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SingleInstanceGuard")
            .field("backend", &self.backend)
            .finish_non_exhaustive()
    }
}

impl SingleInstanceGuard {
    // Wraps a platform lock backend and its activation receiver in an RAII ownership guard.
    pub(crate) fn new(
        activations: EventReceiver<SingleInstanceActivation>,
        backend: PlatformLockBackend,
    ) -> Self {
        Self {
            activations: Mutex::new(Some(activations)),
            backend,
        }
    }

    /// Takes ownership of the activation event stream emitted when secondary instances launch.
    ///
    /// Returns `None` if the receiver has already been taken.
    pub fn take_activations(&self) -> Option<EventReceiver<SingleInstanceActivation>> {
        self.activations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    /// Stops the background activation listener thread and releases the OS single-instance lock.
    ///
    /// Idempotent; safe to call explicitly during shutdown before dropping the guard.
    pub fn shutdown(&self) {
        self.backend.shutdown();
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Attempts to acquire the single-instance lock for `scope`.
///
/// When this process is the first instance for `scope`, immediately binds the local activation
/// IPC server and returns [`SingleInstanceAcquire::Primary`]. When another instance already owns
/// `scope`, forwards `activation` to it (with bounded retries covering startup races) and returns
/// [`SingleInstanceAcquire::Secondary`].
///
/// # Errors
/// Returns [`PlatformError`] if the underlying OS lock or IPC server cannot be created.
pub fn acquire_single_instance(
    scope: &SingleInstanceScope,
    activation: &SingleInstanceActivation,
) -> Result<SingleInstanceAcquire, PlatformError> {
    #[cfg(target_os = "windows")]
    {
        crate::windows::single_instance::acquire(scope, activation)
    }
    #[cfg(unix)]
    {
        unix_impl::acquire(scope, activation)
    }
    #[cfg(not(any(target_os = "windows", unix)))]
    {
        let _ = (scope, activation);
        Err(PlatformError::Unsupported("single-instance lock"))
    }
}

// Encodes an activation payload as compact UTF-8 JSON capped at `MAX_ACTIVATION_PAYLOAD_BYTES`.
pub(crate) fn encode_activation_payload(activation: &SingleInstanceActivation) -> Vec<u8> {
    let encoded = serde_json::to_vec(activation).unwrap_or_else(|_| b"{}".to_vec());
    if encoded.len() <= MAX_ACTIVATION_PAYLOAD_BYTES {
        return encoded;
    }
    tracing::warn!(
        target: "client_platform::single_instance",
        bytes = encoded.len(),
        limit = MAX_ACTIVATION_PAYLOAD_BYTES,
        "secondary activation payload exceeded limit; falling back to empty activation"
    );
    b"{}".to_vec()
}

// Decodes an activation payload received over the local IPC channel.
pub(crate) fn decode_activation_payload(bytes: &[u8]) -> Option<SingleInstanceActivation> {
    if bytes.is_empty() {
        return Some(SingleInstanceActivation::default());
    }
    if bytes.len() > MAX_ACTIVATION_PAYLOAD_BYTES {
        tracing::warn!(
            target: "client_platform::single_instance",
            bytes = bytes.len(),
            limit = MAX_ACTIVATION_PAYLOAD_BYTES,
            "ignoring oversized single-instance activation payload"
        );
        return None;
    }
    match serde_json::from_slice::<SingleInstanceActivation>(bytes) {
        Ok(activation) => Some(activation),
        Err(err) => {
            tracing::warn!(
                target: "client_platform::single_instance",
                %err,
                "ignoring malformed single-instance activation payload"
            );
            None
        }
    }
}

// Normalizes `path` into a canonical UTF-8 string so equivalent spellings hash to the same scope.
fn normalize_scope_path(path: &Path) -> String {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| normalize_lexical(path));
    let raw = resolved.to_string_lossy();

    #[cfg(target_os = "windows")]
    {
        // Strip Windows extended-length verbatim prefix (`\\?\`) and fold case for stability
        // whether or not the directory already existed before `canonicalize`.
        let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
        stripped.replace('/', "\\").to_ascii_lowercase()
    }

    #[cfg(not(target_os = "windows"))]
    {
        raw.into_owned()
    }
}

// Lexically resolves `.` and `..` components when the target directory does not yet exist on disk.
fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(component.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

// Deterministic 128-bit FNV-1a hash formatted as 32 lowercase hexadecimal characters.
fn fnv1a_128_hex(bytes: &[u8]) -> String {
    const OFFSET_BASIS: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;

    let mut hash = OFFSET_BASIS;
    for &byte in bytes {
        hash ^= u128::from(byte);
        hash = hash.wrapping_mul(PRIME);
    }
    format!("{hash:032x}")
}

#[cfg(target_os = "windows")]
pub(crate) type PlatformLockBackend = crate::windows::single_instance::WindowsSingleInstanceBackend;

#[cfg(unix)]
pub(crate) type PlatformLockBackend = unix_impl::UnixSingleInstanceBackend;

#[cfg(not(any(target_os = "windows", unix)))]
#[derive(Debug)]
pub(crate) struct PlatformLockBackend;

#[cfg(not(any(target_os = "windows", unix)))]
impl PlatformLockBackend {
    fn shutdown(&self) {}
}

#[cfg(unix)]
mod unix_impl {
    use super::{
        MAX_ACTIVATION_PAYLOAD_BYTES, SingleInstanceAcquire, SingleInstanceActivation,
        SingleInstanceGuard, SingleInstanceScope, decode_activation_payload,
        encode_activation_payload,
    };
    use crate::PlatformError;
    use client_core::runtime::{EventSender, event_channel};
    use std::fs::{File, OpenOptions, Permissions, TryLockError};
    use std::io::{ErrorKind, Read as _, Write as _};
    use std::net::Shutdown;
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    const NOTIFY_TIMEOUT: Duration = Duration::from_secs(1);
    const NOTIFY_RETRY_DELAY: Duration = Duration::from_millis(25);
    const STREAM_IO_TIMEOUT: Duration = Duration::from_secs(2);

    // Active file-lock handle, bound socket path, and listener thread owned by the Unix backend.
    #[derive(Debug)]
    struct UnixLockState {
        lock_file: File,
        socket_path: PathBuf,
        join: Option<JoinHandle<()>>,
    }

    // Unix backend holding the advisory lock file and Unix domain socket listener thread.
    #[derive(Debug)]
    pub(crate) struct UnixSingleInstanceBackend {
        shutdown: Arc<AtomicBool>,
        state: Mutex<Option<UnixLockState>>,
    }

    impl UnixSingleInstanceBackend {
        // Wakes and joins the Unix socket listener, removes the socket file, and releases the lock.
        pub(crate) fn shutdown(&self) {
            self.shutdown.store(true, Ordering::Release);
            let Some(mut state) = self.state.lock().unwrap_or_else(|e| e.into_inner()).take()
            else {
                return;
            };

            // Wake the blocking `accept()` call on the listener thread via a self-connect.
            let _ = UnixStream::connect(&state.socket_path);
            if let Some(handle) = state.join.take()
                && handle.thread().id() != thread::current().id()
            {
                let _ = handle.join();
            }

            // Remove the socket file before dropping `lock_file` so a subsequent primary
            // instance cannot race with our cleanup.
            let _ = std::fs::remove_file(&state.socket_path);
            drop(state.lock_file);
        }
    }

    // Acquires the Unix advisory file lock or forwards `activation` to the running primary socket.
    pub(crate) fn acquire(
        scope: &SingleInstanceScope,
        activation: &SingleInstanceActivation,
    ) -> Result<SingleInstanceAcquire, PlatformError> {
        // Ensure the data directory exists and acquire a non-blocking exclusive advisory lock.
        std::fs::create_dir_all(scope.data_dir()).map_err(|err| {
            PlatformError::Io(format!("create {}: {err}", scope.data_dir().display()))
        })?;

        let lock_path = scope.data_dir().join("instance.lock");
        let lock_file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&lock_path)
            .map_err(|err| PlatformError::Io(format!("open {}: {err}", lock_path.display())))?;

        let socket_path = resolve_socket_path(scope.scope_key());
        match lock_file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                drop(lock_file);
                let notified = notify_primary(&socket_path, activation);
                return Ok(SingleInstanceAcquire::Secondary { notified });
            }
            Err(TryLockError::Error(err)) => {
                return Err(PlatformError::Io(format!(
                    "lock {}: {err}",
                    lock_path.display()
                )));
            }
        }

        // Replace any stale socket left behind by an earlier crash before binding the new listener.
        let _ = std::fs::remove_file(&socket_path);
        let listener = UnixListener::bind(&socket_path)
            .map_err(|err| PlatformError::Io(format!("bind {}: {err}", socket_path.display())))?;
        let _ = std::fs::set_permissions(&socket_path, Permissions::from_mode(0o600));

        let (tx, rx) = event_channel::<SingleInstanceActivation>();
        let shutdown = Arc::new(AtomicBool::new(false));
        let thread_shutdown = Arc::clone(&shutdown);
        let join = thread::Builder::new()
            .name("zv-unix-single-inst".to_owned())
            .spawn(move || run_listener_loop(listener, tx, thread_shutdown))
            .map_err(|err| {
                let _ = std::fs::remove_file(&socket_path);
                PlatformError::Io(format!("spawn single-instance listener: {err}"))
            })?;

        let backend = UnixSingleInstanceBackend {
            shutdown,
            state: Mutex::new(Some(UnixLockState {
                lock_file,
                socket_path,
                join: Some(join),
            })),
        };
        Ok(SingleInstanceAcquire::Primary(SingleInstanceGuard::new(
            rx, backend,
        )))
    }

    // Accepts secondary activation connections until `shutdown` is signaled.
    fn run_listener_loop(
        listener: UnixListener,
        tx: EventSender<SingleInstanceActivation>,
        shutdown: Arc<AtomicBool>,
    ) {
        for incoming in listener.incoming() {
            if shutdown.load(Ordering::Acquire) {
                break;
            }
            let Ok(stream) = incoming else {
                continue;
            };
            let _ = stream.set_read_timeout(Some(STREAM_IO_TIMEOUT));
            let mut buf = Vec::new();
            let limit = (MAX_ACTIVATION_PAYLOAD_BYTES + 1) as u64;
            if stream.take(limit).read_to_end(&mut buf).is_err() {
                continue;
            }
            if shutdown.load(Ordering::Acquire) {
                break;
            }
            if let Some(activation) = decode_activation_payload(&buf) {
                tx.send(activation);
            }
        }
    }

    // Connects to the primary instance socket with bounded retries and delivers `activation`.
    fn notify_primary(socket_path: &Path, activation: &SingleInstanceActivation) -> bool {
        let payload = encode_activation_payload(activation);
        let deadline = Instant::now() + NOTIFY_TIMEOUT;

        loop {
            match UnixStream::connect(socket_path) {
                Ok(mut stream) => {
                    let _ = stream.set_write_timeout(Some(STREAM_IO_TIMEOUT));
                    if stream.write_all(&payload).is_ok() {
                        let _ = stream.flush();
                        let _ = stream.shutdown(Shutdown::Write);
                        return true;
                    }
                    return false;
                }
                Err(err)
                    if matches!(
                        err.kind(),
                        ErrorKind::NotFound | ErrorKind::ConnectionRefused | ErrorKind::WouldBlock
                    ) && Instant::now() < deadline =>
                {
                    thread::sleep(NOTIFY_RETRY_DELAY);
                }
                Err(err) => {
                    tracing::debug!(
                        target: "client_platform::single_instance",
                        path = %socket_path.display(),
                        %err,
                        "unable to notify primary instance over Unix socket"
                    );
                    return false;
                }
            }
        }
    }

    // Places the Unix socket in `$XDG_RUNTIME_DIR` (or temp dir) to keep `sun_path` well below 104 bytes.
    fn resolve_socket_path(scope_key: &str) -> PathBuf {
        let base_dir = std::env::var_os("XDG_RUNTIME_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(std::env::temp_dir);
        base_dir.join(format!("zv-inst-{scope_key}.sock"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn unique_test_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "zv-single-inst-{label}-{}-{nanos}",
            std::process::id()
        ))
    }

    #[test]
    fn scope_key_is_deterministic_and_isolates_distinct_directories() {
        let root = unique_test_dir("scope");
        let dir_a = root.join("alpha");
        let dir_a_alt = root.join("alpha").join(".").join("sub").join("..");
        let dir_b = root.join("beta");

        let scope_a = SingleInstanceScope::for_data_dir(&dir_a);
        let scope_a_alt = SingleInstanceScope::for_data_dir(&dir_a_alt);
        let scope_b = SingleInstanceScope::for_data_dir(&dir_b);

        assert_eq!(scope_a.scope_key().len(), 32);
        assert_eq!(scope_a.scope_key(), scope_a_alt.scope_key());
        assert_ne!(scope_a.scope_key(), scope_b.scope_key());
    }

    #[test]
    fn activation_payload_round_trips_and_handles_edge_cases() {
        let payload = SingleInstanceActivation::with_args(vec![
            "zephyrvox://invite/abc123".to_owned(),
            "--focus".to_owned(),
        ]);
        let bytes = encode_activation_payload(&payload);
        assert_eq!(decode_activation_payload(&bytes), Some(payload));

        assert_eq!(
            decode_activation_payload(b""),
            Some(SingleInstanceActivation::default())
        );
        assert_eq!(decode_activation_payload(b"not-valid-json"), None);

        let oversized = vec![b'a'; MAX_ACTIVATION_PAYLOAD_BYTES + 1];
        assert_eq!(decode_activation_payload(&oversized), None);
    }

    #[test]
    fn primary_lock_blocks_secondary_forwards_args_and_releases_on_shutdown() {
        let dir = unique_test_dir("ipc");
        let scope = SingleInstanceScope::for_data_dir(&dir);

        let primary = match acquire_single_instance(&scope, &SingleInstanceActivation::default())
            .expect("acquire primary")
        {
            SingleInstanceAcquire::Primary(guard) => guard,
            SingleInstanceAcquire::Secondary { .. } => panic!("expected primary ownership"),
        };

        let mut rx = primary
            .take_activations()
            .expect("activation receiver available once");
        assert!(primary.take_activations().is_none());

        let forwarded = SingleInstanceActivation::with_args(vec![
            "zephyrvox://channel/42".to_owned(),
            "--console".to_owned(),
        ]);
        let secondary =
            acquire_single_instance(&scope, &forwarded).expect("acquire secondary result");
        assert!(matches!(
            secondary,
            SingleInstanceAcquire::Secondary { notified: true }
        ));

        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let received = loop {
            if let Some(item) = rx.try_recv() {
                break item;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "primary should receive forwarded activation before timeout"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(received, forwarded);

        // Shut down primary explicitly and verify a new primary can immediately re-acquire.
        primary.shutdown();
        let reacquired = acquire_single_instance(&scope, &SingleInstanceActivation::default())
            .expect("reacquire after shutdown");
        assert!(matches!(reacquired, SingleInstanceAcquire::Primary(_)));
        drop(reacquired);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn distinct_data_directories_do_not_block_each_other() {
        let root = unique_test_dir("isolated");
        let scope_a = SingleInstanceScope::for_data_dir(root.join("profile-a"));
        let scope_b = SingleInstanceScope::for_data_dir(root.join("profile-b"));

        let guard_a = acquire_single_instance(&scope_a, &SingleInstanceActivation::default())
            .expect("acquire scope A");
        let guard_b = acquire_single_instance(&scope_b, &SingleInstanceActivation::default())
            .expect("acquire scope B");

        assert!(matches!(guard_a, SingleInstanceAcquire::Primary(_)));
        assert!(matches!(guard_b, SingleInstanceAcquire::Primary(_)));

        drop(guard_a);
        drop(guard_b);
        let _ = std::fs::remove_dir_all(&root);
    }
}
