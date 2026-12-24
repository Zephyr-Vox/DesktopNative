//! Pure domain models, state queries, and backend port traits.
//!
//! This module intentionally has no dependency on `gpui-kit` or any concrete
//! mock/network backend implementation.

pub mod avatar;
pub mod id;
pub mod recording;
pub mod server_card;
pub mod settings;
pub mod state;
pub mod sync;
pub mod types;

pub use avatar::{
    AvatarAsset, AvatarImageFormat, AvatarUploadInput, DEFAULT_MEDIA_BASE_URL, GLOBAL_MEDIA_SCOPE,
    MAX_AVATAR_UPLOAD_BYTES, is_valid_media_ref,
};
pub use id::SnowflakeId;
pub use recording::{
    ClearRecordingsReport, DEFAULT_PRE_RECORD_SECS, DEFAULT_RECORDING_BITRATE_KBPS,
    DEFAULT_RECORDING_DURATION_SECS, DEFAULT_RECORDING_STORAGE_MB, MAX_PRE_RECORD_SECS,
    MAX_RECORDING_BITRATE_KBPS, MAX_RECORDING_DURATION_SECS, MAX_RECORDING_STORAGE_MB,
    MIN_PRE_RECORD_SECS, MIN_RECORDING_BITRATE_KBPS, MIN_RECORDING_DURATION_SECS,
    MIN_RECORDING_STORAGE_MB, PRE_RECORD_SECS_OPTIONS, RECORDING_BITRATE_OPTIONS_KBPS,
    RECORDING_DURATION_OPTIONS_SECS, RECORDING_STORAGE_OPTIONS_MB, RecordingFinishedReport,
    RecordingPhase, RecordingSettings, RecordingStatus, RecordingStopReason, RecordingStorageStats,
    format_recording_duration,
};
pub use server_card::{
    DEFAULT_PLAIN_PORT, DEFAULT_TLS_PORT, SCHEME_PLAIN, SCHEME_TLS, SERVER_CARD_VERSION,
    ServerCard, ServerCardError, is_valid_server_id, normalize_base_path, normalize_fingerprint,
};
pub use settings::{
    BackgroundSettings, ClientSettings, DEFAULT_BACKGROUND_BLUR_PX, DEFAULT_BACKGROUND_OPACITY,
    DEFAULT_HIDE_STARTUP_CONSOLE, DEFAULT_WINDOW_HEIGHT, DEFAULT_WINDOW_WIDTH, LogLevelPreference,
    MAX_BACKGROUND_BLUR_PX, MAX_BACKGROUND_OPACITY, MAX_WINDOW_HEIGHT, MAX_WINDOW_WIDTH,
    MIN_BACKGROUND_OPACITY, MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH, ThemePreference,
    UiScalePreference, UpdateSourcePreference, WindowGeometry,
};
use std::collections::{BTreeMap, BTreeSet};
pub use sync::{
    CloudSyncPhase, CloudSyncPreferences, CloudSyncStatus, SYNC_NAMESPACE_SERVERS,
    SYNC_NAMESPACE_SETTINGS, SYNC_SCHEMA_VERSION_SERVERS, SYNC_SCHEMA_VERSION_SETTINGS,
    ServerMergeOutcome, SyncedAudioSettings, SyncedServerEntry, SyncedServersPayload,
    SyncedSettingsPayload, merge_synced_servers, server_sync_key,
};
pub use types::*;

/// Abstract control-plane and state backend consumed by the application layer.
///
/// Stage 1 implements this trait in memory via `mock`; later stages can provide
/// a live HTTP/WS/UDP implementation without changing the UI layer.
pub trait ClientBackend: Send {
    /// Lists all locally configured community servers.
    fn list_servers(&self) -> Vec<ServerProfile>;

    /// Adds a new community server entry from a parsed [`ServerCard`].
    fn add_server(&mut self, card: ServerCard) -> Result<ServerProfile, AppError>;

    /// Updates the saved [`ServerCard`] connection parameters for `server_id`.
    fn update_server_card(
        &mut self,
        server_id: &str,
        card: ServerCard,
    ) -> Result<ServerProfile, AppError>;

    /// Removes a locally saved community server profile and drops any local session for it.
    fn remove_server(&mut self, server_id: &str) -> Result<(), AppError>;

    /// Replaces the pinned SPKI fingerprint for a mismatched server and reconnects.
    fn accept_presented_fingerprint(&mut self, server_id: &str) -> Result<ServerProfile, AppError>;

