//! Pure deterministic state machine for automatic game (`playing`) and music (`listening`)
//! activity tracking, anti-flicker warmup, pause grace, `started_at` anchoring, and publish
//! throttling with urgent bypass.
//!
//! Deliberately avoids Tokio, OS APIs, and network transport state so every edge case can be
//! verified deterministically using simulated timestamps.

use client_core::model::ActivityKind;
use client_platform::{
    ActivitySignal, ActivitySnapshot, ForegroundGameObservation, MediaListeningObservation,
    MediaPlaybackState,
};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Continuous foreground focus duration required before promoting a new game into Slot A.
pub const GAME_WARMUP_DURATION: Duration = Duration::from_secs(10);

/// Maximum concurrent monitored games retained in Slot A (bounded for multi-game / launcher handoff).
pub const MAX_TRACKED_GAMES: usize = 3;

/// Grace period keeping a paused music session active before clearing Slot B.
pub const MEDIA_PAUSE_GRACE: Duration = Duration::from_secs(30);

/// Cooldown coalescing consecutive `None -> Active` or `A -> B` transitions to protect rate budgets.
pub const PUBLISH_THROTTLE_WINDOW: Duration = Duration::from_secs(6);

/// Published activity truth after arbitration (`Playing > Listening`) and publish throttling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishedActivity {
    /// Activity category (`Playing` or `Listening`).
    pub kind: ActivityKind,
    /// Human-readable game or track title.
    pub name: String,
    /// Executable or media-player identifier for deduplication.
    pub process_name: String,
    /// Monotonic start instant anchored at initial warmup / playback start.
    pub started_at: Instant,
}

#[derive(Debug, Clone)]
struct GameCandidate {
    pid: u32,
    name: String,
    process_name: String,
    warming_since: Instant,
}

#[derive(Debug, Clone)]
struct TrackedGameEntry {
    pid: u32,
    name: String,
    process_name: String,
    started_at: Instant,
    last_focused_at: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MusicState {
    Playing,
    Paused { since: Instant },
}

#[derive(Debug, Clone)]
struct TrackedMusicEntry {
    player_id: String,
    display_name: String,
    state: MusicState,
    started_at: Instant,
}

/// Pure dual-slot (`Playing` set + `Listening` slot) activity state machine.
#[derive(Debug, Default)]
pub struct ActivityFsm {
    foreground_pid: Option<u32>,
    candidate: Option<GameCandidate>,
    tracked_games: HashMap<u32, TrackedGameEntry>,
    music: Option<TrackedMusicEntry>,
    locked: bool,
    sleeping: bool,
    published: Option<PublishedActivity>,
    last_publish_at: Option<Instant>,
    pending_publish_at: Option<Instant>,
}

impl ActivityFsm {
    /// Creates an empty, idle [`ActivityFsm`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the currently committed global activity truth (`None` when idle or dormant).
    pub fn published(&self) -> Option<&PublishedActivity> {
        self.published.as_ref()
    }

    /// Returns `true` when suspended (`SystemWillSleep`) or lock-screen active (`SessionLock`).
    pub fn is_dormant(&self) -> bool {
        self.sleeping || self.locked
    }

    /// Returns the earliest future instant when an internal timer (game warmup, media pause grace,
    /// or throttled publish flush) needs [`Self::tick`] to advance.
    pub fn next_deadline(&self) -> Option<Instant> {
        let mut earliest = self.pending_publish_at;

        if !self.is_dormant() {
            if let Some(cand) = &self.candidate {
                let deadline = cand.warming_since + GAME_WARMUP_DURATION;
                earliest = Some(earliest.map_or(deadline, |cur| cur.min(deadline)));
            }
            if let Some(music) = &self.music
                && let MusicState::Paused { since } = music.state
            {
                let deadline = since + MEDIA_PAUSE_GRACE;
                earliest = Some(earliest.map_or(deadline, |cur| cur.min(deadline)));
            }
        }

        earliest
    }

