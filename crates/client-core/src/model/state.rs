//! Pure state query and projection helpers derived from [`ServerSnapshot`].

use crate::model::{
    Channel, ChannelGroup, ChannelMode, Permission, PresenceStatus, Role, ServerSnapshot,
    SnowflakeId, UserSummary, VoiceMembership,
};
use std::collections::HashMap;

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

    /// Returns `true` if `group_id` currently owns at least one visible channel without allocating.
    pub fn has_channels_in_group(&self, group_id: SnowflakeId) -> bool {
        self.channels
            .iter()
            .any(|channel| channel.group_id == Some(group_id))
    }

    /// Builds an O(1) lookup index from user ID to [`UserSummary`] for hot UI render loops.
    pub fn user_index(&self) -> HashMap<SnowflakeId, &UserSummary> {
        let mut index = HashMap::with_capacity(self.users.len());
        for user in &self.users {
            index.insert(user.id, user);
        }
        index
    }

    /// Builds an O(1) map from user ID to their currently occupied visible voice [`Channel`],
    /// avoiding O(users * (memberships + channels)) linear scans inside directory renders.
    pub fn voice_channels_by_user(&self) -> HashMap<SnowflakeId, &Channel> {
        let channels: HashMap<SnowflakeId, &Channel> =
            self.channels.iter().map(|ch| (ch.id, ch)).collect();
        let mut by_user = HashMap::with_capacity(self.voice_memberships.len());
        for membership in &self.voice_memberships {
            if let Some(&channel) = channels.get(&membership.channel_id) {
                by_user.insert(membership.user_id, channel);
            }
        }
        by_user
    }

    /// Groups active voice memberships by channel ID, with each channel's member list sorted by
    /// `(joined_at ASC, user_id ASC)`, avoiding repeated per-channel scans during sidebar renders.
    pub fn voice_members_by_channel(&self) -> HashMap<SnowflakeId, Vec<&VoiceMembership>> {
        let mut grouped: HashMap<SnowflakeId, Vec<&VoiceMembership>> = HashMap::new();
        for membership in &self.voice_memberships {
            grouped
                .entry(membership.channel_id)
                .or_default()
                .push(membership);
        }
        for members in grouped.values_mut() {
            members.sort_by_key(|member| (member.joined_at, member.user_id));
        }
        grouped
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

    /// Returns `true` if this desktop client currently owns the user's voice session (including
    /// while briefly detached during a WebSocket reconnect on the same device).
    pub fn local_owns_voice(&self) -> bool {
        self.self_state
            .voice_authority
            .as_ref()
            .is_some_and(|auth| {
                if auth.detached {
                    !self.local_device_id.is_empty() && auth.device_id == self.local_device_id
                } else {
                    auth.control_connection_id == self.local_control_connection_id
                        || (!self.local_device_id.is_empty()
                            && auth.device_id == self.local_device_id)
                }
            })
    }

    /// Returns `true` if another device of the current user currently owns voice.
    pub fn other_device_owns_voice(&self) -> bool {
        self.self_state.voice_authority.is_some() && !self.local_owns_voice()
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{SelfState, UserPresence, Visibility, VoiceConnectionStage, VoiceStats};
    use std::collections::BTreeSet;

    fn sample_snapshot() -> ServerSnapshot {
        let g1 = SnowflakeId::new(10);
        let g2 = SnowflakeId::new(20);
        let c1 = SnowflakeId::new(100);
        let c2 = SnowflakeId::new(200);
        let u1 = SnowflakeId::new(1);
        let u2 = SnowflakeId::new(2);

        ServerSnapshot {
            server_name: "Test".into(),
            server_version: "0.1.0".into(),
            local_control_connection_id: "ws-1".into(),
            local_device_id: "dev-local".into(),
            self_state: SelfState {
                id: u1,
                username: "alice".into(),
                nickname: "Alice".into(),
                avatar: None,
                server_role_keys: vec!["owner".into()],
                server_permissions: BTreeSet::new(),
                presence: UserPresence {
                    status: PresenceStatus::Online,
                    activity: None,
                },
                voice_authority: None,
            },
            users: vec![
                UserSummary {
                    id: u1,
                    nickname: "Alice".into(),
                    avatar: None,
                    presence: UserPresence {
                        status: PresenceStatus::Online,
                        activity: None,
                    },
                },
                UserSummary {
                    id: u2,
                    nickname: "Bob".into(),
                    avatar: None,
                    presence: UserPresence {
                        status: PresenceStatus::Online,
                        activity: None,
                    },
                },
            ],
            roles: Vec::new(),
            groups: vec![
                ChannelGroup {
                    id: g1,
                    name: "Voice".into(),
                    position: 1,
                    visibility: Visibility::Public,
                    version: 1,
                    etag: String::new(),
                },
                ChannelGroup {
                    id: g2,
                    name: "Empty".into(),
                    position: 2,
                    visibility: Visibility::Public,
                    version: 1,
                    etag: String::new(),
                },
            ],
            channels: vec![
                Channel {
                    id: c1,
                    group_id: Some(g1),
                    name: "Lobby".into(),
                    mode: ChannelMode::Voice,
                    temporary: false,
                    visibility: Visibility::Public,
                    capacity: 32,
                    position: 1,
                    pinned: false,
                    version: 1,
                    etag: String::new(),
                },
                Channel {
                    id: c2,
                    group_id: None,
                    name: "Lounge".into(),
                    mode: ChannelMode::Voice,
                    temporary: false,
                    visibility: Visibility::Public,
                    capacity: 16,
                    position: 2,
                    pinned: false,
                    version: 1,
                    etag: String::new(),
                },
            ],
            voice_memberships: vec![
                VoiceMembership {
                    channel_id: c1,
                    user_id: u2,
                    joined_at: 200,
                },
                VoiceMembership {
                    channel_id: c1,
                    user_id: u1,
                    joined_at: 100,
                },
            ],
            voice_stats: VoiceStats::default(),
            voice_stage: VoiceConnectionStage::Disconnected,
            speaking_users: BTreeSet::new(),
            desktop_audio_users: BTreeSet::new(),
        }
    }

    #[test]
    fn indexed_snapshot_helpers_match_linear_queries() {
        let snap = sample_snapshot();
        assert!(snap.has_channels_in_group(SnowflakeId::new(10)));
        assert!(!snap.has_channels_in_group(SnowflakeId::new(20)));

        let users = snap.user_index();
        assert_eq!(users[&SnowflakeId::new(1)].nickname, "Alice");
        assert_eq!(users[&SnowflakeId::new(2)].nickname, "Bob");

        let by_user = snap.voice_channels_by_user();
        assert_eq!(by_user[&SnowflakeId::new(1)].id, SnowflakeId::new(100));
        assert_eq!(by_user[&SnowflakeId::new(2)].id, SnowflakeId::new(100));

        let by_channel = snap.voice_members_by_channel();
        let ordered: Vec<SnowflakeId> = by_channel[&SnowflakeId::new(100)]
            .iter()
            .map(|m| m.user_id)
            .collect();
        assert_eq!(ordered, vec![SnowflakeId::new(1), SnowflakeId::new(2)]);
        assert!(!by_channel.contains_key(&SnowflakeId::new(200)));
    }
}
