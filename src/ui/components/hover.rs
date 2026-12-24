//! Smooth Oklab hover color transitions for interactive surfaces and `gpui-kit` buttons.
//!
//! Uses `gpui_kit::base::transition` keyed per `ElementId` so pointer enter/leave reverses smoothly
//! from the current interpolated color over `Theme::motion_tokens().duration_fast`, stops
//! requesting animation frames once settled, and honors the system reduced-motion setting.

use crate::ui::tokens::{secondary_surface_active, secondary_surface_hover};
use gpui_kit::base::{Transition, transition};
use gpui_kit::component::{
    ActiveTheme as _, Colorize as _, Disableable as _, Selectable,
    button::{Button, ButtonCustomVariant, ButtonVariant, ButtonVariants as _},
};
use gpui_kit::{
    AnyElement, App, Bounds, DispatchPhase, Div, Element, ElementId, Entity, GlobalElementId,
    Hitbox, HitboxBehavior, Hsla, InspectorElementId, IntoElement, LayoutId, MouseExitEvent,
    MouseMoveEvent, Pixels, RenderOnce, Stateful, StatefulInteractiveElement as _, Styled as _,
    Window, prelude::FluentBuilder as _, transparent_white,
};
use std::rc::Rc;
use std::time::Duration;

// Updates a keyed boolean flag and notifies observers only when its value changes.
pub(super) fn set_flag(flag: &Entity<bool>, value: bool, cx: &mut App) {
    flag.update(cx, |state, cx| {
        if *state != value {
            *state = value;
            cx.notify();
        }
    });
}

// Extra hover callback composed alongside internal hover tracking.
type HoverListener = Rc<dyn Fn(&bool, &mut Window, &mut App)>;

// Returns a clamped `easing_move` transition policy over `duration`.
fn clamped_move_policy(duration: Duration, cx: &App) -> Transition {
    let easing = cx.theme().motion_tokens().easing_move.clone();
    Transition::new(duration).ease(move |progress| easing.sample(progress).clamp(0.0, 1.0))
}

// Tracks pointer hover per `ElementId` while `track_hover` holds and samples eased
// `0.0..=1.0` color transition progress while `animate_color` holds.
fn sample_hover_progress(
    id: &ElementId,
    animate_color: bool,
    track_hover: bool,
    window: &mut Window,
    cx: &mut App,
) -> (Entity<bool>, f32) {
    let hovered_state = window.use_keyed_state((id.clone(), "hover-state"), cx, |_, _| false);
    // Clear stale hover state when hover tracking stops so subsequent re-enables start from rest
    // without reading an outdated `true` flag.
    if !track_hover && *hovered_state.read(cx) {
        hovered_state.update(cx, |hovered, _| *hovered = false);
    }
    let target = if animate_color && *hovered_state.read(cx) {
        1.0_f32
    } else {
        0.0_f32
    };
    let progress = transition(
        (id.clone(), "hover-progress"),
        target,
        clamped_move_policy(cx.theme().motion_tokens().duration_fast, cx),
        window,
        cx,
    )
    .clamp(0.0, 1.0);
    (hovered_state, progress)
}

/// Interpolates cleanly between `idle` and `hovered` in premultiplied Oklab space (`t` in `0.0..=1.0`).
///
/// Exact endpoints (`t <= 0.0` or `t >= 1.0`) return `idle` or `hovered` verbatim so resting styles
/// never drift from theme tokens.
pub fn lerp_oklab(idle: Hsla, hovered: Hsla, t: f32) -> Hsla {
    let t = t.clamp(0.0, 1.0);
    if t <= 0.0 {
        idle
    } else if t >= 1.0 {
        hovered
    } else {
        idle.mix_oklab(hovered, 1.0 - t)
    }
}

/// Wraps a `Stateful<Div>` builder with animated pointer hover progress (`0.0..=1.0`) driven by
/// `gpui-kit` keyed motion state.
///
/// Extra hover callbacks supplied via [`Self::on_hover`] compose cleanly after internal hover state
/// updates so GPUI's single-listener `on_hover` invariant is never violated.
#[derive(IntoElement)]
pub struct HoverSurface<F: FnOnce(f32, &App) -> Stateful<Div> + 'static> {
    id: ElementId,
    enabled: bool,
    on_hover: Option<HoverListener>,
    build: F,
}

