//! Binary entry point for ZephyrVox DesktopNative.

extern crate rust_i18n;

pub mod app;
pub mod audio;
pub mod fonts;
pub mod i18n;
pub mod mock;
pub mod model;
pub mod platform;
pub mod runtime;
pub mod ui;

use crate::app::AppStore;
use crate::fonts::{apply_global_font, load_embedded_fonts};
use crate::i18n::{AppLocale, set_app_locale};
use crate::mock::MockRuntime;
use crate::platform::UiShellWindowHost;
use crate::ui::dialogs::handle_window_close_request;
use crate::ui::tokens::{
    WINDOW_DEFAULT_HEIGHT, WINDOW_DEFAULT_WIDTH, WINDOW_MIN_HEIGHT, WINDOW_MIN_WIDTH,
};
use crate::ui::{RootView, bind_keys};
use gpui_kit::component::{Theme, ThemeMode, TitleBar};
use gpui_kit::{
    App, AppContext as _, Bounds, Entity, QuitMode, Size, TaskExt as _, WindowBounds,
    WindowDecorations, WindowOptions,
};
use std::rc::Rc;

rust_i18n::i18n!("locales", fallback = "en");

fn main() {
    // Initialize lightweight development tracing subscriber.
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

            // Keep the process alive when windows close explicitly so a future tray runtime can
            // destroy and reopen the UI window while voice and WebSocket state stay resident.
            cx.set_quit_mode(QuitMode::Explicit);

            // Spawn the active runtime implementation (MockRuntime for offline UI development;
            // swap to the real Tokio + RustSDK + AudioKit runtime here when ready).
            let (runtime, channels) = MockRuntime::spawn();

            // Create the central app-scoped store so its lifecycle outlives any individual window.
            let store = cx.new(|cx| {
                AppStore::new(
                    runtime,
                    channels,
                    Rc::new(UiShellWindowHost),
                    initial_locale,
                    cx,
                )
            });

            open_main_window(store, cx);
        });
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
