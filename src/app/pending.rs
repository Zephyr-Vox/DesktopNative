//! Pending operation tracking and cached asynchronous resources for [`crate::app::AppStore`].
//!
//! Centralizing in-flight operation keys and per-resource [`AsyncResource`] caches keeps views
//! free of ad-hoc `is_loading: bool` flags, eliminates synchronous backend reads inside `render()`,
//! and enforces entity-scoped concurrency locks aligned with `If-Match` ETag semantics.

use client_core::model::{
    AccessEntry, AsyncResource, Invite, Mute, MuteKind, PermissionConfigView, RoleBinding,
    ScopeRef, ServerMetrics, SnowflakeId, UserDetail,
};
use std::collections::BTreeMap;

/// Identifies an in-flight asynchronous IO or network operation for button loading states
/// and entity-scoped duplicate-submission guards.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PendingOp {
    /// Probing and persisting a new server card (`GET /api/v2/metadata`).
    AddServer,
    /// Updating the saved `ServerCard` connection settings for a specific server entry.
    UpdateServer(String),
    /// Removing a locally saved server entry and clearing its local session.
    RemoveServer(String),
    /// Re-probing and reconnecting an offline saved server entry.
    ReconnectServer(String),
    /// Accepting a rotated TLS SPKI fingerprint and re-probing.
    AcceptFingerprint,
    /// Interactive browser OAuth 2.0 + PKCE login against a ZephyrPass issuer.
    ZephyrPassLogin(String),
    /// Revoking and removing a desktop ZephyrPass session for an issuer.
    ZephyrPassLogout(String),
    /// Running a manual ZephyrPass cloud settings/server synchronization round-trip.
    CloudSyncNow,
    /// Clearing all remote ZephyrPass cloud-sync buckets for the active account.
    ClearCloudSyncData,
    /// Activating the first server owner (`POST /api/v2/auth/activate` or `activate/zephyrpass`).
    ActivateOwner,
    /// Signing in or registering an account.
    AuthSubmit,
    /// Signing out of the active server session (`POST /api/v2/auth/logout`).
    Logout,
    /// Syncing a federated ZephyrPass user's profile on the active server.
    SyncSelfProfile,
    /// Updating the active server's custom display name (`PATCH /api/v2/servers/:sid`).
    UpdateServerProfile,
    /// Uploading a custom server icon (`PUT /api/v2/servers/:sid/icon`).
    UploadServerIcon,
    /// Removing a custom server icon (`DELETE /api/v2/servers/:sid/icon`).
    DeleteServerIcon,
    /// Joining, switching to, or taking over a voice channel (`POST /voice/join`).
    VoiceJoin(SnowflakeId),
    /// Leaving the currently held voice channel (`POST /voice/leave`).
    VoiceLeave,
    /// Updating the current user's display nickname.
    UpdateSelfNickname,
    /// Uploading a new avatar image for the current user.
    UploadSelfAvatar,
    /// Removing the current user's avatar image.
    DeleteSelfAvatar,
    /// Rotating the current user's password (triggers session revocation).
    ChangeSelfPassword,
    /// Reloading latest state after an optimistic concurrency `412` conflict.
    ReloadConflict,
    /// Creating a new channel group.
    CreateGroup,
    /// Saving or deleting a specific channel group (`If-Match` scoped).
    GroupMutate(SnowflakeId),
    /// Creating a new permanent or temporary channel.
    CreateChannel,
    /// Saving or deleting a specific channel (`If-Match` scoped).
    ChannelMutate(SnowflakeId),
    /// Adding or removing a group ACL entry (mutually exclusive per group ETag).
    GroupAclMutate(SnowflakeId),
    /// Adding or removing a channel ACL entry (mutually exclusive per channel ETag).
    ChannelAclMutate(SnowflakeId),
    /// Running a moderation or administrative action on a specific member (rename, reset, voice kick, ban, delete).
    MemberAction(SnowflakeId),
    /// Creating a new registration invite code.
    CreateInvite,
    /// Revoking a specific registration invite.
    DeleteInvite(SnowflakeId),
    /// Creating a new custom RBAC role.
    CreateRole,
    /// Updating a specific RBAC role's display name or rank by immutable key.
    RoleUpdate(String),
    /// Deleting a specific custom RBAC role by immutable key.
    RoleDelete(String),
    /// Assigning a new scoped role binding.
    CreateBinding,
    /// Removing a specific scoped role binding.
    DeleteBinding(SnowflakeId),
    /// Saving or resetting the permission matrix for `ScopeRef` (`If-Match` scoped).
    PermissionConfigMutate(ScopeRef),
    /// Transferring server ownership to another user.
    TransferOwnership,
    /// Creating a new scoped server moderation mute.
    CreateMute,
    /// Updating or removing a specific moderation mute (`If-Match` scoped).
    MuteMutate(SnowflakeId),
    /// Exporting diagnostic log files to a `.zip` archive.
    ExportLogs,
    /// Clearing persisted diagnostic log files.
    ClearLogs,
    /// Clearing locally saved voice channel recording files.
    ClearRecordings,
    /// Applying a staged application update and restarting the process.
    ApplyUpdate,
}

