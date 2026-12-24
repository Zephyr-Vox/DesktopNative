//! UI Shell ViewModel (`AppStore`) bridging asynchronous [`client_core::runtime::RuntimeHandle`]
//! commands and [`client_core::runtime::RuntimeEvent`] streams to GPUI views.
//!
//! `AppStore` owns only presentation/ViewModel state (selected workspace/channel, active
//! overlays, context menus, flyouts, in-flight operation spinners, cached admin views, and
//! client-local preferences). All network I/O, simulation timers, and high-frequency telemetry
//! live behind [`client_core::runtime`] and [`VoiceTelemetryStore`].

pub mod admin;
pub mod auth;
mod avatar;
pub mod background;
pub mod overlay;
pub mod pending;
pub mod telemetry;
pub mod voice;

pub use pending::{AdminResourceCache, PendingOp};
pub use telemetry::VoiceTelemetryStore;

use crate::app::avatar::AvatarStore;
use crate::app::background::BackgroundState;
use crate::app::overlay::CapsuleFlyoutState;
use crate::fonts::apply_global_typography;
use crate::i18n::{AppLocale, set_app_locale};
use crate::logging::{self, LogStorageStats};
use crate::platform::{DesktopWindowHost, TraySupport};
use client_core::model::*;
use client_core::runtime::{RuntimeChannels, RuntimeEvent, RuntimeHandle};
use client_platform::{HotkeyEvent, TrayAction};
use gpui_kit::component::{Theme, ThemeMode, WindowExt as _, notification::Notification};
use gpui_kit::{
    App, AppContext as _, Context, Entity, EntityId, ImageSource, Pixels, Point, SharedString,
    Task, Window,
};
use rust_i18n::t;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::future::Future;
use std::rc::Rc;
use std::sync::Arc;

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
    /// Theme, UI language (`en` / `zh-CN`), window close behavior, and global shortcut bindings.
    #[default]
    Appearance,
    /// Client-local audio devices, voice capture, frame duration, and audio processing.
    Audio,
    /// Client-local Opus voice channel recording parameters, pre-record buffer, and storage quota.
    Recording,
    /// Global ZephyrPass account management and cross-device cloud sync settings.
    ZephyrPass,
    /// Client-local diagnostic logging verbosity, log archive export, and log cleanup.
    Developer,
    /// Application version, update source mirror selection, and auto-update status.
    About,
}

impl AppSettingsTab {
    /// Returns the zero-based `Settings` page index corresponding to this tab.
    pub const fn page_index(self) -> usize {
        match self {
            Self::Appearance => 0,
            Self::Audio => 1,
            Self::Recording => 2,
            Self::ZephyrPass => 3,
            Self::Developer => 4,
            Self::About => 5,
        }
    }

    /// Resolves a zero-based `Settings` page index back to its [`AppSettingsTab`].
    pub const fn from_page_index(index: usize) -> Option<Self> {
        match index {
            0 => Some(Self::Appearance),
            1 => Some(Self::Audio),
            2 => Some(Self::Recording),
            3 => Some(Self::ZephyrPass),
            4 => Some(Self::Developer),
            5 => Some(Self::About),
            _ => None,
        }
    }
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
    /// User management table (rename, reset password, ban, delete).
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
    /// Local voice recording quick toggles (pre-record, auto-record channel, folder, settings).
    Record,
    /// Desktop audio source picker, cascading window list submenu, and capture volume slider.
    DesktopAudio,
    /// Audio enhancement quick toggles (AI noise cancellation, echo cancellation, AGC, NS).
    AudioProcessing,
    /// Live `voice.stats` telemetry diagnostic preview card.
    Signal,
}

/// Non-blocking recording lifecycle toast queued from runtime events for the active window.
#[derive(Debug, Clone)]
pub enum RecordingNotice {
    /// A recording finalized and saved to disk.
    Saved(RecordingFinishedReport),
    /// A recoverable recording error occurred.
    Error(String),
}

/// Central GPUI ViewModel entity holding synchronized immutable snapshots and UI shell state.
pub struct AppStore {
    pub(super) runtime: RuntimeHandle,
    pub(super) window_host: Rc<dyn DesktopWindowHost>,
    telemetry: Entity<VoiceTelemetryStore>,
    pub(super) servers: Vec<ServerProfile>,
    pub(super) active_server_id: String,
    pub(super) snapshot: Option<Arc<ServerSnapshot>>,
    pub(super) debug_state: Option<DebugSimulationState>,
    pub(super) selected_channel_id: Option<SnowflakeId>,
    pub(super) collapsed_groups: BTreeSet<SnowflakeId>,
    pub(super) right_sidebar_open: bool,
    pub(super) ui_sounds_enabled: bool,
    pub(super) log_level: LogLevelPreference,
    pub(super) hide_startup_console: bool,
    pub(super) update_source: UpdateSourcePreference,
    pub(super) cloud_sync: CloudSyncPreferences,
    pub(super) cloud_sync_status: CloudSyncStatus,
    pub(super) update_state: AppUpdateState,
    pub(super) log_stats: LogStorageStats,
    pub(super) ptt_active: bool,
    pub(super) active_overlay: ActiveOverlay,
    pub(super) member_menu: Option<MemberContextMenu>,
    pub(super) member_menu_detail: Option<UserDetail>,
    pub(super) server_menu: Option<ServerContextMenu>,
    pub(super) context_menu_seq: u64,
    pub(super) zephyrpass_menu_open: bool,
    pub(super) zephyrpass_trigger_hovered: bool,
    pub(in crate::app) capsule_flyout: CapsuleFlyoutState,
    pub(super) capsule_flyout_close_task: Option<Task<()>>,
    pub(super) debug_panel_open: bool,
    pub(super) theme_mode: ThemeMode,
    pub(super) ui_scale: UiScalePreference,
    pub(super) window_geometry: Option<WindowGeometry>,
    pub(super) background: BackgroundSettings,
    pub(in crate::app) background_state: BackgroundState,
    pub(super) locale: AppLocale,
    pub(super) persisted_locale: Option<String>,
    pub(super) close_window_behavior: CloseWindowBehavior,
    pub(super) last_close_action: CloseWindowAction,
    pub(super) close_dialog_open: bool,
    pub(super) active_hotkey_recorder: Option<EntityId>,
    pub(super) local_audio: LocalAudioSettings,
    pub(super) recording: RecordingSettings,
    pub(super) recording_status: RecordingStatus,
    pub(super) recording_stats: RecordingStorageStats,
    pub(super) recording_stats_gen: u64,
    pub(super) default_recordings_dir: String,
    pub(super) pending_recording_notices: VecDeque<RecordingNotice>,
    pub(super) input_devices: Vec<AudioDeviceEntry>,
    pub(super) output_devices: Vec<AudioDeviceEntry>,
    pub(super) desktop_audio_sources: Vec<DesktopAudioSourceEntry>,
    pub(super) desktop_audio_supported: bool,
    pub(super) running_audio_windows: Vec<DesktopAudioSourceEntry>,
    pub(super) user_audio: BTreeMap<String, BTreeMap<SnowflakeId, LocalUserAudio>>,
    pub(in crate::app) avatars: AvatarStore,
    pub(super) server_activity_privacy: BTreeMap<String, ActivityPrivacy>,
    pub(super) member_search_query: String,
    pub(super) precondition_conflict: bool,
    pub(super) created_invite_reveal: Option<CreatedInvite>,
    pub(super) in_flight: BTreeSet<PendingOp>,
    pub(super) in_flight_gen: u64,
    pub(super) zephyrpass_sessions: Vec<ZephyrPassSessionSummary>,
    pub(super) zephyrpass_manage_opened: bool,
    pub(super) zephyrpass_invite_needed_server: Option<String>,
    pub(super) avatar_upload_progress: Option<f32>,
    pub(super) server_icon_upload_progress: Option<f32>,
    pub(super) local_voice_validating: bool,
    pub(super) pending_join_cue_channel: Option<SnowflakeId>,
    pub(in crate::app) voice_cues: voice::VoiceCueTracker,
    pub(super) initial_syncing_server: Option<String>,
    pub(super) preview_workspace_skeleton: bool,
    pub(super) preview_voice_validating: bool,
    pub(super) admin_cache: AdminResourceCache,
    pub(super) pending_background_errors: VecDeque<AppError>,
    _event_task: Task<()>,
    _telemetry_task: Task<()>,
}

