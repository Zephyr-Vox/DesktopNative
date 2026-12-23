//! Pure in-memory mock implementation of [`client_core::runtime::ClientRuntime`] and
//! [`client_core::model::ClientBackend`] for UI development and F12 debugging.

pub mod fixtures;
pub mod runtime;

pub use runtime::MockRuntime;

use crate::fixtures::{
    LOCAL_WS_ID, MockServer, OTHER_DEVICE_WS_ID, build_initial_servers, default_metrics,
    default_server_permission_config,
};
use client_core::model::*;
use std::collections::{BTreeMap, BTreeSet};

/// Interactive in-memory mock backend implementing [`ClientBackend`] and [`DebugControls`].
pub struct MockBackend {
    servers: Vec<MockServer>,
    activity_privacy: BTreeMap<String, ActivityPrivacy>,
}

impl Default for MockBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl MockBackend {
    /// Creates a new [`MockBackend`] populated with the Stage-1 debug server fixtures.
    pub fn new() -> Self {
        Self {
            servers: build_initial_servers(),
            activity_privacy: BTreeMap::new(),
        }
    }

    /// Returns the stored per-server activity visibility preference (defaults to `Public`).
    pub fn activity_privacy(&self, server_id: &str) -> ActivityPrivacy {
        if let Some(privacy) = self.activity_privacy.get(server_id) {
            return *privacy;
        }
        self.server(server_id)
            .ok()
            .and_then(|srv| {
                let actor = srv.current_user_id?;
                srv.presences
                    .get(&actor)
                    .and_then(|p| p.activity.as_ref())
                    .map(|a| a.privacy)
            })
            .unwrap_or_default()
    }

    /// Updates per-server activity visibility and applies it immediately to any active mock presence.
    pub fn set_activity_privacy(
        &mut self,
        server_id: &str,
        privacy: ActivityPrivacy,
    ) -> Result<(), AppError> {
        self.activity_privacy.insert(server_id.to_owned(), privacy);
        let srv = self.server_mut(server_id)?;
        if let Some(actor) = srv.current_user_id
            && let Some(presence) = srv.presences.get_mut(&actor)
            && let Some(activity) = presence.activity.as_mut()
        {
            activity.privacy = privacy;
        }
        Ok(())
    }

    // Finds a server immutably by local profile ID.
    fn server(&self, server_id: &str) -> Result<&MockServer, AppError> {
        self.servers
            .iter()
            .find(|srv| srv.profile.id == server_id)
            .ok_or(AppError::NotFound)
    }

    // Finds a server mutably by local profile ID.
    fn server_mut(&mut self, server_id: &str) -> Result<&mut MockServer, AppError> {
        self.servers
            .iter_mut()
            .find(|srv| srv.profile.id == server_id)
            .ok_or(AppError::NotFound)
    }
}

impl MockServer {
    // Allocates the next positive 63-bit Snowflake ID for this mock server.
    fn alloc_id(&mut self) -> SnowflakeId {
        self.next_id += 1;
        SnowflakeId(self.next_id)
    }

    // Consumes the armed one-shot 412 fault injection flag if set.
    fn check_fault_412(&mut self) -> Result<(), AppError> {
        if self.next_write_412_armed {
            self.next_write_412_armed = false;
            return Err(AppError::PreconditionFailed);
        }
        Ok(())
    }

    // Returns current authenticated user ID or `Forbidden`.
    fn actor_id(&self) -> Result<SnowflakeId, AppError> {
        self.current_user_id.ok_or(AppError::Forbidden)
    }

    // Computes server-scope role keys for `user_id`.
    fn user_server_roles(&self, user_id: SnowflakeId) -> Vec<String> {
        let mut keys: Vec<String> = self
            .bindings
            .iter()
            .filter(|b| b.user_id == user_id && b.scope == ScopeRef::server())
            .map(|b| b.role_key.clone())
            .collect();
        keys.sort();
        keys.dedup();
        keys
    }

    // Computes maximum role rank held by `user_id` at server scope (`-1` if none).
    fn user_server_rank(&self, user_id: SnowflakeId) -> i64 {
        self.user_server_roles(user_id)
            .iter()
            .filter_map(|key| self.roles.iter().find(|role| role.key == *key))
            .map(|role| role.rank)
            .max()
            .unwrap_or(-1)
    }

    // Returns `true` if `user_id` currently holds the `owner` server binding.
    fn is_owner(&self, user_id: SnowflakeId) -> bool {
        self.bindings
            .iter()
            .any(|b| b.user_id == user_id && b.role_key == "owner" && b.scope == ScopeRef::server())
    }

    // Resolves effective server-scope permissions for `user_id`.
    fn user_server_permissions(&self, user_id: SnowflakeId) -> BTreeSet<Permission> {
        if self.is_owner(user_id) {
            return BTreeSet::from([Permission::Wildcard]);
        }
        let server_cfg = self
            .configs
            .get(&ScopeRef::server())
            .map(|(_, map)| map)
            .cloned()
            .unwrap_or_else(default_server_permission_config);
        let mut perms = BTreeSet::new();
        for key in self.user_server_roles(user_id) {
            if let Some(grants) = server_cfg.get(&key) {
                perms.extend(grants.iter().copied());
            }
        }
        perms
    }

    // Returns `true` if the active actor holds `permission` at server scope.
    fn actor_has_perm(&self, permission: Permission) -> bool {
        let Ok(actor) = self.actor_id() else {
            return false;
        };
        let perms = self.user_server_permissions(actor);
        perms.contains(&Permission::Wildcard) || perms.contains(&permission)
    }

    // Resolves `(is_owner, max_rank, permissions)` for `user_id` at channel scope.
    fn user_channel_authority(
        &self,
        user_id: SnowflakeId,
        channel: &Channel,
    ) -> Result<(bool, i64, BTreeSet<Permission>), AppError> {
        let cfg = self
            .resolve_permission_config(ScopeRef::channel(channel.id))?
            .effective;
        let is_owner = self.is_owner(user_id);
        let mut max_rank = -1_i64;
        let mut perms = BTreeSet::new();
        for binding in self.bindings.iter().filter(|b| {
            b.user_id == user_id
                && match b.scope.scope_type {
                    ScopeType::Server => true,
                    ScopeType::Group => {
                        channel.group_id.is_some() && b.scope.id == channel.group_id
                    }
                    ScopeType::Channel => b.scope.id == Some(channel.id),
                }
        }) {
            if let Some(role) = self.roles.iter().find(|r| r.key == binding.role_key) {
                max_rank = max_rank.max(role.rank);
            }
            if is_owner {
                continue;
            }
            if let Some(grants) = cfg.get(&binding.role_key) {
                perms.extend(grants.iter().copied());
            }
        }
        if is_owner {
            perms.insert(Permission::Wildcard);
        }
        Ok((is_owner, max_rank, perms))
    }

    // Checks whether `user_id` can see `group`.
    fn can_see_group(&self, user_id: SnowflakeId, group: &ChannelGroup) -> bool {
        if self.is_owner(user_id) || group.visibility == Visibility::Public {
            return true;
        }
        let user_roles = self.user_server_roles(user_id);
        self.group_access.get(&group.id).is_some_and(|entries| {
            entries.iter().any(|entry| match &entry.principal {
                AccessPrincipal::User(uid) => *uid == user_id,
                AccessPrincipal::Role(key) => user_roles.contains(key),
            })
        })
    }

    // Checks whether `user_id` can access `channel` (including private parent group visibility).
    fn can_see_channel(&self, user_id: SnowflakeId, channel: &Channel) -> bool {
        if self.debug_revoked_channels.contains(&channel.id) {
            return false;
        }
        if self.is_owner(user_id) {
            return true;
        }
        if let Some(group_id) = channel.group_id {
            let Some(group) = self.groups.iter().find(|g| g.id == group_id) else {
                return false;
            };
            if !self.can_see_group(user_id, group) {
                return false;
            }
        }
        if channel.visibility == Visibility::Public {
            return true;
        }
        let user_roles = self.user_server_roles(user_id);
        self.channel_access.get(&channel.id).is_some_and(|entries| {
            entries.iter().any(|entry| match &entry.principal {
                AccessPrincipal::User(uid) => *uid == user_id,
                AccessPrincipal::Role(key) => user_roles.contains(key),
            })
        })
    }

    // Resolves effective permission config View for `scope`.
    fn resolve_permission_config(&self, scope: ScopeRef) -> Result<PermissionConfigView, AppError> {
        let (local, local_version, source, source_version, effective) =
            if let Some((ver, map)) = self.configs.get(&scope) {
                (Some(map.clone()), Some(*ver), scope, *ver, map.clone())
            } else {
                match scope.scope_type {
                    ScopeType::Server => {
                        let map = default_server_permission_config();
                        (Some(map.clone()), Some(1), scope, 1, map)
                    }
                    ScopeType::Group => {
                        let (ver, map) = self
                            .configs
                            .get(&ScopeRef::server())
                            .cloned()
                            .unwrap_or_else(|| (1, default_server_permission_config()));
                        (None, None, ScopeRef::server(), ver, map)
                    }
                    ScopeType::Channel => {
                        let ch_id = scope.id.ok_or(AppError::InvalidInput)?;
                        let ch = self
                            .channels
                            .iter()
                            .find(|c| c.id == ch_id)
                            .ok_or(AppError::NotFound)?;
                        if let Some(gid) = ch.group_id
                            && let Some((ver, map)) = self.configs.get(&ScopeRef::group(gid))
                        {
                            (None, None, ScopeRef::group(gid), *ver, map.clone())
                        } else {
                            let (ver, map) = self
                                .configs
                                .get(&ScopeRef::server())
                                .cloned()
                                .unwrap_or_else(|| (1, default_server_permission_config()));
                            (None, None, ScopeRef::server(), ver, map)
                        }
                    }
                }
            };

        let etag = format!(
            "\"cfg:{:?}:{}:{}\"",
            scope.scope_type,
            scope.id.map(|id| id.raw()).unwrap_or(0),
            local_version.unwrap_or(0) * 1000 + source_version
        );
        Ok(PermissionConfigView {
            scope,
            local,
            local_version,
            source,
            source_version,
            effective,
            etag,
        })
    }

    // Syncs `UserDetail.roles` mirrors from authoritative `server`-scope bindings.
    fn sync_user_role_mirrors(&mut self) {
        let bindings = self.bindings.clone();
        for user in &mut self.users {
            let mut roles: Vec<String> = bindings
                .iter()
                .filter(|b| b.user_id == user.id && b.scope == ScopeRef::server())
                .map(|b| b.role_key.clone())
                .collect();
            roles.sort();
            roles.dedup();
            user.roles = roles;
        }
    }

