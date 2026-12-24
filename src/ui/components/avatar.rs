//! Circular user avatars (photo with monogram fallback), speaking/presence badges, and server rail
//! monograms.

use crate::ui::components::badges::presence_color;
use crate::ui::components::hover::{hover_surface, lerp_oklab};
use crate::ui::tokens::{
    ui_px, ui_rem, ui_scale_factor, workspace_card_bg, workspace_card_hover_bg,
};
use client_core::model::PresenceStatus;
use gpui_kit::base::{Transition, transition};
use gpui_kit::component::{ActiveTheme as _, Size, theme::oklch};
use gpui_kit::{
    App, BoxShadow, Div, ElementId, FontWeight, Hsla, ImageSource, IntoElement, ObjectFit,
    ParentElement as _, RenderOnce, SharedString, Stateful, Styled as _, StyledImage as _, Window,
    div, img, point, prelude::FluentBuilder as _, px,
};
use std::hash::{Hash as _, Hasher as _};
use std::time::Duration;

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
        Size::XSmall => (ui_px(20., cx), ui_px(9., cx)),
        Size::Small => (ui_px(28., cx), ui_px(11., cx)),
        Size::Medium => (ui_px(48., cx), ui_px(16., cx)),
        Size::Large => (ui_px(64., cx), ui_px(22., cx)),
        Size::Size(d) => (d, (d * 0.375).max(ui_px(9., cx))),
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

/// Duration for smooth speaking glow fade-in / fade-out transitions.
const SPEAKING_FADE_MS: u64 = 120;

/// Duration for interpolating between ~30 Hz audio loudness telemetry updates at display refresh rate.
const SPEAKING_LEVEL_SMOOTH_MS: u64 = 85;

/// Default fallback speaking energy when live post-gain metering is unavailable (e.g. deafened).
const DEFAULT_SPEAKING_ENERGY: f32 = 0.62;

/// Frame-interpolated speaking animation state sampled at display refresh rate.
#[derive(Debug, Clone, Copy)]
struct SmoothedSpeaking {
    active_mix: f32,
    muted_mix: f32,
    energy: f32,
}

impl SmoothedSpeaking {
    fn from_ring(speaking: SpeakingRing) -> Self {
        match speaking {
            SpeakingRing::None => Self {
                active_mix: 0.0,
                muted_mix: 0.0,
                energy: DEFAULT_SPEAKING_ENERGY,
            },
            SpeakingRing::Active { .. } => Self {
                active_mix: 1.0,
                muted_mix: 0.0,
                energy: speaking.active_energy().unwrap_or(DEFAULT_SPEAKING_ENERGY),
            },
            SpeakingRing::Muted => Self {
                active_mix: 0.0,
                muted_mix: 1.0,
                energy: DEFAULT_SPEAKING_ENERGY,
            },
        }
    }
}

fn sample_speaking_motion(
    id: &ElementId,
    speaking: SpeakingRing,
    window: &mut Window,
    cx: &mut App,
) -> SmoothedSpeaking {
    let last_energy = window.use_keyed_state((id.clone(), "speaking-last-energy"), cx, |_, _| 0.0);
    if let Some(e) = speaking.active_energy() {
        let prev = *last_energy.read(cx);
        if (prev - e).abs() > f32::EPSILON {
            last_energy.update(cx, |val, _| *val = e);
        }
    }
    let energy_target = *last_energy.read(cx);

    let (active_target, muted_target) = match speaking {
        SpeakingRing::None => (0.0_f32, 0.0_f32),
        SpeakingRing::Active { .. } => (1.0_f32, 0.0_f32),
        SpeakingRing::Muted => (0.0_f32, 1.0_f32),
    };

    let easing = cx.theme().motion_tokens().easing_move.clone();
    let fade_policy = Transition::new(Duration::from_millis(SPEAKING_FADE_MS))
        .ease(move |p| easing.sample(p).clamp(0.0, 1.0));
    let level_policy = Transition::new(Duration::from_millis(SPEAKING_LEVEL_SMOOTH_MS));

    let active_mix = transition(
        (id.clone(), "speaking-active-mix"),
        active_target,
        fade_policy.clone(),
        window,
        cx,
    )
    .clamp(0.0, 1.0);
    let muted_mix = transition(
        (id.clone(), "speaking-muted-mix"),
        muted_target,
        fade_policy,
        window,
        cx,
    )
    .clamp(0.0, 1.0);
    let settled_silent = active_target <= 0.0 && active_mix <= 0.001;
    if settled_silent && *last_energy.read(cx) > 0.0 {
        last_energy.update(cx, |val, _| *val = 0.0);
    }
    let energy = transition(
        (id.clone(), "speaking-energy"),
        if settled_silent { 0.0 } else { energy_target },
        if settled_silent {
            Transition::new(Duration::ZERO)
        } else {
            level_policy
        },
        window,
        cx,
    )
    .clamp(0.0, 1.0);

    SmoothedSpeaking {
        active_mix,
        muted_mix,
        energy,
    }
}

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

