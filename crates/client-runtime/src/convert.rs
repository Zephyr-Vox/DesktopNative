//! Lossless conversions between `zephyrvox-sdk` wire/domain types and `client-core` UI models.

use client_core::model as core;
use client_core::runtime::AdminCacheInvalidation;
use std::collections::{BTreeMap, BTreeSet};
use zephyrvox_sdk as sdk;

/// Converts a `client_core` [`core::ServerCard`] into a validated `zephyrvox_sdk::ServerCard`.
pub fn card_to_sdk(card: &core::ServerCard) -> Result<sdk::ServerCard, core::AppError> {
    let scheme = if card.tls {
        sdk::TransportScheme::Tls
    } else {
        sdk::TransportScheme::Plain
    };
    let fingerprint = match &card.fingerprint {
        Some(fp) => Some(sdk::Fingerprint::parse(fp).map_err(|_| core::AppError::InvalidInput)?),
        None => None,
    };
    sdk::ServerCard::new(
        card.host.clone(),
        card.port,
        scheme,
        fingerprint,
        card.invite.clone(),
    )
    .map_err(|_| core::AppError::InvalidInput)
}

/// Converts a `client_core` [`core::SnowflakeId`] into an SDK [`sdk::Snowflake`].
pub fn core_snowflake_to_sdk(id: core::SnowflakeId) -> Result<sdk::Snowflake, core::AppError> {
    sdk::Snowflake::try_from(id.raw()).map_err(|_| core::AppError::InvalidInput)
}

/// Converts an SDK [`sdk::Snowflake`] into a `client_core` [`core::SnowflakeId`].
pub const fn sdk_snowflake_to_core(id: sdk::Snowflake) -> core::SnowflakeId {
    core::SnowflakeId::new(id.get() as i64)
}

/// Parses a non-empty strong `If-Match` [`sdk::Etag`] from a string supplied by the UI.
pub fn parse_etag(raw: &str) -> Result<sdk::Etag, core::AppError> {
    sdk::Etag::new(raw.trim()).map_err(|_| core::AppError::InvalidInput)
}

/// Parses a validated [`sdk::RoleKey`] from a role key string.
pub fn parse_role_key(raw: &str) -> Result<sdk::RoleKey, core::AppError> {
    sdk::RoleKey::new(raw.trim()).map_err(|_| core::AppError::InvalidInput)
}

/// Converts an SDK [`sdk::RegistrationMode`] into a `client_core` [`core::RegistrationMode`].
pub fn sdk_registration_mode(mode: &sdk::RegistrationMode) -> core::RegistrationMode {
    match mode {
        sdk::RegistrationMode::Open => core::RegistrationMode::Open,
        sdk::RegistrationMode::InviteOnly => core::RegistrationMode::Invite,
        sdk::RegistrationMode::Closed | sdk::RegistrationMode::Unknown(_) => {
            core::RegistrationMode::Closed
        }
    }
}

/// Converts an SDK [`sdk::Metadata`] document into `client_core` auth status and server metadata.
pub fn sdk_metadata_to_core(meta: &sdk::Metadata) -> (core::AuthStatus, core::ServerMetadata) {
    let auth_status = core::AuthStatus {
        registration_mode: sdk_registration_mode(&meta.auth.registration_mode),
        activation_required: meta.auth.activation_required,
    };
    let server_meta = core::ServerMetadata {
        protocol_version: u32::from(meta.protocol_version),
        avatar_base_path: meta.avatar_base_path.clone(),
        voice_endpoint: core::VoiceEndpoint {
            host: meta.voice.endpoint.host.clone(),
            port: meta.voice.endpoint.port,
        },
        features: meta.features.clone(),
    };
    (auth_status, server_meta)
}

/// Converts an SDK [`sdk::AuthRevokedReason`] into a `client_core` [`core::AuthRevokedReason`].
pub fn sdk_auth_revoked_reason(reason: &sdk::AuthRevokedReason) -> core::AuthRevokedReason {
    match reason {
        sdk::AuthRevokedReason::LoggedOut => core::AuthRevokedReason::LoggedOut,
        sdk::AuthRevokedReason::RefreshReused => core::AuthRevokedReason::RefreshReused,
        sdk::AuthRevokedReason::PasswordChanged => core::AuthRevokedReason::PasswordChanged,
        sdk::AuthRevokedReason::PasswordReset => core::AuthRevokedReason::PasswordReset,
        sdk::AuthRevokedReason::Banned => core::AuthRevokedReason::Banned,
        sdk::AuthRevokedReason::AccountDeleted => core::AuthRevokedReason::AccountDeleted,
        sdk::AuthRevokedReason::Unknown(_) => core::AuthRevokedReason::AuthRevoked,
    }
}

/// Converts a `client_core` [`core::PresenceStatus`] into an SDK [`sdk::PresenceStatus`].
pub fn core_presence_status_to_sdk(status: core::PresenceStatus) -> sdk::PresenceStatus {
    match status {
        core::PresenceStatus::Online => sdk::PresenceStatus::Online,
        core::PresenceStatus::Dnd => sdk::PresenceStatus::Dnd,
        core::PresenceStatus::Afk => sdk::PresenceStatus::Afk,
        core::PresenceStatus::Invisible => sdk::PresenceStatus::Invisible,
        core::PresenceStatus::Offline => sdk::PresenceStatus::Offline,
    }
}

/// Converts an SDK [`sdk::PresenceStatus`] into a `client_core` [`core::PresenceStatus`].
pub fn sdk_presence_status_to_core(status: &sdk::PresenceStatus) -> core::PresenceStatus {
    match status {
        sdk::PresenceStatus::Online => core::PresenceStatus::Online,
        sdk::PresenceStatus::Dnd => core::PresenceStatus::Dnd,
        sdk::PresenceStatus::Afk => core::PresenceStatus::Afk,
        sdk::PresenceStatus::Invisible => core::PresenceStatus::Invisible,
        sdk::PresenceStatus::Offline | sdk::PresenceStatus::Unknown(_) => {
            core::PresenceStatus::Offline
        }
    }
}

/// Converts a `client_core` [`core::ActivityPrivacy`] into an SDK [`sdk::ActivityPrivacy`].
pub fn core_activity_privacy_to_sdk(privacy: core::ActivityPrivacy) -> sdk::ActivityPrivacy {
    match privacy {
        core::ActivityPrivacy::Public => sdk::ActivityPrivacy::Public,
        core::ActivityPrivacy::Private => sdk::ActivityPrivacy::Private,
    }
}

/// Converts an SDK [`sdk::ActivityPrivacy`] into a `client_core` [`core::ActivityPrivacy`].
pub fn sdk_activity_privacy_to_core(privacy: &sdk::ActivityPrivacy) -> core::ActivityPrivacy {
    match privacy {
        sdk::ActivityPrivacy::Public => core::ActivityPrivacy::Public,
        sdk::ActivityPrivacy::Private | sdk::ActivityPrivacy::Unknown(_) => {
            core::ActivityPrivacy::Private
        }
    }
}

