//! Desktop platform host boundary for window lifecycle and system tray integration.
//!
//! Bridges GPUI window operations (`open_window`, `activate_window`, `remove_window`,
//! `minimize_window`, `App::quit`) with the OS-agnostic [`client_platform::SystemTray`] capability
//! so [`crate::app::AppStore`] and the UI shell remain decoupled from native OS tray crates.

use crate::app::{AppStore, theme_preference_to_mode};
use crate::fonts::apply_global_typography;
use crate::i18n::{AppLocale, set_app_locale};
use crate::ui::RootView;
use crate::ui::dialogs::handle_window_close_request;
use crate::ui::tokens::{WINDOW_MIN_HEIGHT, WINDOW_MIN_WIDTH};
use client_core::model::{
    DEFAULT_WINDOW_HEIGHT, DEFAULT_WINDOW_WIDTH, MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH,
    WindowGeometry,
};
use client_core::runtime::{EventReceiver, RuntimeChannels, RuntimeHandle, event_channel};
use client_platform::{
    GlobalHotkeyService, HotkeyBindings, HotkeyEvent, PlatformBundle, SingleInstanceActivation,
    SingleInstanceGuard, SystemTray, TrayAction, TrayState,
};
use gpui_kit::component::{Theme, TitleBar};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, Global, Pixels, QuitMode, Size,
    Task, Window, WindowBounds, WindowDecorations, WindowOptions, px,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

const HOTKEY_RESUME_COOLDOWN: Duration = Duration::from_millis(150);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HotkeyGate {
    Active,
    Suspended,
    CooldownUntil(Instant),
}

impl HotkeyGate {
    fn suspend(&mut self) {
        *self = Self::Suspended;
    }

    fn resume(&mut self, now: Instant) {
        if matches!(self, Self::Suspended) {
            *self = Self::CooldownUntil(now + HOTKEY_RESUME_COOLDOWN);
        }
    }

    fn allows(&mut self, event: HotkeyEvent, now: Instant) -> bool {
        // Never suppress PTT release edges; dropping a release during hotkey recording or
        // cooldown would strand Push-to-Talk active until the next key press.
        if matches!(event, HotkeyEvent::PushToTalkReleased) {
            return true;
        }
        match *self {
            Self::Active => true,
            Self::Suspended => false,
            Self::CooldownUntil(until) => {
                if now < until {
                    false
                } else {
                    *self = Self::Active;
                    true
                }
            }
        }
    }
}

/// Reports whether a real OS system tray icon is registered to restore a hidden window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraySupport {
    /// Native OS system tray is active and can reopen/restore the main window on demand.
    NativeTray,
    /// No native tray icon is active; hiding falls back to taskbar minimization so the user is
    /// never locked out of a windowless process.
    MinimizeFallback,
}

/// Outcome returned by [`DesktopWindowHost::hide_to_tray`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HideToTrayOutcome {
    /// Window was hidden/closed into the native system tray while the process remains alive.
    HiddenToTray,
    /// Window was minimized to the taskbar as a safe fallback until a native tray is attached.
    MinimizedFallback,
}

/// Runtime boundary bridging the UI shell to platform window and tray lifecycle operations.
pub trait DesktopWindowHost: 'static {
    /// Returns the active tray capability level.
    fn tray_support(&self) -> TraySupport;

    /// Opens the main desktop window if none is open, or activates and focuses the existing one.
    fn open_or_restore_main_window(&self, store: &Entity<AppStore>, cx: &mut App);

    /// Hides the main window into the background tray (or minimizes it when no tray is attached).
    fn hide_to_tray(&self, window: &mut Window, cx: &mut App) -> HideToTrayOutcome;

    /// Explicitly terminates the application process after tearing down any native tray icon.
    fn quit_application(&self, cx: &mut App);

    /// Synchronizes tray tooltip, status badge, and menu checkmarks with `state`.
    fn sync_tray_state(&self, _state: &TrayState) {}

    /// Synchronizes configured global PTT, mute, and deafen bindings with the host service.
    fn sync_hotkey_bindings(&self, _bindings: &HotkeyBindings) {}

    /// Temporarily suspends global hotkey dispatch while a settings recorder captures input.
    fn set_hotkeys_suspended(&self, _suspended: bool) {}
}

