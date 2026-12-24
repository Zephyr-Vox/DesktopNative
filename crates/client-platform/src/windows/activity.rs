//! Windows foreground & pre-launched game (`WinEventHook` + UWP child PID + visible window scan +
//! ToolHelp fallback) and SMTC/CoreAudio music observation backend implementing [`ActivityDetector`].

use crate::PlatformError;
use crate::activity::{
    ActivityDetector, ActivitySignal, ActivitySnapshot, ForegroundGameObservation,
};
use crate::windows::game_catalog::GameCatalog;
use crate::windows::smtc::SmtcMonitor;
use crate::windows::win32::{
    MessageWindowThread, WindowMessageHandler, enumerate_visible_windows, is_process_alive,
    query_process_image_path, read_window_title, resolve_uwp_child_process, snapshot_process_names,
};
use client_core::runtime::EventSender;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    EVENT_SYSTEM_FOREGROUND, GetForegroundWindow, GetWindowThreadProcessId, KillTimer, SetTimer,
    WINEVENT_OUTOFCONTEXT, WM_APP, WM_TIMER, WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK,
    WTS_SESSION_UNLOCK,
};

const WM_APP_SAMPLE_FOREGROUND: u32 = WM_APP + 30;
const WM_APP_SYNC_PID_TIMER: u32 = WM_APP + 31;
const TIMER_WATCH_PIDS_ID: usize = 101;
const WATCH_PIDS_INTERVAL_MS: u32 = 2000;
const MAX_WATCHED_PIDS: usize = 16;

// Routed `HWND` for `SetWinEventHook(WINEVENT_OUTOFCONTEXT)` running on the same message thread.
thread_local! {
    static HOOK_TARGET_HWND: AtomicIsize = const { AtomicIsize::new(0) };
}

/// Windows native [`ActivityDetector`] combining `SetWinEventHook` + Steam/Epic/Xbox/PE game
/// matching, visible background game seeding, `WTS` lock-screen monitoring, and Windows
/// SMTC/CoreAudio music observation.
#[derive(Default)]
pub struct WindowsActivityDetector {
    state: Mutex<Option<ActiveDetectorState>>,
    shared: Arc<DetectorSharedState>,
}

#[derive(Default)]
struct DetectorSharedState {
    session_locked: AtomicBool,
    catalog: Mutex<Option<GameCatalog>>,
    watched_pids: Mutex<HashSet<u32>>,
}

struct ActiveDetectorState {
    window: MessageWindowThread,
    smtc: SmtcMonitor,
}

impl WindowsActivityDetector {
    /// Creates an inactive [`WindowsActivityDetector`].
    pub fn new() -> Self {
        Self::default()
    }
}

impl Drop for WindowsActivityDetector {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl ActivityDetector for WindowsActivityDetector {
    fn is_supported(&self) -> bool {
        true
    }

    fn start(&self, event_tx: EventSender<ActivitySignal>) -> Result<(), PlatformError> {
        self.shutdown();

        {
            let mut cat = self
                .shared
                .catalog
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if cat.is_none() {
                *cat = Some(GameCatalog::load_local());
            }
        }

        let shared_for_win = Arc::clone(&self.shared);
        let tx_for_win = event_tx.clone();
        let window =
            MessageWindowThread::spawn("zephyr-win-activity", "ActivityHost", move || {
                ActivityWindowHandler::new(tx_for_win, shared_for_win)
            })?;

        let tx_for_smtc = event_tx;
        let smtc = SmtcMonitor::start(move |media| {
            tx_for_smtc.send(ActivitySignal::MediaChanged(media));
        });

        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(ActiveDetectorState { window, smtc });
        Ok(())
    }

