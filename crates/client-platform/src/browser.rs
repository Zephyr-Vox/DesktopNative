//! Cross-platform external web browser launcher for OAuth 2.0 and account portal URLs.

use crate::PlatformError;

/// Opens a validated `http://` or `https://` URL in the user's default system web browser.
///
/// # Errors
///
/// Returns [`PlatformError::Native`] when the URL fails scheme/character validation or the OS
/// browser launcher cannot be invoked.
pub fn open_url(url: &str) -> Result<(), PlatformError> {
    let validated = validate_external_url(url)?;

    #[cfg(target_os = "windows")]
    {
        open_url_windows(validated)
    }
    #[cfg(target_os = "macos")]
    {
        open_url_command("open", validated)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        open_url_command("xdg-open", validated)
    }
    #[cfg(not(any(target_os = "windows", unix)))]
    {
        let _ = validated;
        Err(PlatformError::Unsupported("open_url"))
    }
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
fn open_url_command(program: &str, url: &str) -> Result<(), PlatformError> {
    std::process::Command::new(program)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|err| PlatformError::Io(format!("failed to launch `{program}`: {err}")))
}

#[cfg(target_os = "windows")]
fn open_url_windows(url: &str) -> Result<(), PlatformError> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows_core::PCWSTR;

    let verb: Vec<u16> = OsStr::new("open")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let target: Vec<u16> = OsStr::new(url)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: `verb` and `target` are NUL-terminated UTF-16 buffers alive across the call.
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(target.as_ptr()),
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
}