/// Converts `client_core` presence status and optional activity into an SDK [`sdk::Presence`].
pub fn core_presence_to_sdk(
    status: core::PresenceStatus,
    activity: Option<core::UserActivity>,
) -> sdk::Presence {
    sdk::Presence {
        status: core_presence_status_to_sdk(status),
        activity: activity.and_then(|act| {
            let trimmed = act.name.trim().to_owned();
            (!trimmed.is_empty()).then_some(sdk::PresenceActivity {
                activity_type: sdk::ActivityType::parse(act.activity_type.trim()),
                name: trimmed,
                privacy: core_activity_privacy_to_sdk(act.privacy),
            })
        }),
    }
}

/// Converts an SDK [`sdk::Presence`] into a `client_core` [`core::UserPresence`].
pub fn sdk_presence_to_core(presence: &sdk::Presence) -> core::UserPresence {
    core::UserPresence {
        status: sdk_presence_status_to_core(&presence.status),
        activity: presence.activity.as_ref().map(|act| core::UserActivity {
            activity_type: act.activity_type.as_str().to_owned(),
            name: act.name.clone(),
            privacy: sdk_activity_privacy_to_core(&act.privacy),
        }),
    }
}

/// Converts an SDK [`sdk::UserPresence`] into a `client_core` [`core::UserSummary`].
pub fn sdk_user_presence_to_summary(user: &sdk::UserPresence) -> core::UserSummary {
    core::UserSummary {
        id: sdk_snowflake_to_core(user.id),
        nickname: user.nickname.clone(),
        avatar: user.avatar.clone(),
        presence: sdk_presence_to_core(&user.presence),
    }
}

/// Converts an SDK [`sdk::UserDetail`] into a `client_core` [`core::UserDetail`].
pub fn sdk_user_detail_to_core(detail: sdk::UserDetail) -> core::UserDetail {
    core::UserDetail {
        id: sdk_snowflake_to_core(detail.user.id),
        username: detail.user.username,
        nickname: detail.user.nickname,
        avatar: detail.user.avatar,
        roles: detail
            .roles
            .into_iter()
            .map(|r| r.as_str().to_owned())
            .collect(),
        banned: detail.banned,
        last_login_at: detail.last_login_at,
        created_at: detail.created_at,
    }
}

/// Converts a `client_core` [`core::Permission`] into an SDK [`sdk::Permission`].
pub fn core_permission_to_sdk(perm: core::Permission) -> sdk::Permission {
    match perm {
        core::Permission::Wildcard => sdk::Permission::All,
        core::Permission::ServerManage => sdk::Permission::ServerManage,
        core::Permission::ServerMetrics => sdk::Permission::ServerMetrics,
        core::Permission::RoleManage => sdk::Permission::RoleManage,
        core::Permission::UserRead => sdk::Permission::UserRead,
        core::Permission::UserUpdate => sdk::Permission::UserUpdate,
        core::Permission::UserDelete => sdk::Permission::UserDelete,
        core::Permission::InviteManage => sdk::Permission::InviteManage,
        core::Permission::GroupCreate => sdk::Permission::GroupCreate,
        core::Permission::GroupManage => sdk::Permission::GroupManage,
        core::Permission::ChannelCreate => sdk::Permission::ChannelCreate,
        core::Permission::ChannelCreateTemporary => sdk::Permission::ChannelCreateTemporary,
        core::Permission::ChannelManage => sdk::Permission::ChannelManage,
        core::Permission::ChannelInvite => sdk::Permission::ChannelInvite,
        core::Permission::ChannelAnnounce => sdk::Permission::ChannelAnnounce,
        core::Permission::MemberMute => sdk::Permission::MemberMute,
        core::Permission::MemberKick => sdk::Permission::MemberKick,
    }
}

/// Converts an SDK [`sdk::Permission`] into a `client_core` [`core::Permission`], skipping
/// unrecognized forward-compatible future permissions safely.
pub fn sdk_permission_to_core(perm: &sdk::Permission) -> Option<core::Permission> {
    match perm {
        sdk::Permission::All => Some(core::Permission::Wildcard),
        sdk::Permission::ServerManage => Some(core::Permission::ServerManage),
        sdk::Permission::ServerMetrics => Some(core::Permission::ServerMetrics),
        sdk::Permission::RoleManage => Some(core::Permission::RoleManage),
        sdk::Permission::UserRead => Some(core::Permission::UserRead),
        sdk::Permission::UserUpdate => Some(core::Permission::UserUpdate),
        sdk::Permission::UserDelete => Some(core::Permission::UserDelete),
        sdk::Permission::InviteManage => Some(core::Permission::InviteManage),
        sdk::Permission::GroupCreate => Some(core::Permission::GroupCreate),
        sdk::Permission::GroupManage => Some(core::Permission::GroupManage),
        sdk::Permission::ChannelCreate => Some(core::Permission::ChannelCreate),
        sdk::Permission::ChannelCreateTemporary => Some(core::Permission::ChannelCreateTemporary),
        sdk::Permission::ChannelManage => Some(core::Permission::ChannelManage),
        sdk::Permission::ChannelInvite => Some(core::Permission::ChannelInvite),
        sdk::Permission::ChannelAnnounce => Some(core::Permission::ChannelAnnounce),
        sdk::Permission::MemberMute => Some(core::Permission::MemberMute),
        sdk::Permission::MemberKick => Some(core::Permission::MemberKick),
        sdk::Permission::Unknown(_) => None,
    }
}

/// Converts a `client_core` [`core::ScopeRef`] into an SDK [`sdk::Scope`].
pub fn core_scope_to_sdk(scope: core::ScopeRef) -> Result<sdk::Scope, core::AppError> {
    match scope.scope_type {
        core::ScopeType::Server => Ok(sdk::Scope::Server),
        core::ScopeType::Group => Ok(sdk::Scope::Group {
            id: core_snowflake_to_sdk(scope.id.ok_or(core::AppError::InvalidInput)?)?,
        }),
        core::ScopeType::Channel => Ok(sdk::Scope::Channel {
            id: core_snowflake_to_sdk(scope.id.ok_or(core::AppError::InvalidInput)?)?,
        }),
    }
}

/// Converts an SDK [`sdk::Scope`] into a `client_core` [`core::ScopeRef`].
pub const fn sdk_scope_to_core(scope: sdk::Scope) -> core::ScopeRef {
    match scope {
        sdk::Scope::Server => core::ScopeRef::server(),
        sdk::Scope::Group { id } => core::ScopeRef::group(sdk_snowflake_to_core(id)),
        sdk::Scope::Channel { id } => core::ScopeRef::channel(sdk_snowflake_to_core(id)),
    }
}

/// Converts a `client_core` [`core::Visibility`] into an SDK [`sdk::Visibility`].
pub fn core_visibility_to_sdk(vis: core::Visibility) -> sdk::Visibility {
    match vis {
        core::Visibility::Public => sdk::Visibility::Public,
        core::Visibility::Private => sdk::Visibility::Private,
    }
}

