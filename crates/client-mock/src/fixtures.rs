//! Seed fixtures for Stage-1 mock community servers.

use client_core::model::*;
use std::collections::{BTreeMap, BTreeSet};

/// Local WS control connection ID assigned to this desktop client instance.
pub const LOCAL_WS_ID: &str = "11112222333344445555666677778888";

/// Simulated secondary device WS connection ID for cross-device voice takeover testing.
pub const OTHER_DEVICE_WS_ID: &str = "aaaa9999888877776666555544443333";

/// Sample pinned SPKI SHA-256 fingerprint for the primary TLS mock server.
pub const MAIN_FP: &str = "3f9a1c7e4b2d8065a1c3e5f7091b2d4e6f8a0c2e4b6d8f0123456789abcdef01";

/// Sample pinned SPKI SHA-256 fingerprint for the fresh unactivated server.
pub const FRESH_FP: &str = "98ab76cd54ef3210fedcba987654321098ab76cd54ef3210fedcba9876543210";

/// Sample pinned fingerprint for the mismatch demo server.
pub const MISMATCH_EXPECTED_FP: &str =
    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

/// Sample presented fingerprint for the mismatch demo server.
pub const MISMATCH_RECEIVED_FP: &str =
    "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

/// Default ZephyrPass issuer used by mock fixtures.
pub const MOCK_ZEPHYRPASS_ISSUER: &str = "https://pass.zephyrvox.top";

/// Internal mutable state for one simulated community server.
#[derive(Debug, Clone)]
pub struct MockServer {
    /// Local profile metadata and connection state.
    pub profile: ServerProfile,
    /// Gateway software build version (`gateway.version`).
    pub server_version: String,
    /// Server entity revision counter for `If-Match` validation.
    pub server_entity_version: u64,
    /// Authoritative strong ETag for the server resource.
    pub server_etag: String,
    /// Monotonic Snowflake ID allocator for new mock entities.
    pub next_id: i64,
    /// Authenticated current user ID (`None` while unauthenticated).
    pub current_user_id: Option<SnowflakeId>,
    /// Active persona preset for debug switching.
    pub persona: MockPersona,
    /// Persisted user records.
    pub users: Vec<UserDetail>,
    /// User-global presences keyed by user ID.
    pub presences: BTreeMap<SnowflakeId, UserPresence>,
    /// Server roles.
    pub roles: Vec<Role>,
    /// Role bindings across server, group, and channel scopes.
    pub bindings: Vec<RoleBinding>,
    /// Scope permission configurations keyed by [`ScopeRef`].
    pub configs: BTreeMap<ScopeRef, (u64, BTreeMap<String, BTreeSet<Permission>>)>,
    /// Channel groups.
    pub groups: Vec<ChannelGroup>,
    /// Channels.
    pub channels: Vec<Channel>,
    /// Group ACL allowlists keyed by group ID.
    pub group_access: BTreeMap<SnowflakeId, Vec<AccessEntry>>,
    /// Channel ACL allowlists keyed by channel ID.
    pub channel_access: BTreeMap<SnowflakeId, Vec<AccessEntry>>,
    /// Active voice memberships across all channels.
    pub voice_memberships: Vec<VoiceMembership>,
    /// Active voice authority for the current authenticated user.
    pub voice_authority: Option<VoiceAuthority>,
    /// Local voice transport path stage.
    pub voice_stage: VoiceConnectionStage,
    /// Latest simulated `voice.stats` telemetry.
    pub voice_stats: VoiceStats,
    /// Active speaking users in the joined voice channel.
    pub speaking_users: BTreeSet<SnowflakeId>,
    /// Active desktop-audio senders in the joined voice channel.
    pub desktop_audio_users: BTreeSet<SnowflakeId>,
    /// Active registration invites.
    pub invites: Vec<Invite>,
    /// Active moderation mutes.
    pub mutes: Vec<Mute>,
    /// Simulated runtime metrics.
    pub metrics: ServerMetrics,
    /// Whether periodic random speaking pulses are enabled.
    pub speaking_pulse_enabled: bool,
    /// Whether remote desktop audio simulation is enabled.
    pub remote_desktop_audio_enabled: bool,
    /// Whether server overload simulation is active.
    pub overload_enabled: bool,
    /// Whether the next guarded write should fail with `412 PreconditionFailed`.
    pub next_write_412_armed: bool,
    /// Tick counter for deterministic mock animations.
    pub tick_counter: u64,
    /// Set of private channel IDs explicitly revoked via debug hot-revoke.
    pub debug_revoked_channels: BTreeSet<SnowflakeId>,
}

