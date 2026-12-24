//! Shared UI design tokens, typography helpers, and semantic container builders.
//!
//! All measurements inherit GPUI's `rem` scale (`1rem = Theme::font_size`, default `16px`)
//! and `4px` spacing grid while keeping `gpui-kit` semantic theme colors intact across
//! Dark and Light modes. Centralizing these tokens makes iterative visual tuning a single-site
//! change.

use crate::fonts::BASE_FONT_SIZE_PX;
use client_core::model::{
    DEFAULT_WINDOW_HEIGHT, DEFAULT_WINDOW_WIDTH, MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Colorize as _, Icon, StyledExt as _, h_flex, v_flex};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, Bounds, BoxShadow, ContentMask, Corners, Div,
    Element, ElementId, FontFeatures, GlobalElementId, Hsla, InspectorElementId, IntoElement,
    LayoutId, ParentElement as _, Pixels, Rems, SharedString, Styled, Window, div, fill, hsla,
    point, px, rems, size,
};
use std::ops::Range;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

// UI scale primitives.

/// Converts a 100%-scale pixel measurement into GPUI [`Rems`] (`px_at_100 / 16.0`) so layout
/// scales proportionally with `Theme::font_size` (`16px` @ 100%, `20px` @ 125%, `24px` @ 150%,
/// `32px` @ 200%) while remaining bit-identical at 100%.
pub const fn ui_rem(px_at_100: f32) -> Rems {
    rems(px_at_100 / BASE_FONT_SIZE_PX)
}

/// Returns the active linear UI scale factor (`cx.theme().font_size / 16.0`).
pub fn ui_scale_factor(cx: &App) -> f32 {
    f32::from(cx.theme().font_size) / BASE_FONT_SIZE_PX
}

/// Scales a 100%-scale pixel measurement into [`Pixels`] for APIs that require `Pixels` directly
/// (such as `Size::Size(...)` and `Dialog::w(...)`).
pub fn ui_px(px_at_100: f32, cx: &App) -> Pixels {
    px(px_at_100 * ui_scale_factor(cx))
}

/// Returns the scaled `(default_width, min..max)` pixel bounds for `gpui-component` `Settings`
/// navigation sidebars, capped so 150%–200% scaling preserves usable content pane width.
pub fn scaled_settings_sidebar(cx: &App) -> (Pixels, Range<Pixels>) {
    scaled_settings_sidebar_for_rem(cx.theme().font_size)
}

fn scaled_settings_sidebar_for_rem(rem: Pixels) -> (Pixels, Range<Pixels>) {
    let min_w = SETTINGS_SIDEBAR_MIN_WIDTH.to_pixels(rem).min(px(300.));
    let def_w = SETTINGS_SIDEBAR_WIDTH.to_pixels(rem).min(px(380.));
    let max_w = SETTINGS_SIDEBAR_MAX_WIDTH.to_pixels(rem).min(px(440.));
    (def_w, min_w..max_w)
}

/// Maximum scrollable list height for searchable `Select` popups inside modal dialogs, scaled
/// with UI scale and capped at `240px` so lower-field dropdowns still open downward at 720p.
pub fn dialog_select_menu_max_h(cx: &App) -> Pixels {
    dialog_select_menu_max_h_for_rem(cx.theme().font_size)
}

fn dialog_select_menu_max_h_for_rem(rem: Pixels) -> Pixels {
    ui_rem(200.).to_pixels(rem).min(px(240.))
}

/// Maximum scrollable list height for searchable `Select` popups on full-page Server Settings
/// forms, scaled with UI scale and capped at `300px` so lower-row selectors stay within viewport.
pub fn settings_select_menu_max_h(cx: &App) -> Pixels {
    settings_select_menu_max_h_for_rem(cx.theme().font_size)
}

fn settings_select_menu_max_h_for_rem(rem: Pixels) -> Pixels {
    ui_rem(240.).to_pixels(rem).min(px(300.))
}

// Standard layout dimensions.

/// Default initial desktop window width (`1440px`) on startup.
pub const WINDOW_DEFAULT_WIDTH: Pixels = px(DEFAULT_WINDOW_WIDTH);

/// Default initial desktop window height (`800px`) on startup.
pub const WINDOW_DEFAULT_HEIGHT: Pixels = px(DEFAULT_WINDOW_HEIGHT);

