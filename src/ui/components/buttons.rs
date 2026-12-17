//! Standardized icon-label buttons, menu rows, signal meters, and settings dropdown triggers.

use crate::ui::tokens::{secondary_surface_active, secondary_surface_hover, tabular_numerals};
use client_core::model::CongestionLevel;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable, Size,
    button::{Button, ButtonCustomVariant},
    h_flex,
    menu::{DropdownMenu as _, PopupMenuItem},
};
use gpui_kit::{
    Anchor, App, ElementId, FontWeight, Hsla, IntoElement, ParentElement as _, Pixels, RenderOnce,
    SharedString, Styled as _, Window, div, prelude::FluentBuilder as _, px,
};

// Returns the standardized horizontal gap between icon and text for a given component size.
fn icon_label_gap(size: Size) -> Pixels {
    match size {
        Size::XSmall => px(4.),
        Size::Small | Size::Medium => px(6.),
        Size::Large | Size::Size(_) => px(8.),
    }
}

// Returns an even-pixel line height that fits MiSans's full ascent + descent (`~1.33x`
// font size) so `.truncate()` (`overflow_hidden`) never clips Latin descenders (`g`, `y`,
// `p`) while still avoiding half-pixel taffy rounding drift inside 20/24/32px buttons.
fn icon_label_line_height(size: Size) -> Pixels {
    match size {
        Size::XSmall => px(16.),
        Size::Small | Size::Medium => px(20.),
        Size::Large => px(24.),
        Size::Size(px_size) => px_size * 1.35,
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
                Size::Large => this.text_lg(),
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

/// Creates a native `gpui-kit` [`Button`] rendered through a caller-configured [`IconLabel`],
/// preserving all native button variants, hover/active states, and accessibility labels.
pub fn icon_label_button(id: impl Into<ElementId>, content: IconLabel) -> Button {
    let size = content.size;
    let accessible = content.label.clone();
    Button::new(id)
        .with_size(size)
        .accessibility_label(accessible)
        .child(content)
}

/// Creates a native `gpui-kit` [`Button`] with a standardized [`IconLabel`] at `size`.
pub fn labeled_button(
    id: impl Into<ElementId>,
    icon: IconName,
    label: impl Into<SharedString>,
    size: Size,
) -> Button {
    icon_label_button(id, IconLabel::new(icon, label).with_size(size))
}

/// Creates a [`labeled_button`] that cleanly swaps its leading icon for `gpui-kit`'s native
/// rotating [`Button::loading`] spinner when `loading` is `true`, avoiding duplicate icons.
pub fn labeled_button_loading(
    id: impl Into<ElementId>,
    icon: IconName,
    label: impl Into<SharedString>,
    size: Size,
    loading: bool,
) -> Button {
    if !loading {
        return labeled_button(id, icon, label, size);
    }
    let label = label.into();
    Button::new(id)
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
                    Size::Large => this.text_lg(),
                    Size::Size(px_size) => this.text_size(px_size),
                })
                .truncate()
                .child(label),
        )
}

/// Creates a roomy (`32px` tall) full-width dropdown/context-menu [`Button`] pairing a
/// `14px` icon with crisp `text_xs` (`12px`) text and `8px` spacing.
pub fn context_menu_button(
    id: impl Into<ElementId>,
    icon: IconName,
    label: impl Into<SharedString>,
) -> Button {
    context_menu_button_loading(id, icon, label, false)
}

/// Creates a [`context_menu_button`] that swaps its leading icon for a native loading spinner
/// while `loading` is `true`.
pub fn context_menu_button_loading(
    id: impl Into<ElementId>,
    icon: IconName,
    label: impl Into<SharedString>,
    loading: bool,
) -> Button {
    let label = label.into();
    if loading {
        return Button::new(id)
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
                    .line_height(px(16.))
                    .text_xs()
                    .truncate()
                    .child(label),
            );
    }
    Button::new(id)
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
                        .line_height(px(16.))
                        .text_xs()
                        .truncate()
                        .child(label),
                ),
        )
}

/// Creates a native `gpui-kit` [`Button`] showing a balanced 5-bar signal strength icon
/// paired with a latency/status label.
///
/// Lucide's partial `signal-high` and `signal-low` glyphs omit taller bars on the top and
/// right, leaving the visible bars bottom-left-shifted inside their `24x24` viewBox. This
/// helper always frames the icon using the full 5-bar `signal` silhouette (`y = 4..20`,
/// `x = 2..22`), layering active warning bars over a dimmed track when overloaded so the
/// icon stays geometrically centered with adjacent text at every size.
pub fn signal_status_button(
    id: impl Into<ElementId>,
    congestion: CongestionLevel,
    label: impl Into<SharedString>,
    size: Size,
    cx: &App,
) -> Button {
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
            Size::Large => this.text_lg(),
            Size::Size(px_size) => this.text_size(px_size),
        })
        .truncate()
        .child(label.clone());

    Button::new(id)
        .with_size(size)
        .accessibility_label(label)
        .child(
            h_flex()
                .items_center()
                .min_w_0()
                .gap(icon_label_gap(size))
                .child(meter)
                .child(text),
        )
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
    on_select: impl Fn(SharedString, &mut App) + Clone + 'static,
) -> impl IntoElement {
    let selected_label = options
        .iter()
        .find(|(value, _)| *value == current_value)
        .map(|(_, label)| label.clone())
        .unwrap_or_else(|| current_value.clone());
    let title = accessible_title.into();

    Button::new(id)
        .accessibility_label(format!("{title}: {selected_label}"))
        .label(selected_label)
        .dropdown_caret(true)
        .outline()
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
}

/// High-contrast secondary button variant using theme-aware surface mixes.
///
/// `gpui-kit`'s built-in `Button::secondary()` uses near-identical normal and hover fills in Dark
/// mode and identical fills in Light mode; this variant preserves neutral secondary styling while
/// providing unmistakable hover and active-press feedback in both themes.
pub fn secondary_button_variant(cx: &App) -> ButtonCustomVariant {
    ButtonCustomVariant::new(cx)
        .color(cx.theme().secondary)
        .foreground(cx.theme().secondary_foreground)
        .hover(secondary_surface_hover(cx))
        .hover_foreground(cx.theme().foreground)
        .active(secondary_surface_active(cx))
}
