//! Application theme registration and bespoke Light Mode surface palette.
//!
//! Keeps `gpui-kit`'s default Dark theme intact while replacing its flat neutral Light preset
//! with a layered, cool-slate Light palette (`ZephyrVox Light`):
//! - L0 window chrome (`title_bar` / server rail): `#ebedf2`
//! - L1 sidebars (`sidebar`): `#f7f8fa`
//! - L2 stage canvas (`background`): `#f2f4f7`
//! - L3 elevated cards, inputs, popovers (`popover` / `group_box` / `button`): `#ffffff`
//! - Neutral interactive chips & secondary buttons (`secondary`): `#eaedf3`

use gpui_kit::App;
use gpui_kit::component::theme::{Theme, ThemeConfig};
use std::rc::Rc;

// Bespoke Light Mode `ThemeConfig` omitting typography and radius overrides so `MiSans` and
// `UiScalePreference` remain strictly controlled by `crate::fonts::apply_global_typography`.
const ZEPHYRVOX_LIGHT_THEME_JSON: &str = r##"{
  "is_default": true,
  "name": "ZephyrVox Light",
  "mode": "light",
  "colors": {
    "background": "#f2f4f7",
    "foreground": "#2b313c",
    "muted.background": "#e9ecf2",
    "muted.foreground": "#6b7485",

    "title_bar.background": "#ebedf2",
    "title_bar.border": "#dde1ea",
    "status_bar.background": "#ebedf2",
    "status_bar.border": "#dde1ea",
    "window.border": "#d8dde7",

    "sidebar.background": "#f7f8fa",
    "sidebar.foreground": "#323946",
    "sidebar.border": "#e2e6ee",
    "sidebar.accent.background": "#e6eaf2",
    "sidebar.accent.foreground": "#2b313c",
    "sidebar.primary.background": "#333c4d",
    "sidebar.primary.foreground": "#ffffff",

    "popover.background": "#ffffff",
    "popover.foreground": "#2b313c",
    "group_box.background": "#ffffff",
    "group_box.foreground": "#323946",
    "accordion.background": "#ffffff",

    "border": "#e1e5ed",
    "input.border": "#d6dbe6",
    "ring": "#94a3b8",
    "caret": "#2b313c",

    "primary.background": "#333c4d",
    "primary.hover.background": "#414c61",
    "primary.active.background": "#28303e",
    "primary.foreground": "#ffffff",

    "button.background": "#ffffff",
    "button.hover.background": "#f4f6fa",
    "button.active.background": "#e9ecf2",
    "button.foreground": "#323946",

    "secondary.background": "#eaedf3",
    "secondary.hover.background": "#e0e4ed",
    "secondary.active.background": "#d5dbe7",
    "secondary.foreground": "#3e4758",

    "accent.background": "#e8ecf4",
    "accent.foreground": "#2b313c",

    "switch.background": "#cbd2df",
    "slider.background": "#333c4d",
    "slider.thumb.background": "#ffffff",
    "progress.bar.background": "#333c4d",

    "list.background": "#ffffff",
    "list.head.background": "#f7f8fa",
    "list.even.background": "#f9fafc",
    "list.hover.background": "#f0f3f8",
    "list.active.background": "#dbeafe66",
    "list.active.border": "#3b82f6",
    "list.highlight.foreground": "#2563eb",

    "table.background": "#ffffff",
    "table.head.background": "#f7f8fa",
    "table.head.foreground": "#6b7485",
    "table.even.background": "#f9fafc",
    "table.hover.background": "#f0f3f8",
    "table.row.border": "#e5e9f0",
    "table.active.background": "#dbeafe66",
    "table.active.border": "#3b82f6",

    "tab.background": "#00000000",
    "tab.foreground": "#5c6577",
    "tab.active.background": "#ffffff",
    "tab.active.foreground": "#2b313c",
    "tab_bar.background": "#eaedf3",
    "tab_bar.segmented.background": "#eaedf3",

    "skeleton.background": "#e6eaf2",
    "scrollbar.background": "#f7f8fa00",
    "scrollbar.thumb.background": "#9aa3b2b8",
    "scrollbar.thumb.hover.background": "#7c8698e0",

    "success.background": "#16a34a",
    "success.foreground": "#ffffff",
    "danger.background": "#dc2626",
    "danger.foreground": "#ffffff",
    "warning.background": "#d97706",
    "warning.foreground": "#ffffff",
    "info.background": "#0284c7",
    "info.foreground": "#ffffff",

    "overlay": "#0f172a1a",
    "selection.background": "#3b82f63d",
    "link": "#1d4ed8",
    "link.hover": "#1e40af",
    "link.active": "#1e3a8a"
  }
}"##;

/// Builds the parsed [`ThemeConfig`] for ZephyrVox's layered Light Mode palette.
pub fn zephyrvox_light_theme_config() -> ThemeConfig {
    serde_json::from_str(ZEPHYRVOX_LIGHT_THEME_JSON)
        .expect("embedded ZephyrVox Light theme JSON must be valid")
}

/// Registers ZephyrVox's custom Light Mode theme onto GPUI Kit's global [`Theme`] so every
/// `Theme::change(ThemeMode::Light, ..)` call applies the layered Light palette automatically
/// while leaving Dark Mode untouched.
pub fn register_app_themes(cx: &mut App) {
    let light_config = Rc::new(zephyrvox_light_theme_config());
    Theme::update(cx, |theme| {
        theme.light_theme = light_config;
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::component::theme::ThemeMode;

    #[test]
    fn light_theme_config_preserves_typography_and_separates_surface_layers() {
        let cfg = zephyrvox_light_theme_config();
        assert_eq!(cfg.name.as_ref(), "ZephyrVox Light");
        assert_eq!(cfg.mode, ThemeMode::Light);
        assert!(cfg.font_size.is_none());
        assert!(cfg.font_family.is_none());
        assert!(cfg.mono_font_size.is_none());
        assert!(cfg.mono_font_family.is_none());
        assert!(cfg.radius.is_none());
        assert!(cfg.radius_lg.is_none());

        let mut theme = Theme::default();
        theme.apply_config(&Rc::new(cfg));
        let resolved = theme.colors;

        // Distinct spatial luminance ramp: rail/title_bar < stage < sidebar < elevated card/popover.
        assert_ne!(resolved.title_bar, resolved.sidebar);
        assert_ne!(resolved.sidebar, resolved.background);
        assert_ne!(resolved.background, resolved.popover);
        assert_ne!(resolved.secondary, resolved.border);
        assert_eq!(resolved.group_box, resolved.popover);
        assert_eq!(resolved.button, resolved.popover);
        assert!(resolved.popover.l > resolved.background.l);
        assert!(resolved.background.l > resolved.title_bar.l);
    }
}