/// Minimum desktop window width (`1360px`) derived from the widest 100%-scale layouts:
/// - Main 3-column workspace (`64 + 256 + 272 = 592px`) plus the full floating voice
///   capsule (`~671px` + `32px` margins = `703px`, total `1295px`).
/// - Server Settings Channels & ACL 3-column workspace (`268..320px` sidebar + `32px`
///   page padding + `196px` groups + `216px` channels + `436px` ACL row = `1148..1200px`).
/// - Server Settings Members table (`268..320px` sidebar + `32px` padding + `196px` role
///   column + `348px` actions column + comfortable display-name column) and 5 Metrics KPI cards.
///
/// Leaves comfortable headroom on `1366px+` laptop panels and standard desktop displays while
/// preserving margin for Linux X11 client-side shadow insets (`40px` horizontal).
pub const WINDOW_MIN_WIDTH: Pixels = px(MIN_WINDOW_WIDTH);

/// Minimum desktop window height (`736px`) derived from fitting three full rows of voice
/// participant cards (`3 × 164px` + `2 × 16px` gaps + `48px` padding = `572px`) alongside the
/// title bar (`34px`), stage header (`48px`), and floating voice capsule (`76px` reserved = `730px`
/// total, plus `6px` DPI rounding headroom on an `8px` grid), while keeping onboarding forms,
/// modal dialogs, and voice flyouts comfortably bounded.
pub const WINDOW_MIN_HEIGHT: Pixels = px(MIN_WINDOW_HEIGHT);

/// Unified height for primary panel headers across the workspace and settings overlays (`48px` at 100%).
pub const HEADER_HEIGHT: Rems = ui_rem(48.);

/// Fixed height for the bottom self-user status bar (`56px` at 100%).
pub const SELF_BAR_HEIGHT: Rems = ui_rem(56.);

/// Fixed height for two-line member directory rows (`44px` at 100%).
pub const MEMBER_ROW_HEIGHT: Rems = ui_rem(44.);

/// Fixed width for the far-left server switcher rail (`64px` at 100%).
pub const SERVER_RAIL_WIDTH: Rems = ui_rem(64.);

/// Fixed width for the left channel tree sidebar (`256px` at 100%).
pub const CHANNEL_SIDEBAR_WIDTH: Rems = ui_rem(256.);

/// Fixed width for the collapsible right member directory sidebar (`272px` at 100%).
pub const MEMBER_SIDEBAR_WIDTH: Rems = ui_rem(272.);

/// Default width for the resizable `Settings` navigation sidebar (`268px` at 100%).
pub const SETTINGS_SIDEBAR_WIDTH: Rems = ui_rem(268.);

/// Lower resize bound for the `Settings` navigation sidebar (`200px` at 100%) so navigation labels stay legible.
pub const SETTINGS_SIDEBAR_MIN_WIDTH: Rems = ui_rem(200.);

/// Upper resize bound for the `Settings` navigation sidebar (`320px` at 100%) so dragging it wider cannot
/// crush the 3-column Channels/ACL workspace or Members table at [`WINDOW_MIN_WIDTH`].
pub const SETTINGS_SIDEBAR_MAX_WIDTH: Rems = ui_rem(320.);

/// Fixed width for the docked Stage-1 UI Debug Panel (`F12`, `276px` at 100%).
pub const DEBUG_PANEL_WIDTH: Rems = ui_rem(276.);

/// Standard width for regular authentication, activation, and action modal cards (`440px` at 100%).
pub const MODAL_WIDTH_SM: Rems = ui_rem(440.);

/// Unified width for right-click member context menus and floating voice bar flyouts (`236px` at 100%).
pub const POPOVER_WIDTH: Rems = ui_rem(236.);

/// Wider width for information-dense security block and comparison modal cards (`520px` at 100%).
pub const MODAL_WIDTH_LG: Rems = ui_rem(520.);

/// Standard height for active voice participant cards in the center stage grid (`164px` at 100%).
pub const VOICE_CARD_HEIGHT: Rems = ui_rem(164.);

/// Minimum column width for responsive voice participant cards before adding another column (`210px` at 100%).
pub const VOICE_CARD_MIN_WIDTH: Rems = ui_rem(210.);

/// Fixed width for the floating voice bar's latency status button (`90px` at 100%) so live RTT updates
/// never cause the centered control bar to jitter or resize horizontally.
pub const VOICE_LATENCY_BUTTON_WIDTH: Rems = ui_rem(90.);

