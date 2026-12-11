//! Shared UI design tokens, typography helpers, and semantic container builders.
//!
//! All measurements inherit GPUI's `rem` scale (`1rem = Theme::font_size`, default `16px`)
//! and `4px` spacing grid while keeping `gpui-kit` semantic theme colors intact across
//! Dark and Light modes. Centralizing these tokens makes iterative visual tuning a single-site
//! change.

use gpui_kit::component::{ActiveTheme as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::{
    App, Div, FontFeatures, ParentElement as _, Pixels, SharedString, Styled as _, div, px,
};
use std::sync::{Arc, LazyLock};

// ---------------------------------------------------------------------------
// Standard Layout Dimensions
// ---------------------------------------------------------------------------

/// Unified height for primary panel headers across the workspace and settings overlays.
pub const HEADER_HEIGHT: Pixels = px(48.);

/// Fixed height for the bottom self-user status bar (aligned with `SERVER_RAIL_WIDTH`).
pub const SELF_BAR_HEIGHT: Pixels = px(56.);

/// Fixed height for two-line member directory rows.
pub const MEMBER_ROW_HEIGHT: Pixels = px(44.);

/// Fixed width for the far-left server switcher rail.
pub const SERVER_RAIL_WIDTH: Pixels = px(56.);

/// Fixed width for the left channel tree sidebar.
pub const CHANNEL_SIDEBAR_WIDTH: Pixels = px(240.);

/// Fixed width for the collapsible right member directory sidebar.
pub const MEMBER_SIDEBAR_WIDTH: Pixels = px(232.);

/// Default width for the resizable `Settings` navigation sidebar.
pub const SETTINGS_SIDEBAR_WIDTH: Pixels = px(236.);

/// Fixed width for the docked Stage-1 UI Debug Panel (`F12`).
pub const DEBUG_PANEL_WIDTH: Pixels = px(276.);

/// Standard width for regular authentication, activation, and action modal cards.
pub const MODAL_WIDTH_SM: Pixels = px(440.);

/// Unified width for right-click member context menus and floating voice bar flyouts.
pub const POPOVER_WIDTH: Pixels = px(236.);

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
// Semantic Typography Builders (GPUI `rem` Scale + 3-Weight MiSans Hierarchy)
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

/// Renders a `text_lg` (`18px`, `600`) modal title, reveal heading, or KPI readout.
pub fn modal_heading(text: impl Into<SharedString>) -> Div {
    div().text_lg().font_semibold().child(text.into())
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
