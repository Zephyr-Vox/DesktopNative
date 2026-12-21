//! External 2-weight MiSans font loader and global theme typography registration.
//!
//! Font files (`MiSans-Medium.otf` and `MiSans-Bold.otf`, subsetted to cover Latin, common
//! symbols, punctuation, Kana, and GB2312 Chinese) are distributed externally under
//! `<resources>/fonts/` so they do not bloat the main executable's `.rodata` section. Rare
//! characters outside the subset fall back seamlessly to native OS system fonts.

use client_core::model::UiScalePreference;
use client_platform::resolve_resource_file;
use gpui_kit::component::Theme;
use gpui_kit::{App, Font, FontFallbacks, FontFeatures, FontStyle, FontWeight, px};
use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, Ordering};

/// Primary bundled font family covering Latin and common Simplified Chinese glyphs.
pub const APP_FONT_FAMILY: &str = "MiSans";

/// Base UI font size (`1rem`) at 100% scale, matching `gpui-component`'s theme default.
pub const BASE_FONT_SIZE_PX: f32 = 16.0;

/// Base monospace font size at 100% scale, matching `gpui-component`'s theme default.
pub const BASE_MONO_FONT_SIZE_PX: f32 = 13.0;

/// Base component corner radius at 100% scale, matching `gpui-component`'s theme default.
pub const BASE_RADIUS_PX: f32 = 6.0;

/// Base large surface corner radius at 100% scale, matching `gpui-component`'s theme default.
pub const BASE_RADIUS_LG_PX: f32 = 8.0;

// External 2-weight MiSans OpenType filenames located under `<resources>/fonts/`.
const EXTERNAL_FONT_PATHS: [&str; 2] = ["fonts/MiSans-Medium.otf", "fonts/MiSans-Bold.otf"];

// Records whether at least one external MiSans face was successfully registered at startup.
static EXTERNAL_FONTS_LOADED: AtomicBool = AtomicBool::new(false);

// Returns OS-native fallback families for rare CJK / extended scripts outside the MiSans subset,
// and as the primary UI family when external font files are absent.
fn platform_fallback_fonts() -> &'static [&'static str] {
    #[cfg(target_os = "windows")]
    {
        &["Microsoft YaHei UI", "Segoe UI"]
    }
    #[cfg(target_os = "macos")]
    {
        &["PingFang SC", ".AppleSystemUIFont"]
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        &["Noto Sans CJK SC", "Noto Sans", "DejaVu Sans"]
    }
}

// Returns the active primary UI font family (`MiSans` when loaded, otherwise the OS default).
fn active_primary_font_family() -> &'static str {
    if EXTERNAL_FONTS_LOADED.load(Ordering::Acquire) {
        APP_FONT_FAMILY
    } else {
        platform_fallback_fonts()[0]
    }
}

/// Loads the external 2-weight MiSans font files from `<resources>/fonts/` and registers them
/// with the GPUI text system.
///
/// Call this before [`gpui_kit::init`] so GPUI's global typography resolves `MiSans`
/// deterministically. Passing owned buffers ensures temporary read allocations are freed
/// immediately after the OS font loader ingests them. Missing font files log a warning and
/// fall back cleanly to native OS UI fonts.
pub fn load_external_fonts(cx: &App) {
    let mut loaded_blobs: Vec<Cow<'static, [u8]>> = Vec::with_capacity(EXTERNAL_FONT_PATHS.len());

    for rel_path in EXTERNAL_FONT_PATHS {
        let Some(path) = resolve_resource_file(rel_path) else {
            tracing::warn!(
                target: "desktop_native::fonts",
                path = rel_path,
                "external font file not found; falling back to system fonts if unavailable"
            );
            continue;
        };
        match std::fs::read(&path) {
            Ok(bytes) => loaded_blobs.push(Cow::Owned(bytes)),
            Err(err) => {
                tracing::warn!(
                    target: "desktop_native::fonts",
                    path = %path.display(),
                    %err,
                    "failed to read external font file"
                );
            }
        }
    }

    if loaded_blobs.len() < EXTERNAL_FONT_PATHS.len() {
        EXTERNAL_FONTS_LOADED.store(false, Ordering::Release);
        return;
    }

    match cx.text_system().add_fonts(loaded_blobs) {
        Ok(()) => {
            EXTERNAL_FONTS_LOADED.store(true, Ordering::Release);
        }
        Err(err) => {
            EXTERNAL_FONTS_LOADED.store(false, Ordering::Release);
            tracing::error!(
                target: "desktop_native::fonts",
                "failed to register external MiSans fonts: {err:#}"
            );
        }
    }
}

/// Builds the root [`Font`] descriptor using [`APP_FONT_FAMILY`] (when loaded) with an explicit
/// OS-native fallback chain for rare characters outside the MiSans subset.
pub fn app_root_font() -> Font {
    let primary = active_primary_font_family();
    let mut fallbacks = Vec::with_capacity(1 + platform_fallback_fonts().len());
    fallbacks.push(primary.to_string());
    for &family in platform_fallback_fonts() {
        if family != primary {
            fallbacks.push(family.to_string());
        }
    }
    Font {
        family: primary.into(),
        features: FontFeatures::default(),
        fallbacks: Some(FontFallbacks::from_fonts(fallbacks)),
        weight: FontWeight::NORMAL,
        style: FontStyle::Normal,
    }
}

/// Applies the active primary font family and UI scale globally to `gpui-component` and
/// `gpui-base` theme tokens, refreshing all open windows.
pub fn apply_global_typography(scale: UiScalePreference, cx: &mut App) {
    let family = active_primary_font_family();
    let factor = scale.factor();
    Theme::update(cx, |theme| {
        theme.font_family = family.into();
        theme.mono_font_family = family.into();
        theme.font_size = px(BASE_FONT_SIZE_PX * factor);
        theme.mono_font_size = px(BASE_MONO_FONT_SIZE_PX * factor);
        theme.radius = px(BASE_RADIUS_PX * factor);
        theme.radius_lg = px(BASE_RADIUS_LG_PX * factor);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_misans_font_files_have_valid_opentype_headers() {
        for rel_path in EXTERNAL_FONT_PATHS {
            let path = resolve_resource_file(rel_path)
                .unwrap_or_else(|| panic!("expected external font file at {rel_path}"));
            let bytes = std::fs::read(&path).expect("read external font");
            assert!(
                bytes.starts_with(b"OTTO"),
                "expected CFF OpenType header in {}",
                path.display()
            );
            assert!(
                bytes.windows(4).any(|w| w == b"tnum"),
                "expected tabular-numeral (`tnum`) OpenType feature in {}",
                path.display()
            );
        }
    }
}
