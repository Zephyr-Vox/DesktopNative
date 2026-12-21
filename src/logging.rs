//! Production diagnostic logging subsystem for ZephyrVox DesktopNative.
//!
//! Provides:
//! - Non-blocking background file writer (`zv-log-writer`) so audio and UI threads never stall on
//!   disk I/O.
//! - Daily + size-capped plain-text log rotation (`zephyrvox-YYYY-MM-DD[.N].log`) with automatic
//!   retention cleanup by file age, file count, and total disk budget.
//! - Live `EnvFilter` hot-reloading (`info` vs `debug`) via `tracing_subscriber::reload`, keeping
//!   ZephyrVox crates detailed while suppressing noisy third-party crates (`wgpu`, `hyper`, etc.).
//! - Panic hook capturing thread name, location, message, and backtrace directly into a persisted
//!   `crash-*.log` file alongside the active log stream.
//! - Atomic DEFLATE `.zip` diagnostic bundle export and safe Windows-compatible log cleanup.

use client_core::model::LogLevelPreference;
use crc32fast::Hasher as Crc32Hasher;
use flate2::Compression;
use flate2::write::DeflateEncoder;
use jiff::ZonedDateTime;
use std::backtrace::Backtrace;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{OnceLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};
use tracing_subscriber::fmt::format::Writer as FmtWriter;
use tracing_subscriber::fmt::time::FormatTime;
use tracing_subscriber::fmt::writer::MakeWriter;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::reload;
use tracing_subscriber::util::SubscriberInitExt as _;
use tracing_subscriber::{EnvFilter, Registry};

const WRITER_THREAD_NAME: &str = "zv-log-writer";
const LOG_FILE_PREFIX: &str = "zephyrvox-";
const CRASH_FILE_PREFIX: &str = "crash-";
const LOG_FILE_EXT: &str = ".log";
const MAX_LOG_FILE_BYTES: u64 = 10 * 1024 * 1024;
const MAX_LOG_FILES: usize = 14;
const MAX_TOTAL_LOG_BYTES: u64 = 50 * 1024 * 1024;
const MAX_LOG_AGE_SECS: u64 = 14 * 24 * 3600;
const LOG_CHANNEL_CAPACITY: usize = 4096;
const WRITER_FLUSH_INTERVAL: Duration = Duration::from_millis(500);
const CONTROL_TIMEOUT: Duration = Duration::from_millis(2000);
const PANIC_FLUSH_TIMEOUT: Duration = Duration::from_millis(250);

static TMP_FILE_SEQ: AtomicU64 = AtomicU64::new(0);
static CRASH_REPORT_SEQ: AtomicU64 = AtomicU64::new(0);

// First-party crates whose verbosity follows the user-selected `LogLevelPreference`.
const FIRST_PARTY_TARGETS: &[&str] = &[
    "desktop_native",
    "client_core",
    "client_platform",
    "client_runtime",
    "client_mock",
    "zephyrvox_sdk",
    "zephyrvox_http",
    "zephyrvox_realtime",
    "zephyrvox_voice",
    "zephyrvox_wire",
    "audiokit",
    "audiokit_engine",
    "audiokit_platform",
    "audiokit_codec_opus",
    "audiokit_processing_sonora",
    "audiokit_processing_rnnoise",
    "audiokit_processing_deepfilter",
];

// High-volume third-party crates kept capped at `warn` even when verbose diagnostics are enabled.
const NOISY_THIRD_PARTY_TARGETS: &[&str] = &[
    "wgpu",
    "wgpu_core",
    "wgpu_hal",
    "naga",
    "gpui",
    "gpui_kit",
    "hyper",
    "hyper_util",
    "h2",
    "reqwest",
    "rustls",
    "tungstenite",
    "tokio_tungstenite",
    "zbus",
    "tract_core",
    "tract_hir",
    "tract_onnx",
    "tract_linalg",
    "cpal",
    "cosmic_text",
    "font_kit",
    "blade_graphics",
];

/// Summary of persisted log files currently occupying disk space in the logs directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LogStorageStats {
    /// Number of managed `.log` files (`zephyrvox-*.log` and `crash-*.log`).
    pub file_count: usize,
    /// Combined size of all managed log files in bytes.
    pub total_bytes: u64,
}

/// Result returned after exporting logs into a `.zip` archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportLogsReport {
    /// Final written `.zip` archive path.
    pub output_path: PathBuf,
    /// Number of log files archived (excluding the generated `diagnostics.txt` manifest).
    pub archived_log_files: usize,
    /// Final compressed archive size in bytes.
    pub archive_bytes: u64,
}

/// Result returned after clearing persisted log files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClearLogsReport {
    /// Number of managed log files deleted.
    pub deleted_files: usize,
    /// Total bytes reclaimed from disk.
    pub freed_bytes: u64,
}

enum LogMsg {
    Bytes(Vec<u8>),
    Flush(mpsc::SyncSender<()>),
    Clear(mpsc::SyncSender<Result<ClearLogsReport, String>>),
    Shutdown,
}

struct LoggingController {
    logs_dir: PathBuf,
    writer_tx: Option<mpsc::SyncSender<LogMsg>>,
    reload_handle: reload::Handle<EnvFilter, Registry>,
    env_override_active: AtomicBool,
    current_level: std::sync::Mutex<LogLevelPreference>,
}

static CONTROLLER: OnceLock<LoggingController> = OnceLock::new();

/// RAII guard flushing and shutting down the background log writer cleanly on application exit.
pub struct LoggingGuard {
    writer_tx: Option<mpsc::SyncSender<LogMsg>>,
    worker: Option<JoinHandle<()>>,
}