/// Converts an SDK [`sdk::Visibility`] into a `client_core` [`core::Visibility`].
pub fn sdk_visibility_to_core(vis: &sdk::Visibility) -> core::Visibility {
    match vis {
        sdk::Visibility::Public => core::Visibility::Public,
        sdk::Visibility::Private | sdk::Visibility::Unknown(_) => core::Visibility::Private,
    }
}

/// Converts a `client_core` [`core::ChannelMode`] into an SDK [`sdk::ChannelMode`].
pub fn core_channel_mode_to_sdk(mode: core::ChannelMode) -> sdk::ChannelMode {
    match mode {
        core::ChannelMode::Voice => sdk::ChannelMode::Voice,
        core::ChannelMode::Text => sdk::ChannelMode::Text,
        core::ChannelMode::Announcement => sdk::ChannelMode::Announcement,
    }
}

/// Converts an SDK [`sdk::ChannelMode`] into a `client_core` [`core::ChannelMode`].
pub fn sdk_channel_mode_to_core(mode: &sdk::ChannelMode) -> core::ChannelMode {
    match mode {
        sdk::ChannelMode::Voice => core::ChannelMode::Voice,
        sdk::ChannelMode::Text | sdk::ChannelMode::Unknown(_) => core::ChannelMode::Text,
        sdk::ChannelMode::Announcement => core::ChannelMode::Announcement,
    }
}

/// Converts a `client_core` [`core::MuteKind`] into an SDK [`sdk::MuteKind`].
pub fn core_mute_kind_to_sdk(kind: core::MuteKind) -> sdk::MuteKind {
    match kind {
        core::MuteKind::Voice => sdk::MuteKind::Voice,
        core::MuteKind::DesktopAudio => sdk::MuteKind::DesktopAudio,
        core::MuteKind::Text => sdk::MuteKind::Text,
    }
}

/// Converts an SDK [`sdk::MuteKind`] into a `client_core` [`core::MuteKind`].
pub fn sdk_mute_kind_to_core(kind: &sdk::MuteKind) -> core::MuteKind {
    match kind {
        sdk::MuteKind::Voice => core::MuteKind::Voice,
        sdk::MuteKind::DesktopAudio => core::MuteKind::DesktopAudio,
        sdk::MuteKind::Text | sdk::MuteKind::Unknown(_) => core::MuteKind::Text,
    }
}

/// Converts a `client_core` [`core::AccessPrincipal`] into an SDK [`sdk::AccessPrincipal`].
pub fn core_principal_to_sdk(
    principal: core::AccessPrincipal,
) -> Result<sdk::AccessPrincipal, core::AppError> {
    match principal {
        core::AccessPrincipal::User(id) => {
            Ok(sdk::AccessPrincipal::User(core_snowflake_to_sdk(id)?))
        }
        core::AccessPrincipal::Role(key) => Ok(sdk::AccessPrincipal::Role(parse_role_key(&key)?)),
    }
}

/// Converts an SDK [`sdk::AccessPrincipal`] into a `client_core` [`core::AccessPrincipal`].
pub fn sdk_principal_to_core(principal: sdk::AccessPrincipal) -> core::AccessPrincipal {
    match principal {
        sdk::AccessPrincipal::User(id) => core::AccessPrincipal::User(sdk_snowflake_to_core(id)),
        sdk::AccessPrincipal::Role(key) => core::AccessPrincipal::Role(key.as_str().to_owned()),
    }
}

/// Converts an SDK [`sdk::Role`] into a `client_core` [`core::Role`].
///
/// Snapshots omit the `immutable` boolean (defaulting to `false`), so `"owner"` is always projected
/// as immutable in accordance with the server invariants.
pub fn sdk_role_to_core(role: &sdk::Role) -> core::Role {
    let key = role.key.as_str().to_owned();
    core::Role {
        immutable: role.immutable || key == "owner",
        key,
        display_name: role.display_name.clone(),
        rank: role.rank,
        builtin: role.builtin,
        version: role.version.get(),
        etag: role.etag.as_str().to_owned(),
    }
}

/// Converts an SDK [`sdk::Group`] into a `client_core` [`core::ChannelGroup`].
pub fn sdk_group_to_core(group: &sdk::Group) -> core::ChannelGroup {
    core::ChannelGroup {
        id: sdk_snowflake_to_core(group.id),
        name: group.name.clone(),
        position: group
            .position
            .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
        visibility: sdk_visibility_to_core(&group.visibility),
        version: group.version.get(),
        etag: group.etag.as_str().to_owned(),
    }
}

/// Converts an SDK [`sdk::Channel`] into a `client_core` [`core::Channel`].
pub fn sdk_channel_to_core(channel: &sdk::Channel) -> core::Channel {
    core::Channel {
        id: sdk_snowflake_to_core(channel.id),
        group_id: channel.group_id.map(sdk_snowflake_to_core),
        name: channel.name.clone(),
        mode: sdk_channel_mode_to_core(&channel.mode),
        temporary: channel.temporary,
        visibility: sdk_visibility_to_core(&channel.visibility),
        capacity: channel.capacity.clamp(0, i64::from(u16::MAX)) as u16,
        position: channel
            .position
            .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
        pinned: channel.pinned,
        version: channel.version.get(),
        etag: channel.etag.as_str().to_owned(),
    }
}

/// Converts an SDK [`sdk::AccessEntry`] into a `client_core` [`core::AccessEntry`].
pub fn sdk_access_entry_to_core(entry: sdk::AccessEntry) -> core::AccessEntry {
    core::AccessEntry {
        id: sdk_snowflake_to_core(entry.id),
        principal: sdk_principal_to_core(entry.principal),
        created_at: entry.created_at,
    }
}

/// Converts an SDK [`sdk::Invite`] into a `client_core` [`core::Invite`].
pub fn sdk_invite_to_core(invite: sdk::Invite) -> core::Invite {
    core::Invite {
        id: sdk_snowflake_to_core(invite.id),
        role_key: invite.role_key.as_str().to_owned(),
        uses_left: invite.uses_left.clamp(0, i64::from(u32::MAX)) as u32,
        expires_at: invite.expires_at,
        created_at: invite.created_at,
    }
}

/// Converts an SDK [`sdk::InviteCreated`] into a `client_core` [`core::CreatedInvite`].
pub fn sdk_created_invite_to_core(created: sdk::InviteCreated) -> core::CreatedInvite {
    core::CreatedInvite {
        code: created.code,
        invite: sdk_invite_to_core(created.invite),
    }
}

/// Converts an SDK [`sdk::RoleBinding`] into a `client_core` [`core::RoleBinding`].
pub fn sdk_role_binding_to_core(binding: sdk::RoleBinding) -> core::RoleBinding {
    core::RoleBinding {
        id: sdk_snowflake_to_core(binding.id),
        user_id: sdk_snowflake_to_core(binding.user_id),
        role_key: binding.role_key.as_str().to_owned(),
        scope: sdk_scope_to_core(binding.scope),
        created_at: binding.created_at,
    }
}

