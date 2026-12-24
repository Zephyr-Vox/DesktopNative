//! Asynchronous Runtime command handle and debug-extension traits consumed by the UI Shell.
//!
//! This module defines the sole contract separating the GPUI UI Shell (`src/app`, `src/ui`)
//! from any concrete runtime implementation (`MockRuntime` today, or the future Tokio +
//! `RustSDK` + `AudioKit` + `Desktop OS Adapter` runtime).

use crate::model::{
    AccessEntry, AccessPrincipal, ActivityPrivacy, AppError, AppUpdateState, AudioDeviceEntry,
    AuthRevokedReason, AvatarAsset, AvatarUploadInput, Channel, ChannelGroup,
    ClearRecordingsReport, ClientSettings, CloudSyncStatus, CreateChannelInput, CreateGroupInput,
    CreateInviteInput, CreateMuteInput, CreatedInvite, DebugSimulationState,
    DesktopAudioSourceEntry, Invite, MockPersona, Mute, MuteKind, Permission, PermissionConfigView,
    PresenceStatus, RecordingStatus, RecordingStorageStats, Role, RoleBinding, ScopeRef,
    ServerCard, ServerMetrics, ServerProfile, ServerSnapshot, SnowflakeId, UpdateChannelInput,
    UpdateGroupInput, UserDetail, ZephyrPassSessionSummary,
};
use crate::runtime::channel::{BoxFuture, EventReceiver, WatchReceiver};
use crate::runtime::events::{LocalAudioCommand, RuntimeEvent, VoiceTelemetry};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Shared thread-safe handle to the active client runtime implementation.
pub type RuntimeHandle = Arc<dyn ClientRuntime>;

/// Startup channels paired with a [`RuntimeHandle`] and consumed on the GPUI foreground thread.
pub struct RuntimeChannels {
    /// Reliable ordered control-plane and lifecycle event stream.
    pub events: EventReceiver<RuntimeEvent>,
    /// High-frequency, latest-only droppable voice telemetry stream.
    pub telemetry: WatchReceiver<VoiceTelemetry>,
}

