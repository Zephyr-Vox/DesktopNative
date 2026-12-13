//! Circular user avatars (photo with monogram fallback), speaking/presence badges, and server rail
//! monograms.

use crate::ui::components::badges::presence_color;
use client_core::model::PresenceStatus;
use gpui_kit::component::{ActiveTheme as _, Size, theme::oklch};
use gpui_kit::{
    App, FontWeight, Hsla, ImageSource, IntoElement, ObjectFit, ParentElement as _, SharedString,
    Styled as _, StyledImage as _, div, img, prelude::FluentBuilder as _, px,
};
use std::hash::{Hash as _, Hasher as _};

// Extracts up to two uppercase initials from a display name for fallback avatars.
fn avatar_initials(name: &str) -> SharedString {
    let mut initials: String = name
        .split_whitespace()
        .filter_map(|word| word.chars().next())
        .take(2)
        .collect();
    if initials.chars().count() < 2 {
        initials = name.chars().take(2).collect();
    }
    initials.to_uppercase().into()
}

// Resolves deterministic OkLCH surface, foreground, and border colors matching `gpui-kit`'s
// 12-hue WCAG-AA identity ring for a given initials string.
fn avatar_identity_colors(initials: &str, cx: &App) -> (Hsla, Hsla, Hsla) {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    initials.hash(&mut hasher);
    let hue = (hasher.finish() % 12) as f32 * 30.0;
    if cx.theme().is_dark() {
        (
            oklch(0.30, 0.05, hue),
            oklch(0.82, 0.11, hue),
            oklch(0.36, 0.06, hue),
        )
    } else {
        (
            oklch(0.97, 0.032, hue),
            oklch(0.50, 0.145, hue),
            oklch(0.89, 0.05, hue),
        )
    }
}

// Builds the centered monogram fallback element shared between plain, loading, and error states.
fn render_monogram_fallback(
    initials: SharedString,
    inner_diameter: gpui_kit::Pixels,
    font_size: gpui_kit::Pixels,
    bg: Hsla,
    fg: Hsla,
) -> gpui_kit::AnyElement {
    div()
        .size_full()
        .rounded_full()
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .w_full()
                .text_center()
                .whitespace_nowrap()
                .text_size(font_size)
                .line_height(inner_diameter)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(fg)
                .child(initials),
        )
        .into_any_element()
}

/// Renders a circular user avatar displaying `image` when available, falling back to a balanced
/// two-letter monogram circle while loading, on decode error, or when no avatar is set.
///
/// Uses `w_full().text_center()` with an explicit inner-diameter line height instead of
/// shrink-to-fit flexbox centering so fallback initials never drift leftward from integer box
/// rounding or clip inside compact (`20px`) channel-tree circles.
pub fn user_avatar(
    name: &str,
    image: Option<ImageSource>,
    size: Size,
    cx: &App,
) -> impl IntoElement {
    let (diameter, font_size) = match size {
        Size::XSmall => (px(20.), px(9.)),
        Size::Small => (px(28.), px(11.)),
        Size::Medium => (px(48.), px(16.)),
        Size::Large => (px(64.), px(22.)),
        Size::Size(d) => (d, (d * 0.375).max(px(9.))),
    };
    let inner_diameter = (diameter - px(2.)).max(px(1.));
    let initials = avatar_initials(name);
    let (bg, fg, identity_border) = avatar_identity_colors(&initials, cx);
    let border = if image.is_some() {
        cx.theme().border
    } else {
        identity_border
    };

    let container = div()
        .size(diameter)
        .flex_shrink_0()
        .rounded_full()
        .overflow_hidden()
        .bg(bg)
        .border_1()
        .border_color(border)
        .flex()
        .items_center()
        .justify_center();

    if let Some(source) = image {
        let loading_initials = initials.clone();
        let fallback_initials = initials;
        container.child(
            img(source)
                .size_full()
                .object_fit(ObjectFit::Cover)
                .rounded_full()
                .with_loading(move || {
                    render_monogram_fallback(
                        loading_initials.clone(),
                        inner_diameter,
                        font_size,
                        bg,
                        fg,
                    )
                })
                .with_fallback(move || {
                    render_monogram_fallback(
                        fallback_initials.clone(),
                        inner_diameter,
                        font_size,
                        bg,
                        fg,
                    )
                }),
        )
    } else {
        container.child(render_monogram_fallback(
            initials,
            inner_diameter,
            font_size,
            bg,
            fg,
        ))
    }
}

/// Visual speaking highlight ring rendered around voice participant avatars.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SpeakingRing {
    /// Participant is not currently speaking (transparent ring).
    #[default]
    None,
    /// Participant is actively speaking and audible (green `success` ring).
    Active,
    /// Participant is actively speaking while locally muted (red `danger` ring).
    Muted,
}

/// Renders an avatar with a speaking highlight ring (for voice slots) or an optional
/// corner presence dot (for self-profile and member-directory rows).
pub fn avatar_with_status(
    name: &str,
    image: Option<ImageSource>,
    size: Size,
    status: Option<PresenceStatus>,
    speaking: SpeakingRing,
    cx: &App,
) -> impl IntoElement {
    let has_voice_ring = status.is_none();
    let ring_pad = match size {
        Size::XSmall => px(1.),
        Size::Size(d) if d <= px(22.) => px(1.),
        _ => px(2.),
    };
    let ring_color = match speaking {
        SpeakingRing::Active => cx.theme().success,
        SpeakingRing::Muted => cx.theme().danger,
        SpeakingRing::None => cx.theme().transparent,
    };

    div()
        .relative()
        .flex_shrink_0()
        .when(has_voice_ring, |this| {
            this.p(ring_pad)
                .rounded_full()
                .border_2()
                .border_color(ring_color)
        })
        .child(user_avatar(name, image, size, cx))
        .when_some(status, |this, st| {
            this.child(
                div()
                    .absolute()
                    .bottom(px(-1.))
                    .right(px(-1.))
                    .size(px(10.))
                    .rounded_full()
                    .bg(presence_color(st, cx))
                    .border_2()
                    .border_color(cx.theme().sidebar),
            )
        })
}

/// Returns up to 2 uppercase monogram letters for a server display name.
pub fn server_monogram(name: &str) -> String {
    let chars: Vec<char> = name
        .split_whitespace()
        .filter_map(|word| word.chars().next())
        .take(2)
        .collect();
    if chars.len() >= 2 {
        chars.into_iter().collect::<String>().to_uppercase()
    } else {
        name.chars().take(2).collect::<String>().to_uppercase()
    }
}