/// Returns a shared OpenType `tnum` (tabular numerals) feature set supported by MiSans
/// so live latency, capacity, and metric counters keep identical digit advance widths.
pub fn tabular_numerals() -> FontFeatures {
    static TNUM: LazyLock<FontFeatures> =
        LazyLock::new(|| FontFeatures(Arc::new(vec![("tnum".to_string(), 1)])));
    TNUM.clone()
}

// Semantic typography builders on GPUI's `rem` scale with 2-weight MiSans hierarchy.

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
        .line_height(ui_rem(20.))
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
        .line_height(ui_rem(24.))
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
                .size(ui_rem(20.))
                .flex_shrink_0()
                .text_color(icon_color),
        )
        .child(
            div()
                .min_w_0()
                .text_lg()
                .font_semibold()
                .line_height(ui_rem(24.))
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
        .line_height(ui_rem(20.))
        .text_color(cx.theme().foreground)
        .child(text.into())
}

/// Renders a `text_xl` (`20px`, `600`) landing or overview hero heading.
pub fn hero_heading(text: impl Into<SharedString>) -> Div {
    div().text_xl().font_semibold().child(text.into())
}

// Semantic surface and density containers.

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

/// Returns the resting background fill for elevated workspace cards (voice participant cards,
/// overview KPI tiles, and summary panels).
///
/// Dark mode elevates cards by stepping lighter (`secondary`), whereas Light mode elevates crisp
/// white surfaces (`popover`) above the soft cool-slate stage canvas (`background`).
pub fn elevated_card_bg(cx: &App) -> Hsla {
    if cx.theme().is_dark() {
        cx.theme().secondary
    } else {
        cx.theme().popover
    }
}

/// Returns the hovered background fill for interactive elevated workspace cards.
pub fn elevated_card_hover_bg(cx: &App) -> Hsla {
    if cx.theme().is_dark() {
        secondary_surface_hover(cx)
    } else {
        cx.theme().popover.mix_oklab(cx.theme().secondary, 0.72)
    }
}

/// Returns the resting border color for elevated workspace cards.
pub fn elevated_card_border(cx: &App) -> Hsla {
    if cx.theme().is_dark() {
        cx.theme().border
    } else {
        cx.theme().border.opacity(0.92)
    }
}

// Interpolates a translucent panel veil alpha inversely against the user's wallpaper opacity
// (`0.10..=1.0`): higher wallpaper opacity yields clearer glass across every pane so the full
// window stays visually cohesive instead of leaving opaque sidebars beside a clear center stage.
fn wallpaper_surface_alpha(wallpaper_opacity: f32, dark: bool, low_op: f32, high_op: f32) -> f32 {
    let t = wallpaper_opacity.clamp(0.0, 1.0);
    let base = low_op + (high_op - low_op) * t;
    let dark_lift = if dark { 0.04 } else { 0.0 };
    (base + dark_lift).clamp(0.0, 1.0)
}

/// Returns the L0 chrome surface background (`TitleBar` and server rail), smoothly adjusting its
/// translucent glass veil with `wallpaper_opacity` (`None` = standard opaque chrome).
pub fn chrome_surface_bg(wallpaper_opacity: Option<f32>, cx: &App) -> Hsla {
    let Some(op) = wallpaper_opacity else {
        return cx.theme().title_bar;
    };
    let alpha = wallpaper_surface_alpha(op, cx.theme().is_dark(), 0.56, 0.32);
    cx.theme().title_bar.opacity(alpha)
}

/// Returns the L1 sidebar surface background (channel sidebar and right member directory),
/// smoothly adjusting its translucent glass veil with `wallpaper_opacity`.
pub fn sidebar_surface_bg(wallpaper_opacity: Option<f32>, cx: &App) -> Hsla {
    let Some(op) = wallpaper_opacity else {
        return cx.theme().sidebar;
    };
    let alpha = wallpaper_surface_alpha(op, cx.theme().is_dark(), 0.50, 0.26);
    cx.theme().sidebar.opacity(alpha)
}

/// Returns the L2 center-stage canvas background (`transparent` while a full-workspace wallpaper
/// is active so the root wallpaper layer shines cleanly through).
pub fn stage_surface_bg(wallpaper_opacity: Option<f32>, cx: &App) -> Hsla {
    if wallpaper_opacity.is_some() {
        cx.theme().transparent
    } else {
        cx.theme().background
    }
}