impl<F: FnOnce(f32, &App) -> Stateful<Div> + 'static> HoverSurface<F> {
    /// Creates an enabled hover-transitioning surface wrapper keyed by `id`.
    pub fn new(id: impl Into<ElementId>, build: F) -> Self {
        Self {
            id: id.into(),
            enabled: true,
            on_hover: None,
            build,
        }
    }

    /// Controls whether pointer hover animates `progress` toward `1.0` (`true`) or resets to `0.0`
    /// (`false`, e.g. when a row is already active or recording).
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Attaches an additional hover callback invoked alongside internal hover-animation tracking.
    pub fn on_hover(mut self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_hover = Some(Rc::new(handler));
        self
    }
}

impl<F> RenderOnce for HoverSurface<F>
where
    F: FnOnce(f32, &App) -> Stateful<Div> + 'static,
{
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (hovered_state, progress) =
            sample_hover_progress(&self.id, self.enabled, self.enabled, window, cx);
        let element = (self.build)(progress, cx);
        let enabled = self.enabled;
        let extra = self.on_hover;
        if !enabled && extra.is_none() {
            return element;
        }
        element.on_hover(move |hovered, window, cx| {
            if enabled {
                set_flag(&hovered_state, *hovered, cx);
            }
            if let Some(extra) = &extra {
                extra(hovered, window, cx);
            }
        })
    }
}

/// Convenience helper constructing a [`HoverSurface`] keyed by `id`.
pub fn hover_surface<F>(id: impl Into<ElementId>, build: F) -> HoverSurface<F>
where
    F: FnOnce(f32, &App) -> Stateful<Div> + 'static,
{
    HoverSurface::new(id, build)
}

/// Semantic button appearance presets supported by [`HoverButton`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoverButtonKind {
    /// Native bordered default button (`ButtonVariant::Default`).
    Default,
    /// Native bordered outline button (`Cancel`, dropdowns, secondary outlined actions).
    Outline,
    /// Filled primary CTA button.
    Primary,
    /// High-contrast neutral secondary button matching [`crate::ui::tokens::secondary_surface_hover`].
    Secondary,
    /// Filled destructive action button.
    Danger,
    /// Outlined destructive action button (`.danger().outline()`).
    DangerOutline,
    /// Borderless transparent-at-rest ghost button.
    Ghost,
    /// Server-rail transparent icon button matching server tile hover contrast.
    RailTool,
}

impl HoverButtonKind {
    /// Maps a `gpui-kit` [`ButtonVariant`] and `outline` flag to the matching [`HoverButtonKind`].
    pub fn from_variant(variant: ButtonVariant, outline: bool) -> Self {
        match (variant, outline) {
            (ButtonVariant::Primary, false) => Self::Primary,
            (ButtonVariant::Secondary, false) => Self::Secondary,
            (ButtonVariant::Danger, true) => Self::DangerOutline,
            (ButtonVariant::Danger, false) => Self::Danger,
            (ButtonVariant::Ghost, _) => Self::Ghost,
            (ButtonVariant::Default, true) => Self::Outline,
            _ => Self::Default,
        }
    }