    // Builds a privacy-projected [`ServerSnapshot`] for the current authenticated user.
    fn build_snapshot(&self) -> Option<ServerSnapshot> {
        let actor_id = self.current_user_id?;
        let self_detail = self.users.iter().find(|u| u.id == actor_id)?;

        // Project server-global presence with privacy filtering for other users.
        let self_presence = self.presences.get(&actor_id).cloned().unwrap_or_default();
        let users: Vec<UserSummary> = self
            .users
            .iter()
            .map(|u| {
                let raw_presence = self.presences.get(&u.id).cloned().unwrap_or_default();
                let projected = if u.id == actor_id {
                    raw_presence
                } else if raw_presence.status == PresenceStatus::Invisible {
                    UserPresence {
                        status: PresenceStatus::Offline,
                        activity: None,
                    }
                } else {
                    let activity = raw_presence
                        .activity
                        .filter(|act| act.privacy == ActivityPrivacy::Public);
                    UserPresence {
                        status: raw_presence.status,
                        activity,
                    }
                };
                UserSummary {
                    id: u.id,
                    username: u.username.clone(),
                    nickname: u.nickname.clone(),
                    avatar: u.avatar.clone(),
                    avatar_hash: u.avatar_hash.clone(),
                    server_role_keys: u.roles.clone(),
                    presence: projected,
                }
            })
            .collect();

        // Filter groups, channels, and voice memberships by visibility rules.
        let groups: Vec<ChannelGroup> = self
            .groups
            .iter()
            .filter(|g| self.can_see_group(actor_id, g))
            .cloned()
            .collect();
        let channels: Vec<Channel> = self
            .channels
            .iter()
            .filter(|c| self.can_see_channel(actor_id, c))
            .cloned()
            .collect();
        let visible_channel_ids: BTreeSet<SnowflakeId> = channels.iter().map(|c| c.id).collect();
        let voice_memberships: Vec<VoiceMembership> = self
            .voice_memberships
            .iter()
            .filter(|m| visible_channel_ids.contains(&m.channel_id))
            .cloned()
            .collect();

        let active_mutes: Vec<ActiveMute> = self
            .mutes
            .iter()
            .filter(|m| m.user_id == actor_id)
            .map(|m| ActiveMute {
                id: m.id,
                scope: m.scope,
                kind: m.kind,
                reason: m.reason.clone(),
                expires_at: m.expires_at,
            })
            .collect();

        Some(ServerSnapshot {
            server_id: self
                .profile
                .canonical_server_id
                .clone()
                .unwrap_or_else(|| "default".into()),
            server_name: self.profile.display_name.clone(),
            server_icon: self.profile.icon.clone(),
            server_icon_hash: self.profile.icon_hash.clone(),
            server_entity_version: self.server_entity_version,
            server_etag: self.server_etag.clone(),
            server_version: self.server_version.clone(),
            local_control_connection_id: LOCAL_WS_ID.to_string(),
            local_device_id: "mock-local-device".to_string(),
            self_state: SelfState {
                id: self_detail.id,
                username: self_detail.username.clone(),
                nickname: self_detail.nickname.clone(),
                avatar: self_detail.avatar.clone(),
                avatar_hash: self_detail.avatar_hash.clone(),
                auth_source: self_detail.auth_source,
                server_role_keys: self.user_server_roles(actor_id),
                server_permissions: self.user_server_permissions(actor_id),
                scoped_permissions: BTreeMap::new(),
                active_mutes,
                presence: self_presence,
                voice_authority: self.voice_authority.clone(),
            },
            users,
            roles: self.roles.clone(),
            groups,
            channels,
            voice_memberships,
            voice_stats: self.voice_stats.clone(),
            voice_stage: self.voice_stage,
            speaking_users: self.speaking_users.clone(),
            desktop_audio_users: self.desktop_audio_users.clone(),
        })
    }
}

/// Validates username shape (`3..=32` chars `[a-zA-Z0-9_.-]`).
fn is_valid_username(username: &str) -> bool {
    (3..=32).contains(&username.len())
        && username
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// Validates password strength (`8..=128` bytes with at least one ASCII letter and digit).
fn is_valid_password(password: &str) -> bool {
    (8..=128).contains(&password.len())
        && password.bytes().any(|b| b.is_ascii_alphabetic())
        && password.bytes().any(|b| b.is_ascii_digit())
}

/// Validates 16-character Base32 activation code shape.
fn is_valid_activation_code(code: &str) -> bool {
    let trimmed = code.trim();
    trimmed.len() == 16
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphabetic() || matches!(b, b'2'..=b'7'))
}

/// Validates 8-character alphanumeric invite code shape.
fn is_valid_invite_code(code: &str) -> bool {
    let trimmed = code.trim();
    trimmed.len() == 8 && trimmed.bytes().all(|b| b.is_ascii_alphanumeric())
}

impl ClientBackend for MockBackend {
    fn list_servers(&self) -> Vec<ServerProfile> {
        self.servers.iter().map(|s| s.profile.clone()).collect()
    }

    fn add_server(&mut self, card: ServerCard) -> Result<ServerProfile, AppError> {
        let mut suffix = self.servers.len() + 1;
        let id = loop {
            let candidate = format!("server-{suffix}");
            if !self.servers.iter().any(|s| s.profile.id == candidate) {
                break candidate;
            }
            suffix += 1;
        };
        let display_name = card.host.clone();
        let mut srv = build_initial_servers().remove(0);
        let canonical_server_id = card
            .server_id
            .clone()
            .unwrap_or_else(|| "default".to_owned());
        srv.profile = ServerProfile {
            id,
            canonical_server_id: Some(canonical_server_id.clone()),
            display_name,
            icon: None,
            icon_hash: None,
            card: card.clone(),
            connection: ServerConnectionState::Unauthenticated,
            auth_status: AuthStatus {
                mode: AuthMode::Hybrid,
                registration_mode: if card.invite.is_some() {
                    RegistrationMode::InviteOnly
                } else {
                    RegistrationMode::Open
                },
                activation_required: false,
                zephyrpass: Some(ZephyrPassMetadata {
                    issuer: crate::fixtures::MOCK_ZEPHYRPASS_ISSUER.into(),
                    audience: format!("mock-{}", card.host),
                    require_server_fp: card.fingerprint.is_some(),
                    verified_client: false,
                }),
            },
            metadata: ServerMetadata {
                protocol_version: 2,
                gateway_version: "0.0.1".into(),
                topology: Topology::Community,
                default_server_id: Some(canonical_server_id),
                media_base_url: DEFAULT_MEDIA_BASE_URL.into(),
                features: vec![
                    "voice".into(),
                    "temporary_channels".into(),
                    "zephyrpass".into(),
                ],
            },
        };
        srv.current_user_id = None;
        srv.voice_authority = None;
        srv.voice_stage = VoiceConnectionStage::Disconnected;
        let profile = srv.profile.clone();
        self.servers.push(srv);
        Ok(profile)
    }

    fn update_server_card(
        &mut self,
        server_id: &str,
        card: ServerCard,
    ) -> Result<ServerProfile, AppError> {
        let srv = self.server_mut(server_id)?;
        let endpoint_changed = srv.profile.card.tls != card.tls
            || srv.profile.card.host != card.host
            || srv.profile.card.port != card.port
            || srv.profile.card.base_path != card.base_path
            || srv.profile.card.fingerprint != card.fingerprint
            || srv.profile.card.server_id != card.server_id;
        if srv.profile.display_name == srv.profile.card.host {
            srv.profile.display_name = card.host.clone();
        }
        if let Some(sid) = card.server_id.clone() {
            srv.profile.canonical_server_id = Some(sid);
        }
        srv.profile.card = card;
        if endpoint_changed {
            // Re-authenticating against a modified endpoint or TLS pin clears any prior session
            // and drops active voice membership so stale credentials never leak across hosts.
            if let Some(uid) = srv.current_user_id.take() {
                srv.voice_memberships.retain(|m| m.user_id != uid);
            }
            srv.voice_authority = None;
            srv.voice_stage = VoiceConnectionStage::Disconnected;
            srv.speaking_users.clear();
            srv.desktop_audio_users.clear();
            srv.profile.connection = ServerConnectionState::Unauthenticated;
        }
        Ok(srv.profile.clone())
    }

    fn remove_server(&mut self, server_id: &str) -> Result<(), AppError> {
        let idx = self
            .servers
            .iter()
            .position(|s| s.profile.id == server_id)
            .ok_or(AppError::NotFound)?;
        self.servers.remove(idx);
        Ok(())
    }

    fn accept_presented_fingerprint(&mut self, server_id: &str) -> Result<ServerProfile, AppError> {
        let srv = self.server_mut(server_id)?;
        let ServerConnectionState::FingerprintMismatch { received, .. } = &srv.profile.connection
        else {
            return Err(AppError::Conflict);
        };
        srv.profile.card.fingerprint = Some(received.clone());
        srv.profile.connection = ServerConnectionState::Unauthenticated;
        Ok(srv.profile.clone())
    }

    fn activate_owner(
        &mut self,
        server_id: &str,
        code: &str,
        username: &str,
        password: &str,
        nickname: Option<&str>,
    ) -> Result<(), AppError> {
        let srv = self.server_mut(server_id)?;
        if !srv.profile.auth_status.activation_required {
            return Err(AppError::OwnerAlreadyExists);
        }
        if !srv.profile.auth_status.mode.allows_local() {
            return Err(AppError::AuthMethodDisabled);
        }
        if !is_valid_activation_code(code) {
            return Err(AppError::ActivationInvalid);
        }
        if !is_valid_username(username) || !is_valid_password(password) {
            return Err(AppError::InvalidInput);
        }

        // Seed owner user and server-scope binding, then transition to ready state.
        let uid = srv.alloc_id();
        let binding_id = srv.alloc_id();
        let display_nick = nickname
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(username)
            .to_string();
        srv.users.push(UserDetail {
            id: uid,
            username: username.to_string(),
            nickname: display_nick,
            avatar: None,
            avatar_hash: None,
            auth_source: AuthSource::Local,
            roles: vec!["owner".into()],
            banned: false,
            last_login_at: Some(1_796_800_100_000),
            created_at: 1_796_800_100_000,
        });
        srv.bindings.push(RoleBinding {
            id: binding_id,
            user_id: uid,
            role_key: "owner".into(),
            scope: ScopeRef::server(),
            created_at: 1_796_800_100_000,
        });
        srv.presences.insert(
            uid,
            UserPresence {
                status: PresenceStatus::Online,
                activity: None,
            },
        );
        srv.profile.auth_status.activation_required = false;
        srv.profile.connection = ServerConnectionState::Ready;
        srv.current_user_id = Some(uid);
        srv.persona = MockPersona::Owner;
        Ok(())
    }

    fn activate_owner_with_zephyrpass(
        &mut self,
        server_id: &str,
        code: &str,
        profile: &ZephyrPassProfile,
    ) -> Result<(), AppError> {
        let srv = self.server_mut(server_id)?;
        if !srv.profile.auth_status.activation_required {
            return Err(AppError::OwnerAlreadyExists);
        }
        if !srv.profile.auth_status.mode.allows_zephyrpass() {
            return Err(AppError::AuthMethodDisabled);
        }
        if !is_valid_activation_code(code) {
            return Err(AppError::ActivationInvalid);
        }

        let uid = srv.alloc_id();
        let binding_id = srv.alloc_id();
        srv.users.push(UserDetail {
            id: uid,
            username: profile.username.clone(),
            nickname: if profile.nickname.trim().is_empty() {
                profile.username.clone()
            } else {
                profile.nickname.clone()
            },
            avatar: profile.avatar_url.clone(),
            avatar_hash: None,
            auth_source: AuthSource::ZephyrPass,
            roles: vec!["owner".into()],
            banned: false,
            last_login_at: Some(1_796_800_100_000),
            created_at: 1_796_800_100_000,
        });
        srv.bindings.push(RoleBinding {
            id: binding_id,
            user_id: uid,
            role_key: "owner".into(),
            scope: ScopeRef::server(),
            created_at: 1_796_800_100_000,
        });
        srv.presences.insert(
            uid,
            UserPresence {
                status: PresenceStatus::Online,
                activity: None,
            },
        );
        srv.profile.auth_status.activation_required = false;
        srv.profile.connection = ServerConnectionState::Ready;
        srv.current_user_id = Some(uid);
        srv.persona = MockPersona::Owner;
        Ok(())
    }

    fn login(&mut self, server_id: &str, username: &str, password: &str) -> Result<(), AppError> {
        let srv = self.server_mut(server_id)?;
        if !srv.profile.auth_status.mode.allows_local() {
            return Err(AppError::AuthMethodDisabled);
        }
        if !is_valid_username(username) || password.is_empty() {
            return Err(AppError::InvalidInput);
        }

        let target = srv
            .users
            .iter()
            .find(|u| {
                u.auth_source == AuthSource::Local && u.username.eq_ignore_ascii_case(username)
            })
            .cloned()
            .ok_or(AppError::InvalidCredentials)?;
        if target.banned {
            return Err(AppError::Banned);
        }

        srv.current_user_id = Some(target.id);
        srv.profile.connection = ServerConnectionState::Ready;
        srv.presences.insert(
            target.id,
            UserPresence {
                status: PresenceStatus::Online,
                activity: None,
            },
        );
        Ok(())
    }

