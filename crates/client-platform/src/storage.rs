//! Operating system storage path resolution for configuration, state, and cache files.

use crate::PlatformError;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(0);
const RENAME_RETRY_ATTEMPTS: usize = 5;
const RENAME_RETRY_DELAY: Duration = Duration::from_millis(25);

/// Application directory name under OS user config/data roots.
pub const APP_DIR_NAME: &str = "ZephyrVox";

/// Resolved standard directories used by `client-runtime` for persistent state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppDirectories {
    /// Directory for user-facing configuration (`servers.json`, client settings).
    pub config_dir: PathBuf,
    /// Directory for local runtime state and credentials (`credentials.json`).
    pub data_dir: PathBuf,
    /// Directory for regenerable caches (e.g. downloaded avatars).
    pub cache_dir: PathBuf,
}

impl AppDirectories {
    /// Ensures all standard application directories (including logs and recordings) exist on disk.
    pub fn ensure_all(&self) -> Result<(), PlatformError> {
        let logs = self.logs_dir();
        let recordings = self.recordings_dir();
        for dir in [
            &self.config_dir,
            &self.data_dir,
            &self.cache_dir,
            &logs,
            &recordings,
        ] {
            std::fs::create_dir_all(dir)
                .map_err(|err| PlatformError::Io(format!("create {}: {err}", dir.display())))?;
        }
        Ok(())
    }

    /// Returns the canonical path to the persisted server profile registry.
    pub fn servers_file(&self) -> PathBuf {
        self.config_dir.join("servers.json")
    }

    /// Returns the canonical path to persisted client-local application settings.
    pub fn settings_file(&self) -> PathBuf {
        self.config_dir.join("settings.json")
    }

    /// Returns the canonical path to the file-backed credential store.
    pub fn credentials_file(&self) -> PathBuf {
        self.data_dir.join("credentials.json")
    }

    /// Returns the canonical path to local ZephyrPass cloud-sync cursor metadata.
    pub fn sync_state_file(&self) -> PathBuf {
        self.data_dir.join("sync_state.json")
    }

    /// Returns the canonical cache directory for downloaded avatar images.
    pub fn avatars_dir(&self) -> PathBuf {
        self.cache_dir.join("avatars")
    }

    /// Returns the canonical directory for rotated diagnostic and crash log files.
    pub fn logs_dir(&self) -> PathBuf {
        self.data_dir.join("logs")
    }

    /// Returns the default client-local directory for saved Ogg Opus voice channel recordings.
    pub fn recordings_dir(&self) -> PathBuf {
        self.data_dir.join("recordings")
    }

    /// Returns the client-local directory for imported custom workspace background images.
    pub fn backgrounds_dir(&self) -> PathBuf {
        self.data_dir.join("backgrounds")
    }
}

/// Platform capability resolving OS-standard config, data, and cache directories.
pub trait StoragePaths: Send + Sync + 'static {
    /// Returns the resolved [`AppDirectories`] for the current user session.
    fn directories(&self) -> Result<AppDirectories, PlatformError>;
}

/// Cross-platform default [`StoragePaths`] implementation using standard OS environment variables
/// (`APPDATA`/`LOCALAPPDATA` on Windows, `~/Library` on macOS, XDG Base Directory on Linux).
///
/// Supports overriding the entire root directory via `ZEPHYRVOX_DATA_DIR` for portable runs or
/// isolated multi-instance testing.
#[derive(Debug, Default)]
pub struct DefaultStoragePaths;

impl StoragePaths for DefaultStoragePaths {
    fn directories(&self) -> Result<AppDirectories, PlatformError> {
        if let Ok(override_root) = std::env::var("ZEPHYRVOX_DATA_DIR") {
            let root = PathBuf::from(override_root);
            return Ok(AppDirectories {
                config_dir: root.join("config"),
                data_dir: root.join("data"),
                cache_dir: root.join("cache"),
            });
        }

        #[cfg(target_os = "windows")]
        {
            let roaming = std::env::var_os("APPDATA")
                .map(PathBuf::from)
                .ok_or_else(|| {
                    PlatformError::Storage("APPDATA environment variable unset".into())
                })?;
            let local = std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|| roaming.clone());
            Ok(AppDirectories {
                config_dir: roaming.join(APP_DIR_NAME),
                data_dir: local.join(APP_DIR_NAME),
                cache_dir: local.join(APP_DIR_NAME).join("Cache"),
            })
        }

