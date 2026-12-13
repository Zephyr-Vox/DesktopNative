//! Windows SMTC (`GlobalSystemMediaTransportControls`) + CoreAudio fallback music-session
//! observer and anti-hijack session ranker.
//!
//! Runs on a dedicated MTA (`RO_INIT_MULTITHREADED`) background thread so WinRT and CoreAudio COM
//! calls never interfere with the GPUI STA window or Win32 tray host.
//!
//! Classic Win32 music clients (such as NetEase CloudMusic when system SMTC integration is disabled)
//! omit SMTC registration completely and instead publish `"Song - Artist"` in their main window
//! title while playing audio through Windows CoreAudio. When SMTC yields no active standalone
//! music session, the CoreAudio fallback inspects `IAudioSessionManager2` + `IAudioMeterInformation`
//! across multi-process player executables and correlates active audio streams with visible player
//! window titles.

use crate::activity::{MediaListeningObservation, MediaPlaybackState};
use crate::windows::win32::{VisibleWindowInfo, enumerate_visible_windows, snapshot_process_names};
use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Foundation::TypedEventHandler;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession, GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};
use windows::Media::MediaPlaybackType;
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::{
    AudioSessionStateActive, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator,
    MMDeviceEnumerator, eMultimedia, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::core::Interface;

/// Coalesces rapid `PlaybackInfoChanged` + `MediaPropertiesChanged` WinRT bursts per track swap.
const SMTC_DEBOUNCE: Duration = Duration::from_millis(120);

/// Periodic reconcile interval picking up non-SMTC CoreAudio players and track title updates.
const SMTC_RECONCILE_POLL: Duration = Duration::from_secs(2);

/// Bridges brief silent track transitions or quiet intros on CoreAudio fallback sessions.
const COREAUDIO_SILENCE_BRIDGE: Duration = Duration::from_secs(3);

const COREAUDIO_PEAK_THRESHOLD: f32 = 0.0001;
const MAX_DISPLAY_BYTES: usize = 160;

// Dedicated standalone music players (outrank web music players).
const STANDALONE_MUSIC_KEYWORDS: &[&str] = &[
    "spotify",
    "cloudmusic",
    "netease.cloudmusic",
    "qqmusic",
    "kugou",
    "kwmusic",
    "kuwo",
    "sodamusic",
    "qishui",
    "applemusic",
    "appleinc.applemusic",
    "itunes",
    "foobar2000",
    "musicbee",
    "aimp",
    "yesplaymusic",
    "lx-music",
    "lxmusic",
    "listen1",
    "hyplayer",
    "cider",
    "tidal",
    "qobuz",
    "deezer",
    "amazonmusic",
    "dopamine",
    "mediamonkey",
    "audacious",
    "winamp",
    "microsoft.zunemusic",
    "vlc",
];

// Standalone desktop music EXEs eligible for CoreAudio + window-title fallback when SMTC is absent.
const COREAUDIO_FALLBACK_PLAYERS: &[&str] = &[
    "cloudmusic.exe",
    "qqmusic.exe",
    "kugou.exe",
    "kwmusic.exe",
    "sodamusic.exe",
    "foobar2000.exe",
    "musicbee.exe",
    "aimp.exe",
    "yesplaymusic.exe",
    "lx-music-desktop.exe",
    "applemusic.exe",
    "itunes.exe",
    "listen1.exe",
    "hyplayer.exe",
];

// Idle / chrome / lyrics overlay window titles that do not carry an actual song name.
const IDLE_PLAYER_TITLES: &[&str] = &[
    "网易云音乐",
    "netease cloudmusic",
    "cloudmusic",
    "qq音乐",
    "qqmusic",
    "酷狗音乐",
    "酷我音乐",
    "汽水音乐",
    "桌面歌词",
    "desktop lyrics",
    "miniplayer",
    "foobar2000",
    "musicbee",
    "aimp",
    "apple music",
    "itunes",
    "yesplaymusic",
    "lx music",
    "洛雪音乐",
    "spotify",
    "spotify free",
    "spotify premium",
];

// Video / short-video / streaming video apps that must NEVER trigger `"listening"`.
const VIDEO_PLAYER_KEYWORDS: &[&str] = &[
    "bilibili",
    "iqiyi",
    "youku",
    "tencentvideo",
    "qqlive",
    "douyin",
    "tiktok",
    "potplayer",
    "mpv",
    "mpc-hc",
    "mpc-be",
    "kodi",
    "plex",
    "netflix",
    "primevideo",
    "disney",
];

// Known browsers whose SMTC sessions frequently carry short web videos (`Bilibili`, `X`, etc.).
const BROWSER_KEYWORDS: &[&str] = &[
    "chrome",
    "msedge",
    "firefox",
    "brave",
    "opera",
    "vivaldi",
    "arc",
    "360chrome",
    "360se",
    "qqbrowser",
    "waterfox",
    "librewolf",
];

/// Raw evaluated SMTC or CoreAudio fallback session ready for pure unit-testable ranking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RawSmtcSession {
    pub aumid: String,
    pub state: Option<MediaPlaybackState>,
    pub playback_type: Option<MediaPlaybackKind>,
    pub title: String,
    pub artist: String,
    pub is_coreaudio_fallback: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MediaPlaybackKind {
    Unknown,
    Music,
    Video,
    Image,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum PlayerTrustTier {
    BrowserMusic = 1,
    CoreAudioStandalone = 2,
    SmtcStandalone = 3,
}

/// Filters and ranks all concurrent SMTC + CoreAudio sessions into the single best eligible
/// `"listening"` session, preventing browser short-videos from hijacking background music players.
pub(crate) fn select_best_media_session(
    sessions: &[RawSmtcSession],
) -> Option<MediaListeningObservation> {
    let mut best: Option<(bool, PlayerTrustTier, usize, MediaListeningObservation)> = None;

    for (idx, sess) in sessions.iter().enumerate() {
        let Some(state) = sess.state else {
            continue;
        };
        if matches!(
            sess.playback_type,
            Some(MediaPlaybackKind::Video | MediaPlaybackKind::Image)
        ) {
            continue;
        }

        let aumid_lower = sess.aumid.trim().to_ascii_lowercase();
        if VIDEO_PLAYER_KEYWORDS
            .iter()
            .any(|k| aumid_lower.contains(k))
        {
            continue;
        }

        let Some(tier) = classify_player_tier(
            &aumid_lower,
            sess.playback_type,
            &sess.artist,
            sess.is_coreaudio_fallback,
        ) else {
            continue;
        };
        let Some(display_name) = format_track_display(&sess.title, &sess.artist) else {
            continue;
        };

        let is_playing = state == MediaPlaybackState::Playing;
        let cand_obs = MediaListeningObservation {
            player_id: normalize_player_id(&aumid_lower),
            display_name,
            state,
        };

        let replace = match &best {
            None => true,
            Some((best_playing, best_tier, best_idx, _)) => {
                (is_playing, tier, usize::MAX - idx)
                    > (*best_playing, *best_tier, usize::MAX - *best_idx)
            }
        };
        if replace {
            best = Some((is_playing, tier, idx, cand_obs));
        }
    }

    best.map(|(_, _, _, obs)| obs)
}

fn classify_player_tier(
    aumid_lower: &str,
    playback_type: Option<MediaPlaybackKind>,
    artist: &str,
    is_coreaudio_fallback: bool,
) -> Option<PlayerTrustTier> {
    if is_coreaudio_fallback {
        return COREAUDIO_FALLBACK_PLAYERS
            .contains(&aumid_lower)
            .then_some(PlayerTrustTier::CoreAudioStandalone);
    }

    if STANDALONE_MUSIC_KEYWORDS
        .iter()
        .any(|k| aumid_lower.contains(k))
    {
        return Some(PlayerTrustTier::SmtcStandalone);
    }

    if BROWSER_KEYWORDS.iter().any(|k| aumid_lower.contains(k)) {
        // Require explicit `MediaPlaybackType::Music` + non-empty `artist` for browser tabs so
        // ordinary short videos (`Bilibili`, `X`, `YouTube`, `Douyin`) never pass as "listening".
        if playback_type == Some(MediaPlaybackKind::Music) && !artist.trim().is_empty() {
            return Some(PlayerTrustTier::BrowserMusic);
        }
        return None;
    }

    // Other desktop audio apps: accept only if SMTC explicitly tags `Music` + non-empty artist.
    if playback_type == Some(MediaPlaybackKind::Music) && !artist.trim().is_empty() {
        Some(PlayerTrustTier::SmtcStandalone)
    } else {
        None
    }
}

fn normalize_player_id(aumid_lower: &str) -> String {
    if let Some(stem) = aumid_lower.rsplit('\\').next()
        && !stem.is_empty()
    {
        return stem.to_owned();
    }
    aumid_lower.to_owned()
}

fn format_track_display(title: &str, artist: &str) -> Option<String> {
    let title = title.trim();
    let artist = artist.trim();
    let combined = match (title.is_empty(), artist.is_empty()) {
        (false, false) => format!("{title} - {artist}"),
        (false, true) => title.to_owned(),
        (true, false) => artist.to_owned(),
        (true, true) => return None,
    };
    Some(truncate_utf8(&combined, MAX_DISPLAY_BYTES))
}

fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].trim_end().to_owned()
}