/// Resident desktop application session keeping [`AppStore`] alive across hide-to-tray
/// transitions under `QuitMode::Explicit` and converging desktop bridge shutdown on app quit.
pub struct DesktopSession {
    store: Entity<AppStore>,
    host: Rc<PlatformWindowHost>,
    single_instance: Option<SingleInstanceGuard>,
    activation_pump: Option<Task<()>>,
}

impl Global for DesktopSession {}

impl DesktopSession {
    /// Launches the resident desktop session: configures `QuitMode::Explicit`, constructs the
    /// platform window host and active runtime, anchors [`AppStore`] in GPUI globals, starts
    /// native tray, global hotkey, and single-instance activation bridges, opens the initial
    /// window, and binds exit cleanup.
    pub fn launch(
        platform: PlatformBundle,
        initial_locale: AppLocale,
        single_instance: Option<SingleInstanceGuard>,
        spawn_runtime: impl FnOnce(PlatformBundle) -> (RuntimeHandle, RuntimeChannels),
        cx: &mut App,
    ) {
        cx.set_quit_mode(QuitMode::Explicit);

        let host = Rc::new(PlatformWindowHost::from_bundle(&platform));
        let host_trait: Rc<dyn DesktopWindowHost> = host.clone();
        let (runtime, channels) = spawn_runtime(platform);

        // Apply persisted theme, UI scale, and locale before opening the first window to prevent startup flicker.
        let initial_settings = runtime.initial_settings();
        let effective_locale = initial_settings
            .locale
            .as_deref()
            .map(AppLocale::from_code)
            .unwrap_or(initial_locale);
        Theme::change(theme_preference_to_mode(initial_settings.theme), None, cx);
        apply_global_typography(initial_settings.ui_scale, cx);
        set_app_locale(effective_locale);

        let store = cx.new(|cx| AppStore::new(runtime, channels, host_trait, effective_locale, cx));
        let activation_pump = single_instance
            .as_ref()
            .and_then(SingleInstanceGuard::take_activations)
            .map(|rx| spawn_activation_pump(&store, &host, rx, cx));
        cx.set_global(Self {
            store: store.clone(),
            host: Rc::clone(&host),
            single_instance,
            activation_pump,
        });

        cx.on_app_quit(move |cx| {
            let (shutdown_runtime, single_instance) = if cx.has_global::<Self>() {
                let mut session = cx.remove_global::<Self>();
                tracing::debug!(
                    target: "desktop_native::platform",
                    store = ?session.store.entity_id(),
                    "shutting down resident desktop session"
                );
                // Cancel the activation pump first so late secondary launches cannot reopen
                // a window while the session is tearing down.
                session.activation_pump.take();
                session
                    .host
                    .capture_main_window_geometry(&session.store, cx);
                let runtime = session.store.read(cx).runtime_handle();
                session.store.read(cx).flush_settings();
                session.host.shutdown();
                (Some(runtime), session.single_instance.take())
            } else {
                (None, None)
            };
            async move {
                if let Some(runtime) = shutdown_runtime {
                    runtime.shutdown().await;
                }
                // Release the single-instance lock only after runtime shutdown finishes so a
                // relaunched instance never overlaps with teardown or persistence flushes.
                if let Some(guard) = single_instance {
                    guard.shutdown();
                }
            }
        })
        .detach();

        host.start_bridges(&store, cx);
        host.open_or_restore_main_window(&store, cx);
    }
}

