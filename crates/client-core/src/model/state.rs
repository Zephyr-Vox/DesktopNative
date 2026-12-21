//! Pure state query and projection helpers derived from [`ServerSnapshot`].

use crate::model::{
    ActiveMute, Channel, ChannelGroup, ChannelMode, MuteKind, Permission, PresenceStatus, Role,
    ScopeRef, ScopeType, ServerSnapshot, SnowflakeId, UserSummary, VoiceMembership,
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

    /// Returns `true` if the current user holds `permission` at `scope`, consulting sparse
    /// `scoped_permissions` overrides before falling back to parent group or server scope.
    pub fn has_scope_perm(&self, scope: ScopeRef, permission: Permission) -> bool {
        if self.is_owner() {
            return true;
        }
        match scope.scope_type {
            ScopeType::Server => self.has_server_perm(permission),
            ScopeType::Group => {
                if let Some(perms) = self.self_state.scoped_permissions.get(&scope) {
                    perms.contains(&Permission::Wildcard) || perms.contains(&permission)
                } else {
                    self.has_server_perm(permission)
                }
            }
            ScopeType::Channel => {
                if let Some(perms) = self.self_state.scoped_permissions.get(&scope) {
                    return perms.contains(&Permission::Wildcard) || perms.contains(&permission);
                }
                if let Some(cid) = scope.id
                    && let Some(gid) = self.channel_by_id(cid).and_then(|ch| ch.group_id)
                {
                    return self.has_scope_perm(ScopeRef::group(gid), permission);
                }
                self.has_server_perm(permission)
            }
        }
    }

    /// Returns `true` if the current user holds `permission` on `group_id`.
    pub fn has_group_perm(&self, group_id: SnowflakeId, permission: Permission) -> bool {
        self.has_scope_perm(ScopeRef::group(group_id), permission)
    }

    /// Returns `true` if the current user holds `permission` on `channel_id`.
    pub fn has_channel_perm(&self, channel_id: SnowflakeId, permission: Permission) -> bool {
        self.has_scope_perm(ScopeRef::channel(channel_id), permission)
    }

    /// Returns `true` if the current user holds `permission` at server scope OR in any scoped override.
    pub fn has_perm_anywhere(&self, permission: Permission) -> bool {
        self.has_server_perm(permission)
            || self
                .self_state
                .scoped_permissions
                .values()
                .any(|perms| perms.contains(&Permission::Wildcard) || perms.contains(&permission))
    }

    /// Returns all active server-enforced mutes applying to the current user inside `channel_id`
    /// (covering server-wide, parent-group, and channel-scoped mutes).
    pub fn active_mutes_for_channel(&self, channel_id: SnowflakeId) -> Vec<&ActiveMute> {
        let parent_group = self.channel_by_id(channel_id).and_then(|ch| ch.group_id);
        self.self_state
            .active_mutes
            .iter()
            .filter(|mute| match mute.scope.scope_type {
                ScopeType::Server => true,
                ScopeType::Group => parent_group.is_some() && mute.scope.id == parent_group,
                ScopeType::Channel => mute.scope.id == Some(channel_id),
            })
            .collect()
    }

    /// Returns the maximum server-scope role rank held by the current user (`-1` if none).
    pub fn self_server_rank(&self) -> i64 {
        self.highest_role_for_keys(&self.self_state.server_role_keys)
            .map(|role| role.rank)
            .unwrap_or(-1)
    }

    /// Returns `true` if the user has any permission justifying management tabs in Server Settings.
    pub fn has_any_management_permission(&self) -> bool {
        self.is_owner()
            || [
                Permission::ServerManage,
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
            .any(|perm| self.has_perm_anywhere(perm))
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
        .any(|perm| self.has_perm_anywhere(perm))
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

    /// Resolves the highest-rank server-scope role held by `user_id` from public snapshot data.
    ///
    /// Available to every authenticated member (including regular `member` accounts without
    /// `user.read`) because server-level role keys are projected directly on `UserSummary`.
    pub fn user_primary_role(&self, user_id: SnowflakeId) -> Option<&Role> {
        let role_keys: &[String] = if user_id == self.self_state.id {
            &self.self_state.server_role_keys
        } else {
            &self.user_by_id(user_id)?.server_role_keys
        };
        self.highest_role_for_keys(role_keys)
    }

    /// Resolves the highest-rank server-scope role held by `user` directly without scanning `users`.
    pub fn user_primary_role_for(&self, user: &UserSummary) -> Option<&Role> {
        let role_keys: &[String] = if user.id == self.self_state.id {
            &self.self_state.server_role_keys
        } else {
            &user.server_role_keys
        };
        self.highest_role_for_keys(role_keys)
    }

    /// Counts non-offline server members in O(N) with zero allocations.
    pub fn online_member_count(&self) -> usize {
        self.users
            .iter()
            .filter(|user| {
                let status = if user.id == self.self_state.id {
                    self.self_state.presence.status
                } else {
                    user.presence.status
                };
                !matches!(status, PresenceStatus::Offline)
            })
            .count()
    }

    // Breaks equal-rank ties deterministically by `(display_name ASC, key ASC)` matching `sorted_roles()`.
    fn highest_role_for_keys(&self, role_keys: &[String]) -> Option<&Role> {
        role_keys
            .iter()
            .filter_map(|key| self.roles.iter().find(|r| r.key == *key))
            .min_by(|a, b| {
                b.rank
                    .cmp(&a.rank)
                    .then_with(|| a.display_name.cmp(&b.display_name))
                    .then_with(|| a.key.cmp(&b.key))
            })
    }

    fn primary_role_rank_for_user(&self, user: &UserSummary) -> Option<i64> {
        self.user_primary_role_for(user).map(|role| role.rank)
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
        let membership = self.voice_membership(user_id)?;
        self.channel_by_id(membership.channel_id)
    }

    /// Returns the voice membership record for `user_id`, if currently in a visible voice channel.
    pub fn voice_membership(&self, user_id: SnowflakeId) -> Option<&VoiceMembership> {
        self.voice_memberships
            .iter()
            .find(|member| member.user_id == user_id)
    }

    /// Returns `true` when the local user is in a voice channel and actively muted for voice
    /// (`MuteKind::Voice`) by server moderation at server, parent-group, or channel scope.
    pub fn is_self_server_muted_voice(&self) -> bool {
        self.local_voice_channel_id().is_some_and(|ch_id| {
            self.active_mutes_for_channel(ch_id)
                .into_iter()
                .any(|m| m.kind == MuteKind::Voice)
        })
    }

    /// Returns `true` when the local user is in a voice channel and actively muted for desktop
    /// audio (`MuteKind::DesktopAudio`) by server moderation.
    pub fn is_self_server_muted_desktop(&self) -> bool {
        self.local_voice_channel_id().is_some_and(|ch_id| {
            self.active_mutes_for_channel(ch_id)
                .into_iter()
                .any(|m| m.kind == MuteKind::DesktopAudio)
        })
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

    /// Splits server members into `(online, offline)` slices filtered by `query` (case-insensitive
    /// nickname), each sorted by `(primary_role.rank DESC, nickname ASC case-insensitive, id ASC)`.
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

        let sort_section = |section: &mut Vec<&UserSummary>| {
            section.sort_by_cached_key(|user| {
                let rank = self.primary_role_rank_for_user(user);
                (
                    std::cmp::Reverse(rank),
                    user.nickname.to_ascii_lowercase(),
                    user.nickname.as_str(),
                    user.id,
                )
            });
        };
        sort_section(&mut online);
        sort_section(&mut offline);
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
    use crate::model::{
        MuteKind, SelfState, UserPresence, Visibility, VoiceConnectionStage, VoiceStats,
    };
    use std::collections::{BTreeMap, BTreeSet};

    fn sample_snapshot() -> ServerSnapshot {
        let g1 = SnowflakeId::new(10);
        let g2 = SnowflakeId::new(20);
        let c1 = SnowflakeId::new(100);
        let c2 = SnowflakeId::new(200);
        let u1 = SnowflakeId::new(1);
        let u2 = SnowflakeId::new(2);

        ServerSnapshot {
            server_id: "default".into(),
            server_name: "Test".into(),
            server_icon: None,
            server_icon_hash: None,
            server_entity_version: 1,
            server_etag: "\"server:default:1\"".into(),
            server_version: "0.1.0".into(),
            local_control_connection_id: "ws-1".into(),
            local_device_id: "dev-local".into(),
            self_state: SelfState {
                id: u1,
                username: "alice".into(),
                nickname: "Alice".into(),
                avatar: None,
                avatar_hash: None,
                auth_source: crate::model::AuthSource::Local,
                server_role_keys: vec!["owner".into()],
                server_permissions: BTreeSet::new(),
                scoped_permissions: BTreeMap::new(),
                active_mutes: Vec::new(),
                presence: UserPresence {
                    status: PresenceStatus::Online,
                    activity: None,
                },
                voice_authority: None,
            },
            users: vec![
                UserSummary {
                    id: u1,
                    username: "alice".into(),
                    nickname: "Alice".into(),
                    avatar: None,
                    avatar_hash: None,
                    server_role_keys: vec!["owner".into()],
                    presence: UserPresence {
                        status: PresenceStatus::Online,
                        activity: None,
                    },
                },
                UserSummary {
                    id: u2,
                    username: "bob".into(),
                    nickname: "Bob".into(),
                    avatar: None,
                    avatar_hash: None,
                    server_role_keys: vec!["member".into()],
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
                    muted: true,
                    deafened: false,
                },
                VoiceMembership {
                    channel_id: c1,
                    user_id: u1,
                    joined_at: 100,
                    muted: false,
                    deafened: false,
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

    #[test]
    fn scoped_permissions_and_active_mutes_resolve_hierarchy() {
        let mut snap = sample_snapshot();
        snap.self_state.server_role_keys = vec!["member".into()];
        snap.self_state.server_permissions.clear();
        snap.self_state.scoped_permissions.insert(
            ScopeRef::group(SnowflakeId::new(10)),
            BTreeSet::from([Permission::ChannelManage, Permission::MemberMute]),
        );
        snap.self_state.scoped_permissions.insert(
            ScopeRef::channel(SnowflakeId::new(200)),
            BTreeSet::from([Permission::ChannelInvite]),
        );
        snap.self_state.active_mutes = vec![
            ActiveMute {
                id: SnowflakeId::new(1),
                scope: ScopeRef::server(),
                kind: MuteKind::DesktopAudio,
                reason: "global".into(),
                expires_at: None,
            },
            ActiveMute {
                id: SnowflakeId::new(2),
                scope: ScopeRef::group(SnowflakeId::new(10)),
                kind: MuteKind::Voice,
                reason: "group".into(),
                expires_at: Some(9_999_999),
            },
            ActiveMute {
                id: SnowflakeId::new(3),
                scope: ScopeRef::channel(SnowflakeId::new(200)),
                kind: MuteKind::Voice,
                reason: "lounge".into(),
                expires_at: None,
            },
        ];

        assert!(!snap.has_server_perm(Permission::ChannelManage));
        assert!(snap.has_group_perm(SnowflakeId::new(10), Permission::ChannelManage));
        // Channel 100 belongs to group 10 and inherits its override.
        assert!(snap.has_channel_perm(SnowflakeId::new(100), Permission::ChannelManage));
        assert!(snap.has_channel_perm(SnowflakeId::new(100), Permission::MemberMute));
        // Channel 200 is ungrouped and has its own explicit override.
        assert!(!snap.has_channel_perm(SnowflakeId::new(200), Permission::ChannelManage));
        assert!(snap.has_channel_perm(SnowflakeId::new(200), Permission::ChannelInvite));
        assert!(snap.can_open_channel_management());
        assert!(snap.has_any_management_permission());

        let mutes_c100 = snap.active_mutes_for_channel(SnowflakeId::new(100));
        assert_eq!(
            mutes_c100.iter().map(|m| m.id).collect::<Vec<_>>(),
            vec![SnowflakeId::new(1), SnowflakeId::new(2)]
        );
        let mutes_c200 = snap.active_mutes_for_channel(SnowflakeId::new(200));
        assert_eq!(
            mutes_c200.iter().map(|m| m.id).collect::<Vec<_>>(),
            vec![SnowflakeId::new(1), SnowflakeId::new(3)]
        );
    }

    #[test]
    fn regular_member_resolves_higher_rank_role_tags_from_public_snapshot() {
        let mut snap = sample_snapshot();
        snap.self_state.id = SnowflakeId::new(2);
        snap.self_state.server_role_keys = vec!["member".into()];
        snap.roles = vec![
            Role {
                key: "owner".into(),
                display_name: "Founder".into(),
                rank: 1_000_000,
                builtin: true,
                immutable: true,
                version: 2,
                etag: String::new(),
            },
            Role {
                key: "member".into(),
                display_name: "Member".into(),
                rank: 100,
                builtin: true,
                immutable: false,
                version: 1,
                etag: String::new(),
            },
        ];

        assert_eq!(
            snap.user_primary_role(SnowflakeId::new(1))
                .map(|r| (r.key.as_str(), r.display_name.as_str())),
            Some(("owner", "Founder"))
        );
        assert_eq!(
            snap.user_primary_role(SnowflakeId::new(2))
                .map(|r| (r.key.as_str(), r.display_name.as_str())),
            Some(("member", "Member"))
        );
    }

    #[test]
    fn partition_members_orders_each_section_by_role_rank_desc_then_nickname() {
        let mut snap = sample_snapshot();
        snap.self_state.id = SnowflakeId::new(3);
        snap.self_state.server_role_keys = vec!["owner".into()];
        snap.self_state.presence.status = PresenceStatus::Online;
        snap.roles = vec![
            Role {
                key: "owner".into(),
                display_name: "Owner".into(),
                rank: 1_000_000,
                builtin: true,
                immutable: true,
                version: 1,
                etag: String::new(),
            },
            Role {
                key: "admin".into(),
                display_name: "Admin".into(),
                rank: 500_000,
                builtin: true,
                immutable: false,
                version: 1,
                etag: String::new(),
            },
            Role {
                key: "member".into(),
                display_name: "Member".into(),
                rank: 100,
                builtin: true,
                immutable: false,
                version: 1,
                etag: String::new(),
            },
        ];
        snap.users = vec![
            UserSummary {
                id: SnowflakeId::new(1),
                username: "m3teorr".into(),
                nickname: "M3teoRR".into(),
                avatar: None,
                avatar_hash: None,
                server_role_keys: vec!["member".into()],
                presence: UserPresence {
                    status: PresenceStatus::Online,
                    activity: None,
                },
            },
            UserSummary {
                id: SnowflakeId::new(2),
                username: "tyouoer".into(),
                nickname: "TyouOer".into(),
                avatar: None,
                avatar_hash: None,
                server_role_keys: vec!["member".into()],
                presence: UserPresence {
                    status: PresenceStatus::Online,
                    activity: None,
                },
            },
            UserSummary {
                id: SnowflakeId::new(3),
                username: "whitepaper".into(),
                nickname: "白芷 WhitePaper".into(),
                avatar: None,
                avatar_hash: None,
                server_role_keys: vec!["owner".into()],
                presence: UserPresence {
                    status: PresenceStatus::Online,
                    activity: None,
                },
            },
            UserSummary {
                id: SnowflakeId::new(4),
                username: "guest".into(),
                nickname: "Aardvark".into(),
                avatar: None,
                avatar_hash: None,
                server_role_keys: vec![],
                presence: UserPresence {
                    status: PresenceStatus::Online,
                    activity: None,
                },
            },
            UserSummary {
                id: SnowflakeId::new(5),
                username: "off_member".into(),
                nickname: "Alpha".into(),
                avatar: None,
                avatar_hash: None,
                server_role_keys: vec!["member".into()],
                presence: UserPresence {
                    status: PresenceStatus::Offline,
                    activity: None,
                },
            },
            UserSummary {
                id: SnowflakeId::new(6),
                username: "off_admin".into(),
                nickname: "Zeta".into(),
                avatar: None,
                avatar_hash: None,
                server_role_keys: vec!["admin".into()],
                presence: UserPresence {
                    status: PresenceStatus::Offline,
                    activity: None,
                },
            },
        ];

        let (online, offline) = snap.partition_members("");
        assert_eq!(
            online.iter().map(|u| u.id).collect::<Vec<_>>(),
            vec![
                SnowflakeId::new(3), // Owner ("白芷 WhitePaper") first despite CJK nickname
                SnowflakeId::new(1), // Member ("M3teoRR")
                SnowflakeId::new(2), // Member ("TyouOer")
                SnowflakeId::new(4), // No role ("Aardvark") last
            ]
        );
        assert_eq!(
            offline.iter().map(|u| u.id).collect::<Vec<_>>(),
            vec![
                SnowflakeId::new(6), // Admin ("Zeta") before Member ("Alpha")
                SnowflakeId::new(5),
            ]
        );
        assert_eq!(snap.online_member_count(), 4);

        // Equal-rank custom roles break ties deterministically by (display_name ASC, key ASC).
        snap.roles.push(Role {
            key: "beta_mod".into(),
            display_name: "Beta Mod".into(),
            rank: 500_000,
            builtin: false,
            immutable: false,
            version: 1,
            etag: String::new(),
        });
        snap.users[0].server_role_keys = vec!["beta_mod".into(), "admin".into()];
        assert_eq!(
            snap.user_primary_role_for(&snap.users[0])
                .map(|r| r.key.as_str()),
            Some("admin")
        );
    }
}
