//! Clean uninstallation helpers removing local configuration, credentials, caches, logs, and OS
//! registry entries created by ZephyrVox.
//!
//! Designed to run inside Velopack's Windows `on_before_uninstall_fast_callback` before the
//! application initializes logging or opens any database/log file handles.

use crate::storage::APP_DIR_NAME;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;

const REMOVE_RETRY_ATTEMPTS: usize = 5;
const REMOVE_RETRY_DELAY: Duration = Duration::from_millis(100);

/// Removes all ZephyrVox user configuration, credentials, caches, logs, temporary log directories,
/// and per-user OS registry entries for a completely clean uninstall.
///
/// Only runs against standard OS-managed `ZephyrVox` leaf directories (never modifying parent
/// folders or arbitrary `ZEPHYRVOX_DATA_DIR` overrides). Best-effort: individual missing paths or
/// transient OS errors never panic.
pub fn cleanup_all_user_data_and_registry() {
    let dirs = standard_uninstall_directories();
    cleanup_directories(&dirs);

    #[cfg(target_os = "windows")]
    crate::windows::uninstall::cleanup_windows_registry();
}

// Resolves the canonical OS user directories owned by ZephyrVox (config, data/credentials/logs,
// cache, and temp fallback logs).
fn standard_uninstall_directories() -> Vec<PathBuf> {
    let mut dirs = Vec::with_capacity(4);

    #[cfg(target_os = "windows")]
    {
        if let Some(roaming) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            push_unique(&mut dirs, PathBuf::from(roaming).join(APP_DIR_NAME));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            push_unique(&mut dirs, PathBuf::from(local).join(APP_DIR_NAME));
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        use crate::storage::StoragePaths as _;
        if let Ok(app_dirs) = crate::storage::DefaultStoragePaths.directories() {
            push_unique(&mut dirs, app_dirs.config_dir);
            push_unique(&mut dirs, app_dirs.data_dir);
            push_unique(&mut dirs, app_dirs.cache_dir);
        }
    }

    push_unique(&mut dirs, std::env::temp_dir().join(APP_DIR_NAME));
    dirs
}

// Deletes each candidate directory with bounded retry backoff, refusing any path whose final
// segment does not match `APP_DIR_NAME` (case-insensitive) as an extra safety guard.
fn cleanup_directories(dirs: &[PathBuf]) {
    for dir in dirs {
        if !is_safe_app_leaf_dir(dir) {
            continue;
        }
        remove_dir_all_with_retry(dir);
    }
}

fn is_safe_app_leaf_dir(dir: &Path) -> bool {
    dir.file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|name| name.eq_ignore_ascii_case(APP_DIR_NAME))
}

fn remove_dir_all_with_retry(dir: &Path) {
    for attempt in 0..REMOVE_RETRY_ATTEMPTS {
        if !dir.exists() {
            return;
        }
        match std::fs::remove_dir_all(dir) {
            Ok(()) => return,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) if attempt + 1 < REMOVE_RETRY_ATTEMPTS => {
                std::thread::sleep(REMOVE_RETRY_DELAY);
            }
            Err(_) => return,
        }
    }
}

fn push_unique(dirs: &mut Vec<PathBuf>, candidate: PathBuf) {
    if !dirs.iter().any(|existing| existing == &candidate) {
        dirs.push(candidate);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn cleanup_directories_removes_zephyrvox_leaves_and_refuses_unrelated_paths() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!("zv-uninstall-test-{nonce}"));
        let app_dir = root.join("ZephyrVox");
        let other_dir = root.join("OtherApp");
        std::fs::create_dir_all(app_dir.join("logs")).unwrap();
        std::fs::create_dir_all(app_dir.join("Cache/avatars")).unwrap();
        std::fs::create_dir_all(&other_dir).unwrap();
        std::fs::write(app_dir.join("settings.json"), b"{}").unwrap();
        std::fs::write(app_dir.join("logs/latest.log"), b"log").unwrap();
        std::fs::write(other_dir.join("keep.txt"), b"keep").unwrap();

        cleanup_directories(&[app_dir.clone(), other_dir.clone()]);

        assert!(!app_dir.exists(), "ZephyrVox leaf dir should be removed");
        assert!(
            other_dir.join("keep.txt").is_file(),
            "unrelated directory must never be touched"
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
