//! Binary entry point for ZephyrVox DesktopNative.

#![cfg_attr(all(target_os = "windows", not(test)), windows_subsystem = "windows")]

extern crate rust_i18n;

#[cfg(not(any(feature = "live-runtime", feature = "mock-runtime")))]
compile_error!(
    "At least one runtime feature must be enabled: `live-runtime` (default) or `mock-runtime`."
);

pub mod app;
pub mod assets;
pub mod fonts;
pub mod i18n;
pub mod logging;
pub mod platform;
pub mod ui;

use crate::assets::AppAssets;
use crate::fonts::{apply_global_typography, load_external_fonts};
use crate::i18n::{detect_system_locale, set_app_locale};
use crate::platform::DesktopSession;
use crate::ui::bind_keys;
use client_core::model::{DEFAULT_HIDE_STARTUP_CONSOLE, UiScalePreference};
use client_core::runtime::{RuntimeChannels, RuntimeHandle};
use client_platform::{
    DefaultStoragePaths, PlatformBundle, PlatformError, SingleInstanceGuard, StoragePaths as _,
};
use gpui_kit::component::{Theme, ThemeMode};

rust_i18n::i18n!("locales", fallback = "en");

fn main() {
    #[cfg(target_os = "windows")]
    velopack::VelopackApp::build()
        .set_auto_apply_on_startup(true)
        .set_app_user_model_id("ZephyrVox.Desktop")
        .on_before_uninstall_fast_callback(|_| {
            client_platform::cleanup_all_user_data_and_registry();
        })
        .run();

    let dirs = DefaultStoragePaths.directories().ok();

    // Enforce single-instance execution in release builds before opening the startup console or
    // log files so secondary launches forward their activation payload and exit silently.
    #[cfg(not(debug_assertions))]
    let (single_instance, single_instance_err) =
        match acquire_release_single_instance(dirs.as_ref()) {
            ReleaseLockOutcome::Primary { guard, error } => (guard, error),
            ReleaseLockOutcome::ExitSecondary => return,
        };
    #[cfg(debug_assertions)]
    let (single_instance, single_instance_err): (
        Option<SingleInstanceGuard>,
        Option<PlatformError>,
    ) = (None, None);

    // Apply persisted Windows startup console visibility (unless `--console` explicitly requests it)
    // before initializing logging so early startup logs immediately reach the console when shown.
    let hide_startup_console =
        read_initial_hide_startup_console(dirs.as_ref().map(|d| d.settings_file()).as_deref());
    client_platform::apply_hide_startup_console(hide_startup_console);

    // Initialize non-blocking rotating file + stderr logging and crash-capturing panic hook.
    let logs_dir = dirs
        .map(|dirs| dirs.logs_dir())
        .unwrap_or_else(|| std::env::temp_dir().join("ZephyrVox").join("logs"));
    let _logging_guard = logging::init_logging(logs_dir);

    if let Some(err) = single_instance_err {
        tracing::warn!(
            target: "desktop_native",
            %err,
            "single-instance lock unavailable; continuing startup"
        );
    }

    // Detect initial UI locale from OS preferences while preserving `en` as fallback.
    let initial_locale = detect_system_locale();

    // Launch GPUI application with the trimmed on-demand Lucide icon bundle.
    gpui_kit::application()
        .with_assets(AppAssets)
        .run(move |cx| {
            // Register external 2-weight MiSans fonts before GPUI Kit probes typography.
            load_external_fonts(cx);

            // Merge application translations with `gpui-component` built-in locales.
            use gpui_kit::component as gpui_component;
            rust_i18n::extend!(gpui_component);

            // Initialize GPUI Kit, smooth wheel plugin, custom themes, default dark mode,
            // typography, locale, and keybindings.
            gpui_kit::init(cx);
            crate::ui::smooth_scroll::register_smooth_scroll(cx);
            crate::ui::theme::register_app_themes(cx);
            Theme::change(ThemeMode::Dark, None, cx);
            apply_global_typography(UiScalePreference::default(), cx);
            set_app_locale(initial_locale);
            bind_keys(cx);

            DesktopSession::launch(
                PlatformBundle::for_current_os(),
                initial_locale,
                single_instance,
                spawn_active_runtime,
                cx,
            );
        });
}

// Outcome of attempting to acquire the release-only single-instance lock during startup.
#[cfg(not(debug_assertions))]
enum ReleaseLockOutcome {
    Primary {
        guard: Option<SingleInstanceGuard>,
        error: Option<PlatformError>,
    },
    ExitSecondary,
}

// Acquires the single-instance lock scoped to the active data directory in release builds.
#[cfg(not(debug_assertions))]
fn acquire_release_single_instance(
    dirs: Option<&client_platform::AppDirectories>,
) -> ReleaseLockOutcome {
    let scope = dirs
        .map(|dirs| client_platform::SingleInstanceScope::for_data_dir(&dirs.data_dir))
        .unwrap_or_else(client_platform::SingleInstanceScope::default_for_current_os);
    let activation = client_platform::SingleInstanceActivation::from_current_env();

    match client_platform::acquire_single_instance(&scope, &activation) {
        Ok(client_platform::SingleInstanceAcquire::Primary(guard)) => ReleaseLockOutcome::Primary {
            guard: Some(guard),
            error: None,
        },
        Ok(client_platform::SingleInstanceAcquire::Secondary { .. }) => {
            ReleaseLockOutcome::ExitSecondary
        }
        Err(err) => ReleaseLockOutcome::Primary {
            guard: None,
            error: Some(err),
        },
    }
}