    fn snapshot(&self) -> ActivitySnapshot {
        let mut catalog_guard = self
            .shared
            .catalog
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let catalog = catalog_guard.get_or_insert_with(GameCatalog::load_local);
        let mut proc_names: Option<HashMap<u32, String>> = None;
        let foreground_game = sample_foreground_game(catalog, &mut proc_names);
        let background_games = sample_visible_background_games(catalog, &mut proc_names);
        drop(catalog_guard);

        let has_watched = {
            let mut watched = self
                .shared
                .watched_pids
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(fg) = &foreground_game {
                insert_watched_pid(&mut watched, fg.pid, Some(fg.pid));
            }
            for bg in &background_games {
                insert_watched_pid(
                    &mut watched,
                    bg.pid,
                    foreground_game.as_ref().map(|g| g.pid),
                );
            }
            !watched.is_empty()
        };

        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if has_watched && let Some(st) = guard.as_ref() {
            st.window
                .post_message(WM_APP_SYNC_PID_TIMER, WPARAM(0), LPARAM(0));
        }
        let media_listening = guard.as_ref().and_then(|st| {
            st.smtc.request_refresh();
            st.smtc.latest_snapshot()
        });

        ActivitySnapshot {
            foreground_game,
            background_games,
            media_listening,
            session_locked: self.shared.session_locked.load(Ordering::Acquire),
        }
    }

    fn shutdown(&self) {
        let existing = self.state.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(active) = existing {
            active.smtc.shutdown();
            active.window.shutdown();
        }
        self.shared
            .watched_pids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
}

struct ActivityWindowHandler {
    event_tx: EventSender<ActivitySignal>,
    shared: Arc<DetectorSharedState>,
    hwnd: Option<HWND>,
    pid_timer_armed: bool,
    foreground_hook: Option<HWINEVENTHOOK>,
    wts_registered: bool,
    last_foreground: Option<ForegroundGameObservation>,
    has_emitted_foreground: bool,
}

impl ActivityWindowHandler {
    fn new(event_tx: EventSender<ActivitySignal>, shared: Arc<DetectorSharedState>) -> Self {
        Self {
            event_tx,
            shared,
            hwnd: None,
            pid_timer_armed: false,
            foreground_hook: None,
            wts_registered: false,
            last_foreground: None,
            has_emitted_foreground: false,
        }
    }

    // Arms the 2-second PID liveness timer only while at least one game PID is being tracked,
    // eliminating idle timer wakeups when no game is running.
    fn sync_pid_timer(&mut self) {
        let Some(hwnd) = self.hwnd else {
            return;
        };
        let has_watched = !self
            .shared
            .watched_pids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty();
        if has_watched && !self.pid_timer_armed {
            // SAFETY: `hwnd` is owned by this thread; lightweight liveness check over <=16 PIDs.
            let _ = unsafe {
                SetTimer(
                    Some(hwnd),
                    TIMER_WATCH_PIDS_ID,
                    WATCH_PIDS_INTERVAL_MS,
                    None,
                )
            };
            self.pid_timer_armed = true;
        } else if !has_watched && self.pid_timer_armed {
            // SAFETY: `hwnd` is owned by this thread and `TIMER_WATCH_PIDS_ID` is currently armed.
            let _ = unsafe { KillTimer(Some(hwnd), TIMER_WATCH_PIDS_ID) };
            self.pid_timer_armed = false;
        }
    }

    fn sample_and_emit_foreground(&mut self) {
        let mut proc_names: Option<HashMap<u32, String>> = None;
        let obs = {
            let mut cat_guard = self
                .shared
                .catalog
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let catalog = cat_guard.get_or_insert_with(GameCatalog::load_local);
            sample_foreground_game(catalog, &mut proc_names)
        };

        if let Some(ref game) = obs {
            let mut watched = self
                .shared
                .watched_pids
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            insert_watched_pid(
                &mut watched,
                game.pid,
                self.last_foreground.as_ref().map(|g| g.pid),
            );
            drop(watched);
            self.sync_pid_timer();
        }

        if !self.has_emitted_foreground || obs != self.last_foreground {
            self.has_emitted_foreground = true;
            self.last_foreground = obs.clone();
            self.event_tx.send(ActivitySignal::ForegroundChanged(obs));
        }
    }

