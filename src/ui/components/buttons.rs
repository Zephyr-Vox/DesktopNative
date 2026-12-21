//! Standardized icon-label buttons, menu rows, signal meters, and settings dropdown triggers.

use crate::fonts::app_root_font;
use crate::ui::components::hover::{HoverButton, HoverButtonKind, hover_button, set_flag};
use crate::ui::tokens::{tabular_numerals, ui_rem};
use client_core::model::CongestionLevel;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Selectable as _, Sizable, Size,
    button::Button,
    h_flex,
    menu::{DropdownMenu as _, PopupMenuItem},
};
use gpui_kit::{
    Anchor, App, DefiniteLength, Div, ElementId, FontWeight, Hsla, IntoElement, ParentElement as _,
    Rems, RenderOnce, SharedString, Styled as _, TextRun, Window, div, prelude::FluentBuilder as _,
    px,
};
use std::rc::Rc;

// Returns the standardized horizontal gap between icon and text for a given component size.
fn icon_label_gap(size: Size) -> Rems {
    match size {
        Size::XSmall => ui_rem(4.),
        Size::Small | Size::Medium => ui_rem(6.),
        Size::Large | Size::Size(_) => ui_rem(8.),
    }
}

// Returns a rem-scaled line height that fits MiSans's full ascent + descent (`~1.33x`
// font size) so `.truncate()` (`overflow_hidden`) never clips Latin descenders (`g`, `y`,
// `p`) while avoiding half-pixel taffy rounding drift inside buttons across all UI scales.
fn icon_label_line_height(size: Size) -> DefiniteLength {
    match size {
        Size::XSmall => ui_rem(16.).into(),
        Size::Small | Size::Medium => ui_rem(20.).into(),
        Size::Large => ui_rem(24.).into(),
        Size::Size(px_size) => (px_size * 1.35).into(),
    }
}

/// Unified horizontal `Icon + Label` primitive that standardizes icon-to-text spacing,
/// text truncation, and optical vertical alignment across buttons, headers, banners,
/// and list rows.
#[derive(IntoElement)]
pub struct IconLabel {
    icon: IconName,
    label: SharedString,
    size: Size,
    icon_color: Option<Hsla>,
    text_color: Option<Hsla>,
    font_weight: Option<FontWeight>,
    truncate: bool,
    fill_width: bool,
}

impl IconLabel {
    /// Creates a new [`IconLabel`] defaulting to [`Size::Small`] with truncation enabled.
    pub fn new(icon: IconName, label: impl Into<SharedString>) -> Self {
        Self {
            icon,
            label: label.into(),
            size: Size::Small,
            icon_color: None,
            text_color: None,
            font_weight: None,
            truncate: true,
            fill_width: false,
        }
    }

    /// Overrides the icon foreground color while allowing text to keep its own color.
    pub fn icon_color(mut self, color: Hsla) -> Self {
        self.icon_color = Some(color);
        self
    }

    /// Overrides the label text color.
    pub fn text_color(mut self, color: Hsla) -> Self {
        self.text_color = Some(color);
        self
    }

    /// Overrides both the icon and label color with a single semantic tone.
    pub fn color(mut self, color: Hsla) -> Self {
        self.icon_color = Some(color);
        self.text_color = Some(color);
        self
    }

    /// Sets the label weight to semi-bold (`600`).
    pub fn font_semibold(mut self) -> Self {
        self.font_weight = Some(FontWeight::SEMIBOLD);
        self
    }

    /// Sets the label weight to medium (`500`).
    pub fn font_medium(mut self) -> Self {
        self.font_weight = Some(FontWeight::MEDIUM);
        self
    }

    /// Disables ellipsis truncation so the full label always stays visible.
    pub fn no_truncate(mut self) -> Self {
        self.truncate = false;
        self
    }

    /// Expands the container to full width so icon and label left-align inside wider slots.
    #[allow(dead_code)]
    pub fn full_width(mut self) -> Self {
        self.fill_width = true;
        self
    }
}

impl Sizable for IconLabel {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl RenderOnce for IconLabel {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let gap = icon_label_gap(self.size);

