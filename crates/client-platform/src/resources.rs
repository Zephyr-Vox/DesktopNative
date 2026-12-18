//! External sidecar resource path resolution for multi-file desktop distributions.
//!
//! Locates runtime assets (such as fonts and UI sound cues) outside the main executable so
//! binary size stays lean while supporting both packaged sidecar layouts (`<exe_dir>/resources`)
//! and local workspace `cargo run` / `cargo test` execution.

use std::path::{Path, PathBuf};

/// Environment variable overriding the root directory for external application resources.
pub const RESOURCES_DIR_ENV: &str = "ZEPHYRVOX_RESOURCES_DIR";

/// Returns candidate resource root directories in priority order:
/// 1. `ZEPHYRVOX_RESOURCES_DIR` (when set and non-empty).
/// 2. `<current_exe_dir>/resources` and `<current_exe_dir>/assets`.
/// 3. `<current_dir>/resources` and `<current_dir>/assets`.
/// 4. Workspace `assets/` directory resolved from compile-time `CARGO_MANIFEST_DIR`.
pub fn resource_root_candidates() -> Vec<PathBuf> {
    let mut roots = Vec::with_capacity(6);

    if let Some(override_dir) = std::env::var_os(RESOURCES_DIR_ENV).filter(|v| !v.is_empty()) {
        push_unique(&mut roots, PathBuf::from(override_dir));
    }

    if let Ok(exe_path) = std::env::current_exe()
        && let Some(exe_dir) = exe_path.parent()
    {
        push_unique(&mut roots, exe_dir.join("resources"));
        push_unique(&mut roots, exe_dir.join("assets"));
    }

    if let Ok(cwd) = std::env::current_dir() {
        push_unique(&mut roots, cwd.join("resources"));
        push_unique(&mut roots, cwd.join("assets"));
    }

    // Fallback to the workspace `assets/` folder for debug `cargo run` and `cargo test` runs.
    #[cfg(debug_assertions)]
    {
        let workspace_assets = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("assets");
        push_unique(&mut roots, workspace_assets);
    }

    roots
}

/// Resolves a relative resource file path (for example `"fonts/MiSans-Medium.otf"` or
/// `"audio/mic-mute.opus"`) against [`resource_root_candidates`], returning the first existing
/// regular file.
pub fn resolve_resource_file(relative_path: impl AsRef<Path>) -> Option<PathBuf> {
    resolve_resource_file_in(&resource_root_candidates(), relative_path.as_ref())
}

// Resolves `relative_path` against an explicit list of candidate root directories, rejecting
// empty paths, absolute/drive-prefixed paths, and parent-directory traversal segments.
fn resolve_resource_file_in(roots: &[PathBuf], relative_path: &Path) -> Option<PathBuf> {
    if relative_path.as_os_str().is_empty()
        || !relative_path.components().all(|c| {
            matches!(
                c,
                std::path::Component::Normal(_) | std::path::Component::CurDir
            )
        })
    {
        return None;
    }
    for root in roots {
        let candidate = root.join(relative_path);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn push_unique(roots: &mut Vec<PathBuf>, candidate: PathBuf) {
    if !roots.iter().any(|existing| existing == &candidate) {
        roots.push(candidate);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn resolve_prefers_earlier_roots_and_rejects_traversal() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base = std::env::temp_dir().join(format!("zv-resources-test-{nonce}"));
        let primary = base.join("resources");
        let fallback = base.join("assets");
        std::fs::create_dir_all(primary.join("audio")).unwrap();
        std::fs::create_dir_all(fallback.join("audio")).unwrap();
        std::fs::write(primary.join("audio/a.opus"), b"primary").unwrap();
        std::fs::write(fallback.join("audio/a.opus"), b"fallback").unwrap();
        std::fs::write(fallback.join("audio/b.opus"), b"fallback-only").unwrap();

        let roots = vec![primary.clone(), fallback.clone()];
        assert_eq!(
            resolve_resource_file_in(&roots, Path::new("audio/a.opus")),
            Some(primary.join("audio/a.opus"))
        );
        assert_eq!(
            resolve_resource_file_in(&roots, Path::new("audio/b.opus")),
            Some(fallback.join("audio/b.opus"))
        );
        assert_eq!(
            resolve_resource_file_in(&roots, Path::new("audio/missing.opus")),
            None
        );
        assert_eq!(
            resolve_resource_file_in(&roots, Path::new("../audio/a.opus")),
            None
        );

        let _ = std::fs::remove_dir_all(&base);
    }
}