    /// Completes first-owner activation and immediately signs in as the created owner.
    fn activate_owner(
        &mut self,
        server_id: &str,
        code: &str,
        username: &str,
        password: &str,
        nickname: Option<&str>,
    ) -> Result<(), AppError>;

    /// Completes first-owner activation using a federated ZephyrPass session.
    fn activate_owner_with_zephyrpass(
        &mut self,
        server_id: &str,
        code: &str,
        profile: &ZephyrPassProfile,
    ) -> Result<(), AppError>;

    /// Authenticates an existing local account on `server_id`.
    fn login(&mut self, server_id: &str, username: &str, password: &str) -> Result<(), AppError>;

    /// Authenticates or provisions a ZephyrPass user on `server_id`.
    fn login_with_zephyrpass(
        &mut self,
        server_id: &str,
        profile: &ZephyrPassProfile,
        invite: Option<&str>,
    ) -> Result<(), AppError>;

    /// Registers a new local account and signs it in on `server_id`.
    fn register(
        &mut self,
        server_id: &str,
        username: &str,
        password: &str,
        nickname: Option<&str>,
        invite: Option<&str>,
    ) -> Result<(), AppError>;

    /// Signs out of the current session on `server_id`.
    fn logout(&mut self, server_id: &str) -> Result<(), AppError>;

    /// Refreshes a ZephyrPass-backed user's cached profile on `server_id`.
    fn sync_self_profile(
        &mut self,
        server_id: &str,
        profile: &ZephyrPassProfile,
    ) -> Result<(), AppError>;

    /// Updates a server's display name (`If-Match` protected, requires `server.manage`).
    fn update_server_profile(
        &mut self,
        server_id: &str,
        if_match: &str,
        name: &str,
    ) -> Result<(), AppError>;

    /// Sets or clears a server's custom icon media reference (requires `server.manage`).
    fn set_server_icon(&mut self, server_id: &str, icon: Option<String>) -> Result<(), AppError>;

    /// Returns the latest synchronized state snapshot for `server_id` when authenticated.
    fn snapshot(&self, server_id: &str) -> Option<ServerSnapshot>;

    /// Updates the current user's server-global availability status.
    fn set_presence_status(
        &mut self,
        server_id: &str,
        status: PresenceStatus,
    ) -> Result<(), AppError>;

    /// Joins, moves to, or takes over a voice channel on this client's WS connection.
    fn join_voice_channel(
        &mut self,
        server_id: &str,
        channel_id: SnowflakeId,
    ) -> Result<(), AppError>;

    /// Leaves the active voice channel owned by this client.
    fn leave_voice_channel(&mut self, server_id: &str) -> Result<(), AppError>;

    /// Updates the current user's display nickname.
    fn update_self_nickname(&mut self, server_id: &str, nickname: &str) -> Result<(), AppError>;

    /// Sets or clears the current user's avatar filename.
    fn set_self_avatar(&mut self, server_id: &str, avatar: Option<String>) -> Result<(), AppError>;

    /// Changes the current user's password and revokes all active sessions.
    fn change_self_password(
        &mut self,
        server_id: &str,
        old_password: &str,
        new_password: &str,
    ) -> Result<(), AppError>;

    /// Creates a channel group.
    fn create_group(
        &mut self,
        server_id: &str,
        input: CreateGroupInput,
    ) -> Result<ChannelGroup, AppError>;

    /// Updates an existing channel group with `If-Match` protection.
    fn update_group(
        &mut self,
        server_id: &str,
        input: UpdateGroupInput,
    ) -> Result<ChannelGroup, AppError>;

    /// Deletes an empty channel group with `If-Match` protection.
    fn delete_group(
        &mut self,
        server_id: &str,
        group_id: SnowflakeId,
        if_match: &str,
    ) -> Result<(), AppError>;

    /// Lists ACL allowlist entries for a group.
    fn list_group_access(
        &self,
        server_id: &str,
        group_id: SnowflakeId,
    ) -> Result<Vec<AccessEntry>, AppError>;

    /// Adds a user or role allowlist entry to a group.
    fn add_group_access(
        &mut self,
        server_id: &str,
        group_id: SnowflakeId,
        if_match: &str,
        principal: AccessPrincipal,
    ) -> Result<AccessEntry, AppError>;

    /// Removes a group ACL entry.
    fn delete_group_access(
        &mut self,
        server_id: &str,
        group_id: SnowflakeId,
        access_id: SnowflakeId,
        if_match: &str,
    ) -> Result<(), AppError>;