/// Filters out generic player chrome titles (`"网易云音乐"`, `"桌面歌词"`, etc.).
pub(crate) fn extract_player_track_title(raw_title: &str) -> Option<String> {
    let trimmed = raw_title.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if IDLE_PLAYER_TITLES
        .iter()
        .any(|idle| lower == *idle || trimmed == *idle)
    {
        return None;
    }
    Some(trimmed.to_owned())
}

struct WakeState {
    dirty: bool,
    immediate: bool,
    shutdown: bool,
}

/// Manages a background MTA thread observing Windows SMTC and CoreAudio fallback sessions.
pub(crate) struct SmtcMonitor {
    wake: Arc<(Mutex<WakeState>, Condvar)>,
    latest: Arc<Mutex<Option<MediaListeningObservation>>>,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl SmtcMonitor {
    pub(crate) fn start(
        on_change: impl Fn(Option<MediaListeningObservation>) + Send + Sync + 'static,
    ) -> Self {
        let wake = Arc::new((
            Mutex::new(WakeState {
                dirty: true,
                immediate: false,
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let latest = Arc::new(Mutex::new(None));
        let wake_worker = Arc::clone(&wake);
        let latest_worker = Arc::clone(&latest);

        let handle = thread::Builder::new()
            .name("zephyr-smtc".to_string())
            .spawn(move || {
                run_smtc_worker(wake_worker, latest_worker, Arc::new(on_change));
            })
            .ok();

        Self {
            wake,
            latest,
            join: Mutex::new(handle),
        }
    }

    pub(crate) fn latest_snapshot(&self) -> Option<MediaListeningObservation> {
        self.latest
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(crate) fn request_refresh(&self) {
        let (lock, cvar) = &*self.wake;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        if !st.shutdown {
            st.dirty = true;
            st.immediate = true;
            cvar.notify_one();
        }
    }

    pub(crate) fn shutdown(&self) {
        {
            let (lock, cvar) = &*self.wake;
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            st.shutdown = true;
            cvar.notify_all();
        }
        let handle = self.join.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(handle) = handle
            && handle.thread().id() != thread::current().id()
        {
            let _ = handle.join();
        }
    }
}

impl Drop for SmtcMonitor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct RoMtaGuard(bool);

impl RoMtaGuard {
    fn init() -> Self {
        // SAFETY: Called once on a dedicated worker thread before WinRT / COM calls.
        let ok = unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok();
        Self(ok)
    }
}

impl Drop for RoMtaGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Matches successful `RoInitialize` on this exact thread.
            unsafe { RoUninitialize() };
        }
    }
}

struct SessionWatch {
    session: GlobalSystemMediaTransportControlsSession,
    playback_token: i64,
    props_token: i64,
}

impl Drop for SessionWatch {
    fn drop(&mut self) {
        let _ = self.session.RemovePlaybackInfoChanged(self.playback_token);
        let _ = self.session.RemoveMediaPropertiesChanged(self.props_token);
    }
}

fn run_smtc_worker(
    wake: Arc<(Mutex<WakeState>, Condvar)>,
    latest: Arc<Mutex<Option<MediaListeningObservation>>>,
    on_change: Arc<dyn Fn(Option<MediaListeningObservation>) + Send + Sync>,
) {
    let _ro_guard = RoMtaGuard::init();

    let manager = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
        .and_then(|op| op.join())
        .inspect_err(|err| {
            tracing::debug!(
                target: "client_platform::windows::smtc",
                %err,
                "SMTC session manager unavailable; relying on CoreAudio fallback"
            );
        })
        .ok();

    let wake_mgr = Arc::clone(&wake);
    let mgr_token = manager.as_ref().and_then(|mgr| {
        mgr.SessionsChanged(&TypedEventHandler::new(move |_, _| {
            let (lock, cvar) = &*wake_mgr;
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            if !st.shutdown {
                st.dirty = true;
                cvar.notify_one();
            }
            Ok(())
        }))
        .ok()
    });

    let mut watches: Vec<SessionWatch> = Vec::new();
    let mut prev_published: Option<MediaListeningObservation> = None;
    let mut last_sound_at: HashMap<String, Instant> = HashMap::new();

    loop {
        {
            let (lock, cvar) = &*wake;
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            if st.shutdown {
                break;
            }
            if !st.dirty {
                let (next_st, _) = cvar
                    .wait_timeout(st, SMTC_RECONCILE_POLL)
                    .unwrap_or_else(|e| e.into_inner());
                st = next_st;
                if st.shutdown {
                    break;
                }
            }
            if st.dirty {
                let immediate = st.immediate;
                st.dirty = false;
                st.immediate = false;
                drop(st);
                if !immediate {
                    thread::sleep(SMTC_DEBOUNCE);
                }
                let mut st2 = lock.lock().unwrap_or_else(|e| e.into_inner());
                if st2.shutdown {
                    break;
                }
                st2.dirty = false;
                st2.immediate = false;
            }
        }

        // 1. Query official WinRT SMTC sessions when available.
        watches.clear();
        let mut raw_sessions = Vec::new();
        if let Some(mgr) = manager.as_ref()
            && let Ok(list) = mgr.GetSessions()
            && let Ok(count) = list.Size()
        {
            for idx in 0..count {
                let Ok(session) = list.GetAt(idx) else {
                    continue;
                };
                raw_sessions.push(read_winrt_session(&session));
                if let Some(watch) = subscribe_session(&session, &wake) {
                    watches.push(watch);
                }
            }
        }

        // 2. Append CoreAudio + window-title sessions for classic players without SMTC.
        let now = Instant::now();
        raw_sessions.extend(read_coreaudio_fallback_sessions(&mut last_sound_at, now));

        let best = select_best_media_session(&raw_sessions);
        if best != prev_published {
            prev_published = best.clone();
            {
                let mut guard = latest.lock().unwrap_or_else(|e| e.into_inner());
                *guard = best.clone();
            }
            on_change(best);
        }
    }

    watches.clear();
    if let (Some(mgr), Some(token)) = (manager, mgr_token) {
        let _ = mgr.RemoveSessionsChanged(token);
    }
}

/// Probes active CoreAudio render sessions belonging to standalone music players (e.g. NetEase
/// CloudMusic without SMTC enabled) and resolves their song title across multi-process windows.
fn read_coreaudio_fallback_sessions(
    last_sound_at: &mut HashMap<String, Instant>,
    now: Instant,
) -> Vec<RawSmtcSession> {
    // SAFETY: `CoCreateInstance` with `MMDeviceEnumerator` runs on our MTA COM worker thread.
    let enumerator: IMMDeviceEnumerator =
        match unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) } {
            Ok(e) => e,
            Err(_) => return Vec::new(),
        };
    // SAFETY: Valid COM interface querying default multimedia audio output device.
    let device = match unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) } {
        Ok(d) => d,
        Err(_) => return Vec::new(),
    };
    // SAFETY: Activates `IAudioSessionManager2` on the default render endpoint.
    let manager: IAudioSessionManager2 = match unsafe { device.Activate(CLSCTX_ALL, None) } {
        Ok(m) => m,
        Err(_) => return Vec::new(),
    };
    // SAFETY: Enumerates active and inactive audio sessions on this endpoint.
    let session_enum = match unsafe { manager.GetSessionEnumerator() } {
        Ok(e) => e,
        Err(_) => return Vec::new(),
    };
    // SAFETY: Queries enumerated session count.
    let count = unsafe { session_enum.GetCount() }.unwrap_or(0);
    if count <= 0 {
        return Vec::new();
    }

    let pid_names = snapshot_process_names();
    let mut player_audio: HashMap<String, (bool, bool)> = HashMap::new();

    for idx in 0..count {
        // SAFETY: Valid index within `0..count`.
        let Ok(ctrl) = (unsafe { session_enum.GetSession(idx) }) else {
            continue;
        };
        let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else {
            continue;
        };
        // SAFETY: Reads owning PID of audio session.
        let pid = unsafe { ctrl2.GetProcessId() }.unwrap_or(0);
        if pid == 0 {
            continue;
        }
        let Some(exe_lower) = pid_names.get(&pid) else {
            continue;
        };
        if !COREAUDIO_FALLBACK_PLAYERS.contains(&exe_lower.as_str()) {
            continue;
        }
        // SAFETY: Queries audio session playback state (`Active` vs `Inactive`).
        let active_state = unsafe { ctrl.GetState() }.ok() == Some(AudioSessionStateActive);
        // SAFETY: Queries session peak meter value when supported.
        let peak = ctrl
            .cast::<IAudioMeterInformation>()
            .ok()
            .and_then(|meter| unsafe { meter.GetPeakValue() }.ok())
            .unwrap_or(0.0);

        let audible = active_state && peak > COREAUDIO_PEAK_THRESHOLD;
        let entry = player_audio
            .entry(exe_lower.clone())
            .or_insert((false, false));
        entry.0 |= audible;
        entry.1 |= active_state;
    }

    // Prune exited players from sound history.
    last_sound_at.retain(|exe, _| player_audio.contains_key(exe));
    if player_audio.is_empty() {
        return Vec::new();
    }

    let visible_windows: Vec<VisibleWindowInfo> = enumerate_visible_windows();
    let mut out = Vec::new();

    for (exe_lower, (audible, active_state)) in player_audio {
        if audible {
            last_sound_at.insert(exe_lower.clone(), now);
        }
        let is_playing = audible
            || (active_state
                && last_sound_at
                    .get(&exe_lower)
                    .is_some_and(|last| now.duration_since(*last) < COREAUDIO_SILENCE_BRIDGE));

        let Some(track_title) = visible_windows.iter().find_map(|win| {
            let win_exe = pid_names.get(&win.pid)?;
            if win_exe == &exe_lower {
                extract_player_track_title(&win.title)
            } else {
                None
            }
        }) else {
            continue;
        };

        out.push(RawSmtcSession {
            aumid: exe_lower,
            state: Some(if is_playing {
                MediaPlaybackState::Playing
            } else {
                MediaPlaybackState::Paused
            }),
            playback_type: Some(MediaPlaybackKind::Music),
            title: track_title,
            artist: String::new(),
            is_coreaudio_fallback: true,
        });
    }

    out
}

