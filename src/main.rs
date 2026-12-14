//! Binary entry point for ZephyrVox DesktopNative.

extern crate rust_i18n;

#[cfg(not(any(feature = "live-runtime", feature = "mock-runtime")))]
compile_error!(
    "At least one runtime feature must be enabled: `live-runtime` (default) or `mock-runtime`."
);

pub mod app;
pub mod fonts;
pub mod i18n;
pub mod platform;
pub mod ui;

use crate::fonts::{apply_global_font, load_embedded_fonts};
use crate::i18n::{AppLocale, set_app_locale};
use crate::platform::DesktopSession;
use crate::ui::bind_keys;
use client_core::runtime::{RuntimeChannels, RuntimeHandle};
use client_platform::PlatformBundle;
use gpui_kit::component::{Theme, ThemeMode};

rust_i18n::i18n!("locales", fallback = "en");

fn main() {
    // Initialize lightweight tracing subscriber honoring `RUST_LOG` (defaulting to `info`).
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .try_init();

    // Detect initial UI locale from environment while preserving `en` as fallback.
    let initial_locale = detect_initial_locale();

    // Launch GPUI application with the complete Lucide icon bundle.
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            // Register embedded MiSans (plus Noto Sans fallback) before GPUI Kit probes fonts.
            load_embedded_fonts(cx);

            // Merge application translations with `gpui-component` built-in locales.
            use gpui_kit::component as gpui_component;
            rust_i18n::extend!(gpui_component);

            // Initialize GPUI Kit, default dark theme, global font, locale, and keybindings.
            gpui_kit::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);
            apply_global_font(cx);
            set_app_locale(initial_locale);
            bind_keys(cx);

            DesktopSession::launch(
                PlatformBundle::for_current_os(),
                initial_locale,
                spawn_active_runtime,
                cx,
            );
        });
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

// Selects initial UI locale based on standard POSIX locale environment variables.
fn detect_initial_locale() -> AppLocale {
    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(value) = std::env::var(var) {
            let lower = value.to_ascii_lowercase();
            if lower.starts_with("zh") {
                return AppLocale::ZhCn;
            }
            if !lower.is_empty() && lower != "c" && lower != "posix" {
                return AppLocale::En;
            }
        }
    }
    AppLocale::En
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
                        && !source.contains("hound::")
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
}