impl Drop for LoggingGuard {
    fn drop(&mut self) {
        if let Some(tx) = self.writer_tx.take() {
            let (ack_tx, ack_rx) = mpsc::sync_channel(1);
            let _ = tx.send(LogMsg::Flush(ack_tx));
            let _ = ack_rx.recv_timeout(Duration::from_millis(500));
            let _ = tx.send(LogMsg::Shutdown);
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Builds the graded [`EnvFilter`] for `level`, giving first-party crates detailed visibility
/// while capping noisy third-party libraries at `warn`.
pub fn build_env_filter(level: LogLevelPreference) -> EnvFilter {
    let base = match level {
        LogLevelPreference::Info => "warn",
        LogLevelPreference::Debug => "info",
    };
    let own = level.as_str();
    let mut directives =
        Vec::with_capacity(1 + FIRST_PARTY_TARGETS.len() + NOISY_THIRD_PARTY_TARGETS.len());
    directives.push(base.to_string());
    for target in FIRST_PARTY_TARGETS {
        directives.push(format!("{target}={own}"));
    }
    for target in NOISY_THIRD_PARTY_TARGETS {
        directives.push(format!("{target}=warn"));
    }
    EnvFilter::new(directives.join(","))
}

/// Initializes global tracing (dual stderr + rotating plain-text file sink) and installs the
/// crash-capturing panic hook.
pub fn init_logging(logs_dir: PathBuf) -> LoggingGuard {
    let env_filter_from_var = EnvFilter::try_from_default_env().ok();
    let env_override = env_filter_from_var.is_some();
    let initial_filter =
        env_filter_from_var.unwrap_or_else(|| build_env_filter(LogLevelPreference::Info));

    let (filter_layer, reload_handle) = reload::Layer::new(initial_filter);

    let (writer_tx, worker) = match spawn_log_writer(logs_dir.clone()) {
        Ok((tx, handle)) => (Some(tx), Some(handle)),
        Err(err) => {
            eprintln!(
                "ZephyrVox: failed to initialize file logging at {}: {err}",
                logs_dir.display()
            );
            (None, None)
        }
    };

    let stderr_layer = tracing_subscriber::fmt::layer()
        .with_writer(io::stderr)
        .with_timer(LocalLogTimer)
        .with_target(true)
        .with_thread_names(true);

    let file_layer = writer_tx.as_ref().map(|tx| {
        tracing_subscriber::fmt::layer()
            .with_writer(ChannelMakeWriter { tx: tx.clone() })
            .with_ansi(false)
            .with_timer(LocalLogTimer)
            .with_target(true)
            .with_thread_names(true)
    });

    let _ = tracing_subscriber::registry()
        .with(filter_layer)
        .with(stderr_layer)
        .with(file_layer)
        .try_init();

    let _ = CONTROLLER.set(LoggingController {
        logs_dir: logs_dir.clone(),
        writer_tx: writer_tx.clone(),
        reload_handle,
        env_override_active: AtomicBool::new(env_override),
        current_level: std::sync::Mutex::new(LogLevelPreference::Info),
    });

    install_panic_hook(logs_dir.clone());

    tracing::info!(
        target: "desktop_native::logging",
        version = env!("CARGO_PKG_VERSION"),
        os = std::env::consts::OS,
        arch = std::env::consts::ARCH,
        logs_dir = %logs_dir.display(),
        env_override,
        "ZephyrVox logging initialized"
    );

    LoggingGuard { writer_tx, worker }
}

/// Applies the persisted [`LogLevelPreference`] during startup hydration unless `RUST_LOG` was
/// explicitly provided in the process environment.
pub fn apply_persisted_log_level(level: LogLevelPreference) {
    let Some(ctrl) = CONTROLLER.get() else {
        return;
    };
    *ctrl.current_level.lock().unwrap_or_else(|e| e.into_inner()) = level;
    if ctrl.env_override_active.load(Ordering::Acquire) {
        return;
    }
    let _ = ctrl.reload_handle.reload(build_env_filter(level));
}

/// Hot-reloads the active diagnostic log verbosity immediately from user Settings input.
pub fn set_log_level(level: LogLevelPreference) {
    let Some(ctrl) = CONTROLLER.get() else {
        return;
    };
    *ctrl.current_level.lock().unwrap_or_else(|e| e.into_inner()) = level;
    ctrl.env_override_active.store(false, Ordering::Release);
    if let Err(err) = ctrl.reload_handle.reload(build_env_filter(level)) {
        tracing::warn!(
            target: "desktop_native::logging",
            %err,
            level = level.as_str(),
            "failed to reload log filter"
        );
    } else {
        tracing::info!(
            target: "desktop_native::logging",
            level = level.as_str(),
            "diagnostic log level updated"
        );
    }
}

/// Returns `true` when `RUST_LOG` is currently overriding the persisted Settings log level.
pub fn is_env_override_active() -> bool {
    CONTROLLER
        .get()
        .is_some_and(|ctrl| ctrl.env_override_active.load(Ordering::Acquire))
}

/// Returns the active logs directory path, if logging was initialized.
pub fn logs_dir() -> Option<PathBuf> {
    CONTROLLER.get().map(|ctrl| ctrl.logs_dir.clone())
}

/// Flushes buffered log lines to disk on the background writer thread (best-effort, bounded wait).
pub fn flush_logs() {
    if thread::current().name() == Some(WRITER_THREAD_NAME) {
        return;
    }
    let Some(ctrl) = CONTROLLER.get() else {
        return;
    };
    if let Some(tx) = &ctrl.writer_tx {
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        if tx.send(LogMsg::Flush(ack_tx)).is_ok() {
            let _ = ack_rx.recv_timeout(CONTROL_TIMEOUT);
        }
    }
}

// Non-blocking variant for panic hooks so a stalled/full channel can never deadlock crash capture.
fn flush_logs_best_effort() {
    if thread::current().name() == Some(WRITER_THREAD_NAME) {
        return;
    }
    let Some(ctrl) = CONTROLLER.get() else {
        return;
    };
    if let Some(tx) = &ctrl.writer_tx {
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        if tx.try_send(LogMsg::Flush(ack_tx)).is_ok() {
            let _ = ack_rx.recv_timeout(PANIC_FLUSH_TIMEOUT);
        }
    }
}

/// Returns file count and total size for managed log files in the active logs directory.
pub fn log_storage_stats() -> LogStorageStats {
    let Some(dir) = logs_dir() else {
        return LogStorageStats::default();
    };
    compute_log_storage_stats(&dir)
}

/// Computes file count and total bytes for managed log files under `dir`.
pub fn compute_log_storage_stats(dir: &Path) -> LogStorageStats {
    let mut stats = LogStorageStats::default();
    for (path, size, _) in list_managed_log_files(dir) {
        let _ = path;
        stats.file_count += 1;
        stats.total_bytes = stats.total_bytes.saturating_add(size);
    }
    stats
}

/// Returns the suggested timestamped `.zip` filename for exporting diagnostic logs.
pub fn suggested_export_filename() -> String {
    format!("zephyrvox-logs-{}.zip", local_compact_timestamp())
}

/// Formats a byte count into a concise human-readable string (`0 B`, `12.4 KB`, `3.2 MB`).
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if (bytes as f64) < MB {
        format!("{:.1} KB", bytes as f64 / KB)
    } else {
        format!("{:.1} MB", bytes as f64 / MB)
    }
}

/// Flushes active logs and exports all managed log files plus a non-sensitive diagnostic summary
/// into an atomic DEFLATE-compressed `.zip` archive at `dest_path`.
pub fn export_logs_zip(dest_path: &Path) -> Result<ExportLogsReport, String> {
    let dir = logs_dir().ok_or_else(|| "logging subsystem is not initialized".to_string())?;
    let level = CONTROLLER
        .get()
        .map(|c| *c.current_level.lock().unwrap_or_else(|e| e.into_inner()))
        .unwrap_or_default();
    flush_logs();
    let report = export_logs_zip_from_dir(&dir, dest_path, level)?;
    tracing::info!(
        target: "desktop_native::logging",
        output = %report.output_path.display(),
        archived_log_files = report.archived_log_files,
        archive_bytes = report.archive_bytes,
        "exported diagnostic log archive"
    );
    Ok(report)
}

/// Exports all managed log files under `logs_dir` into a `.zip` archive at `dest_path`.
pub fn export_logs_zip_from_dir(
    logs_dir: &Path,
    dest_path: &Path,
    level: LogLevelPreference,
) -> Result<ExportLogsReport, String> {
    let mut final_dest = dest_path.to_path_buf();
    if final_dest
        .extension()
        .and_then(|e| e.to_str())
        .is_none_or(|ext| !ext.eq_ignore_ascii_case("zip"))
    {
        let mut name = final_dest
            .file_name()
            .map(|n| n.to_os_string())
            .unwrap_or_else(|| suggested_export_filename().into());
        name.push(".zip");
        final_dest.set_file_name(name);
    }

    if let Some(parent) = final_dest.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|err| format!("create export directory {}: {err}", parent.display()))?;
    }