    // Resolves idle/hover/active/border tokens matching `gpui-component`'s native button palette.
    fn palette(self, cx: &App) -> ButtonPalette {
        let theme = cx.theme();
        match self {
            Self::Default => ButtonPalette {
                idle_bg: theme.button,
                hover_bg: theme.button_hover,
                active_bg: theme.button_active,
                idle_fg: theme.button_foreground,
                hover_fg: theme.button_foreground,
                border: Some(theme.input),
            },
            Self::Outline => ButtonPalette {
                idle_bg: if theme.is_dark() {
                    theme.input_background()
                } else {
                    theme.button
                },
                hover_bg: if theme.is_dark() {
                    theme.input.mix_oklab(theme.transparent, 0.5)
                } else {
                    theme.button_hover
                },
                active_bg: if theme.is_dark() {
                    theme.input.mix_oklab(theme.transparent, 0.7)
                } else {
                    theme.button_active
                },
                idle_fg: theme.button_foreground,
                hover_fg: theme.button_foreground,
                border: Some(theme.input),
            },
            Self::Primary => ButtonPalette {
                idle_bg: theme.button_primary,
                hover_bg: theme.button_primary_hover,
                active_bg: theme.button_primary_active,
                idle_fg: theme.button_primary_foreground,
                hover_fg: theme.button_primary_foreground,
                border: None,
            },
            Self::Secondary => ButtonPalette {
                idle_bg: theme.secondary,
                hover_bg: secondary_surface_hover(cx),
                active_bg: secondary_surface_active(cx),
                idle_fg: theme.secondary_foreground,
                hover_fg: theme.foreground,
                border: None,
            },
            Self::Danger => ButtonPalette {
                idle_bg: theme.button_danger,
                hover_bg: theme.button_danger_hover,
                active_bg: theme.button_danger_active,
                idle_fg: theme.button_danger_foreground,
                hover_fg: theme.button_danger_foreground,
                border: None,
            },
            Self::DangerOutline => ButtonPalette {
                idle_bg: theme
                    .danger
                    .opacity(if theme.is_dark() { 0.1 } else { 0.08 }),
                hover_bg: theme
                    .danger_hover
                    .opacity(if theme.is_dark() { 0.2 } else { 0.15 }),
                active_bg: theme
                    .danger_active
                    .opacity(if theme.is_dark() { 0.4 } else { 0.24 }),
                idle_fg: theme.danger,
                hover_fg: theme.danger,
                border: Some(if theme.is_dark() {
                    theme.danger.mix_oklab(transparent_white(), 0.4)
                } else {
                    theme.danger.opacity(0.32)
                }),
            },
            Self::Ghost => ButtonPalette {
                idle_bg: theme.transparent,
                hover_bg: if theme.mode.is_dark() {
                    theme.accent.opacity(0.5)
                } else {
                    theme.accent
                },
                active_bg: theme.button_active,
                idle_fg: theme.secondary_foreground,
                hover_fg: theme.accent_foreground,
                border: None,
            },
            Self::RailTool => ButtonPalette {
                idle_bg: theme.transparent,
                hover_bg: secondary_surface_hover(cx),
                active_bg: secondary_surface_active(cx),
                idle_fg: theme.muted_foreground,
                hover_fg: theme.foreground,
                border: None,
            },
        }
    }

    /// Returns the semantic hover background color for this button preset.
    pub fn hover_bg(self, cx: &App) -> Hsla {
        self.palette(cx).hover_bg
    }

    // Applies non-animated native variant tokens when disabled, loading, selected, or open.
    fn apply_static(self, button: Button, cx: &App) -> Button {
        match self {
            Self::Default => button.with_variant(ButtonVariant::Default),
            Self::Outline => button.with_variant(ButtonVariant::Default).outline(),
            Self::Primary => button.primary(),
            Self::Danger => button.danger(),
            Self::DangerOutline => button.danger().outline(),
            Self::Ghost => button.ghost(),
            Self::Secondary | Self::RailTool => button.custom(self.palette(cx).custom_variant(cx)),
        }
    }
}

#[derive(Clone, Copy)]
struct ButtonPalette {
    idle_bg: Hsla,
    hover_bg: Hsla,
    active_bg: Hsla,
    idle_fg: Hsla,
    hover_fg: Hsla,
    border: Option<Hsla>,
}

impl ButtonPalette {
    // Converts this palette directly into a custom `gpui-kit` button variant.
    fn custom_variant(self, cx: &App) -> ButtonCustomVariant {
        ButtonCustomVariant::new(cx)
            .color(self.border.unwrap_or(self.idle_bg))
            .foreground(self.idle_fg)
            .hover(self.hover_bg)
            .hover_foreground(self.hover_fg)
            .active(self.active_bg)
    }
}

// Boxed `Button` builder invoked with resolved hover expansion (`0.0..=1.0`) and window context.
type HoverButtonBuilder = Box<dyn FnOnce(Button, f32, &Window) -> AnyElement>;