/// Production [`DesktopWindowHost`] backed by [`client_platform::SystemTray`] and
/// [`client_platform::GlobalHotkeyService`].
///
/// Once the OS tray bridge starts cleanly and reports `is_supported() == true`,
/// [`hide_to_tray`](Self::hide_to_tray) closes the GPUI window under `QuitMode::Explicit`
/// (releasing GPU surfaces while keeping `AppStore`, Tokio WebSocket/UDP voice sessions, tray, and
/// global hotkeys resident), and [`open_or_restore_main_window`](Self::open_or_restore_main_window)
/// recreates or focuses the main window on tray activation.
pub struct PlatformWindowHost {
    tray: Arc<dyn SystemTray>,
    hotkeys: Arc<dyn GlobalHotkeyService>,
    tray_active: Cell<bool>,
    hotkey_gate: Rc<Cell<HotkeyGate>>,
    main_window: Rc<RefCell<Option<AnyWindowHandle>>>,
    opening_window: Rc<Cell<bool>>,
    tray_pump: RefCell<Option<Task<()>>>,
    hotkey_pump: RefCell<Option<Task<()>>>,
}

impl PlatformWindowHost {
    /// Constructs a [`PlatformWindowHost`] delegating tray and hotkey integration to OS backends.
    pub fn new(tray: Arc<dyn SystemTray>, hotkeys: Arc<dyn GlobalHotkeyService>) -> Self {
        Self {
            tray,
            hotkeys,
            tray_active: Cell::new(false),
            hotkey_gate: Rc::new(Cell::new(HotkeyGate::Active)),
            main_window: Rc::new(RefCell::new(None)),
            opening_window: Rc::new(Cell::new(false)),
            tray_pump: RefCell::new(None),
            hotkey_pump: RefCell::new(None),
        }
    }

    /// Constructs a [`PlatformWindowHost`] wired to the desktop-shell services in `bundle`.
    pub fn from_bundle(bundle: &PlatformBundle) -> Self {
        Self::new(Arc::clone(&bundle.tray), Arc::clone(&bundle.hotkeys))
    }

    // Attempts to start the native tray backend without duplicating event-pump wiring in tests.
    fn try_start_tray(&self) -> Option<EventReceiver<TrayAction>> {
        if !self.tray.is_supported() {
            self.tray_active.set(false);
            return None;
        }
        let (tx, rx) = event_channel::<TrayAction>();
        match self.tray.start(tx) {
            Ok(()) => {
                let active = self.tray.is_supported();
                self.tray_active.set(active);
                active.then_some(rx)
            }
            Err(err) => {
                self.tray_active.set(false);
                tracing::debug!(
                    target: "desktop_native::platform",
                    %err,
                    "native system tray unavailable; using taskbar minimize fallback"
                );
                None
            }
        }
    }

    // Attempts to start the native global hotkey service on its OS message loop/hook thread.
    fn try_start_hotkeys(&self) -> Option<EventReceiver<HotkeyEvent>> {
        if !self.hotkeys.is_supported() {
            return None;
        }
        let (tx, rx) = event_channel::<HotkeyEvent>();
        match self.hotkeys.start(tx) {
            Ok(()) => Some(rx),
            Err(err) => {
                tracing::debug!(
                    target: "desktop_native::platform",
                    %err,
                    "global hotkey service unavailable"
                );
                None
            }
        }
    }

    /// Starts host-owned OS tray and global hotkey bridges feeding `store` on GPUI's foreground
    /// executor so both live and `--mock` runtimes behave identically.
    pub fn start_bridges(&self, store: &Entity<AppStore>, cx: &mut App) {
        if self.tray_pump.borrow().is_none()
            && let Some(rx) = self.try_start_tray()
        {
            *self.tray_pump.borrow_mut() = Some(spawn_store_event_pump(
                store,
                rx,
                AppStore::handle_tray_action,
                cx,
            ));
        }
        if self.hotkey_pump.borrow().is_none()
            && let Some(rx) = self.try_start_hotkeys()
        {
            let gate = Rc::clone(&self.hotkey_gate);
            *self.hotkey_pump.borrow_mut() = Some(spawn_store_event_pump(
                store,
                rx,
                move |store, event, cx| {
                    let mut state = gate.get();
                    let allow = state.allows(event, Instant::now());
                    gate.set(state);
                    if allow {
                        store.handle_hotkey_event(event, cx);
                    }
                },
                cx,
            ));
        }
    }