    let mut files = list_managed_log_files(logs_dir);
    files.sort_by(|a, b| a.0.file_name().cmp(&b.0.file_name()));

    let seq = TMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let dest_name = final_dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("zephyrvox-logs.zip");
    let tmp_path = final_dest.with_file_name(format!(".{dest_name}.{pid}.{seq}.tmp"));

    let write_res = (|| -> io::Result<(usize, u64)> {
        let out_file = File::create(&tmp_path)?;
        let mut zip = ZipWriter::new(BufWriter::new(out_file));

        let mut archived_entries: Vec<(String, u64)> = Vec::with_capacity(files.len());
        let mut buf = Vec::new();
        for (path, _, _) in &files {
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            buf.clear();
            let mut f = match File::open(path) {
                Ok(file) => file,
                Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                Err(err) => return Err(err),
            };
            f.read_to_end(&mut buf)?;
            zip.add_entry(name, &buf)?;
            archived_entries.push((name.to_owned(), buf.len() as u64));
        }

        let mut manifest = String::new();
        manifest.push_str("ZephyrVox Diagnostic Export\n");
        manifest.push_str("===========================\n");
        manifest.push_str(&format!("App Version: {}\n", env!("CARGO_PKG_VERSION")));
        manifest.push_str(&format!(
            "Platform: {} ({})\n",
            std::env::consts::OS,
            std::env::consts::ARCH
        ));
        manifest.push_str(&format!("Exported At: {}\n", ZonedDateTime::now()));
        manifest.push_str(&format!("Log Level: {}\n", level.as_str()));
        manifest.push_str(&format!(
            "RUST_LOG Override: {}\n",
            is_env_override_active()
        ));
        manifest.push_str(&format!(
            "Archived Log Files: {}\n\n",
            archived_entries.len()
        ));
        for (name, size) in &archived_entries {
            manifest.push_str(&format!("- {name} ({})\n", format_bytes(*size)));
        }
        zip.add_entry("diagnostics.txt", manifest.as_bytes())?;

        let mut inner = zip.finish()?;
        inner.flush()?;
        drop(inner);
        let archive_bytes = fs::metadata(&tmp_path)?.len();
        Ok((archived_entries.len(), archive_bytes))
    })();

