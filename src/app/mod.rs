//! Application state bridge connecting pure domain backends to GPUI entities.

use crate::audio::{SoundCue, SoundEngine};
use crate::fonts::apply_global_font;
use crate::i18n::{AppLocale, set_app_locale};
use crate::model::*;
use gpui_kit::component::{Theme, ThemeMode, WindowExt as _, notification::Notification};
use gpui_kit::{App, ClipboardItem, Context, Entity, Pixels, Point, SharedString, Task, Window};
use rust_i18n::t;
use std::collections::{BTreeMap, BTreeSet};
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

/// Central GPUI entity holding synchronized server snapshots and UI state.
pub struct AppStore {
    backend: Box<dyn ClientBackend>,
    servers: Vec<ServerProfile>,
    active_server_id: String,
    snapshot: Option<ServerSnapshot>,
    selected_channel_id: Option<SnowflakeId>,
    collapsed_groups: BTreeSet<SnowflakeId>,
    right_sidebar_open: bool,
    active_overlay: ActiveOverlay,
    member_menu: Option<MemberContextMenu>,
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
    local_audio: LocalAudioSettings,
    sound: SoundEngine,
    user_audio: BTreeMap<SnowflakeId, LocalUserAudio>,
    server_activity_privacy: BTreeMap<String, ActivityPrivacy>,
    member_search_query: String,
    precondition_conflict: bool,
    created_invite_reveal: Option<CreatedInvite>,
    _sim_task: Option<Task<()>>,
}

