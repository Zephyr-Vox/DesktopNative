//! Window-root smooth wheel scrolling plugin for discrete pointer wheels.
//!
//! Registers a [`RootPlugin`] that wraps every GPUI `Root` surface with a
//! layout-transparent capture-phase interceptor. Discrete mouse-wheel ticks
//! (`ScrollDelta::Lines` from [`ScrollSource::Pointer`]) are eased into
//! frame-rate-independent fractional `ScrollDelta::Lines` steps dispatched
//! once per VSync, so every scrollable container—app-owned `overflow_y_scroll`
//! panels, `gpui::list` settings pages, searchable `Select` popups, and custom
//! wheel listeners—receives identical smooth motion without altering precision
//! trackpad (`ScrollDelta::Pixels`) or touchscreen input.

use gpui_kit::base::{Root, RootPlugin};
use gpui_kit::{
    AnyElement, App, Bounds, Context, DispatchPhase, Element, ElementId, Empty, GlobalElementId,
    InputEvent as _, InspectorElementId, IntoElement, KeystrokeEvent, LayoutId, MouseDownEvent,
    MouseExitEvent, MouseMoveEvent, Pixels, Point, Render, ScrollDelta, ScrollEvent, ScrollSource,
    Subscription, TouchPhase, Window, point,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

// Exponential decay time constant (`34ms`) tuned for a crisp, responsive ease-out:
// moves ~39% on the first 60 Hz frame, crosses 90% by ~78 ms, and visually settles
// in ~125–140 ms without floaty tail lag.
const DECAY_TAU_SECS: f32 = 0.034;

// Final snap threshold in line units (~0.3 px at GPUI's default 20 px line height).
// Once remaining travel falls inside this bound, the exact remainder is flushed on
// the final frame so total scroll distance is mathematically conserved and idle CPU
// drops to zero.
const SETTLE_EPSILON_LINES: f32 = 0.015;

// Upper bound on buffered wheel travel per axis (~1200 px) to keep rapid free-spin
// wheels controllable and responsive when reversing or stopping.
const MAX_PENDING_LINES: f32 = 60.0;

// Clamped integration step bounds keep progress strictly positive on synthetic clocks
// while preventing oversized jumps after a transient main-thread hitch.
const MIN_STEP_DT_SECS: f32 = 0.002;
const MAX_STEP_DT_SECS: f32 = 0.050;

// Logical-pixel radius from the last physical wheel anchor within which minor wrist
// drift keeps gliding; crossing beyond cancels residual momentum so tail motion does
// not bleed into an adjacent panel.
const POINTER_DRIFT_CANCEL_PX: f32 = 64.0;

/// Registers the window-root smooth wheel scrolling plugin for all future windows.
///
/// Must be called once during application initialization after [`gpui_kit::init`]
/// so the smooth-scroll decorator wraps outside component root decorations and runs
/// first during capture-phase pointer dispatch.
pub fn register_smooth_scroll(cx: &mut App) {
    Root::register_plugin::<SmoothScrollPlugin>(cx, SmoothScrollPlugin::new);
}

// Per-window `RootPlugin` holding the smooth-scroll controller and window-level cancellation hooks.
struct SmoothScrollPlugin {
    controller: Rc<SmoothScrollController>,
    _subscriptions: Vec<Subscription>,
}

impl SmoothScrollPlugin {
    // Initializes per-window smooth-scroll state and registers deactivation/keystroke cancellation.
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let controller = Rc::new(SmoothScrollController::new());
        let window_handle = window.window_handle();

        let activation_sub = cx.observe_window_activation(window, {
            let controller = controller.clone();
            move |_, window, _| {
                if !window.is_window_active() {
                    controller.cancel();
                }
            }
        });

        let keystroke_sub = cx.observe_keystrokes({
            let controller = controller.clone();
            move |_, event: &KeystrokeEvent, window, _| {
                if window.window_handle() == window_handle
                    && is_scroll_cancelling_key(event.keystroke.key.as_str())
                {
                    controller.cancel();
                }
            }
        });

        Self {
            controller,
            _subscriptions: vec![activation_sub, keystroke_sub],
        }
    }
}