    /// Applies a single [`ActivitySignal`] at `now`, returning `Some(new_published)` when the
    /// committed global output changed (either immediately via Urgent Bypass or clear throttle).
    pub fn handle_signal(
        &mut self,
        signal: ActivitySignal,
        now: Instant,
    ) -> Option<Option<PublishedActivity>> {
        match signal {
            ActivitySignal::ForegroundChanged(obs) => {
                if !self.sleeping {
                    self.apply_foreground(obs, now);
                }
            }
            ActivitySignal::GameProcessExited { pid } => {
                self.apply_process_exit(pid);
            }
            ActivitySignal::MediaChanged(obs) => {
                if !self.sleeping {
                    self.apply_media(obs, now);
                }
            }
            ActivitySignal::SessionLockChanged(locked) => {
                self.locked = locked;
                if locked {
                    // Cancel half-warmed foreground candidates so locking never promotes them.
                    self.candidate = None;
                }
            }
        }

        self.advance_timers(now);
        self.reconcile_publish(now)
    }

    /// Enters dormant sleep state (`SystemWillSleep`), discarding volatile process/media handles
    /// to avoid stale PID reuse across suspend and immediately clearing published activity.
    pub fn on_system_will_sleep(&mut self, now: Instant) -> Option<Option<PublishedActivity>> {
        self.sleeping = true;
        self.foreground_pid = None;
        self.candidate = None;
        self.tracked_games.clear();
        self.music = None;
        self.reconcile_publish(now)
    }

    /// Resumes from sleep (`SystemDidWake`) and hydrates from a fresh [`ActivitySnapshot`].
    pub fn on_system_did_wake(
        &mut self,
        snapshot: ActivitySnapshot,
        now: Instant,
    ) -> Option<Option<PublishedActivity>> {
        self.sleeping = false;
        self.apply_snapshot(snapshot, now)
    }

    /// Replaces volatile foreground/media/lock observations from a synchronous [`ActivitySnapshot`].
    pub fn apply_snapshot(
        &mut self,
        snapshot: ActivitySnapshot,
        now: Instant,
    ) -> Option<Option<PublishedActivity>> {
        self.locked = snapshot.session_locked;
        if !self.sleeping {
            for bg_game in snapshot.background_games {
                self.seed_running_game(bg_game, now);
            }
            self.apply_foreground(snapshot.foreground_game, now);
            self.apply_media(snapshot.media_listening, now);
            if self.locked {
                self.candidate = None;
            }
        }
        self.advance_timers(now);
        self.reconcile_publish(now)
    }

    /// Advances warmup, pause-grace, and throttle deadlines at `now`.
    pub fn tick(&mut self, now: Instant) -> Option<Option<PublishedActivity>> {
        self.advance_timers(now);
        self.reconcile_publish(now)
    }

    fn apply_foreground(&mut self, obs: Option<ForegroundGameObservation>, now: Instant) {
        let Some(game) = obs else {
            self.foreground_pid = None;
            self.candidate = None;
            return;
        };

        self.foreground_pid = Some(game.pid);

        if let Some(tracked) = self.tracked_games.get_mut(&game.pid) {
            // Game already passed warmup earlier: refocus immediately without a second warmup and
            // keep its original `started_at`.
            self.candidate = None;
            tracked.name = game.name;
            tracked.process_name = game.process_name;
            tracked.last_focused_at = now;
            return;
        }

        if let Some(cand) = &mut self.candidate
            && cand.pid == game.pid
        {
            cand.name = game.name;
            cand.process_name = game.process_name;
            return;
        }

        self.candidate = Some(GameCandidate {
            pid: game.pid,
            name: game.name,
            process_name: game.process_name,
            warming_since: now,
        });
    }

    fn apply_process_exit(&mut self, pid: u32) {
        if self.foreground_pid == Some(pid) {
            self.foreground_pid = None;
        }
        if self.candidate.as_ref().is_some_and(|c| c.pid == pid) {
            self.candidate = None;
        }
        self.tracked_games.remove(&pid);
    }

    fn seed_running_game(&mut self, game: ForegroundGameObservation, now: Instant) {
        if let Some(existing) = self.tracked_games.get_mut(&game.pid) {
            existing.name = game.name;
            existing.process_name = game.process_name;
            return;
        }
        if self.tracked_games.len() >= MAX_TRACKED_GAMES {
            return;
        }
        self.tracked_games.insert(
            game.pid,
            TrackedGameEntry {
                pid: game.pid,
                name: game.name,
                process_name: game.process_name,
                started_at: now,
                last_focused_at: now,
            },
        );
    }

