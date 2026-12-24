//! Windows desktop audio capture capability detection, window enumeration, and live watching.
//!
//! Combines filtered Win32 top-level windows (`EnumWindows` + `DWMWA_CLOAKED` + UWP
//! `ApplicationFrameHost.exe` child resolution) with CoreAudio active render sessions
//! (`IAudioSessionManager2`) so both visible windows and tray-minimized media players appear
//! reliably with stable `"winproc:<pid>"` target identifiers, while `SetWinEventHook` + a `2s`
//! CoreAudio reconcile drive low-overhead updates.

use crate::PlatformError;
use crate::desktop_capture::{DesktopCaptureCapabilities, DesktopCaptureEnumerator};
use crate::windows::win32::{
    OwnedWinEventHook, ProcessEntry, enumerate_app_windows, query_process_basename,
    resolve_uwp_child_process, snapshot_process_map,
};
use client_core::model::DesktopAudioSourceEntry;
use client_core::runtime::EventSender;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, RPC_E_CHANGED_MODE, S_OK, WPARAM};
use windows::Win32::Media::Audio::{
    AudioSessionStateActive, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator,
    MMDeviceEnumerator, eMultimedia, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
use windows::Win32::UI::WindowsAndMessaging::{
    CHILDID_SELF, DispatchMessageW, EVENT_OBJECT_CREATE, EVENT_OBJECT_HIDE,
    EVENT_OBJECT_NAMECHANGE, GetMessageW, MSG, OBJID_WINDOW, PM_NOREMOVE, PeekMessageW,
    PostThreadMessageW, TranslateMessage, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_QUIT,
};
use windows::core::Interface;

/// Windows 10 build 20348+ is required for `PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE`.
const MIN_PROCESS_LOOPBACK_BUILD: u32 = 20_348;

/// Coalesces rapid window create/destroy/title-change bursts into one enumeration pass.
const WINDOW_EVENT_DEBOUNCE: Duration = Duration::from_millis(350);

/// Periodic reconcile interval picking up tray-only CoreAudio session start/stop transitions.
const COREAUDIO_RECONCILE_INTERVAL: Duration = Duration::from_secs(4);

/// Maximum parent-chain hops when attributing headless audio child processes to visible windows.
const MAX_PARENT_CHAIN_HOPS: usize = 6;

// Windows system shells, IME hosts, and GPU/game overlays excluded from desktop audio capture.
const EXCLUDED_PROCESS_NAMES: &[&str] = &[
    "applicationframehost.exe",
    "csrss.exe",
    "ctfmon.exe",
    "dwm.exe",
    "explorer.exe",
    "gamebar.exe",
    "gamebarftserver.exe",
    "lockapp.exe",
    "msiafterburner.exe",
    "nvcontainer.exe",
    "nvidia overlay.exe",
    "nvidia share.exe",
    "phoneexperiencehost.exe",
    "rtss.exe",
    "searchapp.exe",
    "searchhost.exe",
    "searchui.exe",
    "shellexperiencehost.exe",
    "startmenuexperiencehost.exe",
    "systemsettings.exe",
    "taskmgr.exe",
    "textinputhost.exe",
    "wallpaper32.exe",
    "wallpaper64.exe",
    "widgets.exe",
    "widgetservice.exe",
    "winlogon.exe",
];

/// Windows [`DesktopCaptureEnumerator`] discovering running applications and watching window churn.
#[derive(Debug, Default)]
pub struct WindowsDesktopCaptureEnumerator {
    watcher: Mutex<Option<ActiveCaptureWatcher>>,
}

impl WindowsDesktopCaptureEnumerator {
    /// Creates an inactive [`WindowsDesktopCaptureEnumerator`].
    pub fn new() -> Self {
        Self::default()
    }
}

impl Drop for WindowsDesktopCaptureEnumerator {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl DesktopCaptureEnumerator for WindowsDesktopCaptureEnumerator {
    fn capabilities(&self) -> DesktopCaptureCapabilities {
        DesktopCaptureCapabilities {
            system_loopback: true,
            per_app_loopback: supports_wasapi_process_loopback(),
        }
    }

    fn primary_sources(&self) -> Vec<DesktopAudioSourceEntry> {
        vec![DesktopAudioSourceEntry::system_loopback()]
    }

    fn list_running_windows(&self) -> Result<Vec<DesktopAudioSourceEntry>, PlatformError> {
        if !supports_wasapi_process_loopback() {
            return Ok(Vec::new());
        }
        let _com = ComMtaGuard::try_enter();
        // SAFETY: `ComMtaGuard` initialized COM on this thread before creating `MMDeviceEnumerator`.
        let enumerator = unsafe {
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
        }
        .ok();
        Ok(collect_running_audio_windows(enumerator.as_ref()))
    }

    fn start_watcher(
        &self,
        changes_tx: EventSender<Vec<DesktopAudioSourceEntry>>,
    ) -> Result<(), PlatformError> {
        self.shutdown();
        if !supports_wasapi_process_loopback() {
            return Ok(());
        }
        let active = ActiveCaptureWatcher::start(changes_tx)?;
        let mut guard = self.watcher.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(active);
        Ok(())
    }

    fn shutdown(&self) {
        let existing = self
            .watcher
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(mut watcher) = existing {
            watcher.stop();
        }
    }
}

// Checks actual kernel build via `ntdll::RtlGetVersion` (unaffected by manifest compatibility shims).
fn supports_wasapi_process_loopback() -> bool {
    #[repr(C)]
    struct RtlOsVersionInfoW {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform: u32,
        service_pack: [u16; 128],
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn RtlGetVersion(version: *mut RtlOsVersionInfoW) -> i32;
    }

    let mut version = RtlOsVersionInfoW {
        size: size_of::<RtlOsVersionInfoW>() as u32,
        major: 0,
        minor: 0,
        build: 0,
        platform: 0,
        service_pack: [0; 128],
    };
    // SAFETY: `version.size` matches `RtlOsVersionInfoW`.
    let status = unsafe { RtlGetVersion(&mut version) };
    status == 0
        && (version.major > 10
            || (version.major == 10 && version.build >= MIN_PROCESS_LOOPBACK_BUILD))
}

// Initializes COM MTA on the calling thread when available without altering existing STA threads.
struct ComMtaGuard(bool);

impl ComMtaGuard {
    fn try_enter() -> Self {
        // SAFETY: Initializes COM apartment for CoreAudio session queries; `RPC_E_CHANGED_MODE`
        // keeps caller's existing apartment intact.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self(hr.is_ok() && hr != RPC_E_CHANGED_MODE)
    }
}

impl Drop for ComMtaGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Balances a successful `CoInitializeEx` call on this thread.
            unsafe { CoUninitialize() };
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RawVisibleWindow {
    pub pid: u32,
    pub title: String,
    pub exe_name: String,
}

fn collect_running_audio_windows(
    enumerator: Option<&IMMDeviceEnumerator>,
) -> Vec<DesktopAudioSourceEntry> {
    let self_pid = std::process::id();
    let process_map = snapshot_process_map();
    let raw_windows = enumerate_app_windows();

    let mut visible_windows = Vec::with_capacity(raw_windows.len());
    for win in raw_windows {
        let mut resolved_pid = win.pid;
        let mut exe_name = process_map
            .get(&resolved_pid)
            .map(|p| p.exe_name.clone())
            .or_else(|| query_process_basename(resolved_pid))
            .unwrap_or_default();

        if exe_name == "applicationframehost.exe" {
            if let Some((child_pid, child_path)) = resolve_uwp_child_process(win.hwnd, win.pid) {
                let Some(child_exe) = child_path
                    .file_name()
                    .map(|name| name.to_string_lossy().to_ascii_lowercase())
                    .filter(|name| !name.is_empty())
                else {
                    continue;
                };
                resolved_pid = child_pid;
                exe_name = child_exe;
            } else {
                continue;
            }
        }

        visible_windows.push(RawVisibleWindow {
            pid: resolved_pid,
            title: win.title,
            exe_name,
        });
    }

    let active_audio_pids = read_active_render_audio_pids(self_pid, enumerator);
    build_running_audio_windows(self_pid, visible_windows, &active_audio_pids, &process_map)
}

fn read_active_render_audio_pids(
    self_pid: u32,
    enumerator: Option<&IMMDeviceEnumerator>,
) -> HashSet<u32> {
    let mut pids = HashSet::new();
    let Some(enumerator) = enumerator else {
        return pids;
    };
    // SAFETY: Queries default multimedia render device on the caller's COM apartment.
    let Ok(device) = (unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) }) else {
        return pids;
    };
    // SAFETY: Activates `IAudioSessionManager2` on default render endpoint.
    let Ok(mgr) = (unsafe { device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) }) else {
        return pids;
    };
    // SAFETY: Enumerates audio sessions.
    let Ok(sessions) = (unsafe { mgr.GetSessionEnumerator() }) else {
        return pids;
    };
    // SAFETY: Reads total session count.
    let Ok(count) = (unsafe { sessions.GetCount() }) else {
        return pids;
    };

    for idx in 0..count {
        // SAFETY: `idx < count`.
        let Ok(ctrl) = (unsafe { sessions.GetSession(idx) }) else {
            continue;
        };
        let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else {
            continue;
        };
        // SAFETY: Exclude Windows system sounds session and inactive streams.
        if unsafe { ctrl2.IsSystemSoundsSession() } == S_OK {
            continue;
        }
        // SAFETY: Queries session playback state (`AudioSessionStateActive` == playing).
        if unsafe { ctrl.GetState() } != Ok(AudioSessionStateActive) {
            continue;
        }
        // SAFETY: Queries owning OS process ID.
        if let Ok(pid) = unsafe { ctrl2.GetProcessId() }
            && pid != 0
            && pid != self_pid
        {
            pids.insert(pid);
        }
    }

    pids
}

