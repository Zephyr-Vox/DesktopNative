//! Windows registry cleanup executed during Velopack's pre-uninstall fast callback.

use crate::storage::APP_DIR_NAME;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RegDeleteKeyValueW, RegDeleteTreeW};
use windows::core::PCWSTR;

fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Removes per-user Windows Registry values and keys created by or reserved for ZephyrVox
/// (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run\ZephyrVox` and `HKCU\Software\ZephyrVox`).
pub(crate) fn cleanup_windows_registry() {
    let run_subkey = wide_null(r"Software\Microsoft\Windows\CurrentVersion\Run");
    let app_value = wide_null(APP_DIR_NAME);
    let app_subkey = wide_null(&format!(r"Software\{APP_DIR_NAME}"));

    // SAFETY: `HKEY_CURRENT_USER` is a predefined Win32 registry root handle and all wide string
    // buffers remain NUL-terminated for the duration of each synchronous call.
    unsafe {
        let _ = RegDeleteKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(run_subkey.as_ptr()),
            PCWSTR(app_value.as_ptr()),
        );
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(app_subkey.as_ptr()));
    }
}