/// Renders a `gpui-kit` [`Button`] with smooth Oklab background and foreground hover transitions
/// while preserving native disabled, loading, selected, active-press, focus-ring, and popover
/// trigger behavior.
#[derive(IntoElement)]
pub struct HoverButton {
    id: ElementId,
    kind: HoverButtonKind,
    disabled: bool,
    loading: bool,
    selected: bool,
    open: bool,
    expand_on_hover: bool,
    keep_expanded: bool,
    build: HoverButtonBuilder,
}

impl HoverButton {
    /// Creates an animated [`HoverButton`] keyed by `id` using `kind`'s semantic palette.
    pub fn new<F, R>(id: impl Into<ElementId>, kind: HoverButtonKind, build: F) -> Self
    where
        R: IntoElement + 'static,
        F: FnOnce(Button) -> R + 'static,
    {
        let mut button = Self::new_expanding(id, kind, move |btn, _, _| build(btn));
        button.expand_on_hover = false;
        button
    }

    // Creates an expanding [`HoverButton`] passing live expansion progress (`0.0..=1.0`) from the
    // same keyed hover state so color and width animations always move in lockstep.
    pub(super) fn new_expanding<F, R>(
        id: impl Into<ElementId>,
        kind: HoverButtonKind,
        build: F,
    ) -> Self
    where
        R: IntoElement + 'static,
        F: FnOnce(Button, f32, &Window) -> R + 'static,
    {
        Self {
            id: id.into(),
            kind,
            disabled: false,
            loading: false,
            selected: false,
            open: false,
            expand_on_hover: true,
            keep_expanded: false,
            build: Box::new(move |btn, expand_t, window| {
                build(btn, expand_t, window).into_any_element()
            }),
        }
    }

    /// Keeps an expanding hover button open while an associated popover or flyout remains visible.
    pub fn keep_expanded(mut self, keep_expanded: bool) -> Self {
        self.keep_expanded = keep_expanded;
        self
    }

    /// Disables the button and pauses hover color animation while preserving native disabled colors.
    /// Expanding hover buttons continue tracking pointer hover to reveal their label when disabled.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Marks the button as loading and pauses hover animation while preserving loading presentation.
    pub fn loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self
    }
}

impl Selectable for HoverButton {
    fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.selected
    }

    fn open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    fn is_open(&self) -> bool {
        self.open
    }
}

impl RenderOnce for HoverButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let interactive = !(self.disabled || self.loading || self.selected || self.open);
        let track_hover = interactive || (self.expand_on_hover && !self.loading);
        let (hovered_state, progress) =
            sample_hover_progress(&self.id, interactive, track_hover, window, cx);
        let expand_t = if self.expand_on_hover {
            let target = if !self.loading && (self.keep_expanded || *hovered_state.read(cx)) {
                1.0_f32
            } else {
                0.0_f32
            };
            transition(
                (self.id.clone(), "hover-expand"),
                target,
                clamped_move_policy(cx.theme().motion_tokens().duration_normal, cx),
                window,
                cx,
            )
            .clamp(0.0, 1.0)
        } else {
            0.0
        };

        let mut button = Button::new(self.id)
            .disabled(self.disabled)
            .loading(self.loading)
            .selected(self.selected)
            .open(self.open);

        button = if interactive {
            let palette = self.kind.palette(cx);
            let bg = lerp_oklab(palette.idle_bg, palette.hover_bg, progress);
            let fg = lerp_oklab(palette.idle_fg, palette.hover_fg, progress);
            // Keep `ButtonCustomVariant::color` synced to the border color (or transparent when
            // borderless) while setting `.bg(bg)` on the button itself so resting backgrounds paint
            // at full theme opacity rather than `ButtonCustomVariant`'s 20% resting tint, and
            // hovered/active states keep their intended border and press colors.
            let variant_border = palette.border.unwrap_or(cx.theme().transparent);
            let variant = ButtonCustomVariant::new(cx)
                .color(variant_border)
                .foreground(fg)
                .hover(bg)
                .hover_foreground(fg)
                .active(palette.active_bg);
            button
                .custom(variant)
                .bg(bg)
                .text_color(fg)
                .when_some(palette.border, |btn, border| {
                    btn.border_1().border_color(border)
                })
        } else {
            self.kind.apply_static(button, cx)
        };

        let built = (self.build)(button, expand_t, window);
        if track_hover {
            // Observe pointer hover via a transparent `Normal` hitbox wrapper instead of
            // `Button::on_hover`: `gpui-component`'s `Button::render` registers a second
            // `.on_hover` inside `ManagedTooltipExt::managed_tooltip_with` whenever a button has
            // a tooltip, which triggers GPUI's single-`on_hover`-per-element debug panic.
            return HoverObserver {
                hovered_state,
                child: built,
            }
            .into_any_element();
        }

        built
    }
}