    fn login_with_zephyrpass(
        &mut self,
        server_id: &str,
        profile: &ZephyrPassProfile,
        invite: Option<&str>,
    ) -> Result<(), AppError> {
        let srv = self.server_mut(server_id)?;
        if !srv.profile.auth_status.mode.allows_zephyrpass() {
            return Err(AppError::AuthMethodDisabled);
        }
        if let Some(existing) = srv.users.iter_mut().find(|u| {
            u.auth_source == AuthSource::ZephyrPass
                && u.username.eq_ignore_ascii_case(&profile.username)
        }) {
            if existing.banned {
                return Err(AppError::Banned);
            }
            if !profile.nickname.trim().is_empty() {
                existing.nickname = profile.nickname.clone();
            }
            existing.avatar = profile.avatar_url.clone();
            let uid = existing.id;
            srv.current_user_id = Some(uid);
            srv.profile.connection = ServerConnectionState::Ready;
            srv.presences.insert(
                uid,
                UserPresence {
                    status: PresenceStatus::Online,
                    activity: None,
                },
            );
            return Ok(());
        }

        match srv.profile.auth_status.registration_mode {
            RegistrationMode::Disabled => return Err(AppError::RegistrationDisabled),
            RegistrationMode::InviteOnly => {
                let code = invite
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or(AppError::InviteRequired)?;
                if !is_valid_invite_code(code) {
                    return Err(AppError::InviteInvalid);
                }
            }
            RegistrationMode::Open => {}
        }

        let uid = srv.alloc_id();
        let binding_id = srv.alloc_id();
        srv.users.push(UserDetail {
            id: uid,
            username: profile.username.clone(),
            nickname: if profile.nickname.trim().is_empty() {
                profile.username.clone()
            } else {
                profile.nickname.clone()
            },
            avatar: profile.avatar_url.clone(),
            avatar_hash: None,
            auth_source: AuthSource::ZephyrPass,
            roles: vec!["member".into()],
            banned: false,
            last_login_at: Some(1_796_800_200_000),
            created_at: 1_796_800_200_000,
        });
        srv.bindings.push(RoleBinding {
            id: binding_id,
            user_id: uid,
            role_key: "member".into(),
            scope: ScopeRef::server(),
            created_at: 1_796_800_200_000,
        });
        srv.presences.insert(
            uid,
            UserPresence {
                status: PresenceStatus::Online,
                activity: None,
            },
        );
        srv.current_user_id = Some(uid);
        srv.persona = MockPersona::Member;
        srv.profile.connection = ServerConnectionState::Ready;
        Ok(())
    }

    fn register(
        &mut self,
        server_id: &str,
        username: &str,
        password: &str,
        nickname: Option<&str>,
        invite: Option<&str>,
    ) -> Result<(), AppError> {
        let srv = self.server_mut(server_id)?;
        if !srv.profile.auth_status.mode.allows_local() {
            return Err(AppError::AuthMethodDisabled);
        }
        if !is_valid_username(username) || !is_valid_password(password) {
            return Err(AppError::InvalidInput);
        }
        if srv
            .users
            .iter()
            .any(|u| u.username.eq_ignore_ascii_case(username))
        {
            return Err(AppError::UsernameTaken);
        }
        match srv.profile.auth_status.registration_mode {
            RegistrationMode::Disabled => return Err(AppError::RegistrationDisabled),
            RegistrationMode::InviteOnly => {
                let code = invite
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or(AppError::InviteRequired)?;
                if !is_valid_invite_code(code) {
                    return Err(AppError::InviteInvalid);
                }
            }
            RegistrationMode::Open => {}
        }

        let uid = srv.alloc_id();
        let binding_id = srv.alloc_id();
        let display_nick = nickname
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(username)
            .to_string();
        srv.users.push(UserDetail {
            id: uid,
            username: username.to_string(),
            nickname: display_nick,
            avatar: None,
            avatar_hash: None,
            auth_source: AuthSource::Local,
            roles: vec!["member".into()],
            banned: false,
            last_login_at: Some(1_796_800_200_000),
            created_at: 1_796_800_200_000,
        });
        srv.bindings.push(RoleBinding {
            id: binding_id,
            user_id: uid,
            role_key: "member".into(),
            scope: ScopeRef::server(),
            created_at: 1_796_800_200_000,
        });
        srv.presences.insert(
            uid,
            UserPresence {
                status: PresenceStatus::Online,
                activity: None,
            },
        );
        srv.current_user_id = Some(uid);
        srv.persona = MockPersona::Member;
        srv.profile.connection = ServerConnectionState::Ready;
        Ok(())
    }

    fn logout(&mut self, server_id: &str) -> Result<(), AppError> {
        let srv = self.server_mut(server_id)?;
        if let Some(uid) = srv.current_user_id.take() {
            srv.voice_memberships.retain(|m| m.user_id != uid);
            srv.presences.insert(
                uid,
                UserPresence {
                    status: PresenceStatus::Offline,
                    activity: None,
                },
            );
        }
        srv.voice_authority = None;
        srv.voice_stage = VoiceConnectionStage::Disconnected;
        srv.speaking_users.clear();
        srv.desktop_audio_users.clear();
        srv.profile.connection = ServerConnectionState::Unauthenticated;
        Ok(())
    }

    fn sync_self_profile(
        &mut self,
        server_id: &str,
        profile: &ZephyrPassProfile,
    ) -> Result<(), AppError> {
        let srv = self.server_mut(server_id)?;
        let actor = srv.actor_id()?;
        let user = srv
            .users
            .iter_mut()
            .find(|u| u.id == actor)
            .ok_or(AppError::NotFound)?;
        if user.auth_source != AuthSource::ZephyrPass {
            return Err(AppError::AuthMethodDisabled);
        }
        if !profile.nickname.trim().is_empty() {
            user.nickname = profile.nickname.clone();
        }
        user.avatar = profile.avatar_url.clone();
        Ok(())
    }

    fn update_server_profile(
        &mut self,
        server_id: &str,
        if_match: &str,
        name: &str,
    ) -> Result<(), AppError> {
        let trimmed = name.trim();
        if trimmed.is_empty() || trimmed.chars().count() > 64 {
            return Err(AppError::InvalidInput);
        }
        let srv = self.server_mut(server_id)?;
        if !srv.actor_has_perm(Permission::ServerManage) {
            return Err(AppError::Forbidden);
        }
        srv.check_fault_412()?;
        if srv.server_etag != if_match {
            return Err(AppError::PreconditionFailed);
        }
        srv.profile.display_name = trimmed.to_owned();
        srv.server_entity_version += 1;
        let canonical = srv
            .profile
            .canonical_server_id
            .as_deref()
            .unwrap_or("default");
        srv.server_etag = format!("\"server:{canonical}:{}\"", srv.server_entity_version);
        Ok(())
    }

    fn set_server_icon(&mut self, server_id: &str, icon: Option<String>) -> Result<(), AppError> {
        let srv = self.server_mut(server_id)?;
        if !srv.actor_has_perm(Permission::ServerManage) {
            return Err(AppError::Forbidden);
        }
        srv.profile.icon = icon;
        srv.profile.icon_hash = None;
        srv.server_entity_version += 1;
        let canonical = srv
            .profile
            .canonical_server_id
            .as_deref()
            .unwrap_or("default");
        srv.server_etag = format!("\"server:{canonical}:{}\"", srv.server_entity_version);
        Ok(())
    }

    fn snapshot(&self, server_id: &str) -> Option<ServerSnapshot> {
        self.server(server_id).ok()?.build_snapshot()
    }

    fn set_presence_status(
        &mut self,
        server_id: &str,
        status: PresenceStatus,
    ) -> Result<(), AppError> {
        if status == PresenceStatus::Offline {
            return Err(AppError::InvalidInput);
        }
        let srv = self.server_mut(server_id)?;
        let actor = srv.actor_id()?;
        srv.presences.entry(actor).or_default().status = status;
        Ok(())
    }

    fn join_voice_channel(
        &mut self,
        server_id: &str,
        channel_id: SnowflakeId,
    ) -> Result<(), AppError> {
        let srv = self.server_mut(server_id)?;
        let actor = srv.actor_id()?;
        let channel = srv
            .channels
            .iter()
            .find(|c| c.id == channel_id)
            .cloned()
            .ok_or(AppError::NotFound)?;
        if !srv.can_see_channel(actor, &channel) {
            return Err(AppError::NotFound);
        }
        if channel.mode != ChannelMode::Voice {
            return Err(AppError::ChannelNotVoice);
        }

        // Projected capacity check ensures same-user takeover does not consume a second seat.
        let already_in_channel = srv
            .voice_memberships
            .iter()
            .any(|m| m.user_id == actor && m.channel_id == channel_id);
        let current_count = srv
            .voice_memberships
            .iter()
            .filter(|m| m.channel_id == channel_id)
            .count();
        if !already_in_channel && current_count >= usize::from(channel.capacity) {
            return Err(AppError::ChannelFull);
        }

        // Reuse UDP session when switching channels on the same local WS; allocate on fresh join or takeover.
        let prev_auth = srv.voice_authority.clone();
        let (session_id, generation) = match prev_auth {
            Some(auth) if auth.control_connection_id == LOCAL_WS_ID => {
                (auth.voice_session_id, auth.generation + 1)
            }
            Some(auth) => (
                format!("{:032x}", srv.alloc_id().raw()),
                auth.generation + 1,
            ),
            None => (format!("{:032x}", srv.alloc_id().raw()), 1),
        };

        srv.voice_memberships.retain(|m| m.user_id != actor);
        srv.voice_memberships.push(VoiceMembership {
            user_id: actor,
            channel_id,
            joined_at: 1_796_800_300_000 + (srv.tick_counter as i64) * 1_000,
            muted: false,
            deafened: false,
        });
        srv.voice_authority = Some(VoiceAuthority {
            channel_id,
            control_connection_id: LOCAL_WS_ID.to_string(),
            voice_session_id: session_id,
            generation,
            encrypted: srv.profile.card.tls,
            device_id: "mock-local-device".to_string(),
            detached: false,
        });
        srv.voice_stage = VoiceConnectionStage::Connected;
        refresh_active_voice_signals(srv);
        Ok(())
    }

    fn leave_voice_channel(&mut self, server_id: &str) -> Result<(), AppError> {
        let srv = self.server_mut(server_id)?;
        let actor = srv.actor_id()?;
        let Some(auth) = &srv.voice_authority else {
            return Ok(());
        };
        if auth.control_connection_id != LOCAL_WS_ID {
            return Err(AppError::Conflict);
        }
        srv.voice_memberships.retain(|m| m.user_id != actor);
        srv.voice_authority = None;
        srv.voice_stage = VoiceConnectionStage::Disconnected;
        srv.speaking_users.clear();
        srv.desktop_audio_users.clear();
        Ok(())
    }

    fn update_self_nickname(&mut self, server_id: &str, nickname: &str) -> Result<(), AppError> {
        let trimmed = nickname.trim();
        if trimmed.chars().count() > 32 {
            return Err(AppError::InvalidInput);
        }
        let srv = self.server_mut(server_id)?;
        let actor = srv.actor_id()?;
        if trimmed.is_empty() {
            return Ok(());
        }
        let user = srv
            .users
            .iter_mut()
            .find(|u| u.id == actor)
            .ok_or(AppError::NotFound)?;
        if user.auth_source == AuthSource::ZephyrPass {
            return Err(AppError::AuthMethodDisabled);
        }
        user.nickname = trimmed.to_string();
        Ok(())
    }