        let icon = Icon::new(self.icon)
            .with_size(self.size)
            .flex_shrink_0()
            .when_some(self.icon_color, |this, color| this.text_color(color));

        let label = div()
            .min_w_0()
            .line_height(icon_label_line_height(self.size))
            .map(|this| match self.size {
                Size::XSmall => this.text_xs(),
                Size::Small | Size::Medium => this.text_sm(),
                Size::Large => this.text_base(),
                Size::Size(px_size) => this.text_size(px_size),
            })
            .when_some(self.font_weight, |this, weight| this.font_weight(weight))
            .when_some(self.text_color, |this, color| this.text_color(color))
            .when(self.truncate, |this| this.truncate())
            .child(self.label);

        h_flex()
            .items_center()
            .min_w_0()
            .when(self.fill_width, |this| this.w_full())
            .gap(gap)
            .child(icon)
            .child(label)
    }
}

// Applies a standardized `IconLabel` (or loading spinner + label when `loading` is `true`)
// to an existing `gpui-kit` `Button`.
fn apply_labeled_button(
    button: Button,
    icon: IconName,
    label: impl Into<SharedString>,
    size: Size,
    loading: bool,
) -> Button {
    let label = label.into();
    if !loading {
        let content = IconLabel::new(icon, label.clone()).with_size(size);
        return button
            .with_size(size)
            .accessibility_label(label)
            .child(content);
    }
    button
        .with_size(size)
        .loading(true)
        .accessibility_label(label.clone())
        .child(
            div()
                .min_w_0()
                .line_height(icon_label_line_height(size))
                .map(|this| match size {
                    Size::XSmall => this.text_xs(),
                    Size::Small | Size::Medium => this.text_sm(),
                    Size::Large => this.text_base(),
                    Size::Size(px_size) => this.text_size(px_size),
                })
                .truncate()
                .child(label),
        )
}

/// Creates an animated-hover [`HoverButton`] configured with a standardized [`IconLabel`] or
/// loading spinner.
pub fn hover_labeled_button<F, R>(
    id: impl Into<ElementId>,
    kind: HoverButtonKind,
    icon: IconName,
    label: impl Into<SharedString>,
    size: Size,
    loading: bool,
    build: F,
) -> HoverButton
where
    R: IntoElement + 'static,
    F: FnOnce(Button) -> R + 'static,
{
    let label = label.into();
    hover_button(id, kind, move |btn| {
        build(apply_labeled_button(btn, icon, label, size, loading))
    })
    .loading(loading)
}

// Applies roomy (`32px` tall) full-width context-menu styling (`14px` icon or spinner + `12px`
// text) to an existing `gpui-kit` `Button`.
fn apply_context_menu_button(
    button: Button,
    icon: IconName,
    label: impl Into<SharedString>,
    loading: bool,
) -> Button {
    let label = label.into();
    if loading {
        return button
            .w_full()
            .h_8()
            .px_2p5()
            .justify_start()
            .small()
            .loading(true)
            .accessibility_label(label.clone())
            .child(
                div()
                    .min_w_0()
                    .line_height(ui_rem(16.))
                    .text_xs()
                    .truncate()
                    .child(label),
            );
    }
    button
        .w_full()
        .h_8()
        .px_2p5()
        .accessibility_label(label.clone())
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .items_center()
                .gap_2()
                .child(Icon::new(icon).small().flex_shrink_0())
                .child(
                    div()
                        .min_w_0()
                        .line_height(ui_rem(16.))
                        .text_xs()
                        .truncate()
                        .child(label),
                ),
        )
}

/// Creates an animated-hover [`HoverButton`] configured with standardized context-menu row geometry.
pub fn hover_context_menu_button<F, R>(
    id: impl Into<ElementId>,
    kind: HoverButtonKind,
    icon: IconName,
    label: impl Into<SharedString>,
    loading: bool,
    build: F,
) -> HoverButton
where
    R: IntoElement + 'static,
    F: FnOnce(Button) -> R + 'static,
{
    let label = label.into();
    hover_button(id, kind, move |btn| {
        build(apply_context_menu_button(btn, icon, label, loading))
    })
    .loading(loading)
}