/// Converts an SDK [`sdk::PermissionConfig`] into a `client_core` [`core::PermissionConfigView`].
pub fn sdk_permission_config_to_core(cfg: sdk::PermissionConfig) -> core::PermissionConfigView {
    let map_grants = |source: BTreeMap<sdk::RoleKey, Vec<sdk::Permission>>| {
        source
            .into_iter()
            .map(|(role_key, perms)| {
                let set = perms
                    .iter()
                    .filter_map(sdk_permission_to_core)
                    .collect::<BTreeSet<_>>();
                (role_key.as_str().to_owned(), set)
            })
            .collect::<BTreeMap<_, _>>()
    };

    core::PermissionConfigView {
        scope: sdk_scope_to_core(cfg.scope),
        local: cfg.local.map(map_grants),
        local_version: cfg.local_version.map(sdk::EntityVersion::get),
        source: sdk_scope_to_core(cfg.source),
        source_version: cfg.source_version.get(),
        effective: map_grants(cfg.effective),
        etag: cfg.etag.as_str().to_owned(),
    }
}

/// Converts an SDK [`sdk::Mute`] into a `client_core` [`core::Mute`].
pub fn sdk_mute_to_core(mute: sdk::Mute) -> core::Mute {
    core::Mute {
        id: sdk_snowflake_to_core(mute.id),
        scope: sdk_scope_to_core(mute.scope),
        user_id: sdk_snowflake_to_core(mute.user_id),
        kind: sdk_mute_kind_to_core(&mute.kind),
        expires_at: mute.expires_at,
        reason: mute.reason,
        created_at: mute.created_at,
        version: mute.version.get(),
        etag: mute.etag.as_str().to_owned(),
    }
}

/// Converts an SDK [`sdk::VoiceStatus`] into a `client_core` [`core::VoiceConnectionStage`].
pub const fn sdk_voice_status_to_stage(status: sdk::VoiceStatus) -> core::VoiceConnectionStage {
    match status {
        sdk::VoiceStatus::Connecting
        | sdk::VoiceStatus::ValidatingPath
        | sdk::VoiceStatus::Migrating => core::VoiceConnectionStage::ValidatingPath,
        sdk::VoiceStatus::Active => core::VoiceConnectionStage::Connected,
        sdk::VoiceStatus::Revoked(_) | sdk::VoiceStatus::Unreachable | sdk::VoiceStatus::Closed => {
            core::VoiceConnectionStage::Disconnected
        }
    }
}

/// Converts an SDK [`sdk::VoiceStats`] into a `client_core` [`core::VoiceStats`], falling back to
/// client-measured UDP `PING`/`PONG` RTT when the server has not populated `latency_ms`.
pub fn sdk_voice_stats_to_core(
    stats: &sdk::VoiceStats,
    transport_rtt_ms: Option<u32>,
) -> core::VoiceStats {
    let congestion_level = match stats.congestion_level {
        Some(sdk::CongestionLevel::Severe | sdk::CongestionLevel::Overloaded) => {
            core::CongestionLevel::Overloaded
        }
        _ => core::CongestionLevel::Normal,
    };
    core::VoiceStats {
        packets_received: stats.packets_received,
        packets_dropped: stats.packets_dropped,
        packet_loss_percent: stats.packet_loss_percent,
        bitrate_bps: stats.bitrate_bps,
        jitter_ms: stats.jitter_ms.unwrap_or(0),
        latency_ms: stats
            .latency_ms
            .or_else(|| transport_rtt_ms.map(i64::from))
            .unwrap_or(0),
        congestion_level,
    }
}

/// Projects an authoritative SDK [`sdk::ClientState`] plus local voice state into an immutable
/// `client_core` [`core::ServerSnapshot`] for the GPUI shell.
pub fn sdk_state_to_snapshot(
    state: &sdk::ClientState,
    local_control_id: Option<sdk::ControlConnectionId>,
    local_device_id: &str,
    voice_session: Option<&sdk::VoiceSession>,
    voice_status: sdk::VoiceStatus,
    active_streams: &sdk::ActiveVoiceStreams,
    last_voice_stats: &core::VoiceStats,
) -> core::ServerSnapshot {
    let self_user = state.self_user();
    let self_nickname = self_user
        .map(|u| u.nickname.clone())
        .unwrap_or_else(|| state.self_state.username.clone());
    let self_avatar = self_user.and_then(|u| u.avatar.clone());
    let self_presence = self_user
        .map(|u| sdk_presence_to_core(&u.presence))
        .unwrap_or_default();

    let voice_authority = state.self_state.voice_authority.as_ref().map(|auth| {
        let encrypted = voice_session
            .filter(|sess| sess.session_id() == auth.voice_session_id)
            .map(sdk::VoiceSession::is_encrypted)
            .unwrap_or(true);
        core::VoiceAuthority {
            channel_id: sdk_snowflake_to_core(auth.channel_id),
            control_connection_id: auth
                .control_connection_id()
                .map(sdk::ControlConnectionId::to_hex)
                .unwrap_or_default(),
            voice_session_id: auth.voice_session_id.to_hex(),
            generation: auth.voice_authority_generation.get(),
            encrypted,
            device_id: auth.device_id.clone(),
            detached: auth.is_detached(),
        }
    });

    let scoped_permissions = parse_scoped_permissions(&state.self_state.scoped_permissions);
    let active_mutes = state
        .self_state
        .active_mutes
        .iter()
        .map(sdk_active_mute_to_core)
        .collect();

    let self_state = core::SelfState {
        id: sdk_snowflake_to_core(state.self_state.user_id),
        username: state.self_state.username.clone(),
        nickname: self_nickname,
        avatar: self_avatar,
        server_role_keys: state
            .self_state
            .server_role_keys
            .iter()
            .map(|k| k.as_str().to_owned())
            .collect(),
        server_permissions: state
            .self_state
            .server_permissions
            .iter()
            .filter_map(sdk_permission_to_core)
            .collect(),
        scoped_permissions,
        active_mutes,
        presence: self_presence,
        voice_authority,
    };

    let speaking_users = active_streams
        .speakers(sdk::StreamTypeId::MIC)
        .map(|set| set.iter().copied().map(sdk_snowflake_to_core).collect())
        .unwrap_or_default();
    let desktop_audio_users = active_streams
        .speakers(sdk::StreamTypeId::DESKTOP_AUDIO)
        .map(|set| set.iter().copied().map(sdk_snowflake_to_core).collect())
        .unwrap_or_default();

    core::ServerSnapshot {
        server_name: state.server.name.clone(),
        server_version: state.server.version.clone(),
        local_control_connection_id: local_control_id
            .map(sdk::ControlConnectionId::to_hex)
            .unwrap_or_default(),
        local_device_id: local_device_id.to_owned(),
        self_state,
        users: state
            .users
            .values()
            .map(|u| sdk_user_presence_to_summary(u))
            .collect(),
        roles: state.roles.values().map(|r| sdk_role_to_core(r)).collect(),
        groups: state
            .groups
            .values()
            .map(|g| sdk_group_to_core(g))
            .collect(),
        channels: state
            .channels
            .values()
            .map(|c| sdk_channel_to_core(c))
            .collect(),
        voice_memberships: state
            .voice_memberships
            .values()
            .map(|m| core::VoiceMembership {
                user_id: sdk_snowflake_to_core(m.user_id),
                channel_id: sdk_snowflake_to_core(m.channel_id),
                joined_at: m.joined_at,
                muted: m.muted,
                deafened: m.deafened,
            })
            .collect(),
        voice_stats: last_voice_stats.clone(),
        voice_stage: sdk_voice_status_to_stage(voice_status),
        speaking_users,
        desktop_audio_users,
    }
}