    fn set_self_avatar(&mut self, server_id: &str, avatar: Option<String>) -> Result<(), AppError> {
        let srv = self.server_mut(server_id)?;
        let actor = srv.actor_id()?;
        let user = srv
            .users
            .iter_mut()
            .find(|u| u.id == actor)
            .ok_or(AppError::NotFound)?;
        if user.auth_source == AuthSource::ZephyrPass {
            return Err(AppError::AuthMethodDisabled);
        }
        user.avatar = avatar;
        Ok(())
    }

    fn change_self_password(
        &mut self,
        server_id: &str,
        old_password: &str,
        new_password: &str,
    ) -> Result<(), AppError> {
        if old_password.is_empty() || !is_valid_password(new_password) {
            return Err(AppError::InvalidInput);
        }
        let srv = self.server_mut(server_id)?;
        let actor = srv.actor_id()?;
        if srv
            .users
            .iter()
            .find(|u| u.id == actor)
            .is_some_and(|u| u.auth_source == AuthSource::ZephyrPass)
        {
            return Err(AppError::AuthMethodDisabled);
        }
        srv.voice_memberships.retain(|m| m.user_id != actor);
        srv.voice_authority = None;
        srv.voice_stage = VoiceConnectionStage::Disconnected;
        srv.profile.connection = ServerConnectionState::Revoked(AuthRevokedReason::PasswordChanged);
        Ok(())
    }

    fn create_group(
        &mut self,
        server_id: &str,
        input: CreateGroupInput,
    ) -> Result<ChannelGroup, AppError> {
        let name = input.name.trim();
        if name.is_empty() || name.chars().count() > 64 {
            return Err(AppError::InvalidInput);
        }
        let srv = self.server_mut(server_id)?;
        if !srv.actor_has_perm(Permission::GroupCreate) {
            return Err(AppError::Forbidden);
        }
        srv.check_fault_412()?;
        let actor = srv.actor_id()?;
        let id = srv.alloc_id();
        let group = ChannelGroup {
            id,
            name: name.to_string(),
            position: input.position,
            visibility: input.visibility,
            version: 1,
            etag: String::new(),
        };
        srv.groups.push(group.clone());
        if input.visibility == Visibility::Private && !srv.is_owner(actor) {
            let acl_id = srv.alloc_id();
            srv.group_access.entry(id).or_default().push(AccessEntry {
                id: acl_id,
                principal: AccessPrincipal::User(actor),
                created_at: 1_796_800_400_000,
            });
        }
        Ok(group)
    }

    fn update_group(
        &mut self,
        server_id: &str,
        input: UpdateGroupInput,
    ) -> Result<ChannelGroup, AppError> {
        let name = input.name.trim();
        if name.is_empty() || name.chars().count() > 64 {
            return Err(AppError::InvalidInput);
        }
        let srv = self.server_mut(server_id)?;
        if !srv.actor_has_perm(Permission::GroupManage) {
            return Err(AppError::Forbidden);
        }
        srv.check_fault_412()?;
        let group = srv
            .groups
            .iter_mut()
            .find(|g| g.id == input.group_id)
            .ok_or(AppError::NotFound)?;
        if group.etag() != input.if_match {
            return Err(AppError::PreconditionFailed);
        }
        group.name = name.to_string();
        group.position = input.position;
        group.visibility = input.visibility;
        group.version += 1;
        Ok(group.clone())
    }

    fn delete_group(
        &mut self,
        server_id: &str,
        group_id: SnowflakeId,
        if_match: &str,
    ) -> Result<(), AppError> {
        let srv = self.server_mut(server_id)?;
        if !srv.actor_has_perm(Permission::GroupManage) {
            return Err(AppError::Forbidden);
        }
        srv.check_fault_412()?;
        let group = srv
            .groups
            .iter()
            .find(|g| g.id == group_id)
            .ok_or(AppError::NotFound)?;
        if group.etag() != if_match {
            return Err(AppError::PreconditionFailed);
        }
        if srv.channels.iter().any(|c| c.group_id == Some(group_id)) {
            return Err(AppError::GroupNotEmpty);
        }
        srv.groups.retain(|g| g.id != group_id);
        srv.group_access.remove(&group_id);
        srv.configs.remove(&ScopeRef::group(group_id));
        srv.mutes.retain(|m| m.scope != ScopeRef::group(group_id));
        Ok(())
    }

    fn list_group_access(
        &self,
        server_id: &str,
        group_id: SnowflakeId,
    ) -> Result<Vec<AccessEntry>, AppError> {
        let srv = self.server(server_id)?;
        if !srv.actor_has_perm(Permission::GroupManage) {
            return Err(AppError::Forbidden);
        }
        Ok(srv.group_access.get(&group_id).cloned().unwrap_or_default())
    }

    fn add_group_access(
        &mut self,
        server_id: &str,
        group_id: SnowflakeId,
        if_match: &str,
        principal: AccessPrincipal,
    ) -> Result<AccessEntry, AppError> {
        let srv = self.server_mut(server_id)?;
        if !srv.actor_has_perm(Permission::GroupManage) {
            return Err(AppError::Forbidden);
        }
        srv.check_fault_412()?;
        let group = srv
            .groups
            .iter_mut()
            .find(|g| g.id == group_id)
            .ok_or(AppError::NotFound)?;
        if group.etag() != if_match {
            return Err(AppError::PreconditionFailed);
        }
        if let Some(existing) = srv
            .group_access
            .get(&group_id)
            .and_then(|list| list.iter().find(|e| e.principal == principal))
        {
            return Ok(existing.clone());
        }
        group.version += 1;
        let entry = AccessEntry {
            id: srv.alloc_id(),
            principal,
            created_at: 1_796_800_450_000,
        };
        srv.group_access
            .entry(group_id)
            .or_default()
            .push(entry.clone());
        Ok(entry)
    }

    fn delete_group_access(
        &mut self,
        server_id: &str,
        group_id: SnowflakeId,
        access_id: SnowflakeId,
        if_match: &str,
    ) -> Result<(), AppError> {
        let srv = self.server_mut(server_id)?;
        if !srv.actor_has_perm(Permission::GroupManage) {
            return Err(AppError::Forbidden);
        }
        srv.check_fault_412()?;
        let group = srv
            .groups
            .iter_mut()
            .find(|g| g.id == group_id)
            .ok_or(AppError::NotFound)?;
        if group.etag() != if_match {
            return Err(AppError::PreconditionFailed);
        }
        let entries = srv.group_access.entry(group_id).or_default();
        let before = entries.len();
        entries.retain(|e| e.id != access_id);
        if entries.len() == before {
            return Err(AppError::NotFound);
        }
        group.version += 1;
        Ok(())
    }

    fn create_channel(
        &mut self,
        server_id: &str,
        input: CreateChannelInput,
    ) -> Result<Channel, AppError> {
        let name = input.name.trim();
        if name.is_empty() || name.chars().count() > 64 || !(1..=256).contains(&input.capacity) {
            return Err(AppError::InvalidInput);
        }
        if input.temporary && input.mode != ChannelMode::Voice {
            return Err(AppError::Conflict);
        }
        let srv = self.server_mut(server_id)?;
        let required_perm = if input.temporary {
            Permission::ChannelCreateTemporary
        } else {
            Permission::ChannelCreate
        };
        if !srv.actor_has_perm(required_perm) {
            return Err(AppError::Forbidden);
        }
        srv.check_fault_412()?;
        let actor = srv.actor_id()?;
        let id = srv.alloc_id();
        let channel = Channel {
            id,
            group_id: input.group_id,
            name: name.to_string(),
            mode: input.mode,
            temporary: input.temporary,
            visibility: input.visibility,
            capacity: input.capacity,
            position: input.position,
            pinned: input.pinned,
            version: 1,
            etag: String::new(),
        };
        srv.channels.push(channel.clone());
        if input.visibility == Visibility::Private && !srv.is_owner(actor) {
            let acl_id = srv.alloc_id();
            srv.channel_access.entry(id).or_default().push(AccessEntry {
                id: acl_id,
                principal: AccessPrincipal::User(actor),
                created_at: 1_796_800_500_000,
            });
        }
        Ok(channel)
    }

    fn update_channel(
        &mut self,
        server_id: &str,
        input: UpdateChannelInput,
    ) -> Result<Channel, AppError> {
        let name = input.name.trim();
        if name.is_empty() || name.chars().count() > 64 || !(1..=256).contains(&input.capacity) {
            return Err(AppError::InvalidInput);
        }
        let srv = self.server_mut(server_id)?;
        if !srv.actor_has_perm(Permission::ChannelManage) {
            return Err(AppError::Forbidden);
        }
        srv.check_fault_412()?;
        let active_members = srv
            .voice_memberships
            .iter()
            .filter(|m| m.channel_id == input.channel_id)
            .count();
        if usize::from(input.capacity) < active_members {
            return Err(AppError::Conflict);
        }

        // Freeze effective permissions locally when moving an inheriting channel to another parent.
        let moving_parent = srv
            .channels
            .iter()
            .find(|c| c.id == input.channel_id)
            .map(|c| c.group_id != input.group_id)
            .unwrap_or(false);
        if moving_parent
            && !srv
                .configs
                .contains_key(&ScopeRef::channel(input.channel_id))
        {
            let effective = srv
                .resolve_permission_config(ScopeRef::channel(input.channel_id))?
                .effective;
            srv.configs
                .insert(ScopeRef::channel(input.channel_id), (1, effective));
        }

        let channel = srv
            .channels
            .iter_mut()
            .find(|c| c.id == input.channel_id)
            .ok_or(AppError::NotFound)?;
        if channel.etag() != input.if_match {
            return Err(AppError::PreconditionFailed);
        }
        channel.group_id = input.group_id;
        channel.name = name.to_string();
        channel.visibility = input.visibility;
        channel.capacity = input.capacity;
        channel.position = input.position;
        channel.pinned = input.pinned;
        channel.version += 1;
        Ok(channel.clone())
    }

    fn delete_channel(
        &mut self,
        server_id: &str,
        channel_id: SnowflakeId,
        if_match: &str,
    ) -> Result<(), AppError> {
        let srv = self.server_mut(server_id)?;
        if !srv.actor_has_perm(Permission::ChannelManage) {
            return Err(AppError::Forbidden);
        }
        srv.check_fault_412()?;
        let channel = srv
            .channels
            .iter()
            .find(|c| c.id == channel_id)
            .ok_or(AppError::NotFound)?;
        if channel.etag() != if_match {
            return Err(AppError::PreconditionFailed);
        }
        srv.channels.retain(|c| c.id != channel_id);
        srv.channel_access.remove(&channel_id);
        srv.configs.remove(&ScopeRef::channel(channel_id));
        srv.mutes
            .retain(|m| m.scope != ScopeRef::channel(channel_id));
        srv.voice_memberships.retain(|m| m.channel_id != channel_id);
        if srv
            .voice_authority
            .as_ref()
            .is_some_and(|a| a.channel_id == channel_id)
        {
            srv.voice_authority = None;
            srv.voice_stage = VoiceConnectionStage::Disconnected;
            srv.speaking_users.clear();
            srv.desktop_audio_users.clear();
        }
        Ok(())
    }

    fn list_channel_access(
        &self,
        server_id: &str,
        channel_id: SnowflakeId,
    ) -> Result<Vec<AccessEntry>, AppError> {
        let srv = self.server(server_id)?;
        if !srv.actor_has_perm(Permission::ChannelManage) {
            return Err(AppError::Forbidden);
        }
        Ok(srv
            .channel_access
            .get(&channel_id)
            .cloned()
            .unwrap_or_default())
    }