// Measures single-line `text_sm` (`0.875rem`) label width in pixels using the app root font so
// collapsed-to-expanded button sizing stays exact across locales without hardcoded widths.
fn measure_button_label_width(label: &SharedString, window: &Window) -> f32 {
    if label.is_empty() {
        return 0.0;
    }
    let mut font = app_root_font();
    font.features = tabular_numerals();
    let run = TextRun {
        len: label.len(),
        font,
        color: Hsla::default(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let font_size = window.rem_size() * 0.875;
    let layout = window
        .text_system()
        .layout_line(label.clone(), font_size, &[run], None);
    f32::from(layout.width).ceil()
}

/// Creates a compact `32px` icon [`HoverButton`] that smoothly expands horizontally on pointer
/// hover (or while [`HoverButton::keep_expanded`] holds) to reveal `label`, then contracts back
/// to an icon at rest.
pub fn hover_expand_button<F, R>(
    id: impl Into<ElementId>,
    kind: HoverButtonKind,
    icon: IconName,
    label: impl Into<SharedString>,
    build: F,
) -> HoverButton
where
    R: IntoElement + 'static,
    F: FnOnce(Button) -> R + 'static,
{
    let label = label.into();
    HoverButton::new_expanding(id, kind, move |btn, expand_t, window| {
        const COLLAPSED_PAD_PX: f32 = 8.0;
        const EXPANDED_PAD_PX: f32 = 10.0;

        let label_gap = icon_label_gap(Size::Medium);
        let label_gap_px = label_gap.to_pixels(window.rem_size());
        let pad_x = ui_rem(COLLAPSED_PAD_PX + (EXPANDED_PAD_PX - COLLAPSED_PAD_PX) * expand_t);
        let accessible_label = label.clone();

        let content = h_flex()
            .items_center()
            .child(Icon::new(icon).with_size(Size::Medium).flex_shrink_0())
            .when(expand_t > 0.0, |row| {
                let label_w = measure_button_label_width(&label, window);
                let label_slot_w = px((f32::from(label_gap_px) + label_w) * expand_t);
                let label_alpha = ((expand_t - 0.1) / 0.9).clamp(0.0, 1.0);
                row.child(
                    div()
                        .w(label_slot_w)
                        .overflow_hidden()
                        .flex_shrink_0()
                        .child(
                            h_flex()
                                .items_center()
                                .pl(label_gap)
                                .opacity(label_alpha)
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .line_height(icon_label_line_height(Size::Medium))
                                        .text_sm()
                                        .font_features(tabular_numerals())
                                        .whitespace_nowrap()
                                        .child(label),
                                ),
                        ),
                )
            });

        build(
            btn.with_size(Size::Medium)
                .px(pad_x)
                .accessibility_label(accessible_label)
                .child(content),
        )
    })
}

/// Builds the balanced 5-bar signal strength meter and tabular-numeral status label row.
///
/// Lucide's partial `signal-high` and `signal-low` glyphs omit taller bars on the top and
/// right, leaving the visible bars bottom-left-shifted inside their `24x24` viewBox. This
/// helper always frames the icon using the full 5-bar `signal` silhouette (`y = 4..20`,
/// `x = 2..22`), layering active warning bars over a dimmed track when overloaded so the
/// icon stays geometrically centered with adjacent text at every size.
pub fn signal_status_content(
    congestion: CongestionLevel,
    label: impl Into<SharedString>,
    size: Size,
    cx: &App,
) -> Div {
    let label = label.into();
    let overloaded = congestion == CongestionLevel::Overloaded;

    let meter = div()
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .map(|this| match size {
            Size::Size(px_size) => this.size(px_size),
            Size::XSmall => this.size_3(),
            Size::Small => this.size_3p5(),
            Size::Medium => this.size_4(),
            Size::Large => this.size_6(),
        })
        .map(|this| {
            if overloaded {
                this.child(
                    Icon::new(IconName::Signal)
                        .with_size(size)
                        .text_color(cx.theme().muted_foreground.opacity(0.32)),
                )
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(IconName::SignalLow)
                                .with_size(size)
                                .text_color(cx.theme().warning),
                        ),
                )
            } else {
                this.child(
                    Icon::new(IconName::Signal)
                        .with_size(size)
                        .text_color(cx.theme().success),
                )
            }
        });

    let text = div()
        .min_w_0()
        .line_height(icon_label_line_height(size))
        .font_features(tabular_numerals())
        .map(|this| match size {
            Size::XSmall => this.text_xs(),
            Size::Small | Size::Medium => this.text_sm(),
            Size::Large => this.text_base(),
            Size::Size(px_size) => this.text_size(px_size),
        })
        .truncate()
        .child(label);

    h_flex()
        .items_center()
        .min_w_0()
        .gap(icon_label_gap(size))
        .child(meter)
        .child(text)
}