/// Returns a light translucent header wash for the 48px stage header bar over active wallpapers,
/// keeping channel names readable while staying close in lightness to the adjacent sidebars.
pub fn stage_header_bg(wallpaper_opacity: Option<f32>, cx: &App) -> Hsla {
    let Some(op) = wallpaper_opacity else {
        return cx.theme().transparent;
    };
    let alpha = wallpaper_surface_alpha(op, cx.theme().is_dark(), 0.38, 0.16);
    cx.theme().background.opacity(alpha)
}

/// Returns the resting background fill for elevated workspace cards, scaling translucency smoothly
/// alongside `wallpaper_opacity` while preserving crisp text/avatar contrast.
pub fn workspace_card_bg(wallpaper_opacity: Option<f32>, cx: &App) -> Hsla {
    let base = elevated_card_bg(cx);
    let Some(op) = wallpaper_opacity else {
        return base;
    };
    let alpha = wallpaper_surface_alpha(op, cx.theme().is_dark(), 0.70, 0.48);
    base.opacity(alpha)
}

/// Returns the hovered background fill for interactive elevated workspace cards over wallpapers.
pub fn workspace_card_hover_bg(wallpaper_opacity: Option<f32>, cx: &App) -> Hsla {
    let base = elevated_card_hover_bg(cx);
    let Some(op) = wallpaper_opacity else {
        return base;
    };
    let alpha = wallpaper_surface_alpha(op, cx.theme().is_dark(), 0.80, 0.62);
    base.opacity(alpha)
}

/// Returns the floating voice control capsule background (cohesive translucent pill over wallpapers).
pub fn floating_capsule_bg(wallpaper_opacity: Option<f32>, cx: &App) -> Hsla {
    let Some(op) = wallpaper_opacity else {
        return cx.theme().popover;
    };
    let alpha = wallpaper_surface_alpha(op, cx.theme().is_dark(), 0.78, 0.60);
    cx.theme().popover.opacity(alpha)
}

/// Returns a softened divider border color between translucent workspace panes over wallpapers.
pub fn workspace_divider_border(wallpaper_opacity: Option<f32>, cx: &App) -> Hsla {
    if wallpaper_opacity.is_none() {
        return cx.theme().border;
    }
    let alpha = if cx.theme().is_dark() { 0.70 } else { 0.65 };
    cx.theme().border.opacity(alpha)
}

// Builds a translucent foreground state-layer color (pure white lift in Dark mode, cool graphite
// darkening veil in Light mode) so interactive states remain legible and glass-consistent on both
// solid theme panels and arbitrary custom wallpapers.
fn interactive_state_layer(
    dark_alpha: f32,
    light_alpha: f32,
    wallpaper_boost: f32,
    has_wallpaper: bool,
    cx: &App,
) -> Hsla {
    let boost = if has_wallpaper { wallpaper_boost } else { 0.0 };
    if cx.theme().is_dark() {
        hsla(0.0, 0.0, 1.0, (dark_alpha + boost).clamp(0.0, 1.0))
    } else {
        cx.theme()
            .foreground
            .opacity((light_alpha + boost).clamp(0.0, 1.0))
    }
}

/// Translucent subtle resting tint for softly distinguished rows (such as the local voice-tree row).
pub fn interactive_subtle_bg(has_wallpaper: bool, cx: &App) -> Hsla {
    interactive_state_layer(0.05, 0.045, 0.02, has_wallpaper, cx)
}

/// Translucent hover state layer for list rows, ghost buttons, and rail tools.
pub fn interactive_hover_bg(has_wallpaper: bool, cx: &App) -> Hsla {
    interactive_state_layer(0.09, 0.075, 0.03, has_wallpaper, cx)
}

/// Translucent selected state layer for active navigation rows (such as the selected channel).
pub fn interactive_selected_bg(has_wallpaper: bool, cx: &App) -> Hsla {
    interactive_state_layer(0.13, 0.105, 0.04, has_wallpaper, cx)
}

/// Translucent pressed/active state layer for ghost buttons and rail tools.
pub fn interactive_active_bg(has_wallpaper: bool, cx: &App) -> Hsla {
    interactive_state_layer(0.17, 0.145, 0.04, has_wallpaper, cx)
}

/// Builds a vertical panel card (`p_4`, `gap_3`, `rounded_lg`, theme-adaptive elevated surface).
pub fn panel_card(cx: &App) -> Div {
    v_flex()
        .p_4()
        .gap_3()
        .rounded_lg()
        .bg(elevated_card_bg(cx))
        .border_1()
        .border_color(elevated_card_border(cx))
}