pub(crate) fn is_excluded_capture_process(exe_name: &str) -> bool {
    let lower = exe_name.trim().to_ascii_lowercase();
    lower.is_empty() || EXCLUDED_PROCESS_NAMES.contains(&lower.as_str())
}

fn pretty_process_display_name(exe_name: &str) -> String {
    let stem = exe_name.strip_suffix(".exe").unwrap_or(exe_name).trim();
    if stem.is_empty() {
        return exe_name.to_string();
    }
    let mut chars = stem.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => stem.to_string(),
    }
}

#[derive(Debug, Clone)]
struct CandidateEntry {
    pid: u32,
    title: String,
    process_name: String,
    has_active_audio: bool,
}

/// Normalizes visible desktop windows and CoreAudio active sessions into deduplicated,
/// deterministically ordered [`DesktopAudioSourceEntry`] entries.
pub(crate) fn build_running_audio_windows(
    self_pid: u32,
    visible_windows: Vec<RawVisibleWindow>,
    active_audio_pids: &HashSet<u32>,
    process_map: &HashMap<u32, ProcessEntry>,
) -> Vec<DesktopAudioSourceEntry> {
    let mut by_pid: HashMap<u32, CandidateEntry> = HashMap::new();
    let mut pid_by_exe: HashMap<String, Vec<u32>> = HashMap::new();

    for win in visible_windows {
        if win.pid == 0 || win.pid == self_pid {
            continue;
        }
        let exe_norm = win.exe_name.trim().to_ascii_lowercase();
        let title = win.title.trim();
        if title.is_empty() || is_excluded_capture_process(&exe_norm) {
            continue;
        }
        // Ignore own executable name even across helper/launcher PIDs if any.
        if let Some(self_exe) = process_map.get(&self_pid).map(|p| p.exe_name.as_str())
            && exe_norm == self_exe
        {
            continue;
        }

        if let Some(existing) = by_pid.get_mut(&win.pid) {
            if title.chars().count() > existing.title.chars().count() {
                existing.title = title.to_owned();
            }
        } else {
            pid_by_exe
                .entry(exe_norm.clone())
                .or_default()
                .push(win.pid);
            by_pid.insert(
                win.pid,
                CandidateEntry {
                    pid: win.pid,
                    title: title.to_owned(),
                    process_name: exe_norm,
                    has_active_audio: false,
                },
            );
        }
    }

    // Merge active CoreAudio sessions: attach audio flag onto matching visible ancestor/sibling
    // windows first, otherwise expose tray-minimized active audio processes cleanly.
    let mut tray_audio_seen_exe: HashSet<String> = HashSet::new();
    let mut sorted_audio_pids: Vec<u32> = active_audio_pids.iter().copied().collect();
    sorted_audio_pids.sort_unstable();

    for audio_pid in sorted_audio_pids {
        if audio_pid == 0 || audio_pid == self_pid {
            continue;
        }
        let Some(audio_exe) = process_map
            .get(&audio_pid)
            .map(|p| p.exe_name.clone())
            .or_else(|| query_process_basename(audio_pid))
        else {
            continue;
        };
        if is_excluded_capture_process(&audio_exe) {
            continue;
        }
        if let Some(self_exe) = process_map.get(&self_pid).map(|p| p.exe_name.as_str())
            && audio_exe == self_exe
        {
            continue;
        }

        if let Some(entry) = by_pid.get_mut(&audio_pid) {
            entry.has_active_audio = true;
            continue;
        }

        // Walk up parent chain to roll Chrome/Edge/Electron audio subprocesses onto their main window.
        let mut target_visible_pid = None;
        let mut cursor = audio_pid;
        for _ in 0..MAX_PARENT_CHAIN_HOPS {
            let Some(parent_pid) = process_map.get(&cursor).map(|p| p.parent_pid) else {
                break;
            };
            if parent_pid == 0 || parent_pid == cursor {
                break;
            }
            if let Some(parent_entry) = by_pid.get(&parent_pid)
                && parent_entry.process_name == audio_exe
            {
                target_visible_pid = Some(parent_pid);
                break;
            }
            cursor = parent_pid;
        }

        if let Some(parent_pid) = target_visible_pid {
            if let Some(entry) = by_pid.get_mut(&parent_pid) {
                entry.has_active_audio = true;
            }
            continue;
        }

        // Fallback: if another visible window of the exact same executable exists (detached
        // utility subprocess whose launcher parent exited), attach audio state there.
        if let Some(first_pid) = pid_by_exe
            .get(&audio_exe)
            .and_then(|pids| pids.first().copied())
            && let Some(entry) = by_pid.get_mut(&first_pid)
        {
            entry.has_active_audio = true;
            continue;
        }

        // Tray-minimized audio player with zero visible windows: surface one clean process entry.
        if tray_audio_seen_exe.insert(audio_exe.clone()) {
            by_pid.insert(
                audio_pid,
                CandidateEntry {
                    pid: audio_pid,
                    title: pretty_process_display_name(&audio_exe),
                    process_name: audio_exe,
                    has_active_audio: true,
                },
            );
        }
    }

    let mut entries: Vec<DesktopAudioSourceEntry> = by_pid
        .into_values()
        .map(|item| {
            DesktopAudioSourceEntry::application_window(
                format!("winproc:{}", item.pid),
                item.title,
                item.process_name,
                item.has_active_audio,
            )
        })
        .collect();

    entries.sort_by(|a, b| {
        b.has_active_audio
            .cmp(&a.has_active_audio)
            .then_with(|| a.raw_name.to_lowercase().cmp(&b.raw_name.to_lowercase()))
            .then_with(|| a.process_name.cmp(&b.process_name))
            .then_with(|| a.id.cmp(&b.id))
    });
    entries
}

