//! Reusable form rows, searchable selects, segmented visibility pickers, ServerCard previews,
//! and popover volume slider headers shared across settings overlays, dialogs, and onboarding.

use crate::ui::components::badges::server_transport_badge;
use crate::ui::components::labels::localized_server_card_error;
use crate::ui::tokens::{SETTINGS_SELECT_MENU_MAX_HEIGHT, field_label, tabular_numerals, ui_rem};
use client_core::model::{ServerCard, ServerCardError, Visibility};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, ColorName, Disableable as _, Icon, Sizable as _, StyledExt as _,
    button::{Toggle, ToggleGroup, ToggleVariants as _},
    h_flex,
    select::{Select, SelectDelegate, SelectState},
    v_flex,
};
use gpui_kit::{
    App, Div, ElementId, Entity, Hsla, InteractiveElement as _, IntoElement, ParentElement as _,
    Rems, SharedString, Stateful, Styled as _, Window, div, prelude::FluentBuilder as _,
};
use rust_i18n::t;

/// Renders a stacked form field (`text_sm().font_medium()` label + `8px` gap + control)
/// shared by onboarding cards and modal dialogs.
pub fn stacked_field(
    label: impl Into<SharedString>,
    control: impl IntoElement,
) -> impl IntoElement {
    v_flex()
        .w_full()
        .gap_2()
        .child(field_label(label))
        .child(control)
}

/// Renders a standard two-column settings form row (`text_sm` label on the left, control on the right).
pub fn setting_field_row(
    label: impl Into<SharedString>,
    control: impl IntoElement,
) -> impl IntoElement {
    h_flex()
        .w_full()
        .justify_between()
        .items_center()
        .gap_4()
        .child(
            div()
                .text_sm()
                .line_height(ui_rem(20.))
                .flex_shrink_0()
                .child(label.into()),
        )
        .child(control)
}

/// Wraps a [`setting_field_row`] with the standard top horizontal divider (`pt_3().border_t_1()`).
pub fn setting_divided_row(
    label: impl Into<SharedString>,
    control: impl IntoElement,
    cx: &App,
) -> impl IntoElement {
    div()
        .w_full()
        .pt_3()
        .border_t_1()
        .border_color(cx.theme().border)
        .child(setting_field_row(label, control))
}

/// Builds a standardized searchable [`Select`] configured with full-width trigger, match
/// highlighting, scaled capped popup menu height, disabled state, and localized search placeholder.
pub fn searchable_select<D: SelectDelegate + 'static>(
    state: &Entity<SelectState<D>>,
    menu_max_h: Rems,
    disabled: bool,
    search_placeholder: impl Into<SharedString>,
    cx: &App,
) -> Select<D> {
    Select::new(state)
        .w_full()
        .menu_max_h(menu_max_h.to_pixels(cx.theme().font_size))
        .disabled(disabled)
        .highlight_matches(true)
        .search_placeholder(search_placeholder.into())
}

/// Renders a two-column Server Settings row containing a left-aligned label and a fixed-width
/// (`w_64`) right-aligned searchable [`Select`] capped to [`SETTINGS_SELECT_MENU_MAX_HEIGHT`].
pub fn setting_select_row<D: SelectDelegate + 'static>(
    label: impl Into<SharedString>,
    state: &Entity<SelectState<D>>,
    disabled: bool,
    search_placeholder: impl Into<SharedString>,
    with_top_divider: bool,
    cx: &App,
) -> impl IntoElement {
    let control = div().w_64().flex_shrink_0().child(searchable_select(
        state,
        SETTINGS_SELECT_MENU_MAX_HEIGHT,
        disabled,
        search_placeholder,
        cx,
    ));
    let row = setting_field_row(label, control);
    div()
        .w_full()
        .when(with_top_divider, |wrap| {
            wrap.pt_3().border_t_1().border_color(cx.theme().border)
        })
        .child(row)
}

/// Renders the standardized segmented `Public / Private` visibility picker shared across the
/// channel/group inspector and creation dialogs.
pub fn visibility_toggle_group(
    group_id: impl Into<ElementId>,
    public_id: impl Into<ElementId>,
    private_id: impl Into<ElementId>,
    visibility: Visibility,
    disabled: bool,
    on_change: impl Fn(&Visibility, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    ToggleGroup::new(group_id)
        .outline()
        .segmented()
        .single()
        .disabled(disabled)
        .child(
            Toggle::new(public_id)
                .px_3()
                .label(t!("app.common.public"))
                .checked(visibility == Visibility::Public),
        )
        .child(
            Toggle::new(private_id)
                .px_3()
                .label(t!("app.common.private"))
                .checked(visibility == Visibility::Private),
        )
        .on_click(move |checks: &Vec<bool>, window, cx| {
            if checks.first().copied().unwrap_or(false) {
                on_change(&Visibility::Public, window, cx);
            } else if checks.get(1).copied().unwrap_or(false) {
                on_change(&Visibility::Private, window, cx);
            }
        })
}

/// Visual severity tone for inline [`status_banner`] callouts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BannerTone {
    /// Informational accent banner (`Blue` scale).
    Info,
    /// Non-blocking caution banner (`Amber` scale).
    Warning,
    /// Error or destructive-state banner (`Red` scale).
    Danger,
}