    fn add_channel_access(
        &mut self,
        server_id: &str,
        channel_id: SnowflakeId,
        if_match: &str,
        principal: AccessPrincipal,
        grant_parent: bool,
    ) -> Result<AccessEntry, AppError> {
        let srv = self.server_mut(server_id)?;
        if !srv.actor_has_perm(Permission::ChannelInvite) {
            return Err(AppError::Forbidden);
        }
        srv.check_fault_412()?;
        let ch = srv
            .channels
            .iter()
            .find(|c| c.id == channel_id)
            .cloned()
            .ok_or(AppError::NotFound)?;
        if ch.etag() != if_match {
            return Err(AppError::PreconditionFailed);
        }

        // Enforce private parent group visibility contract (`409` code 5 unless `grant_parent`).
        if let Some(parent_id) = ch.group_id
            && let Some(parent) = srv.groups.iter().find(|g| g.id == parent_id).cloned()
            && parent.visibility == Visibility::Private
        {
            let has_parent = srv
                .group_access
                .get(&parent_id)
                .is_some_and(|list| list.iter().any(|e| e.principal == principal));
            if !has_parent {
                if !grant_parent {
                    return Err(AppError::PrivateParentRequired);
                }
                if !srv.actor_has_perm(Permission::GroupManage) {
                    return Err(AppError::Forbidden);
                }
                let parent_acl_id = srv.alloc_id();
                srv.group_access
                    .entry(parent_id)
                    .or_default()
                    .push(AccessEntry {
                        id: parent_acl_id,
                        principal: principal.clone(),
                        created_at: 1_796_800_550_000,
                    });
                if let Some(g) = srv.groups.iter_mut().find(|g| g.id == parent_id) {
                    g.version += 1;
                }
            }
        } else if grant_parent {
            return Err(AppError::PrivateParentRequired);
        }

        if let Some(existing) = srv
            .channel_access
            .get(&channel_id)
            .and_then(|list| list.iter().find(|e| e.principal == principal))
        {
            return Ok(existing.clone());
        }
        let entry = AccessEntry {
            id: srv.alloc_id(),
            principal,
            created_at: 1_796_800_550_000,
        };
        srv.channel_access
            .entry(channel_id)
            .or_default()
            .push(entry.clone());
        if let Some(c) = srv.channels.iter_mut().find(|c| c.id == channel_id) {
            c.version += 1;
        }
        Ok(entry)
    }

    fn delete_channel_access(
        &mut self,
        server_id: &str,
        channel_id: SnowflakeId,
        access_id: SnowflakeId,
        if_match: &str,
    ) -> Result<(), AppError> {
        let srv = self.server_mut(server_id)?;
        if !srv.actor_has_perm(Permission::ChannelInvite) {
            return Err(AppError::Forbidden);
        }
        srv.check_fault_412()?;
        let channel = srv
            .channels
            .iter_mut()
            .find(|c| c.id == channel_id)
            .ok_or(AppError::NotFound)?;
        if channel.etag() != if_match {
            return Err(AppError::PreconditionFailed);
        }
        let entries = srv.channel_access.entry(channel_id).or_default();
        let before = entries.len();
        entries.retain(|e| e.id != access_id);
        if entries.len() == before {
            return Err(AppError::NotFound);
        }
        channel.version += 1;
        Ok(())
    }

    fn list_users(&self, server_id: &str) -> Result<Vec<UserDetail>, AppError> {
        let srv = self.server(server_id)?;
        if !srv.actor_has_perm(Permission::UserRead) {
            return Err(AppError::Forbidden);
        }
        Ok(srv.users.clone())
    }

    fn admin_update_nickname(
        &mut self,
        server_id: &str,
        user_id: SnowflakeId,
        nickname: &str,
    ) -> Result<(), AppError> {
        let trimmed = nickname.trim();
        if trimmed.is_empty() || trimmed.chars().count() > 32 {
            return Err(AppError::InvalidInput);
        }
        let srv = self.server_mut(server_id)?;
        if !srv.actor_has_perm(Permission::UserUpdate) {
            return Err(AppError::Forbidden);
        }
        let user = srv
            .users
            .iter_mut()
            .find(|u| u.id == user_id)
            .ok_or(AppError::NotFound)?;
        if user.auth_source == AuthSource::ZephyrPass {
            return Err(AppError::AuthMethodDisabled);
        }
        user.nickname = trimmed.to_string();
        Ok(())
    }

    fn admin_reset_password(
        &mut self,
        server_id: &str,
        user_id: SnowflakeId,
        new_password: &str,
    ) -> Result<(), AppError> {
        if !is_valid_password(new_password) {
            return Err(AppError::InvalidInput);
        }
        let srv = self.server_mut(server_id)?;
        if !srv.actor_has_perm(Permission::UserUpdate) {
            return Err(AppError::Forbidden);
        }
        if srv.is_owner(user_id) {
            return Err(AppError::ProtectedTarget);
        }
        let target = srv
            .users
            .iter()
            .find(|u| u.id == user_id)
            .ok_or(AppError::NotFound)?;
        if target.auth_source == AuthSource::ZephyrPass {
            return Err(AppError::AuthMethodDisabled);
        }
        srv.voice_memberships.retain(|m| m.user_id != user_id);
        srv.presences.insert(
            user_id,
            UserPresence {
                status: PresenceStatus::Offline,
                activity: None,
            },
        );
        Ok(())
    }

    fn kick_channel_member(
        &mut self,
        server_id: &str,
        channel_id: SnowflakeId,
        user_id: SnowflakeId,
    ) -> Result<(), AppError> {
        let srv = self.server_mut(server_id)?;
        let actor = srv.actor_id()?;
        let channel = srv
            .channels
            .iter()
            .find(|c| c.id == channel_id)
            .cloned()
            .ok_or(AppError::NotFound)?;
        if !srv.can_see_channel(actor, &channel) {
            return Err(AppError::NotFound);
        }
        let (actor_owner, actor_rank, actor_perms) = srv.user_channel_authority(actor, &channel)?;
        if !actor_owner
            && !actor_perms.contains(&Permission::Wildcard)
            && !actor_perms.contains(&Permission::MemberKick)
        {
            return Err(AppError::Forbidden);
        }
        if channel.mode != ChannelMode::Voice {
            return Err(AppError::InvalidInput);
        }
        if !srv.users.iter().any(|u| u.id == user_id) {
            return Err(AppError::NotFound);
        }
        if actor == user_id {
            return Err(AppError::SelfActionForbidden);
        }
        let (target_owner, target_rank, _) = srv.user_channel_authority(user_id, &channel)?;
        if target_owner || (!actor_owner && actor_rank <= target_rank) {
            return Err(AppError::ProtectedTarget);
        }
        let in_channel = srv
            .voice_memberships
            .iter()
            .any(|m| m.channel_id == channel_id && m.user_id == user_id);
        if !in_channel {
            return Err(AppError::Conflict);
        }
        srv.voice_memberships
            .retain(|m| !(m.channel_id == channel_id && m.user_id == user_id));
        refresh_active_voice_signals(srv);
        Ok(())
    }

    fn admin_ban_user(&mut self, server_id: &str, user_id: SnowflakeId) -> Result<(), AppError> {
        let srv = self.server_mut(server_id)?;
        if !srv.actor_has_perm(Permission::UserUpdate) {
            return Err(AppError::Forbidden);
        }
        let actor = srv.actor_id()?;
        if actor == user_id {
            return Err(AppError::SelfActionForbidden);
        }
        if srv.is_owner(user_id) {
            return Err(AppError::ProtectedTarget);
        }
        let user = srv
            .users
            .iter_mut()
            .find(|u| u.id == user_id)
            .ok_or(AppError::NotFound)?;
        user.banned = true;
        srv.voice_memberships.retain(|m| m.user_id != user_id);
        srv.presences.insert(
            user_id,
            UserPresence {
                status: PresenceStatus::Offline,
                activity: None,
            },
        );
        Ok(())
    }

    fn admin_unban_user(&mut self, server_id: &str, user_id: SnowflakeId) -> Result<(), AppError> {
        let srv = self.server_mut(server_id)?;
        if !srv.actor_has_perm(Permission::UserUpdate) {
            return Err(AppError::Forbidden);
        }
        let user = srv
            .users
            .iter_mut()
            .find(|u| u.id == user_id)
            .ok_or(AppError::NotFound)?;
        user.banned = false;
        Ok(())
    }

    fn admin_delete_user(&mut self, server_id: &str, user_id: SnowflakeId) -> Result<(), AppError> {
        let srv = self.server_mut(server_id)?;
        if !srv.actor_has_perm(Permission::UserDelete) {
            return Err(AppError::Forbidden);
        }
        let actor = srv.actor_id()?;
        if actor == user_id {
            return Err(AppError::SelfActionForbidden);
        }
        if srv.is_owner(user_id) {
            return Err(AppError::ProtectedTarget);
        }
        let before = srv.users.len();
        srv.users.retain(|u| u.id != user_id);
        if srv.users.len() == before {
            return Err(AppError::NotFound);
        }
        srv.presences.remove(&user_id);
        srv.bindings.retain(|b| b.user_id != user_id);
        srv.mutes.retain(|m| m.user_id != user_id);
        srv.voice_memberships.retain(|m| m.user_id != user_id);
        Ok(())
    }

    fn list_invites(&self, server_id: &str) -> Result<Vec<Invite>, AppError> {
        let srv = self.server(server_id)?;
        if !srv.actor_has_perm(Permission::InviteManage) {
            return Err(AppError::Forbidden);
        }
        Ok(srv.invites.clone())
    }

    fn create_invite(
        &mut self,
        server_id: &str,
        input: CreateInviteInput,
    ) -> Result<CreatedInvite, AppError> {
        if input.uses == 0 || input.role_key == "owner" {
            return Err(AppError::InvalidInput);
        }
        let srv = self.server_mut(server_id)?;
        if !srv.actor_has_perm(Permission::InviteManage) {
            return Err(AppError::Forbidden);
        }
        if !srv.roles.iter().any(|r| r.key == input.role_key) {
            return Err(AppError::InvalidInput);
        }
        let id = srv.alloc_id();
        let hours = i64::from(input.expires_in_hours.unwrap_or(24));
        let now = 1_796_800_600_000_i64;
        let invite = Invite {
            id,
            role_key: input.role_key,
            uses_left: input.uses,
            expires_at: Some(now + hours * 3_600_000),
            created_at: now,
        };
        let code = format!("ZV{:06X}", (id.raw() as u32) & 0x00FF_FFFF);
        srv.invites.insert(0, invite.clone());
        Ok(CreatedInvite { code, invite })
    }

    fn delete_invite(&mut self, server_id: &str, invite_id: SnowflakeId) -> Result<(), AppError> {
        let srv = self.server_mut(server_id)?;
        if !srv.actor_has_perm(Permission::InviteManage) {
            return Err(AppError::Forbidden);
        }
        let before = srv.invites.len();
        srv.invites.retain(|i| i.id != invite_id);
        if srv.invites.len() == before {
            return Err(AppError::NotFound);
        }
        Ok(())
    }