#[derive(Debug, Default)]
struct WatcherWakeState {
    dirty: bool,
    deadline: Option<Instant>,
    shutdown: bool,
}

#[derive(Debug)]
struct WatcherShared {
    state: Mutex<WatcherWakeState>,
    cvar: Condvar,
}

impl WatcherShared {
    fn new() -> Self {
        Self {
            state: Mutex::new(WatcherWakeState::default()),
            cvar: Condvar::new(),
        }
    }

    fn mark_dirty(&self, now: Instant) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.shutdown {
            st.dirty = true;
            st.deadline = Some(now + WINDOW_EVENT_DEBOUNCE);
            self.cvar.notify_one();
        }
    }

    fn request_shutdown(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.shutdown = true;
        st.dirty = false;
        st.deadline = None;
        self.cvar.notify_all();
    }
}

thread_local! {
    static HOOK_WATCHER_WAKE: RefCell<Option<Arc<WatcherShared>>> = const { RefCell::new(None) };
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _id_event_thread: u32,
    _event_time: u32,
) {
    if id_object != OBJID_WINDOW.0 || id_child != CHILDID_SELF as i32 || hwnd.is_invalid() {
        return;
    }
    HOOK_WATCHER_WAKE.with(|slot| {
        if let Some(wake) = slot.borrow().as_ref() {
            wake.mark_dirty(Instant::now());
        }
    });
}

