//! Pure state query and projection helpers derived from [`ServerSnapshot`].

use crate::model::{
    Channel, ChannelGroup, ChannelMode, Permission, PresenceStatus, Role, ServerSnapshot,
    SnowflakeId, UserSummary, VoiceMembership,
};

impl ServerSnapshot {
    /// Returns `true` if the current authenticated user holds the immutable `owner` role.
    pub fn is_owner(&self) -> bool {
        self.self_state
            .server_role_keys
            .iter()
            .any(|key| key == "owner")
            || self
                .self_state
                .server_permissions
                .contains(&Permission::Wildcard)
    }

    /// Returns `true` if the current user holds `permission` at server scope.
    pub fn has_server_perm(&self, permission: Permission) -> bool {
        self.is_owner() || self.self_state.server_permissions.contains(&permission)
    }

    /// Returns the maximum server-scope role rank held by the current user (`-1` if none).
    pub fn self_server_rank(&self) -> i64 {
        self.self_state
            .server_role_keys
            .iter()
            .filter_map(|key| self.roles.iter().find(|role| role.key == *key))
            .map(|role| role.rank)
            .max()
            .unwrap_or(-1)
    }

    /// Returns `true` if the user has any permission justifying management tabs in Server Settings.
    pub fn has_any_management_permission(&self) -> bool {
        self.is_owner()
            || [
                Permission::GroupCreate,
                Permission::GroupManage,
                Permission::ChannelCreate,
                Permission::ChannelCreateTemporary,
                Permission::ChannelManage,
                Permission::ChannelInvite,
                Permission::UserRead,
                Permission::InviteManage,
                Permission::RoleManage,
                Permission::MemberMute,
                Permission::ServerMetrics,
            ]
            .into_iter()
            .any(|perm| self.has_server_perm(perm))
    }

    /// Returns `true` if the user can manage groups or channels (including creating temporary rooms).
    pub fn can_open_channel_management(&self) -> bool {
        [
            Permission::GroupCreate,
            Permission::GroupManage,
            Permission::ChannelCreate,
            Permission::ChannelCreateTemporary,
            Permission::ChannelManage,
            Permission::ChannelInvite,
        ]
        .into_iter()
        .any(|perm| self.has_server_perm(perm))
    }

    /// Returns visible groups ordered by `(position ASC, id ASC)`.
    pub fn sorted_groups(&self) -> Vec<&ChannelGroup> {
        let mut groups: Vec<&ChannelGroup> = self.groups.iter().collect();
        groups.sort_by_key(|group| (group.position, group.id));
        groups
    }

    /// Returns visible ungrouped channels ordered by `(pinned DESC, position ASC, id ASC)`.
    pub fn sorted_ungrouped_channels(&self) -> Vec<&Channel> {
        let mut channels: Vec<&Channel> = self
            .channels
            .iter()
            .filter(|channel| channel.group_id.is_none())
            .collect();
        channels.sort_by_key(|ch| (!ch.pinned, ch.position, ch.id));
        channels
    }

    /// Returns visible channels belonging to `group_id` ordered by `(pinned DESC, position ASC, id ASC)`.
    pub fn sorted_channels_in_group(&self, group_id: SnowflakeId) -> Vec<&Channel> {
        let mut channels: Vec<&Channel> = self
            .channels
            .iter()
            .filter(|channel| channel.group_id == Some(group_id))
            .collect();
        channels.sort_by_key(|ch| (!ch.pinned, ch.position, ch.id));
        channels
    }

    /// Returns all visible voice channels sorted by `(position ASC, id ASC)`.
    pub fn voice_channels(&self) -> Vec<&Channel> {
        let mut channels: Vec<&Channel> = self
            .channels
            .iter()
            .filter(|channel| channel.mode == ChannelMode::Voice)
            .collect();
        channels.sort_by_key(|ch| (ch.position, ch.id));
        channels
    }

    /// Finds a visible channel by ID.
    pub fn channel_by_id(&self, channel_id: SnowflakeId) -> Option<&Channel> {
        self.channels
            .iter()
            .find(|channel| channel.id == channel_id)
    }

    /// Finds a visible group by ID.
    pub fn group_by_id(&self, group_id: SnowflakeId) -> Option<&ChannelGroup> {
        self.groups.iter().find(|group| group.id == group_id)
    }

    /// Finds a user summary by ID.
    pub fn user_by_id(&self, user_id: SnowflakeId) -> Option<&UserSummary> {
        self.users.iter().find(|user| user.id == user_id)
    }

    /// Returns active voice memberships inside `channel_id` ordered by `(joined_at ASC, user_id ASC)`.
    pub fn members_in_channel(&self, channel_id: SnowflakeId) -> Vec<&VoiceMembership> {
        let mut members: Vec<&VoiceMembership> = self
            .voice_memberships
            .iter()
            .filter(|member| member.channel_id == channel_id)
            .collect();
        members.sort_by_key(|member| (member.joined_at, member.user_id));
        members
    }

    /// Returns the voice channel ID that `user_id` is currently occupying, if visible.
    pub fn user_voice_channel(&self, user_id: SnowflakeId) -> Option<&Channel> {
        let membership = self
            .voice_memberships
            .iter()
            .find(|member| member.user_id == user_id)?;
        self.channel_by_id(membership.channel_id)
    }

    /// Returns `true` if this desktop client's WS connection currently owns the user's voice session.
    pub fn local_owns_voice(&self) -> bool {
        self.self_state
            .voice_authority
            .as_ref()
            .is_some_and(|auth| auth.control_connection_id == self.local_control_connection_id)
    }

    /// Returns `true` if another device of the current user currently owns voice.
    pub fn other_device_owns_voice(&self) -> bool {
        self.self_state
            .voice_authority
            .as_ref()
            .is_some_and(|auth| auth.control_connection_id != self.local_control_connection_id)
    }

    /// Returns the voice channel currently held by this client, if any.
    pub fn local_voice_channel_id(&self) -> Option<SnowflakeId> {
        self.local_owns_voice()
            .then(|| {
                self.self_state
                    .voice_authority
                    .as_ref()
                    .map(|a| a.channel_id)
            })
            .flatten()
    }

    /// Splits server members into `(online, offline)` slices filtered by `query` (case-insensitive nickname).
    pub fn partition_members(&self, query: &str) -> (Vec<&UserSummary>, Vec<&UserSummary>) {
        let needle = query.trim().to_ascii_lowercase();
        let mut online = Vec::new();
        let mut offline = Vec::new();

        for user in &self.users {
            if !needle.is_empty() && !user.nickname.to_ascii_lowercase().contains(&needle) {
                continue;
            }
            let status = if user.id == self.self_state.id {
                self.self_state.presence.status
            } else {
                user.presence.status
            };
            if matches!(status, PresenceStatus::Offline) {
                offline.push(user);
            } else {
                online.push(user);
            }
        }

        online.sort_by(|a, b| a.nickname.cmp(&b.nickname).then_with(|| a.id.cmp(&b.id)));
        offline.sort_by(|a, b| a.nickname.cmp(&b.nickname).then_with(|| a.id.cmp(&b.id)));
        (online, offline)
    }

    /// Returns server roles sorted by `(rank DESC, display_name ASC, key ASC)`.
    pub fn sorted_roles(&self) -> Vec<&Role> {
        let mut roles: Vec<&Role> = self.roles.iter().collect();
        roles.sort_by(|a, b| {
            b.rank
                .cmp(&a.rank)
                .then_with(|| a.display_name.cmp(&b.display_name))
                .then_with(|| a.key.cmp(&b.key))
        });
        roles
    }
}