/// Cached asynchronous resources for on-demand Server Administration pages and sub-views.
#[derive(Debug, Default)]
pub struct AdminResourceCache {
    /// Detailed server member directory (`GET /users`).
    pub users: AsyncResource<Vec<UserDetail>>,
    /// Active registration invite list (`GET /admin/invites`).
    pub invites: AsyncResource<Vec<Invite>>,
    /// Scoped RBAC role bindings (`GET /rbac/bindings`).
    pub bindings: AsyncResource<Vec<RoleBinding>>,
    /// Scope-keyed permission matrices (`GET /rbac/permissions?scope=...`).
    pub perm_configs: BTreeMap<ScopeRef, AsyncResource<PermissionConfigView>>,
    /// Scope- and kind-filtered moderation mute lists (`GET /mutes`).
    pub mutes: BTreeMap<(ScopeRef, Option<MuteKind>), AsyncResource<Vec<Mute>>>,
    /// Group ACL allowlists (`GET /groups/:id/access`).
    pub group_access: BTreeMap<SnowflakeId, AsyncResource<Vec<AccessEntry>>>,
    /// Channel ACL allowlists (`GET /channels/:id/access`).
    pub channel_access: BTreeMap<SnowflakeId, AsyncResource<Vec<AccessEntry>>>,
    /// Server runtime diagnostics metrics (`GET /admin/metrics`).
    pub metrics: AsyncResource<ServerMetrics>,
}

impl AdminResourceCache {
    /// Clears every cached administrative collection (e.g. on server switch, logout, or reset).
    pub fn clear(&mut self) {
        self.users = AsyncResource::Idle;
        self.invites = AsyncResource::Idle;
        self.bindings = AsyncResource::Idle;
        self.perm_configs.clear();
        self.mutes.clear();
        self.group_access.clear();
        self.channel_access.clear();
        self.metrics = AsyncResource::Idle;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn admin_resource_cache_clear_resets_all_collections() {
        let mut cache = AdminResourceCache {
            users: AsyncResource::Ready(Vec::new()),
            invites: AsyncResource::Loading,
            bindings: AsyncResource::Ready(Vec::new()),
            metrics: AsyncResource::Refreshing(ServerMetrics::default()),
            ..AdminResourceCache::default()
        };
        cache
            .mutes
            .insert((ScopeRef::server(), None), AsyncResource::Ready(Vec::new()));
        cache
            .group_access
            .insert(SnowflakeId::new(10), AsyncResource::Ready(Vec::new()));
        cache
            .channel_access
            .insert(SnowflakeId::new(20), AsyncResource::Loading);

        cache.clear();

        assert!(cache.users.needs_fetch());
        assert!(cache.invites.needs_fetch());
        assert!(cache.bindings.needs_fetch());
        assert!(cache.metrics.needs_fetch());
        assert!(cache.perm_configs.is_empty());
        assert!(cache.mutes.is_empty());
        assert!(cache.group_access.is_empty());
        assert!(cache.channel_access.is_empty());
    }

    #[test]
    fn pending_ops_deduplicate_per_entity_scope() {
        let mut set = BTreeSet::new();
        assert!(set.insert(PendingOp::GroupMutate(SnowflakeId::new(1))));
        assert!(!set.insert(PendingOp::GroupMutate(SnowflakeId::new(1))));
        assert!(set.insert(PendingOp::GroupMutate(SnowflakeId::new(2))));
        assert!(set.insert(PendingOp::GroupAclMutate(SnowflakeId::new(1))));
        assert!(set.insert(PendingOp::PermissionConfigMutate(ScopeRef::server())));
        assert!(
            set.insert(PendingOp::PermissionConfigMutate(ScopeRef::group(
                SnowflakeId::new(1)
            )))
        );
        assert_eq!(set.len(), 5);
    }
}
