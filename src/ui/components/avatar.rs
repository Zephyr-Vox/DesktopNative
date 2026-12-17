//! Circular user avatars (photo with monogram fallback), speaking/presence badges, and server rail
//! monograms.

use crate::ui::components::badges::presence_color;
use crate::ui::components::hover::lerp_oklab;
use client_core::model::PresenceStatus;
use gpui_kit::component::{ActiveTheme as _, Size, theme::oklch};
use gpui_kit::{
    App, BoxShadow, FontWeight, Hsla, ImageSource, IntoElement, ObjectFit, ParentElement as _,
    SharedString, Styled as _, StyledImage as _, div, img, point, prelude::FluentBuilder as _, px,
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

/// Default fallback speaking energy when live post-gain metering is unavailable (e.g. deafened).
const DEFAULT_SPEAKING_ENERGY: f32 = 0.62;

/// Visual speaking highlight ring rendered around voice participant avatars and stage cards.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum SpeakingRing {
    /// Participant is not currently speaking (transparent ring).
    #[default]
    None,
    /// Participant is actively speaking and audible; `level` is normalized loudness in `0.0..=1.0`.
    Active {
        /// Perceptual speaking intensity (`None` uses a balanced steady fallback).
        level: Option<f32>,
    },
    /// Participant is actively speaking while locally muted (steady red `danger` ring).
    Muted,
}

impl SpeakingRing {
    /// Returns normalized speaking energy in `0.0..=1.0` when [`Self::Active`].
    pub fn active_energy(self) -> Option<f32> {
        match self {
            Self::Active { level } => Some(
                level
                    .filter(|v| v.is_finite())
                    .unwrap_or(DEFAULT_SPEAKING_ENERGY)
                    .clamp(0.0, 1.0),
            ),
            Self::None | Self::Muted => None,
        }
    }
}

/// Computes the theme-aware, level-reactive emerald glow color for an active speaker (`0.0..=1.0`).
///
/// Shifts perceptual lightness and chroma smoothly across OkLCH/Oklab: calm emerald on soft speech,
/// vibrant `theme.success` on normal conversation, and luminous mint-emerald on loud peaks.
fn speaking_ring_color(energy: f32, cx: &App) -> Hsla {
    let e = energy.clamp(0.0, 1.0);
    let success = cx.theme().success;
    if cx.theme().is_dark() {
        let quiet = oklch(0.55, 0.12, 152.0).opacity(0.62);
        let peak = oklch(0.79, 0.185, 148.0);
        if e <= 0.5 {
            lerp_oklab(quiet, success, e * 2.0)
        } else {
            lerp_oklab(success, peak, (e - 0.5) * 2.0)
        }
    } else {
        let quiet = oklch(0.64, 0.11, 152.0).opacity(0.55);
        let peak = oklch(0.58, 0.195, 148.0);
        if e <= 0.5 {
            lerp_oklab(quiet, success, e * 2.0)
        } else {
            lerp_oklab(success, peak, (e - 0.5) * 2.0)
        }
    }
}

/// Resolved audio-reactive styling bundle for a voice stage participant card.
pub struct SpeakingCardVisual {
    /// Dynamic 2px card border color.
    pub border: Hsla,
    /// Card surface background subtly illuminated by live speaking energy.
    pub background: Hsla,
    /// Layered `BoxShadow` aura around the card.
    pub shadows: Vec<BoxShadow>,
    /// Optional bottom-edge ambient backlight tint for upward gradient illumination.
    pub backlight_bottom: Option<Hsla>,
}

