//! Windows global keyboard shortcut service backed by `SetWindowsHookExW(WH_KEYBOARD_LL)`.
//!
//! Tracks key press and release transitions on a dedicated lightweight message thread so
//! Push-to-Talk emits accurate `PushToTalkPressed` / `PushToTalkReleased` edges alongside
//! global mute and deafen toggles even when ZephyrVox is unfocused or hidden in the tray.

use crate::PlatformError;
use crate::hotkeys::{GlobalHotkeyService, HotkeyBindings, HotkeyEvent};
use crate::windows::win32::{OwnedHook, current_hinstance};
use client_core::runtime::EventSender;
use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_BACK, VK_CAPITAL, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE,
    VK_F1, VK_HOME, VK_INSERT, VK_LCONTROL, VK_LEFT, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU,
    VK_NEXT, VK_NUMPAD0, VK_OEM_1, VK_OEM_2, VK_OEM_3, VK_OEM_4, VK_OEM_5, VK_OEM_6, VK_OEM_7,
    VK_OEM_COMMA, VK_OEM_MINUS, VK_OEM_PERIOD, VK_OEM_PLUS, VK_PAUSE, VK_PRIOR, VK_RCONTROL,
    VK_RETURN, VK_RIGHT, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SCROLL, VK_SHIFT, VK_SNAPSHOT, VK_SPACE,
    VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, KillTimer, LLKHF_UP,
    MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, SetTimer, SetWindowsHookExW,
    TranslateMessage, WH_KEYBOARD_LL, WM_APP, WM_QUIT, WM_TIMER,
};

const WM_APP_RELOAD_BINDINGS: u32 = WM_APP + 10;
const PTT_WATCHDOG_MS: u32 = 100;

const MOD_CTRL: u8 = 1 << 0;
const MOD_SHIFT: u8 = 1 << 1;
const MOD_ALT: u8 = 1 << 2;
const MOD_WIN: u8 = 1 << 3;

/// Parsed single key or modifier+key shortcut mapped to Win32 virtual-key codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HotkeySpec {
    modifiers: u8,
    vk: u16,
}

impl HotkeySpec {
    // Parses a human-readable shortcut expression such as `"V"`, `"Ctrl+Shift+M"`, or `"LCtrl"`.
    // Empty or whitespace-only expressions return `Ok(None)` (unbound).
    fn parse(expr: &str) -> Result<Option<Self>, PlatformError> {
        let trimmed = expr.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }

        let mut modifiers = 0_u8;
        let mut primary_vk: Option<u16> = None;
        let raw_tokens: Vec<&str> = trimmed.split('+').collect();

        // Allow a single standalone modifier alias such as `"LCtrl"` or `"Alt"` as a PTT trigger,
        // while rejecting incomplete multi-token expressions like `"Ctrl+"`.
        if raw_tokens.len() == 1
            && let Some(mod_vk) = parse_standalone_modifier_vk(raw_tokens[0].trim())
        {
            return Ok(Some(Self {
                modifiers: 0,
                vk: mod_vk,
            }));
        }

        for raw_token in raw_tokens {
            let token = raw_token.trim();
            if token.is_empty() {
                return Err(PlatformError::Native(format!(
                    "malformed hotkey expression '{expr}': empty segment"
                )));
            }
            if let Some(flag) = parse_modifier_flag(token) {
                modifiers |= flag;
                continue;
            }
            let vk = parse_primary_vk(token).ok_or_else(|| {
                PlatformError::Native(format!(
                    "unsupported key token '{token}' in hotkey expression '{expr}'"
                ))
            })?;
            if primary_vk.replace(vk).is_some() {
                return Err(PlatformError::Native(format!(
                    "multiple primary keys in hotkey expression '{expr}'"
                )));
            }
        }

        let Some(vk) = primary_vk else {
            return Err(PlatformError::Native(format!(
                "hotkey expression '{expr}' is missing a primary key"
            )));
        };