/// Computes the theme-aware, level-reactive green glow color for an active speaker (`0.0..=1.0`).
///
/// Shifts perceptual lightness and chroma smoothly across OkLCH/Oklab:
/// - Dark mode: calm emerald on soft speech, `theme.success` on normal conversation, and luminous
///   mint-emerald on loud peaks.
/// - Light mode: airy spring green on soft speech, crisp Apple-style vibrant green on normal
///   conversation, and energetic saturated green on loud peaks so card rings and ambient glow stay
///   fresh and luminous on white surfaces without darkening into muddy teal.
fn speaking_ring_color(energy: f32, cx: &App) -> Hsla {
    let e = energy.clamp(0.0, 1.0);
    if cx.theme().is_dark() {
        let success = cx.theme().success;
        let quiet = oklch(0.55, 0.12, 152.0).opacity(0.62);
        let peak = oklch(0.79, 0.185, 148.0);
        if e <= 0.5 {
            lerp_oklab(quiet, success, e * 2.0)
        } else {
            lerp_oklab(success, peak, (e - 0.5) * 2.0)
        }
    } else {
        let quiet = oklch(0.80, 0.155, 147.0).opacity(0.62);
        let normal = oklch(0.73, 0.194, 147.4);
        let peak = oklch(0.69, 0.190, 146.5);
        if e <= 0.5 {
            lerp_oklab(quiet, normal, e * 2.0)
        } else {
            lerp_oklab(normal, peak, (e - 0.5) * 2.0)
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

fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

fn speaking_card_visual_smoothed(
    smoothed: SmoothedSpeaking,
    base_bg: Hsla,
    base_border: Hsla,
    cx: &App,
) -> SpeakingCardVisual {
    let dark = cx.theme().is_dark();
    let active = smoothed.active_mix;
    let muted = smoothed.muted_mix;
    let sum = active + muted;
    if sum <= 0.001 {
        return SpeakingCardVisual {
            border: base_border,
            background: base_bg,
            shadows: Vec::new(),
            backlight_bottom: None,
        };
    }

    let total = sum.clamp(0.0, 1.0);
    let muted_share = (muted / sum).clamp(0.0, 1.0);
    let e = smoothed.energy;
    let luminous = speaking_ring_color(e, cx);
    let danger = cx.theme().danger;
    let accent = lerp_oklab(luminous, danger, muted_share);

    let border_strength = lerp_f32(0.38 + 0.62 * e, 1.0, muted_share);
    let border = lerp_oklab(base_border, accent, total * border_strength);

    let active_surface_tint = if dark {
        oklch(0.64, 0.14, 148.0)
    } else {
        oklch(0.84, 0.135, 147.0)
    };
    let surface_tint = lerp_oklab(active_surface_tint, danger, muted_share);
    let surface_mix = lerp_f32(
        if dark {
            0.015 + 0.04 * e
        } else {
            0.015 + 0.035 * e
        },
        if dark { 0.03 } else { 0.025 },
        muted_share,
    );
    let background = lerp_oklab(base_bg, surface_tint, total * surface_mix);

    let scale = ui_scale_factor(cx);
    let mut shadows = Vec::with_capacity(2);
    if active > 0.001 {
        // Delicate inner rim highlight that illuminates the inside edge of the card.
        shadows.push(BoxShadow {
            color: luminous.opacity(
                active
                    * if dark {
                        0.04 + 0.08 * e
                    } else {
                        0.03 + 0.06 * e
                    },
            ),
            offset: point(px(0.), px(0.)),
            blur_radius: px((6.0 + 6.0 * e) * scale),
            spread_radius: px(0.),
            inset: true,
        });
    }
    let outer_alpha = total
        * lerp_f32(
            if dark {
                0.08 + 0.18 * e
            } else {
                0.07 + 0.16 * e
            },
            if dark { 0.12 } else { 0.09 },
            muted_share,
        );
    let outer_blur = lerp_f32(5.0 + 10.0 * e, 6.0, muted_share);
    shadows.push(BoxShadow {
        color: accent.opacity(outer_alpha),
        offset: point(px(0.), px(0.)),
        blur_radius: px(outer_blur * scale),
        spread_radius: px(0.),
        inset: false,
    });

    let backlight_alpha = total
        * lerp_f32(
            if dark {
                0.025 + 0.075 * e
            } else {
                0.02 + 0.055 * e
            },
            if dark { 0.04 } else { 0.03 },
            muted_share,
        );
    SpeakingCardVisual {
        border,
        background,
        shadows,
        backlight_bottom: Some(accent.opacity(backlight_alpha)),
    }
}

/// Interactive voice-stage card wrapper combining smooth hover tracking with 60/120fps
/// audio-reactive speaking glow transitions.
#[derive(IntoElement)]
pub struct SpeakingCardSurface<F: FnOnce(SpeakingCardVisual, &App) -> Stateful<Div> + 'static> {
    id: ElementId,
    speaking: SpeakingRing,
    wallpaper_opacity: Option<f32>,
    build: F,
}

impl<F> SpeakingCardSurface<F>
where
    F: FnOnce(SpeakingCardVisual, &App) -> Stateful<Div> + 'static,
{
    /// Enables translucent resting/hover card fills coupled to `wallpaper_opacity` over wallpapers.
    pub fn wallpaper_opacity(mut self, wallpaper_opacity: Option<f32>) -> Self {
        self.wallpaper_opacity = wallpaper_opacity;
        self
    }
}

impl<F> RenderOnce for SpeakingCardSurface<F>
where
    F: FnOnce(SpeakingCardVisual, &App) -> Stateful<Div> + 'static,
{
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let smoothed = sample_speaking_motion(&self.id, self.speaking, window, cx);
        let id = self.id;
        let wallpaper_opacity = self.wallpaper_opacity;
        let build = self.build;
        hover_surface(id, move |t, cx| {
            let base_bg = lerp_oklab(
                workspace_card_bg(wallpaper_opacity, cx),
                workspace_card_hover_bg(wallpaper_opacity, cx),
                t,
            );
            // Keep resting/hover voice cards borderless (`.border_2()` stays reserved on the
            // card element so speaking highlights fade in cleanly with zero layout shift).
            let visual =
                speaking_card_visual_smoothed(smoothed, base_bg, cx.theme().transparent, cx);
            build(visual, cx)
        })
    }
}

/// Wraps a voice stage participant card with smooth hover and audio-reactive glow transitions.
pub fn speaking_card_surface<F>(
    id: impl Into<ElementId>,
    speaking: SpeakingRing,
    build: F,
) -> SpeakingCardSurface<F>
where
    F: FnOnce(SpeakingCardVisual, &App) -> Stateful<Div> + 'static,
{
    SpeakingCardSurface {
        id: id.into(),
        speaking,
        wallpaper_opacity: None,
        build,
    }
}

/// Avatar element with optional speaking ring or corner presence indicator.
///
/// Call [`Self::speaking_id`] to enable 60/120fps frame-interpolated speaking ring animations.
#[derive(IntoElement)]
pub struct AvatarWithStatus {
    name: SharedString,
    image: Option<ImageSource>,
    size: Size,
    status: Option<PresenceStatus>,
    speaking: SpeakingRing,
    speaking_id: Option<ElementId>,
}

impl AvatarWithStatus {
    /// Assigns a stable element ID for smooth frame-rate interpolation of the speaking ring.
    pub fn speaking_id(mut self, id: impl Into<ElementId>) -> Self {
        self.speaking_id = Some(id.into());
        self
    }
}

impl RenderOnce for AvatarWithStatus {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let scale = ui_scale_factor(cx);
        let has_voice_ring = self.status.is_none();
        let is_compact = matches!(self.size, Size::XSmall)
            || matches!(self.size, Size::Size(d) if d <= ui_px(22., cx));
        let is_large_voice_avatar = !is_compact && !matches!(self.size, Size::Small);
        let ring_pad = if is_compact {
            ui_px(1., cx)
        } else {
            ui_px(2., cx)
        };
        let dark = cx.theme().is_dark();

        let smoothed = match (has_voice_ring, self.speaking_id.as_ref()) {
            (true, Some(id)) => sample_speaking_motion(id, self.speaking, window, cx),
            _ => SmoothedSpeaking::from_ring(self.speaking),
        };

        let active = smoothed.active_mix;
        let muted = smoothed.muted_mix;
        let sum = active + muted;
        let e = smoothed.energy;

        let (ring_color, ring_shadows, active_energy) = if sum <= 0.001 {
            (cx.theme().transparent, Vec::new(), None)
        } else {
            let total = sum.clamp(0.0, 1.0);
            let muted_share = (muted / sum).clamp(0.0, 1.0);
            let active_color = speaking_ring_color(e, cx);
            let accent = lerp_oklab(active_color, cx.theme().danger, muted_share);
            let ring_visible_color = lerp_oklab(cx.theme().transparent, accent, total);

            let (active_alpha, active_blur, muted_blur) = if is_compact {
                (
                    if dark {
                        0.12 + 0.24 * e
                    } else {
                        0.08 + 0.16 * e
                    },
                    2.0 + 3.0 * e,
                    3.0,
                )
            } else {
                (
                    if dark {
                        0.14 + 0.24 * e
                    } else {
                        0.10 + 0.16 * e
                    },
                    4.0 + 7.0 * e,
                    5.0,
                )
            };
            let muted_alpha = if dark { 0.16 } else { 0.10 };
            let shadow_alpha = total * lerp_f32(active_alpha, muted_alpha, muted_share);
            let shadow_blur = lerp_f32(active_blur, muted_blur, muted_share);
            let shadows = vec![BoxShadow {
                color: accent.opacity(shadow_alpha),
                offset: point(px(0.), px(0.)),
                blur_radius: px(shadow_blur * scale),
                spread_radius: px(0.),
                inset: false,
            }];
            let ripple = (active > 0.001).then_some((e, active, active_color));
            (ring_visible_color, shadows, ripple)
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
                        |ring, (e, mix, color)| {
                            let primary_offset = px(-(2.5 + 4.0 * e) * scale);
                            let primary_alpha = mix
                                * if dark {
                                    0.10 + 0.24 * e
                                } else {
                                    0.08 + 0.18 * e
                                };
                            let harmonic = ((e - 0.45) / 0.55).clamp(0.0, 1.0);
                            let harmonic_offset = px(-(5.5 + 5.5 * harmonic) * scale);
                            ring.child(
                                div()
                                    .absolute()
                                    .inset(primary_offset)
                                    .rounded_full()
                                    .border_1()
                                    .border_color(color.opacity(primary_alpha)),
                            )
                            .when(harmonic > 0.01, |ring| {
                                ring.child(
                                    div()
                                        .absolute()
                                        .inset(harmonic_offset)
                                        .rounded_full()
                                        .border_1()
                                        .border_color(color.opacity(
                                            mix * (if dark { 0.14 } else { 0.10 }) * harmonic,
                                        )),
                                )
                            })
                        },
                    )
            })
            .child(user_avatar(&self.name, self.image, self.size, cx))
            .when_some(self.status, |this, st| {
                this.child(
                    div()
                        .absolute()
                        .bottom(ui_rem(-1.))
                        .right(ui_rem(-1.))
                        .size(ui_rem(10.))
                        .rounded_full()
                        .bg(presence_color(st, cx))
                        .border_2()
                        .border_color(cx.theme().sidebar),
                )
            })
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
    _cx: &App,
) -> AvatarWithStatus {
    AvatarWithStatus {
        name: name.to_string().into(),
        image,
        size,
        status,
        speaking,
        speaking_id: None,
    }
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

/// Renders a rounded-square server icon displaying `image` when set, falling back to a centered
/// two-letter monogram when loading, missing, or failing decode.
pub fn server_icon_view(
    name: &str,
    image: Option<ImageSource>,
    size: gpui_kit::Pixels,
    bg: Hsla,
    fg: Hsla,
) -> impl IntoElement {
    let monogram: SharedString = server_monogram(name).into();
    let font_size = (size * 0.34).max(px(10.));
    let fallback = |label: SharedString, bg: Hsla, fg: Hsla, font_size: gpui_kit::Pixels| {
        div()
            .size_full()
            .rounded_lg()
            .bg(bg)
            .flex()
            .items_center()
            .justify_center()
            .text_size(font_size)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(fg)
            .child(label)
            .into_any_element()
    };

    let container = div()
        .size(size)
        .flex_shrink_0()
        .rounded_lg()
        .overflow_hidden()
        .bg(bg)
        .flex()
        .items_center()
        .justify_center();

    if let Some(source) = image {
        let loading_label = monogram.clone();
        let err_label = monogram;
        container.child(
            img(source)
                .size_full()
                .object_fit(ObjectFit::Cover)
                .rounded_lg()
                .with_loading(move || fallback(loading_label.clone(), bg, fg, font_size))
                .with_fallback(move || fallback(err_label.clone(), bg, fg, font_size)),
        )
    } else {
        container.child(fallback(monogram, bg, fg, font_size))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speaking_ring_active_energy_clamps_and_handles_fallbacks() {
        assert_eq!(SpeakingRing::None.active_energy(), None);
        assert_eq!(SpeakingRing::Muted.active_energy(), None);
        assert_eq!(
            SpeakingRing::Active { level: None }.active_energy(),
            Some(DEFAULT_SPEAKING_ENERGY)
        );
        assert_eq!(
            SpeakingRing::Active {
                level: Some(f32::NAN)
            }
            .active_energy(),
            Some(DEFAULT_SPEAKING_ENERGY)
        );
        assert_eq!(
            SpeakingRing::Active {
                level: Some(f32::INFINITY)
            }
            .active_energy(),
            Some(DEFAULT_SPEAKING_ENERGY)
        );
        assert_eq!(
            SpeakingRing::Active { level: Some(-0.4) }.active_energy(),
            Some(0.0)
        );
        assert_eq!(
            SpeakingRing::Active { level: Some(1.6) }.active_energy(),
            Some(1.0)
        );
        assert_eq!(
            SpeakingRing::Active { level: Some(0.42) }.active_energy(),
            Some(0.42)
        );
    }

    #[test]
    fn smoothed_speaking_and_lerp_f32_respect_endpoints() {
        let none = SmoothedSpeaking::from_ring(SpeakingRing::None);
        assert_eq!(none.active_mix, 0.0);
        assert_eq!(none.muted_mix, 0.0);

        let active = SmoothedSpeaking::from_ring(SpeakingRing::Active { level: Some(0.8) });
        assert_eq!(active.active_mix, 1.0);
        assert_eq!(active.muted_mix, 0.0);
        assert_eq!(active.energy, 0.8);

        let muted = SmoothedSpeaking::from_ring(SpeakingRing::Muted);
        assert_eq!(muted.active_mix, 0.0);
        assert_eq!(muted.muted_mix, 1.0);

        assert_eq!(lerp_f32(2.0, 10.0, -0.5), 2.0);
        assert_eq!(lerp_f32(2.0, 10.0, 0.5), 6.0);
        assert_eq!(lerp_f32(2.0, 10.0, 1.5), 10.0);
    }
}
