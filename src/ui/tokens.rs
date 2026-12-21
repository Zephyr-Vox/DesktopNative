//! Shared UI design tokens, typography helpers, and semantic container builders.
//!
//! All measurements inherit GPUI's `rem` scale (`1rem = Theme::font_size`, default `16px`)
//! and `4px` spacing grid while keeping `gpui-kit` semantic theme colors intact across
//! Dark and Light modes. Centralizing these tokens makes iterative visual tuning a single-site
//! change.

use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Colorize as _, Icon, StyledExt as _, h_flex, v_flex};
use gpui_kit::{
    App, Div, FontFeatures, Hsla, ParentElement as _, Pixels, SharedString, Styled as _, div, px,
};
use std::sync::{Arc, LazyLock};

// ---------------------------------------------------------------------------
// Standard Layout Dimensions
// ---------------------------------------------------------------------------

/// Default initial desktop window width (`1440px`) on startup.
pub const WINDOW_DEFAULT_WIDTH: Pixels = px(1440.);

/// Default initial desktop window height (`800px`) on startup.
pub const WINDOW_DEFAULT_HEIGHT: Pixels = px(800.);

/// Minimum desktop window width (`1360px`) derived from the widest fixed layouts:
/// - Main 3-column workspace (`56 + 280 + 272 = 608px`) plus the full floating voice
///   capsule (`~671px` + `32px` margins = `703px`, total `1311px`).
/// - Server Settings Channels & ACL 3-column workspace (`236..260px` sidebar + `32px`
///   page padding + `196px` groups + `216px` channels + `436px` ACL row = `1117..1141px`).
/// - Server Settings Members table (`237 + 32 + 34 + 32 + 196 + 348 = 879px` fixed plus
///   comfortable display-name width) and 5 single-row Metrics KPI cards (`1031px`).
///
/// Leaves comfortable headroom on `1366px+` laptop panels and standard desktop displays while
/// preserving margin for Linux X11 client-side shadow insets (`40px` horizontal).
pub const WINDOW_MIN_WIDTH: Pixels = px(1360.);

/// Minimum desktop window height (`720px`) guaranteeing the tallest non-scrolling onboarding
/// forms, native modal dialogs, voice flyouts, and the 3-column Channels editor fit cleanly
/// without vertical clipping across Windows, macOS, Wayland, and Linux X11 CSD frames.
pub const WINDOW_MIN_HEIGHT: Pixels = px(720.);

/// Unified height for primary panel headers across the workspace and settings overlays.
pub const HEADER_HEIGHT: Pixels = px(48.);

/// Fixed height for the bottom self-user status bar (aligned with `SERVER_RAIL_WIDTH`).
pub const SELF_BAR_HEIGHT: Pixels = px(56.);

/// Fixed height for two-line member directory rows.
pub const MEMBER_ROW_HEIGHT: Pixels = px(44.);

/// Fixed width for the far-left server switcher rail.
pub const SERVER_RAIL_WIDTH: Pixels = px(56.);

/// Fixed width for the left channel tree sidebar.
pub const CHANNEL_SIDEBAR_WIDTH: Pixels = px(280.);

/// Fixed width for the collapsible right member directory sidebar.
pub const MEMBER_SIDEBAR_WIDTH: Pixels = px(272.);

/// Default width for the resizable `Settings` navigation sidebar.
pub const SETTINGS_SIDEBAR_WIDTH: Pixels = px(236.);

/// Lower resize bound for the `Settings` navigation sidebar so navigation labels stay legible.
pub const SETTINGS_SIDEBAR_MIN_WIDTH: Pixels = px(180.);

/// Upper resize bound for the `Settings` navigation sidebar so dragging it wider cannot
/// crush the 3-column Channels/ACL workspace or Members table at [`WINDOW_MIN_WIDTH`].
pub const SETTINGS_SIDEBAR_MAX_WIDTH: Pixels = px(260.);

/// Fixed width for the docked Stage-1 UI Debug Panel (`F12`).
pub const DEBUG_PANEL_WIDTH: Pixels = px(276.);

/// Standard width for regular authentication, activation, and action modal cards.
pub const MODAL_WIDTH_SM: Pixels = px(440.);

/// Unified width for right-click member context menus and floating voice bar flyouts.
pub const POPOVER_WIDTH: Pixels = px(236.);

/// Maximum scrollable list height for searchable `Select` popups inside vertically centered
/// modal dialogs.
///
/// `gpui-kit` defaults `Select::menu_max_h` to `20rem` (`320px`) for the list viewport alone
/// (`~355px` including the search input and borders), which exceeds the remaining space below a
/// lower-field trigger in a centered dialog at [`WINDOW_MIN_HEIGHT`] (`720px`) and causes
/// `Positioner` to flip the menu upward over the dialog header. Capping the list height to `200px`
/// (`~235px` total popup height) keeps every modal dropdown opening downward with room to spare.
pub const DIALOG_SELECT_MENU_MAX_HEIGHT: Pixels = px(200.);