/// Builds a vertical list-density card (`p_3`, `gap_2`, `rounded_lg`, theme-adaptive elevated surface).
pub fn compact_card(cx: &App) -> Div {
    v_flex()
        .p_3()
        .gap_2()
        .rounded_lg()
        .bg(elevated_card_bg(cx))
        .border_1()
        .border_color(elevated_card_border(cx))
}

/// Builds a centered modal / authentication card (`p_6`, `gap_4`, `rounded_xl`, `L4 popover` surface).
pub fn modal_card(width: Rems, cx: &App) -> Div {
    v_flex()
        .w(width)
        .p_6()
        .gap_4()
        .rounded_xl()
        .bg(cx.theme().popover)
        .border_1()
        .border_color(cx.theme().border)
}

/// Directional slide axis for floating popover and context-menu entrance animations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopoverEnterDirection {
    /// Slides smoothly downward into place (top-anchored header popovers).
    Down,
    /// Slides smoothly upward into place (bottom-anchored voice control flyouts).
    Up,
    /// Slides smoothly rightward into place (rail account popovers and cascading submenus).
    Right,
}

// Duration for floating popover entrance animations (`150ms`), matching `gpui-kit`'s native cadence.
const POPOVER_ENTER_DURATION: Duration = Duration::from_millis(150);

// Duration for cursor-anchored context-menu vertical unfold animations (`175ms`).
const CONTEXT_MENU_UNFOLD_DURATION: Duration = Duration::from_millis(175);

// Initial unfolded height ratio at `delta = 0.0` before expanding to `100%`.
const CONTEXT_MENU_UNFOLD_MIN_RATIO: f32 = 0.14;

// Base slide distance (`6px` at 100% UI scale) kept inside the `8px` window-snap gutter.
const POPOVER_ENTER_TRAVEL_PX: f32 = 6.0;

// Mirrors `gpui-component`'s `popover_style` hairline ring (`foreground` @ 10% alpha) and compact
// `shadow-md` elevation scaled by `strength` (`0.0..=1.0`). Animating shadow ink alongside opacity
// prevents GPUI's uncomposited drop shadow from bleeding through the panel as a dark slab mid-fade.
fn popover_surface_shadow(ring: Hsla, strength: f32) -> Vec<BoxShadow> {
    let strength = strength.clamp(0.0, 1.0);
    let ink = hsla(0.0, 0.0, 0.0, 0.1 * strength);
    vec![
        BoxShadow {
            offset: point(px(0.0), px(0.0)),
            blur_radius: px(0.0),
            spread_radius: px(1.0),
            inset: false,
            color: ring.alpha(ring.a * strength),
        },
        BoxShadow {
            offset: point(px(0.0), px(4.0)),
            blur_radius: px(3.0),
            spread_radius: px(-1.0),
            inset: false,
            color: ink,
        },
        BoxShadow {
            offset: point(px(0.0), px(2.0)),
            blur_radius: px(2.0),
            spread_radius: px(-2.0),
            inset: false,
            color: ink,
        },
    ]
}

/// Wraps a `.popover_style(cx)` floating surface with a crisp `150ms` fade + directional slide
/// entrance animation using `Theme::motion_tokens().easing_enter`, ramping shadow alpha cubically
/// (`delta^3`) so resting elevation matches `.popover_style(cx)` identically without mid-fade bleed.
///
/// Callers must apply `.popover_style(cx)` directly on `surface` (never on an inner `Scrollable`,
/// whose rectangular overflow clip slices off the 1px outer ring and leaves corner artifacts).
pub fn animate_popover_enter<I, E>(
    id: I,
    direction: PopoverEnterDirection,
    surface: E,
    cx: &App,
) -> impl IntoElement + use<I, E>
where
    I: Into<ElementId>,
    E: IntoElement + Styled + 'static,
{
    let ring = cx.theme().foreground.alpha(0.1);
    let easing = cx.theme().motion_tokens().easing_enter.clone();
    let travel = POPOVER_ENTER_TRAVEL_PX * ui_scale_factor(cx);
    surface.with_animation(
        id,
        Animation::new(POPOVER_ENTER_DURATION)
            .with_easing(move |t| easing.sample(t).clamp(0.0, 1.0)),
        move |surface, delta| {
            let remaining = travel * (1.0 - delta);
            let positioned = match direction {
                PopoverEnterDirection::Down => surface.top(px(-remaining)),
                PopoverEnterDirection::Up => surface.top(px(remaining)),
                PopoverEnterDirection::Right => surface.left(px(-remaining)),
            };
            positioned
                .opacity(delta)
                .shadow(popover_surface_shadow(ring, delta * delta * delta))
        },
    )
}

