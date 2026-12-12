//! Application state bridge connecting pure domain backends to GPUI entities.

pub mod pending;

pub use pending::{AdminResourceCache, PendingOp};

use crate::audio::{SoundCue, SoundEngine};
use crate::fonts::apply_global_font;
use crate::i18n::{AppLocale, set_app_locale};
use crate::model::*;
use crate::platform::{DesktopWindowHost, TraySupport, UiShellWindowHost};
use gpui_kit::component::{Theme, ThemeMode, WindowExt as _, notification::Notification};
use gpui_kit::{App, ClipboardItem, Context, Entity, Pixels, Point, SharedString, Task, Window};
use rust_i18n::t;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::Duration;

/// Active full-screen or modal overlay displayed over the main workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ActiveOverlay {
    /// No overlay active; show the main workspace or onboarding view.
    #[default]
    None,
    /// Add-server modal view (ServerCard paste or manual entry).
    AddServer,
    /// Client-local application settings overlay (audio, appearance, language, shortcuts).
    AppSettings(AppSettingsTab),
    /// Per-server account settings overlay (profile, avatar, password, sign-out).
    AccountSettings(AccountSettingsTab),
    /// Admin-only unified server administration settings overlay.
    ServerSettings(ServerSettingsTab),
}

/// Tabs inside the client-local App Settings overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AppSettingsTab {
    /// Client-local audio devices, voice capture, frame duration, and audio processing.
    #[default]
    Audio,
    /// Theme, UI language (`en` / `zh-CN`), and global shortcut bindings.
    Appearance,
}

/// Tabs inside the per-server Account Settings overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AccountSettingsTab {
    /// Server-scoped display nickname and avatar management.
    #[default]
    Profile,
    /// Server-scoped presence and activity visibility preferences.
    Privacy,
    /// Server-scoped password change and sign-out actions.
    Security,
}

/// Tabs inside the unified Server Settings overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ServerSettingsTab {
    /// Server metadata, security fingerprint, and ServerCard sharing.
    #[default]
    Overview,
    /// Channel groups, channels, and private ACL allowlists.
    Channels,
    /// User management table (rename, reset password, kick, ban, delete).
    Members,
    /// Registration invite creation and revocation.
    Invites,
    /// Roles, role bindings, permission matrix, and ownership transfer.
    Rbac,
    /// Server runtime metrics and load controller state.
    Metrics,
}

/// Active right-click member context menu anchored at the exact cursor click coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MemberContextMenu {
    /// Target user whose profile/audio controls are shown.
    pub user_id: SnowflakeId,
    /// Window-space cursor coordinates where the right-click occurred.
    pub position: Point<Pixels>,
    /// Whether to include extended directory details (presence, activity, voice channel jump).
    pub show_directory_details: bool,
}

/// Active right-click server rail context menu anchored at the cursor click coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct ServerContextMenu {
    /// Local server profile identifier targeted by the context menu.
    pub server_id: String,
    /// Window-space cursor coordinates where the right-click occurred.
    pub position: Point<Pixels>,
}

/// Active hover flyout anchored above one of the floating voice bar buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapsuleFlyout {
    /// Microphone device selector, push-to-talk switch, settings shortcut, and input gain slider.
    Mic,
    /// Speaker/headphone output device selector, settings shortcut, and playback volume slider.
    Speaker,
    /// Desktop audio source picker, cascading window list submenu, and capture volume slider.
    DesktopAudio,
    /// Audio enhancement quick toggles (AI noise cancellation, echo cancellation, AGC, NS).
    AudioProcessing,
    /// Live `voice.stats` telemetry diagnostic preview card.
    Signal,
}

/// Default simulated Stage-1 network round-trip latency in milliseconds so loading skeletons,
/// spinners, and progress indicators are immediately observable during UI iteration.
const DEFAULT_SIMULATED_LATENCY_MS: u64 = 600;

/// Central GPUI entity holding synchronized server snapshots and UI state.
pub struct AppStore {
    backend: Box<dyn ClientBackend>,
    window_host: Rc<dyn DesktopWindowHost>,
    servers: Vec<ServerProfile>,
    active_server_id: String,
    snapshot: Option<ServerSnapshot>,
    selected_channel_id: Option<SnowflakeId>,
    collapsed_groups: BTreeSet<SnowflakeId>,
    right_sidebar_open: bool,
    active_overlay: ActiveOverlay,
    member_menu: Option<MemberContextMenu>,
    member_menu_detail: Option<UserDetail>,
    server_menu: Option<ServerContextMenu>,
    capsule_flyout: Option<CapsuleFlyout>,
    desktop_other_sources_open: bool,
    desktop_trigger_hovered: bool,
    capsule_trigger_hovered: bool,
    capsule_panel_hovered: bool,
    capsule_submenu_hovered: bool,
    capsule_flyout_gen: u64,
    capsule_flyout_close_task: Option<Task<()>>,
    debug_panel_open: bool,
    theme_mode: ThemeMode,
    locale: AppLocale,
    close_window_behavior: CloseWindowBehavior,
    last_close_action: CloseWindowAction,
    close_dialog_open: bool,
    local_audio: LocalAudioSettings,
    input_devices: Vec<AudioDeviceEntry>,
    output_devices: Vec<AudioDeviceEntry>,
    desktop_audio_sources: Vec<DesktopAudioSourceEntry>,
    running_audio_windows: Vec<DesktopAudioSourceEntry>,
    sound: SoundEngine,
    user_audio: BTreeMap<SnowflakeId, LocalUserAudio>,
    server_activity_privacy: BTreeMap<String, ActivityPrivacy>,
    member_search_query: String,
    precondition_conflict: bool,
    created_invite_reveal: Option<CreatedInvite>,
    in_flight: BTreeSet<PendingOp>,
    in_flight_gen: u64,
    simulated_latency_ms: u64,
    avatar_upload_progress: Option<f32>,
    local_voice_validating: bool,
    initial_syncing_server: Option<String>,
    preview_workspace_skeleton: bool,
    preview_voice_validating: bool,
    admin_cache: AdminResourceCache,
    _sim_task: Option<Task<()>>,
}

impl AppStore {
    /// Constructs a new [`AppStore`] backed by `backend` with the default UI-shell window host.
    pub fn new(
        backend: Box<dyn ClientBackend>,
        initial_locale: AppLocale,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_with_host(backend, Rc::new(UiShellWindowHost), initial_locale, cx)
    }

    /// Constructs a new [`AppStore`] backed by `backend` and an injected [`DesktopWindowHost`],
    /// then starts the background tick loop.
    pub fn new_with_host(
        backend: Box<dyn ClientBackend>,
        window_host: Rc<dyn DesktopWindowHost>,
        initial_locale: AppLocale,
        cx: &mut Context<Self>,
    ) -> Self {
        let servers = backend.list_servers();
        let active_server_id = servers
            .first()
            .map(|srv| srv.id.clone())
            .unwrap_or_default();
        let snapshot = backend.snapshot(&active_server_id);
        let selected_channel_id = snapshot
            .as_ref()
            .and_then(|snap| snap.local_voice_channel_id());

        let mut store = Self {
            backend,
            window_host,
            servers,
            active_server_id,
            snapshot,
            selected_channel_id,
            collapsed_groups: BTreeSet::new(),
            right_sidebar_open: true,
            active_overlay: ActiveOverlay::None,
            member_menu: None,
            member_menu_detail: None,
            server_menu: None,
            capsule_flyout: None,
            desktop_other_sources_open: false,
            desktop_trigger_hovered: false,
            capsule_trigger_hovered: false,
            capsule_panel_hovered: false,
            capsule_submenu_hovered: false,
            capsule_flyout_gen: 0,
            capsule_flyout_close_task: None,
            debug_panel_open: false,
            theme_mode: ThemeMode::Dark,
            locale: initial_locale,
            close_window_behavior: CloseWindowBehavior::default(),
            last_close_action: CloseWindowAction::default(),
            close_dialog_open: false,
            local_audio: LocalAudioSettings::default(),
            input_devices: AudioDeviceEntry::default_input_devices(),
            output_devices: AudioDeviceEntry::default_output_devices(),
            desktop_audio_sources: DesktopAudioSourceEntry::default_primary_sources(),
            running_audio_windows: DesktopAudioSourceEntry::default_running_windows(),
            sound: SoundEngine::new(),
            user_audio: BTreeMap::new(),
            server_activity_privacy: BTreeMap::new(),
            member_search_query: String::new(),
            precondition_conflict: false,
            created_invite_reveal: None,
            in_flight: BTreeSet::new(),
            in_flight_gen: 0,
            simulated_latency_ms: DEFAULT_SIMULATED_LATENCY_MS,
            avatar_upload_progress: None,
            local_voice_validating: false,
            initial_syncing_server: None,
            preview_workspace_skeleton: false,
            preview_voice_validating: false,
            admin_cache: AdminResourceCache::default(),
            _sim_task: None,
        };

        // Start a lightweight GPUI foreground timer to animate speaking pulses and voice stats.
        let task = cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(1200))
                    .await;
                let updated = weak.update(cx, |this, cx| {
                    let server_id = this.active_server_id.clone();
                    if this.backend.tick(&server_id) {
                        this.sync_from_backend();
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
        });
        store._sim_task = Some(task);
        store
    }

    // Refreshes cached server profiles and active snapshot from the backend while preserving
    // cold-start skeleton state until initial server synchronization completes.
    fn sync_from_backend(&mut self) {
        self.servers = self.backend.list_servers();
        if self.initial_syncing_server.as_deref() == Some(self.active_server_id.as_str()) {
            self.snapshot = None;
            return;
        }
        self.snapshot = self.backend.snapshot(&self.active_server_id);
        if let Some(selected) = self.selected_channel_id
            && self
                .snapshot
                .as_ref()
                .is_none_or(|snap| snap.channel_by_id(selected).is_none())
        {
            self.selected_channel_id = None;
        }
    }