        Ok(Some(Self { modifiers, vk }))
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct CompiledBindings {
    ptt: Option<HotkeySpec>,
    mute: Option<HotkeySpec>,
    deafen: Option<HotkeySpec>,
}

impl CompiledBindings {
    fn compile(bindings: &HotkeyBindings) -> Result<Self, PlatformError> {
        Ok(Self {
            ptt: HotkeySpec::parse(&bindings.ptt)?,
            mute: HotkeySpec::parse(&bindings.mute)?,
            deafen: HotkeySpec::parse(&bindings.deafen)?,
        })
    }
}

// Pure-Rust edge-triggered key state tracker used by the `WH_KEYBOARD_LL` callback.
#[derive(Debug)]
struct HotkeyMatcher {
    bindings: CompiledBindings,
    pressed_vks: [bool; 256],
    ptt_active: bool,
}

impl HotkeyMatcher {
    fn new(bindings: CompiledBindings) -> Self {
        Self {
            bindings,
            pressed_vks: [false; 256],
            ptt_active: false,
        }
    }

    // Updates compiled bindings and releases PTT immediately if the held keys no longer match.
    fn set_bindings(&mut self, bindings: CompiledBindings) -> Option<HotkeyEvent> {
        self.bindings = bindings;
        if self.ptt_active && !self.is_ptt_satisfied() {
            self.ptt_active = false;
            return Some(HotkeyEvent::PushToTalkReleased);
        }
        None
    }

    // Reconciles cached key-down flags against actual OS physical key state so a missed
    // `WM_KEYUP` across elevated/UAC/secure-desktop windows can never strand PTT active.
    fn reconcile_physical_state(
        &mut self,
        mut is_physically_down: impl FnMut(u16) -> bool,
    ) -> Option<HotkeyEvent> {
        for (idx, pressed) in self.pressed_vks.iter_mut().enumerate() {
            if *pressed && !is_physically_down(idx as u16) {
                *pressed = false;
            }
        }
        if self.ptt_active && !self.is_ptt_satisfied() {
            self.ptt_active = false;
            return Some(HotkeyEvent::PushToTalkReleased);
        }
        None
    }

    // Processes one raw key press or release edge and emits any resulting `HotkeyEvent`s.
    fn handle_key(&mut self, vk: u16, is_down: bool) -> Vec<HotkeyEvent> {
        let mut events = Vec::new();
        let idx = usize::from(vk);
        if idx >= self.pressed_vks.len() {
            return events;
        }

        let was_down = self.pressed_vks[idx];
        // Ignore OS auto-repeat `KeyDown` notifications while the key stays held down.
        if is_down && was_down {
            return events;
        }
        self.pressed_vks[idx] = is_down;

        // Evaluate PTT press/release edges first (superset modifier match tolerates Shift/Ctrl held in games).
        let ptt_now = self.is_ptt_satisfied();
        if ptt_now && !self.ptt_active {
            self.ptt_active = true;
            events.push(HotkeyEvent::PushToTalkPressed);
        } else if !ptt_now && self.ptt_active {
            self.ptt_active = false;
            events.push(HotkeyEvent::PushToTalkReleased);
        }

        // Evaluate mute/deafen toggle shortcuts only on fresh key-down edges with exact modifiers.
        if is_down {
            if let Some(mute) = self.bindings.mute
                && self.matches_toggle_trigger(vk, mute)
            {
                events.push(HotkeyEvent::ToggleMute);
            }
            if let Some(deafen) = self.bindings.deafen
                && self.matches_toggle_trigger(vk, deafen)
            {
                events.push(HotkeyEvent::ToggleDeafen);
            }
        }

        events
    }

    fn is_vk_down(&self, vk: u16) -> bool {
        self.pressed_vks
            .get(usize::from(vk))
            .copied()
            .unwrap_or(false)
    }