#[derive(Debug)]
struct ActiveCaptureWatcher {
    wake: Arc<WatcherShared>,
    hook_thread_id: AtomicU32,
    worker: Option<JoinHandle<()>>,
    hook_thread: Option<JoinHandle<()>>,
}

impl ActiveCaptureWatcher {
    fn start(changes_tx: EventSender<Vec<DesktopAudioSourceEntry>>) -> Result<Self, PlatformError> {
        let wake = Arc::new(WatcherShared::new());
        let worker_wake = Arc::clone(&wake);
        let worker = thread::Builder::new()
            .name("zv-win-cap-worker".to_string())
            .spawn(move || run_capture_reconcile_worker(worker_wake, changes_tx))
            .map_err(|err| PlatformError::Native(format!("spawn desktop capture worker: {err}")))?;

        let hook_wake = Arc::clone(&wake);
        let (hook_ready_tx, hook_ready_rx) = mpsc::sync_channel::<u32>(1);
        let hook_thread = match thread::Builder::new()
            .name("zv-win-cap-hook".to_string())
            .spawn(move || run_window_event_hook_thread(hook_wake, hook_ready_tx))
        {
            Ok(thread) => thread,
            Err(err) => {
                wake.request_shutdown();
                let _ = worker.join();
                return Err(PlatformError::Native(format!(
                    "spawn desktop capture hook thread: {err}"
                )));
            }
        };

        let hook_tid = hook_ready_rx.recv().unwrap_or(0);
        Ok(Self {
            wake,
            hook_thread_id: AtomicU32::new(hook_tid),
            worker: Some(worker),
            hook_thread: Some(hook_thread),
        })
    }