    match write_res {
        Ok((archived_log_files, archive_bytes)) => {
            if let Err(err) = replace_file_atomic(&tmp_path, &final_dest) {
                let _ = fs::remove_file(&tmp_path);
                return Err(format!("finalize archive {}: {err}", final_dest.display()));
            }
            Ok(ExportLogsReport {
                output_path: final_dest,
                archived_log_files,
                archive_bytes,
            })
        }
        Err(err) => {
            let _ = fs::remove_file(&tmp_path);
            Err(format!("write zip archive {}: {err}", final_dest.display()))
        }
    }
}

fn replace_file_atomic(tmp_path: &Path, dest_path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        if fs::rename(tmp_path, dest_path).is_err() {
            // Windows `MoveFile` fails when the destination already exists; remove and retry.
            let _ = fs::remove_file(dest_path);
            fs::rename(tmp_path, dest_path)?;
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        fs::rename(tmp_path, dest_path)
    }
}

/// Clears all managed log files safely (closing the active handle on the writer thread first so
/// Windows file locks never fail deletion) and immediately opens a fresh empty log file.
pub fn clear_logs() -> Result<ClearLogsReport, String> {
    let ctrl = CONTROLLER
        .get()
        .ok_or_else(|| "logging subsystem is not initialized".to_string())?;
    let report = if let Some(tx) = &ctrl.writer_tx {
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        tx.send(LogMsg::Clear(ack_tx))
            .map_err(|_| "log writer thread is no longer running".to_string())?;
        ack_rx
            .recv_timeout(CONTROL_TIMEOUT)
            .map_err(|_| "timed out waiting for log writer to clear logs".to_string())??
    } else {
        delete_managed_logs_in_dir(&ctrl.logs_dir, None)?
    };
    tracing::info!(
        target: "desktop_native::logging",
        deleted_files = report.deleted_files,
        freed_bytes = report.freed_bytes,
        "diagnostic log files cleared"
    );
    Ok(report)
}

// ===========================================================================
// Non-blocking rotating file writer
// ===========================================================================

fn spawn_log_writer(
    logs_dir: PathBuf,
) -> Result<(mpsc::SyncSender<LogMsg>, JoinHandle<()>), String> {
    fs::create_dir_all(&logs_dir)
        .map_err(|err| format!("create logs directory {}: {err}", logs_dir.display()))?;

    let (tx, rx) = mpsc::sync_channel::<LogMsg>(LOG_CHANNEL_CAPACITY);
    let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(1);

    let worker = thread::Builder::new()
        .name(WRITER_THREAD_NAME.to_string())
        .spawn(move || run_log_writer_loop(logs_dir, rx, ready_tx))
        .map_err(|err| format!("spawn log writer thread: {err}"))?;

    match ready_rx.recv() {
        Ok(Ok(())) => Ok((tx, worker)),
        Ok(Err(err)) => {
            let _ = worker.join();
            Err(err)
        }
        Err(_) => {
            let _ = worker.join();
            Err("log writer thread terminated during initialization".into())
        }
    }
}

struct ActiveLogFile {
    date: String,
    index: u32,
    path: PathBuf,
    size: u64,
    writer: BufWriter<File>,
}

fn open_initial_log_file(logs_dir: &Path, today: &str) -> io::Result<ActiveLogFile> {
    let mut best_index: u32 = 0;
    let mut best_path = log_file_path(logs_dir, today, 0);
    let mut best_size: u64 = 0;

    if let Ok(entries) = fs::read_dir(logs_dir) {
        let base_prefix = format!("{LOG_FILE_PREFIX}{today}");
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let Some(rest) = name.strip_prefix(&base_prefix) else {
                continue;
            };
            let idx = if rest == LOG_FILE_EXT {
                0
            } else if let Some(num) = rest
                .strip_prefix('.')
                .and_then(|s| s.strip_suffix(LOG_FILE_EXT))
                .and_then(|s| s.parse::<u32>().ok())
            {
                num
            } else {
                continue;
            };
            if idx >= best_index {
                best_index = idx;
                best_size = live_file_metadata(&path).map(|m| m.len()).unwrap_or(0);
                best_path = path;
            }
        }
    }

    if best_size >= MAX_LOG_FILE_BYTES {
        best_index = best_index.saturating_add(1);
        best_path = log_file_path(logs_dir, today, best_index);
        best_size = 0;
    }

    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&best_path)?;
    let size = file.metadata().map(|m| m.len()).unwrap_or(best_size);
    Ok(ActiveLogFile {
        date: today.to_string(),
        index: best_index,
        path: best_path,
        size,
        writer: BufWriter::with_capacity(16 * 1024, file),
    })
}

fn open_next_log_file(logs_dir: &Path, date: &str, index: u32) -> io::Result<ActiveLogFile> {
    let path = log_file_path(logs_dir, date, index);
    let file = OpenOptions::new().create(true).append(true).open(&path)?;
    let size = file.metadata().map(|m| m.len()).unwrap_or(0);
    Ok(ActiveLogFile {
        date: date.to_string(),
        index,
        path,
        size,
        writer: BufWriter::with_capacity(16 * 1024, file),
    })
}

fn log_file_path(logs_dir: &Path, date: &str, index: u32) -> PathBuf {
    if index == 0 {
        logs_dir.join(format!("{LOG_FILE_PREFIX}{date}{LOG_FILE_EXT}"))
    } else {
        logs_dir.join(format!("{LOG_FILE_PREFIX}{date}.{index}{LOG_FILE_EXT}"))
    }
}