    // Computes currently held modifier flags, optionally excluding the modifier group of `excluded_vk`
    // so standalone modifier triggers (`LCtrl`, `RAlt`) match without self-blocking.
    fn active_modifiers_excluding(&self, excluded_vk: u16) -> u8 {
        let mut mods = 0_u8;
        let skip = modifier_flag_for_vk(excluded_vk);

        if skip != MOD_CTRL
            && (self.is_vk_down(VK_LCONTROL.0)
                || self.is_vk_down(VK_RCONTROL.0)
                || self.is_vk_down(VK_CONTROL.0))
        {
            mods |= MOD_CTRL;
        }
        if skip != MOD_SHIFT
            && (self.is_vk_down(VK_LSHIFT.0)
                || self.is_vk_down(VK_RSHIFT.0)
                || self.is_vk_down(VK_SHIFT.0))
        {
            mods |= MOD_SHIFT;
        }
        if skip != MOD_ALT
            && (self.is_vk_down(VK_LMENU.0)
                || self.is_vk_down(VK_RMENU.0)
                || self.is_vk_down(VK_MENU.0))
        {
            mods |= MOD_ALT;
        }
        if skip != MOD_WIN && (self.is_vk_down(VK_LWIN.0) || self.is_vk_down(VK_RWIN.0)) {
            mods |= MOD_WIN;
        }
        mods
    }

    fn is_ptt_satisfied(&self) -> bool {
        let Some(spec) = self.bindings.ptt else {
            return false;
        };
        if !self.is_vk_down(spec.vk) {
            return false;
        }
        let held_mods = self.active_modifiers_excluding(spec.vk);
        (held_mods & spec.modifiers) == spec.modifiers
    }

    fn matches_toggle_trigger(&self, pressed_vk: u16, spec: HotkeySpec) -> bool {
        if !vk_matches(pressed_vk, spec.vk) {
            return false;
        }
        self.active_modifiers_excluding(spec.vk) == spec.modifiers
    }
}

#[derive(Debug)]
struct HotkeyShared {
    bindings: Mutex<CompiledBindings>,
    dirty: AtomicBool,
}

/// Windows [`GlobalHotkeyService`] using a dedicated `WH_KEYBOARD_LL` thread.
#[derive(Debug)]
pub struct WindowsGlobalHotkeyService {
    shared: Arc<HotkeyShared>,
    runtime: Mutex<Option<ActiveHookThread>>,
}

impl Default for WindowsGlobalHotkeyService {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowsGlobalHotkeyService {
    /// Creates an inactive [`WindowsGlobalHotkeyService`] pre-seeded with empty bindings.
    pub fn new() -> Self {
        Self {
            shared: Arc::new(HotkeyShared {
                bindings: Mutex::new(CompiledBindings::default()),
                dirty: AtomicBool::new(false),
            }),
            runtime: Mutex::new(None),
        }
    }
}

impl Drop for WindowsGlobalHotkeyService {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl GlobalHotkeyService for WindowsGlobalHotkeyService {
    fn is_supported(&self) -> bool {
        true
    }

    fn start(&self, event_tx: EventSender<HotkeyEvent>) -> Result<(), PlatformError> {
        self.shutdown();

        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<u32, PlatformError>>(1);
        let shared = Arc::clone(&self.shared);

        let join = thread::Builder::new()
            .name("zv-win-hotkey".to_string())
            .spawn(move || run_hotkey_thread(shared, event_tx, ready_tx))
            .map_err(|err| PlatformError::Native(format!("spawn hotkey thread: {err}")))?;

        match ready_rx.recv() {
            Ok(Ok(thread_id)) => {
                let mut guard = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
                *guard = Some(ActiveHookThread {
                    thread_id: AtomicU32::new(thread_id),
                    join: Mutex::new(Some(join)),
                });
                Ok(())
            }
            Ok(Err(err)) => {
                let _ = join.join();
                Err(err)
            }
            Err(_) => {
                let _ = join.join();
                Err(PlatformError::Native(
                    "Windows hotkey thread exited before hook installation".to_string(),
                ))
            }
        }
    }

    fn update_bindings(&self, bindings: &HotkeyBindings) -> Result<(), PlatformError> {
        let compiled = CompiledBindings::compile(bindings)?;
        {
            let mut guard = self
                .shared
                .bindings
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *guard = compiled;
        }
        self.shared.dirty.store(true, Ordering::Release);

        let guard = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(active) = guard.as_ref() {
            active.post_reload();
        }
        Ok(())
    }