    fn stop(&mut self) {
        self.wake.request_shutdown();

        let tid = self.hook_thread_id.swap(0, Ordering::AcqRel);
        if tid != 0 {
            // SAFETY: Posts `WM_QUIT` to terminate the hook thread's `GetMessageW` loop.
            let _ = unsafe { PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0)) };
        }
        if let Some(hook_thread) = self.hook_thread.take()
            && hook_thread.thread().id() != thread::current().id()
        {
            let _ = hook_thread.join();
        }
        if let Some(worker) = self.worker.take()
            && worker.thread().id() != thread::current().id()
        {
            let _ = worker.join();
        }
    }
}

fn run_window_event_hook_thread(wake: Arc<WatcherShared>, ready_tx: mpsc::SyncSender<u32>) {
    // Force message queue creation before publishing `tid`.
    let mut msg = MSG::default();
    // SAFETY: Standard Win32 pattern ensuring thread message queue initialization.
    let _ = unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE) };

    // SAFETY: Queries current Win32 thread ID.
    let tid = unsafe { GetCurrentThreadId() };
    HOOK_WATCHER_WAKE.with(|slot| *slot.borrow_mut() = Some(wake));

    let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
    // Subscribe specifically to window lifecycle and title changes rather than high-frequency
    // cursor/scroll/location notifications.
    // SAFETY: Message pump runs on this thread until `WM_QUIT`; RAII guards unhook before return.
    let lifecycle_hook = OwnedWinEventHook(unsafe {
        SetWinEventHook(
            EVENT_OBJECT_CREATE,
            EVENT_OBJECT_HIDE,
            None,
            Some(win_event_proc),
            0,
            0,
            flags,
        )
    });
    // SAFETY: Paired hook for `EVENT_OBJECT_NAMECHANGE` (song/tab title updates).
    let name_hook = OwnedWinEventHook(unsafe {
        SetWinEventHook(
            EVENT_OBJECT_NAMECHANGE,
            EVENT_OBJECT_NAMECHANGE,
            None,
            Some(win_event_proc),
            0,
            0,
            flags,
        )
    });

    if lifecycle_hook.0.is_invalid() || name_hook.0.is_invalid() {
        tracing::warn!(
            target: "client_platform::windows::desktop_capture",
            "SetWinEventHook unavailable; relying on CoreAudio reconcile timer"
        );
    }

    let _ = ready_tx.send(tid);

    loop {
        // SAFETY: `&mut msg` is valid stack memory for `GetMessageW`.
        let status = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if status.0 <= 0 {
            break;
        }
        // SAFETY: Dispatches retrieved message on owning hook thread.
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    drop(name_hook);
    drop(lifecycle_hook);
    HOOK_WATCHER_WAKE.with(|slot| *slot.borrow_mut() = None);
}