/// Parses CommunityServer's `GET /api/v1/admin/metrics` JSON document into [`core::ServerMetrics`].
pub fn admin_metrics_to_server_metrics(metrics: &sdk::AdminMetrics) -> core::ServerMetrics {
    let raw = &metrics.raw;
    let relay = raw.get("relay").and_then(serde_json::Value::as_object);
    let queue_obj = relay
        .and_then(|r| r.get("queue"))
        .and_then(serde_json::Value::as_object);
    let load_obj = raw.get("load").and_then(serde_json::Value::as_object);
    let hard_obj = load_obj
        .and_then(|l| l.get("hard"))
        .and_then(serde_json::Value::as_object);
    let soft_obj = load_obj
        .and_then(|l| l.get("soft"))
        .and_then(serde_json::Value::as_object);

    let mut shard_utilization = [0.0_f64; 8];
    if let Some(arr) = queue_obj
        .and_then(|q| q.get("shard_utilization"))
        .and_then(serde_json::Value::as_array)
    {
        for (idx, val) in arr.iter().take(8).enumerate() {
            shard_utilization[idx] = val.as_f64().unwrap_or(0.0);
        }
    }

    core::ServerMetrics {
        http_connections: json_u64(raw.get("http_connections")),
        websocket_connections: json_u64(raw.get("websocket_connections")),
        udp_sessions: json_u64(raw.get("udp_sessions")),
        relay_packets_per_second: json_f64(raw.get("relay_pps")),
        relay_drop_ratio: json_f64(raw.get("relay_drop_ratio")),
        relay_p95_latency_ms: json_u64(relay.and_then(|r| r.get("p95_work_latency_ms"))),
        state_publication_latency_ms: json_u64(raw.get("state_publication_latency_ms")),
        snapshot_latency_ms: json_u64(raw.get("snapshot_latency_ms")),
        queue: core::QueueMetrics {
            items: json_u64(queue_obj.and_then(|q| q.get("items"))),
            item_capacity: json_u64(queue_obj.and_then(|q| q.get("item_capacity"))),
            bytes: json_u64(queue_obj.and_then(|q| q.get("bytes"))),
            byte_capacity: json_u64(queue_obj.and_then(|q| q.get("byte_capacity"))),
            utilization: json_f64(queue_obj.and_then(|q| q.get("utilization"))),
            shard_utilization,
        },
        load: core::LoadMetrics {
            hard_global_pps: json_u64(hard_obj.and_then(|h| h.get("global_pps"))),
            hard_session_pps: json_u64(hard_obj.and_then(|h| h.get("session_pps"))),
            soft_global_pps: json_u64(soft_obj.and_then(|s| s.get("global_ingress_soft_pps"))),
            soft_session_pps: json_u64(soft_obj.and_then(|s| s.get("session_soft_pps"))),
            voice_stats_interval_ms: json_u64(
                soft_obj.and_then(|s| s.get("voice_stats_interval_ms")),
            ),
            overloaded: load_obj
                .and_then(|l| l.get("overloaded"))
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            recovery_ticks: json_u64(load_obj.and_then(|l| l.get("recovery_ticks"))),
        },
    }
}

/// Parses sparse `SelfState.scoped_permissions` keys (`"group:<id>"` or `"channel:<id>"`)
/// into typed [`core::ScopeRef`] entries.
pub fn parse_scoped_permissions(
    raw: &BTreeMap<String, Vec<sdk::Permission>>,
) -> BTreeMap<core::ScopeRef, BTreeSet<core::Permission>> {
    let mut out = BTreeMap::new();
    for (key, perms) in raw {
        let scope = if key == "server" {
            Some(core::ScopeRef::server())
        } else if let Some(rest) = key.strip_prefix("group:") {
            rest.parse::<i64>()
                .ok()
                .filter(|&id| id > 0)
                .map(|id| core::ScopeRef::group(core::SnowflakeId::new(id)))
        } else if let Some(rest) = key.strip_prefix("channel:") {
            rest.parse::<i64>()
                .ok()
                .filter(|&id| id > 0)
                .map(|id| core::ScopeRef::channel(core::SnowflakeId::new(id)))
        } else {
            None
        };
        if let Some(scope) = scope {
            let mapped: BTreeSet<core::Permission> =
                perms.iter().filter_map(sdk_permission_to_core).collect();
            out.insert(scope, mapped);
        }
    }
    out
}

/// Converts an SDK [`sdk::ActiveMute`] inside `SelfState` into a `client_core` [`core::ActiveMute`].
pub fn sdk_active_mute_to_core(mute: &sdk::ActiveMute) -> core::ActiveMute {
    core::ActiveMute {
        id: sdk_snowflake_to_core(mute.id),
        scope: sdk_scope_to_core(mute.scope),
        kind: sdk_mute_kind_to_core(&mute.kind),
        reason: mute.reason.clone(),
        expires_at: mute.expires_at,
    }
}