    // Refreshes already-loaded administrative cache entries after a mutation so tables update
    // immediately without flashing back into initial loading skeletons.
    fn refresh_loaded_admin_cache_sync(&mut self) {
        let server_id = self.active_server_id.clone();
        if self.admin_cache.users.data().is_some() {
            match self.backend.list_users(&server_id) {
                Ok(data) => self.admin_cache.users = AsyncResource::Ready(data),
                Err(err) => self.admin_cache.users = AsyncResource::Error(err),
            }
        }
        if self.admin_cache.invites.data().is_some() {
            match self.backend.list_invites(&server_id) {
                Ok(data) => self.admin_cache.invites = AsyncResource::Ready(data),
                Err(err) => self.admin_cache.invites = AsyncResource::Error(err),
            }
        }
        if self.admin_cache.bindings.data().is_some() {
            match self.backend.list_bindings(&server_id) {
                Ok(data) => self.admin_cache.bindings = AsyncResource::Ready(data),
                Err(err) => self.admin_cache.bindings = AsyncResource::Error(err),
            }
        }
        if self.admin_cache.metrics.data().is_some() {
            match self.backend.get_metrics(&server_id) {
                Ok(data) => self.admin_cache.metrics = AsyncResource::Ready(data),
                Err(err) => self.admin_cache.metrics = AsyncResource::Error(err),
            }
        }

        let perm_scopes: Vec<ScopeRef> = self
            .admin_cache
            .perm_configs
            .iter()
            .filter_map(|(&scope, res)| res.data().map(|_| scope))
            .collect();
        for scope in perm_scopes {
            match self.backend.get_permission_config(&server_id, scope) {
                Ok(cfg) => {
                    self.admin_cache
                        .perm_configs
                        .insert(scope, AsyncResource::Ready(cfg));
                }
                Err(err) => {
                    self.admin_cache
                        .perm_configs
                        .insert(scope, AsyncResource::Error(err));
                }
            }
        }

        let mute_keys: Vec<(ScopeRef, Option<MuteKind>)> = self
            .admin_cache
            .mutes
            .iter()
            .filter_map(|(&key, res)| res.data().map(|_| key))
            .collect();
        for (scope, kind_filter) in mute_keys {
            match self.backend.list_mutes(&server_id, scope, kind_filter) {
                Ok(list) => {
                    self.admin_cache
                        .mutes
                        .insert((scope, kind_filter), AsyncResource::Ready(list));
                }
                Err(err) => {
                    self.admin_cache
                        .mutes
                        .insert((scope, kind_filter), AsyncResource::Error(err));
                }
            }
        }

        let group_ids: Vec<SnowflakeId> = self
            .admin_cache
            .group_access
            .iter()
            .filter_map(|(&gid, res)| res.data().map(|_| gid))
            .collect();
        for gid in group_ids {
            match self.backend.list_group_access(&server_id, gid) {
                Ok(entries) => {
                    self.admin_cache
                        .group_access
                        .insert(gid, AsyncResource::Ready(entries));
                }
                Err(AppError::NotFound) => {
                    self.admin_cache.group_access.remove(&gid);
                }
                Err(err) => {
                    self.admin_cache
                        .group_access
                        .insert(gid, AsyncResource::Error(err));
                }
            }
        }

        let channel_ids: Vec<SnowflakeId> = self
            .admin_cache
            .channel_access
            .iter()
            .filter_map(|(&cid, res)| res.data().map(|_| cid))
            .collect();
        for cid in channel_ids {
            match self.backend.list_channel_access(&server_id, cid) {
                Ok(entries) => {
                    self.admin_cache
                        .channel_access
                        .insert(cid, AsyncResource::Ready(entries));
                }
                Err(AppError::NotFound) => {
                    self.admin_cache.channel_access.remove(&cid);
                }
                Err(err) => {
                    self.admin_cache
                        .channel_access
                        .insert(cid, AsyncResource::Error(err));
                }
            }
        }
    }

    // Cancels all pending async operations and clears transient loading states across server
    // transitions, logouts, or hard fixture resets.
    fn reset_async_state(&mut self) {
        self.in_flight_gen = self.in_flight_gen.wrapping_add(1);
        self.in_flight.clear();
        self.avatar_upload_progress = None;
        self.local_voice_validating = false;
        self.initial_syncing_server = None;
        self.admin_cache.clear();
    }