/// Asynchronous command and query contract implemented by every ZephyrVox client runtime.
///
/// Write methods return [`BoxFuture`] so the UI Shell can `await` completion on GPUI's foreground
/// executor to drive per-operation spinners, modal dismissal, and error toasts while state updates
/// flow back asynchronously via [`RuntimeEvent`] and [`VoiceTelemetry`].
pub trait ClientRuntime: Send + Sync + 'static {
    // -----------------------------------------------------------------------
    // Synchronous Bootstrap Reads (cached in-memory for instant first paint)
    // -----------------------------------------------------------------------

    /// Returns all currently saved server profiles.
    fn initial_servers(&self) -> Vec<ServerProfile>;

    /// Returns the latest cached immutable snapshot for `server_id`, if authenticated.
    fn initial_snapshot(&self, server_id: &str) -> Option<Arc<ServerSnapshot>>;

    /// Returns the initial enumerated audio input devices.
    fn initial_input_devices(&self) -> Vec<AudioDeviceEntry>;

    /// Returns the initial enumerated audio output devices.
    fn initial_output_devices(&self) -> Vec<AudioDeviceEntry>;

    /// Returns the primary desktop audio capture sources.
    fn initial_desktop_sources(&self) -> Vec<DesktopAudioSourceEntry>;

    /// Reports whether the active OS and audio engine support desktop/application audio capture.
    fn desktop_audio_supported(&self) -> bool {
        true
    }

    /// Returns the initial enumerated running desktop windows for process loopback.
    fn initial_running_windows(&self) -> Vec<DesktopAudioSourceEntry>;

    /// Triggers a lightweight one-shot refresh of running desktop audio windows without starting
    /// continuous background window hooks (for example when opening Voice & Audio Settings while
    /// outside a voice channel).
    fn refresh_running_audio_windows(&self) {}

    /// Returns the persisted or effective activity visibility preference for `server_id`.
    fn initial_activity_privacy(&self, server_id: &str) -> ActivityPrivacy;

    /// Returns the persisted client-local settings loaded at runtime startup.
    fn initial_settings(&self) -> ClientSettings;

    /// Returns all currently signed-in desktop ZephyrPass OAuth sessions.
    fn initial_zephyrpass_sessions(&self) -> Vec<ZephyrPassSessionSummary>;

    /// Returns the current desktop ZephyrPass cloud-sync status snapshot.
    fn initial_cloud_sync_status(&self) -> CloudSyncStatus;

    /// Returns the initial local voice channel recorder status snapshot.
    fn initial_recording_status(&self) -> RecordingStatus {
        RecordingStatus::default()
    }

    /// Returns the default client-local recordings directory path (`data_dir/recordings`).
    fn default_recordings_dir(&self) -> String {
        String::new()
    }

    /// Returns the client-local directory path for imported custom workspace backgrounds
    /// (`data_dir/backgrounds`).
    fn backgrounds_dir(&self) -> String {
        String::new()
    }

    /// Scans the active recordings directory on a background worker and returns managed file stats.
    fn recording_storage_stats(&self) -> BoxFuture<'_, Result<RecordingStorageStats, AppError>> {
        Box::pin(async { Ok(RecordingStorageStats::default()) })
    }

    /// Deletes all app-managed `.opus` recordings in the active recordings directory (excluding
    /// any file currently being recorded) on a background worker.
    fn clear_recordings(&self) -> BoxFuture<'_, Result<ClearRecordingsReport, AppError>> {
        Box::pin(async { Ok(ClearRecordingsReport::default()) })
    }

    // -----------------------------------------------------------------------
    // Fire-and-Forget Local Controls & Active Context Hints
    // -----------------------------------------------------------------------

    /// Dispatches a low-latency local audio configuration or capture command.
    fn send_audio_command(&self, command: LocalAudioCommand);

    /// Persists updated client-local settings asynchronously without blocking the UI thread.
    fn save_settings(&self, settings: ClientSettings);

    /// Synchronously flushes any pending client-local settings write before process shutdown.
    fn flush_settings(&self);

    /// Gracefully shuts down active voice sessions, transport connections, and background workers
    /// before process termination.
    fn shutdown(&self) -> BoxFuture<'_, ()>;

    /// Informs the runtime which saved server is currently focused in the UI.
    ///
    /// Allows the runtime to prioritize cold-start synchronization and emit telemetry for the
    /// active workspace.
    fn set_active_server(&self, server_id: &str);

    /// Opens a validated `http://` or `https://` URL in the OS default web browser.
    fn open_external_url(&self, url: String) -> BoxFuture<'_, Result<(), AppError>>;

    // -----------------------------------------------------------------------
    // ZephyrPass OAuth 2.0 & Server Onboarding RPCs
    // -----------------------------------------------------------------------

    /// Starts an interactive browser OAuth 2.0 + PKCE login flow for `issuer`.
    ///
    /// When `include_sync_scope` is `true`, requests progressive `sync` consent alongside default
    /// desktop scopes so cloud settings/server synchronization can run immediately.
    fn start_zephyrpass_login(
        &self,
        issuer: String,
        client_id: Option<String>,
        include_sync_scope: bool,
    ) -> BoxFuture<'_, Result<ZephyrPassSessionSummary, AppError>>;

    /// Cancels any in-flight interactive browser login waiter for `issuer`.
    fn cancel_zephyrpass_login(&self, issuer: String);

    /// Revokes and removes the local desktop ZephyrPass session for `issuer`.
    fn logout_zephyrpass(&self, issuer: String) -> BoxFuture<'_, Result<(), AppError>>;

    /// Checks signed-in ZephyrPass accounts for remote profile updates (`GET /api/v1/me`) and
    /// fans out `POST /api/v2/me/profile/sync` to connected community servers whose cached profile
    /// is out of date.
    ///
    /// When `force` is `false`, frequent triggers (such as repeated window focus returns) are
    /// throttled by a short cooldown; pass `force = true` when returning from the ZephyrPass
    /// management portal.
    fn refresh_zephyrpass_profiles(&self, _force: bool) {}

    /// Runs an immediate ZephyrPass cloud synchronization round-trip for enabled namespaces.
    fn sync_cloud_now(&self) -> BoxFuture<'_, Result<CloudSyncStatus, AppError>>;

    /// Deletes all remote ZephyrPass cloud-sync buckets for the active account while keeping local
    /// settings and server profiles intact.
    fn clear_cloud_sync_data(&self) -> BoxFuture<'_, Result<(), AppError>>;

    /// Adds a new community server profile from a parsed [`ServerCard`].
    fn add_server(&self, card: ServerCard) -> BoxFuture<'_, Result<ServerProfile, AppError>>;

    /// Updates the saved [`ServerCard`] connection parameters for `server_id`.
    fn update_server_card(
        &self,
        server_id: String,
        card: ServerCard,
    ) -> BoxFuture<'_, Result<ServerProfile, AppError>>;

    /// Removes a locally saved server profile and tears down its local session.
    fn remove_server(&self, server_id: String) -> BoxFuture<'_, Result<(), AppError>>;

    /// Re-probes and reconnects an offline or disconnected saved server profile.
    fn reconnect(&self, server_id: String) -> BoxFuture<'_, Result<(), AppError>>;

    /// Accepts the presented TLS SPKI fingerprint for a mismatched server and reconnects.
    fn accept_presented_fingerprint(
        &self,
        server_id: String,
    ) -> BoxFuture<'_, Result<ServerProfile, AppError>>;

    /// Completes first-owner activation with local credentials and signs in as the created owner.
    fn activate_owner(
        &self,
        server_id: String,
        code: String,
        username: String,
        password: String,
        nickname: Option<String>,
    ) -> BoxFuture<'_, Result<(), AppError>>;

    /// Completes first-owner activation using the signed-in ZephyrPass session for `server_id`'s issuer.
    fn activate_owner_with_zephyrpass(
        &self,
        server_id: String,
        code: String,
    ) -> BoxFuture<'_, Result<(), AppError>>;

    /// Signs into an existing local account on `server_id`.
    fn login(
        &self,
        server_id: String,
        username: String,
        password: String,
    ) -> BoxFuture<'_, Result<(), AppError>>;

    /// Signs into `server_id` by minting a fresh ZephyrPass ticket (passing optional `invite` for first-time join).
    fn login_with_zephyrpass(
        &self,
        server_id: String,
        invite: Option<String>,
    ) -> BoxFuture<'_, Result<(), AppError>>;

    /// Registers a new local account and signs in on `server_id`.
    fn register(
        &self,
        server_id: String,
        username: String,
        password: String,
        nickname: Option<String>,
        invite: Option<String>,
    ) -> BoxFuture<'_, Result<(), AppError>>;

    /// Signs out of the current session on `server_id`.
    fn logout(&self, server_id: String) -> BoxFuture<'_, Result<(), AppError>>;

    /// Updates a server's custom display name (`If-Match` protected, requires `server.manage`).
    fn update_server_profile(
        &self,
        server_id: String,
        if_match: String,
        name: String,
    ) -> BoxFuture<'_, Result<(), AppError>>;

    /// Uploads or deletes a server's custom icon (requires `server.manage`), streaming progress via
    /// [`RuntimeEvent::ServerIconUploadProgress`].
    fn set_server_icon(
        &self,
        server_id: String,
        icon: Option<AvatarUploadInput>,
    ) -> BoxFuture<'_, Result<Option<String>, AppError>>;

    // -----------------------------------------------------------------------
    // Self Presence, Voice & Account RPCs
    // -----------------------------------------------------------------------

    /// Updates the current user's server-global presence availability status and reconciles it on
    /// the active control connection.
    fn set_presence_status(
        &self,
        server_id: String,
        status: PresenceStatus,
    ) -> BoxFuture<'_, Result<(), AppError>>;

    /// Updates per-server activity visibility preference and immediately reconciles remote presence.
    fn set_activity_privacy(
        &self,
        server_id: String,
        privacy: ActivityPrivacy,
    ) -> BoxFuture<'_, Result<(), AppError>>;

    /// Joins, moves to, or takes over a voice channel on this client's WS connection.
    fn join_voice_channel(
        &self,
        server_id: String,
        channel_id: SnowflakeId,
    ) -> BoxFuture<'_, Result<(), AppError>>;

    /// Leaves the active voice channel owned by this client.
    fn leave_voice_channel(&self, server_id: String) -> BoxFuture<'_, Result<(), AppError>>;

    /// Updates the local user's display nickname.
    fn update_self_nickname(
        &self,
        server_id: String,
        nickname: String,
    ) -> BoxFuture<'_, Result<(), AppError>>;

    /// Uploads or deletes the local user's avatar, streaming optional progress via
    /// [`RuntimeEvent::AvatarUploadProgress`].
    ///
    /// Returns the newly assigned media reference on upload, or `None` on deletion.
    fn set_self_avatar(
        &self,
        server_id: String,
        avatar: Option<AvatarUploadInput>,
    ) -> BoxFuture<'_, Result<Option<String>, AppError>>;

    /// Syncs a ZephyrPass-authenticated user's profile (`nickname`, `avatar`) on `server_id`
    /// by minting a fresh ZephyrPass ticket and calling `POST /api/v2/me/profile/sync`.
    fn sync_self_profile(&self, server_id: String) -> BoxFuture<'_, Result<(), AppError>>;

    /// Resolves a media object (user avatar or server icon, bare object name or external URL)
    /// from local disk cache or the server's / WebPKI HTTP transport.
    fn fetch_media(
        &self,
        server_id: String,
        media_ref: String,
    ) -> BoxFuture<'_, Result<AvatarAsset, AppError>>;

    /// Changes the local user's password and revokes all active sessions.
    fn change_self_password(
        &self,
        server_id: String,
        old_password: String,
        new_password: String,
    ) -> BoxFuture<'_, Result<(), AppError>>;

    // -----------------------------------------------------------------------
    // Channel Groups, Channels & Private ACL RPCs
    // -----------------------------------------------------------------------

    /// Creates a new channel group.
    fn create_group(
        &self,
        server_id: String,
        input: CreateGroupInput,
    ) -> BoxFuture<'_, Result<ChannelGroup, AppError>>;

    /// Updates an existing channel group with `If-Match` protection.
    fn update_group(
        &self,
        server_id: String,
        input: UpdateGroupInput,
    ) -> BoxFuture<'_, Result<ChannelGroup, AppError>>;

    /// Deletes an empty channel group with `If-Match` protection.
    fn delete_group(
        &self,
        server_id: String,
        group_id: SnowflakeId,
        if_match: String,
    ) -> BoxFuture<'_, Result<(), AppError>>;

    /// Lists ACL allowlist entries for a group.
    fn list_group_access(
        &self,
        server_id: String,
        group_id: SnowflakeId,
    ) -> BoxFuture<'_, Result<Vec<AccessEntry>, AppError>>;

    /// Adds a role or user allowlist entry to a group.
    fn add_group_access(
        &self,
        server_id: String,
        group_id: SnowflakeId,
        if_match: String,
        principal: AccessPrincipal,
    ) -> BoxFuture<'_, Result<AccessEntry, AppError>>;

    /// Removes a group ACL entry.
    fn delete_group_access(
        &self,
        server_id: String,
        group_id: SnowflakeId,
        access_id: SnowflakeId,
        if_match: String,
    ) -> BoxFuture<'_, Result<(), AppError>>;

    /// Creates a permanent or temporary channel.
    fn create_channel(
        &self,
        server_id: String,
        input: CreateChannelInput,
    ) -> BoxFuture<'_, Result<Channel, AppError>>;

    /// Updates a channel with `If-Match` protection.
    fn update_channel(
        &self,
        server_id: String,
        input: UpdateChannelInput,
    ) -> BoxFuture<'_, Result<Channel, AppError>>;

    /// Deletes a channel with `If-Match` protection.
    fn delete_channel(
        &self,
        server_id: String,
        channel_id: SnowflakeId,
        if_match: String,
    ) -> BoxFuture<'_, Result<(), AppError>>;

    /// Lists ACL allowlist entries for a channel.
    fn list_channel_access(
        &self,
        server_id: String,
        channel_id: SnowflakeId,
    ) -> BoxFuture<'_, Result<Vec<AccessEntry>, AppError>>;

    /// Adds an ACL allowlist entry to a channel, optionally granting its private parent group.
    fn add_channel_access(
        &self,
        server_id: String,
        channel_id: SnowflakeId,
        if_match: String,
        principal: AccessPrincipal,
        grant_parent: bool,
    ) -> BoxFuture<'_, Result<AccessEntry, AppError>>;

    /// Removes a channel ACL entry.
    fn delete_channel_access(
        &self,
        server_id: String,
        channel_id: SnowflakeId,
        access_id: SnowflakeId,
        if_match: String,
    ) -> BoxFuture<'_, Result<(), AppError>>;

    // -----------------------------------------------------------------------
    // Members, Moderation & Invites RPCs
    // -----------------------------------------------------------------------

    /// Lists detailed user records for server administration.
    fn list_users(&self, server_id: String) -> BoxFuture<'_, Result<Vec<UserDetail>, AppError>>;

    /// Updates another member's display nickname.
    fn admin_update_nickname(
        &self,
        server_id: String,
        user_id: SnowflakeId,
        nickname: String,
    ) -> BoxFuture<'_, Result<(), AppError>>;

    /// Resets another member's password and revokes their active sessions.
    fn admin_reset_password(
        &self,
        server_id: String,
        user_id: SnowflakeId,
        new_password: String,
    ) -> BoxFuture<'_, Result<(), AppError>>;

    /// Kicks a member out of a voice channel without revoking their session.
    fn kick_channel_member(
        &self,
        server_id: String,
        channel_id: SnowflakeId,
        user_id: SnowflakeId,
    ) -> BoxFuture<'_, Result<(), AppError>>;

    /// Bans a member and revokes all active sessions.
    fn admin_ban_user(
        &self,
        server_id: String,
        user_id: SnowflakeId,
    ) -> BoxFuture<'_, Result<(), AppError>>;

    /// Unbans a previously banned member.
    fn admin_unban_user(
        &self,
        server_id: String,
        user_id: SnowflakeId,
    ) -> BoxFuture<'_, Result<(), AppError>>;

    /// Hard-deletes a member account.
    fn admin_delete_user(
        &self,
        server_id: String,
        user_id: SnowflakeId,
    ) -> BoxFuture<'_, Result<(), AppError>>;

    /// Lists active registration invites.
    fn list_invites(&self, server_id: String) -> BoxFuture<'_, Result<Vec<Invite>, AppError>>;

    /// Creates a registration invite and returns its one-time plaintext code.
    fn create_invite(
        &self,
        server_id: String,
        input: CreateInviteInput,
    ) -> BoxFuture<'_, Result<CreatedInvite, AppError>>;

    /// Revokes a registration invite.
    fn delete_invite(
        &self,
        server_id: String,
        invite_id: SnowflakeId,
    ) -> BoxFuture<'_, Result<(), AppError>>;

    // -----------------------------------------------------------------------
    // RBAC Roles, Bindings, Permission Matrix & Ownership Transfer RPCs
    // -----------------------------------------------------------------------

    /// Creates a custom RBAC role.
    fn create_role(
        &self,
        server_id: String,
        key: String,
        display_name: String,
        rank: i64,
    ) -> BoxFuture<'_, Result<Role, AppError>>;

    /// Updates a role's display name and optional rank (`If-Match` ETag protected).
    fn update_role(
        &self,
        server_id: String,
        key: String,
        if_match: String,
        display_name: String,
        rank: Option<i64>,
    ) -> BoxFuture<'_, Result<Role, AppError>>;

    /// Deletes an unreferenced custom role (`If-Match` ETag protected).
    fn delete_role(
        &self,
        server_id: String,
        key: String,
        if_match: String,
    ) -> BoxFuture<'_, Result<(), AppError>>;

    /// Lists visible RBAC role bindings.
    fn list_bindings(&self, server_id: String)
    -> BoxFuture<'_, Result<Vec<RoleBinding>, AppError>>;

    /// Assigns a non-owner role binding at `scope`.
    fn create_binding(
        &self,
        server_id: String,
        user_id: SnowflakeId,
        role_key: String,
        scope: ScopeRef,
    ) -> BoxFuture<'_, Result<RoleBinding, AppError>>;

    /// Removes a non-owner role binding.
    fn delete_binding(
        &self,
        server_id: String,
        binding_id: SnowflakeId,
    ) -> BoxFuture<'_, Result<(), AppError>>;

    /// Loads effective and optional local permission configuration for `scope`.
    fn get_permission_config(
        &self,
        server_id: String,
        scope: ScopeRef,
    ) -> BoxFuture<'_, Result<PermissionConfigView, AppError>>;

    /// Saves a local permission configuration snapshot for `scope` with `If-Match`.
    fn update_permission_config(
        &self,
        server_id: String,
        scope: ScopeRef,
        if_match: String,
        config: BTreeMap<String, BTreeSet<Permission>>,
    ) -> BoxFuture<'_, Result<PermissionConfigView, AppError>>;

    /// Resets a scope permission configuration to inheritance (or server defaults).
    fn reset_permission_config(
        &self,
        server_id: String,
        scope: ScopeRef,
        if_match: String,
    ) -> BoxFuture<'_, Result<PermissionConfigView, AppError>>;

    /// Transfers immutable server ownership to `target_user_id`.
    fn transfer_ownership(
        &self,
        server_id: String,
        target_user_id: SnowflakeId,
    ) -> BoxFuture<'_, Result<(), AppError>>;

    // -----------------------------------------------------------------------
    // Moderation Mutes & Server Metrics RPCs
    // -----------------------------------------------------------------------

    /// Lists active moderation mutes at `scope`.
    fn list_mutes(
        &self,
        server_id: String,
        scope: ScopeRef,
        kind_filter: Option<MuteKind>,
    ) -> BoxFuture<'_, Result<Vec<Mute>, AppError>>;

    /// Creates a scoped moderation mute.
    fn create_mute(
        &self,
        server_id: String,
        input: CreateMuteInput,
    ) -> BoxFuture<'_, Result<Mute, AppError>>;

    /// Updates an existing mute's duration or reason with `If-Match`.
    fn update_mute(
        &self,
        server_id: String,
        mute_id: SnowflakeId,
        if_match: String,
        duration_minutes: Option<u64>,
        reason: String,
    ) -> BoxFuture<'_, Result<Mute, AppError>>;

    /// Removes a moderation mute with `If-Match`.
    fn delete_mute(
        &self,
        server_id: String,
        mute_id: SnowflakeId,
        if_match: String,
    ) -> BoxFuture<'_, Result<(), AppError>>;

    /// Loads server runtime metrics and LoadController diagnostics.
    fn get_metrics(&self, server_id: String) -> BoxFuture<'_, Result<ServerMetrics, AppError>>;

    // -----------------------------------------------------------------------
    // Application Auto-Updater (Velopack on Windows; no-op elsewhere)
    // -----------------------------------------------------------------------

    /// Returns the latest known [`AppUpdateState`] snapshot for the running installation.
    fn update_state(&self) -> AppUpdateState {
        AppUpdateState::Unsupported
    }

    /// Triggers a non-blocking update check (and automatic background download when newer).
    fn check_for_updates(&self) {}

    /// Schedules the staged update package to apply as soon as this process exits and relaunch
    /// the updated application. The caller should initiate graceful app shutdown immediately on `Ok(())`.
    fn schedule_apply_pending_update_and_restart(&self) -> BoxFuture<'_, Result<(), AppError>> {
        Box::pin(async {
            Err(AppError::Internal(
                "automatic updates are not supported in this runtime".into(),
            ))
        })
    }

    // -----------------------------------------------------------------------
    // Optional Debug Simulation Extension (MockRuntime only)
    // -----------------------------------------------------------------------

    /// Returns optional debug simulation controls when backed by a mock runtime.
    fn debug(&self) -> Option<&dyn DebugRuntime> {
        None
    }
}