    fn shutdown(&self) {
        let active = self
            .runtime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(active) = active {
            active.stop();
        }
    }
}

#[derive(Debug)]
struct ActiveHookThread {
    thread_id: AtomicU32,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl ActiveHookThread {
    fn post_reload(&self) {
        let tid = self.thread_id.load(Ordering::Acquire);
        if tid != 0 {
            // SAFETY: `tid` is a live Win32 thread with an initialized message queue.
            let _ =
                unsafe { PostThreadMessageW(tid, WM_APP_RELOAD_BINDINGS, WPARAM(0), LPARAM(0)) };
        }
    }

    fn stop(&self) {
        let tid = self.thread_id.swap(0, Ordering::AcqRel);
        if tid != 0 {
            // SAFETY: Posting `WM_QUIT` terminates the hook thread's `GetMessageW` loop cleanly.
            let _ = unsafe { PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0)) };
        }
        let handle = self.join.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(handle) = handle
            && handle.thread().id() != thread::current().id()
        {
            let _ = handle.join();
        }
    }
}

struct HookThreadState {
    shared: Arc<HotkeyShared>,
    matcher: HotkeyMatcher,
    event_tx: EventSender<HotkeyEvent>,
    ptt_watchdog_timer: usize,
}

impl HookThreadState {
    fn sync_watchdog_timer(&mut self) {
        if self.matcher.ptt_active && self.ptt_watchdog_timer == 0 {
            // SAFETY: Creates a thread-owned timer pumped by this thread's `GetMessageW` loop.
            self.ptt_watchdog_timer = unsafe { SetTimer(None, 0, PTT_WATCHDOG_MS, None) };
        } else if !self.matcher.ptt_active && self.ptt_watchdog_timer != 0 {
            // SAFETY: Stops the active thread timer previously created by `SetTimer`.
            let _ = unsafe { KillTimer(None, self.ptt_watchdog_timer) };
            self.ptt_watchdog_timer = 0;
        }
    }

    fn stop_watchdog_timer(&mut self) {
        if self.ptt_watchdog_timer != 0 {
            // SAFETY: Stops the active thread timer before tearing down the hook thread.
            let _ = unsafe { KillTimer(None, self.ptt_watchdog_timer) };
            self.ptt_watchdog_timer = 0;
        }
    }

    fn sync_bindings_if_dirty(&mut self) {
        if self.shared.dirty.swap(false, Ordering::AcqRel) {
            let compiled = *self
                .shared
                .bindings
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(release_event) = self.matcher.set_bindings(compiled) {
                let _ = self.event_tx.send(release_event);
            }
            self.sync_watchdog_timer();
        }
    }

    fn reconcile_ptt_watchdog(&mut self) {
        if let Some(release_event) = self.matcher.reconcile_physical_state(|vk| {
            // SAFETY: Queries instantaneous physical key state without mutating thread state;
            // the high bit (`< 0` in `i16`) indicates the key is physically pressed.
            unsafe { GetAsyncKeyState(i32::from(vk)) < 0 }
        }) {
            let _ = self.event_tx.send(release_event);
        }
        self.sync_watchdog_timer();
    }
}

thread_local! {
    static HOOK_THREAD_STATE: RefCell<Option<HookThreadState>> = const { RefCell::new(None) };
}

// Worker thread installing `WH_KEYBOARD_LL` and pumping messages until `WM_QUIT`.
fn run_hotkey_thread(
    shared: Arc<HotkeyShared>,
    event_tx: EventSender<HotkeyEvent>,
    ready_tx: mpsc::SyncSender<Result<u32, PlatformError>>,
) {
    // Force creation of the thread message queue before publishing `tid` to `PostThreadMessageW` callers.
    let mut msg = MSG::default();
    // SAFETY: `PM_NOREMOVE` initializes the thread message queue without consuming messages.
    let _ = unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE) };
    // SAFETY: Queries the Win32 ID of the current thread.
    let tid = unsafe { GetCurrentThreadId() };

    let hinstance = match current_hinstance() {
        Ok(inst) => inst,
        Err(err) => {
            let _ = ready_tx.send(Err(err));
            return;
        }
    };

    let initial_bindings = *shared.bindings.lock().unwrap_or_else(|e| e.into_inner());
    shared.dirty.store(false, Ordering::Release);
    HOOK_THREAD_STATE.with(|slot| {
        *slot.borrow_mut() = Some(HookThreadState {
            shared: Arc::clone(&shared),
            matcher: HotkeyMatcher::new(initial_bindings),
            event_tx,
            ptt_watchdog_timer: 0,
        });
    });