impl AppStore {
    /// Constructs a new [`AppStore`] backed by `backend` and starts the background tick loop.
    pub fn new(
        backend: Box<dyn ClientBackend>,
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
            servers,
            active_server_id,
            snapshot,
            selected_channel_id,
            collapsed_groups: BTreeSet::new(),
            right_sidebar_open: true,
            active_overlay: ActiveOverlay::None,
            member_menu: None,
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
            local_audio: LocalAudioSettings::default(),
            sound: SoundEngine::new(),
            user_audio: BTreeMap::new(),
            server_activity_privacy: BTreeMap::new(),
            member_search_query: String::new(),
            precondition_conflict: false,
            created_invite_reveal: None,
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

    // Refreshes cached server profiles and active snapshot from the backend.
    fn sync_from_backend(&mut self) {
        self.servers = self.backend.list_servers();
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

    /// Returns the active UI theme mode.
    pub fn theme_mode(&self) -> ThemeMode {
        self.theme_mode
    }

    /// Returns the active UI locale.
    pub fn locale(&self) -> AppLocale {
        self.locale
    }

    /// Returns client-local audio settings.
    pub fn local_audio(&self) -> &LocalAudioSettings {
        &self.local_audio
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

    /// Clears the 412 precondition conflict banner and refreshes from backend.
    pub fn reload_after_conflict(&mut self, cx: &mut Context<Self>) {
        self.precondition_conflict = false;
        self.sync_from_backend();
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

    /// Switches the active server entry.
    pub fn select_server(&mut self, server_id: String, cx: &mut Context<Self>) {
        if self.active_server_id == server_id && self.active_overlay == ActiveOverlay::None {
            return;
        }
        self.active_server_id = server_id;
        self.active_overlay = ActiveOverlay::None;
        self.member_menu = None;
        self.clear_capsule_flyout_state();
        self.precondition_conflict = false;
        self.created_invite_reveal = None;
        self.sync_from_backend();
        self.selected_channel_id = self
            .snapshot
            .as_ref()
            .and_then(|snap| snap.local_voice_channel_id());
        cx.notify();
    }

    /// Selects a channel to preview or focus in the center stage without changing voice.
    pub fn select_channel(&mut self, channel_id: Option<SnowflakeId>, cx: &mut Context<Self>) {
        self.selected_channel_id = channel_id;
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

    /// Opens or repositions the right-click member context menu at the cursor click position.
    pub fn open_member_menu(&mut self, menu: MemberContextMenu, cx: &mut Context<Self>) {
        self.member_menu = Some(menu);
        cx.notify();
    }

    /// Dismisses any open right-click member context menu.
    pub fn close_member_menu(&mut self, cx: &mut Context<Self>) {
        if self.member_menu.take().is_some() {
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

    /// Toggles local microphone mute (also undeafens if unmuting while deafened).
    pub fn toggle_local_mic(&mut self, cx: &mut Context<Self>) {
        self.local_audio.local_mic_muted = !self.local_audio.local_mic_muted;
        if !self.local_audio.local_mic_muted {
            self.local_audio.local_deafened = false;
            self.play_cue(SoundCue::MicUnmute);
        } else {
            self.play_cue(SoundCue::MicMute);
        }
        cx.notify();
    }

    /// Toggles local deafen (also mutes local mic when deafening).
    pub fn toggle_local_deafen(&mut self, cx: &mut Context<Self>) {
        self.local_audio.local_deafened = !self.local_audio.local_deafened;
        if self.local_audio.local_deafened {
            self.local_audio.local_mic_muted = true;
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
    pub fn add_server(
        &mut self,
        card: ServerCard,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match self.backend.add_server(card) {
            Ok(profile) => {
                self.active_server_id = profile.id;
                self.active_overlay = ActiveOverlay::None;
                self.sync_from_backend();
                cx.notify();
                true
            }
            Err(err) => {
                self.handle_error(err, window, cx);
                false
            }
        }
    }

    /// Accepts the presented SPKI fingerprint on a mismatched server.
    pub fn accept_presented_fingerprint(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let server_id = self.active_server_id.clone();
        match self.backend.accept_presented_fingerprint(&server_id) {
            Ok(_) => {
                self.sync_from_backend();
                cx.notify();
            }
            Err(err) => self.handle_error(err, window, cx),
        }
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
    ) -> bool {
        let server_id = self.active_server_id.clone();
        match self
            .backend
            .activate_owner(&server_id, code, username, password, nickname)
        {
            Ok(()) => {
                self.sync_from_backend();
                cx.notify();
                true
            }
            Err(err) => {
                self.handle_error(err, window, cx);
                false
            }
        }
    }

    /// Signs into the active server.
    pub fn login(
        &mut self,
        username: &str,
        password: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let server_id = self.active_server_id.clone();
        match self.backend.login(&server_id, username, password) {
            Ok(()) => {
                self.sync_from_backend();
                self.selected_channel_id = self
                    .snapshot
                    .as_ref()
                    .and_then(|snap| snap.local_voice_channel_id());
                cx.notify();
                true
            }
            Err(err) => {
                self.handle_error(err, window, cx);
                false
            }
        }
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
    ) -> bool {
        let server_id = self.active_server_id.clone();
        match self
            .backend
            .register(&server_id, username, password, nickname, invite)
        {
            Ok(()) => {
                self.sync_from_backend();
                cx.notify();
                true
            }
            Err(err) => {
                self.handle_error(err, window, cx);
                false
            }
        }
    }

    /// Signs out of the active server and closes overlays.
    pub fn logout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let server_id = self.active_server_id.clone();
        match self.backend.logout(&server_id) {
            Ok(()) => {
                self.active_overlay = ActiveOverlay::None;
                self.member_menu = None;
                self.clear_capsule_flyout_state();
                self.selected_channel_id = None;
                self.sync_from_backend();
                cx.notify();
            }
            Err(err) => self.handle_error(err, window, cx),
        }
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

    /// Joins, moves to, or takes over a voice channel and focuses it in the stage.
    pub fn join_voice_channel(
        &mut self,
        channel_id: SnowflakeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prev_channel = self
            .snapshot
            .as_ref()
            .and_then(ServerSnapshot::local_voice_channel_id);
        let server_id = self.active_server_id.clone();
        match self.backend.join_voice_channel(&server_id, channel_id) {
            Ok(()) => {
                self.selected_channel_id = Some(channel_id);
                self.sync_from_backend();
                if prev_channel != Some(channel_id) {
                    self.play_cue(SoundCue::ChannelJoin);
                }
                cx.notify();
            }
            Err(err) => self.handle_error(err, window, cx),
        }
    }

    /// Leaves the currently held voice channel.
    pub fn leave_voice_channel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let server_id = self.active_server_id.clone();
        match self.backend.leave_voice_channel(&server_id) {
            Ok(()) => {
                self.local_audio.local_desktop_audio_sharing = false;
                self.local_audio.desktop_source = None;
                self.sync_from_backend();
                self.play_cue(SoundCue::ChannelLeave);
                cx.notify();
            }
            Err(err) => self.handle_error(err, window, cx),
        }
    }

    /// Updates the current user's display nickname.
    pub fn update_self_nickname(
        &mut self,
        nickname: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        match self.backend.update_self_nickname(&server_id, nickname) {
            Ok(()) => {
                self.sync_from_backend();
                window.push_notification(Notification::success(t!("app.common.save")), cx);
                cx.notify();
            }
            Err(err) => self.handle_error(err, window, cx),
        }
    }

    /// Simulates setting or removing the current user's avatar.
    pub fn set_self_avatar(
        &mut self,
        avatar: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        match self.backend.set_self_avatar(&server_id, avatar) {
            Ok(()) => {
                self.sync_from_backend();
                cx.notify();
            }
            Err(err) => self.handle_error(err, window, cx),
        }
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
        match self
            .backend
            .change_self_password(&server_id, old_password, new_password)
        {
            Ok(()) => {
                self.active_overlay = ActiveOverlay::None;
                self.sync_from_backend();
                cx.notify();
            }
            Err(err) => self.handle_error(err, window, cx),
        }
    }

    /// Executes a group creation command.
    pub fn create_group(
        &mut self,
        input: CreateGroupInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<ChannelGroup> {
        let server_id = self.active_server_id.clone();
        match self.backend.create_group(&server_id, input) {
            Ok(group) => {
                self.sync_from_backend();
                cx.notify();
                Some(group)
            }
            Err(err) => {
                self.handle_error(err, window, cx);
                None
            }
        }
    }

    /// Executes a group update command.
    pub fn update_group(
        &mut self,
        input: UpdateGroupInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let server_id = self.active_server_id.clone();
        match self.backend.update_group(&server_id, input) {
            Ok(_) => {
                self.sync_from_backend();
                cx.notify();
                true
            }
            Err(err) => {
                self.handle_error(err, window, cx);
                false
            }
        }
    }

    /// Executes a group delete command.
    pub fn delete_group(
        &mut self,
        group_id: SnowflakeId,
        if_match: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let server_id = self.active_server_id.clone();
        match self.backend.delete_group(&server_id, group_id, if_match) {
            Ok(()) => {
                self.sync_from_backend();
                cx.notify();
                true
            }
            Err(err) => {
                self.handle_error(err, window, cx);
                false
            }
        }
    }

    /// Lists ACL entries for a group.
    pub fn list_group_access(&self, group_id: SnowflakeId) -> Vec<AccessEntry> {
        self.backend
            .list_group_access(&self.active_server_id, group_id)
            .unwrap_or_default()
    }

    /// Adds a principal to a group ACL.
    pub fn add_group_access(
        &mut self,
        group_id: SnowflakeId,
        if_match: &str,
        principal: AccessPrincipal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        match self
            .backend
            .add_group_access(&server_id, group_id, if_match, principal)
        {
            Ok(_) => {
                self.sync_from_backend();
                cx.notify();
            }
            Err(err) => self.handle_error(err, window, cx),
        }
    }

    /// Removes an ACL entry from a group.
    pub fn delete_group_access(
        &mut self,
        group_id: SnowflakeId,
        access_id: SnowflakeId,
        if_match: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        match self
            .backend
            .delete_group_access(&server_id, group_id, access_id, if_match)
        {
            Ok(()) => {
                self.sync_from_backend();
                cx.notify();
            }
            Err(err) => self.handle_error(err, window, cx),
        }
    }

    /// Executes a channel creation command.
    pub fn create_channel(
        &mut self,
        input: CreateChannelInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Channel> {
        let server_id = self.active_server_id.clone();
        match self.backend.create_channel(&server_id, input) {
            Ok(channel) => {
                self.sync_from_backend();
                cx.notify();
                Some(channel)
            }
            Err(err) => {
                self.handle_error(err, window, cx);
                None
            }
        }
    }

    /// Executes a channel update command.
    pub fn update_channel(
        &mut self,
        input: UpdateChannelInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let server_id = self.active_server_id.clone();
        match self.backend.update_channel(&server_id, input) {
            Ok(_) => {
                self.sync_from_backend();
                cx.notify();
                true
            }
            Err(err) => {
                self.handle_error(err, window, cx);
                false
            }
        }
    }

    /// Executes a channel delete command.
    pub fn delete_channel(
        &mut self,
        channel_id: SnowflakeId,
        if_match: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let server_id = self.active_server_id.clone();
        match self
            .backend
            .delete_channel(&server_id, channel_id, if_match)
        {
            Ok(()) => {
                self.sync_from_backend();
                cx.notify();
                true
            }
            Err(err) => {
                self.handle_error(err, window, cx);
                false
            }
        }
    }

    /// Lists ACL entries for a channel.
    pub fn list_channel_access(&self, channel_id: SnowflakeId) -> Vec<AccessEntry> {
        self.backend
            .list_channel_access(&self.active_server_id, channel_id)
            .unwrap_or_default()
    }

    /// Adds a principal to a channel ACL with optional parent grant.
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
        match self.backend.add_channel_access(
            &server_id,
            channel_id,
            if_match,
            principal,
            grant_parent,
        ) {
            Ok(_) => {
                self.sync_from_backend();
                cx.notify();
            }
            Err(err) => self.handle_error(err, window, cx),
        }
    }

    /// Removes an ACL entry from a channel.
    pub fn delete_channel_access(
        &mut self,
        channel_id: SnowflakeId,
        access_id: SnowflakeId,
        if_match: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        match self
            .backend
            .delete_channel_access(&server_id, channel_id, access_id, if_match)
        {
            Ok(()) => {
                self.sync_from_backend();
                cx.notify();
            }
            Err(err) => self.handle_error(err, window, cx),
        }
    }

    /// Loads detailed member list for Server Settings.
    pub fn list_users(&self) -> Vec<UserDetail> {
        self.backend
            .list_users(&self.active_server_id)
            .unwrap_or_default()
    }

    /// Renames a user via admin action.
    pub fn admin_update_nickname(
        &mut self,
        user_id: SnowflakeId,
        nickname: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        match self
            .backend
            .admin_update_nickname(&server_id, user_id, nickname)
        {
            Ok(()) => {
                self.sync_from_backend();
                cx.notify();
            }
            Err(err) => self.handle_error(err, window, cx),
        }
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
        match self
            .backend
            .admin_reset_password(&server_id, user_id, new_password)
        {
            Ok(()) => {
                self.sync_from_backend();
                window.push_notification(
                    Notification::success(t!("app.server_settings.members.reset_password")),
                    cx,
                );
                cx.notify();
            }
            Err(err) => self.handle_error(err, window, cx),
        }
    }

    /// Kicks a user via admin action.
    pub fn admin_kick_user(
        &mut self,
        user_id: SnowflakeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        match self.backend.admin_kick_user(&server_id, user_id) {
            Ok(()) => {
                self.sync_from_backend();
                cx.notify();
            }
            Err(err) => self.handle_error(err, window, cx),
        }
    }

    /// Bans or unbans a user via admin action.
    pub fn admin_set_banned(
        &mut self,
        user_id: SnowflakeId,
        ban: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let res = if ban {
            self.backend.admin_ban_user(&server_id, user_id)
        } else {
            self.backend.admin_unban_user(&server_id, user_id)
        };
        match res {
            Ok(()) => {
                self.sync_from_backend();
                cx.notify();
            }
            Err(err) => self.handle_error(err, window, cx),
        }
    }

    /// Hard-deletes a user via admin action.
    pub fn admin_delete_user(
        &mut self,
        user_id: SnowflakeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        match self.backend.admin_delete_user(&server_id, user_id) {
            Ok(()) => {
                self.sync_from_backend();
                cx.notify();
            }
            Err(err) => self.handle_error(err, window, cx),
        }
    }

    /// Lists registration invites.
    pub fn list_invites(&self) -> Vec<Invite> {
        self.backend
            .list_invites(&self.active_server_id)
            .unwrap_or_default()
    }

    /// Creates a new invite and stores its one-time plaintext reveal payload.
    pub fn create_invite(
        &mut self,
        input: CreateInviteInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        match self.backend.create_invite(&server_id, input) {
            Ok(created) => {
                self.created_invite_reveal = Some(created);
                self.sync_from_backend();
                cx.notify();
            }
            Err(err) => self.handle_error(err, window, cx),
        }
    }

    /// Revokes an invite.
    pub fn delete_invite(
        &mut self,
        invite_id: SnowflakeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        match self.backend.delete_invite(&server_id, invite_id) {
            Ok(()) => {
                self.sync_from_backend();
                cx.notify();
            }
            Err(err) => self.handle_error(err, window, cx),
        }
    }

    /// Creates a custom RBAC role.
    pub fn create_role(
        &mut self,
        key: &str,
        display_name: &str,
        rank: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        match self
            .backend
            .create_role(&server_id, key, display_name, rank)
        {
            Ok(_) => {
                self.sync_from_backend();
                cx.notify();
            }
            Err(err) => self.handle_error(err, window, cx),
        }
    }

    /// Updates an RBAC role.
    pub fn update_role(
        &mut self,
        key: &str,
        display_name: &str,
        rank: Option<i64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        match self
            .backend
            .update_role(&server_id, key, display_name, rank)
        {
            Ok(_) => {
                self.sync_from_backend();
                cx.notify();
            }
            Err(err) => self.handle_error(err, window, cx),
        }
    }

    /// Deletes a custom RBAC role.
    pub fn delete_role(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let server_id = self.active_server_id.clone();
        match self.backend.delete_role(&server_id, key) {
            Ok(()) => {
                self.sync_from_backend();
                cx.notify();
            }
            Err(err) => self.handle_error(err, window, cx),
        }
    }

    /// Lists RBAC role bindings.
    pub fn list_bindings(&self) -> Vec<RoleBinding> {
        self.backend
            .list_bindings(&self.active_server_id)
            .unwrap_or_default()
    }

    /// Assigns an RBAC role binding.
    pub fn create_binding(
        &mut self,
        user_id: SnowflakeId,
        role_key: &str,
        scope: ScopeRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        match self
            .backend
            .create_binding(&server_id, user_id, role_key, scope)
        {
            Ok(_) => {
                self.sync_from_backend();
                cx.notify();
            }
            Err(err) => self.handle_error(err, window, cx),
        }
    }

    /// Deletes an RBAC role binding.
    pub fn delete_binding(
        &mut self,
        binding_id: SnowflakeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        match self.backend.delete_binding(&server_id, binding_id) {
            Ok(()) => {
                self.sync_from_backend();
                cx.notify();
            }
            Err(err) => self.handle_error(err, window, cx),
        }
    }

    /// Fetches permission configuration view for `scope`.
    pub fn get_permission_config(&self, scope: ScopeRef) -> Option<PermissionConfigView> {
        self.backend
            .get_permission_config(&self.active_server_id, scope)
            .ok()
    }

    /// Replaces the local permission configuration snapshot for `scope`.
    pub fn update_permission_config(
        &mut self,
        scope: ScopeRef,
        if_match: &str,
        config: BTreeMap<String, BTreeSet<Permission>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        match self
            .backend
            .update_permission_config(&server_id, scope, if_match, config)
        {
            Ok(_) => {
                self.sync_from_backend();
                cx.notify();
            }
            Err(err) => self.handle_error(err, window, cx),
        }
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
        match self
            .backend
            .reset_permission_config(&server_id, scope, if_match)
        {
            Ok(_) => {
                self.sync_from_backend();
                cx.notify();
            }
            Err(err) => self.handle_error(err, window, cx),
        }
    }

    /// Transfers server ownership to `target_user_id`.
    pub fn transfer_ownership(
        &mut self,
        target_user_id: SnowflakeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        match self.backend.transfer_ownership(&server_id, target_user_id) {
            Ok(()) => {
                self.active_overlay = ActiveOverlay::None;
                self.sync_from_backend();
                cx.notify();
            }
            Err(err) => self.handle_error(err, window, cx),
        }
    }

    /// Lists moderation mutes at `scope`.
    pub fn list_mutes(&self, scope: ScopeRef, kind_filter: Option<MuteKind>) -> Vec<Mute> {
        self.backend
            .list_mutes(&self.active_server_id, scope, kind_filter)
            .unwrap_or_default()
    }

    /// Creates a moderation mute.
    pub fn create_mute(
        &mut self,
        input: CreateMuteInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        match self.backend.create_mute(&server_id, input) {
            Ok(_) => {
                self.sync_from_backend();
                cx.notify();
            }
            Err(err) => self.handle_error(err, window, cx),
        }
    }

    /// Updates a moderation mute's expiration or reason.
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
        match self
            .backend
            .update_mute(&server_id, mute_id, if_match, duration_minutes, reason)
        {
            Ok(_) => {
                self.sync_from_backend();
                cx.notify();
            }
            Err(err) => self.handle_error(err, window, cx),
        }
    }

    /// Deletes a moderation mute.
    pub fn delete_mute(
        &mut self,
        mute_id: SnowflakeId,
        if_match: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        match self.backend.delete_mute(&server_id, mute_id, if_match) {
            Ok(()) => {
                self.sync_from_backend();
                cx.notify();
            }
            Err(err) => self.handle_error(err, window, cx),
        }
    }

    /// Fetches server runtime metrics.
    pub fn get_metrics(&self) -> Option<ServerMetrics> {
        self.backend.get_metrics(&self.active_server_id).ok()
    }

    /// Executes a debug simulation control action and refreshes state.
    pub fn run_debug(
        &mut self,
        action: impl FnOnce(&mut dyn DebugControls, &str),
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        if let Some(debug) = self.backend.debug_controls() {
            action(debug, &server_id);
        }
        self.sync_from_backend();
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