    fn seed_initial_background_watches(&mut self) {
        let mut proc_names: Option<HashMap<u32, String>> = None;
        let games = {
            let mut cat_guard = self
                .shared
                .catalog
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let catalog = cat_guard.get_or_insert_with(GameCatalog::load_local);
            sample_visible_background_games(catalog, &mut proc_names)
        };
        let mut watched = self
            .shared
            .watched_pids
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for g in games {
            insert_watched_pid(
                &mut watched,
                g.pid,
                self.last_foreground.as_ref().map(|f| f.pid),
            );
        }
        drop(watched);
        self.sync_pid_timer();
    }

    fn prune_exited_watched_pids(&mut self) {
        let current_pids: Vec<u32> = {
            let watched = self
                .shared
                .watched_pids
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            watched.iter().copied().collect()
        };
        if current_pids.is_empty() {
            self.sync_pid_timer();
            return;
        }
        let mut exited = Vec::new();
        for pid in current_pids {
            if !is_process_alive(pid) {
                exited.push(pid);
            }
        }
        if !exited.is_empty() {
            let mut watched = self
                .shared
                .watched_pids
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for pid in exited {
                watched.remove(&pid);
                if self.last_foreground.as_ref().is_some_and(|g| g.pid == pid) {
                    self.last_foreground = None;
                }
                self.event_tx
                    .send(ActivitySignal::GameProcessExited { pid });
            }
            drop(watched);
            self.sync_pid_timer();
        }
    }
}

impl WindowMessageHandler for ActivityWindowHandler {
    fn on_created(&mut self, hwnd: HWND) -> Result<(), PlatformError> {
        self.hwnd = Some(hwnd);
        HOOK_TARGET_HWND.with(|slot| slot.store(hwnd.0 as isize, Ordering::Release));

        // SAFETY: `WINEVENT_OUTOFCONTEXT` delivers events to `win_event_proc` on this exact message thread.
        let hook = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(win_event_proc),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        if !hook.is_invalid() {
            self.foreground_hook = Some(hook);
        }

        // SAFETY: `hwnd` is an active top-level window owned by this thread.
        self.wts_registered =
            unsafe { WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) }.is_ok();

        self.seed_initial_background_watches();
        self.sample_and_emit_foreground();
        Ok(())
    }

    fn on_message(
        &mut self,
        _hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        _lparam: LPARAM,
    ) -> Option<LRESULT> {
        match msg {
            WM_APP_SAMPLE_FOREGROUND => {
                self.sample_and_emit_foreground();
                Some(LRESULT(0))
            }
            WM_APP_SYNC_PID_TIMER => {
                self.sync_pid_timer();
                Some(LRESULT(0))
            }
            WM_TIMER if wparam.0 == TIMER_WATCH_PIDS_ID => {
                self.prune_exited_watched_pids();
                Some(LRESULT(0))
            }
            WM_WTSSESSION_CHANGE => {
                let code = wparam.0 as u32;
                if code == WTS_SESSION_LOCK {
                    self.shared.session_locked.store(true, Ordering::Release);
                    self.event_tx.send(ActivitySignal::SessionLockChanged(true));
                } else if code == WTS_SESSION_UNLOCK {
                    self.shared.session_locked.store(false, Ordering::Release);
                    self.event_tx
                        .send(ActivitySignal::SessionLockChanged(false));
                    self.sample_and_emit_foreground();
                }
                Some(LRESULT(0))
            }
            _ => None,
        }
    }