/// Builds the default `server` root permission matrix matching `CommunityServer` bootstrap.
pub fn default_server_permission_config() -> BTreeMap<String, BTreeSet<Permission>> {
    let mut cfg = BTreeMap::new();
    cfg.insert("owner".to_string(), BTreeSet::from([Permission::Wildcard]));
    cfg.insert(
        "admin".to_string(),
        Permission::allowed_at_scope(ScopeType::Server)
            .into_iter()
            .collect(),
    );
    cfg.insert(
        "moderator".to_string(),
        BTreeSet::from([
            Permission::UserRead,
            Permission::ChannelCreate,
            Permission::ChannelCreateTemporary,
            Permission::ChannelManage,
            Permission::ChannelInvite,
            Permission::MemberMute,
            Permission::MemberKick,
        ]),
    );
    cfg.insert(
        "member".to_string(),
        BTreeSet::from([Permission::ChannelCreateTemporary]),
    );
    cfg
}

/// Constructs all 4 initial mock servers covering every onboarding and workspace scenario.
pub fn build_initial_servers() -> Vec<MockServer> {
    vec![
        build_main_tls_server(),
        build_plaintext_dev_server(),
        build_fresh_activation_server(),
        build_fingerprint_mismatch_server(),
    ]
}

/// Builds the primary TLS-pinned server signed in as Owner with active voice rooms.
fn build_main_tls_server() -> MockServer {
    let base_ts: i64 = 1_796_800_000_000;
    let alice = SnowflakeId(10_001);
    let bob = SnowflakeId(10_002);
    let carol = SnowflakeId(10_003);
    let dave = SnowflakeId(10_004);
    let eve = SnowflakeId(10_005);
    let frank = SnowflakeId(10_006);
    let grace = SnowflakeId(10_007);
    let mallory = SnowflakeId(10_008);

    let g_voice = SnowflakeId(20_001);
    let g_info = SnowflakeId(20_002);
    let g_staff = SnowflakeId(20_003);

    let ch_main_hall = SnowflakeId(30_001);
    let ch_squad = SnowflakeId(30_002);
    let ch_temp = SnowflakeId(30_003);
    let ch_announce = SnowflakeId(30_004);
    let ch_text = SnowflakeId(30_005);
    let ch_ops = SnowflakeId(30_006);
    let ch_audit = SnowflakeId(30_007);

    let users = vec![
        UserDetail {
            id: alice,
            username: "alice".into(),
            nickname: "Alice".into(),
            avatar: None,
            avatar_hash: None,
            auth_source: AuthSource::Local,
            roles: vec!["owner".into()],
            banned: false,
            last_login_at: Some(base_ts + 50_000),
            created_at: base_ts,
        },
        UserDetail {
            id: bob,
            username: "bob".into(),
            nickname: "Bob".into(),
            avatar: None,
            avatar_hash: None,
            auth_source: AuthSource::Local,
            roles: vec!["admin".into()],
            banned: false,
            last_login_at: Some(base_ts + 45_000),
            created_at: base_ts + 1_000,
        },
        UserDetail {
            id: carol,
            username: "carol".into(),
            nickname: "Carol".into(),
            avatar: None,
            avatar_hash: None,
            auth_source: AuthSource::ZephyrPass,
            roles: vec!["moderator".into(), "member".into()],
            banned: false,
            last_login_at: Some(base_ts + 40_000),
            created_at: base_ts + 2_000,
        },
        UserDetail {
            id: dave,
            username: "dave".into(),
            nickname: "Dave".into(),
            avatar: None,
            avatar_hash: None,
            auth_source: AuthSource::Local,
            roles: vec!["member".into()],
            banned: false,
            last_login_at: Some(base_ts + 35_000),
            created_at: base_ts + 3_000,
        },
        UserDetail {
            id: eve,
            username: "eve".into(),
            nickname: "Eve".into(),
            avatar: None,
            avatar_hash: None,
            auth_source: AuthSource::Local,
            roles: vec!["member".into()],
            banned: false,
            last_login_at: Some(base_ts + 30_000),
            created_at: base_ts + 4_000,
        },
        UserDetail {
            id: frank,
            username: "frank".into(),
            nickname: "Frank".into(),
            avatar: None,
            avatar_hash: None,
            auth_source: AuthSource::Local,
            roles: vec!["member".into()],
            banned: false,
            last_login_at: Some(base_ts + 10_000),
            created_at: base_ts + 5_000,
        },
        UserDetail {
            id: grace,
            username: "grace".into(),
            nickname: "Grace".into(),
            avatar: None,
            avatar_hash: None,
            auth_source: AuthSource::Local,
            roles: vec!["moderator".into()],
            banned: false,
            last_login_at: Some(base_ts + 20_000),
            created_at: base_ts + 6_000,
        },
        UserDetail {
            id: mallory,
            username: "mallory".into(),
            nickname: "Mallory".into(),
            avatar: None,
            avatar_hash: None,
            auth_source: AuthSource::Local,
            roles: vec!["member".into()],
            banned: true,
            last_login_at: Some(base_ts + 5_000),
            created_at: base_ts + 7_000,
        },
    ];

    let mut presences = BTreeMap::new();
    presences.insert(
        alice,
        UserPresence {
            status: PresenceStatus::Online,
            activity: Some(UserActivity::new(
                ActivityKind::Playing,
                "Counter-Strike 2",
                ActivityPrivacy::Public,
            )),
        },
    );
    presences.insert(
        bob,
        UserPresence {
            status: PresenceStatus::Online,
            activity: Some(UserActivity::new(
                ActivityKind::Playing,
                "Elden Ring",
                ActivityPrivacy::Public,
            )),
        },
    );
    presences.insert(
        carol,
        UserPresence {
            status: PresenceStatus::Online,
            activity: Some(UserActivity::new(
                ActivityKind::Listening,
                "Late Night Lo-Fi",
                ActivityPrivacy::Public,
            )),
        },
    );
    presences.insert(
        dave,
        UserPresence {
            status: PresenceStatus::Dnd,
            activity: None,
        },
    );
    presences.insert(
        eve,
        UserPresence {
            status: PresenceStatus::Afk,
            activity: Some(UserActivity::new(
                ActivityKind::Listening,
                "Synthwave Radio",
                ActivityPrivacy::Public,
            )),
        },
    );
    presences.insert(
        frank,
        UserPresence {
            status: PresenceStatus::Offline,
            activity: None,
        },
    );
    presences.insert(
        grace,
        UserPresence {
            status: PresenceStatus::Online,
            activity: None,
        },
    );
    presences.insert(
        mallory,
        UserPresence {
            status: PresenceStatus::Offline,
            activity: None,
        },
    );

    let roles = vec![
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
            rank: 1_000,
            builtin: true,
            immutable: false,
            version: 1,
            etag: String::new(),
        },
        Role {
            key: "moderator".into(),
            display_name: "Moderator".into(),
            rank: 500,
            builtin: false,
            immutable: false,
            version: 1,
            etag: String::new(),
        },
        Role {
            key: "member".into(),
            display_name: "Member".into(),
            rank: 0,
            builtin: true,
            immutable: false,
            version: 1,
            etag: String::new(),
        },
    ];

    let bindings = vec![
        RoleBinding {
            id: SnowflakeId(40_001),
            user_id: alice,
            role_key: "owner".into(),
            scope: ScopeRef::server(),
            created_at: base_ts,
        },
        RoleBinding {
            id: SnowflakeId(40_002),
            user_id: bob,
            role_key: "admin".into(),
            scope: ScopeRef::server(),
            created_at: base_ts + 1_000,
        },
        RoleBinding {
            id: SnowflakeId(40_003),
            user_id: carol,
            role_key: "moderator".into(),
            scope: ScopeRef::server(),
            created_at: base_ts + 2_000,
        },
        RoleBinding {
            id: SnowflakeId(40_004),
            user_id: dave,
            role_key: "member".into(),
            scope: ScopeRef::server(),
            created_at: base_ts + 3_000,
        },
        RoleBinding {
            id: SnowflakeId(40_005),
            user_id: eve,
            role_key: "member".into(),
            scope: ScopeRef::server(),
            created_at: base_ts + 4_000,
        },
        RoleBinding {
            id: SnowflakeId(40_006),
            user_id: grace,
            role_key: "moderator".into(),
            scope: ScopeRef::group(g_staff),
            created_at: base_ts + 6_000,
        },
    ];

    let mut configs = BTreeMap::new();
    configs.insert(ScopeRef::server(), (1, default_server_permission_config()));
    let mut staff_local = BTreeMap::new();
    staff_local.insert("owner".into(), BTreeSet::from([Permission::Wildcard]));
    staff_local.insert(
        "admin".into(),
        Permission::allowed_at_scope(ScopeType::Group)
            .into_iter()
            .collect(),
    );
    staff_local.insert(
        "moderator".into(),
        BTreeSet::from([Permission::ChannelManage, Permission::MemberMute]),
    );
    configs.insert(ScopeRef::group(g_staff), (2, staff_local));

    let groups = vec![
        ChannelGroup {
            id: g_voice,
            name: "Voice Lounge".into(),
            position: 0,
            visibility: Visibility::Public,
            version: 1,
            etag: String::new(),
        },
        ChannelGroup {
            id: g_info,
            name: "Information".into(),
            position: 1,
            visibility: Visibility::Public,
            version: 1,
            etag: String::new(),
        },
        ChannelGroup {
            id: g_staff,
            name: "Staff Only".into(),
            position: 2,
            visibility: Visibility::Private,
            version: 1,
            etag: String::new(),
        },
    ];

    let channels = vec![
        Channel {
            id: ch_main_hall,
            group_id: Some(g_voice),
            name: "Main Hall".into(),
            mode: ChannelMode::Voice,
            temporary: false,
            visibility: Visibility::Public,
            capacity: 256,
            position: 0,
            pinned: true,
            version: 1,
            etag: String::new(),
        },
        Channel {
            id: ch_squad,
            group_id: Some(g_voice),
            name: "Squad Alpha".into(),
            mode: ChannelMode::Voice,
            temporary: false,
            visibility: Visibility::Public,
            capacity: 5,
            position: 1,
            pinned: false,
            version: 1,
            etag: String::new(),
        },
        Channel {
            id: ch_temp,
            group_id: Some(g_voice),
            name: "Temp Party".into(),
            mode: ChannelMode::Voice,
            temporary: true,
            visibility: Visibility::Public,
            capacity: 8,
            position: 2,
            pinned: false,
            version: 1,
            etag: String::new(),
        },
        Channel {
            id: ch_announce,
            group_id: Some(g_info),
            name: "Announcements".into(),
            mode: ChannelMode::Announcement,
            temporary: false,
            visibility: Visibility::Public,
            capacity: 256,
            position: 0,
            pinned: true,
            version: 1,
            etag: String::new(),
        },
        Channel {
            id: ch_text,
            group_id: Some(g_info),
            name: "General".into(),
            mode: ChannelMode::Text,
            temporary: false,
            visibility: Visibility::Public,
            capacity: 256,
            position: 1,
            pinned: false,
            version: 1,
            etag: String::new(),
        },
        Channel {
            id: ch_ops,
            group_id: Some(g_staff),
            name: "Ops Briefing".into(),
            mode: ChannelMode::Voice,
            temporary: false,
            visibility: Visibility::Private,
            capacity: 16,
            position: 0,
            pinned: false,
            version: 1,
            etag: String::new(),
        },
        Channel {
            id: ch_audit,
            group_id: Some(g_staff),
            name: "Audit Notes".into(),
            mode: ChannelMode::Text,
            temporary: false,
            visibility: Visibility::Private,
            capacity: 256,
            position: 1,
            pinned: false,
            version: 1,
            etag: String::new(),
        },
    ];

    let mut group_access = BTreeMap::new();
    group_access.insert(
        g_staff,
        vec![
            AccessEntry {
                id: SnowflakeId(50_001),
                principal: AccessPrincipal::Role("admin".into()),
                created_at: base_ts,
            },
            AccessEntry {
                id: SnowflakeId(50_002),
                principal: AccessPrincipal::Role("moderator".into()),
                created_at: base_ts + 500,
            },
        ],
    );

    let mut channel_access = BTreeMap::new();
    channel_access.insert(
        ch_ops,
        vec![
            AccessEntry {
                id: SnowflakeId(51_001),
                principal: AccessPrincipal::Role("admin".into()),
                created_at: base_ts,
            },
            AccessEntry {
                id: SnowflakeId(51_002),
                principal: AccessPrincipal::User(grace),
                created_at: base_ts + 500,
            },
        ],
    );

    let voice_memberships = vec![
        VoiceMembership {
            user_id: alice,
            channel_id: ch_main_hall,
            joined_at: base_ts + 60_000,
            muted: false,
            deafened: false,
        },
        VoiceMembership {
            user_id: bob,
            channel_id: ch_main_hall,
            joined_at: base_ts + 61_000,
            muted: false,
            deafened: false,
        },
        VoiceMembership {
            user_id: carol,
            channel_id: ch_main_hall,
            joined_at: base_ts + 62_000,
            muted: true,
            deafened: false,
        },
        VoiceMembership {
            user_id: eve,
            channel_id: ch_squad,
            joined_at: base_ts + 63_000,
            muted: true,
            deafened: true,
        },
        VoiceMembership {
            user_id: grace,
            channel_id: ch_ops,
            joined_at: base_ts + 64_000,
            muted: false,
            deafened: false,
        },
    ];

    let invites = vec![
        Invite {
            id: SnowflakeId(60_001),
            role_key: "member".into(),
            uses_left: 5,
            expires_at: Some(base_ts + 86_400_000),
            created_at: base_ts + 10_000,
        },
        Invite {
            id: SnowflakeId(60_002),
            role_key: "moderator".into(),
            uses_left: 1,
            expires_at: Some(base_ts + 172_800_000),
            created_at: base_ts + 12_000,
        },
    ];

    let mutes = vec![
        Mute {
            id: SnowflakeId(70_001),
            scope: ScopeRef::channel(ch_main_hall),
            user_id: dave,
            kind: MuteKind::Voice,
            expires_at: Some(base_ts + 3_600_000),
            reason: "Hot mic noise".into(),
            created_at: base_ts + 30_000,
            version: 1,
            etag: String::new(),
        },
        Mute {
            id: SnowflakeId(70_002),
            scope: ScopeRef::server(),
            user_id: frank,
            kind: MuteKind::DesktopAudio,
            expires_at: None,
            reason: "Echo feedback".into(),
            created_at: base_ts + 32_000,
            version: 1,
            etag: String::new(),
        },
    ];

    MockServer {
        profile: ServerProfile {
            id: "zephyr-main".into(),
            canonical_server_id: Some("default".into()),
            display_name: "Zephyr HQ".into(),
            icon: None,
            icon_hash: None,
            card: ServerCard {
                tls: true,
                host: "voice.zephyrvox.local".into(),
                port: 8745,
                base_path: String::new(),
                fingerprint: Some(MAIN_FP.into()),
                server_id: None,
                invite: None,
            },
            connection: ServerConnectionState::Ready,
            auth_status: AuthStatus {
                mode: AuthMode::Hybrid,
                registration_mode: RegistrationMode::InviteOnly,
                activation_required: false,
                zephyrpass: Some(ZephyrPassMetadata {
                    issuer: MOCK_ZEPHYRPASS_ISSUER.into(),
                    audience: "mock-zephyr-hq".into(),
                    require_server_fp: true,
                    verified_client: true,
                }),
            },
            metadata: ServerMetadata {
                protocol_version: 2,
                gateway_version: "0.0.1".into(),
                topology: Topology::Community,
                default_server_id: Some("default".into()),
                media_base_url: DEFAULT_MEDIA_BASE_URL.into(),
                features: vec![
                    "voice".into(),
                    "temporary_channels".into(),
                    "zephyrpass".into(),
                ],
            },
        },
        server_version: "0.0.1".into(),
        server_entity_version: 1,
        server_etag: "\"server:default:1\"".into(),
        next_id: 90_000,
        current_user_id: Some(alice),
        persona: MockPersona::Owner,
        users,
        presences,
        roles,
        bindings,
        configs,
        groups,
        channels,
        group_access,
        channel_access,
        voice_memberships,
        voice_authority: Some(VoiceAuthority {
            channel_id: ch_main_hall,
            control_connection_id: LOCAL_WS_ID.into(),
            voice_session_id: "99887766554433221100ffeeddccbbaa".into(),
            generation: 1,
            encrypted: true,
            device_id: "mock-local-device".into(),
            detached: false,
        }),
        voice_stage: VoiceConnectionStage::Connected,
        voice_stats: VoiceStats {
            packets_received: 500,
            packets_dropped: 2,
            packet_loss_percent: 0.4,
            bitrate_bps: 64_200,
            jitter_ms: 3,
            downlink_packet_loss_percent: 0.2,
            downlink_bitrate_bps: 192_400,
            downlink_jitter_ms: 4,
            latency_ms: 21,
            congestion_level: CongestionLevel::Normal,
        },
        speaking_users: BTreeSet::from([bob]),
        desktop_audio_users: BTreeSet::from([carol]),
        invites,
        mutes,
        metrics: default_metrics(false),
        speaking_pulse_enabled: true,
        remote_desktop_audio_enabled: true,
        overload_enabled: false,
        next_write_412_armed: false,
        tick_counter: 0,
        debug_revoked_channels: BTreeSet::new(),
    }
}