/// Maps a realtime [`sdk::StateEventKind`] to the targeted administrative cache domains that
/// must be revalidated if already loaded in the UI shell.
pub fn state_event_invalidations(kind: &sdk::StateEventKind) -> Vec<AdminCacheInvalidation> {
    match kind {
        sdk::StateEventKind::GroupAccessUpdated { group_id, .. } => {
            vec![AdminCacheInvalidation::GroupAccess(sdk_snowflake_to_core(
                *group_id,
            ))]
        }
        sdk::StateEventKind::ChannelAccessUpdated { channel_id, .. } => {
            vec![AdminCacheInvalidation::ChannelAccess(
                sdk_snowflake_to_core(*channel_id),
            )]
        }
        sdk::StateEventKind::GroupDeleted { id, .. } => vec![
            AdminCacheInvalidation::GroupAccess(sdk_snowflake_to_core(*id)),
            AdminCacheInvalidation::PermissionConfig(Some(core::ScopeRef::group(
                sdk_snowflake_to_core(*id),
            ))),
            AdminCacheInvalidation::Mutes,
        ],
        sdk::StateEventKind::ChannelDeleted { id, .. } => vec![
            AdminCacheInvalidation::ChannelAccess(sdk_snowflake_to_core(*id)),
            AdminCacheInvalidation::PermissionConfig(Some(core::ScopeRef::channel(
                sdk_snowflake_to_core(*id),
            ))),
            AdminCacheInvalidation::Mutes,
        ],
        sdk::StateEventKind::RoleCreated(_)
        | sdk::StateEventKind::RoleUpdated(_)
        | sdk::StateEventKind::RoleDeleted { .. } => vec![
            AdminCacheInvalidation::Bindings,
            AdminCacheInvalidation::PermissionConfig(None),
            AdminCacheInvalidation::Users,
            AdminCacheInvalidation::Invites,
        ],
        sdk::StateEventKind::RbacBindingUpdated { .. } => vec![
            AdminCacheInvalidation::Bindings,
            AdminCacheInvalidation::Users,
        ],
        sdk::StateEventKind::RbacConfigUpdated { scope, .. } => {
            vec![AdminCacheInvalidation::PermissionConfig(Some(
                sdk_scope_to_core(*scope),
            ))]
        }
        sdk::StateEventKind::OwnerTransferred { .. } => vec![AdminCacheInvalidation::All],
        sdk::StateEventKind::UserCreated(_)
        | sdk::StateEventKind::UserUpdated(_)
        | sdk::StateEventKind::UserDeleted { .. } => vec![AdminCacheInvalidation::Users],
        sdk::StateEventKind::ModerationMuteUpdated { .. }
        | sdk::StateEventKind::ModerationMuteRemoved { .. } => {
            vec![AdminCacheInvalidation::Mutes]
        }
        _ => Vec::new(),
    }
}

/// Maps a structured Protocol v1 [`sdk::ProtocolError`] into [`core::AppError`], preserving
/// field-level validation details and distinguishing generic `413` from avatar-size limits.
pub fn protocol_error_to_app_error(err: &sdk::ProtocolError) -> core::AppError {
    if matches!(
        err.code,
        sdk::ErrorCode::RequestInvalidParameters | sdk::ErrorCode::RequestMalformed
    ) {
        if !err.fields.is_empty() {
            let detail = err
                .fields
                .iter()
                .map(|(k, v)| format!("{k}: {v}"))
                .collect::<Vec<_>>()
                .join("; ");
            return core::AppError::Validation(detail);
        }
        if !err.message.trim().is_empty() {
            return core::AppError::Validation(err.message.trim().to_owned());
        }
    }
    error_code_to_app_error(&err.code, &err.message)
}

/// Maps a Protocol v1 [`sdk::ErrorCode`] to a typed `client_core` [`core::AppError`].
pub fn error_code_to_app_error(code: &sdk::ErrorCode, fallback_msg: &str) -> core::AppError {
    match code {
        sdk::ErrorCode::RequestInvalidParameters
        | sdk::ErrorCode::RequestMalformed
        | sdk::ErrorCode::RequestMethodNotAllowed
        | sdk::ErrorCode::RequestUnsupportedMediaType => core::AppError::InvalidInput,
        sdk::ErrorCode::AuthInvalidPassword => core::AppError::InvalidCurrentPassword,
        sdk::ErrorCode::ChannelNotVoice => core::AppError::ChannelNotVoice,
        sdk::ErrorCode::RequestPayloadTooLarge => core::AppError::PayloadTooLarge,
        sdk::ErrorCode::UserAvatarTooLarge => core::AppError::AvatarTooLarge,
        sdk::ErrorCode::RequestPreconditionRequired | sdk::ErrorCode::RequestPreconditionFailed => {
            core::AppError::PreconditionFailed
        }
        sdk::ErrorCode::RequestNotFound
        | sdk::ErrorCode::UserNotFound
        | sdk::ErrorCode::RbacRoleNotFound
        | sdk::ErrorCode::RbacBindingNotFound
        | sdk::ErrorCode::GroupNotFound
        | sdk::ErrorCode::ChannelNotFound
        | sdk::ErrorCode::ModerationMuteNotFound
        | sdk::ErrorCode::AuthInviteNotFound
        | sdk::ErrorCode::VoiceNotInChannel => core::AppError::NotFound,
        sdk::ErrorCode::RbacForbidden => core::AppError::Forbidden,
        sdk::ErrorCode::RbacProtectedTarget => core::AppError::ProtectedTarget,
        sdk::ErrorCode::UserSelfAction => core::AppError::SelfActionForbidden,
        sdk::ErrorCode::RbacLastOwnerProtected => core::AppError::LastOwnerProtected,
        sdk::ErrorCode::RbacRoleProtected => core::AppError::RoleProtected,
        sdk::ErrorCode::RbacRoleInUse => core::AppError::RoleInUse,
        sdk::ErrorCode::GroupNotEmpty => core::AppError::GroupNotEmpty,
        sdk::ErrorCode::ChannelFull => core::AppError::ChannelFull,
        sdk::ErrorCode::ChannelPrivateParentRequired => core::AppError::PrivateParentRequired,
        sdk::ErrorCode::AuthInvalidCredentials => core::AppError::InvalidCredentials,
        sdk::ErrorCode::AuthUnauthorized
        | sdk::ErrorCode::AuthTokenExpired
        | sdk::ErrorCode::AuthRefreshInvalid
        | sdk::ErrorCode::AuthRefreshReused => core::AppError::SessionExpired,
        sdk::ErrorCode::AuthInviteInvalid => core::AppError::InviteInvalid,
        sdk::ErrorCode::AuthInviteExpired => core::AppError::InviteExpired,
        sdk::ErrorCode::AuthActivationInvalid => core::AppError::ActivationInvalid,
        sdk::ErrorCode::AuthOwnerAlreadyExists => core::AppError::OwnerAlreadyExists,
        sdk::ErrorCode::AuthAccountBanned => core::AppError::Banned,
        sdk::ErrorCode::AuthRegistrationDisabled => core::AppError::RegistrationDisabled,
        sdk::ErrorCode::AuthUsernameTaken => core::AppError::UsernameTaken,
        sdk::ErrorCode::RbacRoleAlreadyExists => core::AppError::RoleAlreadyExists,
        sdk::ErrorCode::GroupLimitReached => core::AppError::GroupLimitReached,
        sdk::ErrorCode::ChannelLimitReached => core::AppError::ChannelLimitReached,
        sdk::ErrorCode::ModerationMuteConflict => core::AppError::MuteConflict,
        sdk::ErrorCode::ModerationMuteLimitReached => core::AppError::MuteLimitReached,
        sdk::ErrorCode::VoiceTakeoverRequired => core::AppError::VoiceTakeoverRequired,
        sdk::ErrorCode::RequestIdempotencyMismatch | sdk::ErrorCode::VoiceSessionStale => {
            core::AppError::Conflict
        }
        sdk::ErrorCode::ServerRateLimited | sdk::ErrorCode::SyncTooManyInflight => {
            core::AppError::RateLimited
        }
        sdk::ErrorCode::SyncIncomplete
        | sdk::ErrorCode::VoiceControlUnavailable
        | sdk::ErrorCode::VoiceSessionExpired
        | sdk::ErrorCode::VoiceSessionRevoked => core::AppError::NotConnected,
        sdk::ErrorCode::ServerUnavailable => core::AppError::ServerUnavailable,
        sdk::ErrorCode::ServerOverloaded => core::AppError::ServerOverloaded,
        sdk::ErrorCode::ServerInternalError | sdk::ErrorCode::Unknown { .. } => {
            core::AppError::Internal(fallback_msg.to_owned())
        }
    }
}