    fn on_destroy(&mut self, hwnd: HWND) {
        if self.pid_timer_armed {
            // SAFETY: `hwnd` belongs to this thread and `TIMER_WATCH_PIDS_ID` was armed on it.
            let _ = unsafe { KillTimer(Some(hwnd), TIMER_WATCH_PIDS_ID) };
            self.pid_timer_armed = false;
        }
        self.hwnd = None;
        if self.wts_registered {
            // SAFETY: Matches successful `WTSRegisterSessionNotification`.
            let _ = unsafe { WTSUnRegisterSessionNotification(hwnd) };
            self.wts_registered = false;
        }
        if let Some(hook) = self.foreground_hook.take() {
            // SAFETY: Matches `SetWinEventHook` installed on this thread.
            let _ = unsafe { UnhookWinEvent(hook) };
        }
        HOOK_TARGET_HWND.with(|slot| slot.store(0, Ordering::Release));
    }
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    _hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _id_event_thread: u32,
    _dwms_event_time: u32,
) {
    HOOK_TARGET_HWND.with(|slot| {
        let raw = slot.load(Ordering::Acquire);
        if raw != 0 {
            let target = HWND(raw as *mut c_void);
            // SAFETY: `target` is valid until `on_destroy` clears `HOOK_TARGET_HWND` on this same thread.
            let _ = unsafe {
                windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    Some(target),
                    WM_APP_SAMPLE_FOREGROUND,
                    WPARAM(0),
                    LPARAM(0),
                )
            };
        }
    });
}

fn insert_watched_pid(watched: &mut HashSet<u32>, pid: u32, keep_pid: Option<u32>) {
    if watched.len() >= MAX_WATCHED_PIDS
        && !watched.contains(&pid)
        && let Some(&evict) = watched.iter().find(|&&p| Some(p) != keep_pid)
    {
        watched.remove(&evict);
    }
    watched.insert(pid);
}

fn classify_window_target(
    catalog: &mut GameCatalog,
    proc_names: &mut Option<HashMap<u32, String>>,
    hwnd: HWND,
    pid: u32,
    title: &str,
) -> Option<ForegroundGameObservation> {
    if pid == 0 || pid == std::process::id() {
        return None;
    }

    if let Some(mut exe_path) = query_process_image_path(pid) {
        let mut effective_pid = pid;
        if exe_path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("ApplicationFrameHost.exe"))
            && let Some((child_pid, child_path)) = resolve_uwp_child_process(hwnd, pid)
        {
            effective_pid = child_pid;
            exe_path = child_path;
        }
        if effective_pid == std::process::id() {
            return None;
        }
        return catalog.classify(effective_pid, &exe_path, title);
    }

    // Fallback when `OpenProcess` is blocked by elevated privileges or anti-cheat drivers.
    proc_names
        .get_or_insert_with(snapshot_process_names)
        .get(&pid)
        .and_then(|exe_name| catalog.classify_exe_name(pid, exe_name, title))
}

fn sample_foreground_game(
    catalog: &mut GameCatalog,
    proc_names: &mut Option<HashMap<u32, String>>,
) -> Option<ForegroundGameObservation> {
    // SAFETY: `GetForegroundWindow` returns either null or the desktop's foreground `HWND`.
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_invalid() {
        return None;
    }

    let mut pid: u32 = 0;
    // SAFETY: Valid `HWND` with mutable out PID pointer.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    let title = read_window_title(hwnd);
    classify_window_target(catalog, proc_names, hwnd, pid, &title)
}

fn sample_visible_background_games(
    catalog: &mut GameCatalog,
    proc_names: &mut Option<HashMap<u32, String>>,
) -> Vec<ForegroundGameObservation> {
    let mut seen_pids = HashSet::new();
    let mut games = Vec::new();

    for win in enumerate_visible_windows() {
        if let Some(game) =
            classify_window_target(catalog, proc_names, win.hwnd, win.pid, &win.title)
            && seen_pids.insert(game.pid)
        {
            games.push(game);
        }
    }
    games
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_process_is_reported_alive_by_snapshot_and_handle() {
        let me = std::process::id();
        assert!(is_process_alive(me));
        assert!(snapshot_process_names().contains_key(&me));
    }

    #[test]
    fn windows_activity_detector_lifecycle_and_snapshot_do_not_panic() {
        let detector = WindowsActivityDetector::new();
        assert!(detector.is_supported());
        let snap = detector.snapshot();
        assert!(!snap.session_locked);
        detector.shutdown();
    }
}