impl Render for SmoothScrollPlugin {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

impl RootPlugin for SmoothScrollPlugin {
    fn decorate(
        &self,
        surface: AnyElement,
        _root: &Root,
        _window: &mut Window,
        _cx: &mut App,
    ) -> impl IntoElement {
        SmoothScrollDecorator {
            inner: surface,
            controller: self.controller.clone(),
        }
    }

    fn has_open_layers(&self, _cx: &App) -> bool {
        false
    }
}

// Layout-transparent wrapper element that registers capture-phase mouse listeners before `inner`.
struct SmoothScrollDecorator {
    inner: AnyElement,
    controller: Rc<SmoothScrollController>,
}

impl Element for SmoothScrollDecorator {
    type RequestLayoutState = ();
    type PrepaintState = ();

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
        (self.inner.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.inner.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.controller.install_frame_listeners(window);
        self.inner.paint(window, cx);
    }
}

// Re-entrancy guard ensuring `dispatching_synthetic` always resets even if a listener unwinds.
struct SyntheticDispatchGuard<'a>(&'a Cell<bool>);

impl Drop for SyntheticDispatchGuard<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

// Window-scoped coordinator bridging capture-phase mouse events with `on_next_frame` dispatch.
struct SmoothScrollController {
    integrator: RefCell<SmoothScrollIntegrator>,
    frame_scheduled: Cell<bool>,
    dispatching_synthetic: Cell<bool>,
}

impl SmoothScrollController {
    // Creates an idle controller with zero pending scroll travel.
    fn new() -> Self {
        Self {
            integrator: RefCell::new(SmoothScrollIntegrator::default()),
            frame_scheduled: Cell::new(false),
            dispatching_synthetic: Cell::new(false),
        }
    }

    // Immediately clears pending travel so active gliding halts without further frames.
    fn cancel(&self) {
        self.integrator.borrow_mut().cancel();
    }

    // Installs capture-phase wheel and cancellation listeners for the current painted frame.
    fn install_frame_listeners(self: &Rc<Self>, window: &mut Window) {
        let controller = Rc::clone(self);
        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture || controller.dispatching_synthetic.get() {
                return;
            }
            match extract_smoothable_lines(event, cx.reduce_motion()) {
                Some((dx, dy)) => {
                    let active = controller.integrator.borrow_mut().push_lines(
                        dx,
                        dy,
                        event.position,
                        Instant::now(),
                    );
                    if active {
                        controller.schedule_frame(window);
                        cx.stop_propagation();
                    }
                }
                None => {
                    // Any precision trackpad, touch, zoom-chord, or reduced-motion scroll takes
                    // immediate ownership and discards stale wheel momentum.
                    controller.cancel();
                }
            }
        });

        let controller = Rc::clone(self);
        window.on_mouse_event(move |_: &MouseDownEvent, phase, _, _| {
            if phase == DispatchPhase::Capture {
                controller.cancel();
            }
        });

        let controller = Rc::clone(self);
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, _| {
            if phase == DispatchPhase::Capture {
                controller
                    .integrator
                    .borrow_mut()
                    .cancel_if_pointer_drifted(event.position);
            }
        });

        let controller = Rc::clone(self);
        window.on_mouse_event(move |_: &MouseExitEvent, phase, _, _| {
            if phase == DispatchPhase::Capture {
                controller.cancel();
            }
        });
    }

    // Schedules at most one VSync frame callback to step and dispatch the next smooth increment.
    fn schedule_frame(self: &Rc<Self>, window: &Window) {
        if self.frame_scheduled.replace(true) {
            return;
        }
        let controller = Rc::clone(self);
        window.on_next_frame(move |window, cx| {
            controller.frame_scheduled.set(false);
            if cx.reduce_motion() {
                controller.cancel();
                return;
            }

            let step = controller.integrator.borrow_mut().step(Instant::now());
            let Some(step) = step else {
                return;
            };

            // Dispatch at the live pointer position and modifiers so GPUI's cached cursor state
            // stays truthful, guarded against capture-phase re-interception.
            controller.dispatching_synthetic.set(true);
            let _guard = SyntheticDispatchGuard(&controller.dispatching_synthetic);
            let synthetic = ScrollEvent {
                position: window.mouse_position(),
                delta: ScrollDelta::Lines(point(step.dx, step.dy)),
                modifiers: window.modifiers(),
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            };
            window.dispatch_event(synthetic.to_platform_input(), cx);
            drop(_guard);

            if step.has_more && controller.integrator.borrow().is_active() {
                controller.schedule_frame(window);
            }
        });
    }
}