/// Builds a plaintext development server (`tls_mode = "off"`) signed in as Admin.
fn build_plaintext_dev_server() -> MockServer {
    let mut server = build_main_tls_server();
    server.profile.id = "local-dev".into();
    server.profile.display_name = "Local Dev".into();
    server.profile.card = ServerCard {
        tls: false,
        host: "127.0.0.1".into(),
        port: 8745,
        base_path: String::new(),
        fingerprint: None,
        server_id: None,
        invite: None,
    };
    server.profile.auth_status.mode = AuthMode::LocalOnly;
    server.profile.auth_status.registration_mode = RegistrationMode::Open;
    server.profile.auth_status.zephyrpass = None;
    server.current_user_id = Some(SnowflakeId(10_002));
    server.persona = MockPersona::Admin;
    server.voice_authority = None;
    server.voice_stage = VoiceConnectionStage::Disconnected;
    server.speaking_users.clear();
    server.desktop_audio_users.clear();
    server
}

/// Builds an uninitialized server awaiting first-owner activation.
fn build_fresh_activation_server() -> MockServer {
    let mut server = build_main_tls_server();
    server.profile.id = "fresh-node".into();
    server.profile.display_name = "Fresh Node".into();
    server.profile.card = ServerCard {
        tls: true,
        host: "new.zephyrvox.local".into(),
        port: 8745,
        base_path: String::new(),
        fingerprint: Some(FRESH_FP.into()),
        server_id: None,
        invite: None,
    };
    server.profile.connection = ServerConnectionState::ActivationRequired;
    server.profile.auth_status = AuthStatus {
        mode: AuthMode::Hybrid,
        registration_mode: RegistrationMode::InviteOnly,
        activation_required: true,
        zephyrpass: Some(ZephyrPassMetadata {
            issuer: MOCK_ZEPHYRPASS_ISSUER.into(),
            audience: "mock-fresh-node".into(),
            require_server_fp: true,
            verified_client: false,
        }),
    };
    server.current_user_id = None;
    server.users.clear();
    server.presences.clear();
    server.bindings.clear();
    server.voice_memberships.clear();
    server.voice_authority = None;
    server.voice_stage = VoiceConnectionStage::Disconnected;
    server.invites.clear();
    server.mutes.clear();
    server.groups.clear();
    server.channels.retain(|ch| ch.name == "Announcements");
    if let Some(announce) = server.channels.first_mut() {
        announce.group_id = None;
    }
    server
}