    /// Creates a permanent or temporary channel.
    fn create_channel(
        &mut self,
        server_id: &str,
        input: CreateChannelInput,
    ) -> Result<Channel, AppError>;

    /// Updates a channel with `If-Match` protection.
    fn update_channel(
        &mut self,
        server_id: &str,
        input: UpdateChannelInput,
    ) -> Result<Channel, AppError>;

    /// Deletes a channel with `If-Match` protection.
    fn delete_channel(
        &mut self,
        server_id: &str,
        channel_id: SnowflakeId,
        if_match: &str,
    ) -> Result<(), AppError>;

    /// Lists ACL allowlist entries for a channel.
    fn list_channel_access(
        &self,
        server_id: &str,
        channel_id: SnowflakeId,
    ) -> Result<Vec<AccessEntry>, AppError>;

    /// Adds a user or role allowlist entry to a channel, optionally granting its private parent group.
    fn add_channel_access(
        &mut self,
        server_id: &str,
        channel_id: SnowflakeId,
        if_match: &str,
        principal: AccessPrincipal,
        grant_parent: bool,
    ) -> Result<AccessEntry, AppError>;

    /// Removes a channel ACL entry.
    fn delete_channel_access(
        &mut self,
        server_id: &str,
        channel_id: SnowflakeId,
        access_id: SnowflakeId,
        if_match: &str,
    ) -> Result<(), AppError>;

    /// Lists detailed user records for member management.
    fn list_users(&self, server_id: &str) -> Result<Vec<UserDetail>, AppError>;

    /// Updates another user's nickname.
    fn admin_update_nickname(
        &mut self,
        server_id: &str,
        user_id: SnowflakeId,
        nickname: &str,
    ) -> Result<(), AppError>;

    /// Resets another user's password and revokes their sessions.
    fn admin_reset_password(
        &mut self,
        server_id: &str,
        user_id: SnowflakeId,
        new_password: &str,
    ) -> Result<(), AppError>;

    /// Kicks a member out of a voice channel without revoking their session.
    fn kick_channel_member(
        &mut self,
        server_id: &str,
        channel_id: SnowflakeId,
        user_id: SnowflakeId,
    ) -> Result<(), AppError>;

    /// Bans a user and revokes all active sessions.
    fn admin_ban_user(&mut self, server_id: &str, user_id: SnowflakeId) -> Result<(), AppError>;

    /// Unbans a previously banned user.
    fn admin_unban_user(&mut self, server_id: &str, user_id: SnowflakeId) -> Result<(), AppError>;

    /// Hard-deletes a user account.
    fn admin_delete_user(&mut self, server_id: &str, user_id: SnowflakeId) -> Result<(), AppError>;

    /// Lists registration invites.
    fn list_invites(&self, server_id: &str) -> Result<Vec<Invite>, AppError>;

    /// Creates a registration invite and returns its one-time plaintext code.
    fn create_invite(
        &mut self,
        server_id: &str,
        input: CreateInviteInput,
    ) -> Result<CreatedInvite, AppError>;

    /// Revokes a registration invite.
    fn delete_invite(&mut self, server_id: &str, invite_id: SnowflakeId) -> Result<(), AppError>;

    /// Creates a custom RBAC role.
    fn create_role(
        &mut self,
        server_id: &str,
        key: &str,
        display_name: &str,
        rank: i64,
    ) -> Result<Role, AppError>;

    /// Updates an existing role's display name and/or rank with `If-Match` protection.
    fn update_role(
        &mut self,
        server_id: &str,
        key: &str,
        if_match: &str,
        display_name: &str,
        rank: Option<i64>,
    ) -> Result<Role, AppError>;

    /// Deletes an unreferenced custom role with `If-Match` protection.
    fn delete_role(&mut self, server_id: &str, key: &str, if_match: &str) -> Result<(), AppError>;

    /// Lists RBAC role bindings visible to the current administrator.
    fn list_bindings(&self, server_id: &str) -> Result<Vec<RoleBinding>, AppError>;

    /// Assigns a non-owner role binding at the given scope.
    fn create_binding(
        &mut self,
        server_id: &str,
        user_id: SnowflakeId,
        role_key: &str,
        scope: ScopeRef,
    ) -> Result<RoleBinding, AppError>;

    /// Removes a non-owner role binding.
    fn delete_binding(&mut self, server_id: &str, binding_id: SnowflakeId) -> Result<(), AppError>;

    /// Loads effective and optional local permission configuration for `scope`.
    fn get_permission_config(
        &self,
        server_id: &str,
        scope: ScopeRef,
    ) -> Result<PermissionConfigView, AppError>;