/// Renders a native `gpui-kit` dropdown button matching `SettingField::dropdown` identically,
/// allowing custom `SettingItem::render` rows with `12px` descriptions to preserve native
/// dropdown appearance and menu alignment.
pub fn setting_dropdown_button(
    id: impl Into<ElementId>,
    accessible_title: impl Into<SharedString>,
    options: Vec<(SharedString, SharedString)>,
    current_value: SharedString,
    size: Size,
    on_select: impl Fn(SharedString, &mut App) + 'static,
) -> SettingDropdownButton {
    SettingDropdownButton {
        id: id.into(),
        accessible_title: accessible_title.into(),
        options,
        current_value,
        size,
        disabled: false,
        on_select: Rc::new(on_select),
    }
}

// Selection handler invoked with the chosen option key.
type DropdownSelectCallback = Rc<dyn Fn(SharedString, &mut App)>;

/// Native `gpui-kit` settings dropdown trigger returned by [`setting_dropdown_button`].
///
/// Tracks `DropdownMenuPopover` open state so `HoverButton` yields to native selected styling
/// whenever the menu is open instead of painting animated resting/hover styles over it.
#[derive(IntoElement)]
pub struct SettingDropdownButton {
    id: ElementId,
    accessible_title: SharedString,
    options: Vec<(SharedString, SharedString)>,
    current_value: SharedString,
    size: Size,
    disabled: bool,
    on_select: DropdownSelectCallback,
}

impl SettingDropdownButton {
    /// Disables the dropdown trigger and suppresses its popup menu when `disabled` is `true`.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl RenderOnce for SettingDropdownButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let selected_label = self
            .options
            .iter()
            .find(|(value, _)| *value == self.current_value)
            .map(|(_, label)| label.clone())
            .unwrap_or_else(|| self.current_value.clone());
        let title = self.accessible_title;
        let size = self.size;

        if self.disabled {
            return hover_button(self.id, HoverButtonKind::Outline, move |btn| {
                btn.accessibility_label(format!("{title}: {selected_label}"))
                    .label(selected_label)
                    .dropdown_caret(true)
                    .with_size(size)
            })
            .disabled(true);
        }

        let open_state =
            window.use_keyed_state((self.id.clone(), "dropdown-open"), cx, |_, _| false);
        let is_open = *open_state.read(cx);
        let options = self.options;
        let current_value = self.current_value;
        let on_select = self.on_select;

        hover_button(self.id, HoverButtonKind::Outline, move |btn| {
            btn.accessibility_label(format!("{title}: {selected_label}"))
                .label(selected_label)
                .dropdown_caret(true)
                .with_size(size)
                .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                    let on_select = on_select.clone();
                    options.iter().fold(menu, |menu, (value, label)| {
                        let checked = *value == current_value;
                        let value = value.clone();
                        let on_select = on_select.clone();
                        menu.item(PopupMenuItem::new(label.clone()).checked(checked).on_click(
                            move |_, _, cx| {
                                on_select(value.clone(), cx);
                            },
                        ))
                    })
                })
                .on_open_change(move |open, _, cx| {
                    set_flag(&open_state, *open, cx);
                })
        })
        .open(is_open)
    }
}