    fn create_role(
        &mut self,
        server_id: &str,
        key: &str,
        display_name: &str,
        rank: i64,
    ) -> Result<Role, AppError> {
        let key = key.trim();
        let display_name = display_name.trim();
        let valid_key = !key.is_empty()
            && key.len() <= 64
            && !matches!(key, "owner" | "admin" | "member")
            && key.as_bytes()[0].is_ascii_lowercase()
            && key.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b'-')
            });
        if !valid_key
            || display_name.is_empty()
            || display_name.chars().count() > 64
            || !(0..1_000_000).contains(&rank)
        {
            return Err(AppError::InvalidInput);
        }
        let srv = self.server_mut(server_id)?;
        if !srv.actor_has_perm(Permission::RoleManage) {
            return Err(AppError::Forbidden);
        }
        let actor = srv.actor_id()?;
        if rank >= srv.user_server_rank(actor) {
            return Err(AppError::ProtectedTarget);
        }
        if srv.roles.iter().any(|r| r.key == key) {
            return Err(AppError::RoleAlreadyExists);
        }
        let role = Role {
            key: key.to_string(),
            display_name: display_name.to_string(),
            rank,
            builtin: false,
            immutable: false,
            version: 1,
            etag: String::new(),
        };
        srv.roles.push(role.clone());
        Ok(role)
    }

    fn update_role(
        &mut self,
        server_id: &str,
        key: &str,
        if_match: &str,
        display_name: &str,
        rank: Option<i64>,
    ) -> Result<Role, AppError> {
        let display_name = display_name.trim();
        if display_name.is_empty() || display_name.chars().count() > 64 {
            return Err(AppError::InvalidInput);
        }
        let srv = self.server_mut(server_id)?;
        srv.check_fault_412()?;
        if !srv.actor_has_perm(Permission::RoleManage) {
            return Err(AppError::Forbidden);
        }
        let actor = srv.actor_id()?;
        let actor_rank = srv.user_server_rank(actor);
        let is_owner = srv.is_owner(actor);

        let role = srv
            .roles
            .iter_mut()
            .find(|r| r.key == key)
            .ok_or(AppError::NotFound)?;
        if role.etag() != if_match {
            return Err(AppError::PreconditionFailed);
        }
        if role.key == "owner" {
            if !is_owner || rank.is_some() {
                return Err(AppError::ProtectedTarget);
            }
        } else {
            if role.rank >= actor_rank {
                return Err(AppError::ProtectedTarget);
            }
            if let Some(new_rank) = rank {
                if !(0..1_000_000).contains(&new_rank) || new_rank >= actor_rank {
                    return Err(AppError::ProtectedTarget);
                }
                role.rank = new_rank;
            }
        }
        role.display_name = display_name.to_string();
        role.version += 1;
        Ok(role.clone())
    }

    fn delete_role(&mut self, server_id: &str, key: &str, if_match: &str) -> Result<(), AppError> {
        let srv = self.server_mut(server_id)?;
        srv.check_fault_412()?;
        if !srv.actor_has_perm(Permission::RoleManage) {
            return Err(AppError::Forbidden);
        }
        let actor = srv.actor_id()?;
        let actor_rank = srv.user_server_rank(actor);
        let role = srv
            .roles
            .iter()
            .find(|r| r.key == key)
            .cloned()
            .ok_or(AppError::NotFound)?;
        if role.etag() != if_match {
            return Err(AppError::PreconditionFailed);
        }
        if role.builtin {
            return Err(AppError::RoleProtected);
        }
        if role.rank >= actor_rank {
            return Err(AppError::ProtectedTarget);
        }
        let referenced = srv.bindings.iter().any(|b| b.role_key == key)
            || srv.invites.iter().any(|i| i.role_key == key)
            || srv.group_access.values().any(|list| {
                list.iter()
                    .any(|e| matches!(&e.principal, AccessPrincipal::Role(k) if k == key))
            })
            || srv.channel_access.values().any(|list| {
                list.iter()
                    .any(|e| matches!(&e.principal, AccessPrincipal::Role(k) if k == key))
            })
            || srv.configs.values().any(|(_, map)| map.contains_key(key));
        if referenced {
            return Err(AppError::RoleInUse);
        }
        srv.roles.retain(|r| r.key != key);
        Ok(())
    }

    fn list_bindings(&self, server_id: &str) -> Result<Vec<RoleBinding>, AppError> {
        let srv = self.server(server_id)?;
        if !srv.actor_has_perm(Permission::RoleManage) {
            return Err(AppError::Forbidden);
        }
        let actor = srv.actor_id()?;
        let actor_rank = srv.user_server_rank(actor);
        let is_owner = srv.is_owner(actor);
        Ok(srv
            .bindings
            .iter()
            .filter(|b| is_owner || srv.user_server_rank(b.user_id) < actor_rank)
            .cloned()
            .collect())
    }

    fn create_binding(
        &mut self,
        server_id: &str,
        user_id: SnowflakeId,
        role_key: &str,
        scope: ScopeRef,
    ) -> Result<RoleBinding, AppError> {
        if role_key == "owner" {
            return Err(AppError::LastOwnerProtected);
        }
        let srv = self.server_mut(server_id)?;
        if !srv.actor_has_perm(Permission::RoleManage) {
            return Err(AppError::Forbidden);
        }
        let actor = srv.actor_id()?;
        let actor_rank = srv.user_server_rank(actor);
        let role_rank = srv
            .roles
            .iter()
            .find(|r| r.key == role_key)
            .ok_or(AppError::NotFound)?
            .rank;
        if srv.user_server_rank(user_id) >= actor_rank || role_rank >= actor_rank {
            return Err(AppError::ProtectedTarget);
        }
        if let Some(existing) = srv
            .bindings
            .iter()
            .find(|b| b.user_id == user_id && b.role_key == role_key && b.scope == scope)
        {
            return Ok(existing.clone());
        }
        let binding = RoleBinding {
            id: srv.alloc_id(),
            user_id,
            role_key: role_key.to_string(),
            scope,
            created_at: 1_796_800_700_000,
        };
        srv.bindings.push(binding.clone());
        srv.sync_user_role_mirrors();
        Ok(binding)
    }

    fn delete_binding(&mut self, server_id: &str, binding_id: SnowflakeId) -> Result<(), AppError> {
        let srv = self.server_mut(server_id)?;
        if !srv.actor_has_perm(Permission::RoleManage) {
            return Err(AppError::Forbidden);
        }
        let actor = srv.actor_id()?;
        let actor_rank = srv.user_server_rank(actor);
        let binding = srv
            .bindings
            .iter()
            .find(|b| b.id == binding_id)
            .cloned()
            .ok_or(AppError::NotFound)?;
        if binding.role_key == "owner" {
            return Err(AppError::LastOwnerProtected);
        }
        if srv.user_server_rank(binding.user_id) >= actor_rank {
            return Err(AppError::ProtectedTarget);
        }
        srv.bindings.retain(|b| b.id != binding_id);
        srv.sync_user_role_mirrors();
        Ok(())
    }

    fn get_permission_config(
        &self,
        server_id: &str,
        scope: ScopeRef,
    ) -> Result<PermissionConfigView, AppError> {
        let srv = self.server(server_id)?;
        if !srv.actor_has_perm(Permission::RoleManage) {
            return Err(AppError::Forbidden);
        }
        srv.resolve_permission_config(scope)
    }

    fn update_permission_config(
        &mut self,
        server_id: &str,
        scope: ScopeRef,
        if_match: &str,
        mut config: BTreeMap<String, BTreeSet<Permission>>,
    ) -> Result<PermissionConfigView, AppError> {
        let srv = self.server_mut(server_id)?;
        if !srv.actor_has_perm(Permission::RoleManage) {
            return Err(AppError::Forbidden);
        }
        srv.check_fault_412()?;
        let current = srv.resolve_permission_config(scope)?;
        if current.etag != if_match {
            return Err(AppError::PreconditionFailed);
        }
        // Always lock `owner` grant to wildcard `*`.
        config.insert("owner".into(), BTreeSet::from([Permission::Wildcard]));
        let next_version = current.local_version.unwrap_or(0) + 1;
        srv.configs.insert(scope, (next_version, config));
        srv.resolve_permission_config(scope)
    }

    fn reset_permission_config(
        &mut self,
        server_id: &str,
        scope: ScopeRef,
        if_match: &str,
    ) -> Result<PermissionConfigView, AppError> {
        let srv = self.server_mut(server_id)?;
        if !srv.actor_has_perm(Permission::RoleManage) {
            return Err(AppError::Forbidden);
        }
        srv.check_fault_412()?;
        let current = srv.resolve_permission_config(scope)?;
        if current.etag != if_match {
            return Err(AppError::PreconditionFailed);
        }
        if scope.scope_type == ScopeType::Server {
            let next_ver = current.source_version + 1;
            srv.configs.insert(
                ScopeRef::server(),
                (next_ver, default_server_permission_config()),
            );
        } else {
            srv.configs.remove(&scope);
        }
        srv.resolve_permission_config(scope)
    }

    fn transfer_ownership(
        &mut self,
        server_id: &str,
        target_user_id: SnowflakeId,
    ) -> Result<(), AppError> {
        let srv = self.server_mut(server_id)?;
        let actor = srv.actor_id()?;
        if !srv.is_owner(actor) {
            return Err(AppError::Forbidden);
        }
        if actor == target_user_id {
            return Err(AppError::SelfActionForbidden);
        }
        let target = srv
            .users
            .iter()
            .find(|u| u.id == target_user_id)
            .ok_or(AppError::NotFound)?;
        if target.banned {
            return Err(AppError::ProtectedTarget);
        }

        // Demote previous owner to `member`, promote target to `owner`, and clear target mutes.
        srv.bindings.retain(|b| {
            !(b.scope == ScopeRef::server() && (b.user_id == actor || b.user_id == target_user_id))
        });
        let b1 = srv.alloc_id();
        let b2 = srv.alloc_id();
        srv.bindings.push(RoleBinding {
            id: b1,
            user_id: actor,
            role_key: "member".into(),
            scope: ScopeRef::server(),
            created_at: 1_796_800_800_000,
        });
        srv.bindings.push(RoleBinding {
            id: b2,
            user_id: target_user_id,
            role_key: "owner".into(),
            scope: ScopeRef::server(),
            created_at: 1_796_800_800_000,
        });
        srv.mutes.retain(|m| m.user_id != target_user_id);
        srv.sync_user_role_mirrors();
        srv.persona = MockPersona::Member;
        Ok(())
    }

    fn list_mutes(
        &self,
        server_id: &str,
        scope: ScopeRef,
        kind_filter: Option<MuteKind>,
    ) -> Result<Vec<Mute>, AppError> {
        let srv = self.server(server_id)?;
        if !srv.actor_has_perm(Permission::MemberMute) {
            return Err(AppError::Forbidden);
        }
        Ok(srv
            .mutes
            .iter()
            .filter(|m| m.scope == scope && kind_filter.is_none_or(|k| m.kind == k))
            .cloned()
            .collect())
    }

    fn create_mute(&mut self, server_id: &str, input: CreateMuteInput) -> Result<Mute, AppError> {
        let srv = self.server_mut(server_id)?;
        if !srv.actor_has_perm(Permission::MemberMute) {
            return Err(AppError::Forbidden);
        }
        let actor = srv.actor_id()?;
        if actor == input.user_id {
            return Err(AppError::SelfActionForbidden);
        }
        if srv.is_owner(input.user_id)
            || srv.user_server_rank(input.user_id) >= srv.user_server_rank(actor)
        {
            return Err(AppError::ProtectedTarget);
        }
        if srv
            .mutes
            .iter()
            .any(|m| m.scope == input.scope && m.user_id == input.user_id && m.kind == input.kind)
        {
            return Err(AppError::MuteConflict);
        }
        let now = 1_796_800_900_000_i64;
        let expires_at = input
            .duration_minutes
            .filter(|&mins| mins > 0)
            .map(|mins| now + (mins as i64) * 60_000);
        let mute = Mute {
            id: srv.alloc_id(),
            scope: input.scope,
            user_id: input.user_id,
            kind: input.kind,
            expires_at,
            reason: input.reason.trim().to_string(),
            created_at: now,
            version: 1,
            etag: String::new(),
        };
        srv.mutes.push(mute.clone());
        Ok(mute)
    }

    fn update_mute(
        &mut self,
        server_id: &str,
        mute_id: SnowflakeId,
        if_match: &str,
        duration_minutes: Option<u64>,
        reason: &str,
    ) -> Result<Mute, AppError> {
        let srv = self.server_mut(server_id)?;
        if !srv.actor_has_perm(Permission::MemberMute) {
            return Err(AppError::Forbidden);
        }
        srv.check_fault_412()?;
        let actor = srv.actor_id()?;
        let target_uid = srv
            .mutes
            .iter()
            .find(|m| m.id == mute_id)
            .ok_or(AppError::NotFound)?
            .user_id;
        if actor == target_uid {
            return Err(AppError::SelfActionForbidden);
        }
        if srv.is_owner(target_uid)
            || srv.user_server_rank(target_uid) >= srv.user_server_rank(actor)
        {
            return Err(AppError::ProtectedTarget);
        }
        let mute = srv
            .mutes
            .iter_mut()
            .find(|m| m.id == mute_id)
            .ok_or(AppError::NotFound)?;
        if mute.etag() != if_match {
            return Err(AppError::PreconditionFailed);
        }
        let now = 1_796_800_950_000_i64;
        mute.expires_at = duration_minutes
            .filter(|&mins| mins > 0)
            .map(|mins| now + (mins as i64) * 60_000);
        mute.reason = reason.trim().to_string();
        mute.version += 1;
        Ok(mute.clone())
    }

    fn delete_mute(
        &mut self,
        server_id: &str,
        mute_id: SnowflakeId,
        if_match: &str,
    ) -> Result<(), AppError> {
        let srv = self.server_mut(server_id)?;
        if !srv.actor_has_perm(Permission::MemberMute) {
            return Err(AppError::Forbidden);
        }
        srv.check_fault_412()?;
        let mute = srv
            .mutes
            .iter()
            .find(|m| m.id == mute_id)
            .ok_or(AppError::NotFound)?;
        if mute.etag() != if_match {
            return Err(AppError::PreconditionFailed);
        }
        srv.mutes.retain(|m| m.id != mute_id);
        Ok(())
    }

    fn get_metrics(&self, server_id: &str) -> Result<ServerMetrics, AppError> {
        let srv = self.server(server_id)?;
        if !srv.actor_has_perm(Permission::ServerMetrics) {
            return Err(AppError::Forbidden);
        }
        Ok(srv.metrics.clone())
    }

    fn tick(&mut self, server_id: &str) -> bool {
        let Ok(srv) = self.server_mut(server_id) else {
            return false;
        };
        if srv.profile.connection != ServerConnectionState::Ready {
            return false;
        }
        srv.tick_counter += 1;

        // Animate speaking pulses and slight telemetry fluctuations when joined locally.
        let Some(auth) = srv.voice_authority.clone() else {
            return false;
        };
        if auth.control_connection_id != LOCAL_WS_ID {
            return false;
        }
        refresh_active_voice_signals(srv);

        let jitter_delta = (srv.tick_counter % 3) as i64;
        srv.voice_stats.latency_ms = if srv.overload_enabled {
            92 + jitter_delta * 7
        } else {
            19 + jitter_delta * 2
        };
        srv.voice_stats.jitter_ms = if srv.overload_enabled {
            16 + jitter_delta * 3
        } else {
            2 + jitter_delta
        };
        srv.voice_stats.packet_loss_percent = if srv.overload_enabled { 4.8 } else { 0.3 };
        srv.voice_stats.bitrate_bps = if srv.overload_enabled { 38_400 } else { 64_200 };
        srv.voice_stats.downlink_jitter_ms = if srv.overload_enabled {
            19 + jitter_delta * 2
        } else {
            3 + jitter_delta
        };
        srv.voice_stats.downlink_packet_loss_percent = if srv.overload_enabled { 3.6 } else { 0.2 };
        srv.voice_stats.downlink_bitrate_bps = if srv.overload_enabled {
            118_600
        } else {
            192_400
        };
        srv.voice_stats.congestion_level = if srv.overload_enabled {
            CongestionLevel::Overloaded
        } else {
            CongestionLevel::Normal
        };
        true
    }

    fn debug_controls(&mut self) -> Option<&mut dyn DebugControls> {
        Some(self)
    }

    fn debug_state(&self, server_id: &str) -> Option<DebugSimulationState> {
        let srv = self.server(server_id).ok()?;
        Some(DebugSimulationState {
            persona: srv.persona,
            speaking_pulse_enabled: srv.speaking_pulse_enabled,
            remote_desktop_audio_enabled: srv.remote_desktop_audio_enabled,
            overload_enabled: srv.overload_enabled,
            syncing_banner_enabled: srv.profile.connection == ServerConnectionState::Syncing,
            next_write_412_armed: srv.next_write_412_armed,
        })
    }
}