// Computes the growing rounded popover frame bounds during a vertical curtain unfold (`0.0..=1.0`).
// Automatically unfolds top-down when anchored below the cursor or bottom-up when `anchored()`
// clamped the menu upward near the bottom edge of the window.
fn context_menu_unfold_bounds(
    bounds: Bounds<Pixels>,
    anchor_y: Pixels,
    radius: Pixels,
    progress: f32,
) -> Bounds<Pixels> {
    let p = progress.clamp(0.0, 1.0);
    if p >= 0.999 || bounds.size.height <= px(0.0) {
        return bounds;
    }
    let ratio = CONTEXT_MENU_UNFOLD_MIN_RATIO + (1.0 - CONTEXT_MENU_UNFOLD_MIN_RATIO) * p;
    let min_h = (radius * 2.0).min(bounds.size.height);
    let unfold_h = (bounds.size.height * ratio)
        .max(min_h)
        .min(bounds.size.height);
    let dist_top = (anchor_y - bounds.top()).abs();
    let dist_bottom = (bounds.bottom() - anchor_y).abs();
    let origin_y = if dist_bottom < dist_top {
        bounds.bottom() - unfold_h
    } else {
        bounds.top()
    };
    Bounds {
        origin: point(bounds.origin.x, origin_y),
        size: size(bounds.size.width, unfold_h),
    }
}

// Custom element painting a growing rounded popover frame and content mask during curtain unfold.
struct ContextMenuUnfold<E: IntoElement + Styled + 'static> {
    anchor_y: Pixels,
    background: Hsla,
    ring: Hsla,
    radius: Pixels,
    progress: f32,
    content: Option<E>,
}

impl<E: IntoElement + Styled + 'static> ContextMenuUnfold<E> {
    fn progress(mut self, progress: f32) -> Self {
        self.progress = progress.clamp(0.0, 1.0);
        self
    }
}

impl<E: IntoElement + Styled + 'static> Element for ContextMenuUnfold<E> {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let content_fade = (self.progress * 1.45).clamp(0.0, 1.0);
        let content = self
            .content
            .take()
            .expect("ContextMenuUnfold content must be laid out once");
        let mut child = if content_fade < 0.999 {
            content.opacity(content_fade).into_any_element()
        } else {
            content.into_any_element()
        };
        let layout_id = child.request_layout(window, cx);
        (layout_id, child)
    }

    fn prepaint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        child: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        child: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let surface_alpha = (self.progress * 2.4).clamp(0.0, 1.0);
        let unfold_bounds =
            context_menu_unfold_bounds(bounds, self.anchor_y, self.radius, self.progress);
        let corner_radii = Corners::all(self.radius);
        let shadows =
            popover_surface_shadow(self.ring, surface_alpha * surface_alpha * surface_alpha);

        window.paint_drop_shadows(unfold_bounds, corner_radii, &shadows);
        window.paint_quad(
            fill(unfold_bounds, self.background.opacity(surface_alpha)).corner_radii(corner_radii),
        );

        if self.progress < 0.999 {
            window.with_content_mask(
                Some(ContentMask {
                    bounds: unfold_bounds,
                }),
                |window| {
                    child.paint(window, cx);
                },
            );
        } else {
            child.paint(window, cx);
        }
    }
}