    fn apply_media(&mut self, obs: Option<MediaListeningObservation>, now: Instant) {
        let Some(media) = obs else {
            self.music = None;
            return;
        };

        match media.state {
            MediaPlaybackState::Playing => {
                if let Some(cur) = &mut self.music
                    && cur.player_id == media.player_id
                {
                    // Preserve `started_at` when resuming from `PausedGrace` or advancing tracks
                    // on the same music player.
                    cur.display_name = media.display_name;
                    cur.state = MusicState::Playing;
                    return;
                }
                self.music = Some(TrackedMusicEntry {
                    player_id: media.player_id,
                    display_name: media.display_name,
                    state: MusicState::Playing,
                    started_at: now,
                });
            }
            MediaPlaybackState::Paused => {
                if let Some(cur) = &mut self.music
                    && cur.player_id == media.player_id
                {
                    cur.display_name = media.display_name;
                    if matches!(cur.state, MusicState::Playing) {
                        cur.state = MusicState::Paused { since: now };
                    }
                    return;
                }
                // Ignore pre-paused sessions that have never been observed actively playing.
                self.music = None;
            }
        }
    }

    fn advance_timers(&mut self, now: Instant) {
        if self.is_dormant() {
            return;
        }

        if let Some(cand) = &self.candidate
            && now >= cand.warming_since + GAME_WARMUP_DURATION
            && self.foreground_pid == Some(cand.pid)
        {
            let promoted = self.candidate.take().expect("checked above");
            if !self.tracked_games.contains_key(&promoted.pid)
                && self.tracked_games.len() >= MAX_TRACKED_GAMES
                && let Some(evict_pid) = self
                    .tracked_games
                    .values()
                    .min_by_key(|entry| (entry.last_focused_at, entry.pid))
                    .map(|entry| entry.pid)
            {
                self.tracked_games.remove(&evict_pid);
            }
            self.tracked_games.insert(
                promoted.pid,
                TrackedGameEntry {
                    pid: promoted.pid,
                    name: promoted.name,
                    process_name: promoted.process_name,
                    started_at: promoted.warming_since,
                    last_focused_at: now,
                },
            );
        }

        if let Some(music) = &self.music
            && let MusicState::Paused { since } = music.state
            && now >= since + MEDIA_PAUSE_GRACE
        {
            self.music = None;
        }
    }

    fn compute_desired(&self) -> Option<PublishedActivity> {
        if self.is_dormant() {
            return None;
        }

        if let Some(game) = self
            .tracked_games
            .values()
            .max_by_key(|entry| (entry.last_focused_at, entry.pid))
        {
            return Some(PublishedActivity {
                kind: ActivityKind::Playing,
                name: game.name.clone(),
                process_name: game.process_name.clone(),
                started_at: game.started_at,
            });
        }

        self.music.as_ref().map(|music| PublishedActivity {
            kind: ActivityKind::Listening,
            name: music.display_name.clone(),
            process_name: music.player_id.clone(),
            started_at: music.started_at,
        })
    }