    /// Snapshots the currently open main window's geometry into `store`, if a window exists.
    pub fn capture_main_window_geometry(&self, store: &Entity<AppStore>, cx: &mut App) {
        let existing = self
            .main_window
            .borrow()
            .filter(|handle| cx.windows().contains(handle));
        if let Some(handle) = existing {
            let _ = handle.update(cx, |_, window, cx| {
                record_window_geometry(store, window, cx);
            });
        }
    }

    /// Stops tray and hotkey event pumps and tears down both native services idempotently.
    pub fn shutdown(&self) {
        self.tray_active.set(false);
        self.hotkey_gate.set(HotkeyGate::Active);
        self.tray_pump.borrow_mut().take();
        self.hotkey_pump.borrow_mut().take();
        self.tray.shutdown();
        self.hotkeys.shutdown();
    }
}

impl Drop for PlatformWindowHost {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// Pumps secondary-instance activation payloads onto GPUI's foreground executor, restoring
// the main window and preserving forwarded arguments for future deep-link dispatch.
fn spawn_activation_pump(
    store: &Entity<AppStore>,
    host: &Rc<PlatformWindowHost>,
    mut rx: EventReceiver<SingleInstanceActivation>,
    cx: &mut App,
) -> Task<()> {
    let store_weak = store.downgrade();
    let host = Rc::clone(host);
    cx.spawn(async move |cx| {
        while let Some(activation) = rx.recv().await {
            let keep_running = cx.update(|cx| {
                let Some(store) = store_weak.upgrade() else {
                    return false;
                };
                tracing::info!(
                    target: "desktop_native::platform",
                    arg_count = activation.args.len(),
                    "received activation from secondary instance; restoring main window"
                );
                if !activation.args.is_empty() {
                    tracing::debug!(
                        target: "desktop_native::platform",
                        args = ?activation.args,
                        "captured secondary launch arguments"
                    );
                }
                host.open_or_restore_main_window(&store, cx);
                true
            });
            if !keep_running {
                break;
            }
        }
    })
}

// Pumps ordered host platform events into `AppStore` on the GPUI foreground executor.
fn spawn_store_event_pump<E: 'static>(
    store: &Entity<AppStore>,
    mut rx: EventReceiver<E>,
    dispatch: impl Fn(&mut AppStore, E, &mut Context<AppStore>) + 'static,
    cx: &mut App,
) -> Task<()> {
    let store_weak = store.downgrade();
    cx.spawn(async move |cx| {
        while let Some(event) = rx.recv().await {
            let keep_running = cx.update(|cx| {
                store_weak
                    .update(cx, |this, cx| dispatch(this, event, cx))
                    .is_ok()
            });
            if !keep_running {
                break;
            }
        }
    })
}

impl DesktopWindowHost for PlatformWindowHost {
    fn tray_support(&self) -> TraySupport {
        if self.tray_active.get() && self.tray.is_supported() {
            TraySupport::NativeTray
        } else {
            TraySupport::MinimizeFallback
        }
    }