/// Maximum scrollable list height for searchable `Select` popups on full-page Server Settings
/// forms, preventing lower-row selectors (such as Role Assignments scope or ACL member selectors)
/// from flipping upward at [`WINDOW_MIN_HEIGHT`] (`720px`) when communities have many entries.
pub const SETTINGS_SELECT_MENU_MAX_HEIGHT: Pixels = px(240.);

/// Wider width for information-dense security block and comparison modal cards.
pub const MODAL_WIDTH_LG: Pixels = px(520.);

/// Standard height for active voice participant cards in the center stage grid.
pub const VOICE_CARD_HEIGHT: Pixels = px(164.);

/// Minimum column width for responsive voice participant cards before adding another column.
pub const VOICE_CARD_MIN_WIDTH: Pixels = px(210.);

/// Fixed width for the floating voice bar's latency status button so live RTT updates
/// never cause the centered control bar to jitter or resize horizontally.
pub const VOICE_LATENCY_BUTTON_WIDTH: Pixels = px(90.);

/// Returns a shared OpenType `tnum` (tabular numerals) feature set supported by MiSans
/// so live latency, capacity, and metric counters keep identical digit advance widths.
pub fn tabular_numerals() -> FontFeatures {
    static TNUM: LazyLock<FontFeatures> =
        LazyLock::new(|| FontFeatures(Arc::new(vec![("tnum".to_string(), 1)])));
    TNUM.clone()
}

// ---------------------------------------------------------------------------
// Semantic Typography Builders (GPUI `rem` Scale + 2-Weight MiSans Hierarchy)
// ---------------------------------------------------------------------------