// Reads `hide_startup_console` directly from persisted `settings.json` before GPUI/runtime start,
// allowing `--console` to force the startup console open for the current run.
fn read_initial_hide_startup_console(settings_path: Option<&std::path::Path>) -> bool {
    if std::env::args().any(|arg| arg == "--console") {
        return false;
    }
    let Some(path) = settings_path else {
        return DEFAULT_HIDE_STARTUP_CONSOLE;
    };
    let Ok(raw) = std::fs::read_to_string(path) else {
        return DEFAULT_HIDE_STARTUP_CONSOLE;
    };
    parse_hide_startup_console_from_json(&raw)
}

fn parse_hide_startup_console_from_json(raw: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .and_then(|root| {
            root.get("settings")
                .and_then(|s| s.get("hide_startup_console"))
                .or_else(|| root.get("hide_startup_console"))
                .and_then(|v| v.as_bool())
        })
        .unwrap_or(DEFAULT_HIDE_STARTUP_CONSOLE)
}

// Selects and spawns the active `ClientRuntime` according to enabled Cargo features and runtime
// flags (`--mock` or `ZEPHYRVOX_MOCK=1` when both `live-runtime` and `mock-runtime` are compiled).
fn spawn_active_runtime(platform: PlatformBundle) -> (RuntimeHandle, RuntimeChannels) {
    #[cfg(all(feature = "live-runtime", feature = "mock-runtime"))]
    {
        if mock_mode_requested() {
            tracing::info!(
                target: "desktop_native",
                "starting ZephyrVox DesktopNative with MockRuntime (--mock / ZEPHYRVOX_MOCK)"
            );
            drop(platform);
            return client_mock::MockRuntime::spawn();
        }
        tracing::info!(
            target: "desktop_native",
            "starting ZephyrVox DesktopNative with live SdkRuntime"
        );
        client_runtime::SdkRuntime::spawn(platform)
    }

    #[cfg(all(feature = "live-runtime", not(feature = "mock-runtime")))]
    {
        tracing::info!(
            target: "desktop_native",
            "starting ZephyrVox DesktopNative with live SdkRuntime"
        );
        client_runtime::SdkRuntime::spawn(platform)
    }

    #[cfg(all(not(feature = "live-runtime"), feature = "mock-runtime"))]
    {
        tracing::info!(
            target: "desktop_native",
            "starting ZephyrVox DesktopNative with MockRuntime (mock-only build)"
        );
        drop(platform);
        client_mock::MockRuntime::spawn()
    }
}

// Checks whether the user requested mock mode via `--mock` CLI flag or `ZEPHYRVOX_MOCK=1`.
#[cfg(all(feature = "live-runtime", feature = "mock-runtime"))]
fn mock_mode_requested() -> bool {
    if std::env::args().any(|arg| arg == "--mock") {
        return true;
    }
    std::env::var("ZEPHYRVOX_MOCK").is_ok_and(|val| {
        let lower = val.trim().to_ascii_lowercase();
        matches!(lower.as_str(), "1" | "true" | "yes" | "on")
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    fn collect_rs_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_rs_files(&path, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                out.push(path);
            }
        }
    }

    #[test]
    fn ui_and_app_layers_never_import_concrete_runtime_or_sdk_crates() {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        for rel in ["src/app", "src/ui"] {
            let mut files = Vec::new();
            collect_rs_files(&manifest_dir.join(rel), &mut files);
            assert!(!files.is_empty(), "expected rust source files under {rel}");
            for file in files {
                let source = fs::read_to_string(&file).expect("read source file");
                assert!(
                    !source.contains("client_mock")
                        && !source.contains("client_runtime")
                        && !source.contains("zephyrvox_sdk")
                        && !source.contains("audiokit")
                        && !source.contains("cpal::")
                        && !source.contains("tokio::"),
                    "UI/App boundary violation in {}: must depend only on `client_core`",
                    file.display()
                );
            }
        }
    }

    #[test]
    fn core_platform_and_mock_crates_have_zero_gpui_or_sdk_dependencies() {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        for rel in [
            "crates/client-core/src",
            "crates/client-platform/src",
            "crates/client-mock/src",
            "crates/game-catalog/src",
        ] {
            let mut files = Vec::new();
            collect_rs_files(&manifest_dir.join(rel), &mut files);
            assert!(!files.is_empty(), "expected rust source files under {rel}");
            for file in files {
                let source = fs::read_to_string(&file).expect("read source file");
                assert!(
                    !source.contains("gpui_kit")
                        && !source.contains("zephyrvox_sdk")
                        && !source.contains("audiokit")
                        && !source.contains("tokio::"),
                    "headless crate boundary violation in {}",
                    file.display()
                );
            }
        }
    }

    #[test]
    fn parse_hide_startup_console_handles_envelope_and_defaults() {
        use super::parse_hide_startup_console_from_json;
        assert!(parse_hide_startup_console_from_json("{}"));
        assert!(parse_hide_startup_console_from_json("invalid json"));
        assert!(!parse_hide_startup_console_from_json(
            r#"{"version":1,"settings":{"hide_startup_console":false}}"#
        ));
        assert!(parse_hide_startup_console_from_json(
            r#"{"version":1,"settings":{"hide_startup_console":true}}"#
        ));
    }
}