    fn open_or_restore_main_window(&self, store: &Entity<AppStore>, cx: &mut App) {
        let existing = self
            .main_window
            .borrow()
            .filter(|handle| cx.windows().contains(handle));
        if let Some(existing) = existing {
            cx.activate(true);
            let _ = existing.update(cx, |_, window, _| {
                window.activate_window();
            });
            return;
        }
        *self.main_window.borrow_mut() = None;

        // Guard against rapid duplicate tray clicks while the async `open_window` task is queued.
        if self.opening_window.replace(true) {
            return;
        }

        let window_bounds = resolve_initial_window_bounds(store.read(cx).window_geometry(), cx);
        let options = WindowOptions {
            window_bounds: Some(window_bounds),
            window_min_size: Some(Size::new(WINDOW_MIN_WIDTH, WINDOW_MIN_HEIGHT)),
            window_decorations: Some(WindowDecorations::Client),
            app_id: Some("com.zephyrvox.client".to_string()),
            ..TitleBar::window_options()
        };

        let store = store.clone();
        let task = gpui_kit::open_window(options, cx, move |window, cx| {
            window.set_window_title("ZephyrVox");
            let close_store = store.clone();
            window.on_window_should_close(cx, move |window, cx| {
                // Schedule close handling onto the next event-loop tick so `WM_CLOSE` returns
                // cleanly before activating/minimizing/destroying the window or opening a dialog.
                let window_handle = window.window_handle();
                let store = close_store.clone();
                cx.spawn(async move |cx| {
                    cx.update(|cx| {
                        let _ = window_handle.update(cx, |_, window, cx| {
                            handle_window_close_request(&store, window, cx);
                        });
                    });
                })
                .detach();
                false
            });
            cx.new(|cx| RootView::new(store, window, cx))
        });

        let opening_reset = Rc::clone(&self.opening_window);
        let main_window_slot = Rc::clone(&self.main_window);
        cx.spawn(async move |cx| {
            let result = task.await;
            opening_reset.set(false);
            match result {
                Ok((window_handle, _view)) => {
                    *main_window_slot.borrow_mut() = Some(window_handle);
                    cx.update(|cx| {
                        cx.activate(true);
                        let _ = window_handle.update(cx, |_, window, _| {
                            window.activate_window();
                        });
                    });
                }
                Err(err) => {
                    tracing::error!(
                        target: "desktop_native::platform",
                        %err,
                        "failed to open main desktop window"
                    );
                }
            }
        })
        .detach();
    }

    fn hide_to_tray(&self, window: &mut Window, _cx: &mut App) -> HideToTrayOutcome {
        if self.tray_support() == TraySupport::NativeTray {
            tracing::info!(
                target: "desktop_native::platform",
                "hiding main window into active native system tray"
            );
            *self.main_window.borrow_mut() = None;
            window.remove_window();
            HideToTrayOutcome::HiddenToTray
        } else {
            tracing::info!(
                target: "desktop_native::platform",
                "hide-to-tray requested without active native tray icon; minimizing to taskbar fallback"
            );
            window.minimize_window();
            HideToTrayOutcome::MinimizedFallback
        }
    }

    fn quit_application(&self, cx: &mut App) {
        cx.quit();
    }

    fn sync_tray_state(&self, state: &TrayState) {
        self.tray.update_state(state);
    }

    fn sync_hotkey_bindings(&self, bindings: &HotkeyBindings) {
        if let Err(err) = self.hotkeys.update_bindings(bindings) {
            tracing::warn!(
                target: "desktop_native::platform",
                %err,
                "ignoring invalid global hotkey binding expression"
            );
        }
    }

    fn set_hotkeys_suspended(&self, suspended: bool) {
        let mut gate = self.hotkey_gate.get();
        if suspended {
            gate.suspend();
        } else {
            gate.resume(Instant::now());
        }
        self.hotkey_gate.set(gate);
    }
}

// Minimum fraction of `MIN_WINDOW_*` accepted when reading transient platform window bounds.
// Filters out collapsed/0x0 intermediate states emitted during minimize or teardown.
const CAPTURE_SANITY_MIN_WIDTH: f32 = MIN_WINDOW_WIDTH * 0.5;
const CAPTURE_SANITY_MIN_HEIGHT: f32 = MIN_WINDOW_HEIGHT * 0.5;