/// Maps an [`sdk::HttpError`] to a typed `client_core` [`core::AppError`].
pub fn http_error_to_app_error(err: &sdk::HttpError) -> core::AppError {
    match err {
        sdk::HttpError::Api { error, .. } => protocol_error_to_app_error(error),
        sdk::HttpError::AuthRequired => core::AppError::SessionExpired,
        sdk::HttpError::AuthExpired(Some(code)) => error_code_to_app_error(code, &err.to_string()),
        sdk::HttpError::AuthExpired(None) => core::AppError::SessionExpired,
        sdk::HttpError::InvalidRequest(_) => core::AppError::InvalidInput,
        sdk::HttpError::TlsPinMismatch { .. }
        | sdk::HttpError::TlsInvalidCertificate
        | sdk::HttpError::Transport(_) => core::AppError::Network(err.to_string()),
        sdk::HttpError::CredentialStore(_) | sdk::HttpError::InvalidResponse(_) => {
            core::AppError::Internal(err.to_string())
        }
    }
}

/// Maps a high-level [`sdk::SdkError`] to a typed `client_core` [`core::AppError`].
pub fn sdk_error_to_app_error(err: &sdk::SdkError) -> core::AppError {
    match err {
        sdk::SdkError::ServerCard(_) | sdk::SdkError::InvalidConfig(_) => {
            core::AppError::InvalidInput
        }
        sdk::SdkError::Http(http_err) => http_error_to_app_error(http_err),
        sdk::SdkError::Realtime(rt_err) => {
            if let Some(code) = rt_err.error_code() {
                error_code_to_app_error(code, &rt_err.to_string())
            } else {
                match rt_err {
                    sdk::RealtimeError::AuthRevoked(sdk::AuthRevokedReason::Banned) => {
                        core::AppError::Banned
                    }
                    sdk::RealtimeError::AuthRevoked(_) | sdk::RealtimeError::AuthExpired(_) => {
                        core::AppError::SessionExpired
                    }
                    sdk::RealtimeError::Disconnected { .. }
                    | sdk::RealtimeError::ReconnectExhausted => core::AppError::NotConnected,
                    sdk::RealtimeError::TlsPinMismatch { .. }
                    | sdk::RealtimeError::TlsInvalidCertificate
                    | sdk::RealtimeError::Transport(_)
                    | sdk::RealtimeError::Timeout(_) => core::AppError::Network(rt_err.to_string()),
                    _ => core::AppError::Internal(rt_err.to_string()),
                }
            }
        }
        sdk::SdkError::Voice(sdk::VoiceError::Unreachable) => core::AppError::VoiceUnreachable,
        sdk::SdkError::Voice(voice_err) => core::AppError::Network(voice_err.to_string()),
        sdk::SdkError::NotConnected | sdk::SdkError::Shutdown => core::AppError::NotConnected,
        sdk::SdkError::InvalidVoiceNegotiation(msg) => core::AppError::Internal(msg.clone()),
    }
}

fn json_u64(val: Option<&serde_json::Value>) -> u64 {
    val.and_then(|v| {
        v.as_u64()
            .or_else(|| v.as_i64().map(|n| n.max(0) as u64))
            .or_else(|| v.as_f64().map(|f| f.max(0.0) as u64))
    })
    .unwrap_or(0)
}

