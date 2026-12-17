//! Startup console window visibility control (Windows).
//!
//! On Windows, `desktop-native` is built with `windows_subsystem = "windows"` so normal launches
//! never flash an unwanted terminal window when hidden. When the user disables hiding the startup
//! console in Developer & Debug settings (or launches with `--console`), this module dynamically
//! allocates a UTF-8 + VT-enabled console window at startup or live at runtime, and detaches/closes
//! it cleanly when hidden again.

/// Returns `true` on platforms where the OS supports toggling an attached startup console window.
pub const fn is_startup_console_control_supported() -> bool {
    cfg!(target_os = "windows")
}

/// Applies the user's startup console visibility preference (`true` = hidden, `false` = visible).
///
/// On Windows, takes effect immediately via Win32 console allocation/detachment; on other
/// operating systems this is a safe no-op.
pub fn apply_hide_startup_console(hide: bool) {
    #[cfg(target_os = "windows")]
    {
        crate::windows::console::apply_hide_startup_console(hide);
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = hide;
    }
}