// Resolves the initial logical window size and maximized state from persisted local geometry,
// clamping oversized saved dimensions to the active display when available.
fn resolve_window_size(
    saved: Option<WindowGeometry>,
    display_size: Option<Size<Pixels>>,
) -> (Size<Pixels>, bool) {
    let (mut width, mut height, maximized) = match saved.and_then(WindowGeometry::normalized) {
        Some(geometry) => (geometry.width, geometry.height, geometry.maximized),
        None => (DEFAULT_WINDOW_WIDTH, DEFAULT_WINDOW_HEIGHT, false),
    };

    if let Some(display) = display_size {
        let display_w = f32::from(display.width);
        let display_h = f32::from(display.height);
        if display_w.is_finite() && display_w >= MIN_WINDOW_WIDTH {
            width = width.min(display_w.floor());
        }
        if display_h.is_finite() && display_h >= MIN_WINDOW_HEIGHT {
            height = height.min(display_h.floor());
        }
    }

    (Size::new(px(width), px(height)), maximized)
}

// Computes centered startup/reopen [`WindowBounds`] from persisted device-local geometry.
fn resolve_initial_window_bounds(saved: Option<WindowGeometry>, cx: &App) -> WindowBounds {
    let display_size = cx.primary_display().map(|display| display.bounds().size);
    let (size, maximized) = resolve_window_size(saved, display_size);
    let bounds = Bounds::centered(None, size, cx);
    if maximized {
        WindowBounds::Maximized(bounds)
    } else {
        WindowBounds::Windowed(bounds)
    }
}

// Projects a GPUI [`WindowBounds`] snapshot into a normalized [`WindowGeometry`], preserving the
// previous windowed restore dimensions across maximized transitions and ignoring hidden/minimized
// or fullscreen states.
fn capture_window_geometry_from_bounds(
    bounds: WindowBounds,
    visible: bool,
    previous: Option<WindowGeometry>,
) -> Option<WindowGeometry> {
    if !visible {
        return None;
    }

    let is_sane = |size: Size<Pixels>| {
        let w = f32::from(size.width);
        let h = f32::from(size.height);
        w.is_finite()
            && h.is_finite()
            && w >= CAPTURE_SANITY_MIN_WIDTH
            && h >= CAPTURE_SANITY_MIN_HEIGHT
    };

    match bounds {
        WindowBounds::Windowed(rect) => {
            if !is_sane(rect.size) {
                return None;
            }
            WindowGeometry {
                width: f32::from(rect.size.width),
                height: f32::from(rect.size.height),
                maximized: false,
            }
            .normalized()
        }
        WindowBounds::Maximized(rect) => {
            // Preserve the last known windowed restore size when already tracked so platforms
            // whose maximized bounds report screen size (such as Linux X11) do not clobber the
            // user's un-maximized dimensions.
            let (width, height) = if let Some(prev) = previous.and_then(WindowGeometry::normalized)
            {
                (prev.width, prev.height)
            } else if is_sane(rect.size) {
                (f32::from(rect.size.width), f32::from(rect.size.height))
            } else {
                (DEFAULT_WINDOW_WIDTH, DEFAULT_WINDOW_HEIGHT)
            };
            WindowGeometry {
                width,
                height,
                maximized: true,
            }
            .normalized()
        }
        WindowBounds::Fullscreen(_) => None,
    }
}