fn run_log_writer_loop(
    logs_dir: PathBuf,
    rx: mpsc::Receiver<LogMsg>,
    ready_tx: mpsc::SyncSender<Result<(), String>>,
) {
    let today = local_date_string();
    let mut active = match open_initial_log_file(&logs_dir, &today) {
        Ok(file) => {
            prune_old_logs(&logs_dir, Some(&file.path));
            let _ = ready_tx.send(Ok(()));
            Some(file)
        }
        Err(err) => {
            let _ = ready_tx.send(Err(format!("open log file: {err}")));
            return;
        }
    };

    let mut dirty = false;
    let mut last_flush = Instant::now();

    loop {
        let msg = if dirty {
            match rx.recv_timeout(WRITER_FLUSH_INTERVAL) {
                Ok(msg) => msg,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if let Some(file) = active.as_mut() {
                        let _ = file.writer.flush();
                    }
                    dirty = false;
                    last_flush = Instant::now();
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(msg) => msg,
                Err(_) => break,
            }
        };

        match msg {
            LogMsg::Bytes(bytes) => {
                let today = local_date_string();
                let need_rotate = active.as_ref().is_none_or(|f| {
                    f.date != today
                        || (f.size > 0
                            && f.size.saturating_add(bytes.len() as u64) > MAX_LOG_FILE_BYTES)
                });
                if need_rotate {
                    let next_index = match active.as_ref() {
                        Some(f) if f.date == today => f.index.saturating_add(1),
                        _ => 0,
                    };
                    if let Some(mut old) = active.take() {
                        let _ = old.writer.flush();
                    }
                    if let Ok(next) = open_next_log_file(&logs_dir, &today, next_index) {
                        prune_old_logs(&logs_dir, Some(&next.path));
                        active = Some(next);
                    }
                }
                if let Some(file) = active.as_mut()
                    && file.writer.write_all(&bytes).is_ok()
                {
                    file.size = file.size.saturating_add(bytes.len() as u64);
                    dirty = true;
                    if last_flush.elapsed() >= WRITER_FLUSH_INTERVAL {
                        let _ = file.writer.flush();
                        dirty = false;
                        last_flush = Instant::now();
                    }
                }
            }
            LogMsg::Flush(ack) => {
                if let Some(file) = active.as_mut() {
                    let _ = file.writer.flush();
                    let _ = file.writer.get_ref().sync_data();
                }
                dirty = false;
                last_flush = Instant::now();
                let _ = ack.send(());
            }
            LogMsg::Clear(ack) => {
                // Close active handle before deleting so Windows never hits sharing violations.
                if let Some(mut old) = active.take() {
                    let _ = old.writer.flush();
                }
                dirty = false;
                let result = delete_managed_logs_in_dir(&logs_dir, None);
                let today = local_date_string();
                if let Ok(fresh) = open_next_log_file(&logs_dir, &today, 0) {
                    active = Some(fresh);
                }
                last_flush = Instant::now();
                let _ = ack.send(result);
            }
            LogMsg::Shutdown => {
                if let Some(mut old) = active.take() {
                    let _ = old.writer.flush();
                }
                break;
            }
        }
    }
}

#[derive(Clone)]
struct ChannelMakeWriter {
    tx: mpsc::SyncSender<LogMsg>,
}

struct ChannelLineWriter {
    tx: mpsc::SyncSender<LogMsg>,
    buf: Vec<u8>,
}

impl<'a> MakeWriter<'a> for ChannelMakeWriter {
    type Writer = ChannelLineWriter;

    fn make_writer(&'a self) -> Self::Writer {
        ChannelLineWriter {
            tx: self.tx.clone(),
            buf: Vec::with_capacity(256),
        }
    }
}

impl Write for ChannelLineWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for ChannelLineWriter {
    fn drop(&mut self) {
        if !self.buf.is_empty() {
            let bytes = std::mem::take(&mut self.buf);
            // Never block UI or real-time audio worker threads if disk I/O stalls.
            let _ = self.tx.try_send(LogMsg::Bytes(bytes));
        }
    }
}

// ===========================================================================
// Log retention & cleanup helpers
// ===========================================================================

fn is_managed_log_filename(name: &str) -> bool {
    name.ends_with(LOG_FILE_EXT)
        && (name.starts_with(LOG_FILE_PREFIX) || name.starts_with(CRASH_FILE_PREFIX))
}

/// Queries live file metadata, opening a shared read handle on Windows so NTFS reports the
/// current `EndOfFile` even while the background log writer still holds the file handle open.
fn live_file_metadata(path: &Path) -> io::Result<fs::Metadata> {
    #[cfg(windows)]
    {
        if let Ok(file) = File::open(path) {
            return file.metadata();
        }
    }
    fs::metadata(path)
}

fn list_managed_log_files(dir: &Path) -> Vec<(PathBuf, u64, SystemTime)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !is_managed_log_filename(name) {
            continue;
        }
        let Ok(meta) = live_file_metadata(&path) else {
            continue;
        };
        let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        files.push((path, meta.len(), modified));
    }
    files
}

fn prune_old_logs(dir: &Path, keep_active: Option<&Path>) {
    prune_old_logs_with_limits(
        dir,
        keep_active,
        MAX_LOG_FILES,
        MAX_TOTAL_LOG_BYTES,
        Duration::from_secs(MAX_LOG_AGE_SECS),
    );
}