fn json_f64(val: Option<&serde_json::Value>) -> f64 {
    val.and_then(serde_json::Value::as_f64).unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_community_server_admin_metrics_json() {
        let raw_val = json!({
            "http_connections": 14,
            "websocket_connections": 9,
            "udp_sessions": 4,
            "relay_pps": 412.5,
            "relay_drop_ratio": 0.015,
            "state_publication_latency_ms": 3,
            "snapshot_latency_ms": 11,
            "relay": {
                "p95_work_latency_ms": 6,
                "queue": {
                    "items": 28,
                    "bytes": 18432,
                    "item_capacity": 4096,
                    "byte_capacity": 16777216,
                    "utilization": 0.12,
                    "shard_utilization": [0.1, 0.2, 0.0, 0.05, 0.0, 0.15, 0.0, 0.3]
                }
            },
            "load": {
                "overloaded": true,
                "recovery_ticks": 4,
                "hard": {
                    "global_pps": 50000,
                    "session_pps": 500
                },
                "soft": {
                    "global_ingress_soft_pps": 32000,
                    "session_soft_pps": 300,
                    "voice_stats_interval_ms": 4000
                }
            }
        });
        let admin: sdk::AdminMetrics =
            serde_json::from_value(raw_val).expect("deserialize admin metrics");
        let parsed = admin_metrics_to_server_metrics(&admin);

        assert_eq!(parsed.http_connections, 14);
        assert_eq!(parsed.websocket_connections, 9);
        assert_eq!(parsed.udp_sessions, 4);
        assert!((parsed.relay_packets_per_second - 412.5).abs() < 1e-6);
        assert!((parsed.relay_drop_ratio - 0.015).abs() < 1e-6);
        assert_eq!(parsed.relay_p95_latency_ms, 6);
        assert_eq!(parsed.state_publication_latency_ms, 3);
        assert_eq!(parsed.snapshot_latency_ms, 11);
        assert_eq!(parsed.queue.items, 28);
        assert_eq!(parsed.queue.item_capacity, 4096);
        assert_eq!(parsed.queue.byte_capacity, 16_777_216);
        assert!((parsed.queue.shard_utilization[7] - 0.3).abs() < 1e-6);
        assert!(parsed.load.overloaded);
        assert_eq!(parsed.load.recovery_ticks, 4);
        assert_eq!(parsed.load.hard_global_pps, 50_000);
        assert_eq!(parsed.load.soft_global_pps, 32_000);
        assert_eq!(parsed.load.voice_stats_interval_ms, 4_000);
    }

    #[test]
    fn maps_protocol_v1_error_codes_accurately() {
        assert_eq!(
            error_code_to_app_error(&sdk::ErrorCode::RequestPreconditionFailed, ""),
            core::AppError::PreconditionFailed
        );
        assert_eq!(
            error_code_to_app_error(&sdk::ErrorCode::AuthRegistrationDisabled, ""),
            core::AppError::RegistrationDisabled
        );
        assert_eq!(
            error_code_to_app_error(&sdk::ErrorCode::UserAvatarTooLarge, ""),
            core::AppError::AvatarTooLarge
        );
        assert_eq!(
            error_code_to_app_error(&sdk::ErrorCode::RequestPayloadTooLarge, ""),
            core::AppError::PayloadTooLarge
        );
        let mut fields = BTreeMap::new();
        fields.insert("password".to_owned(), "must contain a digit".to_owned());
        let proto_err = sdk::ProtocolError {
            code: sdk::ErrorCode::RequestInvalidParameters,
            message: "validation failed".to_owned(),
            retryable: false,
            fields,
            details: serde_json::Value::Null,
            retry_after: None,
        };
        assert_eq!(
            protocol_error_to_app_error(&proto_err),
            core::AppError::Validation("password: must contain a digit".to_owned())
        );
        let wrong_current_pw = sdk::ProtocolError {
            code: sdk::ErrorCode::AuthInvalidPassword,
            message: "wrong current password".to_owned(),
            retryable: false,
            fields: BTreeMap::new(),
            details: serde_json::Value::Null,
            retry_after: None,
        };
        assert_eq!(
            protocol_error_to_app_error(&wrong_current_pw),
            core::AppError::InvalidCurrentPassword
        );
        let not_voice = sdk::ProtocolError {
            code: sdk::ErrorCode::ChannelNotVoice,
            message: "channel is text-only".to_owned(),
            retryable: false,
            fields: BTreeMap::new(),
            details: serde_json::Value::Null,
            retry_after: None,
        };
        assert_eq!(
            protocol_error_to_app_error(&not_voice),
            core::AppError::ChannelNotVoice
        );
        assert_eq!(
            error_code_to_app_error(&sdk::ErrorCode::ServerRateLimited, ""),
            core::AppError::RateLimited
        );
        assert_eq!(
            error_code_to_app_error(&sdk::ErrorCode::ChannelPrivateParentRequired, ""),
            core::AppError::PrivateParentRequired
        );
        assert_eq!(
            error_code_to_app_error(&sdk::ErrorCode::AuthUsernameTaken, ""),
            core::AppError::UsernameTaken
        );
        assert_eq!(
            error_code_to_app_error(&sdk::ErrorCode::RbacRoleAlreadyExists, ""),
            core::AppError::RoleAlreadyExists
        );
        assert_eq!(
            error_code_to_app_error(&sdk::ErrorCode::GroupLimitReached, ""),
            core::AppError::GroupLimitReached
        );
        assert_eq!(
            error_code_to_app_error(&sdk::ErrorCode::ChannelLimitReached, ""),
            core::AppError::ChannelLimitReached
        );
        assert_eq!(
            error_code_to_app_error(&sdk::ErrorCode::ModerationMuteConflict, ""),
            core::AppError::MuteConflict
        );
        assert_eq!(
            error_code_to_app_error(&sdk::ErrorCode::ModerationMuteLimitReached, ""),
            core::AppError::MuteLimitReached
        );
        assert_eq!(
            error_code_to_app_error(&sdk::ErrorCode::AuthTokenExpired, ""),
            core::AppError::SessionExpired
        );
        assert_eq!(
            error_code_to_app_error(&sdk::ErrorCode::AuthInvalidPassword, ""),
            core::AppError::InvalidCurrentPassword
        );
        assert_eq!(
            error_code_to_app_error(&sdk::ErrorCode::AuthInviteInvalid, ""),
            core::AppError::InviteInvalid
        );
        assert_eq!(
            error_code_to_app_error(&sdk::ErrorCode::AuthInviteExpired, ""),
            core::AppError::InviteExpired
        );
        assert_eq!(
            error_code_to_app_error(&sdk::ErrorCode::AuthActivationInvalid, ""),
            core::AppError::ActivationInvalid
        );
        assert_eq!(
            error_code_to_app_error(&sdk::ErrorCode::UserSelfAction, ""),
            core::AppError::SelfActionForbidden
        );
        assert_eq!(
            error_code_to_app_error(&sdk::ErrorCode::RbacLastOwnerProtected, ""),
            core::AppError::LastOwnerProtected
        );
        assert_eq!(
            error_code_to_app_error(&sdk::ErrorCode::RbacRoleProtected, ""),
            core::AppError::RoleProtected
        );
        assert_eq!(
            error_code_to_app_error(&sdk::ErrorCode::ServerUnavailable, ""),
            core::AppError::ServerUnavailable
        );
        assert_eq!(
            error_code_to_app_error(&sdk::ErrorCode::ServerOverloaded, ""),
            core::AppError::ServerOverloaded
        );
        assert_eq!(
            error_code_to_app_error(&sdk::ErrorCode::ChannelNotVoice, ""),
            core::AppError::ChannelNotVoice
        );
        assert_eq!(
            error_code_to_app_error(&sdk::ErrorCode::VoiceTakeoverRequired, ""),
            core::AppError::VoiceTakeoverRequired
        );
    }

    #[test]
    fn projects_sdk_state_using_self_user_and_owner_immutability() {
        let uid = sdk::Snowflake::new(1001).expect("uid");
        let cid = sdk::Snowflake::new(2001).expect("cid");
        let mut raw = zephyrvox_testkit::fixtures::sample_snapshot(uid, cid);
        raw.state.self_state.scoped_permissions.insert(
            format!("channel:{cid}"),
            vec![sdk::Permission::ChannelManage, sdk::Permission::MemberMute],
        );
        raw.state.self_state.active_mutes.push(sdk::ActiveMute {
            id: sdk::Snowflake::new(900).expect("mute id"),
            scope: sdk::Scope::Channel { id: cid },
            kind: sdk::MuteKind::Voice,
            reason: "mic spam".to_owned(),
            expires_at: Some(4_000_000),
        });
        raw.state.roles = vec![sdk::Role {
            key: sdk::RoleKey::new("owner").expect("owner key"),
            display_name: "Owner".into(),
            rank: 1_000_000,
            builtin: true,
            immutable: false, // Omitted in snapshot JSON
            created_at: None,
            updated_at: None,
            version: sdk::EntityVersion::new(1),
            etag: sdk::Etag::new("\"role:owner:1\"").expect("etag"),
        }];
        let client_state = sdk::ClientState::from_snapshot(raw);
        let projected = sdk_state_to_snapshot(
            &client_state,
            None,
            "dev-local",
            None,
            sdk::VoiceStatus::Closed,
            &sdk::ActiveVoiceStreams::default(),
            &core::VoiceStats::default(),
        );
        assert_eq!(projected.local_device_id, "dev-local");
        assert_eq!(projected.self_state.id, core::SnowflakeId::new(1001));
        assert_eq!(projected.self_state.nickname, "Alice");
        assert!(
            projected
                .roles
                .iter()
                .any(|r| r.key == "owner" && r.immutable)
        );
        assert!(projected.has_channel_perm(
            core::SnowflakeId::new(2001),
            core::Permission::ChannelManage
        ));
        assert_eq!(projected.self_state.active_mutes.len(), 1);
        assert_eq!(projected.self_state.active_mutes[0].reason, "mic spam");
    }
}