/// Captures `window`'s current logical size and maximized state into `store` for local persistence.
pub(crate) fn record_window_geometry(store: &Entity<AppStore>, window: &Window, cx: &mut App) {
    let previous = store.read(cx).window_geometry();
    let Some(next) = capture_window_geometry_from_bounds(
        window.window_bounds(),
        window.visibility().is_visible(),
        previous,
    ) else {
        return;
    };
    if previous != Some(next) {
        store.update(cx, |store, _| store.set_window_geometry(next));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use client_core::runtime::EventSender;
    use client_platform::{NoopHotkeyService, NoopSystemTray, PlatformError};
    use std::sync::Mutex;

    #[derive(Default)]
    struct RecordingTray {
        last_state: Mutex<Option<TrayState>>,
        shutdown_calls: std::sync::atomic::AtomicUsize,
    }

    impl SystemTray for RecordingTray {
        fn is_supported(&self) -> bool {
            true
        }

        fn start(&self, _action_tx: EventSender<TrayAction>) -> Result<(), PlatformError> {
            Ok(())
        }

        fn update_state(&self, state: &TrayState) {
            *self.last_state.lock().unwrap() = Some(state.clone());
        }

        fn shutdown(&self) {
            self.shutdown_calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }

    #[derive(Default)]
    struct RecordingHotkeys {
        last_bindings: Mutex<Option<HotkeyBindings>>,
        reject_updates: std::sync::atomic::AtomicBool,
        shutdown_calls: std::sync::atomic::AtomicUsize,
    }

    impl GlobalHotkeyService for RecordingHotkeys {
        fn is_supported(&self) -> bool {
            true
        }

        fn start(&self, _event_tx: EventSender<HotkeyEvent>) -> Result<(), PlatformError> {
            Ok(())
        }

        fn update_bindings(&self, bindings: &HotkeyBindings) -> Result<(), PlatformError> {
            if self
                .reject_updates
                .load(std::sync::atomic::Ordering::Relaxed)
            {
                return Err(PlatformError::Native("invalid hotkey".to_string()));
            }
            *self.last_bindings.lock().unwrap() = Some(bindings.clone());
            Ok(())
        }

        fn shutdown(&self) {
            self.shutdown_calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }

    #[test]
    fn platform_window_host_reflects_tray_support_and_forwards_state() {
        let fallback_host =
            PlatformWindowHost::new(Arc::new(NoopSystemTray), Arc::new(NoopHotkeyService));
        assert!(fallback_host.try_start_tray().is_none());
        assert_eq!(fallback_host.tray_support(), TraySupport::MinimizeFallback);

        let recording_tray = Arc::new(RecordingTray::default());
        let recording_hotkeys = Arc::new(RecordingHotkeys::default());
        let native_host = PlatformWindowHost::new(
            Arc::clone(&recording_tray) as Arc<dyn SystemTray>,
            Arc::clone(&recording_hotkeys) as Arc<dyn GlobalHotkeyService>,
        );
        // Before bridges start, even a native tray stays in safe minimize fallback.
        assert_eq!(native_host.tray_support(), TraySupport::MinimizeFallback);

        let _tray_rx = native_host
            .try_start_tray()
            .expect("recording tray starts cleanly");
        let _hotkey_rx = native_host
            .try_start_hotkeys()
            .expect("recording hotkeys start cleanly");
        assert_eq!(native_host.tray_support(), TraySupport::NativeTray);

        let state = TrayState {
            connected_server: Some("Lab Server".to_string()),
            in_voice: true,
            muted: true,
            deafened: false,
            ..TrayState::default()
        };
        native_host.sync_tray_state(&state);
        assert_eq!(*recording_tray.last_state.lock().unwrap(), Some(state));

        let bindings = HotkeyBindings {
            ptt: "V".to_string(),
            mute: "Ctrl+Shift+M".to_string(),
            deafen: "Ctrl+Shift+D".to_string(),
        };
        native_host.sync_hotkey_bindings(&bindings);
        assert_eq!(
            *recording_hotkeys.last_bindings.lock().unwrap(),
            Some(bindings)
        );
        recording_hotkeys
            .reject_updates
            .store(true, std::sync::atomic::Ordering::Relaxed);
        native_host.sync_hotkey_bindings(&HotkeyBindings::default());

        native_host.shutdown();
        assert_eq!(native_host.tray_support(), TraySupport::MinimizeFallback);
        assert_eq!(
            recording_tray
                .shutdown_calls
                .load(std::sync::atomic::Ordering::Relaxed),
            1
        );
        assert_eq!(
            recording_hotkeys
                .shutdown_calls
                .load(std::sync::atomic::Ordering::Relaxed),
            1
        );

        let now = Instant::now();
        let mut gate = HotkeyGate::Active;
        assert!(gate.allows(HotkeyEvent::PushToTalkPressed, now));
        gate.suspend();
        assert!(!gate.allows(HotkeyEvent::PushToTalkPressed, now));
        assert!(!gate.allows(HotkeyEvent::ToggleMute, now));
        assert!(gate.allows(HotkeyEvent::PushToTalkReleased, now));
        gate.resume(now);
        assert!(!gate.allows(
            HotkeyEvent::PushToTalkPressed,
            now + Duration::from_millis(20)
        ));
        assert!(gate.allows(
            HotkeyEvent::PushToTalkReleased,
            now + Duration::from_millis(20)
        ));
        assert!(gate.allows(
            HotkeyEvent::PushToTalkPressed,
            now + HOTKEY_RESUME_COOLDOWN + Duration::from_millis(1)
        ));
        assert_eq!(gate, HotkeyGate::Active);
    }

    #[test]
    fn resolve_window_size_uses_defaults_saved_values_and_display_clamping() {
        // Default dimensions when nothing is persisted.
        assert_eq!(
            resolve_window_size(None, Some(Size::new(px(1920.), px(1080.)))),
            (
                Size::new(px(DEFAULT_WINDOW_WIDTH), px(DEFAULT_WINDOW_HEIGHT)),
                false
            )
        );

        // Restores saved size and maximized state verbatim when within display bounds.
        let saved = WindowGeometry {
            width: 1680.0,
            height: 960.0,
            maximized: true,
        };
        assert_eq!(
            resolve_window_size(Some(saved), Some(Size::new(px(2560.), px(1440.)))),
            (Size::new(px(1680.), px(960.)), true)
        );

        // Caps a large saved window to fit a smaller monitor while staying above minimum size.
        let saved_4k = WindowGeometry {
            width: 2560.0,
            height: 1440.0,
            maximized: false,
        };
        assert_eq!(
            resolve_window_size(Some(saved_4k), Some(Size::new(px(1920.), px(1080.)))),
            (Size::new(px(1920.), px(1080.)), false)
        );

        // Falls back to minimum supported size when persisted bounds are undersized.
        let tiny = WindowGeometry {
            width: 800.0,
            height: 600.0,
            maximized: false,
        };
        assert_eq!(
            resolve_window_size(Some(tiny), Some(Size::new(px(1920.), px(1080.)))),
            (
                Size::new(px(MIN_WINDOW_WIDTH), px(MIN_WINDOW_HEIGHT)),
                false
            )
        );
    }

    #[test]
    fn capture_window_geometry_preserves_restore_size_and_ignores_hidden_or_transient_states() {
        let windowed_rect = Bounds::new(Default::default(), Size::new(px(1640.4), px(920.6)));
        let captured =
            capture_window_geometry_from_bounds(WindowBounds::Windowed(windowed_rect), true, None);
        assert_eq!(
            captured,
            Some(WindowGeometry {
                width: 1640.0,
                height: 921.0,
                maximized: false,
            })
        );

        // Maximizing retains the previously tracked windowed restore size.
        let screen_rect = Bounds::new(Default::default(), Size::new(px(2560.), px(1440.)));
        let maximized = capture_window_geometry_from_bounds(
            WindowBounds::Maximized(screen_rect),
            true,
            captured,
        );
        assert_eq!(
            maximized,
            Some(WindowGeometry {
                width: 1640.0,
                height: 921.0,
                maximized: true,
            })
        );

        // Minimized/hidden windows must not overwrite saved maximized or windowed geometry.
        assert_eq!(
            capture_window_geometry_from_bounds(
                WindowBounds::Windowed(windowed_rect),
                false,
                maximized
            ),
            None
        );

        // Tiny collapsed bounds emitted transiently during teardown are ignored.
        let collapsed = Bounds::new(Default::default(), Size::new(px(0.), px(0.)));
        assert_eq!(
            capture_window_geometry_from_bounds(WindowBounds::Windowed(collapsed), true, captured),
            None
        );

        // Fullscreen does not overwrite normal startup geometry.
        assert_eq!(
            capture_window_geometry_from_bounds(
                WindowBounds::Fullscreen(screen_rect),
                true,
                captured
            ),
            None
        );
    }
}