/// Resolves complete audio-reactive visual layers (border, surface wash, outer glow, and ambient
/// backlight) for a voice stage card.
pub fn speaking_card_visual(speaking: SpeakingRing, base_bg: Hsla, cx: &App) -> SpeakingCardVisual {
    let dark = cx.theme().is_dark();
    match speaking {
        SpeakingRing::None => SpeakingCardVisual {
            border: cx.theme().border,
            background: base_bg,
            shadows: Vec::new(),
            backlight_bottom: None,
        },
        SpeakingRing::Muted => {
            let danger = cx.theme().danger;
            SpeakingCardVisual {
                border: danger,
                background: lerp_oklab(base_bg, danger, if dark { 0.03 } else { 0.025 }),
                shadows: vec![BoxShadow {
                    color: danger.opacity(if dark { 0.12 } else { 0.08 }),
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(6.),
                    spread_radius: px(0.),
                    inset: false,
                }],
                backlight_bottom: Some(danger.opacity(if dark { 0.04 } else { 0.03 })),
            }
        }
        SpeakingRing::Active { .. } => {
            let e = speaking.active_energy().unwrap_or(DEFAULT_SPEAKING_ENERGY);
            let luminous = speaking_ring_color(e, cx);
            let border = lerp_oklab(cx.theme().border, luminous, 0.38 + 0.62 * e);
            let surface_tint = if dark {
                oklch(0.64, 0.14, 148.0)
            } else {
                oklch(0.76, 0.12, 148.0)
            };
            let background = lerp_oklab(
                base_bg,
                surface_tint,
                if dark {
                    0.015 + 0.04 * e
                } else {
                    0.015 + 0.035 * e
                },
            );
            let shadows = vec![
                // Delicate inner rim highlight that illuminates the inside edge of the card.
                BoxShadow {
                    color: luminous.opacity(if dark {
                        0.04 + 0.08 * e
                    } else {
                        0.03 + 0.06 * e
                    }),
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(6.0 + 6.0 * e),
                    spread_radius: px(0.),
                    inset: true,
                },
                BoxShadow {
                    color: luminous.opacity(if dark {
                        0.08 + 0.18 * e
                    } else {
                        0.05 + 0.12 * e
                    }),
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(5.0 + 10.0 * e),
                    spread_radius: px(0.),
                    inset: false,
                },
            ];
            let backlight_bottom = Some(luminous.opacity(if dark {
                0.025 + 0.075 * e
            } else {
                0.02 + 0.055 * e
            }));
            SpeakingCardVisual {
                border,
                background,
                shadows,
                backlight_bottom,
            }
        }
    }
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
    let is_compact = matches!(size, Size::XSmall) || matches!(size, Size::Size(d) if d <= px(22.));
    let is_large_voice_avatar = !is_compact && !matches!(size, Size::Small);
    let ring_pad = if is_compact { px(1.) } else { px(2.) };
    let dark = cx.theme().is_dark();

    let (ring_color, ring_shadows, active_energy) = match speaking {
        SpeakingRing::Active { .. } => {
            let e = speaking.active_energy().unwrap_or(DEFAULT_SPEAKING_ENERGY);
            let color = speaking_ring_color(e, cx);
            let shadows = if is_compact {
                vec![BoxShadow {
                    color: color.opacity(if dark {
                        0.12 + 0.24 * e
                    } else {
                        0.08 + 0.16 * e
                    }),
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(2.0 + 3.0 * e),
                    spread_radius: px(0.),
                    inset: false,
                }]
            } else {
                vec![BoxShadow {
                    color: color.opacity(if dark {
                        0.14 + 0.24 * e
                    } else {
                        0.10 + 0.16 * e
                    }),
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(4.0 + 7.0 * e),
                    spread_radius: px(0.),
                    inset: false,
                }]
            };
            (color, shadows, Some(e))
        }
        SpeakingRing::Muted => {
            let danger = cx.theme().danger;
            let shadows = vec![BoxShadow {
                color: danger.opacity(if dark { 0.16 } else { 0.10 }),
                offset: point(px(0.), px(0.)),
                blur_radius: px(if is_compact { 3.0 } else { 5.0 }),
                spread_radius: px(0.),
                inset: false,
            }];
            (danger, shadows, None)
        }
        SpeakingRing::None => (cx.theme().transparent, Vec::new(), None),
    };

    div()
        .relative()
        .flex_shrink_0()
        .when(has_voice_ring, |this| {
            this.p(ring_pad)
                .rounded_full()
                .border_2()
                .border_color(ring_color)
                .when(!ring_shadows.is_empty(), |ring| ring.shadow(ring_shadows))
                // Concentric acoustic aura ripples around large voice-stage avatars (zero layout shift).
                .when_some(
                    is_large_voice_avatar.then_some(active_energy).flatten(),
                    |ring, e| {
                        let primary_offset = px(-(2.5 + 4.0 * e));
                        let primary_alpha = if dark {
                            0.10 + 0.24 * e
                        } else {
                            0.08 + 0.18 * e
                        };
                        let harmonic = ((e - 0.45) / 0.55).clamp(0.0, 1.0);
                        let harmonic_offset = px(-(5.5 + 5.5 * harmonic));
                        ring.child(
                            div()
                                .absolute()
                                .inset(primary_offset)
                                .rounded_full()
                                .border_1()
                                .border_color(ring_color.opacity(primary_alpha)),
                        )
                        .when(harmonic > 0.01, |ring| {
                            ring.child(
                                div()
                                    .absolute()
                                    .inset(harmonic_offset)
                                    .rounded_full()
                                    .border_1()
                                    .border_color(
                                        ring_color
                                            .opacity((if dark { 0.14 } else { 0.10 }) * harmonic),
                                    ),
                            )
                        })
                    },
                )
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