    // SAFETY: Installs a global low-level keyboard hook processed by this thread's message pump.
    let hook = match unsafe {
        SetWindowsHookExW(
            WH_KEYBOARD_LL,
            Some(ll_keyboard_hook_proc),
            Some(hinstance),
            0,
        )
    } {
        Ok(hhook) => OwnedHook(hhook),
        Err(err) => {
            HOOK_THREAD_STATE.with(|slot| {
                *slot.borrow_mut() = None;
            });
            let _ = ready_tx.send(Err(PlatformError::Native(format!(
                "SetWindowsHookExW(WH_KEYBOARD_LL): {err}"
            ))));
            return;
        }
    };

    let _ = ready_tx.send(Ok(tid));

    loop {
        // SAFETY: `&mut msg` is valid stack memory for `GetMessageW` on the hook thread.
        let status = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if status.0 <= 0 {
            break;
        }
        if msg.message == WM_APP_RELOAD_BINDINGS {
            HOOK_THREAD_STATE.with(|slot| {
                if let Some(state) = slot.borrow_mut().as_mut() {
                    state.sync_bindings_if_dirty();
                }
            });
            continue;
        }
        if msg.message == WM_TIMER {
            HOOK_THREAD_STATE.with(|slot| {
                if let Some(state) = slot.borrow_mut().as_mut() {
                    state.reconcile_ptt_watchdog();
                }
            });
            continue;
        }
        // SAFETY: Dispatches any standard window/hook messages received on this thread.
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    // Unhook before clearing thread-local state so no hook callback runs without state.
    drop(hook);
    HOOK_THREAD_STATE.with(|slot| {
        if let Some(state) = slot.borrow_mut().as_mut() {
            state.stop_watchdog_timer();
        }
        *slot.borrow_mut() = None;
    });
}

// Low-level Win32 keyboard hook callback; never blocks and always chains via `CallNextHookEx`.
unsafe extern "system" fn ll_keyboard_hook_proc(
    ncode: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if ncode == HC_ACTION as i32 && lparam.0 != 0 {
            // SAFETY: When `ncode == HC_ACTION`, Windows guarantees `lparam` points to `KBDLLHOOKSTRUCT`.
            let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
            let is_down = (kb.flags.0 & LLKHF_UP.0) == 0;
            let vk = kb.vkCode as u16;

            HOOK_THREAD_STATE.with(|slot| {
                if let Ok(mut borrowed) = slot.try_borrow_mut()
                    && let Some(state) = borrowed.as_mut()
                {
                    state.sync_bindings_if_dirty();
                    for event in state.matcher.handle_key(vk, is_down) {
                        let _ = state.event_tx.send(event);
                    }
                    state.sync_watchdog_timer();
                }
            });
        }
    }));

    // SAFETY: Forward all keyboard events untouched to downstream hooks and target applications.
    unsafe { CallNextHookEx(None, ncode, wparam, lparam) }
}

// Parses a modifier name into its bitmask flag.
fn parse_modifier_flag(token: &str) -> Option<u8> {
    match token.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => Some(MOD_CTRL),
        "shift" => Some(MOD_SHIFT),
        "alt" | "menu" => Some(MOD_ALT),
        "win" | "super" | "meta" | "cmd" => Some(MOD_WIN),
        _ => None,
    }
}

// Maps standalone modifier tokens (including left/right variants) to a primary virtual key for PTT.
fn parse_standalone_modifier_vk(token: &str) -> Option<u16> {
    match token.to_ascii_lowercase().as_str() {
        "lctrl" | "lcontrol" | "leftctrl" | "ctrl" | "control" => Some(VK_LCONTROL.0),
        "rctrl" | "rcontrol" | "rightctrl" => Some(VK_RCONTROL.0),
        "lshift" | "leftshift" | "shift" => Some(VK_LSHIFT.0),
        "rshift" | "rightshift" => Some(VK_RSHIFT.0),
        "lalt" | "lmenu" | "leftalt" | "alt" | "menu" => Some(VK_LMENU.0),
        "ralt" | "rmenu" | "rightalt" => Some(VK_RMENU.0),
        "lwin" | "leftwin" | "win" | "super" | "meta" => Some(VK_LWIN.0),
        "rwin" | "rightwin" => Some(VK_RWIN.0),
        _ => None,
    }
}

