//! Embedded MiSans font bundle and global theme font registration.

use gpui_kit::component::Theme;
use gpui_kit::{App, Font, FontFallbacks, FontFeatures, FontStyle, FontWeight};
use std::borrow::Cow;

/// Primary global font family covering both Latin and Simplified Chinese glyphs.
pub const APP_FONT_FAMILY: &str = "MiSans";

/// Secondary fallback font family kept registered for GPUI's built-in default font probe
/// and extended Latin/Greek/Cyrillic coverage.
pub const FALLBACK_FONT_FAMILY: &str = "Noto Sans";

/// Embedded MiSans Medium (OS/2 weight 380, matched for CSS `400` normal body text).
const MISANS_MEDIUM: &[u8] = include_bytes!("../assets/fonts/MiSans-Medium.otf");

/// Embedded MiSans Demibold (OS/2 weight 450, matched for CSS `500` medium emphasis).
const MISANS_DEMIBOLD: &[u8] = include_bytes!("../assets/fonts/MiSans-Demibold.otf");

/// Embedded MiSans Bold (OS/2 weight 630, matched for CSS `600`/`700` headings and emphasis).
const MISANS_BOLD: &[u8] = include_bytes!("../assets/fonts/MiSans-Bold.otf");

/// Embedded Noto Sans Regular (400) TrueType font bytes for GPUI fallback resolution.
const NOTO_SANS_LATIN_REGULAR: &[u8] = include_bytes!("../assets/fonts/NotoSans-Regular.ttf");

/// Registers all embedded MiSans weights (plus the Latin `Noto Sans` fallback)
/// with the GPUI text system.
///
/// Call this before [`gpui_kit::init`] so both GPUI's built-in fallback font probe and
/// our global `MiSans` UI typography resolve deterministically without falling back
/// to mismatched system CJK/serif fonts.
pub fn load_embedded_fonts(cx: &App) {
    let fonts = vec![
        Cow::Borrowed(MISANS_MEDIUM),
        Cow::Borrowed(MISANS_DEMIBOLD),
        Cow::Borrowed(MISANS_BOLD),
        Cow::Borrowed(NOTO_SANS_LATIN_REGULAR),
    ];
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        tracing::error!("failed to load embedded MiSans fonts: {err:#}");
    }
}

/// Builds the root [`Font`] descriptor using [`APP_FONT_FAMILY`] with an explicit
/// fallback chain including [`FALLBACK_FONT_FAMILY`].
pub fn app_root_font() -> Font {
    Font {
        family: APP_FONT_FAMILY.into(),
        features: FontFeatures::default(),
        fallbacks: Some(FontFallbacks::from_fonts(vec![
            APP_FONT_FAMILY.to_string(),
            FALLBACK_FONT_FAMILY.to_string(),
        ])),
        weight: FontWeight::NORMAL,
        style: FontStyle::Normal,
    }
}

/// Applies [`APP_FONT_FAMILY`] globally to `gpui-component` and `gpui-base` theme tokens.
pub fn apply_global_font(cx: &mut App) {
    Theme::update(cx, |theme| {
        theme.font_family = APP_FONT_FAMILY.into();
        theme.mono_font_family = APP_FONT_FAMILY.into();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_font_blobs_have_valid_opentype_headers() {
        assert!(MISANS_MEDIUM.starts_with(b"OTTO"));
        assert!(MISANS_DEMIBOLD.starts_with(b"OTTO"));
        assert!(MISANS_BOLD.starts_with(b"OTTO"));
        assert!(NOTO_SANS_LATIN_REGULAR.starts_with(&[0x00, 0x01, 0x00, 0x00]));
    }
}