/// Renders a high-contrast boxed status banner locked to the unified `text_xs` (`12px`, `16px`
/// line height) scale across Dark and Light modes.
pub fn status_banner(
    id: impl Into<ElementId>,
    tone: BannerTone,
    text: impl Into<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let (icon, color_name) = match tone {
        BannerTone::Info => (IconName::Info, ColorName::Blue),
        BannerTone::Warning => (IconName::TriangleAlert, ColorName::Amber),
        BannerTone::Danger => (IconName::CircleX, ColorName::Red),
    };
    let is_dark = cx.theme().is_dark();
    let (bg, fg, border) = if is_dark {
        (
            color_name.scale(950).opacity(0.5),
            color_name.scale(300),
            color_name.scale(800),
        )
    } else {
        (
            color_name.scale(50),
            color_name.scale(700),
            color_name.scale(200),
        )
    };

    h_flex()
        .id(id)
        .w_full()
        .min_w_0()
        .items_start()
        .px_3()
        .py_2()
        .gap_2()
        .rounded_lg()
        .border_1()
        .bg(bg)
        .border_color(border)
        .child(
            div()
                .mt(ui_rem(1.))
                .flex_shrink_0()
                .child(Icon::new(icon).small().text_color(fg)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_xs()
                .line_height(ui_rem(16.))
                .text_color(fg)
                .child(text.into()),
        )
}

/// Renders an unboxed multi-line inline notice (`12px` icon aligned to the first line +
/// wrapping `text_xs` copy) for modal warnings and validation errors without a nested card.
pub fn inline_notice(icon: IconName, color: Hsla, text: impl Into<SharedString>) -> Div {
    h_flex()
        .w_full()
        .min_w_0()
        .items_start()
        .gap_2()
        .child(
            div()
                .mt(ui_rem(2.))
                .flex_shrink_0()
                .child(Icon::new(icon).xsmall().text_color(color)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_xs()
                .line_height(ui_rem(16.))
                .text_color(color)
                .child(text.into()),
        )
}

/// Renders the parsed `ServerCard` summary box (validity badge, TLS/Plaintext badge, host:port,
/// optional SPKI preview, and inline plaintext warning or parse error notice) shared by the
/// Add Server onboarding flow and the Edit Server modal dialog.
pub fn render_server_card_preview(
    result: Result<ServerCard, ServerCardError>,
    cx: &App,
) -> impl IntoElement {
    match result {
        Ok(parsed) => v_flex()
            .w_full()
            .gap_3()
            .child(
                v_flex()
                    .p_3()
                    .gap_1p5()
                    .rounded_lg()
                    .bg(cx.theme().secondary)
                    .border_1()
                    .border_color(cx.theme().border)
                    .child(
                        h_flex()
                            .w_full()
                            .justify_between()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .line_height(ui_rem(16.))
                                    .font_medium()
                                    .text_color(cx.theme().success)
                                    .child(t!("app.onboarding.card_preview_valid")),
                            )
                            .child(server_transport_badge(&parsed)),
                    )
                    .child(div().text_xs().line_height(ui_rem(16.)).child(format!(
                        "{}:{}{}",
                        parsed.host, parsed.port, parsed.base_path
                    )))
                    .when_some(parsed.server_id.clone(), |box_el, sid| {
                        box_el.child(
                            div()
                                .w_full()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .line_height(ui_rem(16.))
                                .text_color(cx.theme().muted_foreground)
                                .child(format!("{}: {sid}", t!("app.onboarding.server_id_label"))),
                        )
                    })
                    .when_some(parsed.short_fingerprint(), |box_el, fp| {
                        box_el.child(
                            div()
                                .w_full()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .line_height(ui_rem(16.))
                                .font_features(tabular_numerals())
                                .text_color(cx.theme().muted_foreground)
                                .child(format!("SPKI: {fp}")),
                        )
                    }),
            )
            .when(!parsed.tls, |box_el| {
                box_el.child(inline_notice(
                    IconName::TriangleAlert,
                    cx.theme().warning,
                    t!("app.onboarding.plaintext_warning"),
                ))
            })
            .into_any_element(),
        Err(err) => inline_notice(
            IconName::CircleX,
            cx.theme().danger,
            localized_server_card_error(&err),
        )
        .into_any_element(),
    }
}

/// Renders a compact `text_xs` header row pairing a truncated label with a right-aligned tabular
/// volume percentage readout, shared across voice flyouts and peer audio popovers.
pub fn volume_slider_header(
    label: impl Into<SharedString>,
    volume: f32,
    muted_label: bool,
    cx: &App,
) -> impl IntoElement {
    let pct = format!("{}%", volume.round() as i32);
    h_flex()
        .w_full()
        .justify_between()
        .items_center()
        .gap_2()
        .child(
            div()
                .min_w_0()
                .line_height(ui_rem(16.))
                .truncate()
                .text_xs()
                .when(muted_label, |d| d.text_color(cx.theme().muted_foreground))
                .child(label.into()),
        )
        .child(
            div()
                .flex_shrink_0()
                .text_xs()
                .line_height(ui_rem(16.))
                .font_features(tabular_numerals())
                .text_color(cx.theme().muted_foreground)
                .child(pct),
        )
}

/// Renders a volume slider header with a trailing mute/action button directly alongside the
/// percentage readout.
pub fn volume_slider_header_with_action(
    label: impl Into<SharedString>,
    volume: f32,
    muted_label: bool,
    action: impl IntoElement,
    cx: &App,
) -> impl IntoElement {
    let pct = format!("{}%", volume.round() as i32);
    h_flex()
        .w_full()
        .justify_between()
        .items_center()
        .gap_2()
        .child(
            div()
                .min_w_0()
                .line_height(ui_rem(16.))
                .truncate()
                .text_xs()
                .when(muted_label, |d| d.text_color(cx.theme().muted_foreground))
                .child(label.into()),
        )
        .child(
            h_flex()
                .flex_shrink_0()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .line_height(ui_rem(16.))
                        .font_features(tabular_numerals())
                        .text_color(cx.theme().muted_foreground)
                        .child(pct),
                )
                .child(action),
        )
}