// Returns the modifier flag group associated with a modifier virtual-key code (or `0` for non-modifiers).
fn modifier_flag_for_vk(vk: u16) -> u8 {
    if vk == VK_LCONTROL.0 || vk == VK_RCONTROL.0 || vk == VK_CONTROL.0 {
        MOD_CTRL
    } else if vk == VK_LSHIFT.0 || vk == VK_RSHIFT.0 || vk == VK_SHIFT.0 {
        MOD_SHIFT
    } else if vk == VK_LMENU.0 || vk == VK_RMENU.0 || vk == VK_MENU.0 {
        MOD_ALT
    } else if vk == VK_LWIN.0 || vk == VK_RWIN.0 {
        MOD_WIN
    } else {
        0
    }
}

// Checks exact virtual-key equality, treating generic `VK_CONTROL`/`VK_SHIFT`/`VK_MENU` equivalently if needed.
fn vk_matches(pressed_vk: u16, expected_vk: u16) -> bool {
    if pressed_vk == expected_vk {
        return true;
    }
    match expected_vk {
        x if x == VK_CONTROL.0 => pressed_vk == VK_LCONTROL.0 || pressed_vk == VK_RCONTROL.0,
        x if x == VK_SHIFT.0 => pressed_vk == VK_LSHIFT.0 || pressed_vk == VK_RSHIFT.0,
        x if x == VK_MENU.0 => pressed_vk == VK_LMENU.0 || pressed_vk == VK_RMENU.0,
        _ => false,
    }
}