fn prune_old_logs_with_limits(
    dir: &Path,
    keep_active: Option<&Path>,
    max_files: usize,
    max_total_bytes: u64,
    max_age: Duration,
) {
    let mut files = list_managed_log_files(dir);
    // Oldest first: sort by mtime ascending, breaking ties by filename ascending.
    files.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.0.cmp(&b.0)));

    let now = SystemTime::now();
    let mut remaining: Vec<(PathBuf, u64, SystemTime)> = Vec::with_capacity(files.len());
    for (path, size, modified) in files {
        let is_active = keep_active.is_some_and(|active| active == path);
        let too_old = !is_active && now.duration_since(modified).is_ok_and(|age| age > max_age);
        if too_old {
            let _ = fs::remove_file(&path);
        } else {
            remaining.push((path, size, modified));
        }
    }

    let mut total_bytes: u64 = remaining.iter().map(|(_, sz, _)| *sz).sum();
    let mut count = remaining.len();
    for (path, size, _) in &remaining {
        if count <= max_files && total_bytes <= max_total_bytes {
            break;
        }
        if keep_active.is_some_and(|active| active == path.as_path()) {
            continue;
        }
        if fs::remove_file(path).is_ok() {
            count = count.saturating_sub(1);
            total_bytes = total_bytes.saturating_sub(*size);
        }
    }
}

fn delete_managed_logs_in_dir(dir: &Path, skip: Option<&Path>) -> Result<ClearLogsReport, String> {
    let mut report = ClearLogsReport::default();
    let mut first_error: Option<String> = None;
    for (path, size, _) in list_managed_log_files(dir) {
        if skip.is_some_and(|s| s == path) {
            continue;
        }
        match fs::remove_file(&path) {
            Ok(()) => {
                report.deleted_files += 1;
                report.freed_bytes = report.freed_bytes.saturating_add(size);
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                if first_error.is_none() {
                    first_error = Some(format!("remove {}: {err}", path.display()));
                }
            }
        }
    }
    if let Some(err) = first_error {
        return Err(err);
    }
    Ok(report)
}

// ===========================================================================
// Panic hook
// ===========================================================================

fn install_panic_hook(logs_dir: PathBuf) {
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = thread::current();
        let thread_name = thread.name().unwrap_or("unnamed");
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "non-string panic payload".to_string()
        };
        let location = info
            .location()
            .map(|loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()))
            .unwrap_or_else(|| "unknown".to_string());
        let backtrace = Backtrace::force_capture();

        tracing::error!(
            target: "desktop_native::panic",
            thread = thread_name,
            location = %location,
            message = %payload,
            "application panic captured\n{backtrace}"
        );
        flush_logs_best_effort();

        let crash_report = format!(
            "ZephyrVox Crash Report\n\
             Timestamp: {}\n\
             Version: {}\n\
             Platform: {} ({})\n\
             Thread: {}\n\
             Location: {}\n\
             Message: {}\n\n\
             Backtrace:\n{}\n",
            ZonedDateTime::now(),
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH,
            thread_name,
            location,
            payload,
            backtrace,
        );
        let crash_seq = CRASH_REPORT_SEQ.fetch_add(1, Ordering::Relaxed);
        let crash_suffix = if crash_seq == 0 {
            local_compact_timestamp()
        } else {
            format!("{}-{crash_seq}", local_compact_timestamp())
        };
        let crash_path = logs_dir.join(format!("{CRASH_FILE_PREFIX}{crash_suffix}{LOG_FILE_EXT}"));
        let _ = fs::create_dir_all(&logs_dir);
        let _ = fs::write(&crash_path, crash_report);

        prev_hook(info);
    }));
}

// ===========================================================================
// Timestamps
// ===========================================================================

struct LocalLogTimer;

impl FormatTime for LocalLogTimer {
    fn format_time(&self, w: &mut FmtWriter<'_>) -> std::fmt::Result {
        let now = ZonedDateTime::now();
        let ms = now.subsec_nanosecond() / 1_000_000;
        write!(
            w,
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
            now.year(),
            now.month(),
            now.day(),
            now.hour(),
            now.minute(),
            now.second(),
            ms
        )
    }
}

fn local_date_string() -> String {
    let now = ZonedDateTime::now();
    format!("{:04}-{:02}-{:02}", now.year(), now.month(), now.day())
}

fn local_compact_timestamp() -> String {
    let now = ZonedDateTime::now();
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        now.year(),
        now.month(),
        now.day(),
        now.hour(),
        now.minute(),
        now.second()
    )
}

fn current_dos_datetime() -> (u16, u16) {
    let now = ZonedDateTime::now();
    let year = (now.year().clamp(1980, 2107) - 1980) as u16;
    let month = (now.month() as u16).clamp(1, 12);
    let day = (now.day() as u16).clamp(1, 31);
    let hour = (now.hour() as u16).min(23);
    let minute = (now.minute() as u16).min(59);
    let second = ((now.second() as u16) / 2).min(29);
    let dos_date = (year << 9) | (month << 5) | day;
    let dos_time = (hour << 11) | (minute << 5) | second;
    (dos_time, dos_date)
}

// ===========================================================================
// Minimal standards-compliant PKZIP 2.0 DEFLATE archive writer
// ===========================================================================

struct ZipEntryMeta {
    name: Vec<u8>,
    crc32: u32,
    compressed_size: u32,
    uncompressed_size: u32,
    local_header_offset: u32,
    dos_time: u16,
    dos_date: u16,
}

struct ZipWriter<W: Write> {
    writer: W,
    offset: u64,
    entries: Vec<ZipEntryMeta>,
}

impl<W: Write> ZipWriter<W> {
    fn new(writer: W) -> Self {
        Self {
            writer,
            offset: 0,
            entries: Vec::new(),
        }
    }