// Non-blocking element wrapper observing pointer hover on its child layout box via a
// `HitboxBehavior::Normal` hitbox so child tooltips and mouse handlers never conflict.
struct HoverObserver {
    hovered_state: Entity<bool>,
    child: AnyElement,
}

impl Element for HoverObserver {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        self.child.prepaint(window, cx);
        hitbox
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);

        let is_hovered = !cx.has_active_drag() && hitbox.is_hovered(window);
        if is_hovered != *self.hovered_state.read(cx) {
            let hovered_state = self.hovered_state.clone();
            window.defer(cx, move |_, cx| {
                set_flag(&hovered_state, is_hovered, cx);
            });
        }

        window.on_mouse_event({
            let hitbox = hitbox.clone();
            let hovered_state = self.hovered_state.clone();
            move |_: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble {
                    let hovered = !cx.has_active_drag() && hitbox.is_hovered(window);
                    set_flag(&hovered_state, hovered, cx);
                }
            }
        });

        window.on_mouse_event({
            let hovered_state = self.hovered_state.clone();
            move |_: &MouseExitEvent, phase, _, cx| {
                if phase == DispatchPhase::Bubble {
                    set_flag(&hovered_state, false, cx);
                }
            }
        });
    }
}

/// Convenience helper constructing a [`HoverButton`] keyed by `id`.
pub fn hover_button<F, R>(id: impl Into<ElementId>, kind: HoverButtonKind, build: F) -> HoverButton
where
    R: IntoElement + 'static,
    F: FnOnce(Button) -> R + 'static,
{
    HoverButton::new(id, kind, build)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::hsla;

    #[test]
    fn lerp_oklab_returns_exact_endpoints_and_smooth_alpha_midpoint() {
        let transparent = hsla(0.0, 0.0, 0.0, 0.0);
        let solid = hsla(0.55, 0.8, 0.5, 1.0);

        assert_eq!(lerp_oklab(transparent, solid, 0.0), transparent);
        assert_eq!(lerp_oklab(transparent, solid, 1.0), solid);

        let mid = lerp_oklab(transparent, solid, 0.5);
        assert!((mid.a - 0.5).abs() < 0.02);
        // Premultiplied Oklab interpolation keeps destination chromaticity instead of fading
        // through black when starting from transparent.
        assert!(mid.s > 0.5);
    }

    #[test]
    fn button_kind_mapping_covers_filled_and_outlined_variants() {
        assert_eq!(
            HoverButtonKind::from_variant(ButtonVariant::Default, false),
            HoverButtonKind::Default
        );
        assert_eq!(
            HoverButtonKind::from_variant(ButtonVariant::Default, true),
            HoverButtonKind::Outline
        );
        assert_eq!(
            HoverButtonKind::from_variant(ButtonVariant::Primary, false),
            HoverButtonKind::Primary
        );
        assert_eq!(
            HoverButtonKind::from_variant(ButtonVariant::Danger, false),
            HoverButtonKind::Danger
        );
        assert_eq!(
            HoverButtonKind::from_variant(ButtonVariant::Danger, true),
            HoverButtonKind::DangerOutline
        );
        assert_eq!(
            HoverButtonKind::from_variant(ButtonVariant::Ghost, false),
            HoverButtonKind::Ghost
        );
    }
}