// Maps human-readable key names (`A-Z`, `0-9`, `F1-F24`, navigation, OEM symbols) to Win32 `VK_*`.
fn parse_primary_vk(token: &str) -> Option<u16> {
    if token.len() == 1 {
        let ch = token.chars().next()?;
        if ch.is_ascii_alphabetic() {
            return Some(ch.to_ascii_uppercase() as u16);
        }
        if ch.is_ascii_digit() {
            return Some(ch as u16);
        }
    }

    let lower = token.to_ascii_lowercase();
    if let Some(num_str) = lower.strip_prefix('f')
        && let Ok(num) = num_str.parse::<u16>()
        && (1..=24).contains(&num)
    {
        return Some(VK_F1.0 + (num - 1));
    }

    if let Some(num_str) = lower.strip_prefix("numpad")
        && let Ok(num) = num_str.parse::<u16>()
        && num <= 9
    {
        return Some(VK_NUMPAD0.0 + num);
    }

    match lower.as_str() {
        "space" | "spacebar" => Some(VK_SPACE.0),
        "tab" => Some(VK_TAB.0),
        "enter" | "return" => Some(VK_RETURN.0),
        "esc" | "escape" => Some(VK_ESCAPE.0),
        "back" | "backspace" => Some(VK_BACK.0),
        "capslock" | "caps" => Some(VK_CAPITAL.0),
        "insert" | "ins" => Some(VK_INSERT.0),
        "delete" | "del" => Some(VK_DELETE.0),
        "home" => Some(VK_HOME.0),
        "end" => Some(VK_END.0),
        "pageup" | "pgup" => Some(VK_PRIOR.0),
        "pagedown" | "pgdn" => Some(VK_NEXT.0),
        "up" | "arrowup" => Some(VK_UP.0),
        "down" | "arrowdown" => Some(VK_DOWN.0),
        "left" | "arrowleft" => Some(VK_LEFT.0),
        "right" | "arrowright" => Some(VK_RIGHT.0),
        "pause" => Some(VK_PAUSE.0),
        "scrolllock" => Some(VK_SCROLL.0),
        "printscreen" | "prtsc" => Some(VK_SNAPSHOT.0),
        "`" | "~" | "grave" | "backquote" | "tilde" => Some(VK_OEM_3.0),
        "-" | "minus" => Some(VK_OEM_MINUS.0),
        "=" | "equal" | "plus" => Some(VK_OEM_PLUS.0),
        "[" | "bracketleft" => Some(VK_OEM_4.0),
        "]" | "bracketright" => Some(VK_OEM_6.0),
        "\\" | "backslash" => Some(VK_OEM_5.0),
        ";" | "semicolon" => Some(VK_OEM_1.0),
        "'" | "quote" => Some(VK_OEM_7.0),
        "," | "comma" => Some(VK_OEM_COMMA.0),
        "." | "period" => Some(VK_OEM_PERIOD.0),
        "/" | "slash" => Some(VK_OEM_2.0),
        "lctrl" | "lcontrol" => Some(VK_LCONTROL.0),
        "rctrl" | "rcontrol" => Some(VK_RCONTROL.0),
        "lshift" => Some(VK_LSHIFT.0),
        "rshift" => Some(VK_RSHIFT.0),
        "lalt" | "lmenu" => Some(VK_LMENU.0),
        "ralt" | "rmenu" => Some(VK_RMENU.0),
        "lwin" => Some(VK_LWIN.0),
        "rwin" => Some(VK_RWIN.0),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use client_core::runtime::event_channel;

    #[test]
    fn hotkey_spec_parses_defaults_combos_modifiers_and_rejects_invalid() {
        assert_eq!(HotkeySpec::parse("").unwrap(), None);
        assert_eq!(HotkeySpec::parse("   ").unwrap(), None);
        assert_eq!(
            HotkeySpec::parse("V").unwrap(),
            Some(HotkeySpec {
                modifiers: 0,
                vk: b'V' as u16
            })
        );
        assert_eq!(
            HotkeySpec::parse("Ctrl+Shift+M").unwrap(),
            Some(HotkeySpec {
                modifiers: MOD_CTRL | MOD_SHIFT,
                vk: b'M' as u16
            })
        );
        assert_eq!(
            HotkeySpec::parse("alt + f12").unwrap(),
            Some(HotkeySpec {
                modifiers: MOD_ALT,
                vk: VK_F1.0 + 11
            })
        );
        assert_eq!(
            HotkeySpec::parse("LCtrl").unwrap(),
            Some(HotkeySpec {
                modifiers: 0,
                vk: VK_LCONTROL.0
            })
        );

        assert!(HotkeySpec::parse("Ctrl+").is_err());
        assert!(HotkeySpec::parse("Ctrl+Shift").is_err());
        assert!(HotkeySpec::parse("UnknownKey").is_err());
        assert!(HotkeySpec::parse("A+B").is_err());
    }

    #[test]
    fn matcher_handles_ptt_edges_repeat_suppression_and_combo_toggles() {
        let compiled = CompiledBindings::compile(&HotkeyBindings {
            ptt: "V".to_string(),
            mute: "Ctrl+Shift+M".to_string(),
            deafen: "Ctrl+Shift+D".to_string(),
        })
        .unwrap();
        let mut matcher = HotkeyMatcher::new(compiled);

        // Holding `Shift` (e.g. sprinting in a game) still allows `"V"` PTT press/release.
        assert!(matcher.handle_key(VK_LSHIFT.0, true).is_empty());
        assert_eq!(
            matcher.handle_key(b'V' as u16, true),
            vec![HotkeyEvent::PushToTalkPressed]
        );
        // Auto-repeat keydown while held must not re-emit `PushToTalkPressed`.
        assert!(matcher.handle_key(b'V' as u16, true).is_empty());
        assert_eq!(
            matcher.handle_key(b'V' as u16, false),
            vec![HotkeyEvent::PushToTalkReleased]
        );
        assert!(matcher.handle_key(VK_LSHIFT.0, false).is_empty());

        // Plain `M` without modifiers does not trigger `Ctrl+Shift+M`.
        assert!(matcher.handle_key(b'M' as u16, true).is_empty());
        assert!(matcher.handle_key(b'M' as u16, false).is_empty());

        // `Ctrl+Shift+M` triggers `ToggleMute` once across repeats.
        assert!(matcher.handle_key(VK_LCONTROL.0, true).is_empty());
        assert!(matcher.handle_key(VK_LSHIFT.0, true).is_empty());
        assert_eq!(
            matcher.handle_key(b'M' as u16, true),
            vec![HotkeyEvent::ToggleMute]
        );
        assert!(matcher.handle_key(b'M' as u16, true).is_empty());
        assert!(matcher.handle_key(b'M' as u16, false).is_empty());

        // Extra Alt modifier prevents matching `Ctrl+Shift+D`.
        assert!(matcher.handle_key(VK_LMENU.0, true).is_empty());
        assert!(matcher.handle_key(b'D' as u16, true).is_empty());
        assert!(matcher.handle_key(b'D' as u16, false).is_empty());
        assert!(matcher.handle_key(VK_LMENU.0, false).is_empty());

        // Releasing Alt restores exact `Ctrl+Shift+D` match.
        assert_eq!(
            matcher.handle_key(b'D' as u16, true),
            vec![HotkeyEvent::ToggleDeafen]
        );
    }

    #[test]
    fn matcher_releases_ptt_when_modifier_released_or_bindings_reloaded() {
        let compiled = CompiledBindings::compile(&HotkeyBindings {
            ptt: "Ctrl+V".to_string(),
            mute: String::new(),
            deafen: String::new(),
        })
        .unwrap();
        let mut matcher = HotkeyMatcher::new(compiled);

        assert!(matcher.handle_key(VK_LCONTROL.0, true).is_empty());
        assert_eq!(
            matcher.handle_key(b'V' as u16, true),
            vec![HotkeyEvent::PushToTalkPressed]
        );
        // Releasing `Ctrl` while `V` is still held releases PTT cleanly.
        assert_eq!(
            matcher.handle_key(VK_LCONTROL.0, false),
            vec![HotkeyEvent::PushToTalkReleased]
        );

        // Re-press `Ctrl` while `V` is down -> re-arms PTT, then rebinding clears it safely.
        assert_eq!(
            matcher.handle_key(VK_LCONTROL.0, true),
            vec![HotkeyEvent::PushToTalkPressed]
        );
        assert_eq!(
            matcher.set_bindings(CompiledBindings::default()),
            Some(HotkeyEvent::PushToTalkReleased)
        );
    }

    #[test]
    fn matcher_reconciles_missed_keyup_against_physical_key_state() {
        let compiled = CompiledBindings::compile(&HotkeyBindings {
            ptt: "V".to_string(),
            mute: String::new(),
            deafen: String::new(),
        })
        .unwrap();
        let mut matcher = HotkeyMatcher::new(compiled);

        assert_eq!(
            matcher.handle_key(b'V' as u16, true),
            vec![HotkeyEvent::PushToTalkPressed]
        );
        // While physically held, reconciliation keeps PTT active.
        assert_eq!(
            matcher.reconcile_physical_state(|vk| vk == b'V' as u16),
            None
        );
        // Once OS reports key is physically up (missed `WM_KEYUP` across UAC/elevated window),
        // reconciliation clears cached state and emits `PushToTalkReleased`.
        assert_eq!(
            matcher.reconcile_physical_state(|_| false),
            Some(HotkeyEvent::PushToTalkReleased)
        );
        // Subsequent fresh press works cleanly without a stuck repeat-suppression flag.
        assert_eq!(
            matcher.handle_key(b'V' as u16, true),
            vec![HotkeyEvent::PushToTalkPressed]
        );
    }

    #[test]
    fn windows_hotkey_service_installs_updates_and_shuts_down() {
        let service = WindowsGlobalHotkeyService::new();
        assert!(service.is_supported());

        let (tx, _rx) = event_channel();
        service.start(tx).expect("install WH_KEYBOARD_LL hook");
        service
            .update_bindings(&HotkeyBindings {
                ptt: "V".to_string(),
                mute: "Ctrl+Shift+M".to_string(),
                deafen: "Ctrl+Shift+D".to_string(),
            })
            .expect("apply valid hotkey bindings");
        assert!(
            service
                .update_bindings(&HotkeyBindings {
                    ptt: "Ctrl+".to_string(),
                    mute: "Ctrl+Shift+M".to_string(),
                    deafen: "Ctrl+Shift+D".to_string(),
                })
                .is_err()
        );
        service.shutdown();
        service.shutdown();
    }
}