fn subscribe_session(
    session: &GlobalSystemMediaTransportControlsSession,
    wake: &Arc<(Mutex<WakeState>, Condvar)>,
) -> Option<SessionWatch> {
    let wake_pb = Arc::clone(wake);
    let pb_tok = session
        .PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| {
            let (lock, cvar) = &*wake_pb;
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            if !st.shutdown {
                st.dirty = true;
                cvar.notify_one();
            }
            Ok(())
        }))
        .ok()?;

    let wake_props = Arc::clone(wake);
    let props_tok = match session.MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| {
        let (lock, cvar) = &*wake_props;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        if !st.shutdown {
            st.dirty = true;
            cvar.notify_one();
        }
        Ok(())
    })) {
        Ok(tok) => tok,
        Err(_) => {
            let _ = session.RemovePlaybackInfoChanged(pb_tok);
            return None;
        }
    };

    Some(SessionWatch {
        session: session.clone(),
        playback_token: pb_tok,
        props_token: props_tok,
    })
}

fn read_winrt_session(session: &GlobalSystemMediaTransportControlsSession) -> RawSmtcSession {
    let aumid = session
        .SourceAppUserModelId()
        .map(|s| s.to_string_lossy())
        .unwrap_or_default();

    let (state, pb_type) = match session.GetPlaybackInfo() {
        Ok(info) => {
            let status = info.PlaybackStatus().ok().and_then(|s| {
                if s == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing {
                    Some(MediaPlaybackState::Playing)
                } else if s == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Paused {
                    Some(MediaPlaybackState::Paused)
                } else {
                    None
                }
            });
            let kind = info
                .PlaybackType()
                .ok()
                .and_then(|r| r.Value().ok())
                .map(map_playback_type);
            (status, kind)
        }
        Err(_) => (None, None),
    };

    let (title, artist, prop_type) = match session
        .TryGetMediaPropertiesAsync()
        .and_then(|op| op.join())
    {
        Ok(props) => {
            let title = props
                .Title()
                .map(|s| s.to_string_lossy())
                .unwrap_or_default();
            let artist = props
                .Artist()
                .map(|s| s.to_string_lossy())
                .unwrap_or_default();
            let ptype = props
                .PlaybackType()
                .ok()
                .and_then(|r| r.Value().ok())
                .map(map_playback_type);
            (title, artist, ptype)
        }
        Err(_) => (String::new(), String::new(), None),
    };

    RawSmtcSession {
        aumid,
        state,
        playback_type: prop_type.or(pb_type),
        title,
        artist,
        is_coreaudio_fallback: false,
    }
}