/// Builds a server demonstrating the hard-blocking SPKI fingerprint mismatch screen.
fn build_fingerprint_mismatch_server() -> MockServer {
    let mut server = build_main_tls_server();
    server.profile.id = "untrusted-node".into();
    server.profile.display_name = "Edge Relay".into();
    server.profile.card = ServerCard {
        tls: true,
        host: "edge.zephyrvox.local".into(),
        port: 8745,
        base_path: String::new(),
        fingerprint: Some(MISMATCH_EXPECTED_FP.into()),
        server_id: None,
        invite: Some("EDGE2026".into()),
    };
    server.profile.connection = ServerConnectionState::FingerprintMismatch {
        expected: MISMATCH_EXPECTED_FP.into(),
        received: MISMATCH_RECEIVED_FP.into(),
    };
    server.current_user_id = None;
    server.voice_authority = None;
    server.voice_stage = VoiceConnectionStage::Disconnected;
    server
}

/// Returns realistic baseline or overloaded runtime metrics.
pub fn default_metrics(overloaded: bool) -> ServerMetrics {
    if overloaded {
        ServerMetrics {
            http_connections: 42,
            websocket_connections: 128,
            udp_sessions: 96,
            relay_packets_per_second: 8_420.0,
            relay_drop_ratio: 0.068,
            relay_p95_latency_ms: 118,
            state_publication_latency_ms: 14,
            snapshot_latency_ms: 9,
            queue: QueueMetrics {
                items: 3_320,
                item_capacity: 4_096,
                bytes: 13_400_000,
                byte_capacity: 16_777_216,
                utilization: 0.81,
                shard_utilization: [0.85, 0.79, 0.88, 0.72, 0.83, 0.76, 0.91, 0.74],
            },
            load: LoadMetrics {
                hard_global_pps: 20_000,
                hard_session_pps: 300,
                soft_global_pps: 12_800,
                soft_session_pps: 150,
                voice_stats_interval_ms: 20_000,
                overloaded: true,
                recovery_ticks: 0,
            },
        }
    } else {
        ServerMetrics {
            http_connections: 14,
            websocket_connections: 36,
            udp_sessions: 12,
            relay_packets_per_second: 1_140.0,
            relay_drop_ratio: 0.002,
            relay_p95_latency_ms: 8,
            state_publication_latency_ms: 2,
            snapshot_latency_ms: 3,
            queue: QueueMetrics {
                items: 112,
                item_capacity: 4_096,
                bytes: 286_720,
                byte_capacity: 16_777_216,
                utilization: 0.03,
                shard_utilization: [0.04, 0.02, 0.05, 0.03, 0.02, 0.04, 0.03, 0.01],
            },
            load: LoadMetrics {
                hard_global_pps: 20_000,
                hard_session_pps: 300,
                soft_global_pps: 20_000,
                soft_session_pps: 300,
                voice_stats_interval_ms: 5_000,
                overloaded: false,
                recovery_ticks: 30,
            },
        }
    }
}