    fn add_entry(&mut self, name: &str, data: &[u8]) -> io::Result<()> {
        let name_bytes = name.as_bytes();
        let name_len = u16::try_from(name_bytes.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "zip entry name too long"))?;
        let uncompressed_size = u32::try_from(data.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "zip entry exceeds 4 GiB"))?;
        let local_header_offset = u32::try_from(self.offset).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "zip archive exceeds 4 GiB")
        })?;

        let mut hasher = Crc32Hasher::new();
        hasher.update(data);
        let crc32 = hasher.finalize();

        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(data)?;
        let compressed = encoder.finish()?;
        let compressed_size = u32::try_from(compressed.len()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "compressed entry exceeds 4 GiB",
            )
        })?;

        let (dos_time, dos_date) = current_dos_datetime();
        const UTF8_FLAG: u16 = 1 << 11;
        const METHOD_DEFLATE: u16 = 8;

        // Local file header (30 bytes + filename).
        let mut header = [0_u8; 30];
        header[0..4].copy_from_slice(&0x0403_4b50_u32.to_le_bytes());
        header[4..6].copy_from_slice(&20_u16.to_le_bytes()); // version needed: 2.0
        header[6..8].copy_from_slice(&UTF8_FLAG.to_le_bytes());
        header[8..10].copy_from_slice(&METHOD_DEFLATE.to_le_bytes());
        header[10..12].copy_from_slice(&dos_time.to_le_bytes());
        header[12..14].copy_from_slice(&dos_date.to_le_bytes());
        header[14..18].copy_from_slice(&crc32.to_le_bytes());
        header[18..22].copy_from_slice(&compressed_size.to_le_bytes());
        header[22..26].copy_from_slice(&uncompressed_size.to_le_bytes());
        header[26..28].copy_from_slice(&name_len.to_le_bytes());
        header[28..30].copy_from_slice(&0_u16.to_le_bytes());

        self.writer.write_all(&header)?;
        self.writer.write_all(name_bytes)?;
        self.writer.write_all(&compressed)?;
        self.offset = self
            .offset
            .saturating_add(30 + name_bytes.len() as u64 + compressed.len() as u64);

        self.entries.push(ZipEntryMeta {
            name: name_bytes.to_vec(),
            crc32,
            compressed_size,
            uncompressed_size,
            local_header_offset,
            dos_time,
            dos_date,
        });
        Ok(())
    }

    fn finish(mut self) -> io::Result<W> {
        let cd_offset = u32::try_from(self.offset).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "zip archive exceeds 4 GiB")
        })?;
        let mut cd_size: u64 = 0;
        const UTF8_FLAG: u16 = 1 << 11;
        const METHOD_DEFLATE: u16 = 8;

        for entry in &self.entries {
            let name_len = entry.name.len() as u16;
            let mut cd = [0_u8; 46];
            cd[0..4].copy_from_slice(&0x0201_4b50_u32.to_le_bytes());
            cd[4..6].copy_from_slice(&20_u16.to_le_bytes()); // version made by
            cd[6..8].copy_from_slice(&20_u16.to_le_bytes()); // version needed
            cd[8..10].copy_from_slice(&UTF8_FLAG.to_le_bytes());
            cd[10..12].copy_from_slice(&METHOD_DEFLATE.to_le_bytes());
            cd[12..14].copy_from_slice(&entry.dos_time.to_le_bytes());
            cd[14..16].copy_from_slice(&entry.dos_date.to_le_bytes());
            cd[16..20].copy_from_slice(&entry.crc32.to_le_bytes());
            cd[20..24].copy_from_slice(&entry.compressed_size.to_le_bytes());
            cd[24..28].copy_from_slice(&entry.uncompressed_size.to_le_bytes());
            cd[28..30].copy_from_slice(&name_len.to_le_bytes());
            cd[42..46].copy_from_slice(&entry.local_header_offset.to_le_bytes());

            self.writer.write_all(&cd)?;
            self.writer.write_all(&entry.name)?;
            cd_size = cd_size.saturating_add(46 + entry.name.len() as u64);
        }

        let entry_count = u16::try_from(self.entries.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "too many zip entries"))?;
        let cd_size_u32 = u32::try_from(cd_size).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "central directory too large")
        })?;

        let mut eocd = [0_u8; 22];
        eocd[0..4].copy_from_slice(&0x0605_4b50_u32.to_le_bytes());
        eocd[8..10].copy_from_slice(&entry_count.to_le_bytes());
        eocd[10..12].copy_from_slice(&entry_count.to_le_bytes());
        eocd[12..16].copy_from_slice(&cd_size_u32.to_le_bytes());
        eocd[16..20].copy_from_slice(&cd_offset.to_le_bytes());
        self.writer.write_all(&eocd)?;
        Ok(self.writer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::read::DeflateDecoder;
    use std::sync::atomic::AtomicU64;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_log_dir(label: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "zv-logging-test-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp log dir");
        dir
    }

    #[test]
    fn env_filter_builds_cleanly_for_both_levels() {
        let info_str = build_env_filter(LogLevelPreference::Info).to_string();
        assert!(info_str.contains("desktop_native=info"));
        assert!(info_str.contains("audiokit_engine=info"));
        assert!(info_str.contains("wgpu=warn"));

        let debug_str = build_env_filter(LogLevelPreference::Debug).to_string();
        assert!(debug_str.contains("desktop_native=debug"));
        assert!(debug_str.contains("client_runtime=debug"));
        assert!(debug_str.contains("wgpu=warn"));
    }

    #[test]
    fn pruning_and_clearing_preserve_unrelated_files() {
        let dir = temp_log_dir("prune");
        let keep = dir.join("notes.txt");
        fs::write(&keep, b"user file").unwrap();

        let f1 = dir.join("zephyrvox-2026-01-01.log");
        let f2 = dir.join("zephyrvox-2026-01-02.log");
        let f3 = dir.join("zephyrvox-2026-01-03.log");
        let f4 = dir.join("crash-20260104-120000.log");
        for (p, content) in [
            (&f1, vec![b'a'; 100]),
            (&f2, vec![b'b'; 100]),
            (&f3, vec![b'c'; 100]),
            (&f4, vec![b'd'; 100]),
        ] {
            fs::write(p, content).unwrap();
        }

        // Keep at most 2 managed files (excluding active `f4`).
        prune_old_logs_with_limits(&dir, Some(&f4), 2, 10_000, Duration::from_secs(86400 * 365));
        assert!(keep.exists(), "unrelated user file must never be deleted");
        assert!(f4.exists(), "active log file must be preserved");
        assert_eq!(compute_log_storage_stats(&dir).file_count, 2);

        let cleared = delete_managed_logs_in_dir(&dir, None).expect("clear logs");
        assert_eq!(cleared.deleted_files, 2);
        assert_eq!(cleared.freed_bytes, 200);
        assert!(keep.exists(), "clearing logs must not touch non-log files");
        assert_eq!(compute_log_storage_stats(&dir).file_count, 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn writer_thread_flushes_and_clears_open_log_cleanly() {
        let dir = temp_log_dir("writer");
        let (tx, worker) = spawn_log_writer(dir.clone()).expect("spawn writer");

        tx.send(LogMsg::Bytes(b"hello line 1\n".to_vec())).unwrap();
        tx.send(LogMsg::Bytes(b"hello line 2\n".to_vec())).unwrap();
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        tx.send(LogMsg::Flush(ack_tx)).unwrap();
        ack_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        let stats_before = compute_log_storage_stats(&dir);
        assert_eq!(stats_before.file_count, 1);
        assert_eq!(stats_before.total_bytes, 26);

        let (clear_tx, clear_rx) = mpsc::sync_channel(1);
        tx.send(LogMsg::Clear(clear_tx)).unwrap();
        let report = clear_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .expect("clear succeeded");
        assert_eq!(report.deleted_files, 1);
        assert_eq!(report.freed_bytes, 26);

        let stats_after = compute_log_storage_stats(&dir);
        assert_eq!(stats_after.file_count, 1);
        assert_eq!(stats_after.total_bytes, 0);

        tx.send(LogMsg::Shutdown).unwrap();
        worker.join().unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_logs_zip_writes_valid_deflate_archive() {
        let dir = temp_log_dir("zip");
        let log_body = "2026-12-17 20:00:00.001 INFO desktop_native: voice connected\n".repeat(20);
        fs::write(dir.join("zephyrvox-2026-12-17.log"), &log_body).unwrap();
        fs::write(dir.join("crash-20261217-200100.log"), "panic sample\n").unwrap();

        let out_zip = dir.join("export-test");
        let report =
            export_logs_zip_from_dir(&dir, &out_zip, LogLevelPreference::Debug).expect("export");
        assert_eq!(
            report.output_path.extension().and_then(|e| e.to_str()),
            Some("zip")
        );
        assert_eq!(report.archived_log_files, 2);
        assert!(report.archive_bytes > 0);

        // Parse local file headers and decompress each DEFLATE entry to verify integrity.
        let bytes = fs::read(&report.output_path).unwrap();
        let mut cursor = 0_usize;
        let mut extracted = std::collections::BTreeMap::new();
        while cursor + 30 <= bytes.len()
            && u32::from_le_bytes(bytes[cursor..cursor + 4].try_into().unwrap()) == 0x0403_4b50
        {
            let method = u16::from_le_bytes(bytes[cursor + 8..cursor + 10].try_into().unwrap());
            assert_eq!(method, 8, "expected DEFLATE method");
            let expected_crc =
                u32::from_le_bytes(bytes[cursor + 14..cursor + 18].try_into().unwrap());
            let comp_len =
                u32::from_le_bytes(bytes[cursor + 18..cursor + 22].try_into().unwrap()) as usize;
            let uncomp_len =
                u32::from_le_bytes(bytes[cursor + 22..cursor + 26].try_into().unwrap()) as usize;
            let name_len =
                u16::from_le_bytes(bytes[cursor + 26..cursor + 28].try_into().unwrap()) as usize;
            let extra_len =
                u16::from_le_bytes(bytes[cursor + 28..cursor + 30].try_into().unwrap()) as usize;
            let name_start = cursor + 30;
            let name = std::str::from_utf8(&bytes[name_start..name_start + name_len])
                .unwrap()
                .to_string();
            let data_start = name_start + name_len + extra_len;
            let comp_slice = &bytes[data_start..data_start + comp_len];
            let mut decoder = DeflateDecoder::new(comp_slice);
            let mut out = String::new();
            decoder.read_to_string(&mut out).unwrap();
            assert_eq!(out.len(), uncomp_len);
            let mut hasher = Crc32Hasher::new();
            hasher.update(out.as_bytes());
            assert_eq!(hasher.finalize(), expected_crc);
            extracted.insert(name, out);
            cursor = data_start + comp_len;
        }
        assert!(extracted.contains_key("diagnostics.txt"));
        assert!(extracted["diagnostics.txt"].contains("Log Level: debug"));
        assert_eq!(
            extracted
                .get("zephyrvox-2026-12-17.log")
                .map(String::as_str),
            Some(log_body.as_str())
        );
        assert_eq!(
            extracted
                .get("crash-20261217-200100.log")
                .map(String::as_str),
            Some("panic sample\n")
        );

        // Exporting again to the same destination must cleanly overwrite the existing archive.
        let overwrite =
            export_logs_zip_from_dir(&dir, &report.output_path, LogLevelPreference::Info)
                .expect("overwrite existing export archive");
        assert_eq!(overwrite.output_path, report.output_path);
        assert_eq!(overwrite.archived_log_files, 2);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn format_bytes_renders_readable_units() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2.0 KB");
        assert_eq!(format_bytes(3 * 1024 * 1024), "3.0 MB");
    }
}