impl AppStore {
    /// Constructs a new [`AppStore`] connected to `runtime` and starts its foreground event and
    /// telemetry consumers.
    pub fn new(
        runtime: RuntimeHandle,
        channels: RuntimeChannels,
        window_host: Rc<dyn DesktopWindowHost>,
        initial_locale: AppLocale,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut settings = runtime.initial_settings();
        settings.sanitize();
        logging::apply_persisted_log_level(settings.log_level);

        let servers = runtime.initial_servers();
        let active_server_id = settings
            .active_server_id
            .clone()
            .filter(|id| servers.iter().any(|srv| srv.id == *id))
            .or_else(|| servers.first().map(|srv| srv.id.clone()))
            .unwrap_or_default();
        if !active_server_id.is_empty() {
            runtime.set_active_server(&active_server_id);
        }

        let snapshot = runtime.initial_snapshot(&active_server_id);
        let mut voice_cues = voice::VoiceCueTracker::default();
        for srv in &servers {
            if let Some(srv_snap) = runtime.initial_snapshot(&srv.id) {
                voice_cues.seed_from_snapshot(&srv.id, &srv_snap);
            }
        }
        let selected_channel_id = snapshot
            .as_ref()
            .and_then(|snap| snap.local_voice_channel_id());
        let debug_state = runtime
            .debug()
            .and_then(|debug| debug.debug_state(&active_server_id));

        let initial_telemetry = channels.telemetry.borrow_cloned();
        let telemetry = cx.new(|_| VoiceTelemetryStore::new(initial_telemetry));

        let input_devices = runtime.initial_input_devices();
        let output_devices = runtime.initial_output_devices();
        let desktop_audio_sources = runtime.initial_desktop_sources();
        let desktop_audio_supported = runtime.desktop_audio_supported();
        let running_audio_windows = runtime.initial_running_windows();
        let update_state = runtime.update_state();
        let zephyrpass_sessions = runtime.initial_zephyrpass_sessions();
        let cloud_sync_status = runtime.initial_cloud_sync_status();
        let recording_status = runtime.initial_recording_status();
        let default_recordings_dir = runtime.default_recordings_dir();
        let backgrounds_dir = std::path::PathBuf::from(runtime.backgrounds_dir());

        // Single foreground loop draining reliable ordered `RuntimeEvent` updates.
        let mut events_rx = channels.events;
        let event_task = cx.spawn(async move |weak, cx| {
            while let Some(event) = events_rx.recv().await {
                let alive = weak
                    .update(cx, |this, cx| {
                        this.apply_runtime_event(event, cx);
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        });

        // Dedicated foreground loop routing latest-only voice telemetry to `VoiceTelemetryStore`
        // so high-frequency speaking/stats updates never trigger full `AppStore` notifications.
        let mut telemetry_rx = channels.telemetry;
        let telemetry_weak = telemetry.downgrade();
        let telemetry_task = cx.spawn(async move |_weak, cx| {
            while let Some(next) = telemetry_rx.changed().await {
                let alive = telemetry_weak
                    .update(cx, |store, cx| {
                        store.update_telemetry(next, cx);
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        });

        let mut store = Self {
            runtime,
            window_host,
            telemetry,
            servers,
            active_server_id,
            snapshot,
            debug_state,
            selected_channel_id,
            collapsed_groups: BTreeSet::new(),
            right_sidebar_open: settings.right_sidebar_open,
            ui_sounds_enabled: settings.ui_sounds_enabled,
            log_level: settings.log_level,
            hide_startup_console: settings.hide_startup_console,
            update_source: settings.update_source,
            cloud_sync: settings.cloud_sync,
            cloud_sync_status,
            update_state,
            log_stats: LogStorageStats::default(),
            ptt_active: false,
            active_overlay: ActiveOverlay::None,
            member_menu: None,
            member_menu_detail: None,
            server_menu: None,
            context_menu_seq: 0,
            zephyrpass_menu_open: false,
            zephyrpass_trigger_hovered: false,
            capsule_flyout: CapsuleFlyoutState::default(),
            capsule_flyout_close_task: None,
            debug_panel_open: false,
            theme_mode: theme_preference_to_mode(settings.theme),
            ui_scale: settings.ui_scale,
            window_geometry: settings.window_geometry,
            background: settings.background,
            background_state: BackgroundState::new(backgrounds_dir),
            locale: initial_locale,
            persisted_locale: settings.locale,
            close_window_behavior: settings.close_window_behavior,
            last_close_action: settings.last_close_action,
            close_dialog_open: false,
            active_hotkey_recorder: None,
            local_audio: settings.audio,
            recording: settings.recording,
            recording_status,
            recording_stats: RecordingStorageStats::default(),
            recording_stats_gen: 0,
            default_recordings_dir,
            pending_recording_notices: VecDeque::new(),
            input_devices,
            output_devices,
            desktop_audio_sources,
            desktop_audio_supported,
            running_audio_windows,
            user_audio: settings.user_audio,
            avatars: AvatarStore::default(),
            server_activity_privacy: BTreeMap::new(),
            member_search_query: String::new(),
            precondition_conflict: false,
            created_invite_reveal: None,
            in_flight: BTreeSet::new(),
            in_flight_gen: 0,
            zephyrpass_sessions,
            zephyrpass_manage_opened: false,
            zephyrpass_invite_needed_server: None,
            avatar_upload_progress: None,
            server_icon_upload_progress: None,
            local_voice_validating: false,
            pending_join_cue_channel: None,
            voice_cues,
            initial_syncing_server: None,
            preview_workspace_skeleton: false,
            preview_voice_validating: false,
            admin_cache: AdminResourceCache::default(),
            pending_background_errors: VecDeque::new(),
            _event_task: event_task,
            _telemetry_task: telemetry_task,
        };
        store.sync_tray_voice_state();
        store.sync_hotkey_bindings();
        store.ensure_startup_background_loaded(cx);
        store.runtime.send_audio_command(
            client_core::runtime::LocalAudioCommand::UpdateAudioSettings(store.local_audio.clone()),
        );
        if let Some(active_mix) = store.user_audio.get(&store.active_server_id) {
            for (&user_id, &audio) in active_mix {
                store.runtime.send_audio_command(
                    client_core::runtime::LocalAudioCommand::UpdateUserAudio {
                        server_id: store.active_server_id.clone(),
                        user_id,
                        audio,
                    },
                );
            }
        }
        store.prefetch_server_icons(cx);
        store.prefetch_zephyrpass_avatars(cx);
        store.prefetch_snapshot_avatars(cx);
        if store
            .snapshot
            .as_ref()
            .is_some_and(|snap| snap.has_server_perm(Permission::UserRead))
        {
            store.ensure_users(cx);
        }
        store
    }

    // Applies one ordered `RuntimeEvent` on the GPUI foreground thread and reconciles derived UI state.
    fn apply_runtime_event(&mut self, event: RuntimeEvent, cx: &mut Context<Self>) {
        match event {
            RuntimeEvent::ServersChanged(servers) => {
                self.servers = servers;
                let missing_active = !self.active_server_id.is_empty()
                    && !self.servers.iter().any(|s| s.id == self.active_server_id);
                if missing_active {
                    let next_id = self
                        .servers
                        .first()
                        .map(|s| s.id.clone())
                        .unwrap_or_default();
                    self.focus_server(next_id, cx);
                    return;
                }
                // Automatically dismiss server-scoped overlays if the active server is no longer
                // authenticated/live so they never obscure Revoked, Offline, or Login screens.
                if matches!(
                    self.active_overlay,
                    ActiveOverlay::AccountSettings(_) | ActiveOverlay::ServerSettings(_)
                ) && self.active_server().is_some_and(|srv| {
                    matches!(
                        srv.connection,
                        ServerConnectionState::Revoked(_)
                            | ServerConnectionState::Unauthenticated
                            | ServerConnectionState::Offline { .. }
                            | ServerConnectionState::FingerprintMismatch { .. }
                            | ServerConnectionState::ProtocolMismatch { .. }
                            | ServerConnectionState::ActivationRequired
                    )
                }) {
                    self.active_overlay = ActiveOverlay::None;
                }
                self.prefetch_server_icons(cx);
                self.prefetch_snapshot_avatars(cx);
                if self
                    .snapshot
                    .as_ref()
                    .is_some_and(|snap| snap.has_server_perm(Permission::UserRead))
                {
                    self.ensure_users(cx);
                }
                self.sync_tray_voice_state();
                cx.notify();
            }
            RuntimeEvent::SnapshotUpdated {
                server_id,
                snapshot,
            } => {
                let is_active_server = server_id == self.active_server_id;
                let intentional_exit_pending = self.is_pending(&PendingOp::Logout)
                    || self.is_pending(&PendingOp::UpdateServer(server_id.clone()))
                    || self.is_pending(&PendingOp::RemoveServer(server_id.clone()))
                    || (is_active_server
                        && (self.is_pending(&PendingOp::VoiceLeave)
                            || self.is_pending(&PendingOp::ChangeSelfPassword)))
                    || (!is_active_server && self.is_joining_voice());
                let cue_outcome = self.voice_cues.on_snapshot_updated(
                    &server_id,
                    snapshot.as_deref(),
                    intentional_exit_pending,
                );
                if cue_outcome.local_session_exited
                    && (self.local_audio.local_desktop_audio_sharing
                        || self.local_audio.desktop_source.is_some())
                {
                    self.local_audio.local_desktop_audio_sharing = false;
                    self.local_audio.desktop_source = None;
                    self.runtime.send_audio_command(
                        client_core::runtime::LocalAudioCommand::StopDesktopAudio,
                    );
                    if self.capsule_flyout.active == Some(CapsuleFlyout::DesktopAudio) {
                        self.clear_capsule_flyout_state();
                    }
                    if !is_active_server {
                        cx.notify();
                    }
                }
                for cue in cue_outcome.cues {
                    self.play_cue(cue);
                }

                if !is_active_server {
                    return;
                }
                let prev_identity = self.snapshot.as_ref().map(|s| {
                    (
                        s.self_state.id,
                        s.self_state.server_role_keys.clone(),
                        s.self_state.server_permissions.clone(),
                    )
                });
                let had_snapshot = self.snapshot.is_some();
                self.snapshot = snapshot;

                // Focus active local voice channel when arriving on a newly loaded workspace.
                if !had_snapshot && self.selected_channel_id.is_none() {
                    self.selected_channel_id = self
                        .snapshot
                        .as_ref()
                        .and_then(|snap| snap.local_voice_channel_id());
                }

                // Clear channel focus if the previously focused channel disappeared or lost access.
                if let Some(selected) = self.selected_channel_id
                    && self
                        .snapshot
                        .as_ref()
                        .is_none_or(|snap| snap.channel_by_id(selected).is_none())
                {
                    self.selected_channel_id = None;
                }

                let next_identity = self.snapshot.as_ref().map(|s| {
                    (
                        s.self_state.id,
                        s.self_state.server_role_keys.clone(),
                        s.self_state.server_permissions.clone(),
                    )
                });
                if prev_identity != next_identity {
                    self.admin_cache.clear();
                }

                // Close admin-only Server Administration if rights were revoked concurrently.
                if matches!(self.active_overlay, ActiveOverlay::ServerSettings(_))
                    && !self
                        .snapshot
                        .as_ref()
                        .is_some_and(|snap| ServerSnapshot::has_any_management_permission(snap))
                {
                    self.active_overlay = ActiveOverlay::None;
                }

                let in_local_voice = self
                    .snapshot
                    .as_ref()
                    .and_then(|snap| snap.local_voice_channel_id())
                    .is_some();

                // Enforce active server moderation mutes and clean up desktop audio sharing
                // whenever the local client is muted or no longer in a voice channel.
                if (!in_local_voice || self.is_self_server_muted_desktop())
                    && (self.local_audio.local_desktop_audio_sharing
                        || self.local_audio.desktop_source.is_some())
                {
                    self.local_audio.local_desktop_audio_sharing = false;
                    self.local_audio.desktop_source = None;
                    self.runtime.send_audio_command(
                        client_core::runtime::LocalAudioCommand::StopDesktopAudio,
                    );
                    if self.capsule_flyout.active == Some(CapsuleFlyout::DesktopAudio) {
                        self.clear_capsule_flyout_state();
                    }
                }
                if !in_local_voice {
                    self.local_voice_validating = false;
                    self.pending_join_cue_channel = None;
                    if self.capsule_flyout.active.is_some() {
                        self.clear_capsule_flyout_state();
                    }
                }
                if (!in_local_voice || self.is_self_server_muted_voice()) && self.ptt_active {
                    self.clear_ptt_active_silent();
                }

                self.prefetch_server_icons(cx);
                self.prefetch_snapshot_avatars(cx);
                if self
                    .snapshot
                    .as_ref()
                    .is_some_and(|snap| snap.has_server_perm(Permission::UserRead))
                {
                    self.ensure_users(cx);
                }
                self.sync_tray_voice_state();
                cx.notify();
            }
            RuntimeEvent::InitialSyncChanged { server_id, syncing } => {
                if syncing {
                    self.voice_cues.clear_server(&server_id);
                }
                if server_id != self.active_server_id {
                    return;
                }
                self.initial_syncing_server = syncing.then_some(server_id);
                if syncing {
                    self.snapshot = None;
                    self.selected_channel_id = None;
                }
                cx.notify();
            }
            RuntimeEvent::VoicePathValidatingChanged {
                server_id,
                validating,
            } => {
                if server_id != self.active_server_id {
                    return;
                }
                let was_validating = self.local_voice_validating;
                self.local_voice_validating = validating;
                if was_validating
                    && !validating
                    && let Some(target_ch) = self.pending_join_cue_channel.take()
                    && self.snapshot.as_ref().is_some_and(|snap| {
                        snap.local_voice_channel_id() == Some(target_ch)
                            && snap.voice_stage
                                == client_core::model::VoiceConnectionStage::Connected
                    })
                {
                    self.play_cue(SoundCue::ChannelJoin);
                }
                cx.notify();
            }
            RuntimeEvent::AvatarUploadProgress {
                server_id,
                progress,
            } => {
                if server_id != self.active_server_id {
                    return;
                }
                self.avatar_upload_progress = progress;
                cx.notify();
            }
            RuntimeEvent::ServerIconUploadProgress {
                server_id,
                progress,
            } => {
                if server_id != self.active_server_id {
                    return;
                }
                self.server_icon_upload_progress = progress;
                cx.notify();
            }
            RuntimeEvent::ZephyrPassSessionsChanged(sessions) => {
                self.zephyrpass_sessions = sessions;
                self.prefetch_zephyrpass_avatars(cx);
                cx.notify();
            }
            RuntimeEvent::CloudSyncStatusChanged(status) => {
                if self.cloud_sync_status != status {
                    self.cloud_sync_status = status;
                    cx.notify();
                }
            }
            RuntimeEvent::SettingsSynced(synced) => {
                self.apply_synced_settings(*synced, cx);
            }
            RuntimeEvent::InputDevicesChanged(devices) => self.set_input_devices(devices, cx),
            RuntimeEvent::OutputDevicesChanged(devices) => self.set_output_devices(devices, cx),
            RuntimeEvent::RunningAudioWindowsChanged(windows) => {
                self.set_running_audio_windows(windows, cx)
            }
            RuntimeEvent::DesktopAudioStopped { reason } => {
                let was_sharing = self.local_audio.local_desktop_audio_sharing
                    || self.local_audio.desktop_source.is_some();
                self.local_audio.local_desktop_audio_sharing = false;
                self.local_audio.desktop_source = None;
                let mut pushed_error = false;
                if let Some(detail) = reason
                    && self.pending_background_errors.len() < 8
                {
                    self.pending_background_errors
                        .push_back(AppError::Audio(detail));
                    pushed_error = true;
                }
                if was_sharing || pushed_error {
                    cx.notify();
                }
            }
            RuntimeEvent::ChannelVisibilityRevoked {
                server_id,
                channel_id,
            } => {
                if server_id == self.active_server_id {
                    if self.selected_channel_id == Some(channel_id) {
                        self.selected_channel_id = None;
                    }
                    self.refresh_all_loaded_admin_caches(cx);
                    cx.notify();
                }
            }
            RuntimeEvent::AdminCacheInvalidated { server_id, targets } => {
                if server_id == self.active_server_id {
                    self.apply_admin_invalidations(targets, cx);
                }
            }
            RuntimeEvent::BackgroundError { server_id, error } => {
                if server_id.is_empty() || server_id == self.active_server_id {
                    if self.pending_background_errors.len() < 8 {
                        self.pending_background_errors.push_back(error);
                    }
                    cx.notify();
                }
            }
            RuntimeEvent::DebugStateChanged { server_id, state } => {
                if server_id == self.active_server_id {
                    self.debug_state = Some(state);
                    cx.notify();
                }
            }
            RuntimeEvent::UpdateStateChanged(state) => {
                if self.update_state != state {
                    self.update_state = state;
                    cx.notify();
                }
            }
            RuntimeEvent::RecordingStatusChanged(status) => {
                if self.recording_status != status {
                    self.recording_status = status;
                    cx.notify();
                }
            }
            RuntimeEvent::RecordingFinished(report) => {
                if self.pending_recording_notices.len() < 8 {
                    self.pending_recording_notices
                        .push_back(RecordingNotice::Saved(report));
                }
                self.refresh_recording_stats(cx);
                cx.notify();
            }
            RuntimeEvent::RecordingFailed(detail) => {
                if self.pending_recording_notices.len() < 8 {
                    self.pending_recording_notices
                        .push_back(RecordingNotice::Error(detail));
                }
                cx.notify();
            }
        }
    }

    /// Executes an interactive tray menu or icon action inside the GPUI application shell.
    pub(crate) fn handle_tray_action(&mut self, action: TrayAction, cx: &mut Context<Self>) {
        match action {
            TrayAction::ToggleMute => self.toggle_local_mic(cx),
            TrayAction::ToggleDeafen => self.toggle_local_deafen(cx),
            TrayAction::RestoreWindow => {
                let host = self.window_host();
                let store = cx.entity();
                cx.spawn(async move |_weak, cx| {
                    cx.update(|cx| {
                        host.open_or_restore_main_window(&store, cx);
                    });
                })
                .detach();
            }
            TrayAction::QuitApplication => {
                let host = self.window_host();
                cx.spawn(async move |_weak, cx| {
                    cx.update(|cx| {
                        host.quit_application(cx);
                    });
                })
                .detach();
            }
        }
    }

    /// Executes an edge-triggered global keyboard shortcut inside the GPUI application shell.
    pub(crate) fn handle_hotkey_event(&mut self, event: HotkeyEvent, cx: &mut Context<Self>) {
        match event {
            HotkeyEvent::ToggleMute => self.toggle_local_mic(cx),
            HotkeyEvent::ToggleDeafen => self.toggle_local_deafen(cx),
            HotkeyEvent::PushToTalkPressed => {
                let ptt_mode =
                    self.local_audio.input_mode == client_core::model::LocalInputMode::PushToTalk;
                let in_voice = self
                    .snapshot
                    .as_ref()
                    .and_then(|snap| snap.local_voice_channel_id())
                    .is_some();
                if ptt_mode
                    && in_voice
                    && !self.ptt_active
                    && !self.local_audio.is_mic_muted()
                    && !self.is_self_server_muted_voice()
                {
                    self.ptt_active = true;
                    self.runtime.send_audio_command(
                        client_core::runtime::LocalAudioCommand::SetPushToTalkActive(true),
                    );
                    cx.notify();
                }
            }
            HotkeyEvent::PushToTalkReleased => {
                if self.clear_ptt_active_silent() {
                    cx.notify();
                }
            }
        }
    }

    // Clears local Push-to-Talk state and forwards release to the runtime without notifying GPUI.
    pub(super) fn clear_ptt_active_silent(&mut self) -> bool {
        if !self.ptt_active {
            return false;
        }
        self.ptt_active = false;
        self.runtime.send_audio_command(
            client_core::runtime::LocalAudioCommand::SetPushToTalkActive(false),
        );
        true
    }

    // Serializes current client-local preferences and dispatches a non-blocking persistence save.
    pub(super) fn persist_settings(&self) {
        let mut settings = ClientSettings {
            theme: theme_mode_to_preference(self.theme_mode),
            ui_scale: self.ui_scale,
            window_geometry: self.window_geometry,
            background: self.background.clone(),
            locale: self.persisted_locale.clone(),
            close_window_behavior: self.close_window_behavior,
            last_close_action: self.last_close_action,
            active_server_id: (!self.active_server_id.is_empty())
                .then(|| self.active_server_id.clone()),
            right_sidebar_open: self.right_sidebar_open,
            ui_sounds_enabled: self.ui_sounds_enabled,
            log_level: self.log_level,
            hide_startup_console: self.hide_startup_console,
            update_source: self.update_source,
            cloud_sync: self.cloud_sync.clone(),
            audio: self.local_audio.clone(),
            recording: self.recording.clone(),
            user_audio: self.user_audio.clone(),
        };
        settings.sanitize();
        self.runtime.save_settings(settings);
    }

    /// Synchronously flushes any pending client-local settings write before process exit.
    pub fn flush_settings(&self) {
        self.runtime.flush_settings();
    }

    /// Returns a cloned handle to the active runtime for asynchronous app-quit teardown.
    pub fn runtime_handle(&self) -> RuntimeHandle {
        self.runtime.clone()
    }

    /// Drains queued background runtime errors so the active window can surface toast notifications.
    pub fn drain_background_errors(&mut self) -> Vec<AppError> {
        self.pending_background_errors.drain(..).collect()
    }

    /// Drains queued local recording completion/error notices for toast notifications.
    pub fn drain_recording_notices(&mut self) -> Vec<RecordingNotice> {
        self.pending_recording_notices.drain(..).collect()
    }

    /// Returns the cached GPUI [`ImageSource`] for a media reference on `server_id`,
    /// without issuing any side effects during `render()`.
    pub fn media_source(&self, server_id: &str, media_ref: Option<&str>) -> Option<ImageSource> {
        let name = media_ref?;
        self.avatars.get(server_id, name)
    }

    /// Returns the cached GPUI [`ImageSource`] for a media reference (avatar or icon) on the
    /// active server, without issuing any side effects during `render()`.
    pub fn avatar_source(&self, filename: Option<&str>) -> Option<ImageSource> {
        self.media_source(&self.active_server_id, filename)
    }

    /// Returns the cached GPUI [`ImageSource`] for a server-independent external ZephyrPass avatar
    /// URL without issuing any side effects during `render()`.
    pub fn zephyrpass_avatar_source(&self, avatar_url: Option<&str>) -> Option<ImageSource> {
        self.media_source(GLOBAL_MEDIA_SCOPE, avatar_url)
    }

    // Schedules a deduplicated background fetch for `(server_id, media_ref)` if not yet cached.
    pub(super) fn prefetch_avatar(
        &mut self,
        server_id: &str,
        filename: &str,
        cx: &mut Context<Self>,
    ) {
        if !self.avatars.begin_fetch(server_id, filename) {
            return;
        }
        let sid = server_id.to_owned();
        let fname = filename.to_owned();
        let runtime = self.runtime.clone();
        cx.spawn(async move |weak, cx| {
            let asset = runtime.fetch_media(sid.clone(), fname.clone()).await.ok();
            let _ = weak.update(cx, |this, cx| {
                if this.avatars.finish_fetch(&sid, &fname, asset) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    // Prefetches custom server icon media references for all saved server profiles.
    pub(super) fn prefetch_server_icons(&mut self, cx: &mut Context<Self>) {
        let icons: Vec<(String, String)> = self
            .servers
            .iter()
            .filter_map(|srv| Some((srv.id.clone(), srv.icon.clone()?)))
            .collect();
        for (sid, icon) in icons {
            self.prefetch_avatar(&sid, &icon, cx);
        }
    }

    // Prefetches external avatar URLs for all signed-in desktop ZephyrPass sessions.
    pub(super) fn prefetch_zephyrpass_avatars(&mut self, cx: &mut Context<Self>) {
        let urls: Vec<String> = self
            .zephyrpass_sessions
            .iter()
            .filter_map(|sess| sess.profile.avatar_url.clone())
            .collect();
        for url in urls {
            self.prefetch_avatar(GLOBAL_MEDIA_SCOPE, &url, cx);
        }
    }

    // Prefetches avatar images referenced by the active server snapshot up to a bounded budget,
    // prioritizing server icon, self, active voice participants, online members, and remaining members.
    pub(super) fn prefetch_snapshot_avatars(&mut self, cx: &mut Context<Self>) {
        const MAX_SNAPSHOT_PREFETCH_AVATARS: usize = 96;

        let Some(snap) = self.snapshot.clone() else {
            return;
        };
        let sid = self.active_server_id.clone();
        if let Some(ref icon) = snap.server_icon {
            self.prefetch_avatar(&sid, icon, cx);
        }
        let mut queued = 0usize;
        let mut seen = BTreeSet::<String>::new();
        let mut queue_avatar = |store: &mut Self, avatar: &str, cx: &mut Context<Self>| -> bool {
            if queued >= MAX_SNAPSHOT_PREFETCH_AVATARS {
                return false;
            }
            if seen.insert(avatar.to_owned()) {
                store.prefetch_avatar(&sid, avatar, cx);
                queued += 1;
            }
            true
        };

        if let Some(ref avatar) = snap.self_state.avatar {
            let _ = queue_avatar(self, avatar, cx);
        }

        let voice_user_ids: BTreeSet<SnowflakeId> = snap
            .voice_memberships
            .iter()
            .map(|member| member.user_id)
            .collect();

        // Tier 1: participants currently visible inside voice channels.
        for user in &snap.users {
            if voice_user_ids.contains(&user.id)
                && let Some(ref avatar) = user.avatar
                && !queue_avatar(self, avatar, cx)
            {
                return;
            }
        }

        // Tier 2: online/idle/dnd members before offline directory entries.
        for user in &snap.users {
            if user.presence.status != PresenceStatus::Offline
                && let Some(ref avatar) = user.avatar
                && !queue_avatar(self, avatar, cx)
            {
                return;
            }
        }

        // Tier 3: remaining offline members within budget.
        for user in &snap.users {
            if let Some(ref avatar) = user.avatar
                && !queue_avatar(self, avatar, cx)
            {
                return;
            }
        }
    }

    // Prefetches avatar images referenced by loaded administrative `UserDetail` records up to a
    // bounded budget so large member directories do not flood memory or HTTP connections.
    pub(super) fn prefetch_user_details_avatars(
        &mut self,
        users: &[UserDetail],
        cx: &mut Context<Self>,
    ) {
        const MAX_ADMIN_PREFETCH_AVATARS: usize = 96;

        let sid = self.active_server_id.clone();
        for user in users.iter().take(MAX_ADMIN_PREFETCH_AVATARS) {
            if let Some(ref avatar) = user.avatar {
                self.prefetch_avatar(&sid, avatar, cx);
            }
        }
    }

    // Cancels pending async generations and clears transient loading states across server
    // transitions, logouts, or hard fixture resets (preserving client-local diagnostic & ZP ops).
    pub(super) fn reset_async_state(&mut self) {
        self.in_flight_gen = self.in_flight_gen.wrapping_add(1);
        self.in_flight.retain(|op| {
            matches!(
                op,
                PendingOp::ExportLogs
                    | PendingOp::ClearLogs
                    | PendingOp::ClearRecordings
                    | PendingOp::ZephyrPassLogin(_)
                    | PendingOp::ZephyrPassLogout(_)
                    | PendingOp::CloudSyncNow
                    | PendingOp::ClearCloudSyncData
            )
        });
        self.avatar_upload_progress = None;
        self.server_icon_upload_progress = None;
        self.local_voice_validating = false;
        self.pending_join_cue_channel = None;
        self.initial_syncing_server = None;
        self.admin_cache.clear();
    }

    // Executes an asynchronous runtime RPC guarded by `op` in `in_flight` and `in_flight_gen`.
    // Prevents duplicate submissions, surfaces `AppError` via toast/conflict banner, and invokes
    // `on_ok` on the foreground window context when the request succeeds while still current.
    pub(super) fn run_rpc_op<T, Fut>(
        &mut self,
        op: PendingOp,
        window: &mut Window,
        cx: &mut Context<Self>,
        fut: Fut,
        on_ok: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) where
        T: 'static,
        Fut: Future<Output = Result<T, AppError>> + 'static,
    {
        if !self.in_flight.insert(op.clone()) {
            return;
        }
        let generation = self.in_flight_gen;
        cx.notify();
        if window.has_active_dialog(cx) {
            window.refresh();
        }

        cx.spawn_in(window, async move |weak, cx| {
            let result = fut.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                let active = this.in_flight.remove(&op);
                if !active || this.in_flight_gen != generation {
                    cx.notify();
                    if window.has_active_dialog(cx) {
                        window.refresh();
                    }
                    return;
                }
                match result {
                    Ok(value) => on_ok(this, value, window, cx),
                    Err(err) => this.handle_error(err, window, cx),
                }
                cx.notify();
                if window.has_active_dialog(cx) {
                    window.refresh();
                }
            });
        })
        .detach();
    }

    // Translates a domain `AppError` into UI banners or toast notifications.
    pub(super) fn handle_error(
        &mut self,
        err: AppError,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if err == AppError::PreconditionFailed {
            self.precondition_conflict = true;
            cx.notify();
            return;
        }
        window.push_notification(Notification::error(error_message(&err)), cx);
    }

    // -----------------------------------------------------------------------
    // Read-Only ViewModel Getters
    // -----------------------------------------------------------------------

    /// Returns the dedicated high-frequency [`VoiceTelemetryStore`] entity.
    pub fn telemetry(&self) -> &Entity<VoiceTelemetryStore> {
        &self.telemetry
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

    /// Returns the latest immutable shared state snapshot for the active server, if authenticated.
    pub fn snapshot(&self) -> Option<&Arc<ServerSnapshot>> {
        self.snapshot.as_ref()
    }

    /// Returns the focused channel ID on the center stage (`None` shows Community Overview).
    pub fn selected_channel_id(&self) -> Option<SnowflakeId> {
        self.selected_channel_id
    }

    /// Returns whether `group_id` is currently collapsed in the channel sidebar.
    pub fn is_group_collapsed(&self, group_id: SnowflakeId) -> bool {
        self.collapsed_groups.contains(&group_id)
    }

    /// Returns whether the right member directory sidebar is open.
    pub fn right_sidebar_open(&self) -> bool {
        self.right_sidebar_open
    }

    /// Returns whether UI sound cues are enabled.
    pub fn ui_sounds_enabled(&self) -> bool {
        self.ui_sounds_enabled
    }

    /// Updates whether UI sound cues are enabled and persists settings.
    pub fn set_ui_sounds_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.ui_sounds_enabled != enabled {
            self.ui_sounds_enabled = enabled;
            self.persist_settings();
            cx.notify();
        }
    }

    /// Returns the persisted diagnostic log verbosity preference.
    pub fn log_level(&self) -> LogLevelPreference {
        self.log_level
    }

    /// Updates the diagnostic log verbosity, hot-reloads the active tracing filter, and persists
    /// the preference.
    pub fn set_log_level(&mut self, level: LogLevelPreference, cx: &mut Context<Self>) {
        if self.log_level != level || logging::is_env_override_active() {
            self.log_level = level;
            logging::set_log_level(level);
            self.persist_settings();
            cx.notify();
        }
    }

    /// Returns whether the startup command-line console window should be hidden (Windows).
    pub fn hide_startup_console(&self) -> bool {
        self.hide_startup_console
    }

    /// Returns whether the local user is currently connected to a voice channel on the active server.
    pub fn is_in_voice_channel(&self) -> bool {
        self.snapshot
            .as_ref()
            .and_then(|snap| snap.local_voice_channel_id())
            .is_some()
    }

    /// Returns the current application auto-update lifecycle state.
    pub fn update_state(&self) -> &AppUpdateState {
        &self.update_state
    }

    /// Returns the preferred download source for application updates.
    pub fn update_source(&self) -> UpdateSourcePreference {
        self.update_source
    }

    /// Updates the preferred download source for application updates and persists it.
    pub fn set_update_source(&mut self, source: UpdateSourcePreference, cx: &mut Context<Self>) {
        if self.update_source != source {
            self.update_source = source;
            self.persist_settings();
            cx.notify();
        }
    }

    /// Triggers an asynchronous check (and automatic background download if available) for updates.
    pub fn check_for_updates(&self) {
        self.runtime.check_for_updates();
    }

    /// Schedules Velopack to apply the pre-downloaded update after exit, then gracefully quits the app.
    pub fn apply_pending_update_and_restart(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_pending(&PendingOp::ApplyUpdate) {
            return;
        }
        self.in_flight.insert(PendingOp::ApplyUpdate);
        cx.notify();

        let runtime = Arc::clone(&self.runtime);
        let host = self.window_host();
        let window_handle = window.window_handle();
        // Run on app context (not window-bound `spawn_in`) so hiding to tray mid-operation still
        // quits the process cleanly on success and clears `PendingOp::ApplyUpdate` on failure.
        cx.spawn(async move |weak, cx| {
            let result = runtime.schedule_apply_pending_update_and_restart().await;
            match result {
                Ok(()) => {
                    cx.update(|cx| {
                        host.quit_application(cx);
                    });
                }
                Err(err) => {
                    let _ = weak.update(cx, |this, cx| {
                        this.in_flight.remove(&PendingOp::ApplyUpdate);
                        cx.notify();
                    });
                    let msg = t!(
                        "app.personal_settings.update_apply_failed",
                        error = error_message(&err)
                    )
                    .to_string();
                    let pushed = window_handle
                        .update(cx, |_, window, cx| {
                            window.push_notification(Notification::error(msg.clone()), cx);
                        })
                        .is_ok();
                    if !pushed {
                        let _ = weak.update(cx, |this, cx| {
                            this.pending_background_errors
                                .push_back(AppError::Internal(msg));
                            cx.notify();
                        });
                    }
                }
            }
        })
        .detach();
    }

    /// Updates whether the startup command-line console window is hidden, applies it asynchronously
    /// on Windows so focus transitions never re-enter GPUI's `App` borrow, and persists the preference.
    pub fn set_hide_startup_console(&mut self, hide: bool, cx: &mut Context<Self>) {
        if self.hide_startup_console != hide {
            self.hide_startup_console = hide;
            // Record desired visibility synchronously on the UI thread before spawning so rapid
            // toggles executed out-of-order on worker threads always converge to the newest state.
            client_platform::set_desired_hide_startup_console(hide);
            cx.background_executor()
                .spawn(async move {
                    client_platform::sync_hide_startup_console();
                })
                .detach();
            tracing::info!(
                target: "desktop_native::logging",
                hide_startup_console = hide,
                "updated startup console visibility preference"
            );
            self.persist_settings();
            cx.notify();
        }
    }

    /// Returns the cached managed log file count and byte size for display in App Settings.
    pub fn log_storage_stats(&self) -> LogStorageStats {
        self.log_stats
    }

    /// Refreshes cached diagnostic log file count and disk usage on a background thread.
    pub fn refresh_log_stats(&mut self, cx: &mut Context<Self>) {
        let bg = cx.background_executor().spawn(async move {
            logging::flush_logs();
            logging::log_storage_stats()
        });
        cx.spawn(async move |weak, cx| {
            let stats = bg.await;
            let _ = weak.update(cx, |this, cx| {
                if this.log_stats != stats {
                    this.log_stats = stats;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Ensures `dir` exists and opens it in the operating system's file manager on a background
    /// thread so Win32 `ShellExecuteW` never re-enters GPUI's active `App` borrow.
    pub(super) fn open_local_dir(
        &self,
        dir: std::path::PathBuf,
        unavailable_msg: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |weak, cx| {
            let open_dir = dir.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    std::fs::create_dir_all(&open_dir)
                        .map_err(|err| format!("create directory: {err}"))?;
                    client_platform::open_path(&open_dir).map_err(|err| err.to_string())
                })
                .await;
            if let Err(err) = result {
                tracing::warn!(
                    target: "desktop_native::platform",
                    path = %dir.display(),
                    %err,
                    "failed to open local directory"
                );
                let _ = weak.update_in(cx, |_this, window, cx| {
                    window.push_notification(Notification::error(unavailable_msg), cx);
                });
            }
        })
        .detach();
    }

    /// Opens the local diagnostic logs directory in the operating system's file manager on a
    /// background thread so Win32 `ShellExecuteW` never re-enters GPUI's active `App` borrow.
    pub fn open_logs_folder(&self, window: &mut Window, cx: &mut Context<Self>) {
        let unavailable = t!("app.personal_settings.logs_unavailable").to_string();
        let Some(dir) = logging::logs_dir() else {
            window.push_notification(Notification::error(unavailable), cx);
            return;
        };
        self.open_local_dir(dir, unavailable, window, cx);
    }

    /// Prompts the user for a destination `.zip` path and exports all persisted logs plus a
    /// non-sensitive diagnostic summary on a background thread.
    pub fn export_logs_archive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_pending(&PendingOp::ExportLogs) || self.is_pending(&PendingOp::ClearLogs) {
            return;
        }
        let Some(logs_dir) = logging::logs_dir() else {
            window.push_notification(
                Notification::error(t!("app.personal_settings.logs_unavailable").to_string()),
                cx,
            );
            return;
        };

        let initial_dir = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(std::path::PathBuf::from)
            .and_then(|home| {
                [home.join("Desktop"), home.join("Downloads"), home]
                    .into_iter()
                    .find(|dir| dir.is_dir())
            })
            .unwrap_or(logs_dir);
        let suggested_name = logging::suggested_export_filename();

        self.in_flight.insert(PendingOp::ExportLogs);
        cx.notify();

        let prompt = cx.prompt_for_new_path(&initial_dir, Some(&suggested_name));
        let bg_executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |weak, cx| {
            let selection = prompt.await;
            let dest_path = match selection {
                Ok(Ok(Some(path))) => path,
                Ok(Ok(None)) | Err(_) => {
                    let _ = weak.update(cx, |this, cx| {
                        this.in_flight.remove(&PendingOp::ExportLogs);
                        cx.notify();
                    });
                    return;
                }
                Ok(Err(err)) => {
                    let msg = err.to_string();
                    let _ = weak.update_in(cx, |this, window, cx| {
                        this.in_flight.remove(&PendingOp::ExportLogs);
                        window.push_notification(
                            Notification::error(
                                t!("app.personal_settings.logs_export_failed", error = msg)
                                    .to_string(),
                            ),
                            cx,
                        );
                        cx.notify();
                    });
                    return;
                }
            };

            let (result, stats) = bg_executor
                .spawn(async move {
                    let res = logging::export_logs_zip(&dest_path);
                    logging::flush_logs();
                    let stats = logging::log_storage_stats();
                    (res, stats)
                })
                .await;

            let _ = weak.update_in(cx, |this, window, cx| {
                this.in_flight.remove(&PendingOp::ExportLogs);
                this.log_stats = stats;
                match result {
                    Ok(report) => {
                        let size = logging::format_bytes(report.archive_bytes);
                        window.push_notification(
                            Notification::success(
                                t!(
                                    "app.personal_settings.logs_export_success",
                                    count = report.archived_log_files,
                                    size = size
                                )
                                .to_string(),
                            ),
                            cx,
                        );
                    }
                    Err(err) => {
                        window.push_notification(
                            Notification::error(
                                t!("app.personal_settings.logs_export_failed", error = err)
                                    .to_string(),
                            ),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Safely deletes all persisted diagnostic log files on a background thread and updates the
    /// displayed storage stats.
    pub fn clear_diagnostic_logs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_pending(&PendingOp::ClearLogs) || self.is_pending(&PendingOp::ExportLogs) {
            return;
        }
        self.in_flight.insert(PendingOp::ClearLogs);
        cx.notify();
        if window.has_active_dialog(cx) {
            window.refresh();
        }

        let bg = cx.background_executor().spawn(async move {
            let res = logging::clear_logs();
            logging::flush_logs();
            let stats = logging::log_storage_stats();
            (res, stats)
        });
        cx.spawn_in(window, async move |weak, cx| {
            let (result, stats) = bg.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.in_flight.remove(&PendingOp::ClearLogs);
                this.log_stats = stats;
                match result {
                    Ok(report) => {
                        window.close_dialog(cx);
                        let size = logging::format_bytes(report.freed_bytes);
                        window.push_notification(
                            Notification::success(
                                t!(
                                    "app.personal_settings.logs_clear_success",
                                    count = report.deleted_files,
                                    size = size
                                )
                                .to_string(),
                            ),
                            cx,
                        );
                    }
                    Err(err) => {
                        window.push_notification(
                            Notification::error(
                                t!("app.personal_settings.logs_clear_failed", error = err)
                                    .to_string(),
                            ),
                            cx,
                        );
                    }
                }
                cx.notify();
                if window.has_active_dialog(cx) {
                    window.refresh();
                }
            });
        })
        .detach();
    }

    /// Returns whether Push-to-Talk is currently held down.
    pub fn is_ptt_active(&self) -> bool {
        self.ptt_active
    }

    /// Returns the active full-screen overlay.
    pub fn active_overlay(&self) -> ActiveOverlay {
        self.active_overlay
    }

    /// Returns whether the Stage-1 UI Debug Panel is currently open.
    pub fn debug_panel_open(&self) -> bool {
        self.debug_panel_open
    }

    /// Returns whether the active runtime exposes debug simulation controls.
    pub fn has_debug_controls(&self) -> bool {
        self.runtime.debug().is_some()
    }

    /// Returns read-only debug simulation toggle states when running against a debug runtime.
    pub fn debug_state(&self) -> Option<DebugSimulationState> {
        self.debug_state.clone()
    }

    /// Returns `true` when `op` currently has an in-flight asynchronous request.
    pub fn is_pending(&self, op: &PendingOp) -> bool {
        self.in_flight.contains(op)
    }

    /// Returns the voice channel ID currently being joined via `POST /voice/join`, if any.
    pub fn joining_voice_channel_id(&self) -> Option<SnowflakeId> {
        self.in_flight.iter().find_map(|op| match op {
            PendingOp::VoiceJoin(cid) => Some(*cid),
            _ => None,
        })
    }

    /// Returns `true` when any voice channel join request is currently in flight.
    pub fn is_joining_voice(&self) -> bool {
        self.joining_voice_channel_id().is_some()
    }

    /// Returns `true` when the local voice session is validating its UDP media path (`Joining`).
    pub fn is_voice_validating(&self) -> bool {
        let has_local_voice = self
            .snapshot
            .as_ref()
            .and_then(|snap| snap.local_voice_channel_id())
            .is_some();
        has_local_voice && (self.local_voice_validating || self.preview_voice_validating)
    }

    /// Returns `true` when the workspace should render full-layout cold-start skeletons.
    pub fn show_workspace_skeleton(&self) -> bool {
        if self.preview_workspace_skeleton {
            return true;
        }
        // When initial cold-start sync drops into background reconnecting before any snapshot has
        // ever loaded, show the interactive reconnecting recovery card instead of an endless blank
        // skeleton so the user can retry immediately, edit connection settings, or remove the server.
        let reconnecting_without_snapshot = self.snapshot.is_none()
            && self
                .active_server()
                .is_some_and(|srv| srv.connection == ServerConnectionState::Reconnecting);
        if reconnecting_without_snapshot {
            return false;
        }
        let is_syncing_active =
            self.initial_syncing_server.as_deref() == Some(self.active_server_id.as_str());
        let connecting_without_snapshot = self.snapshot.is_none()
            && self.active_server().is_some_and(|srv| {
                matches!(
                    srv.connection,
                    ServerConnectionState::Ready | ServerConnectionState::Syncing
                )
            });
        is_syncing_active || connecting_without_snapshot
    }

    /// Returns determinate avatar upload progress (`0.0..=100.0`) while an upload is active.
    pub fn avatar_upload_progress(&self) -> Option<f32> {
        self.avatar_upload_progress
    }

    /// Returns determinate server icon upload progress (`0.0..=100.0`) while an upload is active.
    pub fn server_icon_upload_progress(&self) -> Option<f32> {
        self.server_icon_upload_progress
    }

    /// Returns all currently signed-in desktop ZephyrPass sessions.
    pub fn zephyrpass_sessions(&self) -> &[ZephyrPassSessionSummary] {
        &self.zephyrpass_sessions
    }

    /// Returns the preferred signed-in desktop ZephyrPass session for global account controls and
    /// cloud sync, prioritizing the official default issuer.
    pub fn primary_zephyrpass_session(&self) -> Option<&ZephyrPassSessionSummary> {
        let default_key = DEFAULT_ZEPHYRPASS_ISSUER.trim_end_matches('/');
        self.zephyrpass_sessions
            .iter()
            .find(|s| s.issuer.trim().trim_end_matches('/') == default_key)
            .or_else(|| self.zephyrpass_sessions.first())
    }

    /// Returns the per-device ZephyrPass cloud-sync toggles.
    pub fn cloud_sync(&self) -> &CloudSyncPreferences {
        &self.cloud_sync
    }

    /// Returns the live ZephyrPass cloud-sync status projection.
    pub fn cloud_sync_status(&self) -> &CloudSyncStatus {
        &self.cloud_sync_status
    }

    // Live-applies portable settings pulled from ZephyrPass cloud sync without re-triggering saves.
    fn apply_synced_settings(&mut self, synced: ClientSettings, cx: &mut Context<Self>) {
        let next_theme = theme_preference_to_mode(synced.theme);
        if self.theme_mode != next_theme {
            self.theme_mode = next_theme;
            Theme::change(next_theme, None, cx);
            apply_global_typography(self.ui_scale, cx);
        }

        let mut locale_changed = false;
        if self.persisted_locale != synced.locale {
            self.persisted_locale = synced.locale.clone();
            if let Some(tag) = synced.locale.as_deref()
                && let Some(parsed) = AppLocale::try_from_tag(tag)
                && self.locale != parsed
            {
                self.locale = parsed;
                set_app_locale(parsed);
                locale_changed = true;
            }
        }

        self.close_window_behavior = synced.close_window_behavior;
        self.last_close_action = synced.last_close_action;
        self.right_sidebar_open = synced.right_sidebar_open;
        self.ui_sounds_enabled = synced.ui_sounds_enabled;
        self.update_source = synced.update_source;

        // Apply portable audio fields while preserving local device bindings and live session state.
        let portable = SyncedSettingsPayload::from_client_settings(&synced);
        let mut merged_client = ClientSettings {
            audio: self.local_audio.clone(),
            ..ClientSettings::default()
        };
        let audio_before = self.local_audio.clone();
        portable.apply_to_client_settings(&mut merged_client);
        self.local_audio = merged_client.audio;
        if self.local_audio != audio_before {
            self.sync_hotkey_bindings();
        }
        self.sync_tray_voice_state();
        if locale_changed {
            cx.refresh_windows();
        }
        cx.notify();
    }

    /// Looks up the signed-in desktop ZephyrPass session matching `issuer` (ignoring trailing slashes).
    pub fn zephyrpass_session_for(&self, issuer: &str) -> Option<&ZephyrPassSessionSummary> {
        let needle = issuer.trim().trim_end_matches('/');
        self.zephyrpass_sessions
            .iter()
            .find(|s| s.issuer.trim().trim_end_matches('/') == needle)
    }

    /// Reports whether `server_id` recently requested an invite code during ZephyrPass join.
    pub fn zephyrpass_invite_needed_for(&self, server_id: &str) -> bool {
        self.zephyrpass_invite_needed_server.as_deref() == Some(server_id)
    }

    /// Returns the issuer URL of an in-flight interactive browser ZephyrPass sign-in, if any.
    pub fn pending_zephyrpass_login_issuer(&self) -> Option<&str> {
        self.in_flight.iter().find_map(|op| match op {
            PendingOp::ZephyrPassLogin(issuer) => Some(issuer.as_str()),
            _ => None,
        })
    }

    /// Returns the simulated round-trip network latency in milliseconds (`0` when unavailable).
    pub fn simulated_latency_ms(&self) -> u64 {
        self.runtime
            .debug()
            .map(|debug| debug.simulated_latency_ms())
            .unwrap_or(0)
    }

    /// Updates simulated round-trip network latency on the debug runtime.
    pub fn set_simulated_latency_ms(&mut self, ms: u64, cx: &mut Context<Self>) {
        if let Some(debug) = self.runtime.debug() {
            debug.set_simulated_latency_ms(ms);
            cx.notify();
        }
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

    /// Returns the active device-local desktop UI scale preference.
    pub fn ui_scale(&self) -> UiScalePreference {
        self.ui_scale
    }

    /// Returns the persisted device-local main window size and maximized state, if recorded.
    pub fn window_geometry(&self) -> Option<WindowGeometry> {
        self.window_geometry
    }

    /// Updates the device-local main window geometry and schedules a local settings save.
    ///
    /// Does not emit a GPUI view notification because window resize events already drive layout
    /// invalidation, and never triggers ZephyrPass cloud sync.
    pub fn set_window_geometry(&mut self, geometry: WindowGeometry) {
        let Some(normalized) = geometry.normalized() else {
            return;
        };
        if self.window_geometry == Some(normalized) {
            return;
        }
        self.window_geometry = Some(normalized);
        self.persist_settings();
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
    pub fn tray_support(&self) -> TraySupport {
        self.window_host.tray_support()
    }

    /// Returns the configured behavior when closing the main desktop window.
    pub fn close_window_behavior(&self) -> CloseWindowBehavior {
        self.close_window_behavior
    }

    /// Returns the last action selected in the close confirmation dialog.
    pub fn last_close_action(&self) -> CloseWindowAction {
        self.last_close_action
    }

    /// Returns whether the close confirmation dialog is currently tracked as open.
    pub fn close_dialog_open(&self) -> bool {
        self.close_dialog_open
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

    /// Returns whether desktop/application audio capture is supported on the active OS and engine.
    pub fn desktop_audio_supported(&self) -> bool {
        self.desktop_audio_supported
    }

    /// Returns the dynamic list of running OS application windows eligible for process loopback.
    pub fn running_audio_windows(&self) -> &[DesktopAudioSourceEntry] {
        &self.running_audio_windows
    }

    /// Returns local per-user audio settings (volume / local mute) for `user_id` on the active server.
    pub fn user_audio(&self, user_id: SnowflakeId) -> LocalUserAudio {
        self.user_audio
            .get(&self.active_server_id)
            .and_then(|server_map| server_map.get(&user_id))
            .copied()
            .unwrap_or_default()
    }

    /// Returns the current member directory search query.
    pub fn member_search_query(&self) -> &str {
        &self.member_search_query
    }

    /// Returns whether a `412 Precondition Failed` conflict banner should be shown.
    pub fn precondition_conflict(&self) -> bool {
        self.precondition_conflict
    }

    /// Returns the most recently created invite reveal banner payload, if any.
    pub fn created_invite_reveal(&self) -> Option<&CreatedInvite> {
        self.created_invite_reveal.as_ref()
    }

    /// Dismisses the one-time created invite reveal banner.
    pub fn clear_created_invite_reveal(&mut self, cx: &mut Context<Self>) {
        self.created_invite_reveal = None;
        cx.notify();
    }

    /// Returns cached detailed member metadata for `user_id` without issuing any runtime read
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
}

/// Maps a domain [`AppError`] to its localized user-facing message.
pub fn error_message(err: &AppError) -> SharedString {
    match err {
        AppError::InvalidInput => t!("app.error.invalid_input").into(),
        AppError::Validation(detail) => {
            if detail.trim().is_empty() {
                t!("app.error.invalid_input").into()
            } else {
                detail.clone().into()
            }
        }
        AppError::Forbidden => t!("app.error.forbidden").into(),
        AppError::NotFound => t!("app.error.not_found").into(),
        AppError::PreconditionFailed => t!("app.banner.precondition_failed").into(),
        AppError::Conflict => t!("app.error.conflict").into(),
        AppError::UsernameTaken => t!("app.error.username_taken").into(),
        AppError::RoleAlreadyExists => t!("app.error.role_already_exists").into(),
        AppError::GroupLimitReached => t!("app.error.group_limit_reached").into(),
        AppError::ChannelLimitReached => t!("app.error.channel_limit_reached").into(),
        AppError::MuteConflict => t!("app.error.mute_conflict").into(),
        AppError::MuteLimitReached => t!("app.error.mute_limit_reached").into(),
        AppError::ChannelFull => t!("app.channel.channel_full").into(),
        AppError::ChannelNotVoice => t!("app.error.channel_not_voice").into(),
        AppError::VoiceTakeoverRequired => t!("app.error.voice_takeover_required").into(),
        AppError::GroupNotEmpty => t!("app.server_settings.channels.group_not_empty").into(),
        AppError::ProtectedTarget => t!("app.error.protected_target").into(),
        AppError::SelfActionForbidden => t!("app.error.self_action_forbidden").into(),
        AppError::LastOwnerProtected => t!("app.error.last_owner_protected").into(),
        AppError::RoleProtected => t!("app.error.role_protected").into(),
        AppError::RoleInUse => t!("app.error.role_in_use").into(),
        AppError::PrivateParentRequired => t!("app.error.private_parent_required").into(),
        AppError::InvalidCredentials => t!("app.error.invalid_credentials").into(),
        AppError::SessionExpired => t!("app.error.session_expired").into(),
        AppError::InvalidCurrentPassword => t!("app.error.invalid_current_password").into(),
        AppError::InviteInvalid => t!("app.error.invite_invalid").into(),
        AppError::InviteExpired => t!("app.error.invite_expired").into(),
        AppError::InviteRequired => t!("app.error.invite_required").into(),
        AppError::ActivationInvalid => t!("app.error.activation_invalid").into(),
        AppError::OwnerAlreadyExists => t!("app.error.owner_already_exists").into(),
        AppError::Banned => t!("app.onboarding.banned_notice").into(),
        AppError::RegistrationDisabled => t!("app.error.registration_disabled").into(),
        AppError::AuthMethodDisabled => t!("app.error.auth_method_disabled").into(),
        AppError::ZephyrPassUnavailable => t!("app.error.zephyrpass_unavailable").into(),
        AppError::ZephyrPassInvalidTicket => t!("app.error.zephyrpass_invalid_ticket").into(),
        AppError::ZephyrPassCancelled => t!("app.error.zephyrpass_cancelled").into(),
        AppError::ZephyrPassInsufficientScope => {
            t!("app.error.zephyrpass_insufficient_scope").into()
        }
        AppError::ZephyrPassSyncInsufficientScope => {
            t!("app.error.zephyrpass_sync_insufficient_scope").into()
        }
        AppError::ZephyrPassSyncSchemaTooNew => {
            t!("app.error.zephyrpass_sync_schema_too_new").into()
        }
        AppError::ZephyrPassAuthFailed(detail) => {
            if detail.trim().is_empty() {
                t!("app.error.zephyrpass_auth_failed").into()
            } else {
                format!("{}: {detail}", t!("app.error.zephyrpass_auth_failed")).into()
            }
        }
        AppError::AvatarTooLarge => t!("app.error.avatar_too_large").into(),
        AppError::ServerIconTooLarge => t!("app.error.server_icon_too_large").into(),
        AppError::PayloadTooLarge => t!("app.error.payload_too_large").into(),
        AppError::RateLimited => t!("app.error.rate_limited").into(),
        AppError::ServerUnavailable => t!("app.error.server_unavailable").into(),
        AppError::ServerOverloaded => t!("app.error.server_overloaded").into(),
        AppError::NotConnected => t!("app.error.not_connected").into(),
        AppError::Network(detail) => {
            if detail.trim().is_empty() {
                t!("app.error.network").into()
            } else {
                format!("{}: {detail}", t!("app.error.network")).into()
            }
        }
        AppError::VoiceUnreachable => t!("app.error.voice_unreachable").into(),
        AppError::Audio(detail) => {
            if detail.trim().is_empty() {
                t!("app.error.audio").into()
            } else {
                format!("{}: {detail}", t!("app.error.audio")).into()
            }
        }
        AppError::Internal(detail) => {
            if detail.trim().is_empty() {
                t!("app.error.internal").into()
            } else {
                format!("{}: {detail}", t!("app.error.internal")).into()
            }
        }
    }
}

/// Converts a persisted [`ThemePreference`] into GPUI Kit's [`ThemeMode`].
pub const fn theme_preference_to_mode(pref: ThemePreference) -> ThemeMode {
    match pref {
        ThemePreference::Dark => ThemeMode::Dark,
        ThemePreference::Light => ThemeMode::Light,
    }
}

/// Converts GPUI Kit's [`ThemeMode`] into a persisted [`ThemePreference`].
pub const fn theme_mode_to_preference(mode: ThemeMode) -> ThemePreference {
    match mode {
        ThemeMode::Dark => ThemePreference::Dark,
        ThemeMode::Light => ThemePreference::Light,
    }
}

/// Convenience helper for updating an [`Entity<AppStore>`] from UI callbacks.
pub fn with_store(
    store: &Entity<AppStore>,
    cx: &mut App,
    f: impl FnOnce(&mut AppStore, &mut Context<AppStore>),
) {
    store.update(cx, f);
}