fn run_capture_reconcile_worker(
    wake: Arc<WatcherShared>,
    changes_tx: EventSender<Vec<DesktopAudioSourceEntry>>,
) {
    let _com = ComMtaGuard::try_enter();
    // SAFETY: `ComMtaGuard` initialized COM MTA on this dedicated worker thread; reusing one
    // `IMMDeviceEnumerator` avoids repeated COM activation on every window scan.
    let mut enumerator = unsafe {
        CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
    }
    .ok();
    let mut prev_windows = collect_running_audio_windows(enumerator.as_ref());

    loop {
        let should_scan = {
            let mut st = wake.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if st.shutdown {
                    break false;
                }
                let now = Instant::now();
                if st.dirty {
                    match st.deadline {
                        Some(deadline) if deadline > now => {
                            let wait = deadline.saturating_duration_since(now);
                            let (next_st, _) = wake
                                .cvar
                                .wait_timeout(st, wait)
                                .unwrap_or_else(|e| e.into_inner());
                            st = next_st;
                        }
                        _ => {
                            st.dirty = false;
                            st.deadline = None;
                            break true;
                        }
                    }
                } else {
                    let (next_st, wait_res) = wake
                        .cvar
                        .wait_timeout(st, COREAUDIO_RECONCILE_INTERVAL)
                        .unwrap_or_else(|e| e.into_inner());
                    st = next_st;
                    if st.shutdown {
                        break false;
                    }
                    if wait_res.timed_out() && !st.dirty {
                        break true;
                    }
                }
            }
        };

        if !should_scan {
            break;
        }

        if enumerator.is_none() {
            // SAFETY: Worker thread remains inside `ComMtaGuard`.
            enumerator = unsafe {
                CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
            }
            .ok();
        }
        let next_windows = collect_running_audio_windows(enumerator.as_ref());
        if next_windows != prev_windows {
            prev_windows = next_windows.clone();
            changes_tx.send(next_windows);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use client_core::model::{DesktopAudioSourceKind, SYSTEM_LOOPBACK_SOURCE_ID};
    use client_core::runtime::event_channel;

    #[test]
    fn windows_desktop_capture_excludes_self_and_returns_stable_ids() {
        let enumerator = WindowsDesktopCaptureEnumerator::new();
        let caps = enumerator.capabilities();
        assert!(caps.system_loopback);

        let primary = enumerator.primary_sources();
        assert_eq!(primary.len(), 1);
        assert_eq!(primary[0].id, SYSTEM_LOOPBACK_SOURCE_ID);
        assert_eq!(primary[0].kind, DesktopAudioSourceKind::SystemLoopback);

        let self_id = format!("winproc:{}", std::process::id());
        let windows = enumerator
            .list_running_windows()
            .expect("list running windows");
        for win in &windows {
            assert_ne!(win.id, self_id);
            assert!(win.id.starts_with("winproc:"));
            assert_eq!(win.kind, DesktopAudioSourceKind::ApplicationWindow);
            assert!(!win.raw_name.trim().is_empty());
            assert!(!is_excluded_capture_process(&win.process_name));
        }
    }

    #[test]
    fn windows_desktop_capture_watcher_starts_and_shuts_down_cleanly() {
        let enumerator = WindowsDesktopCaptureEnumerator::new();
        let (tx, _rx) = event_channel();
        enumerator.start_watcher(tx).expect("start watcher");
        enumerator.shutdown();
        enumerator.shutdown();
    }

    #[test]
    fn merge_excludes_system_and_self_rolls_up_child_audio_and_surfaces_tray_audio() {
        let self_pid = 9999;
        let process_map = HashMap::from([
            (
                self_pid,
                ProcessEntry {
                    parent_pid: 1,
                    exe_name: "zephyrvox.exe".into(),
                },
            ),
            (
                100,
                ProcessEntry {
                    parent_pid: 1,
                    exe_name: "chrome.exe".into(),
                },
            ),
            (
                101,
                ProcessEntry {
                    parent_pid: 100,
                    exe_name: "chrome.exe".into(),
                },
            ),
            (
                200,
                ProcessEntry {
                    parent_pid: 1,
                    exe_name: "steam.exe".into(),
                },
            ),
            (
                201,
                ProcessEntry {
                    parent_pid: 200,
                    exe_name: "cs2.exe".into(),
                },
            ),
            (
                300,
                ProcessEntry {
                    parent_pid: 1,
                    exe_name: "cloudmusic.exe".into(),
                },
            ),
            (
                400,
                ProcessEntry {
                    parent_pid: 1,
                    exe_name: "searchhost.exe".into(),
                },
            ),
        ]);

        let visible_windows = vec![
            RawVisibleWindow {
                pid: self_pid,
                title: "ZephyrVox".into(),
                exe_name: "zephyrvox.exe".into(),
            },
            RawVisibleWindow {
                pid: 400,
                title: "搜索".into(),
                exe_name: "searchhost.exe".into(),
            },
            RawVisibleWindow {
                pid: 100,
                title: "YouTube - Google Chrome".into(),
                exe_name: "chrome.exe".into(),
            },
            RawVisibleWindow {
                pid: 200,
                title: "Steam".into(),
                exe_name: "steam.exe".into(),
            },
            RawVisibleWindow {
                pid: 201,
                title: "Counter-Strike 2".into(),
                exe_name: "cs2.exe".into(),
            },
        ];

        // Chrome audio subprocess (101), CS2 game (201), and tray-only CloudMusic (300) are playing.
        let active_audio = HashSet::from([101, 201, 300, self_pid]);
        let result =
            build_running_audio_windows(self_pid, visible_windows, &active_audio, &process_map);

        let summary: Vec<(&str, &str, &str, bool)> = result
            .iter()
            .map(|e| {
                (
                    e.id.as_str(),
                    e.process_name.as_str(),
                    e.raw_name.as_str(),
                    e.has_active_audio,
                )
            })
            .collect();

        // Active audio sorted first alphabetically, then inactive Steam; ZephyrVox & SearchHost excluded;
        // Chrome child audio rolled up onto PID 100 without absorbing CS2 onto Steam.
        assert_eq!(
            summary,
            vec![
                ("winproc:300", "cloudmusic.exe", "Cloudmusic", true),
                ("winproc:201", "cs2.exe", "Counter-Strike 2", true),
                ("winproc:100", "chrome.exe", "YouTube - Google Chrome", true),
                ("winproc:200", "steam.exe", "Steam", false),
            ]
        );
    }
}