/// Optional simulation control interface exposed by mock runtimes for the F12 UI Debug Panel.
///
/// Keeping simulation controls behind this trait ensures the UI Shell never imports `crate::mock`
/// and production runtimes simply return `None` from [`ClientRuntime::debug`].
pub trait DebugRuntime: Send + Sync + 'static {
    /// Returns the current simulation toggle flags for `server_id`.
    fn debug_state(&self, server_id: &str) -> Option<DebugSimulationState>;

    /// Returns the simulated round-trip network latency in milliseconds.
    fn simulated_latency_ms(&self) -> u64;

    /// Updates the simulated round-trip network latency (`0` for synchronous instant responses).
    fn set_simulated_latency_ms(&self, ms: u64);

    /// Switches the active authenticated persona (`Owner`, `Admin`, or `Member`).
    fn set_persona(&self, server_id: &str, persona: MockPersona);

    /// Toggles simulated speaking pulses in the active voice channel.
    fn toggle_speaking_pulse(&self, server_id: &str);

    /// Toggles simulated remote desktop audio (`channel_type = 2`) in the active voice channel.
    fn toggle_remote_desktop_audio(&self, server_id: &str);

    /// Simulates another logged-in device taking over voice ownership.
    fn simulate_other_device_voice(&self, server_id: &str);

    /// Toggles simulated server overload in `voice.stats` and metrics.
    fn toggle_overload(&self, server_id: &str);

    /// Toggles the non-blocking WS syncing banner state.
    fn toggle_syncing_banner(&self, server_id: &str);

    /// Arms a one-shot `412 PreconditionFailed` error for the next guarded write.
    fn arm_next_write_412(&self, server_id: &str);

    /// Hot-revokes access to a private channel, emitting [`RuntimeEvent::ChannelVisibilityRevoked`].
    fn hot_revoke_private_channel(&self, server_id: &str);

    /// Triggers a terminal `auth.revoked` state with `reason`.
    fn trigger_auth_revoked(&self, server_id: &str, reason: AuthRevokedReason);

    /// Resets all mock server fixtures and state back to clean defaults.
    fn reset_all(&self);
}