fn map_playback_type(pb: MediaPlaybackType) -> MediaPlaybackKind {
    if pb == MediaPlaybackType::Music {
        MediaPlaybackKind::Music
    } else if pb == MediaPlaybackType::Video {
        MediaPlaybackKind::Video
    } else if pb == MediaPlaybackType::Image {
        MediaPlaybackKind::Image
    } else {
        MediaPlaybackKind::Unknown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_music_outranks_paused_and_browser_video_is_rejected() {
        let sessions = vec![
            RawSmtcSession {
                aumid: "chrome.exe".to_owned(),
                state: Some(MediaPlaybackState::Playing),
                playback_type: Some(MediaPlaybackKind::Video),
                title: "Bilibili 3s Short Video".to_owned(),
                artist: String::new(),
                is_coreaudio_fallback: false,
            },
            RawSmtcSession {
                aumid: "cloudmusic.exe".to_owned(),
                state: Some(MediaPlaybackState::Playing),
                playback_type: Some(MediaPlaybackKind::Music),
                title: "Nightcall".to_owned(),
                artist: "Kavinsky".to_owned(),
                is_coreaudio_fallback: false,
            },
        ];
        let picked = select_best_media_session(&sessions).expect("standalone wins");
        assert_eq!(picked.player_id, "cloudmusic.exe");
        assert_eq!(picked.display_name, "Nightcall - Kavinsky");
        assert_eq!(picked.state, MediaPlaybackState::Playing);
    }

    #[test]
    fn paused_spotify_not_hijacked_by_browser_short_video() {
        let sessions = vec![
            RawSmtcSession {
                aumid: "Spotify.exe".to_owned(),
                state: Some(MediaPlaybackState::Paused),
                playback_type: Some(MediaPlaybackKind::Music),
                title: "Midnight City".to_owned(),
                artist: "M83".to_owned(),
                is_coreaudio_fallback: false,
            },
            RawSmtcSession {
                aumid: "msedge.exe".to_owned(),
                state: Some(MediaPlaybackState::Playing),
                playback_type: Some(MediaPlaybackKind::Video),
                title: "Random X Clip".to_owned(),
                artist: "Someone".to_owned(),
                is_coreaudio_fallback: false,
            },
        ];
        let picked = select_best_media_session(&sessions).expect("paused spotify preserved");
        assert_eq!(picked.player_id, "spotify.exe");
        assert_eq!(picked.state, MediaPlaybackState::Paused);
    }

    #[test]
    fn playing_spotify_beats_paused_cloudmusic_and_web_music_requires_music_and_artist() {
        let sessions = vec![
            RawSmtcSession {
                aumid: "cloudmusic.exe".to_owned(),
                state: Some(MediaPlaybackState::Paused),
                playback_type: Some(MediaPlaybackKind::Music),
                title: "Paused Song".to_owned(),
                artist: "A".to_owned(),
                is_coreaudio_fallback: false,
            },
            RawSmtcSession {
                aumid: "Spotify.exe".to_owned(),
                state: Some(MediaPlaybackState::Playing),
                playback_type: Some(MediaPlaybackKind::Music),
                title: "Active Song".to_owned(),
                artist: "B".to_owned(),
                is_coreaudio_fallback: false,
            },
        ];
        let picked = select_best_media_session(&sessions).expect("active playing wins");
        assert_eq!(picked.player_id, "spotify.exe");
        assert_eq!(picked.state, MediaPlaybackState::Playing);

        let browser_no_artist = vec![RawSmtcSession {
            aumid: "chrome.exe".to_owned(),
            state: Some(MediaPlaybackState::Playing),
            playback_type: Some(MediaPlaybackKind::Music),
            title: "Bilibili Video Tagged Music".to_owned(),
            artist: String::new(),
            is_coreaudio_fallback: false,
        }];
        assert!(select_best_media_session(&browser_no_artist).is_none());

        let browser_music_pwa = vec![RawSmtcSession {
            aumid: "msedge.exe".to_owned(),
            state: Some(MediaPlaybackState::Playing),
            playback_type: Some(MediaPlaybackKind::Music),
            title: "Resonance".to_owned(),
            artist: "HOME".to_owned(),
            is_coreaudio_fallback: false,
        }];
        let pwa = select_best_media_session(&browser_music_pwa).expect("browser music pwa");
        assert_eq!(pwa.display_name, "Resonance - HOME");
    }

    #[test]
    fn coreaudio_fallback_detects_non_smtc_cloudmusic_and_rejects_idle_chrome_titles() {
        assert!(extract_player_track_title("网易云音乐").is_none());
        assert!(extract_player_track_title("桌面歌词").is_none());
        assert_eq!(
            extract_player_track_title("hyperReality - nuphory/crayvxn").as_deref(),
            Some("hyperReality - nuphory/crayvxn")
        );

        let sessions = vec![
            RawSmtcSession {
                aumid: "chrome".to_owned(),
                state: Some(MediaPlaybackState::Paused),
                playback_type: Some(MediaPlaybackKind::Music),
                title: "数学视频_bilibili".to_owned(),
                artist: String::new(),
                is_coreaudio_fallback: false,
            },
            RawSmtcSession {
                aumid: "cloudmusic.exe".to_owned(),
                state: Some(MediaPlaybackState::Playing),
                playback_type: Some(MediaPlaybackKind::Music),
                title: "hyperReality - nuphory/crayvxn".to_owned(),
                artist: String::new(),
                is_coreaudio_fallback: true,
            },
        ];
        let picked = select_best_media_session(&sessions).expect("coreaudio fallback wins");
        assert_eq!(picked.player_id, "cloudmusic.exe");
        assert_eq!(picked.display_name, "hyperReality - nuphory/crayvxn");
        assert_eq!(picked.state, MediaPlaybackState::Playing);
    }
}