// Single-frame output produced by [`SmoothScrollIntegrator::step`].
#[derive(Clone, Copy, Debug, PartialEq)]
struct StepOutput {
    dx: f32,
    dy: f32,
    has_more: bool,
}

// Frame-rate-independent exponential ease-out integrator in line units.
#[derive(Default)]
struct SmoothScrollIntegrator {
    remaining_x: f32,
    remaining_y: f32,
    last_step_at: Option<Instant>,
    anchor_position: Option<Point<Pixels>>,
}

impl SmoothScrollIntegrator {
    // Returns whether either axis still holds un-dispatched scroll travel.
    fn is_active(&self) -> bool {
        self.remaining_x != 0.0 || self.remaining_y != 0.0
    }

    // Clears all pending travel and resets timing and pointer-anchor state.
    fn cancel(&mut self) {
        self.remaining_x = 0.0;
        self.remaining_y = 0.0;
        self.last_step_at = None;
        self.anchor_position = None;
    }

    // Accumulates a physical discrete wheel notch, snapping opposite-direction residual on reversal.
    fn push_lines(&mut self, dx: f32, dy: f32, position: Point<Pixels>, now: Instant) -> bool {
        if !dx.is_finite() || !dy.is_finite() || (dx == 0.0 && dy == 0.0) {
            return self.is_active();
        }
        let was_active = self.is_active();
        merge_axis(&mut self.remaining_x, dx);
        merge_axis(&mut self.remaining_y, dy);
        self.anchor_position = Some(position);
        if !was_active && self.is_active() {
            self.last_step_at = Some(now);
        }
        self.is_active()
    }

    // Advances the integrator to `now`, emitting the fractional delta to dispatch on this frame.
    fn step(&mut self, now: Instant) -> Option<StepOutput> {
        if !self.is_active() {
            self.cancel();
            return None;
        }

        let dt = self
            .last_step_at
            .map(|prev| now.saturating_duration_since(prev).as_secs_f32())
            .unwrap_or(1.0 / 60.0)
            .clamp(MIN_STEP_DT_SECS, MAX_STEP_DT_SECS);
        self.last_step_at = Some(now);

        let fraction = 1.0 - (-dt / DECAY_TAU_SECS).exp();
        let dx = step_axis(&mut self.remaining_x, fraction);
        let dy = step_axis(&mut self.remaining_y, fraction);
        let has_more = self.is_active();
        if !has_more {
            self.last_step_at = None;
            self.anchor_position = None;
        }
        Some(StepOutput { dx, dy, has_more })
    }

    // Cancels lingering tail momentum when the pointer moves far away from the last wheel anchor.
    fn cancel_if_pointer_drifted(&mut self, position: Point<Pixels>) {
        if !self.is_active() {
            return;
        }
        if let Some(anchor) = self.anchor_position {
            let dx = f32::from(position.x - anchor.x);
            let dy = f32::from(position.y - anchor.y);
            if dx * dx + dy * dy > POINTER_DRIFT_CANCEL_PX * POINTER_DRIFT_CANCEL_PX {
                self.cancel();
            }
        }
    }
}

// Extracts discrete pointer-wheel line deltas eligible for smooth interpolation.
fn extract_smoothable_lines(event: &ScrollEvent, reduce_motion: bool) -> Option<(f32, f32)> {
    if reduce_motion || event.source != ScrollSource::Pointer {
        return None;
    }
    if event.modifiers.control || event.modifiers.platform || event.modifiers.alt {
        return None;
    }
    match event.delta {
        ScrollDelta::Lines(lines)
            if lines.x.is_finite() && lines.y.is_finite() && (lines.x != 0.0 || lines.y != 0.0) =>
        {
            Some((lines.x, lines.y))
        }
        _ => None,
    }
}

