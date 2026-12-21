//! Cross-platform OS shell launchers for external URLs and local files/directories.

use crate::PlatformError;
use std::ffi::OsStr;
use std::path::Path;

/// Opens a validated `http://` or `https://` URL in the user's default system web browser.
///
/// On Windows, `ShellExecuteW` executes on a dedicated short-lived STA thread so it always runs
/// inside a pristine STA COM apartment and can never pump a caller's GUI message loop.
///
/// # Errors
///
/// Returns [`PlatformError::Native`] when the URL fails scheme/character validation or the OS
/// browser launcher cannot be invoked.
pub fn open_url(url: &str) -> Result<(), PlatformError> {
    let validated = validate_external_url(url)?;
    open_os_target(OsStr::new(validated), "open_url")
}

/// Opens a local file or directory in the operating system's default handler / file manager.
///
/// On Windows, `ShellExecuteW` executes on a dedicated short-lived STA thread so it always runs
/// inside a pristine STA COM apartment and can never pump a caller's GUI message loop.
///
/// # Errors
///
/// Returns [`PlatformError::Native`] when `path` is empty or contains invalid bytes, or when the
/// OS launcher fails.
pub fn open_path(path: &Path) -> Result<(), PlatformError> {
    let target = validate_local_path(path)?;
    open_os_target(target, "open_path")
}

fn open_os_target(target: &OsStr, capability: &'static str) -> Result<(), PlatformError> {
    #[cfg(target_os = "windows")]
    {
        let _ = capability;
        open_target_windows(target)
    }
    #[cfg(target_os = "macos")]
    {
        let _ = capability;
        open_target_command("open", target)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = capability;
        open_target_command("xdg-open", target)
    }
    #[cfg(not(any(target_os = "windows", unix)))]
    {
        let _ = target;
        Err(PlatformError::Unsupported(capability))
    }
}

fn validate_local_path(path: &Path) -> Result<&OsStr, PlatformError> {
    let raw = path.as_os_str();
    if raw.is_empty() {
        return Err(PlatformError::Native(
            "local path to open must not be empty".to_owned(),
        ));
    }
    if raw.as_encoded_bytes().contains(&0) {
        return Err(PlatformError::Native(
            "local path to open contains NUL byte".to_owned(),
        ));
    }
    Ok(raw)
}

fn validate_external_url(raw: &str) -> Result<&str, PlatformError> {
    if raw.bytes().any(|b| b.is_ascii_control()) {
        return Err(PlatformError::Native(
            "external URL contains control characters".to_owned(),
        ));
    }
    let trimmed = raw.trim();
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .ok_or_else(|| {
            PlatformError::Native("external URL must use http:// or https://".to_owned())
        })?;
    if rest.is_empty() || trimmed.bytes().any(|b| b.is_ascii_whitespace()) {
        return Err(PlatformError::Native(
            "external URL contains invalid or whitespace characters".to_owned(),
        ));
    }
    Ok(trimmed)
}

#[cfg(unix)]
fn open_target_command(program: &str, target: &OsStr) -> Result<(), PlatformError> {
    std::process::Command::new(program)
        .arg(target)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|err| PlatformError::Io(format!("failed to launch `{program}`: {err}")))
}

#[cfg(target_os = "windows")]
fn open_target_windows(target: &OsStr) -> Result<(), PlatformError> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    };
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows_core::PCWSTR;

    struct ComStaGuard(bool);

    impl ComStaGuard {
        fn enter() -> Self {
            // SAFETY: Initializes a clean COM STA apartment on a fresh dedicated thread for
            // `ShellExecuteW` as recommended by Microsoft Shell documentation.
            let hr =
                unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
            Self(hr.is_ok())
        }
    }

    impl Drop for ComStaGuard {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: Balances a successful `CoInitializeEx` call on this exact thread.
                unsafe { CoUninitialize() };
            }
        }
    }

    let target_wide: Vec<u16> = target.encode_wide().chain(std::iter::once(0)).collect();

    // Run `ShellExecuteW` on a fresh short-lived STA thread rather than a shared thread-pool
    // worker (which may already be initialized as MTA) or a GUI thread (where `ShellExecuteW`'s
    // internal message pump could re-enter GPUI's active `App` borrow).
    let handle = std::thread::Builder::new()
        .name("zv-shell-open".to_owned())
        .spawn(move || {
            let _com = ComStaGuard::enter();
            let verb: Vec<u16> = OsStr::new("open")
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();

            // SAFETY: `verb` and `target_wide` are NUL-terminated UTF-16 buffers alive across the call.
            let result = unsafe {
                ShellExecuteW(
                    None,
                    PCWSTR(verb.as_ptr()),
                    PCWSTR(target_wide.as_ptr()),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    SW_SHOWNORMAL,
                )
            };
            if (result.0 as isize) <= 32 {
                return Err(PlatformError::Native(format!(
                    "ShellExecuteW failed with code {}",
                    result.0 as isize
                )));
            }
            Ok(())
        })
        .map_err(|err| {
            PlatformError::Io(format!("failed to spawn shell launcher thread: {err}"))
        })?;

    handle
        .join()
        .map_err(|_| PlatformError::Native("shell launcher thread panicked".to_owned()))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_only_clean_http_and_https_urls() {
        assert_eq!(
            validate_external_url(" https://pass.zephyrvox.top/oauth/authorize?client_id=abc "),
            Ok("https://pass.zephyrvox.top/oauth/authorize?client_id=abc")
        );
        assert_eq!(
            validate_external_url("http://127.0.0.1:8080/callback"),
            Ok("http://127.0.0.1:8080/callback")
        );
        assert!(validate_external_url("javascript:alert(1)").is_err());
        assert!(validate_external_url("file:///etc/passwd").is_err());
        assert!(validate_external_url("https://").is_err());
        assert!(validate_external_url("https://example.com/a b").is_err());
        assert!(validate_external_url("https://example.com/\n").is_err());
    }

    #[test]
    fn rejects_empty_local_path() {
        assert!(validate_local_path(Path::new("")).is_err());
        assert_eq!(
            validate_local_path(Path::new("logs")),
            Ok(OsStr::new("logs"))
        );
    }
}