        #[cfg(target_os = "macos")]
        {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .ok_or_else(|| PlatformError::Storage("HOME environment variable unset".into()))?;
            let app_support = home
                .join("Library")
                .join("Application Support")
                .join(APP_DIR_NAME);
            Ok(AppDirectories {
                config_dir: app_support.clone(),
                data_dir: app_support,
                cache_dir: home.join("Library").join("Caches").join(APP_DIR_NAME),
            })
        }

        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .ok_or_else(|| PlatformError::Storage("HOME environment variable unset".into()))?;
            let slug = "zephyrvox";
            let config_base = std::env::var_os("XDG_CONFIG_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".config"));
            let data_base = std::env::var_os("XDG_DATA_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".local").join("share"));
            let cache_base = std::env::var_os("XDG_CACHE_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".cache"));
            Ok(AppDirectories {
                config_dir: config_base.join(slug),
                data_dir: data_base.join(slug),
                cache_dir: cache_base.join(slug),
            })
        }
    }
}

/// Deterministic [`StoragePaths`] rooted at a caller-supplied directory (for tests and sandboxes).
#[derive(Debug, Clone)]
pub struct FixedStoragePaths {
    root: PathBuf,
}

impl FixedStoragePaths {
    /// Creates a [`FixedStoragePaths`] anchored under `root`.
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            root: root.as_ref().to_path_buf(),
        }
    }
}

impl StoragePaths for FixedStoragePaths {
    fn directories(&self) -> Result<AppDirectories, PlatformError> {
        Ok(AppDirectories {
            config_dir: self.root.join("config"),
            data_dir: self.root.join("data"),
            cache_dir: self.root.join("cache"),
        })
    }
}

/// Atomically writes `bytes` to `path` via a unique sibling temp file, `sync_all`, and bounded
/// rename retries (handling transient antivirus/indexing locks on Windows).
///
/// When `restricted_mode` is `true`, creates the temp file with `0600` permissions on Unix so
/// sensitive payloads (such as auth tokens) are never briefly world-readable.
pub fn write_file_atomic(
    path: &Path,
    bytes: &[u8],
    restricted_mode: bool,
) -> Result<(), PlatformError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|err| PlatformError::Io(format!("create {}: {err}", parent.display())))?;
    }

    let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("state");
    let tmp_path = path.with_file_name(format!(".{file_name}.{pid}.{seq}.tmp"));

    {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        if restricted_mode {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(0o600);
        }
        #[cfg(not(unix))]
        let _ = restricted_mode;

        let mut file = opts
            .open(&tmp_path)
            .map_err(|err| PlatformError::Io(format!("create {}: {err}", tmp_path.display())))?;
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(|err| {
                let _ = std::fs::remove_file(&tmp_path);
                PlatformError::Io(format!("write {}: {err}", tmp_path.display()))
            })?;
    }

    let mut last_err = None;
    for attempt in 0..RENAME_RETRY_ATTEMPTS {
        match std::fs::rename(&tmp_path, path) {
            Ok(()) => return Ok(()),
            Err(err) if attempt + 1 < RENAME_RETRY_ATTEMPTS => {
                last_err = Some(err);
                std::thread::sleep(RENAME_RETRY_DELAY);
            }
            Err(err) => {
                last_err = Some(err);
            }
        }
    }
    let _ = std::fs::remove_file(&tmp_path);
    let err = last_err.expect("rename retry loop runs at least once");
    Err(PlatformError::Io(format!(
        "rename {} -> {}: {err}",
        tmp_path.display(),
        path.display()
    )))
}