    fn reconcile_publish(&mut self, now: Instant) -> Option<Option<PublishedActivity>> {
        let desired = self.compute_desired();
        if desired == self.published {
            self.pending_publish_at = None;
            return None;
        }

        // Urgent Bypass: clearing to `None` or entering `Dormant` bypasses throttle cooldown
        // immediately so private/idle state never lingers remotely.
        if desired.is_none() {
            self.published = None;
            self.last_publish_at = Some(now);
            self.pending_publish_at = None;
            return Some(None);
        }

        if let Some(last) = self.last_publish_at {
            let allow_at = last + PUBLISH_THROTTLE_WINDOW;
            if now < allow_at {
                self.pending_publish_at = Some(allow_at);
                return None;
            }
        }

        self.published = desired.clone();
        self.last_publish_at = Some(now);
        self.pending_publish_at = None;
        Some(desired)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(pid: u32, name: &str, exe: &str) -> ForegroundGameObservation {
        ForegroundGameObservation {
            pid,
            name: name.to_owned(),
            process_name: exe.to_owned(),
        }
    }

    fn music(player: &str, title: &str, state: MediaPlaybackState) -> MediaListeningObservation {
        MediaListeningObservation {
            player_id: player.to_owned(),
            display_name: title.to_owned(),
            state,
        }
    }

    #[test]
    fn brief_alt_tab_into_game_never_promotes_and_cancels_warmup() {
        let t0 = Instant::now();
        let mut fsm = ActivityFsm::new();

        assert_eq!(
            fsm.handle_signal(
                ActivitySignal::ForegroundChanged(Some(game(100, "Counter-Strike 2", "cs2.exe"))),
                t0,
            ),
            None
        );
        assert!(fsm.published().is_none());

        // Switching back to browser after 4s cancels warmup before 10s threshold.
        assert_eq!(
            fsm.handle_signal(
                ActivitySignal::ForegroundChanged(None),
                t0 + Duration::from_secs(4)
            ),
            None
        );
        assert_eq!(fsm.tick(t0 + Duration::from_secs(12)), None);
        assert!(fsm.published().is_none());
    }

    #[test]
    fn promoted_game_anchors_started_at_at_warmup_and_survives_alt_tab() {
        let t0 = Instant::now();
        let mut fsm = ActivityFsm::new();

        assert_eq!(
            fsm.handle_signal(
                ActivitySignal::ForegroundChanged(Some(game(101, "Elden Ring", "eldenring.exe"))),
                t0,
            ),
            None
        );
        let published = fsm
            .tick(t0 + GAME_WARMUP_DURATION)
            .expect("warmup completes")
            .expect("playing active");
        assert_eq!(published.kind, ActivityKind::Playing);
        assert_eq!(published.name, "Elden Ring");
        assert_eq!(published.started_at, t0);

        // Alt-Tab to Chrome (`None`): tracked PID 101 stays alive in Slot A.
        assert_eq!(
            fsm.handle_signal(
                ActivitySignal::ForegroundChanged(None),
                t0 + Duration::from_secs(40)
            ),
            None
        );
        assert_eq!(fsm.published().expect("still playing").name, "Elden Ring");

        // Exiting PID 101 clears immediately via Urgent Bypass (zero throttle delay).
        let cleared = fsm.handle_signal(
            ActivitySignal::GameProcessExited { pid: 101 },
            t0 + Duration::from_secs(41),
        );
        assert_eq!(cleared, Some(None));
        assert!(fsm.published().is_none());
    }

    #[test]
    fn dual_running_games_preserve_each_started_at_and_fall_back_on_close() {
        let t0 = Instant::now();
        let mut fsm = ActivityFsm::new();

        fsm.handle_signal(
            ActivitySignal::ForegroundChanged(Some(game(10, "Game A", "a.exe"))),
            t0,
        );
        let pub_a = fsm
            .tick(t0 + GAME_WARMUP_DURATION)
            .expect("A promoted")
            .expect("some A");
        assert_eq!(pub_a.name, "Game A");
        assert_eq!(pub_a.started_at, t0);

        // Second game launches at t0 + 20s and promotes at t0 + 30s (within 20s > 6s throttle).
        let t_b = t0 + Duration::from_secs(20);
        fsm.handle_signal(
            ActivitySignal::ForegroundChanged(Some(game(20, "Game B", "b.exe"))),
            t_b,
        );
        let pub_b = fsm
            .tick(t_b + GAME_WARMUP_DURATION)
            .expect("B promoted")
            .expect("some B");
        assert_eq!(pub_b.name, "Game B");
        assert_eq!(pub_b.started_at, t_b);

        // Closing Game B at t0 + 32s (only 2s after publish! cooldown < 6s):
        // throttle coalesces switching B -> A cleanly without violating rate limits.
        let t_close_b = t_b + GAME_WARMUP_DURATION + Duration::from_secs(2);
        assert_eq!(
            fsm.handle_signal(ActivitySignal::GameProcessExited { pid: 20 }, t_close_b),
            None
        );

        let fallback_a = fsm
            .tick(t_b + GAME_WARMUP_DURATION + PUBLISH_THROTTLE_WINDOW)
            .expect("throttled fallback flush")
            .expect("restored A");
        assert_eq!(fallback_a.name, "Game A");
        assert_eq!(fallback_a.started_at, t0);
    }

    #[test]
    fn game_shadows_music_without_resetting_music_and_pause_grace_retains_started_at() {
        let t0 = Instant::now();
        let mut fsm = ActivityFsm::new();

        // Start listening at t0.
        let m1 = fsm
            .handle_signal(
                ActivitySignal::MediaChanged(Some(music(
                    "spotify.exe",
                    "Track 1 - Artist",
                    MediaPlaybackState::Playing,
                ))),
                t0,
            )
            .expect("listening published")
            .expect("some listening");
        assert_eq!(m1.kind, ActivityKind::Listening);
        assert_eq!(m1.started_at, t0);

        // Pause at t0 + 10s: stays alive within 30s PausedGrace, retaining `t0`.
        assert_eq!(
            fsm.handle_signal(
                ActivitySignal::MediaChanged(Some(music(
                    "spotify.exe",
                    "Track 1 - Artist",
                    MediaPlaybackState::Paused,
                ))),
                t0 + Duration::from_secs(10),
            ),
            None
        );

        // Resume at t0 + 25s: preserves `started_at == t0`.
        assert_eq!(
            fsm.handle_signal(
                ActivitySignal::MediaChanged(Some(music(
                    "spotify.exe",
                    "Track 1 - Artist",
                    MediaPlaybackState::Playing,
                ))),
                t0 + Duration::from_secs(25),
            ),
            None
        );
        assert_eq!(fsm.published().expect("resumed").started_at, t0);

        // Pause again at t0 + 30s and let 30s grace expire -> Urgent Bypass clear!
        fsm.handle_signal(
            ActivitySignal::MediaChanged(Some(music(
                "spotify.exe",
                "Track 1 - Artist",
                MediaPlaybackState::Paused,
            ))),
            t0 + Duration::from_secs(30),
        );
        let expired = fsm.tick(t0 + Duration::from_secs(60));
        assert_eq!(expired, Some(None));
    }

    #[test]
    fn urgent_bypass_clears_immediately_on_lock_and_sleep_ignoring_cooldown() {
        let t0 = Instant::now();
        let mut fsm = ActivityFsm::new();

        // Publish listening immediately at t0 (starts 6s cooldown window).
        assert!(
            fsm.handle_signal(
                ActivitySignal::MediaChanged(Some(music(
                    "cloudmusic.exe",
                    "Song - Singer",
                    MediaPlaybackState::Playing,
                ))),
                t0,
            )
            .is_some()
        );

        // 1s later (`now < t0 + 6s`), screen locks: Urgent Bypass emits `None` immediately!
        let locked = fsm.handle_signal(
            ActivitySignal::SessionLockChanged(true),
            t0 + Duration::from_secs(1),
        );
        assert_eq!(locked, Some(None));

        // Sleep also keeps output `None` and clears tracked state.
        fsm.handle_signal(
            ActivitySignal::SessionLockChanged(false),
            t0 + Duration::from_secs(10),
        );
        fsm.handle_signal(
            ActivitySignal::ForegroundChanged(Some(game(77, "Hades", "Hades.exe"))),
            t0 + Duration::from_secs(11),
        );
        assert!(fsm.tick(t0 + Duration::from_secs(21)).is_some());
        assert_eq!(
            fsm.on_system_will_sleep(t0 + Duration::from_secs(22)),
            Some(None)
        );
        assert!(fsm.published().is_none());

        // Wake re-samples clean snapshot (no old PID 77 unless still in foreground).
        let after_wake =
            fsm.on_system_did_wake(ActivitySnapshot::default(), t0 + Duration::from_secs(100));
        assert_eq!(after_wake, None);
    }

    #[test]
    fn initial_paused_media_never_triggers_listening() {
        let t0 = Instant::now();
        let mut fsm = ActivityFsm::new();
        assert_eq!(
            fsm.handle_signal(
                ActivitySignal::MediaChanged(Some(music(
                    "spotify.exe",
                    "Old Paused Song",
                    MediaPlaybackState::Paused,
                ))),
                t0,
            ),
            None
        );
        assert!(fsm.published().is_none());
    }

    #[test]
    fn startup_snapshot_seeds_prelaunched_background_games_without_warmup() {
        let t0 = Instant::now();
        let mut fsm = ActivityFsm::new();
        let out = fsm
            .apply_snapshot(
                ActivitySnapshot {
                    foreground_game: None,
                    background_games: vec![game(
                        7592,
                        "Grand Theft Auto V Enhanced",
                        "gta5_enhanced.exe",
                    )],
                    media_listening: None,
                    session_locked: false,
                },
                t0,
            )
            .expect("background game published")
            .expect("playing active");
        assert_eq!(out.kind, ActivityKind::Playing);
        assert_eq!(out.name, "Grand Theft Auto V Enhanced");
        assert_eq!(out.started_at, t0);
    }
}
