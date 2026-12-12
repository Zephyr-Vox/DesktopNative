//! Binary entry point for ZephyrVox DesktopNative.

extern crate rust_i18n;

#[cfg(not(any(feature = "live-runtime", feature = "mock-runtime")))]
compile_error!(
    "At least one runtime feature must be enabled: `live-runtime` (default) or `mock-runtime`."
);

pub mod app;
pub mod audio;
pub mod fonts;
pub mod i18n;
pub mod platform;
pub mod ui;

use crate::app::AppStore;
use crate::fonts::{apply_global_font, load_embedded_fonts};
use crate::i18n::{AppLocale, set_app_locale};
use crate::platform::PlatformWindowHost;
use crate::ui::dialogs::handle_window_close_request;
use crate::ui::tokens::{
    WINDOW_DEFAULT_HEIGHT, WINDOW_DEFAULT_WIDTH, WINDOW_MIN_HEIGHT, WINDOW_MIN_WIDTH,
};
use crate::ui::{RootView, bind_keys};
use client_core::runtime::{RuntimeChannels, RuntimeHandle};
use client_platform::PlatformBundle;
use gpui_kit::component::{Theme, ThemeMode, TitleBar};
use gpui_kit::{
    App, AppContext as _, Bounds, Entity, QuitMode, Size, TaskExt as _, WindowBounds,
    WindowDecorations, WindowOptions,
};
use std::rc::Rc;
use std::sync::Arc;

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

            // Keep the process alive when windows close explicitly so native system tray backends
            // can destroy and reopen the UI window while voice and WebSocket state stay resident.
            cx.set_quit_mode(QuitMode::Explicit);

            // Resolve OS platform capabilities and spawn the compile-time/CLI selected runtime.
            let platform = PlatformBundle::for_current_os();
            let tray = Arc::clone(&platform.tray);
            let (runtime, channels) = spawn_active_runtime(platform);

            // Create the central app-scoped store so its lifecycle outlives any individual window.
            let store = cx.new(|cx| {
                AppStore::new(
                    runtime,
                    channels,
                    Rc::new(PlatformWindowHost::new(tray)),
                    initial_locale,
                    cx,
                )
            });

            open_main_window(store, cx);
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

// Opens (or reopens after a future tray hide) the main desktop window bound to `store` and
// registers the cross-platform close interception hook.
fn open_main_window(store: Entity<AppStore>, cx: &mut App) {
    let bounds = Bounds::centered(
        None,
        Size::new(WINDOW_DEFAULT_WIDTH, WINDOW_DEFAULT_HEIGHT),
        cx,
    );
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(Size::new(WINDOW_MIN_WIDTH, WINDOW_MIN_HEIGHT)),
        window_decorations: Some(WindowDecorations::Client),
        app_id: Some("com.zephyrvox.client".to_string()),
        ..TitleBar::window_options()
    };

    gpui_kit::open_window(options, cx, move |window, cx| {
        window.set_window_title("ZephyrVox");
        let close_store = store.clone();
        window.on_window_should_close(cx, move |window, cx| {
            handle_window_close_request(&close_store, window, cx);
            false
        });
        cx.new(|cx| RootView::new(store, window, cx))
    })
    .detach_and_log_err(cx);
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
                        && !source.contains("tokio::"),
                    "headless crate boundary violation in {}",
                    file.display()
                );
            }
        }
    }
}