    // Runs an asynchronous write operation guarded by `op` in `in_flight` and `in_flight_gen`.
    // When `simulated_latency_ms == 0`, executes synchronously so tests and instant mode work
    // without extra timer hops; otherwise delays execution and triggers a full window refresh so
    // button spinners and modal footers stay synchronized.
    fn run_delayed_op(
        &mut self,
        op: PendingOp,
        window: &mut Window,
        cx: &mut Context<Self>,
        apply: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if !self.in_flight.insert(op.clone()) {
            return;
        }
        let delay_ms = self.simulated_latency_ms;
        if delay_ms == 0 {
            apply(self, window, cx);
            self.in_flight.remove(&op);
            cx.notify();
            window.refresh();
            return;
        }

        let generation = self.in_flight_gen;
        cx.notify();
        window.refresh();
        cx.spawn_in(window, async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay_ms))
                .await;
            let _ = weak.update_in(cx, |this, window, cx| {
                let active = this.in_flight.remove(&op);
                if !active || this.in_flight_gen != generation {
                    cx.notify();
                    window.refresh();
                    return;
                }
                apply(this, window, cx);
                cx.notify();
                window.refresh();
            });
        })
        .detach();
    }

    /// Returns all saved community server profiles.
    pub fn servers(&self) -> &[ServerProfile] {
        &self.servers
    }

    /// Returns the active server local ID.
    pub fn active_server_id(&self) -> &str {
        &self.active_server_id
    }

    /// Returns the currently selected server profile, if present.
    pub fn active_server(&self) -> Option<&ServerProfile> {
        self.servers
            .iter()
            .find(|srv| srv.id == self.active_server_id)
    }

    /// Returns the synchronized snapshot for the active server when authenticated.
    pub fn snapshot(&self) -> Option<&ServerSnapshot> {
        self.snapshot.as_ref()
    }

    /// Returns the currently previewed/focused channel ID in the center stage.
    pub fn selected_channel_id(&self) -> Option<SnowflakeId> {
        self.selected_channel_id
    }

    /// Returns whether `group_id` is collapsed in the channel tree.
    pub fn is_group_collapsed(&self, group_id: SnowflakeId) -> bool {
        self.collapsed_groups.contains(&group_id)
    }

    /// Returns whether the right member directory sidebar is open.
    pub fn right_sidebar_open(&self) -> bool {
        self.right_sidebar_open
    }

    /// Returns the currently active overlay view.
    pub fn active_overlay(&self) -> ActiveOverlay {
        self.active_overlay
    }

    /// Returns whether the Stage-1 UI Debug Panel is open.
    pub fn debug_panel_open(&self) -> bool {
        self.debug_panel_open
    }

    /// Returns whether the active backend exposes debug controls.
    pub fn has_debug_controls(&self) -> bool {
        self.backend.debug_state(&self.active_server_id).is_some()
    }

    /// Returns the current mock debug simulation state, if supported.
    pub fn debug_state(&self) -> Option<DebugSimulationState> {
        self.backend.debug_state(&self.active_server_id)
    }

    /// Returns whether `op` is currently executing asynchronously.
    pub fn is_pending(&self, op: &PendingOp) -> bool {
        self.in_flight.contains(op)
    }

    /// Returns the voice channel ID currently being joined over HTTP, if any.
    pub fn joining_voice_channel_id(&self) -> Option<SnowflakeId> {
        self.in_flight.iter().find_map(|op| match op {
            PendingOp::VoiceJoin(cid) => Some(*cid),
            _ => None,
        })
    }

    /// Returns `true` while any voice join or switch request is in flight.
    pub fn is_joining_voice(&self) -> bool {
        self.joining_voice_channel_id().is_some()
    }

    /// Returns `true` when the UDP voice path is actively validating (`VoiceStatus::Joining`).
    pub fn is_voice_validating(&self) -> bool {
        self.preview_voice_validating
            || self.local_voice_validating
            || self
                .snapshot
                .as_ref()
                .is_some_and(|snap| snap.voice_stage == VoiceConnectionStage::ValidatingPath)
    }

    /// Returns `true` when the active server is completing initial cold-start snapshot sync.
    pub fn is_initial_syncing(&self) -> bool {
        self.initial_syncing_server.as_deref() == Some(self.active_server_id.as_str())
    }

    /// Returns `true` when the main workspace should render the 3-column loading skeleton.
    pub fn show_workspace_skeleton(&self) -> bool {
        if self.preview_workspace_skeleton || self.is_initial_syncing() {
            return true;
        }
        self.snapshot.is_none()
            && self.active_server().is_some_and(|p| {
                matches!(
                    p.connection,
                    ServerConnectionState::Syncing | ServerConnectionState::Reconnecting
                )
            })
    }

    /// Returns the determinate avatar upload percentage (`0.0..=100.0`) while uploading.
    pub fn avatar_upload_progress(&self) -> Option<f32> {
        self.avatar_upload_progress
    }

    /// Returns the configured Stage-1 simulated network latency in milliseconds.
    pub fn simulated_latency_ms(&self) -> u64 {
        self.simulated_latency_ms
    }

    /// Updates the Stage-1 simulated network latency in milliseconds (`0` disables delay).
    pub fn set_simulated_latency_ms(&mut self, ms: u64, cx: &mut Context<Self>) {
        self.simulated_latency_ms = ms;
        cx.notify();
    }

    /// Returns whether the Debug Panel workspace skeleton preview override is active.
    pub fn preview_workspace_skeleton(&self) -> bool {
        self.preview_workspace_skeleton
    }

    /// Toggles the Debug Panel workspace skeleton preview override.
    pub fn toggle_preview_workspace_skeleton(&mut self, cx: &mut Context<Self>) {
        self.preview_workspace_skeleton = !self.preview_workspace_skeleton;
        cx.notify();
    }

    /// Returns whether the Debug Panel voice path validation preview override is active.
    pub fn preview_voice_validating(&self) -> bool {
        self.preview_voice_validating
    }

    /// Toggles the Debug Panel voice path validation preview override.
    pub fn toggle_preview_voice_validating(&mut self, cx: &mut Context<Self>) {
        self.preview_voice_validating = !self.preview_voice_validating;
        cx.notify();
    }

    /// Returns the active UI theme mode.
    pub fn theme_mode(&self) -> ThemeMode {
        self.theme_mode
    }

    /// Returns the active UI locale.
    pub fn locale(&self) -> AppLocale {
        self.locale
    }

    /// Returns the injected platform window/tray host boundary.
    pub fn window_host(&self) -> Rc<dyn DesktopWindowHost> {
        self.window_host.clone()
    }

    /// Reports the active platform tray capability.
    #[allow(dead_code)]
    pub fn tray_support(&self) -> TraySupport {
        self.window_host.tray_support()
    }

    /// Returns the configured behavior when closing the main desktop window.
    pub fn close_window_behavior(&self) -> CloseWindowBehavior {
        self.close_window_behavior
    }

    /// Updates the configured main-window close behavior preference.
    pub fn set_close_window_behavior(
        &mut self,
        behavior: CloseWindowBehavior,
        cx: &mut Context<Self>,
    ) {
        self.close_window_behavior = behavior;
        match behavior {
            CloseWindowBehavior::HideToTray => {
                self.last_close_action = CloseWindowAction::HideToTray;
            }
            CloseWindowBehavior::Quit => {
                self.last_close_action = CloseWindowAction::Quit;
            }
            CloseWindowBehavior::Ask => {}
        }
        cx.notify();
    }

    /// Returns the last action selected in the close confirmation dialog.
    pub fn last_close_action(&self) -> CloseWindowAction {
        self.last_close_action
    }

    /// Returns whether the close confirmation dialog is currently tracked as open.
    pub fn close_dialog_open(&self) -> bool {
        self.close_dialog_open
    }

    /// Marks whether the close confirmation dialog is currently open.
    pub fn set_close_dialog_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.close_dialog_open != open {
            self.close_dialog_open = open;
            cx.notify();
        }
    }

    /// Records the user's confirmed close-dialog choice and optionally persists it so future
    /// window close requests execute without prompting.
    pub fn record_close_choice(
        &mut self,
        action: CloseWindowAction,
        remember: bool,
        cx: &mut Context<Self>,
    ) {
        self.last_close_action = action;
        self.close_window_behavior = self
            .close_window_behavior
            .apply_dialog_choice(action, remember);
        self.close_dialog_open = false;
        cx.notify();
    }

    /// Returns client-local audio settings.
    pub fn local_audio(&self) -> &LocalAudioSettings {
        &self.local_audio
    }

    /// Returns the dynamic list of client-local microphone input endpoints.
    pub fn input_devices(&self) -> &[AudioDeviceEntry] {
        &self.input_devices
    }

    /// Returns the dynamic list of client-local speaker/headphone output endpoints.
    pub fn output_devices(&self) -> &[AudioDeviceEntry] {
        &self.output_devices
    }

    /// Returns the dynamic list of primary desktop audio capture sources.
    pub fn desktop_audio_sources(&self) -> &[DesktopAudioSourceEntry] {
        &self.desktop_audio_sources
    }

    /// Returns the dynamic list of running OS application windows eligible for process loopback.
    pub fn running_audio_windows(&self) -> &[DesktopAudioSourceEntry] {
        &self.running_audio_windows
    }

    /// Replaces the enumerated input device list (for AudioKit hot-plug updates) and falls back
    /// to [`SYSTEM_DEFAULT_DEVICE_ID`] if the previously selected hardware device vanished.
    #[allow(dead_code)]
    pub fn set_input_devices(&mut self, devices: Vec<AudioDeviceEntry>, cx: &mut Context<Self>) {
        self.input_devices = devices;
        if !self
            .input_devices
            .iter()
            .any(|dev| dev.id == self.local_audio.input_device)
        {
            self.local_audio.input_device = SYSTEM_DEFAULT_DEVICE_ID.to_string();
        }
        cx.notify();
    }

    /// Replaces the enumerated output device list (for AudioKit hot-plug updates) and falls back
    /// to [`SYSTEM_DEFAULT_DEVICE_ID`] if the previously selected hardware device vanished.
    #[allow(dead_code)]
    pub fn set_output_devices(&mut self, devices: Vec<AudioDeviceEntry>, cx: &mut Context<Self>) {
        self.output_devices = devices;
        if !self
            .output_devices
            .iter()
            .any(|dev| dev.id == self.local_audio.output_device)
        {
            self.local_audio.output_device = SYSTEM_DEFAULT_DEVICE_ID.to_string();
        }
        cx.notify();
    }

    /// Replaces the enumerated running-window loopback targets (for Desktop OS Adapter updates)
    /// and stops sharing if the actively captured window exited.
    #[allow(dead_code)]
    pub fn set_running_audio_windows(
        &mut self,
        windows: Vec<DesktopAudioSourceEntry>,
        cx: &mut Context<Self>,
    ) {
        self.running_audio_windows = windows;
        if let Some(active_id) = self.local_audio.desktop_source.as_deref() {
            let still_present = self
                .desktop_audio_sources
                .iter()
                .chain(self.running_audio_windows.iter())
                .any(|src| src.id == active_id);
            if !still_present {
                self.local_audio.desktop_source = None;
                self.local_audio.local_desktop_audio_sharing = false;
            }
        }
        cx.notify();
    }

    /// Returns client-local per-user voice mix controls for `user_id`.
    pub fn user_audio(&self, user_id: SnowflakeId) -> LocalUserAudio {
        self.user_audio.get(&user_id).copied().unwrap_or_default()
    }

    /// Returns the current member directory search query.
    pub fn member_search_query(&self) -> &str {
        &self.member_search_query
    }

    /// Returns `true` if a `412 PreconditionFailed` banner is active in Server Settings.
    pub fn precondition_conflict(&self) -> bool {
        self.precondition_conflict
    }

    /// Returns the pending one-time created invite awaiting user dismissal.
    pub fn created_invite_reveal(&self) -> Option<&CreatedInvite> {
        self.created_invite_reveal.as_ref()
    }

    /// Dismisses the one-time invite plaintext dialog.
    pub fn clear_created_invite_reveal(&mut self, cx: &mut Context<Self>) {
        self.created_invite_reveal = None;
        cx.notify();
    }

    /// Clears the 412 precondition conflict banner and asynchronously reloads latest state.
    pub fn reload_after_conflict(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run_delayed_op(PendingOp::ReloadConflict, window, cx, |this, _, _| {
            this.precondition_conflict = false;
            this.admin_cache.clear();
            this.sync_from_backend();
            // Close admin-only Server Administration if rights were revoked concurrently.
            if matches!(this.active_overlay, ActiveOverlay::ServerSettings(_))
                && !this
                    .snapshot
                    .as_ref()
                    .is_some_and(ServerSnapshot::has_any_management_permission)
            {
                this.active_overlay = ActiveOverlay::None;
            }
        });
    }

    /// Switches the active server entry, displaying the workspace skeleton while loading an
    /// authenticated server's initial snapshot when simulated latency is enabled.
    pub fn select_server(&mut self, server_id: String, cx: &mut Context<Self>) {
        if self.active_server_id == server_id && self.active_overlay == ActiveOverlay::None {
            if self.selected_channel_id.take().is_some() {
                cx.notify();
            }
            return;
        }
        self.active_server_id = server_id.clone();
        self.active_overlay = ActiveOverlay::None;
        self.member_menu = None;
        self.member_menu_detail = None;
        self.server_menu = None;
        self.clear_capsule_flyout_state();
        self.precondition_conflict = false;
        self.created_invite_reveal = None;
        self.reset_async_state();

        let target_has_workspace = self.backend.snapshot(&server_id).is_some()
            && self
                .backend
                .list_servers()
                .iter()
                .find(|s| s.id == server_id)
                .is_some_and(|p| {
                    matches!(
                        p.connection,
                        ServerConnectionState::Ready
                            | ServerConnectionState::Syncing
                            | ServerConnectionState::Reconnecting
                    )
                });

        if target_has_workspace && self.simulated_latency_ms > 0 {
            let generation = self.in_flight_gen;
            let delay_ms = self.simulated_latency_ms;
            self.initial_syncing_server = Some(server_id.clone());
            self.servers = self.backend.list_servers();
            self.snapshot = None;
            self.selected_channel_id = None;
            cx.notify();

            cx.spawn(async move |weak, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(delay_ms))
                    .await;
                let _ = weak.update(cx, |this, cx| {
                    if this.in_flight_gen != generation || this.active_server_id != server_id {
                        return;
                    }
                    this.initial_syncing_server = None;
                    this.sync_from_backend();
                    this.selected_channel_id = this
                        .snapshot
                        .as_ref()
                        .and_then(|snap| snap.local_voice_channel_id());
                    cx.notify();
                });
            })
            .detach();
            return;
        }

        self.sync_from_backend();
        self.selected_channel_id = self
            .snapshot
            .as_ref()
            .and_then(|snap| snap.local_voice_channel_id());
        cx.notify();
    }

    /// Selects a channel to preview or focus in the center stage without changing voice.
    ///
    /// Automatically expands the channel's parent group in the left sidebar if it was collapsed,
    /// so jumping to a channel from the title bar or floating voice capsule reveals it in context.
    pub fn select_channel(&mut self, channel_id: Option<SnowflakeId>, cx: &mut Context<Self>) {
        self.selected_channel_id = channel_id;
        if let Some(ch_id) = channel_id
            && let Some(group_id) = self
                .snapshot
                .as_ref()
                .and_then(|snap| snap.channel_by_id(ch_id))
                .and_then(|ch| ch.group_id)
        {
            self.collapsed_groups.remove(&group_id);
        }
        cx.notify();
    }

    /// Toggles collapsed state for a channel group in the left sidebar.
    pub fn toggle_group_collapsed(&mut self, group_id: SnowflakeId, cx: &mut Context<Self>) {
        if !self.collapsed_groups.remove(&group_id) {
            self.collapsed_groups.insert(group_id);
        }
        cx.notify();
    }

    /// Toggles visibility of the right-hand member directory.
    pub fn toggle_right_sidebar(&mut self, cx: &mut Context<Self>) {
        self.right_sidebar_open = !self.right_sidebar_open;
        cx.notify();
    }

    /// Opens or closes an application overlay view.
    pub fn set_overlay(&mut self, overlay: ActiveOverlay, cx: &mut Context<Self>) {
        self.active_overlay = overlay;
        self.member_menu = None;
        self.member_menu_detail = None;
        self.server_menu = None;
        self.clear_capsule_flyout_state();
        self.precondition_conflict = false;
        cx.notify();
    }

    // Resets hover flyout state and cancels any pending grace-close timer without notifying.
    fn clear_capsule_flyout_state(&mut self) {
        self.capsule_flyout = None;
        self.desktop_other_sources_open = false;
        self.capsule_trigger_hovered = false;
        self.capsule_panel_hovered = false;
        self.capsule_submenu_hovered = false;
        self.capsule_flyout_gen = self.capsule_flyout_gen.wrapping_add(1);
        self.capsule_flyout_close_task = None;
    }

    /// Returns the currently open floating voice bar hover flyout, if any.
    pub fn capsule_flyout(&self) -> Option<CapsuleFlyout> {
        self.capsule_flyout
    }

    /// Returns whether the cascading "Other Sources" submenu inside the desktop-audio flyout is open.
    pub fn desktop_other_sources_open(&self) -> bool {
        self.desktop_other_sources_open
    }

    /// Tracks whether the pointer is over the click-opened desktop-audio trigger button.
    pub fn set_desktop_trigger_hovered(&mut self, hovered: bool) {
        self.desktop_trigger_hovered = hovered;
    }

    /// Returns whether the pointer is over the click-opened desktop-audio trigger button.
    pub fn is_desktop_trigger_hovered(&self) -> bool {
        self.desktop_trigger_hovered
    }

    /// Returns whether the pointer is over the cascading desktop-audio window submenu.
    pub fn is_capsule_submenu_hovered(&self) -> bool {
        self.capsule_submenu_hovered
    }

    /// Opens or closes the click-triggered desktop-audio source picker popup.
    pub fn toggle_desktop_audio_flyout(&mut self, cx: &mut Context<Self>) {
        self.capsule_flyout_gen = self.capsule_flyout_gen.wrapping_add(1);
        self.capsule_flyout_close_task = None;
        self.desktop_other_sources_open = false;
        self.capsule_panel_hovered = false;
        self.capsule_submenu_hovered = false;
        if self.capsule_flyout == Some(CapsuleFlyout::DesktopAudio) {
            self.capsule_flyout = None;
        } else {
            self.capsule_trigger_hovered = false;
            self.capsule_flyout = Some(CapsuleFlyout::DesktopAudio);
        }
        cx.notify();
    }

    /// Updates pointer hover state for a floating voice bar trigger button.
    pub fn set_capsule_trigger_hovered(
        &mut self,
        flyout: CapsuleFlyout,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        if hovered {
            self.capsule_trigger_hovered = true;
            self.capsule_flyout_gen = self.capsule_flyout_gen.wrapping_add(1);
            self.capsule_flyout_close_task = None;
            let changed = self.capsule_flyout != Some(flyout);
            if changed {
                self.capsule_panel_hovered = false;
                self.capsule_submenu_hovered = false;
                if flyout != CapsuleFlyout::DesktopAudio {
                    self.desktop_other_sources_open = false;
                }
            }
            self.capsule_flyout = Some(flyout);
            if changed {
                cx.notify();
            }
        } else if self.capsule_flyout == Some(flyout) {
            self.capsule_trigger_hovered = false;
            self.maybe_schedule_close_capsule_flyout(cx);
        }
    }

    /// Updates pointer hover state for the open floating voice bar flyout surface.
    pub fn set_capsule_panel_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        self.capsule_panel_hovered = hovered;
        if hovered {
            self.capsule_flyout_gen = self.capsule_flyout_gen.wrapping_add(1);
            self.capsule_flyout_close_task = None;
        } else {
            self.maybe_schedule_close_capsule_flyout(cx);
        }
    }

    /// Updates pointer hover state for the cascading desktop-audio window submenu.
    pub fn set_capsule_submenu_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        self.capsule_submenu_hovered = hovered;
        if hovered {
            self.capsule_flyout_gen = self.capsule_flyout_gen.wrapping_add(1);
            self.capsule_flyout_close_task = None;
        } else {
            self.maybe_schedule_close_capsule_flyout(cx);
        }
    }

    // Schedules dismissal only when pointer is outside the trigger, flyout, and nested submenu.
    fn maybe_schedule_close_capsule_flyout(&mut self, cx: &mut Context<Self>) {
        if self.capsule_flyout.is_none()
            || self.capsule_flyout == Some(CapsuleFlyout::DesktopAudio)
            || self.capsule_trigger_hovered
            || self.capsule_panel_hovered
            || self.capsule_submenu_hovered
        {
            return;
        }
        self.capsule_flyout_gen = self.capsule_flyout_gen.wrapping_add(1);
        let generation = self.capsule_flyout_gen;
        let task = cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(220))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.capsule_flyout_gen == generation
                    && !this.capsule_trigger_hovered
                    && !this.capsule_panel_hovered
                    && !this.capsule_submenu_hovered
                    && this.capsule_flyout.is_some()
                {
                    this.clear_capsule_flyout_state();
                    cx.notify();
                }
            });
        });
        self.capsule_flyout_close_task = Some(task);
    }

    /// Immediately dismisses any open floating voice bar hover flyout.
    pub fn close_capsule_flyout(&mut self, cx: &mut Context<Self>) {
        if self.capsule_flyout.is_some() || self.desktop_other_sources_open {
            self.clear_capsule_flyout_state();
            cx.notify();
        }
    }

    /// Opens or closes the cascading running-windows submenu inside the desktop-audio flyout.
    pub fn set_desktop_other_sources_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.capsule_flyout_gen = self.capsule_flyout_gen.wrapping_add(1);
        self.capsule_flyout_close_task = None;
        if !open {
            self.capsule_submenu_hovered = false;
        }
        if self.desktop_other_sources_open != open {
            self.desktop_other_sources_open = open;
            cx.notify();
        }
    }

    /// Returns the currently open right-click member context menu, if any.
    pub fn member_menu(&self) -> Option<MemberContextMenu> {
        self.member_menu
    }

    /// Returns cached detailed member metadata for `user_id` without issuing any backend read
    /// during `render()`.
    pub fn cached_user_detail(&self, user_id: SnowflakeId) -> Option<&UserDetail> {
        if let Some(users) = self.admin_cache.users.data()
            && let Some(detail) = users.iter().find(|u| u.id == user_id)
        {
            return Some(detail);
        }
        self.member_menu_detail
            .as_ref()
            .filter(|detail| detail.id == user_id)
    }

    /// Opens or repositions the right-click member context menu at the cursor click position,
    /// caching target moderation metadata once on click instead of inside `render()`.
    pub fn open_member_menu(&mut self, menu: MemberContextMenu, cx: &mut Context<Self>) {
        let can_read = self
            .snapshot
            .as_ref()
            .is_some_and(|s| s.has_server_perm(Permission::UserRead));
        self.member_menu_detail = if can_read {
            if let Some(users) = self.admin_cache.users.data() {
                users.iter().find(|u| u.id == menu.user_id).cloned()
            } else {
                self.backend
                    .list_users(&self.active_server_id)
                    .ok()
                    .and_then(|users| users.into_iter().find(|u| u.id == menu.user_id))
            }
        } else {
            None
        };
        self.server_menu = None;
        self.member_menu = Some(menu);
        cx.notify();
    }

    /// Dismisses any open right-click member context menu.
    pub fn close_member_menu(&mut self, cx: &mut Context<Self>) {
        if self.member_menu.take().is_some() {
            self.member_menu_detail = None;
            cx.notify();
        }
    }

    /// Returns the currently open right-click server rail context menu, if any.
    pub fn server_menu(&self) -> Option<&ServerContextMenu> {
        self.server_menu.as_ref()
    }

    /// Opens or repositions the right-click server rail context menu at the cursor coordinates.
    pub fn open_server_menu(&mut self, menu: ServerContextMenu, cx: &mut Context<Self>) {
        self.member_menu = None;
        self.member_menu_detail = None;
        self.clear_capsule_flyout_state();
        self.server_menu = Some(menu);
        cx.notify();
    }

    /// Dismisses any open right-click server rail context menu.
    pub fn close_server_menu(&mut self, cx: &mut Context<Self>) {
        if self.server_menu.take().is_some() {
            cx.notify();
        }
    }

    /// Toggles the Stage-1 UI Debug Panel.
    pub fn toggle_debug_panel(&mut self, cx: &mut Context<Self>) {
        self.debug_panel_open = !self.debug_panel_open;
        cx.notify();
    }

    /// Updates the live member directory nickname filter.
    pub fn set_member_search_query(&mut self, query: String, cx: &mut Context<Self>) {
        self.member_search_query = query;
        cx.notify();
    }

    /// Switches GPUI theme mode between Dark and Light immediately.
    pub fn set_theme_mode(&mut self, mode: ThemeMode, cx: &mut Context<Self>) {
        self.theme_mode = mode;
        Theme::change(mode, None, cx);
        apply_global_font(cx);
        cx.notify();
    }

    /// Switches application and `gpui-component` locale immediately without restart.
    pub fn set_locale(&mut self, locale: AppLocale, cx: &mut Context<Self>) {
        self.locale = locale;
        set_app_locale(locale);
        cx.refresh_windows();
        cx.notify();
    }

    /// Toggles local microphone mute via the 4-state voice mute matrix (opening the mic
    /// automatically undeafens speakers).
    pub fn toggle_local_mic(&mut self, cx: &mut Context<Self>) {
        self.local_audio.mute_state = self.local_audio.mute_state.toggle_mic();
        if self.local_audio.is_mic_muted() {
            self.play_cue(SoundCue::MicMute);
        } else {
            self.play_cue(SoundCue::MicUnmute);
        }
        cx.notify();
    }

    /// Toggles local speaker deafen via the 4-state voice mute matrix (deafening saves the prior
    /// mic state and undeafening restores it).
    pub fn toggle_local_deafen(&mut self, cx: &mut Context<Self>) {
        self.local_audio.mute_state = self.local_audio.mute_state.toggle_deafen();
        if self.local_audio.is_deafened() {
            self.play_cue(SoundCue::SpeakerDeafen);
        } else {
            self.play_cue(SoundCue::SpeakerUndeafen);
        }
        cx.notify();
    }

    // Plays a local UI sound cue scaled by the current output volume setting.
    fn play_cue(&self, cue: SoundCue) {
        self.sound.play(cue, self.local_audio.output_volume);
    }

    /// Starts or switches local desktop audio capture (UDP stream type 2) to `source`.
    pub fn start_local_desktop_audio(&mut self, source: impl Into<String>, cx: &mut Context<Self>) {
        self.local_audio.desktop_source = Some(source.into());
        self.local_audio.local_desktop_audio_sharing = true;
        cx.notify();
    }

    /// Stops local desktop audio capture and clears the active source selection.
    pub fn stop_local_desktop_audio(&mut self, cx: &mut Context<Self>) {
        self.local_audio.desktop_source = None;
        self.local_audio.local_desktop_audio_sharing = false;
        cx.notify();
    }

    /// Updates client-local audio preferences.
    pub fn update_local_audio(
        &mut self,
        f: impl FnOnce(&mut LocalAudioSettings),
        cx: &mut Context<Self>,
    ) {
        f(&mut self.local_audio);
        cx.notify();
    }

    /// Adjusts local per-user audio mix settings for `user_id`.
    pub fn update_user_audio(
        &mut self,
        user_id: SnowflakeId,
        f: impl FnOnce(&mut LocalUserAudio),
        cx: &mut Context<Self>,
    ) {
        let entry = self.user_audio.entry(user_id).or_default();
        f(entry);
        cx.notify();
    }

    /// Copies text to the OS clipboard and shows a short confirmation toast.
    pub fn copy_text(text: impl Into<String>, window: &mut Window, cx: &mut App) {
        cx.write_to_clipboard(ClipboardItem::new_string(text.into()));
        window.push_notification(Notification::success(t!("app.common.copied")), cx);
    }

    /// Adds a new community server from a parsed [`ServerCard`] and selects it.
    pub fn add_server(&mut self, card: ServerCard, window: &mut Window, cx: &mut Context<Self>) {
        self.run_delayed_op(
            PendingOp::AddServer,
            window,
            cx,
            move |this, window, cx| match this.backend.add_server(card) {
                Ok(profile) => {
                    this.active_server_id = profile.id;
                    this.active_overlay = ActiveOverlay::None;
                    this.admin_cache.clear();
                    this.sync_from_backend();
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Updates a saved server's [`ServerCard`] connection parameters, optionally closing the active dialog.
    pub fn update_server_card(
        &mut self,
        server_id: String,
        card: ServerCard,
        close_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let op = PendingOp::UpdateServer(server_id.clone());
        self.run_delayed_op(op, window, cx, move |this, window, cx| {
            match this.backend.update_server_card(&server_id, card) {
                Ok(_) => {
                    if this.active_server_id == server_id {
                        this.active_overlay = ActiveOverlay::None;
                        this.selected_channel_id = None;
                        this.local_voice_validating = false;
                        this.local_audio.local_desktop_audio_sharing = false;
                        this.local_audio.desktop_source = None;
                        this.admin_cache.clear();
                    }
                    this.sync_from_backend();
                    window.push_notification(
                        Notification::success(t!("app.server_menu.server_updated")),
                        cx,
                    );
                    if close_dialog {
                        window.close_dialog(cx);
                    }
                }
                Err(err) => this.handle_error(err, window, cx),
            }
        });
    }

    /// Removes a saved community server profile and falls back to the next remaining server
    /// (or empty onboarding when the last saved server is removed).
    pub fn remove_server(
        &mut self,
        server_id: String,
        close_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let op = PendingOp::RemoveServer(server_id.clone());
        self.run_delayed_op(op, window, cx, move |this, window, cx| {
            match this.backend.remove_server(&server_id) {
                Ok(()) => {
                    let removed_active = this.active_server_id == server_id;
                    this.server_menu = None;
                    this.server_activity_privacy.remove(&server_id);
                    if removed_active {
                        let remaining = this.backend.list_servers();
                        this.active_server_id = remaining
                            .first()
                            .map(|srv| srv.id.clone())
                            .unwrap_or_default();
                        this.active_overlay = ActiveOverlay::None;
                        this.member_menu = None;
                        this.member_menu_detail = None;
                        this.clear_capsule_flyout_state();
                        this.selected_channel_id = None;
                        this.local_voice_validating = false;
                        this.local_audio.local_desktop_audio_sharing = false;
                        this.local_audio.desktop_source = None;
                        this.precondition_conflict = false;
                        this.created_invite_reveal = None;
                        this.admin_cache.clear();
                    }
                    this.sync_from_backend();
                    if removed_active {
                        this.selected_channel_id = this
                            .snapshot
                            .as_ref()
                            .and_then(|snap| snap.local_voice_channel_id());
                    }
                    if close_dialog {
                        window.close_dialog(cx);
                    }
                }
                Err(err) => this.handle_error(err, window, cx),
            }
        });
    }

    /// Accepts the presented SPKI fingerprint on a mismatched server.
    pub fn accept_presented_fingerprint(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let server_id = self.active_server_id.clone();
        self.run_delayed_op(
            PendingOp::AcceptFingerprint,
            window,
            cx,
            move |this, window, cx| match this.backend.accept_presented_fingerprint(&server_id) {
                Ok(_) => this.sync_from_backend(),
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Activates the first owner on an uninitialized server and enters the workspace.
    pub fn activate_owner(
        &mut self,
        code: &str,
        username: &str,
        password: &str,
        nickname: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let code = code.to_string();
        let username = username.to_string();
        let password = password.to_string();
        let nickname = nickname.map(str::to_string);
        self.run_delayed_op(
            PendingOp::ActivateOwner,
            window,
            cx,
            move |this, window, cx| match this.backend.activate_owner(
                &server_id,
                &code,
                &username,
                &password,
                nickname.as_deref(),
            ) {
                Ok(()) => {
                    this.admin_cache.clear();
                    this.sync_from_backend();
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Signs into the active server.
    pub fn login(
        &mut self,
        username: &str,
        password: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let username = username.to_string();
        let password = password.to_string();
        self.run_delayed_op(
            PendingOp::AuthSubmit,
            window,
            cx,
            move |this, window, cx| match this.backend.login(&server_id, &username, &password) {
                Ok(()) => {
                    this.admin_cache.clear();
                    this.sync_from_backend();
                    this.selected_channel_id = this
                        .snapshot
                        .as_ref()
                        .and_then(|snap| snap.local_voice_channel_id());
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Registers a new account on the active server and signs in.
    pub fn register(
        &mut self,
        username: &str,
        password: &str,
        nickname: Option<&str>,
        invite: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let username = username.to_string();
        let password = password.to_string();
        let nickname = nickname.map(str::to_string);
        let invite = invite.map(str::to_string);
        self.run_delayed_op(
            PendingOp::AuthSubmit,
            window,
            cx,
            move |this, window, cx| match this.backend.register(
                &server_id,
                &username,
                &password,
                nickname.as_deref(),
                invite.as_deref(),
            ) {
                Ok(()) => {
                    this.admin_cache.clear();
                    this.sync_from_backend();
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Signs out of the active server and closes overlays.
    pub fn logout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let server_id = self.active_server_id.clone();
        self.logout_server(server_id, window, cx);
    }

    /// Signs out of the specified `server_id` (clearing overlays and caches if it is active).
    pub fn logout_server(
        &mut self,
        server_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.run_delayed_op(
            PendingOp::Logout,
            window,
            cx,
            move |this, window, cx| match this.backend.logout(&server_id) {
                Ok(()) => {
                    this.server_menu = None;
                    if this.active_server_id == server_id {
                        this.active_overlay = ActiveOverlay::None;
                        this.member_menu = None;
                        this.member_menu_detail = None;
                        this.clear_capsule_flyout_state();
                        this.selected_channel_id = None;
                        this.reset_async_state();
                    }
                    this.sync_from_backend();
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Returns the active server's configured activity visibility preference.
    pub fn activity_privacy(&self) -> ActivityPrivacy {
        if let Some(privacy) = self.server_activity_privacy.get(&self.active_server_id) {
            return *privacy;
        }
        self.snapshot
            .as_ref()
            .and_then(|snap| snap.self_state.presence.activity.as_ref())
            .map(|act| act.privacy)
            .unwrap_or(ActivityPrivacy::Public)
    }

    /// Updates activity visibility for the currently active server while preserving the
    /// client's auto-detected activity details.
    pub fn set_activity_privacy(&mut self, privacy: ActivityPrivacy, cx: &mut Context<Self>) {
        let server_id = self.active_server_id.clone();
        self.server_activity_privacy
            .insert(server_id.clone(), privacy);
        if let Some(snap) = self.snapshot.as_ref() {
            let status = snap.self_state.presence.status;
            let activity = snap.self_state.presence.activity.clone().map(|mut act| {
                act.privacy = privacy;
                act
            });
            if self
                .backend
                .set_presence(&server_id, status, activity)
                .is_ok()
            {
                self.sync_from_backend();
            }
        }
        cx.notify();
    }

    /// Updates server-global presence status and optional activity.
    pub fn set_presence(
        &mut self,
        status: PresenceStatus,
        activity: Option<UserActivity>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        match self.backend.set_presence(&server_id, status, activity) {
            Ok(()) => {
                self.sync_from_backend();
                cx.notify();
            }
            Err(err) => self.handle_error(err, window, cx),
        }
    }

    /// Joins, moves to, or takes over a voice channel in two explicit lifecycle phases:
    /// HTTP control join (`PendingOp::VoiceJoin`) followed by UDP path validation
    /// (`VoiceConnectionStage::ValidatingPath` / `VoiceStatus::Joining`) before entering
    /// the active media state and playing the join cue.
    pub fn join_voice_channel(
        &mut self,
        channel_id: SnowflakeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_joining_voice() || self.is_pending(&PendingOp::VoiceLeave) {
            return;
        }
        let already_local = self
            .snapshot
            .as_ref()
            .is_some_and(|snap| snap.local_voice_channel_id() == Some(channel_id));
        if already_local {
            self.selected_channel_id = Some(channel_id);
            cx.notify();
            return;
        }

        let prev_channel = self
            .snapshot
            .as_ref()
            .and_then(ServerSnapshot::local_voice_channel_id);
        let server_id = self.active_server_id.clone();
        let delay_ms = self.simulated_latency_ms;

        if delay_ms == 0 {
            match self.backend.join_voice_channel(&server_id, channel_id) {
                Ok(()) => {
                    self.selected_channel_id = Some(channel_id);
                    self.local_voice_validating = false;
                    self.sync_from_backend();
                    if prev_channel != Some(channel_id) {
                        self.play_cue(SoundCue::ChannelJoin);
                    }
                    cx.notify();
                }
                Err(err) => self.handle_error(err, window, cx),
            }
            return;
        }

        let op = PendingOp::VoiceJoin(channel_id);
        self.in_flight.insert(op.clone());
        let generation = self.in_flight_gen;
        let phase1_ms = (delay_ms / 2).max(160);
        let phase2_ms = (delay_ms - delay_ms / 2).max(220);
        cx.notify();
        window.refresh();

        cx.spawn_in(window, async move |weak, cx| {
            // Phase 1: Control-plane `POST /voice/join` request.
            cx.background_executor()
                .timer(Duration::from_millis(phase1_ms))
                .await;
            let joined = weak
                .update_in(cx, |this, window, cx| {
                    let active = this.in_flight.remove(&op);
                    if !active
                        || this.in_flight_gen != generation
                        || this.active_server_id != server_id
                    {
                        cx.notify();
                        window.refresh();
                        return false;
                    }
                    match this.backend.join_voice_channel(&server_id, channel_id) {
                        Ok(()) => {
                            this.selected_channel_id = Some(channel_id);
                            this.local_voice_validating = true;
                            this.sync_from_backend();
                            cx.notify();
                            window.refresh();
                            true
                        }
                        Err(err) => {
                            this.handle_error(err, window, cx);
                            cx.notify();
                            window.refresh();
                            false
                        }
                    }
                })
                .unwrap_or(false);

            if !joined {
                return;
            }

            // Phase 2: UDP session handshake / path validation (`VoiceStatus::Joining -> Active`).
            cx.background_executor()
                .timer(Duration::from_millis(phase2_ms))
                .await;
            let _ = weak.update_in(cx, |this, window, cx| {
                if this.in_flight_gen != generation || !this.local_voice_validating {
                    return;
                }
                this.local_voice_validating = false;
                let still_in_target = this
                    .snapshot
                    .as_ref()
                    .is_some_and(|snap| snap.local_voice_channel_id() == Some(channel_id));
                if still_in_target && prev_channel != Some(channel_id) {
                    this.play_cue(SoundCue::ChannelJoin);
                }
                cx.notify();
                window.refresh();
            });
        })
        .detach();
    }

    /// Leaves the currently held voice channel and returns to Community Overview when the
    /// departed channel was the one focused on the main stage.
    pub fn leave_voice_channel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_joining_voice() {
            return;
        }
        let server_id = self.active_server_id.clone();
        let left_channel_id = self
            .snapshot
            .as_ref()
            .and_then(ServerSnapshot::local_voice_channel_id);
        self.run_delayed_op(
            PendingOp::VoiceLeave,
            window,
            cx,
            move |this, window, cx| match this.backend.leave_voice_channel(&server_id) {
                Ok(()) => {
                    this.local_voice_validating = false;
                    this.local_audio.local_desktop_audio_sharing = false;
                    this.local_audio.desktop_source = None;
                    if left_channel_id.is_some() && this.selected_channel_id == left_channel_id {
                        this.selected_channel_id = None;
                    }
                    this.sync_from_backend();
                    this.play_cue(SoundCue::ChannelLeave);
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Updates the current user's display nickname.
    pub fn update_self_nickname(
        &mut self,
        nickname: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let nickname = nickname.to_string();
        self.run_delayed_op(
            PendingOp::UpdateSelfNickname,
            window,
            cx,
            move |this, window, cx| match this.backend.update_self_nickname(&server_id, &nickname) {
                Ok(()) => {
                    this.sync_from_backend();
                    this.refresh_loaded_admin_cache_sync();
                    window.push_notification(Notification::success(t!("app.common.save")), cx);
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Uploads or removes the current user's avatar with determinate progress reporting during
    /// multipart image uploads (`0..=100%`).
    pub fn set_self_avatar(
        &mut self,
        avatar: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_pending(&PendingOp::UploadSelfAvatar)
            || self.is_pending(&PendingOp::DeleteSelfAvatar)
        {
            return;
        }
        let server_id = self.active_server_id.clone();

        let Some(filename) = avatar else {
            self.run_delayed_op(
                PendingOp::DeleteSelfAvatar,
                window,
                cx,
                move |this, window, cx| match this.backend.set_self_avatar(&server_id, None) {
                    Ok(()) => {
                        this.sync_from_backend();
                        this.refresh_loaded_admin_cache_sync();
                    }
                    Err(err) => this.handle_error(err, window, cx),
                },
            );
            return;
        };

        let delay_ms = self.simulated_latency_ms;
        if delay_ms == 0 {
            match self.backend.set_self_avatar(&server_id, Some(filename)) {
                Ok(()) => {
                    self.sync_from_backend();
                    self.refresh_loaded_admin_cache_sync();
                    cx.notify();
                }
                Err(err) => self.handle_error(err, window, cx),
            }
            return;
        }

        self.in_flight.insert(PendingOp::UploadSelfAvatar);
        self.avatar_upload_progress = Some(15.0);
        let generation = self.in_flight_gen;
        let step_ms = (delay_ms / 4).max(120);
        cx.notify();
        window.refresh();

        cx.spawn_in(window, async move |weak, cx| {
            for pct in [42.0_f32, 74.0_f32, 94.0_f32] {
                cx.background_executor()
                    .timer(Duration::from_millis(step_ms))
                    .await;
                let keep_going = weak
                    .update_in(cx, |this, window, cx| {
                        if this.in_flight_gen != generation
                            || !this.in_flight.contains(&PendingOp::UploadSelfAvatar)
                        {
                            return false;
                        }
                        this.avatar_upload_progress = Some(pct);
                        cx.notify();
                        window.refresh();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    return;
                }
            }

            cx.background_executor()
                .timer(Duration::from_millis(step_ms))
                .await;
            let _ = weak.update_in(cx, |this, window, cx| {
                let active = this.in_flight.remove(&PendingOp::UploadSelfAvatar);
                this.avatar_upload_progress = None;
                if !active || this.in_flight_gen != generation {
                    cx.notify();
                    window.refresh();
                    return;
                }
                match this.backend.set_self_avatar(&server_id, Some(filename)) {
                    Ok(()) => {
                        this.sync_from_backend();
                        this.refresh_loaded_admin_cache_sync();
                    }
                    Err(err) => this.handle_error(err, window, cx),
                }
                cx.notify();
                window.refresh();
            });
        })
        .detach();
    }

    /// Changes the current user's password and triggers forced session revocation.
    pub fn change_self_password(
        &mut self,
        old_password: &str,
        new_password: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let old_password = old_password.to_string();
        let new_password = new_password.to_string();
        self.run_delayed_op(
            PendingOp::ChangeSelfPassword,
            window,
            cx,
            move |this, window, cx| match this.backend.change_self_password(
                &server_id,
                &old_password,
                &new_password,
            ) {
                Ok(()) => {
                    this.active_overlay = ActiveOverlay::None;
                    this.reset_async_state();
                    this.sync_from_backend();
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Executes a group creation command, invoking `on_created` and closing the active dialog
    /// only after the server confirms creation.
    pub fn create_group(
        &mut self,
        input: CreateGroupInput,
        window: &mut Window,
        cx: &mut Context<Self>,
        on_created: impl FnOnce(ChannelGroup, &mut Window, &mut App) + 'static,
    ) {
        let server_id = self.active_server_id.clone();
        self.run_delayed_op(
            PendingOp::CreateGroup,
            window,
            cx,
            move |this, window, cx| match this.backend.create_group(&server_id, input) {
                Ok(group) => {
                    this.sync_from_backend();
                    this.refresh_loaded_admin_cache_sync();
                    on_created(group, window, cx);
                    window.close_dialog(cx);
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Executes a group update command (`If-Match` ETag scoped).
    pub fn update_group(
        &mut self,
        input: UpdateGroupInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let op = PendingOp::GroupMutate(input.group_id);
        self.run_delayed_op(op, window, cx, move |this, window, cx| {
            match this.backend.update_group(&server_id, input) {
                Ok(_) => {
                    this.sync_from_backend();
                    this.refresh_loaded_admin_cache_sync();
                }
                Err(err) => this.handle_error(err, window, cx),
            }
        });
    }

    /// Executes a group delete command (`If-Match` ETag scoped), optionally closing the active dialog.
    pub fn delete_group(
        &mut self,
        group_id: SnowflakeId,
        if_match: &str,
        close_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let if_match = if_match.to_string();
        self.run_delayed_op(
            PendingOp::GroupMutate(group_id),
            window,
            cx,
            move |this, window, cx| match this.backend.delete_group(&server_id, group_id, &if_match)
            {
                Ok(()) => {
                    this.sync_from_backend();
                    this.refresh_loaded_admin_cache_sync();
                    if close_dialog {
                        window.close_dialog(cx);
                    }
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Returns the cached ACL allowlist resource for `group_id`.
    pub fn group_access_resource(
        &self,
        group_id: SnowflakeId,
    ) -> Option<&AsyncResource<Vec<AccessEntry>>> {
        self.admin_cache.group_access.get(&group_id)
    }

    /// Ensures the ACL allowlist for `group_id` has been loaded or queued for loading without
    /// synchronously notifying during `render()`.
    pub fn ensure_group_access(&mut self, group_id: SnowflakeId, cx: &mut Context<Self>) {
        if !self
            .admin_cache
            .group_access
            .get(&group_id)
            .is_none_or(AsyncResource::needs_fetch)
        {
            return;
        }
        let server_id = self.active_server_id.clone();
        let delay_ms = self.simulated_latency_ms;
        if delay_ms == 0 {
            let res = match self.backend.list_group_access(&server_id, group_id) {
                Ok(list) => AsyncResource::Ready(list),
                Err(err) => AsyncResource::Error(err),
            };
            self.admin_cache.group_access.insert(group_id, res);
            return;
        }

        self.admin_cache
            .group_access
            .insert(group_id, AsyncResource::Loading);
        let generation = self.in_flight_gen;
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay_ms))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.in_flight_gen != generation || this.active_server_id != server_id {
                    return;
                }
                let res = match this.backend.list_group_access(&server_id, group_id) {
                    Ok(list) => AsyncResource::Ready(list),
                    Err(err) => AsyncResource::Error(err),
                };
                this.admin_cache.group_access.insert(group_id, res);
                cx.notify();
            });
        })
        .detach();
    }

    /// Adds a principal to a group ACL (`If-Match` ETag scoped).
    pub fn add_group_access(
        &mut self,
        group_id: SnowflakeId,
        if_match: &str,
        principal: AccessPrincipal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let if_match = if_match.to_string();
        self.run_delayed_op(
            PendingOp::GroupAclMutate(group_id),
            window,
            cx,
            move |this, window, cx| match this
                .backend
                .add_group_access(&server_id, group_id, &if_match, principal)
            {
                Ok(_) => {
                    this.sync_from_backend();
                    this.refresh_loaded_admin_cache_sync();
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Removes an ACL entry from a group (`If-Match` ETag scoped).
    pub fn delete_group_access(
        &mut self,
        group_id: SnowflakeId,
        access_id: SnowflakeId,
        if_match: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let if_match = if_match.to_string();
        self.run_delayed_op(
            PendingOp::GroupAclMutate(group_id),
            window,
            cx,
            move |this, window, cx| match this
                .backend
                .delete_group_access(&server_id, group_id, access_id, &if_match)
            {
                Ok(()) => {
                    this.sync_from_backend();
                    this.refresh_loaded_admin_cache_sync();
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Executes a channel creation command, invoking `on_created` and closing the active dialog
    /// only after the server confirms creation.
    pub fn create_channel(
        &mut self,
        input: CreateChannelInput,
        window: &mut Window,
        cx: &mut Context<Self>,
        on_created: impl FnOnce(Channel, &mut Window, &mut App) + 'static,
    ) {
        let server_id = self.active_server_id.clone();
        self.run_delayed_op(
            PendingOp::CreateChannel,
            window,
            cx,
            move |this, window, cx| match this.backend.create_channel(&server_id, input) {
                Ok(channel) => {
                    this.sync_from_backend();
                    this.refresh_loaded_admin_cache_sync();
                    on_created(channel, window, cx);
                    window.close_dialog(cx);
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Executes a channel update command (`If-Match` ETag scoped).
    pub fn update_channel(
        &mut self,
        input: UpdateChannelInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let op = PendingOp::ChannelMutate(input.channel_id);
        self.run_delayed_op(op, window, cx, move |this, window, cx| {
            match this.backend.update_channel(&server_id, input) {
                Ok(_) => {
                    this.sync_from_backend();
                    this.refresh_loaded_admin_cache_sync();
                }
                Err(err) => this.handle_error(err, window, cx),
            }
        });
    }

    /// Executes a channel delete command (`If-Match` ETag scoped), optionally closing the active dialog.
    pub fn delete_channel(
        &mut self,
        channel_id: SnowflakeId,
        if_match: &str,
        close_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let if_match = if_match.to_string();
        self.run_delayed_op(
            PendingOp::ChannelMutate(channel_id),
            window,
            cx,
            move |this, window, cx| match this
                .backend
                .delete_channel(&server_id, channel_id, &if_match)
            {
                Ok(()) => {
                    this.sync_from_backend();
                    this.refresh_loaded_admin_cache_sync();
                    if close_dialog {
                        window.close_dialog(cx);
                    }
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Returns the cached ACL allowlist resource for `channel_id`.
    pub fn channel_access_resource(
        &self,
        channel_id: SnowflakeId,
    ) -> Option<&AsyncResource<Vec<AccessEntry>>> {
        self.admin_cache.channel_access.get(&channel_id)
    }

    /// Ensures the ACL allowlist for `channel_id` has been loaded or queued for loading without
    /// synchronously notifying during `render()`.
    pub fn ensure_channel_access(&mut self, channel_id: SnowflakeId, cx: &mut Context<Self>) {
        if !self
            .admin_cache
            .channel_access
            .get(&channel_id)
            .is_none_or(AsyncResource::needs_fetch)
        {
            return;
        }
        let server_id = self.active_server_id.clone();
        let delay_ms = self.simulated_latency_ms;
        if delay_ms == 0 {
            let res = match self.backend.list_channel_access(&server_id, channel_id) {
                Ok(list) => AsyncResource::Ready(list),
                Err(err) => AsyncResource::Error(err),
            };
            self.admin_cache.channel_access.insert(channel_id, res);
            return;
        }

        self.admin_cache
            .channel_access
            .insert(channel_id, AsyncResource::Loading);
        let generation = self.in_flight_gen;
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay_ms))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.in_flight_gen != generation || this.active_server_id != server_id {
                    return;
                }
                let res = match this.backend.list_channel_access(&server_id, channel_id) {
                    Ok(list) => AsyncResource::Ready(list),
                    Err(err) => AsyncResource::Error(err),
                };
                this.admin_cache.channel_access.insert(channel_id, res);
                cx.notify();
            });
        })
        .detach();
    }

    /// Adds a principal to a channel ACL with optional parent grant (`If-Match` ETag scoped).
    pub fn add_channel_access(
        &mut self,
        channel_id: SnowflakeId,
        if_match: &str,
        principal: AccessPrincipal,
        grant_parent: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let if_match = if_match.to_string();
        self.run_delayed_op(
            PendingOp::ChannelAclMutate(channel_id),
            window,
            cx,
            move |this, window, cx| match this.backend.add_channel_access(
                &server_id,
                channel_id,
                &if_match,
                principal,
                grant_parent,
            ) {
                Ok(_) => {
                    this.sync_from_backend();
                    this.refresh_loaded_admin_cache_sync();
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Removes an ACL entry from a channel (`If-Match` ETag scoped).
    pub fn delete_channel_access(
        &mut self,
        channel_id: SnowflakeId,
        access_id: SnowflakeId,
        if_match: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let if_match = if_match.to_string();
        self.run_delayed_op(
            PendingOp::ChannelAclMutate(channel_id),
            window,
            cx,
            move |this, window, cx| match this
                .backend
                .delete_channel_access(&server_id, channel_id, access_id, &if_match)
            {
                Ok(()) => {
                    this.sync_from_backend();
                    this.refresh_loaded_admin_cache_sync();
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Returns the cached detailed member directory resource.
    pub fn users_resource(&self) -> &AsyncResource<Vec<UserDetail>> {
        &self.admin_cache.users
    }

    /// Ensures the server member directory (`GET /users`) has been loaded or queued for loading
    /// without synchronously notifying during `render()`.
    pub fn ensure_users(&mut self, cx: &mut Context<Self>) {
        if !self.admin_cache.users.needs_fetch() {
            return;
        }
        let server_id = self.active_server_id.clone();
        let delay_ms = self.simulated_latency_ms;
        if delay_ms == 0 {
            self.admin_cache.users = match self.backend.list_users(&server_id) {
                Ok(list) => AsyncResource::Ready(list),
                Err(err) => AsyncResource::Error(err),
            };
            return;
        }

        self.admin_cache.users = AsyncResource::Loading;
        let generation = self.in_flight_gen;
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay_ms))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.in_flight_gen != generation || this.active_server_id != server_id {
                    return;
                }
                this.admin_cache.users = match this.backend.list_users(&server_id) {
                    Ok(list) => AsyncResource::Ready(list),
                    Err(err) => AsyncResource::Error(err),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Renames a user via admin action, optionally closing the active modal dialog on success.
    pub fn admin_update_nickname(
        &mut self,
        user_id: SnowflakeId,
        nickname: &str,
        close_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let nickname = nickname.to_string();
        self.run_delayed_op(
            PendingOp::MemberAction(user_id),
            window,
            cx,
            move |this, window, cx| match this
                .backend
                .admin_update_nickname(&server_id, user_id, &nickname)
            {
                Ok(()) => {
                    this.sync_from_backend();
                    this.refresh_loaded_admin_cache_sync();
                    if close_dialog {
                        window.close_dialog(cx);
                    }
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Resets a user's password via admin action.
    pub fn admin_reset_password(
        &mut self,
        user_id: SnowflakeId,
        new_password: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let new_password = new_password.to_string();
        self.run_delayed_op(
            PendingOp::MemberAction(user_id),
            window,
            cx,
            move |this, window, cx| match this.backend.admin_reset_password(
                &server_id,
                user_id,
                &new_password,
            ) {
                Ok(()) => {
                    this.sync_from_backend();
                    this.refresh_loaded_admin_cache_sync();
                    window.push_notification(
                        Notification::success(t!("app.server_settings.members.reset_password")),
                        cx,
                    );
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Kicks a user via admin action.
    pub fn admin_kick_user(
        &mut self,
        user_id: SnowflakeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        self.run_delayed_op(
            PendingOp::MemberAction(user_id),
            window,
            cx,
            move |this, window, cx| match this.backend.admin_kick_user(&server_id, user_id) {
                Ok(()) => {
                    this.sync_from_backend();
                    this.refresh_loaded_admin_cache_sync();
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Bans or unbans a user via admin action, optionally closing the active dialog on success.
    pub fn admin_set_banned(
        &mut self,
        user_id: SnowflakeId,
        ban: bool,
        close_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        self.run_delayed_op(
            PendingOp::MemberAction(user_id),
            window,
            cx,
            move |this, window, cx| {
                let res = if ban {
                    this.backend.admin_ban_user(&server_id, user_id)
                } else {
                    this.backend.admin_unban_user(&server_id, user_id)
                };
                match res {
                    Ok(()) => {
                        this.sync_from_backend();
                        this.refresh_loaded_admin_cache_sync();
                        if close_dialog {
                            window.close_dialog(cx);
                        }
                    }
                    Err(err) => this.handle_error(err, window, cx),
                }
            },
        );
    }

    /// Hard-deletes a user via admin action, optionally closing the active dialog on success.
    pub fn admin_delete_user(
        &mut self,
        user_id: SnowflakeId,
        close_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        self.run_delayed_op(
            PendingOp::MemberAction(user_id),
            window,
            cx,
            move |this, window, cx| match this.backend.admin_delete_user(&server_id, user_id) {
                Ok(()) => {
                    this.sync_from_backend();
                    this.refresh_loaded_admin_cache_sync();
                    if close_dialog {
                        window.close_dialog(cx);
                    }
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Returns the cached registration invites resource.
    pub fn invites_resource(&self) -> &AsyncResource<Vec<Invite>> {
        &self.admin_cache.invites
    }

    /// Ensures registration invites (`GET /admin/invites`) have been loaded or queued for loading
    /// without synchronously notifying during `render()`.
    pub fn ensure_invites(&mut self, cx: &mut Context<Self>) {
        if !self.admin_cache.invites.needs_fetch() {
            return;
        }
        let server_id = self.active_server_id.clone();
        let delay_ms = self.simulated_latency_ms;
        if delay_ms == 0 {
            self.admin_cache.invites = match self.backend.list_invites(&server_id) {
                Ok(list) => AsyncResource::Ready(list),
                Err(err) => AsyncResource::Error(err),
            };
            return;
        }

        self.admin_cache.invites = AsyncResource::Loading;
        let generation = self.in_flight_gen;
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay_ms))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.in_flight_gen != generation || this.active_server_id != server_id {
                    return;
                }
                this.admin_cache.invites = match this.backend.list_invites(&server_id) {
                    Ok(list) => AsyncResource::Ready(list),
                    Err(err) => AsyncResource::Error(err),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Creates a new invite and stores its one-time plaintext reveal payload.
    pub fn create_invite(
        &mut self,
        input: CreateInviteInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        self.run_delayed_op(
            PendingOp::CreateInvite,
            window,
            cx,
            move |this, window, cx| match this.backend.create_invite(&server_id, input) {
                Ok(created) => {
                    this.created_invite_reveal = Some(created);
                    this.sync_from_backend();
                    this.refresh_loaded_admin_cache_sync();
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Revokes an invite.
    pub fn delete_invite(
        &mut self,
        invite_id: SnowflakeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        self.run_delayed_op(
            PendingOp::DeleteInvite(invite_id),
            window,
            cx,
            move |this, window, cx| match this.backend.delete_invite(&server_id, invite_id) {
                Ok(()) => {
                    this.sync_from_backend();
                    this.refresh_loaded_admin_cache_sync();
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Creates a custom RBAC role, optionally closing the active modal dialog on success.
    pub fn create_role(
        &mut self,
        key: &str,
        display_name: &str,
        rank: i64,
        close_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let key = key.to_string();
        let display_name = display_name.to_string();
        self.run_delayed_op(
            PendingOp::CreateRole,
            window,
            cx,
            move |this, window, cx| match this.backend.create_role(
                &server_id,
                &key,
                &display_name,
                rank,
            ) {
                Ok(_) => {
                    this.sync_from_backend();
                    this.refresh_loaded_admin_cache_sync();
                    if close_dialog {
                        window.close_dialog(cx);
                    }
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Updates an RBAC role, optionally closing the active modal dialog on success.
    pub fn update_role(
        &mut self,
        key: &str,
        display_name: &str,
        rank: Option<i64>,
        close_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let key = key.to_string();
        let display_name = display_name.to_string();
        self.run_delayed_op(
            PendingOp::RoleMutate(key.clone()),
            window,
            cx,
            move |this, window, cx| match this.backend.update_role(
                &server_id,
                &key,
                &display_name,
                rank,
            ) {
                Ok(_) => {
                    this.sync_from_backend();
                    this.refresh_loaded_admin_cache_sync();
                    if close_dialog {
                        window.close_dialog(cx);
                    }
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Deletes a custom RBAC role, optionally closing the active confirmation dialog on success.
    pub fn delete_role(
        &mut self,
        key: &str,
        close_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let key = key.to_string();
        self.run_delayed_op(
            PendingOp::RoleMutate(key.clone()),
            window,
            cx,
            move |this, window, cx| match this.backend.delete_role(&server_id, &key) {
                Ok(()) => {
                    this.sync_from_backend();
                    this.refresh_loaded_admin_cache_sync();
                    if close_dialog {
                        window.close_dialog(cx);
                    }
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Returns the cached RBAC role bindings resource.
    pub fn bindings_resource(&self) -> &AsyncResource<Vec<RoleBinding>> {
        &self.admin_cache.bindings
    }

    /// Ensures RBAC role bindings (`GET /rbac/bindings`) have been loaded or queued for loading
    /// without synchronously notifying during `render()`.
    pub fn ensure_bindings(&mut self, cx: &mut Context<Self>) {
        if !self.admin_cache.bindings.needs_fetch() {
            return;
        }
        let server_id = self.active_server_id.clone();
        let delay_ms = self.simulated_latency_ms;
        if delay_ms == 0 {
            self.admin_cache.bindings = match self.backend.list_bindings(&server_id) {
                Ok(list) => AsyncResource::Ready(list),
                Err(err) => AsyncResource::Error(err),
            };
            return;
        }

        self.admin_cache.bindings = AsyncResource::Loading;
        let generation = self.in_flight_gen;
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay_ms))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.in_flight_gen != generation || this.active_server_id != server_id {
                    return;
                }
                this.admin_cache.bindings = match this.backend.list_bindings(&server_id) {
                    Ok(list) => AsyncResource::Ready(list),
                    Err(err) => AsyncResource::Error(err),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Assigns an RBAC role binding, optionally closing the active modal dialog on success.
    pub fn create_binding(
        &mut self,
        user_id: SnowflakeId,
        role_key: &str,
        scope: ScopeRef,
        close_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let role_key = role_key.to_string();
        self.run_delayed_op(
            PendingOp::CreateBinding,
            window,
            cx,
            move |this, window, cx| match this
                .backend
                .create_binding(&server_id, user_id, &role_key, scope)
            {
                Ok(_) => {
                    this.sync_from_backend();
                    this.refresh_loaded_admin_cache_sync();
                    if close_dialog {
                        window.close_dialog(cx);
                    }
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Deletes an RBAC role binding.
    pub fn delete_binding(
        &mut self,
        binding_id: SnowflakeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        self.run_delayed_op(
            PendingOp::DeleteBinding(binding_id),
            window,
            cx,
            move |this, window, cx| match this.backend.delete_binding(&server_id, binding_id) {
                Ok(()) => {
                    this.sync_from_backend();
                    this.refresh_loaded_admin_cache_sync();
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Returns the cached permission configuration matrix resource for `scope`.
    pub fn permission_config_resource(
        &self,
        scope: ScopeRef,
    ) -> Option<&AsyncResource<PermissionConfigView>> {
        self.admin_cache.perm_configs.get(&scope)
    }

    /// Ensures the permission configuration matrix for `scope` has been loaded or queued without
    /// synchronously notifying during `render()`.
    pub fn ensure_permission_config(&mut self, scope: ScopeRef, cx: &mut Context<Self>) {
        if !self
            .admin_cache
            .perm_configs
            .get(&scope)
            .is_none_or(AsyncResource::needs_fetch)
        {
            return;
        }
        let server_id = self.active_server_id.clone();
        let delay_ms = self.simulated_latency_ms;
        if delay_ms == 0 {
            let res = match self.backend.get_permission_config(&server_id, scope) {
                Ok(cfg) => AsyncResource::Ready(cfg),
                Err(err) => AsyncResource::Error(err),
            };
            self.admin_cache.perm_configs.insert(scope, res);
            return;
        }

        self.admin_cache
            .perm_configs
            .insert(scope, AsyncResource::Loading);
        let generation = self.in_flight_gen;
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay_ms))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.in_flight_gen != generation || this.active_server_id != server_id {
                    return;
                }
                let res = match this.backend.get_permission_config(&server_id, scope) {
                    Ok(cfg) => AsyncResource::Ready(cfg),
                    Err(err) => AsyncResource::Error(err),
                };
                this.admin_cache.perm_configs.insert(scope, res);
                cx.notify();
            });
        })
        .detach();
    }

    /// Replaces the local permission configuration snapshot for `scope` (`If-Match` scoped).
    pub fn update_permission_config(
        &mut self,
        scope: ScopeRef,
        if_match: &str,
        config: BTreeMap<String, BTreeSet<Permission>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let if_match = if_match.to_string();
        self.run_delayed_op(
            PendingOp::PermissionConfigMutate(scope),
            window,
            cx,
            move |this, window, cx| match this
                .backend
                .update_permission_config(&server_id, scope, &if_match, config)
            {
                Ok(_) => {
                    this.sync_from_backend();
                    this.refresh_loaded_admin_cache_sync();
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Resets the permission configuration for `scope` to inheritance or server defaults.
    pub fn reset_permission_config(
        &mut self,
        scope: ScopeRef,
        if_match: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let if_match = if_match.to_string();
        self.run_delayed_op(
            PendingOp::PermissionConfigMutate(scope),
            window,
            cx,
            move |this, window, cx| match this
                .backend
                .reset_permission_config(&server_id, scope, &if_match)
            {
                Ok(_) => {
                    this.sync_from_backend();
                    this.refresh_loaded_admin_cache_sync();
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Transfers server ownership to `target_user_id`, optionally closing the active dialog on success.
    pub fn transfer_ownership(
        &mut self,
        target_user_id: SnowflakeId,
        close_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        self.run_delayed_op(
            PendingOp::TransferOwnership,
            window,
            cx,
            move |this, window, cx| match this
                .backend
                .transfer_ownership(&server_id, target_user_id)
            {
                Ok(()) => {
                    this.active_overlay = ActiveOverlay::None;
                    this.admin_cache.clear();
                    this.sync_from_backend();
                    if close_dialog {
                        window.close_dialog(cx);
                    }
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Returns the cached moderation mute list resource for `(scope, kind_filter)`.
    pub fn mutes_resource(
        &self,
        scope: ScopeRef,
        kind_filter: Option<MuteKind>,
    ) -> Option<&AsyncResource<Vec<Mute>>> {
        self.admin_cache.mutes.get(&(scope, kind_filter))
    }

    /// Ensures moderation mutes at `(scope, kind_filter)` have been loaded or queued without
    /// synchronously notifying during `render()`.
    pub fn ensure_mutes(
        &mut self,
        scope: ScopeRef,
        kind_filter: Option<MuteKind>,
        cx: &mut Context<Self>,
    ) {
        let key = (scope, kind_filter);
        if !self
            .admin_cache
            .mutes
            .get(&key)
            .is_none_or(AsyncResource::needs_fetch)
        {
            return;
        }
        let server_id = self.active_server_id.clone();
        let delay_ms = self.simulated_latency_ms;
        if delay_ms == 0 {
            let res = match self.backend.list_mutes(&server_id, scope, kind_filter) {
                Ok(list) => AsyncResource::Ready(list),
                Err(err) => AsyncResource::Error(err),
            };
            self.admin_cache.mutes.insert(key, res);
            return;
        }

        self.admin_cache.mutes.insert(key, AsyncResource::Loading);
        let generation = self.in_flight_gen;
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay_ms))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.in_flight_gen != generation || this.active_server_id != server_id {
                    return;
                }
                let res = match this.backend.list_mutes(&server_id, scope, kind_filter) {
                    Ok(list) => AsyncResource::Ready(list),
                    Err(err) => AsyncResource::Error(err),
                };
                this.admin_cache.mutes.insert(key, res);
                cx.notify();
            });
        })
        .detach();
    }

    /// Creates a moderation mute, optionally closing the active modal dialog on success.
    pub fn create_mute(
        &mut self,
        input: CreateMuteInput,
        close_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        self.run_delayed_op(
            PendingOp::CreateMute,
            window,
            cx,
            move |this, window, cx| match this.backend.create_mute(&server_id, input) {
                Ok(_) => {
                    this.sync_from_backend();
                    this.refresh_loaded_admin_cache_sync();
                    if close_dialog {
                        window.close_dialog(cx);
                    }
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Updates a moderation mute's expiration or reason (`If-Match` ETag scoped).
    pub fn update_mute(
        &mut self,
        mute_id: SnowflakeId,
        if_match: &str,
        duration_minutes: Option<u64>,
        reason: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let if_match = if_match.to_string();
        let reason = reason.to_string();
        self.run_delayed_op(
            PendingOp::MuteMutate(mute_id),
            window,
            cx,
            move |this, window, cx| match this.backend.update_mute(
                &server_id,
                mute_id,
                &if_match,
                duration_minutes,
                &reason,
            ) {
                Ok(_) => {
                    this.sync_from_backend();
                    this.refresh_loaded_admin_cache_sync();
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Deletes a moderation mute (`If-Match` ETag scoped).
    pub fn delete_mute(
        &mut self,
        mute_id: SnowflakeId,
        if_match: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let if_match = if_match.to_string();
        self.run_delayed_op(
            PendingOp::MuteMutate(mute_id),
            window,
            cx,
            move |this, window, cx| match this.backend.delete_mute(&server_id, mute_id, &if_match) {
                Ok(()) => {
                    this.sync_from_backend();
                    this.refresh_loaded_admin_cache_sync();
                }
                Err(err) => this.handle_error(err, window, cx),
            },
        );
    }

    /// Returns the cached server runtime metrics resource (`GET /admin/metrics`).
    pub fn metrics_resource(&self) -> &AsyncResource<ServerMetrics> {
        &self.admin_cache.metrics
    }

    /// Ensures server runtime metrics have been loaded or queued for initial fetch without
    /// synchronously notifying during `render()`.
    pub fn ensure_metrics(&mut self, cx: &mut Context<Self>) {
        if !self.admin_cache.metrics.needs_fetch() {
            return;
        }
        let server_id = self.active_server_id.clone();
        let delay_ms = self.simulated_latency_ms;
        if delay_ms == 0 {
            self.admin_cache.metrics = match self.backend.get_metrics(&server_id) {
                Ok(metrics) => AsyncResource::Ready(metrics),
                Err(err) => AsyncResource::Error(err),
            };
            return;
        }

        self.admin_cache.metrics = AsyncResource::Loading;
        let generation = self.in_flight_gen;
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay_ms))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.in_flight_gen != generation || this.active_server_id != server_id {
                    return;
                }
                this.admin_cache.metrics = match this.backend.get_metrics(&server_id) {
                    Ok(metrics) => AsyncResource::Ready(metrics),
                    Err(err) => AsyncResource::Error(err),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Explicitly refreshes server runtime metrics while keeping existing cached cards visible
    /// (`AsyncResource::Refreshing`) and spinning the Refresh button.
    pub fn refresh_metrics(&mut self, cx: &mut Context<Self>) {
        if self.admin_cache.metrics.is_busy() {
            return;
        }
        let server_id = self.active_server_id.clone();
        let delay_ms = self.simulated_latency_ms;
        if delay_ms == 0 {
            self.admin_cache.metrics = match self.backend.get_metrics(&server_id) {
                Ok(metrics) => AsyncResource::Ready(metrics),
                Err(err) => AsyncResource::Error(err),
            };
            cx.notify();
            return;
        }

        self.admin_cache.metrics = match self.admin_cache.metrics.data().cloned() {
            Some(existing) => AsyncResource::Refreshing(existing),
            None => AsyncResource::Loading,
        };
        let generation = self.in_flight_gen;
        cx.notify();
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay_ms))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.in_flight_gen != generation || this.active_server_id != server_id {
                    return;
                }
                this.admin_cache.metrics = match this.backend.get_metrics(&server_id) {
                    Ok(metrics) => AsyncResource::Ready(metrics),
                    Err(err) => AsyncResource::Error(err),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Executes a debug simulation control action and reconciles snapshot and cached admin views.
    pub fn run_debug(
        &mut self,
        action: impl FnOnce(&mut dyn DebugControls, &str),
        cx: &mut Context<Self>,
    ) {
        let prev_identity = self.snapshot.as_ref().map(|s| {
            (
                s.self_state.id,
                s.self_state.server_role_keys.clone(),
                s.self_state.server_permissions.clone(),
            )
        });
        let server_id = self.active_server_id.clone();
        if let Some(debug) = self.backend.debug_controls() {
            action(debug, &server_id);
        }
        self.sync_from_backend();
        let next_identity = self.snapshot.as_ref().map(|s| {
            (
                s.self_state.id,
                s.self_state.server_role_keys.clone(),
                s.self_state.server_permissions.clone(),
            )
        });
        if prev_identity != next_identity {
            self.admin_cache.clear();
        } else {
            self.refresh_loaded_admin_cache_sync();
        }
        // Close admin-only Server Administration if switching persona removed management rights.
        if matches!(self.active_overlay, ActiveOverlay::ServerSettings(_))
            && !self
                .snapshot
                .as_ref()
                .is_some_and(ServerSnapshot::has_any_management_permission)
        {
            self.active_overlay = ActiveOverlay::None;
        }
        cx.notify();
    }

    /// Resets all mock fixtures and clears cached administrative views and preview overrides.
    pub fn reset_debug_fixtures(&mut self, cx: &mut Context<Self>) {
        if let Some(debug) = self.backend.debug_controls() {
            debug.reset_all();
        }
        self.preview_workspace_skeleton = false;
        self.preview_voice_validating = false;
        self.reset_async_state();
        self.sync_from_backend();
        cx.notify();
    }

    /// Triggers a live private channel hot-revocation and shows a notice when applicable.
    pub fn debug_hot_revoke_private_channel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let revoked = self
            .backend
            .debug_controls()
            .and_then(|debug| debug.hot_revoke_private_channel(&server_id));
        if revoked.is_some() {
            self.sync_from_backend();
            self.refresh_loaded_admin_cache_sync();
            window.push_notification(
                Notification::warning(t!("app.banner.visibility_revoked")),
                cx,
            );
            cx.notify();
        }
    }

    // Translates a backend `AppError` into UI banners or toast notifications.
    fn handle_error(&mut self, err: AppError, window: &mut Window, cx: &mut Context<Self>) {
        if err == AppError::PreconditionFailed {
            self.precondition_conflict = true;
            cx.notify();
            return;
        }
        window.push_notification(Notification::error(error_message(&err)), cx);
    }
}

/// Maps a domain [`AppError`] to its localized user-facing message.
pub fn error_message(err: &AppError) -> SharedString {
    let key = match err {
        AppError::InvalidInput => "app.error.invalid_input",
        AppError::Forbidden => "app.error.forbidden",
        AppError::NotFound => "app.error.not_found",
        AppError::PreconditionFailed => "app.banner.precondition_failed",
        AppError::Conflict => "app.error.conflict",
        AppError::ChannelFull => "app.channel.channel_full",
        AppError::GroupNotEmpty => "app.server_settings.channels.group_not_empty",
        AppError::ProtectedTarget => "app.error.protected_target",
        AppError::RoleInUse => "app.error.role_in_use",
        AppError::PrivateParentRequired => "app.error.private_parent_required",
        AppError::InvalidCredentials => "app.error.invalid_credentials",
        AppError::InvalidCode => "app.error.invalid_code",
        AppError::OwnerAlreadyExists => "app.error.owner_already_exists",
        AppError::Banned => "app.onboarding.banned_notice",
    };
    t!(key).into()
}

/// Convenience helper for updating an [`Entity<AppStore>`] from UI callbacks.
pub fn with_store(
    store: &Entity<AppStore>,
    cx: &mut App,
    f: impl FnOnce(&mut AppStore, &mut Context<AppStore>),
) {
    store.update(cx, f);
}