// Returns whether a keystroke represents overlay dismissal or keyboard scroll navigation.
fn is_scroll_cancelling_key(key: &str) -> bool {
    matches!(
        key,
        "escape" | "pageup" | "pagedown" | "home" | "end" | "up" | "down" | "tab"
    )
}

// Merges a new wheel delta into one axis, discarding opposite-direction residual immediately.
fn merge_axis(remaining: &mut f32, delta: f32) {
    if delta == 0.0 {
        return;
    }
    if *remaining != 0.0 && remaining.signum() != delta.signum() {
        *remaining = delta.clamp(-MAX_PENDING_LINES, MAX_PENDING_LINES);
    } else {
        *remaining = (*remaining + delta).clamp(-MAX_PENDING_LINES, MAX_PENDING_LINES);
    }
}

// Steps one axis along the exponential curve and flushes the final sub-threshold remainder verbatim.
fn step_axis(remaining: &mut f32, fraction: f32) -> f32 {
    if *remaining == 0.0 {
        return 0.0;
    }
    if remaining.abs() <= SETTLE_EPSILON_LINES {
        return std::mem::take(remaining);
    }
    let next = *remaining * (1.0 - fraction);
    if next.abs() <= SETTLE_EPSILON_LINES {
        std::mem::take(remaining)
    } else {
        let delta = *remaining - next;
        *remaining = next;
        delta
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{Modifiers, px};
    use std::time::Duration;

    fn simulate_notch(delta_y: f32, hz: u32) -> (f32, usize, Duration, Vec<(Duration, f32)>) {
        let mut integrator = SmoothScrollIntegrator::default();
        let t0 = Instant::now();
        let frame_dt = Duration::from_secs_f64(1.0 / f64::from(hz));
        assert!(integrator.push_lines(0.0, delta_y, point(px(100.), px(200.)), t0));

        let mut total = 0.0f32;
        let mut frames = 0usize;
        let mut elapsed = Duration::ZERO;
        let mut samples = Vec::new();

        while integrator.is_active() {
            elapsed += frame_dt;
            let out = integrator.step(t0 + elapsed).expect("active step");
            total += out.dy;
            frames += 1;
            samples.push((elapsed, total));
            assert!(frames < 200, "integrator failed to settle");
        }
        assert!(integrator.step(t0 + elapsed + frame_dt).is_none());
        (total, frames, elapsed, samples)
    }

    #[test]
    fn exact_distance_is_conserved_across_refresh_rates() {
        for hz in [60, 120, 144, 240] {
            let (total, frames, elapsed, _) = simulate_notch(-3.0, hz);
            assert!(
                (total - (-3.0)).abs() < 1e-5,
                "hz={hz}: expected -3.0, got {total}"
            );
            assert!(frames >= 5, "hz={hz}: expected smooth multi-frame glide");
            assert!(
                elapsed <= Duration::from_millis(200),
                "hz={hz}: expected crisp settle <= 200ms, got {elapsed:?}"
            );
        }
    }

    #[test]
    fn crisp_feel_responds_immediately_and_matches_across_60hz_and_120hz() {
        let (_, _, _, samples_60) = simulate_notch(-3.0, 60);
        let (_, _, _, samples_120) = simulate_notch(-3.0, 120);

        // First 60 Hz frame moves a substantial initial fraction (~39%) with zero sluggish ramp-up.
        let first_60_ratio = samples_60[0].1 / -3.0;
        assert!(
            (0.35..=0.45).contains(&first_60_ratio),
            "unexpected first-frame ratio: {first_60_ratio}"
        );

        // Physical position at ~50 ms and ~100 ms stays frame-rate independent.
        let at_50_60 = samples_60[2].1; // 3 * 16.67ms = 50ms
        let at_50_120 = samples_120[5].1; // 6 * 8.33ms = 50ms
        assert!(
            (at_50_60 - at_50_120).abs() < 0.05,
            "50ms mismatch: 60Hz={at_50_60}, 120Hz={at_50_120}"
        );

        let at_100_60 = samples_60[5].1; // 6 * 16.67ms = 100ms
        let at_100_120 = samples_120[11].1; // 12 * 8.33ms = 100ms
        assert!(
            (at_100_60 - at_100_120).abs() < 0.05,
            "100ms mismatch: 60Hz={at_100_60}, 120Hz={at_100_120}"
        );
        assert!(at_100_60 / -3.0 >= 0.92, "expected >92% progress by 100ms");
    }

    #[test]
    fn opposite_direction_input_reverses_immediately_per_axis() {
        let mut integrator = SmoothScrollIntegrator::default();
        let t0 = Instant::now();
        integrator.push_lines(2.0, -3.0, point(px(50.), px(50.)), t0);
        // Reversing Y discards old -3.0 residual without disturbing X's +2.0 residual.
        integrator.push_lines(
            0.0,
            3.0,
            point(px(50.), px(50.)),
            t0 + Duration::from_millis(10),
        );

        assert_eq!(integrator.remaining_x, 2.0);
        assert_eq!(integrator.remaining_y, 3.0);
    }

    #[test]
    fn rapid_accumulation_clamps_to_max_pending_lines() {
        let mut integrator = SmoothScrollIntegrator::default();
        let t0 = Instant::now();
        for _ in 0..50 {
            integrator.push_lines(0.0, -3.0, point(px(10.), px(10.)), t0);
        }
        assert_eq!(integrator.remaining_y, -MAX_PENDING_LINES);
    }

    #[test]
    fn pointer_drift_beyond_threshold_cancels_tail_momentum() {
        let mut integrator = SmoothScrollIntegrator::default();
        let t0 = Instant::now();
        integrator.push_lines(0.0, -3.0, point(px(100.), px(100.)), t0);

        // Minor wrist jitter inside radius preserves glide.
        integrator.cancel_if_pointer_drifted(point(px(120.), px(115.)));
        assert!(integrator.is_active());

        // Swinging cursor across into an adjacent panel cancels remaining glide.
        integrator.cancel_if_pointer_drifted(point(px(220.), px(100.)));
        assert!(!integrator.is_active());
    }

    #[test]
    fn extract_smoothable_lines_filters_precision_touch_zoom_and_reduce_motion() {
        let discrete = ScrollEvent {
            position: point(px(10.), px(10.)),
            delta: ScrollDelta::Lines(point(0.0, -3.0)),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        };
        assert_eq!(
            extract_smoothable_lines(&discrete, false),
            Some((0.0, -3.0))
        );
        assert_eq!(extract_smoothable_lines(&discrete, true), None);

        // Shift+Wheel horizontal scrolling remains eligible.
        let mut shift_wheel = discrete.clone();
        shift_wheel.modifiers.shift = true;
        shift_wheel.delta = ScrollDelta::Lines(point(-3.0, 0.0));
        assert_eq!(
            extract_smoothable_lines(&shift_wheel, false),
            Some((-3.0, 0.0))
        );

        // Ctrl/Cmd/Alt chords bypass smoothing.
        let mut ctrl_zoom = discrete.clone();
        ctrl_zoom.modifiers.control = true;
        assert_eq!(extract_smoothable_lines(&ctrl_zoom, false), None);

        let mut cmd_zoom = discrete.clone();
        cmd_zoom.modifiers.platform = true;
        assert_eq!(extract_smoothable_lines(&cmd_zoom, false), None);

        // Precision trackpad pixels and touchscreen pans bypass smoothing.
        let mut trackpad = discrete.clone();
        trackpad.delta = ScrollDelta::Pixels(point(px(0.), px(-12.)));
        assert_eq!(extract_smoothable_lines(&trackpad, false), None);

        let mut touch = discrete.clone();
        touch.source = ScrollSource::Touch;
        assert_eq!(extract_smoothable_lines(&touch, false), None);

        // Non-finite or zero deltas are rejected.
        let mut nan_wheel = discrete;
        nan_wheel.delta = ScrollDelta::Lines(point(0.0, f32::NAN));
        assert_eq!(extract_smoothable_lines(&nan_wheel, false), None);
    }
}