impl DebugControls for MockBackend {
    fn set_persona(&mut self, server_id: &str, persona: MockPersona) {
        let Ok(srv) = self.server_mut(server_id) else {
            return;
        };
        let target_username = match persona {
            MockPersona::Owner => "alice",
            MockPersona::Admin => "bob",
            MockPersona::Member => "dave",
        };
        if let Some(user) = srv
            .users
            .iter()
            .find(|u| u.username == target_username)
            .cloned()
        {
            srv.current_user_id = Some(user.id);
            srv.persona = persona;
            srv.debug_revoked_channels.clear();
            srv.profile.connection = ServerConnectionState::Ready;
            srv.presences
                .entry(user.id)
                .and_modify(|p| {
                    if p.status == PresenceStatus::Offline {
                        p.status = PresenceStatus::Online;
                    }
                })
                .or_insert(UserPresence {
                    status: PresenceStatus::Online,
                    activity: None,
                });
        }
    }

    fn toggle_speaking_pulse(&mut self, server_id: &str) {
        if let Ok(srv) = self.server_mut(server_id) {
            srv.speaking_pulse_enabled = !srv.speaking_pulse_enabled;
            if !srv.speaking_pulse_enabled {
                srv.speaking_users.clear();
            }
        }
    }

    fn toggle_remote_desktop_audio(&mut self, server_id: &str) {
        if let Ok(srv) = self.server_mut(server_id) {
            srv.remote_desktop_audio_enabled = !srv.remote_desktop_audio_enabled;
            if !srv.remote_desktop_audio_enabled {
                srv.desktop_audio_users.clear();
            }
        }
    }

    fn simulate_other_device_voice(&mut self, server_id: &str) {
        let Ok(srv) = self.server_mut(server_id) else {
            return;
        };
        let Some(actor) = srv.current_user_id else {
            return;
        };
        let Some(voice_channel) = srv
            .channels
            .iter()
            .find(|c| c.mode == ChannelMode::Voice)
            .map(|c| c.id)
        else {
            return;
        };
        srv.voice_memberships.retain(|m| m.user_id != actor);
        srv.voice_memberships.push(VoiceMembership {
            user_id: actor,
            channel_id: voice_channel,
            joined_at: 1_796_800_999_000,
            muted: false,
            deafened: false,
        });
        srv.voice_authority = Some(VoiceAuthority {
            channel_id: voice_channel,
            control_connection_id: OTHER_DEVICE_WS_ID.to_string(),
            voice_session_id: "deadbeefdeadbeefdeadbeefdeadbeef".to_string(),
            generation: srv
                .voice_authority
                .as_ref()
                .map_or(1, |auth| auth.generation + 1),
            encrypted: srv.profile.card.tls,
            device_id: "mock-other-device".to_string(),
            detached: false,
        });
        srv.voice_stage = VoiceConnectionStage::Disconnected;
        srv.speaking_users.clear();
        srv.desktop_audio_users.clear();
    }

    fn toggle_overload(&mut self, server_id: &str) {
        if let Ok(srv) = self.server_mut(server_id) {
            srv.overload_enabled = !srv.overload_enabled;
            srv.metrics = default_metrics(srv.overload_enabled);
            srv.voice_stats.congestion_level = if srv.overload_enabled {
                CongestionLevel::Overloaded
            } else {
                CongestionLevel::Normal
            };
        }
    }

    fn toggle_syncing_banner(&mut self, server_id: &str) {
        if let Ok(srv) = self.server_mut(server_id) {
            srv.profile.connection = match &srv.profile.connection {
                ServerConnectionState::Ready => ServerConnectionState::Syncing,
                ServerConnectionState::Syncing => ServerConnectionState::Ready,
                other => other.clone(),
            };
        }
    }

    fn arm_next_write_412(&mut self, server_id: &str) {
        if let Ok(srv) = self.server_mut(server_id) {
            srv.next_write_412_armed = !srv.next_write_412_armed;
        }
    }

    fn hot_revoke_private_channel(&mut self, server_id: &str) -> Option<SnowflakeId> {
        let srv = self.server_mut(server_id).ok()?;
        let private_ch = srv
            .channels
            .iter()
            .find(|c| {
                c.visibility == Visibility::Private && !srv.debug_revoked_channels.contains(&c.id)
            })
            .map(|c| c.id)?;
        srv.debug_revoked_channels.insert(private_ch);
        if srv
            .voice_authority
            .as_ref()
            .is_some_and(|a| a.channel_id == private_ch)
        {
            if let Some(actor) = srv.current_user_id {
                srv.voice_memberships.retain(|m| m.user_id != actor);
            }
            srv.voice_authority = None;
            srv.voice_stage = VoiceConnectionStage::Disconnected;
        }
        Some(private_ch)
    }

    fn trigger_auth_revoked(&mut self, server_id: &str, reason: AuthRevokedReason) {
        if let Ok(srv) = self.server_mut(server_id) {
            if let Some(actor) = srv.current_user_id {
                srv.voice_memberships.retain(|m| m.user_id != actor);
            }
            srv.voice_authority = None;
            srv.voice_stage = VoiceConnectionStage::Disconnected;
            srv.speaking_users.clear();
            srv.desktop_audio_users.clear();
            srv.profile.connection = ServerConnectionState::Revoked(reason);
        }
    }

    fn reset_all(&mut self) {
        self.servers = build_initial_servers();
    }
}