    /// Replaces the local permission configuration snapshot for `scope` with `If-Match`.
    fn update_permission_config(
        &mut self,
        server_id: &str,
        scope: ScopeRef,
        if_match: &str,
        config: BTreeMap<String, BTreeSet<Permission>>,
    ) -> Result<PermissionConfigView, AppError>;

    /// Resets a scope permission configuration back to inheritance (or server defaults).
    fn reset_permission_config(
        &mut self,
        server_id: &str,
        scope: ScopeRef,
        if_match: &str,
    ) -> Result<PermissionConfigView, AppError>;

    /// Transfers immutable server ownership to another non-banned member.
    fn transfer_ownership(
        &mut self,
        server_id: &str,
        target_user_id: SnowflakeId,
    ) -> Result<(), AppError>;

    /// Lists active moderation mutes at `scope`.
    fn list_mutes(
        &self,
        server_id: &str,
        scope: ScopeRef,
        kind_filter: Option<MuteKind>,
    ) -> Result<Vec<Mute>, AppError>;

    /// Creates a moderation mute.
    fn create_mute(&mut self, server_id: &str, input: CreateMuteInput) -> Result<Mute, AppError>;

    /// Updates a mute's expiration or reason with `If-Match`.
    fn update_mute(
        &mut self,
        server_id: &str,
        mute_id: SnowflakeId,
        if_match: &str,
        duration_minutes: Option<u64>,
        reason: &str,
    ) -> Result<Mute, AppError>;

    /// Removes a moderation mute with `If-Match`.
    fn delete_mute(
        &mut self,
        server_id: &str,
        mute_id: SnowflakeId,
        if_match: &str,
    ) -> Result<(), AppError>;

    /// Returns server runtime metrics.
    fn get_metrics(&self, server_id: &str) -> Result<ServerMetrics, AppError>;

    /// Advances periodic simulation timers (returns `true` if visible state changed).
    fn tick(&mut self, server_id: &str) -> bool;

    /// Returns optional debug controls when running against a mock backend.
    fn debug_controls(&mut self) -> Option<&mut dyn DebugControls> {
        None
    }

    /// Returns read-only debug state snapshot when running against a mock backend.
    fn debug_state(&self, _server_id: &str) -> Option<DebugSimulationState> {
        None
    }
}

/// Snapshot of active Stage-1 mock debug toggles for UI presentation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebugSimulationState {
    /// Current simulated persona on the active server.
    pub persona: MockPersona,
    /// Whether periodic random speaking pulses are enabled.
    pub speaking_pulse_enabled: bool,
    /// Whether a remote participant is emitting desktop audio.
    pub remote_desktop_audio_enabled: bool,
    /// Whether server overload congestion is active.
    pub overload_enabled: bool,
    /// Whether the WS syncing banner is active.
    pub syncing_banner_enabled: bool,
    /// Whether the next write command will fail with `412 PreconditionFailed`.
    pub next_write_412_armed: bool,
}

/// Debug simulation controls exposed exclusively by mock backends during UI verification.
pub trait DebugControls: Send {
    /// Switches the authenticated persona (`Owner`, `Admin`, or `Member`) on `server_id`.
    fn set_persona(&mut self, server_id: &str, persona: MockPersona);

    /// Toggles simulated speaking pulses in the active voice channel.
    fn toggle_speaking_pulse(&mut self, server_id: &str);

    /// Toggles simulated remote desktop audio (`channel_type = 2`) in the active voice channel.
    fn toggle_remote_desktop_audio(&mut self, server_id: &str);

    /// Simulates another logged-in device taking ownership of voice.
    fn simulate_other_device_voice(&mut self, server_id: &str);

    /// Toggles simulated server overload in `voice.stats` and metrics.
    fn toggle_overload(&mut self, server_id: &str);

    /// Toggles the non-blocking WS syncing/reconnecting banner.
    fn toggle_syncing_banner(&mut self, server_id: &str);

    /// Arms a one-shot `412 PreconditionFailed` error for the next guarded write.
    fn arm_next_write_412(&mut self, server_id: &str);

    /// Hot-revokes visibility to a private channel, simulating a live `visibility.*` drop.
    fn hot_revoke_private_channel(&mut self, server_id: &str) -> Option<SnowflakeId>;

    /// Triggers a terminal `auth.revoked` state with the given reason.
    fn trigger_auth_revoked(&mut self, server_id: &str, reason: AuthRevokedReason);

    /// Resets all mock servers and state back to initial fixtures.
    fn reset_all(&mut self);
}