/// Wraps a cursor-anchored context menu surface with a smooth vertical unfold animation that
/// expands its rounded `.popover_style(cx)` frame from the cursor edge (`Down` by default, or
/// `Up` automatically when clamped near the bottom of the window) while preserving full final
/// layout bounds on frame 0 so `anchored().snap_to_window_with_margin(...)` never jumps mid-motion.
///
/// Callers should pass an unstyled menu container (without calling `.popover_style(cx)` on it);
/// this wrapper paints the exact resting popover surface, 1px hairline ring, and compact shadow.
pub fn animate_context_menu_unfold<I, E>(
    id: I,
    anchor_y: Pixels,
    content: E,
    cx: &App,
) -> impl IntoElement + use<I, E>
where
    I: Into<ElementId>,
    E: IntoElement + Styled + 'static,
{
    let theme = cx.theme();
    let background = theme.popover;
    let ring = theme.foreground.alpha(0.1);
    let radius = theme.radius;
    let easing = theme.motion_tokens().easing_enter.clone();
    let styled_content = content.text_color(theme.popover_foreground);

    ContextMenuUnfold {
        anchor_y,
        background,
        ring,
        radius,
        progress: 1.0,
        content: Some(styled_content),
    }
    .with_animation(
        id,
        Animation::new(CONTEXT_MENU_UNFOLD_DURATION)
            .with_easing(move |t| easing.sample(t).clamp(0.0, 1.0)),
        |unfold, delta| unfold.progress(delta),
    )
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
        .child(div().text_sm().line_height(ui_rem(20.)).child(title.into()));
    if let Some(desc) = description {
        let mut desc_el = div()
            .text_xs()
            .line_height(ui_rem(16.))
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
        let base_rem = px(BASE_FONT_SIZE_PX);
        let def_w = f32::from(WINDOW_DEFAULT_WIDTH);
        let def_h = f32::from(WINDOW_DEFAULT_HEIGHT);
        let min_w = f32::from(WINDOW_MIN_WIDTH);
        let min_h = f32::from(WINDOW_MIN_HEIGHT);

        assert!(def_w >= min_w);
        assert!(def_h >= min_h);

        // Main 3-column workspace center stage must accommodate the full floating voice capsule
        // (`~671px`) plus its `px_4` (`32px`) horizontal margins (`703px`) at 100% scale.
        let fixed_sidebars = f32::from(SERVER_RAIL_WIDTH.to_pixels(base_rem))
            + f32::from(CHANNEL_SIDEBAR_WIDTH.to_pixels(base_rem))
            + f32::from(MEMBER_SIDEBAR_WIDTH.to_pixels(base_rem));
        assert!(min_w - fixed_sidebars >= 704.0);

        // Minimum window height must fit three full voice participant card rows without a scrollbar
        // even while the floating voice control capsule is visible (`34 + 48 + 76 + 572 = 730px`).
        let three_voice_rows_h = f32::from(gpui_kit::component::TITLE_BAR_HEIGHT)
            + f32::from(HEADER_HEIGHT.to_pixels(base_rem))
            + f32::from(ui_rem(76.).to_pixels(base_rem))
            + 3.0 * f32::from(VOICE_CARD_HEIGHT.to_pixels(base_rem))
            + 2.0 * f32::from(ui_rem(16.).to_pixels(base_rem))
            + f32::from(ui_rem(48.).to_pixels(base_rem));
        assert!(min_h >= three_voice_rows_h);

        // Settings sidebar bounds must stay valid and capped across all supported UI scale presets.
        for scale in client_core::model::UiScalePreference::ALL {
            let rem = px(BASE_FONT_SIZE_PX * scale.factor());
            let (sb_def, sb_range) = scaled_settings_sidebar_for_rem(rem);
            assert!(sb_range.start <= sb_def && sb_def <= sb_range.end);
            assert!(f32::from(sb_range.end) <= 440.0);
        }
        let (_, sb_100) = scaled_settings_sidebar_for_rem(base_rem);
        let channels_acl_remaining = min_w - f32::from(sb_100.end) - 32.0 - 196.0 - 216.0;
        assert!(channels_acl_remaining >= 440.0);
    }

    #[test]
    fn select_menu_max_heights_stay_bounded_across_all_ui_scales() {
        let min_h = f32::from(WINDOW_MIN_HEIGHT);
        let base_rem = px(BASE_FONT_SIZE_PX);
        let search_bar_and_chrome = 35.0;
        let dropdown_offset_and_margin = 6.0 + 8.0;

        let dialog_popup_100 =
            f32::from(dialog_select_menu_max_h_for_rem(base_rem)) + search_bar_and_chrome;
        let dialog_available_below_csd = min_h - 440.0 - dropdown_offset_and_margin - 20.0;
        assert!(dialog_popup_100 <= dialog_available_below_csd);

        let settings_popup_100 =
            f32::from(settings_select_menu_max_h_for_rem(base_rem)) + search_bar_and_chrome;
        let settings_available_below_csd = min_h - 352.0 - dropdown_offset_and_margin - 20.0;
        assert!(settings_popup_100 <= settings_available_below_csd);

        for scale in client_core::model::UiScalePreference::ALL {
            let rem = px(BASE_FONT_SIZE_PX * scale.factor());
            assert!(f32::from(dialog_select_menu_max_h_for_rem(rem)) <= 240.0);
            assert!(f32::from(settings_select_menu_max_h_for_rem(rem)) <= 300.0);
        }
    }

    #[test]
    fn popover_surface_shadow_ramps_cleanly_from_invisible_to_resting_popover_ring() {
        let ring = hsla(0.6, 0.2, 0.1, 0.1);
        let start = popover_surface_shadow(ring, 0.0);
        let mid = popover_surface_shadow(ring, 0.5);
        let rest = popover_surface_shadow(ring, 1.0);
        let clamped = popover_surface_shadow(ring, 2.5);

        assert_eq!(start.len(), 3);
        assert_eq!(start[0].color.a, 0.0);
        assert_eq!(start[1].color.a, 0.0);
        assert!(mid[0].color.a > 0.0 && mid[0].color.a < rest[0].color.a);
        assert!((rest[0].color.a - 0.1).abs() < 1e-6);
        assert!((rest[1].color.a - 0.1).abs() < 1e-6);
        assert_eq!(clamped[0].color.a, rest[0].color.a);
    }

    #[test]
    fn wallpaper_surface_alpha_tracks_opacity_inversely_with_tight_pane_hierarchy() {
        for dark in [false, true] {
            let hdr_hi = wallpaper_surface_alpha(1.0, dark, 0.38, 0.16);
            let side_hi = wallpaper_surface_alpha(1.0, dark, 0.50, 0.26);
            let chrome_hi = wallpaper_surface_alpha(1.0, dark, 0.56, 0.32);
            let card_hi = wallpaper_surface_alpha(1.0, dark, 0.70, 0.48);
            let cap_hi = wallpaper_surface_alpha(1.0, dark, 0.78, 0.60);

            // Cohesive increasing density from header -> sidebar -> chrome -> cards -> capsule.
            assert!(
                hdr_hi < side_hi && side_hi < chrome_hi && chrome_hi < card_hi && card_hi < cap_hi
            );
            // At 100% wallpaper opacity, sidebars and chrome stay clearly translucent (< 40% veil).
            assert!(side_hi <= 0.32);
            assert!(chrome_hi <= 0.38);
            // Lowering wallpaper opacity smoothly increases panel veil density.
            let side_lo = wallpaper_surface_alpha(0.2, dark, 0.50, 0.26);
            assert!(side_lo > side_hi);
        }
    }

    #[test]
    fn context_menu_unfold_bounds_expands_from_cursor_edge_top_down_or_bottom_up() {
        let full = Bounds {
            origin: point(px(100.0), px(200.0)),
            size: size(px(236.0), px(300.0)),
        };
        let radius = px(6.0);

        // Cursor at top edge -> unfolds downward from `bounds.top()`.
        let mid_down = context_menu_unfold_bounds(full, px(200.0), radius, 0.5);
        assert_eq!(mid_down.top(), full.top());
        assert!(mid_down.size.height > px(150.0) && mid_down.size.height < full.size.height);

        // Cursor near bottom edge (window-clamped menu) -> unfolds upward from `bounds.bottom()`.
        let mid_up = context_menu_unfold_bounds(full, px(495.0), radius, 0.5);
        assert_eq!(mid_up.bottom(), full.bottom());
        assert!(mid_up.top() > full.top());
        assert_eq!(mid_up.size.height, mid_down.size.height);

        // Settled frame matches full layout bounds verbatim.
        assert_eq!(
            context_menu_unfold_bounds(full, px(200.0), radius, 1.0),
            full
        );
        assert_eq!(
            context_menu_unfold_bounds(full, px(495.0), radius, 1.0),
            full
        );
    }

    #[test]
    fn interactive_state_layer_ramps_monotonically_and_boosts_on_wallpapers() {
        let dark_solid = [0.05_f32, 0.09, 0.13, 0.17];
        let dark_boost = [0.02_f32, 0.03, 0.04, 0.04];
        let light_solid = [0.045_f32, 0.075, 0.105, 0.145];
        let light_boost = [0.02_f32, 0.03, 0.04, 0.04];

        for (solid, boost) in [(dark_solid, dark_boost), (light_solid, light_boost)] {
            for i in 0..solid.len() - 1 {
                assert!(solid[i] < solid[i + 1]);
                assert!(solid[i] + boost[i] < solid[i + 1] + boost[i + 1]);
            }
            for i in 0..solid.len() {
                assert!(solid[i] > 0.0 && solid[i] + boost[i] <= 0.25);
            }
        }
    }
}