// Recomputes active speaking and remote desktop-audio peer sets for the currently joined local
// voice channel immediately on join/switch as well as on periodic ticks.
fn refresh_active_voice_signals(srv: &mut MockServer) {
    let Some(auth) = srv.voice_authority.as_ref() else {
        srv.speaking_users.clear();
        srv.desktop_audio_users.clear();
        return;
    };
    if auth.control_connection_id != LOCAL_WS_ID {
        srv.speaking_users.clear();
        srv.desktop_audio_users.clear();
        return;
    }

    let actor = srv.current_user_id;
    let peers: Vec<SnowflakeId> = srv
        .voice_memberships
        .iter()
        .filter(|m| m.channel_id == auth.channel_id && Some(m.user_id) != actor)
        .map(|m| m.user_id)
        .collect();

    srv.speaking_users.clear();
    if srv.speaking_pulse_enabled && !peers.is_empty() {
        let speaker = peers[(srv.tick_counter as usize) % peers.len()];
        srv.speaking_users.insert(speaker);
    }

    srv.desktop_audio_users.clear();
    if srv.remote_desktop_audio_enabled && !peers.is_empty() {
        let sharer = *peers.last().expect("non-empty peers");
        srv.desktop_audio_users.insert(sharer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_switch_reuses_session_and_takeover_allocates_new_session() {
        let mut mock = MockBackend::new();
        let initial = mock.snapshot("zephyr-main").expect("main snapshot");
        let orig_session = initial
            .self_state
            .voice_authority
            .as_ref()
            .expect("initial voice")
            .voice_session_id
            .clone();

        // Moving to Squad Alpha on the same local WS must preserve the UDP session ID.
        mock.join_voice_channel("zephyr-main", SnowflakeId(30_002))
            .expect("switch channel");
        let moved = mock.snapshot("zephyr-main").expect("moved snapshot");
        let moved_auth = moved
            .self_state
            .voice_authority
            .as_ref()
            .expect("moved auth");
        assert_eq!(moved_auth.channel_id, SnowflakeId(30_002));
        assert_eq!(moved_auth.voice_session_id, orig_session);

        // Simulating another device then taking over allocates a new session ID.
        mock.simulate_other_device_voice("zephyr-main");
        assert!(
            mock.snapshot("zephyr-main")
                .expect("snap")
                .other_device_owns_voice()
        );
        mock.join_voice_channel("zephyr-main", SnowflakeId(30_001))
            .expect("take over");
        let taken = mock.snapshot("zephyr-main").expect("taken snapshot");
        assert!(taken.local_owns_voice());
        assert_ne!(
            taken
                .self_state
                .voice_authority
                .as_ref()
                .expect("taken auth")
                .voice_session_id,
            "deadbeefdeadbeefdeadbeefdeadbeef"
        );
    }

    #[test]
    fn enforces_private_parent_grant_parent_and_etag_412() {
        let mut mock = MockBackend::new();
        let ops_channel = mock
            .snapshot("zephyr-main")
            .expect("snap")
            .channel_by_id(SnowflakeId(30_006))
            .expect("ops channel")
            .clone();

        // Dave is not in private Staff Only group, so grant_parent = false must fail.
        let err = mock.add_channel_access(
            "zephyr-main",
            ops_channel.id,
            &ops_channel.etag(),
            AccessPrincipal::User(SnowflakeId(10_004)),
            false,
        );
        assert_eq!(err, Err(AppError::PrivateParentRequired));

        // Granting parent atomically succeeds and bumps channel version.
        mock.add_channel_access(
            "zephyr-main",
            ops_channel.id,
            &ops_channel.etag(),
            AccessPrincipal::User(SnowflakeId(10_004)),
            true,
        )
        .expect("grant with parent");

        // Reusing stale ETag must fail with 412 PreconditionFailed.
        let stale = mock.update_channel(
            "zephyr-main",
            UpdateChannelInput {
                channel_id: ops_channel.id,
                if_match: ops_channel.etag(),
                group_id: ops_channel.group_id,
                name: "Renamed".into(),
                visibility: ops_channel.visibility,
                capacity: ops_channel.capacity,
                position: ops_channel.position,
                pinned: ops_channel.pinned,
            },
        );
        assert_eq!(stale, Err(AppError::PreconditionFailed));
    }

    #[test]
    fn ownership_transfer_demotes_previous_owner_and_clears_target_mutes() {
        let mut mock = MockBackend::new();
        let dave = SnowflakeId(10_004);
        assert!(
            !mock
                .list_mutes("zephyr-main", ScopeRef::channel(SnowflakeId(30_001)), None)
                .expect("mutes")
                .is_empty()
        );

        mock.transfer_ownership("zephyr-main", dave)
            .expect("transfer to dave");
        let snap = mock.snapshot("zephyr-main").expect("snap");
        assert!(!snap.is_owner());
        assert_eq!(snap.self_state.server_role_keys, vec!["member".to_string()]);
    }

    #[test]
    fn activation_flow_initializes_fresh_server() {
        let mut mock = MockBackend::new();
        assert!(mock.snapshot("fresh-node").is_none());
        mock.activate_owner(
            "fresh-node",
            "ABCDEFGH23456723",
            "founder",
            "Secret123",
            Some("Founder"),
        )
        .expect("activate owner");

        let snap = mock.snapshot("fresh-node").expect("activated snapshot");
        assert!(snap.is_owner());
        assert_eq!(snap.self_state.nickname, "Founder");
    }

    #[test]
    fn server_card_update_and_remove_maintain_unique_server_ids() {
        let mut mock = MockBackend::new();
        let initial_count = mock.list_servers().len();

        let new_card = ServerCard {
            tls: false,
            host: "127.0.0.1".into(),
            port: 9000,
            base_path: String::new(),
            fingerprint: None,
            server_id: None,
            invite: None,
        };
        let added = mock.add_server(new_card).expect("add server");
        assert_eq!(mock.list_servers().len(), initial_count + 1);

        let updated_card = ServerCard {
            tls: false,
            host: "voice.local".into(),
            port: 9010,
            base_path: String::new(),
            fingerprint: None,
            server_id: None,
            invite: Some("AB12CD34".into()),
        };
        let updated = mock
            .update_server_card(&added.id, updated_card.clone())
            .expect("update server card");
        assert_eq!(updated.card, updated_card);
        assert_eq!(updated.display_name, "voice.local");
        assert_eq!(updated.metadata.protocol_version, 2);

        mock.remove_server(&added.id).expect("remove server");
        assert_eq!(mock.list_servers().len(), initial_count);
        assert_eq!(mock.remove_server(&added.id), Err(AppError::NotFound));

        // Re-adding after removing an earlier entry must never produce duplicate IDs.
        let readded = mock
            .add_server(ServerCard {
                tls: false,
                host: "127.0.0.1".into(),
                port: 9020,
                base_path: String::new(),
                fingerprint: None,
                server_id: None,
                invite: None,
            })
            .expect("re-add server");
        let ids: std::collections::BTreeSet<String> =
            mock.list_servers().into_iter().map(|s| s.id).collect();
        assert_eq!(ids.len(), mock.list_servers().len());
        assert!(ids.contains(&readded.id));
    }

    #[test]
    fn kick_channel_member_evicts_voice_without_affecting_presence() {
        let mut mock = MockBackend::new();
        let alice = SnowflakeId(10_001);
        let bob = SnowflakeId(10_002);
        let carol = SnowflakeId(10_003);
        let eve = SnowflakeId(10_005);
        let ch_main_hall = SnowflakeId(30_001);
        let ch_text = SnowflakeId(30_005);

        let initial = mock.snapshot("zephyr-main").expect("initial snap");
        assert!(initial.has_channel_perm(ch_main_hall, Permission::MemberKick));
        assert!(
            initial
                .voice_memberships
                .iter()
                .any(|m| m.channel_id == ch_main_hall && m.user_id == carol)
        );
        assert!(
            initial
                .voice_memberships
                .iter()
                .any(|m| m.channel_id == ch_main_hall && m.user_id == bob)
        );

        // Plain member lacks `member.kick`.
        mock.set_persona("zephyr-main", MockPersona::Member);
        let member_snap = mock.snapshot("zephyr-main").expect("member snap");
        assert!(!member_snap.has_channel_perm(ch_main_hall, Permission::MemberKick));
        assert_eq!(
            mock.kick_channel_member("zephyr-main", ch_main_hall, carol),
            Err(AppError::Forbidden)
        );

        // Admin holds `member.kick` and must obey self/rank/channel/membership checks.
        mock.set_persona("zephyr-main", MockPersona::Admin);
        let admin_snap = mock.snapshot("zephyr-main").expect("admin snap");
        assert!(admin_snap.has_channel_perm(ch_main_hall, Permission::MemberKick));
        assert_eq!(
            mock.kick_channel_member("zephyr-main", ch_main_hall, bob),
            Err(AppError::SelfActionForbidden)
        );
        assert_eq!(
            mock.kick_channel_member("zephyr-main", ch_main_hall, alice),
            Err(AppError::ProtectedTarget)
        );
        assert_eq!(
            mock.kick_channel_member("zephyr-main", ch_text, carol),
            Err(AppError::InvalidInput)
        );
        // Eve is in ch_squad, not ch_main_hall -> Conflict (`voice.not_in_channel`).
        assert_eq!(
            mock.kick_channel_member("zephyr-main", ch_main_hall, eve),
            Err(AppError::Conflict)
        );

        // Kick Carol from ch_main_hall: removes voice membership without altering presence/auth.
        mock.kick_channel_member("zephyr-main", ch_main_hall, carol)
            .expect("kick carol");
        let after_carol = mock.snapshot("zephyr-main").expect("snap after carol kick");
        assert!(
            !after_carol
                .voice_memberships
                .iter()
                .any(|m| m.channel_id == ch_main_hall && m.user_id == carol)
        );
        let carol_summary = after_carol
            .users
            .iter()
            .find(|u| u.id == carol)
            .expect("carol still in server");
        assert_ne!(carol_summary.presence.status, PresenceStatus::Offline);
        assert_eq!(
            mock.list_servers()
                .into_iter()
                .find(|s| s.id == "zephyr-main")
                .expect("main server")
                .connection,
            ServerConnectionState::Ready
        );
        // Re-kicking an already evicted member returns Conflict.
        assert_eq!(
            mock.kick_channel_member("zephyr-main", ch_main_hall, carol),
            Err(AppError::Conflict)
        );

        // Kicked member stays online/Ready and can rejoin immediately.
        mock.set_persona("zephyr-main", MockPersona::Owner);
        mock.kick_channel_member("zephyr-main", ch_main_hall, bob)
            .expect("owner kicks bob");
        mock.set_persona("zephyr-main", MockPersona::Admin);
        let bob_after = mock.snapshot("zephyr-main").expect("bob snap after kick");
        assert!(
            !bob_after
                .voice_memberships
                .iter()
                .any(|m| m.channel_id == ch_main_hall && m.user_id == bob)
        );
        assert_eq!(
            mock.list_servers()
                .into_iter()
                .find(|s| s.id == "zephyr-main")
                .expect("main server")
                .connection,
            ServerConnectionState::Ready
        );
        mock.join_voice_channel("zephyr-main", ch_main_hall)
            .expect("bob can rejoin immediately");
        let bob_rejoined = mock.snapshot("zephyr-main").expect("bob rejoined");
        assert!(
            bob_rejoined
                .voice_memberships
                .iter()
                .any(|m| m.channel_id == ch_main_hall && m.user_id == bob)
        );
        assert_eq!(
            bob_rejoined
                .self_state
                .voice_authority
                .map(|a| a.channel_id),
            Some(ch_main_hall)
        );
    }

    #[test]
    fn zephyrpass_login_sync_and_server_profile_manage_enforce_protocol_v2() {
        let mut mock = MockBackend::new();
        let snap = mock.snapshot("zephyr-main").expect("initial snap");
        let etag = snap.server_etag.clone();
        mock.update_server_profile("zephyr-main", &etag, "Zephyr Studio")
            .expect("owner updates server name");
        let updated = mock.snapshot("zephyr-main").expect("updated snap");
        assert_eq!(updated.server_name, "Zephyr Studio");
        assert_ne!(updated.server_etag, etag);
        assert_eq!(
            mock.update_server_profile("zephyr-main", &etag, "Stale Name"),
            Err(AppError::PreconditionFailed)
        );

        // Federated ZephyrPass login for a new user requires an invite when InviteOnly.
        let zp_new = ZephyrPassProfile {
            user_id: "zp-999".into(),
            username: "zoe".into(),
            nickname: "Zoe".into(),
            avatar_url: Some("https://cdn.zephyrvox.top/zoe.webp".into()),
            email: None,
        };
        assert_eq!(
            mock.login_with_zephyrpass("zephyr-main", &zp_new, None),
            Err(AppError::InviteRequired)
        );
        mock.login_with_zephyrpass("zephyr-main", &zp_new, Some("AB12CD34"))
            .expect("join with invite");
        let zoe_snap = mock.snapshot("zephyr-main").expect("zoe snap");
        assert_eq!(zoe_snap.self_state.auth_source, AuthSource::ZephyrPass);
        assert_eq!(
            mock.update_self_nickname("zephyr-main", "LocalEdit"),
            Err(AppError::AuthMethodDisabled)
        );
        let zp_updated = ZephyrPassProfile {
            nickname: "Zoe Synced".into(),
            ..zp_new
        };
        mock.sync_self_profile("zephyr-main", &zp_updated)
            .expect("sync profile");
        assert_eq!(
            mock.snapshot("zephyr-main")
                .expect("synced")
                .self_state
                .nickname,
            "Zoe Synced"
        );
    }
}