/// Renders muted `text_xs` (`12px`, `400`) metadata, captions, and secondary status text.
pub fn meta_text(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

/// Renders a `text_sm` (`14px`, `500`) stacked form field label shared by modals and onboarding cards.
pub fn field_label(text: impl Into<SharedString>) -> Div {
    div()
        .text_sm()
        .font_medium()
        .line_height(px(20.))
        .child(text.into())
}

/// Renders a muted `text_xs` (`12px`, `500`) section or list-group heading.
pub fn group_label(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_xs()
        .font_medium()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

/// Renders a `text_sm` (`14px`, `600`) primary bar or panel section title.
pub fn section_heading(text: impl Into<SharedString>) -> Div {
    div().text_sm().font_semibold().child(text.into())
}

/// Renders a `text_lg` (`18px`, `600`, `24px` line height) modal title, reveal heading, or KPI readout.
pub fn modal_heading(text: impl Into<SharedString>) -> Div {
    div()
        .text_lg()
        .font_semibold()
        .line_height(px(24.))
        .child(text.into())
}

/// Renders a `text_lg` (`18px`, `600`, `24px` line height) modal title paired with a leading icon.
pub fn modal_icon_heading(
    icon: IconName,
    text: impl Into<SharedString>,
    icon_color: Hsla,
    text_color: Hsla,
) -> Div {
    h_flex()
        .min_w_0()
        .items_center()
        .gap_2()
        .child(
            Icon::new(icon)
                .size(px(20.))
                .flex_shrink_0()
                .text_color(icon_color),
        )
        .child(
            div()
                .min_w_0()
                .text_lg()
                .font_semibold()
                .line_height(px(24.))
                .text_color(text_color)
                .child(text.into()),
        )
}

/// Renders `text_sm` (`14px`, `400`, `20px` line height) primary body copy directly inside modals
/// and warning-bordered reveal cards without wrapping it in a nested alert box.
pub fn modal_body_text(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .w_full()
        .min_w_0()
        .text_sm()
        .line_height(px(20.))
        .text_color(cx.theme().foreground)
        .child(text.into())
}

/// Renders a `text_xl` (`20px`, `600`) landing or overview hero heading.
pub fn hero_heading(text: impl Into<SharedString>) -> Div {
    div().text_xl().font_semibold().child(text.into())
}

// ---------------------------------------------------------------------------
// Semantic Surface & Density Containers
// ---------------------------------------------------------------------------

/// Builds a standardized `48px` primary header bar with bottom border.
pub fn header_bar(cx: &App) -> Div {
    h_flex()
        .h(HEADER_HEIGHT)
        .px_4()
        .gap_2()
        .flex_shrink_0()
        .items_center()
        .justify_between()
        .border_b_1()
        .border_color(cx.theme().border)
}

/// Builds a vertical panel card (`p_4`, `gap_3`, `rounded_lg`, `L3 secondary` surface).
pub fn panel_card(cx: &App) -> Div {
    v_flex()
        .p_4()
        .gap_3()
        .rounded_lg()
        .bg(cx.theme().secondary)
        .border_1()
        .border_color(cx.theme().border)
}

/// Builds a vertical list-density card (`p_3`, `gap_2`, `rounded_lg`, `L3 secondary` surface).
pub fn compact_card(cx: &App) -> Div {
    v_flex()
        .p_3()
        .gap_2()
        .rounded_lg()
        .bg(cx.theme().secondary)
        .border_1()
        .border_color(cx.theme().border)
}

/// Builds a centered modal / authentication card (`p_6`, `gap_4`, `rounded_xl`, `L4 popover` surface).
pub fn modal_card(width: Pixels, cx: &App) -> Div {
    v_flex()
        .w(width)
        .p_6()
        .gap_4()
        .rounded_xl()
        .bg(cx.theme().popover)
        .border_1()
        .border_color(cx.theme().border)
}

/// Renders a unified two-column settings row with a `text_sm` (`14px`, weight `400`) title,
/// an optional `text_xs` (`12px`, `muted_foreground`) description, and a right-aligned control.
///
/// Matches `gpui-kit`'s native `SettingItem` title typography while keeping every setting
/// description across the application locked to a single `12px` secondary scale.
pub fn setting_item_row(
    title: impl Into<SharedString>,
    description: Option<SharedString>,
    single_line_desc: bool,
    control: impl gpui_kit::IntoElement,
    cx: &App,
) -> Div {
    let mut header = v_flex()
        .flex_1()
        .min_w_0()
        .gap_0p5()
        .child(div().text_sm().line_height(px(20.)).child(title.into()));
    if let Some(desc) = description {
        let mut desc_el = div()
            .text_xs()
            .line_height(px(16.))
            .text_color(cx.theme().muted_foreground)
            .child(desc);
        if single_line_desc {
            desc_el = desc_el.whitespace_nowrap().truncate();
        }
        header = header.child(desc_el);
    }

    h_flex()
        .w_full()
        .justify_between()
        .items_center()
        .gap_4()
        .child(header)
        .child(control)
}

/// High-contrast hover fill derived from `cx.theme().secondary`.
///
/// `gpui-kit`'s default Dark and Light themes assign identical or nearly identical colors to
/// `secondary`, `secondary_hover`, and `accent`, so interactive secondary surfaces mix slightly
/// toward `foreground` for consistent hover feedback in both themes.
pub fn secondary_surface_hover(cx: &App) -> Hsla {
    cx.theme().secondary.mix_oklab(cx.theme().foreground, 0.90)
}

/// High-contrast active-press fill derived from `cx.theme().secondary`.
pub fn secondary_surface_active(cx: &App) -> Hsla {
    cx.theme().secondary.mix_oklab(cx.theme().foreground, 0.82)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_min_size_covers_widest_layouts_and_stays_within_defaults() {
        let def_w = f32::from(WINDOW_DEFAULT_WIDTH);
        let def_h = f32::from(WINDOW_DEFAULT_HEIGHT);
        let min_w = f32::from(WINDOW_MIN_WIDTH);
        let min_h = f32::from(WINDOW_MIN_HEIGHT);

        assert!(def_w >= min_w);
        assert!(def_h >= min_h);

        // Main 3-column workspace center stage must accommodate the full floating voice capsule
        // (`~671px`) plus its `px_4` (`32px`) horizontal margins (`703px`).
        let fixed_sidebars = f32::from(SERVER_RAIL_WIDTH)
            + f32::from(CHANNEL_SIDEBAR_WIDTH)
            + f32::from(MEMBER_SIDEBAR_WIDTH);
        assert!(min_w - fixed_sidebars >= 704.0);

        // Settings sidebar resize bounds must bracket the default width and still leave enough
        // horizontal space for the 3-column Channels + ACL workspace at `WINDOW_MIN_WIDTH`.
        let sb_min = f32::from(SETTINGS_SIDEBAR_MIN_WIDTH);
        let sb_def = f32::from(SETTINGS_SIDEBAR_WIDTH);
        let sb_max = f32::from(SETTINGS_SIDEBAR_MAX_WIDTH);
        assert!(sb_min <= sb_def && sb_def <= sb_max);
        let channels_acl_remaining = min_w - sb_max - 32.0 - 196.0 - 216.0;
        assert!(channels_acl_remaining >= 440.0);
    }

    #[test]
    fn select_menu_max_heights_fit_below_triggers_at_min_height() {
        let min_h = f32::from(WINDOW_MIN_HEIGHT);
        let search_bar_and_chrome = 35.0;
        let dropdown_offset_and_margin = 6.0 + 8.0;

        // Bottom field inside a centered two-field modal dialog (`~296px` tall) sits around
        // `y = 440px` at `WINDOW_MIN_HEIGHT = 720px`, leaving `~266px` below the trigger on
        // server-decorated windows and `~246px` with a `20px` client-side shadow inset.
        let dialog_popup_h = f32::from(DIALOG_SELECT_MENU_MAX_HEIGHT) + search_bar_and_chrome;
        let dialog_available_below_csd = min_h - 440.0 - dropdown_offset_and_margin - 20.0;
        assert!(dialog_popup_h <= dialog_available_below_csd);

        // Third-row settings select (Role Assignments scope) sits around `y = 352px` at
        // `WINDOW_MIN_HEIGHT = 720px`.
        let settings_popup_h = f32::from(SETTINGS_SELECT_MENU_MAX_HEIGHT) + search_bar_and_chrome;
        let settings_available_below_csd = min_h - 352.0 - dropdown_offset_and_margin - 20.0;
        assert!(settings_popup_h <= settings_available_below_csd);
    }
}
