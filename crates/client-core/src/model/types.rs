//! Pure domain types mirroring the ZephyrVox CommunityServer client contract.

use crate::model::{ServerCard, SnowflakeId};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Server deployment topology advertised by `GET /api/v2/metadata`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Topology {
    /// Single-tenant CommunityServer installation.
    #[default]
    Community,
    /// Multi-tenant Enterprise deployment hosting multiple logical servers.
    Enterprise,
}

/// Authentication method policy advertised by `GET /api/v2/metadata`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AuthMode {
    /// Only local username/password authentication is enabled.
    LocalOnly,
    /// Both ZephyrPass federated login and local username/password login are enabled.
    #[default]
    Hybrid,
    /// Only ZephyrPass federated login is enabled; local credentials are disabled.
    ZephyrPassOnly,
}

impl AuthMode {
    /// Returns `true` when local username/password sign-in is enabled.
    pub const fn allows_local(self) -> bool {
        matches!(self, Self::LocalOnly | Self::Hybrid)
    }

    /// Returns `true` when ZephyrPass federated sign-in is enabled.
    pub const fn allows_zephyrpass(self) -> bool {
        matches!(self, Self::Hybrid | Self::ZephyrPassOnly)
    }
}

/// Account identity provenance on a server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AuthSource {
    /// Server-local username/password account.
    #[default]
    Local,
    /// Federated ZephyrPass account synced from an external issuer.
    ZephyrPass,
}

/// Official ZephyrPass identity provider issuer URL used by global desktop sign-in controls.
pub const DEFAULT_ZEPHYRPASS_ISSUER: &str = "https://pass.zephyrvox.top";

/// ZephyrPass federation metadata advertised by `GET /api/v2/metadata`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZephyrPassMetadata {
    /// Canonical ZephyrPass issuer URL (e.g. `"https://pass.zephyrvox.top"`).
    pub issuer: String,
    /// Expected ticket audience (`installation_id` or official service ID).
    pub audience: String,
    /// Whether the server requires `server_fp` binding in minted tickets.
    pub require_server_fp: bool,
    /// Whether this server is a verified client registered with the ZephyrPass issuer.
    pub verified_client: bool,
}

/// Authenticated user profile fetched from ZephyrPass (`GET /api/v1/me`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZephyrPassProfile {
    /// ZephyrPass user ID (`sub`).
    pub user_id: String,
    /// Unique username.
    pub username: String,
    /// Display nickname.
    pub nickname: String,
    /// Optional absolute public avatar URL.
    pub avatar_url: Option<String>,
    /// Optional email address when `email` scope was granted.
    pub email: Option<String>,
}

/// Summary of an active desktop ZephyrPass OAuth session for one issuer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZephyrPassSessionSummary {
    /// Canonical normalized issuer URL.
    pub issuer: String,
    /// Cached ZephyrPass user profile.
    pub profile: ZephyrPassProfile,
    /// Granted OAuth scopes.
    pub scopes: Vec<String>,
    /// Whether the active session holds the `services` scope required for ticket minting.
    pub has_services_scope: bool,
    /// Whether the active session holds the `sync` scope required for cloud settings/server sync.
    #[serde(default)]
    pub has_sync_scope: bool,
}

/// Registration policy advertised by `GET /api/v2/metadata`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RegistrationMode {
    /// Any user can register without an invite code.
    Open,
    /// A valid 8-character invite code is required to register.
    InviteOnly,
    /// New account registration is disabled on this server.
    Disabled,
}

/// Public installation bootstrap status returned before authentication.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthStatus {
    /// Enabled authentication method policy.
    pub mode: AuthMode,
    /// Active registration mode on the server.
    pub registration_mode: RegistrationMode,
    /// Whether the server still requires one-shot first-owner activation.
    pub activation_required: bool,
    /// ZephyrPass federation parameters when `mode` permits ZephyrPass.
    pub zephyrpass: Option<ZephyrPassMetadata>,
}

/// Public server capability metadata returned by `GET /api/v2/metadata`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerMetadata {
    /// Unified HTTP/WS/UDP protocol version (expected to be `2`).
    pub protocol_version: u32,
    /// Gateway software build version (`gateway.version`).
    pub gateway_version: String,
    /// Deployment topology (`community` or `enterprise`).
    pub topology: Topology,
    /// Default server ID advertised by single-tenant CommunityServer gateways.
    pub default_server_id: Option<String>,
    /// Public URL base path or external CDN origin serving media objects (e.g. `"/api/v2/media"`).
    pub media_base_url: String,
    /// Enabled feature names (e.g. `voice`, `temporary_channels`, `zephyrpass`).
    pub features: Vec<String>,
}

/// High-level connection lifecycle state for a saved community server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerConnectionState {
    /// Connected and live-synced with full state snapshot.
    Ready,
    /// Performing initial snapshot sync or cursor replay.
    Syncing,
    /// WebSocket disconnected and attempting reconnect.
    Reconnecting,
    /// Server could not be reached or closed permanently; awaits manual retry or network recovery.
    Offline {
        /// Diagnostic detail from the last failed probe or terminal close.
        reason: String,
    },
    /// TLS SPKI fingerprint mismatch detected; connection blocked.
    FingerprintMismatch {
        /// Pinned 64-char hex SPKI fingerprint stored locally.
        expected: String,
        /// Presented 64-char hex SPKI fingerprint from the server.
        received: String,
    },
    /// Server protocol version is incompatible with client Protocol v2.
    ProtocolMismatch {
        /// Version reported by the server.
        server_version: u32,
    },
    /// Server requires first-owner activation before normal login.
    ActivationRequired,
    /// Connected to metadata/status, awaiting user login or registration.
    Unauthenticated,
    /// Session was terminated by the server via `auth.revoked` / close `4002`.
    Revoked(AuthRevokedReason),
}

/// Terminal authentication revocation reasons pushed by the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthRevokedReason {
    /// Explicit logout on this device.
    LoggedOut,
    /// Refresh token reuse detected; session revoked.
    RefreshReused,
    /// Account password changed by self.
    PasswordChanged,
    /// Account password reset by an administrator.
    PasswordReset,
    /// Account banned by an administrator.
    Banned,
    /// Account deleted by an administrator.
    AccountDeleted,
    /// Federated ZephyrPass account is disabled or unavailable upstream.
    RemoteAccountUnavailable,
    /// Authentication method used by this session was disabled by server policy.
    MethodDisabled,
    /// Access token or session is no longer valid.
    Unauthorized,
    /// Generic credential revocation.
    AuthRevoked,
}

/// Client-local saved server profile entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerProfile {
    /// Stable local identifier for this server entry.
    pub id: String,
    /// Authoritative Protocol v2 tenant `server_id` when known.
    pub canonical_server_id: Option<String>,
    /// Short display name for the server rail and header.
    pub display_name: String,
    /// Optional server icon media reference (bare object name or absolute URL).
    pub icon: Option<String>,
    /// Optional SHA-256 hex digest of the server icon image.
    pub icon_hash: Option<String>,
    /// ServerCard connection parameters and optional pinned fingerprint.
    pub card: ServerCard,
    /// Current connection/onboarding phase.
    pub connection: ServerConnectionState,
    /// Public bootstrap, auth mode, and registration status.
    pub auth_status: AuthStatus,
    /// Public discovery metadata.
    pub metadata: ServerMetadata,
}

/// Global server-wide user presence status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PresenceStatus {
    /// Active online user.
    #[default]
    Online,
    /// Do not disturb.
    Dnd,
    /// Away from keyboard.
    Afk,
    /// Appears offline to other users while staying connected.
    Invisible,
    /// No active WebSocket control connections.
    Offline,
}

/// Privacy level of a user's optional presence activity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ActivityPrivacy {
    /// Visible to all users on the server.
    #[default]
    Public,
    /// Visible only to the user themselves.
    Private,
}

/// Canonical client-detected presence activity category (`playing` or `listening`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityKind {
    /// Playing an identified desktop game.
    Playing,
    /// Listening to music via an eligible desktop audio player.
    Listening,
}

impl ActivityKind {
    /// Returns the lowercase wire label used in [`UserActivity::activity_type`].
    pub const fn as_wire_str(self) -> &'static str {
        match self {
            Self::Playing => "playing",
            Self::Listening => "listening",
        }
    }
}

/// Optional user activity attached to server-global presence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserActivity {
    /// Activity category (up to 64 bytes).
    pub activity_type: String,
    /// Activity label (up to 256 bytes).
    pub name: String,
    /// Visibility preference.
    pub privacy: ActivityPrivacy,
}

impl UserActivity {
    /// Constructs a [`UserActivity`] from a canonical [`ActivityKind`], label, and visibility.
    pub fn new(kind: ActivityKind, name: impl Into<String>, privacy: ActivityPrivacy) -> Self {
        Self {
            activity_type: kind.as_wire_str().to_owned(),
            name: name.into(),
            privacy,
        }
    }
}

/// Combined presence status and optional activity.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct UserPresence {
    /// Current presence status.
    pub status: PresenceStatus,
    /// Optional user activity.
    pub activity: Option<UserActivity>,
}

/// Public user projection included in `state.snapshot` and WS presence events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserSummary {
    /// User Snowflake ID.
    pub id: SnowflakeId,
    /// Unique account username.
    pub username: String,
    /// Display nickname.
    pub nickname: String,
    /// Optional avatar media reference (bare object name or absolute URL).
    pub avatar: Option<String>,
    /// Optional SHA-256 hex digest of the avatar image.
    #[serde(default)]
    pub avatar_hash: Option<String>,
    /// Server-scope role keys bound to this user (sorted, visible to all members for role tags).
    #[serde(default)]
    pub server_role_keys: Vec<String>,
    /// Privacy-projected server presence.
    pub presence: UserPresence,
}

/// Full user management record returned by `GET /api/v2/servers/:server_id/users`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserDetail {
    /// User Snowflake ID.
    pub id: SnowflakeId,
    /// Login username (`3..=32` chars).
    pub username: String,
    /// Display nickname (`<= 32` chars).
    pub nickname: String,
    /// Optional avatar media reference.
    pub avatar: Option<String>,
    /// Optional SHA-256 hex digest of the avatar image.
    #[serde(default)]
    pub avatar_hash: Option<String>,
    /// Account identity provenance (`local` vs `zephyrpass`).
    #[serde(default)]
    pub auth_source: AuthSource,
    /// Server-scope role keys assigned to this user.
    pub roles: Vec<String>,
    /// Whether the account is banned.
    pub banned: bool,
    /// Last login Unix timestamp in milliseconds, if any.
    pub last_login_at: Option<i64>,
    /// Account creation Unix timestamp in milliseconds.
    pub created_at: i64,
}

/// RBAC permission keys defined by `CommunityServer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Permission {
    /// Owner wildcard grant (`*`).
    Wildcard,
    /// `server.manage` (server scope only).
    ServerManage,
    /// `server.metrics` (server scope only).
    ServerMetrics,
    /// `role.manage` (server scope only).
    RoleManage,
    /// `user.read` (server scope only).
    UserRead,
    /// `user.update` (server scope only).
    UserUpdate,
    /// `user.delete` (server scope only).
    UserDelete,
    /// `invite.manage` (server scope only).
    InviteManage,
    /// `group.create` (server scope only).
    GroupCreate,
    /// `group.manage` (server / group scope).
    GroupManage,
    /// `channel.create` (server / group scope).
    ChannelCreate,
    /// `channel.create_temporary` (server / group scope).
    ChannelCreateTemporary,
    /// `channel.manage` (server / group / channel scope).
    ChannelManage,
    /// `channel.invite` (server / group / channel scope).
    ChannelInvite,
    /// `channel.announce` (server / group / channel scope).
    ChannelAnnounce,
    /// `member.mute` (server / group / channel scope).
    MemberMute,
    /// `member.kick` (server / group / channel scope).
    MemberKick,
}

impl Permission {
    /// Returns the exact wire identifier used by `CommunityServer`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Wildcard => "*",
            Self::ServerManage => "server.manage",
            Self::ServerMetrics => "server.metrics",
            Self::RoleManage => "role.manage",
            Self::UserRead => "user.read",
            Self::UserUpdate => "user.update",
            Self::UserDelete => "user.delete",
            Self::InviteManage => "invite.manage",
            Self::GroupCreate => "group.create",
            Self::GroupManage => "group.manage",
            Self::ChannelCreate => "channel.create",
            Self::ChannelCreateTemporary => "channel.create_temporary",
            Self::ChannelManage => "channel.manage",
            Self::ChannelInvite => "channel.invite",
            Self::ChannelAnnounce => "channel.announce",
            Self::MemberMute => "member.mute",
            Self::MemberKick => "member.kick",
        }
    }

    /// Returns all named permissions (excluding owner wildcard `*`) allowed at `scope`.
    pub fn allowed_at_scope(scope: ScopeType) -> Vec<Self> {
        match scope {
            ScopeType::Server => vec![
                Self::ServerManage,
                Self::ServerMetrics,
                Self::RoleManage,
                Self::UserRead,
                Self::UserUpdate,
                Self::UserDelete,
                Self::InviteManage,
                Self::GroupCreate,
                Self::GroupManage,
                Self::ChannelCreate,
                Self::ChannelCreateTemporary,
                Self::ChannelManage,
                Self::ChannelInvite,
                Self::ChannelAnnounce,
                Self::MemberMute,
                Self::MemberKick,
            ],
            ScopeType::Group => vec![
                Self::GroupManage,
                Self::ChannelCreate,
                Self::ChannelCreateTemporary,
                Self::ChannelManage,
                Self::ChannelInvite,
                Self::ChannelAnnounce,
                Self::MemberMute,
                Self::MemberKick,
            ],
            ScopeType::Channel => vec![
                Self::ChannelManage,
                Self::ChannelInvite,
                Self::ChannelAnnounce,
                Self::MemberMute,
                Self::MemberKick,
            ],
        }
    }
}

/// Server-scoped role definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Role {
    /// Immutable role key (`owner`, `admin`, `member`, or custom).
    pub key: String,
    /// Editable display name (`1..=64` chars).
    pub display_name: String,
    /// Priority rank (`0..=1_000_000`; `owner` is fixed at `1_000_000`).
    pub rank: i64,
    /// Whether the role is seeded as a built-in role.
    pub builtin: bool,
    /// Whether rank and grants are immutable (`owner` only).
    pub immutable: bool,
    /// Optimistic concurrency version.
    pub version: u64,
    /// Opaque server strong ETag for `If-Match` updates (falls back to synthetic value in mocks).
    #[serde(default)]
    pub etag: String,
}

impl Role {
    /// Returns the strong ETag supplied by the server, or a deterministic fallback for mock fixtures.
    pub fn etag(&self) -> String {
        if self.etag.is_empty() {
            format!("\"role:{}:{}\"", self.key, self.version)
        } else {
            self.etag.clone()
        }
    }
}

/// Hierarchical RBAC and moderation scope category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ScopeType {
    /// Root server scope.
    Server,
    /// Channel group scope.
    Group,
    /// Individual channel scope.
    Channel,
}

/// Fully qualified scope reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ScopeRef {
    /// Scope level.
    pub scope_type: ScopeType,
    /// Target group or channel Snowflake ID (`None` for [`ScopeType::Server`]).
    pub id: Option<SnowflakeId>,
}

impl ScopeRef {
    /// Returns the server root scope reference.
    pub const fn server() -> Self {
        Self {
            scope_type: ScopeType::Server,
            id: None,
        }
    }

    /// Returns a group scope reference.
    pub const fn group(id: SnowflakeId) -> Self {
        Self {
            scope_type: ScopeType::Group,
            id: Some(id),
        }
    }

    /// Returns a channel scope reference.
    pub const fn channel(id: SnowflakeId) -> Self {
        Self {
            scope_type: ScopeType::Channel,
            id: Some(id),
        }
    }
}

/// Assignment of a server role to a user at a specific scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleBinding {
    /// Binding Snowflake ID.
    pub id: SnowflakeId,
    /// Target user Snowflake ID.
    pub user_id: SnowflakeId,
    /// Assigned role key.
    pub role_key: String,
    /// Binding scope.
    pub scope: ScopeRef,
    /// Creation timestamp in Unix milliseconds.
    pub created_at: i64,
}

/// Effective and optional local permission configuration for a scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionConfigView {
    /// Target scope queried.
    pub scope: ScopeRef,
    /// Local snapshot mapping `role_key -> permissions`, or `None` when inheriting.
    pub local: Option<BTreeMap<String, BTreeSet<Permission>>>,
    /// Local snapshot version, or `None` when inheriting.
    pub local_version: Option<u64>,
    /// Ancestor or target scope supplying the effective config.
    pub source: ScopeRef,
    /// Version of the source config.
    pub source_version: u64,
    /// Resolved effective grants for this scope.
    pub effective: BTreeMap<String, BTreeSet<Permission>>,
    /// Strong ETag returned by the server for `If-Match`.
    pub etag: String,
}

/// Resource visibility setting for groups and channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Visibility {
    /// Visible to every authenticated member.
    Public,
    /// Restricted to owner and matching ACL principals.
    Private,
}

/// Channel group container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelGroup {
    /// Group Snowflake ID.
    pub id: SnowflakeId,
    /// Group name (`1..=64` chars).
    pub name: String,
    /// Sort position (`i32` range).
    pub position: i32,
    /// Visibility policy.
    pub visibility: Visibility,
    /// Optimistic concurrency version.
    pub version: u64,
    /// Opaque server strong ETag for `If-Match` updates (falls back to synthetic value in mocks).
    #[serde(default)]
    pub etag: String,
}

impl ChannelGroup {
    /// Returns the strong ETag supplied by the server, or a deterministic fallback for mock fixtures.
    pub fn etag(&self) -> String {
        if self.etag.is_empty() {
            format!("\"group:{}:{}\"", self.id, self.version)
        } else {
            self.etag.clone()
        }
    }
}

/// Channel mode supported by `CommunityServer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChannelMode {
    /// Voice channel supporting UDP media and active memberships.
    Voice,
    /// Text channel (messaging not yet implemented on server v1).
    Text,
    /// Announcement channel (messaging not yet implemented on server v1).
    Announcement,
}

/// Channel entity within a community server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Channel {
    /// Channel Snowflake ID.
    pub id: SnowflakeId,
    /// Optional parent group ID (`None` means ungrouped).
    pub group_id: Option<SnowflakeId>,
    /// Channel name (`1..=64` chars).
    pub name: String,
    /// Immutable channel mode.
    pub mode: ChannelMode,
    /// Immutable temporary flag (only valid when `mode == ChannelMode::Voice`).
    pub temporary: bool,
    /// Visibility policy.
    pub visibility: Visibility,
    /// Maximum voice occupancy (`1..=256`).
    pub capacity: u16,
    /// Sort position (`i32` range).
    pub position: i32,
    /// Whether the channel is pinned.
    pub pinned: bool,
    /// Optimistic concurrency version.
    pub version: u64,
    /// Opaque server strong ETag for `If-Match` updates (falls back to synthetic value in mocks).
    #[serde(default)]
    pub etag: String,
}

impl Channel {
    /// Returns the strong ETag supplied by the server, or a deterministic fallback for mock fixtures.
    pub fn etag(&self) -> String {
        if self.etag.is_empty() {
            format!("\"channel:{}:{}\"", self.id, self.version)
        } else {
            self.etag.clone()
        }
    }
}

/// Principal targeted by a private group or channel ACL allowlist entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AccessPrincipal {
    /// Individual user principal.
    User(SnowflakeId),
    /// Server role key principal.
    Role(String),
}

/// Private group or channel ACL entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessEntry {
    /// Access entry Snowflake ID.
    pub id: SnowflakeId,
    /// Allowed principal.
    pub principal: AccessPrincipal,
    /// Creation timestamp in Unix milliseconds.
    pub created_at: i64,
}

/// Active membership of a user inside a voice channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceMembership {
    /// Member Snowflake ID.
    pub user_id: SnowflakeId,
    /// Voice channel Snowflake ID.
    pub channel_id: SnowflakeId,
    /// Join timestamp in Unix milliseconds.
    pub joined_at: i64,
    /// Public effective microphone muted state (voluntary self-mute or active server voice mute).
    #[serde(default)]
    pub muted: bool,
    /// Voluntary speaker deafened state.
    #[serde(default)]
    pub deafened: bool,
}

/// Authoritative voice ownership tuple for the current authenticated user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceAuthority {
    /// Active voice channel ID.
    pub channel_id: SnowflakeId,
    /// 32-char lowercase hex WS control connection ID owning voice (empty while temporarily detached).
    pub control_connection_id: String,
    /// 32-char lowercase hex UDP voice session ID.
    pub voice_session_id: String,
    /// Monotonic authority generation counter.
    pub generation: u64,
    /// Whether the UDP voice session uses AES-256-GCM encryption.
    pub encrypted: bool,
    /// Stable client device identifier holding this voice authority.
    #[serde(default)]
    pub device_id: String,
    /// Whether the authority is currently in its server-side detached grace window during WS reconnect.
    #[serde(default)]
    pub detached: bool,
}

/// Client-side voice transport stage for the current device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VoiceConnectionStage {
    /// Not connected to voice on this device.
    #[default]
    Disconnected,
    /// Waiting for initial UDP `PATH_CHALLENGE` / `PATH_RESPONSE` validation.
    ValidatingPath,
    /// Voice path validated and media active.
    Connected,
}

/// Congestion indicator reported in WS `voice.stats`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CongestionLevel {
    /// Load controller operating normally.
    #[default]
    Normal,
    /// Server experiencing load pressure and applying soft throttling.
    Overloaded,
}

/// Scoped latest-only voice telemetry combining server-reported uplink `voice.stats`
/// with client-measured downlink media diagnostics.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct VoiceStats {
    /// Received uplink packets in the rolling 10-second window.
    pub packets_received: u64,
    /// Dropped uplink/relay packets in the rolling 10-second window.
    pub packets_dropped: u64,
    /// Uplink packet loss percentage (`0.0..=100.0`).
    pub packet_loss_percent: f64,
    /// Effective uplink bitrate in bits per second.
    pub bitrate_bps: u64,
    /// Smoothed uplink jitter in milliseconds.
    pub jitter_ms: i64,
    /// Client-measured downlink packet loss percentage (`0.0..=100.0`) in the rolling window.
    #[serde(default)]
    pub downlink_packet_loss_percent: f64,
    /// Client-measured aggregate downlink bitrate in bits per second.
    #[serde(default)]
    pub downlink_bitrate_bps: u64,
    /// Client-measured smoothed downlink jitter in milliseconds.
    #[serde(default)]
    pub downlink_jitter_ms: i64,
    /// Smoothed RTT in milliseconds from UDP path probes.
    pub latency_ms: i64,
    /// Current server congestion level.
    pub congestion_level: CongestionLevel,
}

/// Registration invite entry returned by `GET /api/v0/admin/invites`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invite {
    /// Invite Snowflake ID.
    pub id: SnowflakeId,
    /// Non-owner role granted on redemption.
    pub role_key: String,
    /// Remaining redemptions.
    pub uses_left: u32,
    /// Optional expiration Unix timestamp in milliseconds.
    pub expires_at: Option<i64>,
    /// Creation timestamp in Unix milliseconds.
    pub created_at: i64,
}

/// One-time response returned when creating a new invite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedInvite {
    /// Plaintext 8-character invite code (displayed once).
    pub code: String,
    /// Stored invite metadata.
    pub invite: Invite,
}

/// Stream/channel capability affected by a moderation mute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum MuteKind {
    /// Drops stream type `1` (`mic`) UDP frames.
    Voice,
    /// Drops stream type `2` (`desktop_audio`) UDP frames.
    DesktopAudio,
    /// Reserved text mute kind.
    Text,
}

/// Moderation mute record managed via `/api/v1/mutes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mute {
    /// Mute Snowflake ID.
    pub id: SnowflakeId,
    /// Enforced scope (`server`, `group`, or `channel`).
    pub scope: ScopeRef,
    /// Muted user Snowflake ID.
    pub user_id: SnowflakeId,
    /// Muted media kind.
    pub kind: MuteKind,
    /// Optional expiration timestamp in Unix ms (`None` means permanent).
    pub expires_at: Option<i64>,
    /// Optional moderator reason (`<= 256` chars).
    pub reason: String,
    /// Creation timestamp in Unix milliseconds.
    pub created_at: i64,
    /// Optimistic concurrency version.
    pub version: u64,
    /// Opaque server strong ETag for `If-Match` updates (falls back to synthetic value in mocks).
    #[serde(default)]
    pub etag: String,
}

impl Mute {
    /// Returns the strong ETag supplied by the server, or a deterministic fallback for mock fixtures.
    pub fn etag(&self) -> String {
        if self.etag.is_empty() {
            format!("\"mute:{}:{}\"", self.id, self.version)
        } else {
            self.etag.clone()
        }
    }
}

/// Sharded relay queue snapshot inside [`ServerMetrics`].
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct QueueMetrics {
    /// Total queued items across all shards.
    pub items: u64,
    /// Hard item capacity (`4096`).
    pub item_capacity: u64,
    /// Total queued bytes across all shards.
    pub bytes: u64,
    /// Hard byte capacity (`16 MiB`).
    pub byte_capacity: u64,
    /// Overall queue utilization (`0.0..=1.0`).
    pub utilization: f64,
    /// Per-shard utilization across the 8 relay shards (`0.0..=1.0`).
    pub shard_utilization: [f64; 8],
}

/// Load controller limits and state inside [`ServerMetrics`].
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct LoadMetrics {
    /// Hard global ingress cap in packets per second.
    pub hard_global_pps: u64,
    /// Hard per-session cap in packets per second.
    pub hard_session_pps: u64,
    /// Active soft global cap in packets per second.
    pub soft_global_pps: u64,
    /// Active soft per-session cap in packets per second.
    pub soft_session_pps: u64,
    /// Current `voice.stats` emission cadence in milliseconds.
    pub voice_stats_interval_ms: u64,
    /// Whether the load controller is currently overloaded.
    pub overloaded: bool,
    /// Consecutive clean 1-second ticks toward recovery.
    pub recovery_ticks: u64,
}

/// Administrative metrics snapshot returned by `GET /api/v0/admin/metrics`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ServerMetrics {
    /// Active HTTP connections.
    pub http_connections: u64,
    /// Active WebSocket control connections.
    pub websocket_connections: u64,
    /// Active UDP voice sessions.
    pub udp_sessions: u64,
    /// Latest 1-second relay packet throughput.
    pub relay_packets_per_second: f64,
    /// Latest 1-second relay drop ratio (`0.0..=1.0`).
    pub relay_drop_ratio: f64,
    /// Relay P95 worker latency in milliseconds.
    pub relay_p95_latency_ms: u64,
    /// State publication latency in milliseconds.
    pub state_publication_latency_ms: u64,
    /// Full snapshot serialization latency in milliseconds.
    pub snapshot_latency_ms: u64,
    /// Sharded relay queue utilization.
    pub queue: QueueMetrics,
    /// Elastic soft/hard load controller state.
    pub load: LoadMetrics,
}

/// Active server-enforced moderation mute applying to the authenticated current user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveMute {
    /// Mute Snowflake ID.
    pub id: SnowflakeId,
    /// Enforced scope (`server`, `group`, or `channel`).
    pub scope: ScopeRef,
    /// Muted media category (`voice`, `desktop_audio`, or `text`).
    pub kind: MuteKind,
    /// Optional moderator reason text.
    pub reason: String,
    /// Optional expiration timestamp in Unix milliseconds (`None` means permanent).
    pub expires_at: Option<i64>,
}

/// Authenticated current-user slice inside [`ServerSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfState {
    /// Current user ID.
    pub id: SnowflakeId,
    /// Current login username.
    pub username: String,
    /// Current display nickname.
    pub nickname: String,
    /// Optional avatar media reference.
    pub avatar: Option<String>,
    /// Optional SHA-256 hex digest of the avatar image.
    pub avatar_hash: Option<String>,
    /// Account identity provenance (`local` vs `zephyrpass`).
    pub auth_source: AuthSource,
    /// Server-scope role keys held by the current user.
    pub server_role_keys: Vec<String>,
    /// Effective server-scope permissions held by the current user.
    pub server_permissions: BTreeSet<Permission>,
    /// Sparse per-scope effective permission overrides (`group:<id>` / `channel:<id>`).
    pub scoped_permissions: BTreeMap<ScopeRef, BTreeSet<Permission>>,
    /// Active server-enforced moderation mutes applying to the current user.
    pub active_mutes: Vec<ActiveMute>,
    /// Current user's own presence (includes `invisible` and `private` activity).
    pub presence: UserPresence,
    /// Active voice authority across all devices for this user, if any.
    pub voice_authority: Option<VoiceAuthority>,
}

/// Full client-side synchronized state snapshot for one community server.
#[derive(Debug, Clone, PartialEq)]
pub struct ServerSnapshot {
    /// Authoritative Protocol v2 server identifier (`server.id`).
    pub server_id: String,
    /// Server display name.
    pub server_name: String,
    /// Optional server icon media reference.
    pub server_icon: Option<String>,
    /// Optional SHA-256 hex digest of the server icon image.
    pub server_icon_hash: Option<String>,
    /// Server profile optimistic concurrency version (`server.version`).
    pub server_entity_version: u64,
    /// Strong ETag for `PATCH /api/v2/servers/:server_id` (`If-Match`).
    pub server_etag: String,
    /// Gateway software build version (`gateway.version`).
    pub server_version: String,
    /// Current control WS connection ID on this desktop client.
    pub local_control_connection_id: String,
    /// Stable local client device ID used to preserve ownership identity while temporarily detached.
    pub local_device_id: String,
    /// Authenticated self slice.
    pub self_state: SelfState,
    /// All server users with privacy-projected presence.
    pub users: Vec<UserSummary>,
    /// All server role definitions.
    pub roles: Vec<Role>,
    /// Visible channel groups.
    pub groups: Vec<ChannelGroup>,
    /// Visible channels.
    pub channels: Vec<Channel>,
    /// Active voice memberships in visible channels.
    pub voice_memberships: Vec<VoiceMembership>,
    /// Latest voice diagnostics telemetry for the active session.
    pub voice_stats: VoiceStats,
    /// Client-local UDP voice path stage.
    pub voice_stage: VoiceConnectionStage,
    /// Set of user IDs currently emitting mic audio in the active voice channel.
    pub speaking_users: BTreeSet<SnowflakeId>,
    /// Set of user IDs currently emitting desktop audio in the active voice channel.
    pub desktop_audio_users: BTreeSet<SnowflakeId>,
}

/// Discrete local UI feedback sound effects routed through the runtime audio engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SoundCue {
    /// Microphone enabled / unmuted.
    MicUnmute,
    /// Microphone disabled / muted.
    MicMute,
    /// Speaker enabled / undeafened.
    SpeakerUndeafen,
    /// Speaker disabled / deafened.
    SpeakerDeafen,
    /// Entered or switched into a voice channel.
    ChannelJoin,
    /// Left the active voice channel.
    ChannelLeave,
}

impl SoundCue {
    /// Complete ordered list of all discrete UI sound cues.
    pub const ALL: [Self; 6] = [
        Self::MicUnmute,
        Self::MicMute,
        Self::SpeakerUndeafen,
        Self::SpeakerDeafen,
        Self::ChannelJoin,
        Self::ChannelLeave,
    ];

    /// Returns the dense zero-based table index corresponding to [`Self::ALL`].
    pub const fn index(self) -> usize {
        match self {
            Self::MicUnmute => 0,
            Self::MicMute => 1,
            Self::SpeakerUndeafen => 2,
            Self::SpeakerDeafen => 3,
            Self::ChannelJoin => 4,
            Self::ChannelLeave => 5,
        }
    }
}

/// Minimum dBFS represented on the Settings real-time microphone input meter and VAD threshold slider.
pub const VAD_METER_MIN_DBFS: f32 = -65.0;

/// Maximum dBFS represented on the Settings real-time microphone input meter and VAD threshold slider.
pub const VAD_METER_MAX_DBFS: f32 = -5.0;

/// Default voice activity activation threshold in dBFS (`-40.0 dB`).
pub const DEFAULT_VAD_THRESHOLD_DBFS: f32 = -40.0;

/// Lower dBFS bound mapped to `0.0` for audio-reactive speaking glow intensity (`-55.0 dB`).
pub const SPEAKING_LEVEL_MIN_DBFS: f32 = -55.0;

/// Upper dBFS bound mapped to `1.0` for audio-reactive speaking glow intensity (`-10.0 dB`).
pub const SPEAKING_LEVEL_MAX_DBFS: f32 = -10.0;

/// Maps a filtered RMS loudness value in dBFS into a perceptual speaking intensity in `0.0..=1.0`.
///
/// Uses a gentle `0.85` gamma curve across `-55.0..=-10.0 dBFS` so quiet whispers sit visibly
/// above zero, normal conversational speech lands around `0.55..=0.75`, and loud peaks reach `1.0`.
pub fn dbfs_to_speaking_level(dbfs: f32) -> f32 {
    if !dbfs.is_finite() {
        return 0.0;
    }
    let span = (SPEAKING_LEVEL_MAX_DBFS - SPEAKING_LEVEL_MIN_DBFS).max(1.0);
    let linear = ((dbfs - SPEAKING_LEVEL_MIN_DBFS) / span).clamp(0.0, 1.0);
    linear.powf(0.85)
}

/// Normalizes a persisted or UI VAD activation threshold into dBFS (`-65.0..=-5.0`).
///
/// Legacy `settings.json` files stored a non-negative `0.0..=100.0` sensitivity percentage
/// (`-15.0 - 0.50 * sensitivity`); values `>= 0.0` are seamlessly migrated to their equivalent
/// negative dBFS activation threshold while negative values are clamped directly into range.
pub fn normalize_vad_threshold_dbfs(value: f32) -> f32 {
    if !value.is_finite() {
        return DEFAULT_VAD_THRESHOLD_DBFS;
    }
    if value >= 0.0 {
        (-15.0 - 0.50 * value.clamp(0.0, 100.0)).clamp(VAD_METER_MIN_DBFS, VAD_METER_MAX_DBFS)
    } else {
        value.clamp(VAD_METER_MIN_DBFS, VAD_METER_MAX_DBFS)
    }
}

/// Lifecycle state of the client-local application auto-updater.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AppUpdateState {
    /// Automatic updates are unavailable in this runtime (for example non-Windows or portable/dev runs).
    #[default]
    Unsupported,
    /// Installed and idle; no check has completed yet in this session.
    Idle,
    /// Checking remote release feed for newer versions.
    Checking,
    /// Installed version matches or exceeds the latest published release.
    UpToDate,
    /// Downloading and verifying an update package in the background (`0..=100`).
    Downloading {
        /// Target semantic version string (for example `"0.2.0"`).
        version: String,
        /// Download progress percentage in `0..=100`.
        progress: u8,
    },
    /// Update package is downloaded, verified, and staged locally for restart or next launch.
    ReadyToInstall {
        /// Target semantic version string ready to apply.
        version: String,
        /// Optional release notes text provided by the update feed.
        release_notes: Option<String>,
    },
    /// Last update check or download failed with a recoverable error message.
    Failed {
        /// Human-readable error detail.
        message: String,
    },
}

impl AppUpdateState {
    /// Returns `true` when the runtime is running from an update-capable installation.
    pub const fn is_supported(&self) -> bool {
        !matches!(self, Self::Unsupported)
    }

    /// Returns `true` while an update check or package download is actively running.
    pub const fn is_busy(&self) -> bool {
        matches!(self, Self::Checking | Self::Downloading { .. })
    }

    /// Returns the ready-to-install target version when an update package is staged locally.
    pub fn ready_version(&self) -> Option<&str> {
        match self {
            Self::ReadyToInstall { version, .. } => Some(version.as_str()),
            _ => None,
        }
    }
}

/// Client-local input activation mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LocalInputMode {
    /// Voice activity detection.
    #[default]
    Vad,
    /// Push-to-talk hotkey.
    PushToTalk,
}

/// Neural/AI background noise suppression mode.
///
/// Mutually exclusive with [`LocalNoiseSuppressionLevel`]: enabling any neural mode automatically
/// disables classical Sonora noise suppression.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalAiNoiseSuppressionMode {
    /// Neural noise suppression disabled (default).
    #[default]
    Off,
    /// Automatic backend selection: uses lightweight RNNoise while playing a detected game and
    /// switches to higher-quality DeepFilterNet3 otherwise.
    Auto,
    /// Lightweight, low-latency RNNoise (`nnnoiseless`) for minimal CPU usage.
    Fast,
    /// Full-band DeepFilterNet3 (`deep-filter-rt`) for maximum noise suppression quality.
    Quality,
}

impl LocalAiNoiseSuppressionMode {
    /// All selectable AI noise suppression modes ordered from off to highest quality.
    pub const ALL: [Self; 4] = [Self::Off, Self::Auto, Self::Fast, Self::Quality];

    // Disabled: neural noise suppression is currently inactive.
    // /// Returns `true` when any neural denoiser mode is active.
    // pub const fn is_enabled(self) -> bool {
    //     !matches!(self, Self::Off)
    // }

    /// Stable string key used by settings controls and serialization.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Auto => "auto",
            Self::Fast => "fast",
            Self::Quality => "quality",
        }
    }

    /// Parses a string key back into a [`LocalAiNoiseSuppressionMode`], defaulting to [`Self::Off`].
    pub fn from_str_key(key: &str) -> Self {
        match key.trim().to_ascii_lowercase().as_str() {
            "auto" => Self::Auto,
            "fast" | "rnnoise" | "performance" => Self::Fast,
            "quality" | "deep_filter_net" | "deepfilter" => Self::Quality,
            _ => Self::Off,
        }
    }
}

impl<'de> Deserialize<'de> for LocalAiNoiseSuppressionMode {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct ModeVisitor;

        impl serde::de::Visitor<'_> for ModeVisitor {
            type Value = LocalAiNoiseSuppressionMode;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a string ('off', 'auto', 'fast', 'quality') or legacy boolean")
            }

            fn visit_bool<E>(self, v: bool) -> Result<Self::Value, E> {
                Ok(if v {
                    LocalAiNoiseSuppressionMode::Fast
                } else {
                    LocalAiNoiseSuppressionMode::Off
                })
            }

            fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
                Ok(LocalAiNoiseSuppressionMode::from_str_key(v))
            }
        }

        deserializer.deserialize_any(ModeVisitor)
    }
}

/// Classical background noise suppression strength (WebRTC APM / Sonora NS).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalNoiseSuppressionLevel {
    /// Background noise suppression disabled.
    Off,
    /// Light suppression preserving maximum vocal naturalness.
    Low,
    /// Balanced suppression for typical ambient desk and fan noise (default).
    #[default]
    Moderate,
    /// Strong suppression for noisier environments.
    High,
    /// Maximum classical suppression for heavy stationary background noise.
    VeryHigh,
}

impl LocalNoiseSuppressionLevel {
    /// All selectable levels ordered from off to strongest suppression.
    pub const ALL: [Self; 5] = [
        Self::Off,
        Self::Low,
        Self::Moderate,
        Self::High,
        Self::VeryHigh,
    ];

    /// Stable string key used by settings dropdowns and serialization.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Low => "low",
            Self::Moderate => "moderate",
            Self::High => "high",
            Self::VeryHigh => "very_high",
        }
    }

    /// Parses a string key back into a [`LocalNoiseSuppressionLevel`], defaulting to [`Self::Moderate`].
    pub fn from_str_key(key: &str) -> Self {
        match key {
            "off" => Self::Off,
            "low" => Self::Low,
            "moderate" => Self::Moderate,
            "high" => Self::High,
            "very_high" => Self::VeryHigh,
            _ => Self::Moderate,
        }
    }
}

/// Client-local microphone and speaker mute state machine.
///
/// Encoding mute/deafen combinations as four legal states makes the invalid `(mic on, speaker off)`
/// combination unrepresentable while preserving whether deafening interrupted a live microphone or
/// an already self-muted microphone so undeafening restores the exact prior mic state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LocalVoiceMuteState {
    /// Microphone live and speaker output active.
    #[default]
    Live,
    /// Microphone manually muted while speaker output stays active.
    SelfMuted,
    /// Speaker deafened from [`Self::Live`]; undeafening restores [`Self::Live`].
    DeafenedRestoreMic,
    /// Speaker deafened from [`Self::SelfMuted`]; undeafening restores [`Self::SelfMuted`].
    DeafenedKeepMuted,
}

impl LocalVoiceMuteState {
    /// Returns `true` when local microphone transmission is muted in this state.
    pub const fn is_mic_muted(self) -> bool {
        !matches!(self, Self::Live)
    }

    /// Returns `true` when local speaker playback is deafened in this state.
    pub const fn is_deafened(self) -> bool {
        matches!(self, Self::DeafenedRestoreMic | Self::DeafenedKeepMuted)
    }

    /// Applies a microphone toggle according to the 4x2 mute transition matrix.
    ///
    /// Opening the microphone always requires speaker output to be active, so toggling mic from
    /// either deafened state transitions directly to [`Self::Live`].
    pub const fn toggle_mic(self) -> Self {
        match self {
            Self::Live => Self::SelfMuted,
            Self::SelfMuted | Self::DeafenedRestoreMic | Self::DeafenedKeepMuted => Self::Live,
        }
    }

    /// Applies a speaker deafen toggle according to the 4x2 mute transition matrix.
    ///
    /// Entering deafen remembers whether the microphone was live or manually muted, and leaving
    /// deafen restores that exact prior microphone state.
    pub const fn toggle_deafen(self) -> Self {
        match self {
            Self::Live => Self::DeafenedRestoreMic,
            Self::SelfMuted => Self::DeafenedKeepMuted,
            Self::DeafenedRestoreMic => Self::Live,
            Self::DeafenedKeepMuted => Self::SelfMuted,
        }
    }
}

/// Concrete outcome of a main-window close request once resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CloseWindowAction {
    /// Hide the main window and keep the client running in the background system tray.
    #[default]
    HideToTray,
    /// Terminate the desktop client process.
    Quit,
}

/// Persisted client-local preference controlling what happens when the user closes the main window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CloseWindowBehavior {
    /// Open the close confirmation dialog every time so the user can choose.
    #[default]
    Ask,
    /// Hide the main window to the background system tray without prompting.
    HideToTray,
    /// Quit the application immediately without prompting.
    Quit,
}

impl CloseWindowBehavior {
    /// Returns the stable non-localized key used by settings dropdowns and future persistence.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::HideToTray => "hide_to_tray",
            Self::Quit => "quit",
        }
    }

    /// Parses a persisted or dropdown key back into [`Self`], defaulting to [`Self::Ask`].
    pub fn from_str_key(key: &str) -> Self {
        match key {
            "hide_to_tray" => Self::HideToTray,
            "quit" => Self::Quit,
            _ => Self::Ask,
        }
    }

    /// Resolves a window close request into an immediate action, or `None` when the confirmation
    /// dialog must be presented first.
    pub const fn resolve_close(self) -> Option<CloseWindowAction> {
        match self {
            Self::Ask => None,
            Self::HideToTray => Some(CloseWindowAction::HideToTray),
            Self::Quit => Some(CloseWindowAction::Quit),
        }
    }

    /// Computes the updated preference after the user confirms `action` in the close dialog.
    ///
    /// When `remember` is `true`, the choice replaces `Ask` so future close requests execute
    /// directly; when `false`, the existing preference is preserved.
    pub const fn apply_dialog_choice(self, action: CloseWindowAction, remember: bool) -> Self {
        if !remember {
            return self;
        }
        match action {
            CloseWindowAction::HideToTray => Self::HideToTray,
            CloseWindowAction::Quit => Self::Quit,
        }
    }
}

/// Stable identifier representing the operating system's default audio endpoint.
pub const SYSTEM_DEFAULT_DEVICE_ID: &str = "default";

/// Semantic category for an enumerated client-local audio device endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioDeviceKind {
    /// OS-managed default microphone endpoint (localized dynamically by the UI).
    SystemDefaultInput,
    /// OS-managed default playback endpoint (localized dynamically by the UI).
    SystemDefaultOutput,
    /// Concrete hardware or virtual endpoint displaying its OS driver name verbatim.
    Hardware,
}

/// Client-local audio input or output device entry pushed by AudioKit / OS enumeration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioDeviceEntry {
    /// Stable device identifier (`"default"` for system default, or OS endpoint ID).
    pub id: String,
    /// Semantic kind determining whether the display label is localized or verbatim.
    pub kind: AudioDeviceKind,
    /// Raw hardware/OS endpoint name (used when `kind == AudioDeviceKind::Hardware`).
    pub raw_name: String,
}

impl AudioDeviceEntry {
    /// Returns the Stage-1 seed list of client-local input devices until AudioKit pushes live endpoints.
    pub fn default_input_devices() -> Vec<Self> {
        vec![
            Self {
                id: SYSTEM_DEFAULT_DEVICE_ID.to_string(),
                kind: AudioDeviceKind::SystemDefaultInput,
                raw_name: String::new(),
            },
            Self {
                id: "hw:usb-studio-mic".to_string(),
                kind: AudioDeviceKind::Hardware,
                raw_name: "USB Studio Mic".to_string(),
            },
            Self {
                id: "hw:headset-mic".to_string(),
                kind: AudioDeviceKind::Hardware,
                raw_name: "Headset Mic".to_string(),
            },
        ]
    }

    /// Returns the Stage-1 seed list of client-local output devices until AudioKit pushes live endpoints.
    pub fn default_output_devices() -> Vec<Self> {
        vec![
            Self {
                id: SYSTEM_DEFAULT_DEVICE_ID.to_string(),
                kind: AudioDeviceKind::SystemDefaultOutput,
                raw_name: String::new(),
            },
            Self {
                id: "hw:studio-headphones".to_string(),
                kind: AudioDeviceKind::Hardware,
                raw_name: "Studio Headphones".to_string(),
            },
            Self {
                id: "hw:usb-dac".to_string(),
                kind: AudioDeviceKind::Hardware,
                raw_name: "USB DAC".to_string(),
            },
        ]
    }
}

/// Canonical identifier representing full system audio output loopback capture.
pub const SYSTEM_LOOPBACK_SOURCE_ID: &str = "system_loopback";

/// Semantic category for a selectable desktop audio capture source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DesktopAudioSourceKind {
    /// Full system audio loopback capture.
    SystemLoopback,
    /// Detected active game window audio.
    GameWindow,
    /// Detected web browser audio.
    Browser,
    /// Detected music/media player audio.
    MusicPlayer,
    /// Concrete running OS application window selected from the cascading submenu.
    ApplicationWindow,
}

/// Client-local desktop audio capture target pushed by the Desktop OS Adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopAudioSourceEntry {
    /// Stable capture target identifier (e.g. `"system_loopback"` or `"winproc:12345"`).
    pub id: String,
    /// Semantic kind determining icon and whether the display label is localized.
    pub kind: DesktopAudioSourceKind,
    /// Raw OS window/process title (used when `kind == DesktopAudioSourceKind::ApplicationWindow`).
    pub raw_name: String,
    /// Normalized lowercase executable filename (e.g. `"cloudmusic.exe"`), used to match quick
    /// sources and filter them out of the "Other Sources" fallback submenu.
    #[serde(default)]
    pub process_name: String,
    /// Whether this target currently holds an active OS audio playback session.
    #[serde(default)]
    pub has_active_audio: bool,
}

impl DesktopAudioSourceEntry {
    /// Returns the canonical full-system audio loopback entry.
    pub fn system_loopback() -> Self {
        Self {
            id: SYSTEM_LOOPBACK_SOURCE_ID.to_string(),
            kind: DesktopAudioSourceKind::SystemLoopback,
            raw_name: String::new(),
            process_name: String::new(),
            has_active_audio: false,
        }
    }

    /// Creates a running OS application window entry.
    pub fn application_window(
        id: impl Into<String>,
        raw_name: impl Into<String>,
        process_name: impl Into<String>,
        has_active_audio: bool,
    ) -> Self {
        Self {
            id: id.into(),
            kind: DesktopAudioSourceKind::ApplicationWindow,
            raw_name: raw_name.into(),
            process_name: normalize_quick_source_executable(&process_name.into()),
            has_active_audio,
        }
    }

    /// Returns the primary quick-pick system desktop audio capture sources.
    pub fn default_primary_sources() -> Vec<Self> {
        vec![Self::system_loopback()]
    }

    /// Returns the Stage-1 seed list of running application windows for process loopback capture.
    pub fn default_running_windows() -> Vec<Self> {
        [
            ("win:cs2", "Counter-Strike 2", "cs2.exe", true),
            ("win:gtav", "Grand Theft Auto V", "gta5.exe", false),
            ("win:spotify", "Spotify", "spotify.exe", true),
            ("win:firefox", "Firefox", "firefox.exe", false),
            ("win:terminal", "Terminal", "windowsterminal.exe", false),
        ]
        .into_iter()
        .map(|(id, title, exe, active)| Self::application_window(id, title, exe, active))
        .collect()
    }
}

/// User-configurable common software entry pinned to the primary desktop audio source menu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopQuickSource {
    /// Normalized lowercase executable filename matched against running processes (e.g. `"cloudmusic.exe"`).
    pub executable: String,
    /// Custom display label (`""` lets the UI localize built-in presets dynamically).
    #[serde(default)]
    pub label: String,
    /// Category icon displayed in the primary menu and settings editor.
    #[serde(default = "default_quick_source_kind")]
    pub kind: DesktopAudioSourceKind,
}

const fn default_quick_source_kind() -> DesktopAudioSourceKind {
    DesktopAudioSourceKind::ApplicationWindow
}

const DESKTOP_QUICK_SOURCE_CATALOG: &[(&str, DesktopAudioSourceKind, bool)] = &[
    ("cloudmusic.exe", DesktopAudioSourceKind::MusicPlayer, true),
    ("qqmusic.exe", DesktopAudioSourceKind::MusicPlayer, true),
    ("kugou.exe", DesktopAudioSourceKind::MusicPlayer, true),
    ("kwmusic.exe", DesktopAudioSourceKind::MusicPlayer, true),
    ("spotify.exe", DesktopAudioSourceKind::MusicPlayer, true),
    ("applemusic.exe", DesktopAudioSourceKind::MusicPlayer, false),
    (
        "lx-music-desktop.exe",
        DesktopAudioSourceKind::MusicPlayer,
        false,
    ),
    ("foobar2000.exe", DesktopAudioSourceKind::MusicPlayer, false),
    (
        "bilibili.exe",
        DesktopAudioSourceKind::ApplicationWindow,
        false,
    ),
    ("vlc.exe", DesktopAudioSourceKind::ApplicationWindow, false),
    ("chrome.exe", DesktopAudioSourceKind::Browser, false),
    ("msedge.exe", DesktopAudioSourceKind::Browser, false),
    ("firefox.exe", DesktopAudioSourceKind::Browser, false),
];

impl DesktopQuickSource {
    /// Returns the curated catalog of common software available for the primary desktop audio menu.
    pub fn catalog_presets() -> Vec<Self> {
        Self::presets_where(|_| true)
    }

    /// Returns the default common software quick-pick list pinned to the primary menu.
    pub fn default_presets() -> Vec<Self> {
        Self::presets_where(|default_enabled| default_enabled)
    }

    fn presets_where(predicate: impl Fn(bool) -> bool) -> Vec<Self> {
        DESKTOP_QUICK_SOURCE_CATALOG
            .iter()
            .filter(|&&(_, _, default_enabled)| predicate(default_enabled))
            .map(|&(exe, kind, _)| Self {
                executable: exe.to_string(),
                label: String::new(),
                kind,
            })
            .collect()
    }
}

/// Maximum adjustable percentage for microphone, speaker, and per-peer playback volume sliders.
pub const MAX_AUDIO_VOLUME_PERCENT: f32 = 150.0;

/// Maximum adjustable percentage for the local desktop audio sharing capture slider.
pub const MAX_DESKTOP_AUDIO_VOLUME_PERCENT: f32 = 100.0;

/// Normalizes a user-entered executable path or filename (e.g. `"C:\...\obs64.exe"` -> `"obs64.exe"`).
pub fn normalize_quick_source_executable(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"').trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let basename = trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed).trim();
    if basename.is_empty() {
        return String::new();
    }
    let lower = basename.to_ascii_lowercase();
    #[cfg(target_os = "windows")]
    if !lower.contains('.') {
        return format!("{lower}.exe");
    }
    lower
}

/// Normalizes, trims labels, and deduplicates persisted [`DesktopQuickSource`] entries in place.
pub fn sanitize_desktop_quick_sources(sources: &mut Vec<DesktopQuickSource>) {
    let mut seen = std::collections::HashSet::new();
    let mut normalized = Vec::with_capacity(sources.len());
    for mut item in std::mem::take(sources) {
        let exe = normalize_quick_source_executable(&item.executable);
        if exe.is_empty() || !seen.insert(exe.clone()) {
            continue;
        }
        item.executable = exe;
        item.label = item.label.trim().to_owned();
        normalized.push(item);
    }
    *sources = normalized;
}
/// Returns `true` when `process_name` matches a configured quick-source `executable`.
pub fn desktop_executable_matches(process_name: &str, executable: &str) -> bool {
    let proc_norm = process_name.trim().to_ascii_lowercase();
    let exe_norm = executable.trim().to_ascii_lowercase();
    if proc_norm.is_empty() || exe_norm.is_empty() {
        return false;
    }
    if proc_norm == exe_norm {
        return true;
    }
    let proc_stem = proc_norm.strip_suffix(".exe").unwrap_or(&proc_norm);
    let exe_stem = exe_norm.strip_suffix(".exe").unwrap_or(&exe_norm);
    !proc_stem.is_empty() && proc_stem == exe_stem
}

/// Finds the best currently running window matching `preset`, keeping `active_source` stable
/// when multiple instances share the same executable and prioritizing active audio sessions.
pub fn resolve_quick_source_window<'a>(
    preset: &DesktopQuickSource,
    running_windows: &'a [DesktopAudioSourceEntry],
    active_source: Option<&str>,
) -> Option<&'a DesktopAudioSourceEntry> {
    let mut best_active: Option<&'a DesktopAudioSourceEntry> = None;
    let mut best_any: Option<&'a DesktopAudioSourceEntry> = None;

    for win in running_windows {
        if !desktop_executable_matches(&win.process_name, &preset.executable) {
            continue;
        }
        if active_source == Some(win.id.as_str()) {
            return Some(win);
        }
        if win.has_active_audio && best_active.is_none() {
            best_active = Some(win);
        }
        if best_any.is_none() {
            best_any = Some(win);
        }
    }

    best_active.or(best_any)
}

/// Filters `running_windows` down to fallback sources not already pinned in `presets`.
pub fn filter_fallback_desktop_windows<'a>(
    running_windows: &'a [DesktopAudioSourceEntry],
    presets: &[DesktopQuickSource],
) -> Vec<&'a DesktopAudioSourceEntry> {
    running_windows
        .iter()
        .filter(|win| {
            win.kind != DesktopAudioSourceKind::SystemLoopback
                && !presets
                    .iter()
                    .any(|preset| desktop_executable_matches(&win.process_name, &preset.executable))
        })
        .collect()
}

/// Client-local audio preferences (never sent to the server).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalAudioSettings {
    /// Selected microphone device ID (`"default"` or OS hardware ID).
    pub input_device: String,
    /// Selected output device ID (`"default"` or OS hardware ID).
    pub output_device: String,
    /// Currently shared desktop audio capture source ID (`None` when not sharing).
    #[serde(skip)]
    pub desktop_source: Option<String>,
    /// User-configurable common software quick-pick list pinned to the primary desktop audio menu.
    #[serde(default = "DesktopQuickSource::default_presets")]
    pub desktop_quick_sources: Vec<DesktopQuickSource>,
    /// Local microphone capture gain in percent (`0.0..=150.0`).
    pub input_volume: f32,
    /// Local speaker/headphone playback volume in percent (`0.0..=150.0`).
    pub output_volume: f32,
    /// Local shared desktop audio volume in percent (`0.0..=100.0`).
    pub desktop_volume: f32,
    /// Active microphone capture mode.
    pub input_mode: LocalInputMode,
    /// VAD activation threshold in dBFS (`-65.0..=-5.0`, higher = stricter).
    pub vad_threshold: f32,
    /// Configured push-to-talk hotkey label.
    pub ptt_hotkey: String,
    /// Configured global mute hotkey label.
    pub mute_hotkey: String,
    /// Configured global deafen hotkey label.
    pub deafen_hotkey: String,
    /// Preferred Opus frame duration in milliseconds (`10`, `20`, `40`, or `60`).
    pub opus_ptime_ms: u16,
    /// Whether to lower frame rate automatically on `CongestionLevel::Overloaded`.
    pub auto_overload_downgrade: bool,
    /// Neural/AI background noise suppression mode (`Off`, `Auto`, `Fast`, `Quality`), currently
    /// forced to [`LocalAiNoiseSuppressionMode::Off`].
    pub ai_noise_suppression: LocalAiNoiseSuppressionMode,
    /// Acoustic echo cancellation toggle.
    pub aec_enabled: bool,
    /// Background noise suppression strength (`Off`, `Low`, `Moderate`, `High`, `VeryHigh`).
    pub noise_suppression: LocalNoiseSuppressionLevel,
    /// Automatic gain control toggle (enables AGC2 adaptive digital gain + limiter).
    pub agc_enabled: bool,
    /// Coupled microphone/speaker mute state machine.
    pub mute_state: LocalVoiceMuteState,
    /// Whether local desktop audio capture (stream type 2) is active.
    #[serde(skip)]
    pub local_desktop_audio_sharing: bool,
}

impl LocalAudioSettings {
    /// Returns `true` when local microphone transmission is currently muted.
    pub const fn is_mic_muted(&self) -> bool {
        self.mute_state.is_mic_muted()
    }

    /// Returns `true` when local speaker playback is currently deafened.
    pub const fn is_deafened(&self) -> bool {
        self.mute_state.is_deafened()
    }

    // AI noise suppression is temporarily disabled; keep mutual-exclusion setters commented out.
    // /// Updates AI noise suppression mode while enforcing mutual exclusion: enabling any AI mode
    // /// automatically resets classical [`Self::noise_suppression`] to [`LocalNoiseSuppressionLevel::Off`].
    // pub fn set_ai_noise_suppression(&mut self, mode: LocalAiNoiseSuppressionMode) {
    //     self.ai_noise_suppression = mode;
    //     if mode.is_enabled() {
    //         self.noise_suppression = LocalNoiseSuppressionLevel::Off;
    //     }
    // }

    /// Updates classical background noise suppression level while keeping disabled
    /// [`Self::ai_noise_suppression`] forced to [`LocalAiNoiseSuppressionMode::Off`].
    pub fn set_noise_suppression(&mut self, level: LocalNoiseSuppressionLevel) {
        self.noise_suppression = level;
        // if level != LocalNoiseSuppressionLevel::Off {
        //     self.ai_noise_suppression = LocalAiNoiseSuppressionMode::Off;
        // }
        self.ai_noise_suppression = LocalAiNoiseSuppressionMode::Off;
    }

    // /// Enforces mutual exclusion after loading or manually editing `settings.json`: if both AI
    // /// and classical noise suppression are active simultaneously, AI noise suppression takes
    // /// precedence and classical noise suppression is forced to [`LocalNoiseSuppressionLevel::Off`].
    // pub fn enforce_noise_suppression_exclusivity(&mut self) {
    //     if self.ai_noise_suppression.is_enabled() {
    //         self.noise_suppression = LocalNoiseSuppressionLevel::Off;
    //     }
    // }
}

impl Default for LocalAudioSettings {
    fn default() -> Self {
        Self {
            input_device: SYSTEM_DEFAULT_DEVICE_ID.to_string(),
            output_device: SYSTEM_DEFAULT_DEVICE_ID.to_string(),
            desktop_source: None,
            desktop_quick_sources: DesktopQuickSource::default_presets(),
            input_volume: 100.0,
            output_volume: 100.0,
            desktop_volume: 100.0,
            input_mode: LocalInputMode::Vad,
            vad_threshold: DEFAULT_VAD_THRESHOLD_DBFS,
            ptt_hotkey: "V".to_string(),
            mute_hotkey: "Ctrl+Shift+M".to_string(),
            deafen_hotkey: "Ctrl+Shift+D".to_string(),
            opus_ptime_ms: 20,
            auto_overload_downgrade: true,
            ai_noise_suppression: LocalAiNoiseSuppressionMode::Off,
            aec_enabled: true,
            noise_suppression: LocalNoiseSuppressionLevel::Moderate,
            agc_enabled: true,
            mute_state: LocalVoiceMuteState::Live,
            local_desktop_audio_sharing: false,
        }
    }
}

/// Client-local per-user mix controls for voice participants.
///
/// Models independent local mutes for voice (`mic_muted`) and shared desktop audio
/// (`desktop_muted`) alongside a coupled master mute state (`is_all_muted()`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalUserAudio {
    /// Local gain for stream type `1` (`mic`) in percent (`0.0..=150.0`).
    pub mic_volume: f32,
    /// Local gain for stream type `2` (`desktop_audio`) in percent (`0.0..=150.0`).
    pub desktop_volume: f32,
    /// Whether this participant's voice (`mic`) stream is locally muted.
    pub mic_muted: bool,
    /// Whether this participant's desktop audio stream is locally muted.
    pub desktop_muted: bool,
}

impl LocalUserAudio {
    /// Returns `true` when this participant's voice stream is locally muted.
    pub const fn is_mic_muted(self) -> bool {
        self.mic_muted
    }

    /// Returns `true` when this participant's desktop audio stream is locally muted.
    pub const fn is_desktop_muted(self) -> bool {
        self.desktop_muted
    }

    /// Returns `true` when both voice and desktop audio streams are locally muted.
    pub const fn is_all_muted(self) -> bool {
        self.mic_muted && self.desktop_muted
    }

    /// Toggles the participant's local voice mute state.
    pub fn toggle_mic_muted(&mut self) {
        self.mic_muted = !self.mic_muted;
    }

    /// Toggles the participant's local desktop audio mute state.
    pub fn toggle_desktop_muted(&mut self) {
        self.desktop_muted = !self.desktop_muted;
    }

    /// Toggles the coupled master mute button: unmutes both streams when both are currently muted,
    /// otherwise mutes both streams together.
    pub fn toggle_all_muted(&mut self) {
        let next = !self.is_all_muted();
        self.mic_muted = next;
        self.desktop_muted = next;
    }
}

impl Default for LocalUserAudio {
    fn default() -> Self {
        Self {
            mic_volume: 100.0,
            desktop_volume: 100.0,
            mic_muted: false,
            desktop_muted: false,
        }
    }
}

/// Persona presets used by the Stage-1 UI Debug Panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MockPersona {
    /// Server owner with `*` wildcard and ownership transfer access.
    Owner,
    /// Administrator holding all 16 named permissions at server scope.
    Admin,
    /// Regular member holding only `channel.create_temporary` by default.
    Member,
}

/// Input payload for creating a channel group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateGroupInput {
    /// Group name (`1..=64` chars).
    pub name: String,
    /// Sort position.
    pub position: i32,
    /// Visibility policy.
    pub visibility: Visibility,
}

/// Input payload for updating a channel group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateGroupInput {
    /// Group Snowflake ID.
    pub group_id: SnowflakeId,
    /// Required strong ETag for `If-Match`.
    pub if_match: String,
    /// Updated name.
    pub name: String,
    /// Updated position.
    pub position: i32,
    /// Updated visibility.
    pub visibility: Visibility,
}

/// Input payload for creating a channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateChannelInput {
    /// Optional parent group ID.
    pub group_id: Option<SnowflakeId>,
    /// Channel name (`1..=64` chars).
    pub name: String,
    /// Immutable channel mode.
    pub mode: ChannelMode,
    /// Temporary flag (only valid for `ChannelMode::Voice`).
    pub temporary: bool,
    /// Visibility policy.
    pub visibility: Visibility,
    /// Maximum voice occupancy (`1..=256`).
    pub capacity: u16,
    /// Sort position.
    pub position: i32,
    /// Pinned flag.
    pub pinned: bool,
}

/// Input payload for updating a channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateChannelInput {
    /// Channel Snowflake ID.
    pub channel_id: SnowflakeId,
    /// Required strong ETag for `If-Match`.
    pub if_match: String,
    /// Optional updated parent group ID.
    pub group_id: Option<SnowflakeId>,
    /// Updated name.
    pub name: String,
    /// Updated visibility.
    pub visibility: Visibility,
    /// Updated capacity (`1..=256`).
    pub capacity: u16,
    /// Updated position.
    pub position: i32,
    /// Updated pinned flag.
    pub pinned: bool,
}

/// Input payload for creating an invite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateInviteInput {
    /// Non-owner role key granted on redemption.
    pub role_key: String,
    /// Redemption count (`>= 1`).
    pub uses: u32,
    /// Optional expiration hours from now (`None` defaults to 24h).
    pub expires_in_hours: Option<u32>,
}

/// Input payload for creating a moderation mute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateMuteInput {
    /// Enforced scope.
    pub scope: ScopeRef,
    /// Target user Snowflake ID.
    pub user_id: SnowflakeId,
    /// Muted kind.
    pub kind: MuteKind,
    /// Optional duration in minutes (`None` or `Some(0)` means permanent).
    pub duration_minutes: Option<u64>,
    /// Optional reason text (`<= 256` chars).
    pub reason: String,
}

/// Typed application errors surfaced by client runtimes.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AppError {
    /// Client or server input validation failed.
    #[error("invalid input parameters")]
    InvalidInput,
    /// Server rejected specific request parameters with structured validation detail.
    #[error("validation error: {0}")]
    Validation(String),
    /// Missing RBAC permission.
    #[error("permission denied")]
    Forbidden,
    /// Resource absent or hidden due to privacy-first visibility.
    #[error("resource not found")]
    NotFound,
    /// Optimistic concurrency `If-Match` precondition failed (`412`).
    #[error("etag precondition failed")]
    PreconditionFailed,
    /// Business state conflict (`409`).
    #[error("state conflict")]
    Conflict,
    /// Chosen username is already registered on this server (`409`).
    #[error("username is already taken")]
    UsernameTaken,
    /// Custom RBAC role key already exists (`409`).
    #[error("role key already exists")]
    RoleAlreadyExists,
    /// Server reached the maximum number of channel groups (`409`).
    #[error("channel group limit reached")]
    GroupLimitReached,
    /// Server reached the maximum number of channels (`409`).
    #[error("channel limit reached")]
    ChannelLimitReached,
    /// An active mute already exists for the same user, scope, and kind (`409`).
    #[error("active mute conflict")]
    MuteConflict,
    /// Server reached the maximum number of active mutes (`409`).
    #[error("active mute limit reached")]
    MuteLimitReached,
    /// Target channel has reached configured capacity (`409` code 7).
    #[error("voice channel full")]
    ChannelFull,
    /// Target channel does not support voice connections (`channel.not_voice`).
    #[error("channel does not support voice")]
    ChannelNotVoice,
    /// User already holds an active voice session on another device (`voice.takeover_required`).
    #[error("voice session takeover required")]
    VoiceTakeoverRequired,
    /// Group cannot be deleted while it still contains channels.
    #[error("group not empty")]
    GroupNotEmpty,
    /// Action rejected because target member has equal or higher rank (`rbac.protected_target`).
    #[error("target user has equal or higher rank")]
    ProtectedTarget,
    /// Action cannot target the currently signed-in account (`user.self_action`).
    #[error("cannot perform this action on yourself")]
    SelfActionForbidden,
    /// Last remaining server owner cannot be removed or demoted (`rbac.last_owner_protected`).
    #[error("cannot modify or remove the last server owner")]
    LastOwnerProtected,
    /// Built-in or immutable role cannot be modified or deleted (`rbac.role_protected`).
    #[error("built-in role cannot be modified or deleted")]
    RoleProtected,
    /// Role cannot be deleted while referenced elsewhere.
    #[error("role is still referenced")]
    RoleInUse,
    /// Channel ACL addition requires granting the private parent group too.
    #[error("private parent group access required")]
    PrivateParentRequired,
    /// Wrong username or password on sign-in (`auth.invalid_credentials`).
    #[error("invalid username or password")]
    InvalidCredentials,
    /// Active session token expired, revoked, or unauthorized (`auth.unauthorized` / `token_expired` / `refresh_*`).
    #[error("session expired or unauthorized")]
    SessionExpired,
    /// Current password supplied for password rotation is incorrect (`auth.invalid_password`).
    #[error("current password is incorrect")]
    InvalidCurrentPassword,
    /// Registration invite code is required for new users on this server (`auth.invite_required`).
    #[error("invite code is required")]
    InviteRequired,
    /// Registration invite code is invalid or exhausted (`auth.invite_invalid`).
    #[error("invite code is invalid or exhausted")]
    InviteInvalid,
    /// Registration invite code has expired (`auth.invite_expired`).
    #[error("invite code has expired")]
    InviteExpired,
    /// First-owner server activation code is invalid or expired (`auth.activation_invalid`).
    #[error("activation code is invalid")]
    ActivationInvalid,
    /// First-owner activation attempted on an already-initialized server.
    #[error("owner already exists")]
    OwnerAlreadyExists,
    /// Account is banned on this server.
    #[error("user banned")]
    Banned,
    /// Server registration is currently disabled (`RegistrationMode::Disabled`).
    #[error("registration is disabled on this server")]
    RegistrationDisabled,
    /// Requested authentication method is disabled by server policy (`auth.method_disabled`).
    #[error("authentication method is disabled on this server")]
    AuthMethodDisabled,
    /// Target server could not reach ZephyrPass to verify tickets (`auth.zephyrpass_unavailable`).
    #[error("ZephyrPass service is temporarily unavailable")]
    ZephyrPassUnavailable,
    /// Presented ZephyrPass ticket was rejected by the server (`auth.zephyrpass_invalid_ticket`).
    #[error("ZephyrPass ticket is invalid or expired")]
    ZephyrPassInvalidTicket,
    /// Browser OAuth login flow was cancelled or denied by the user.
    #[error("ZephyrPass authorization was cancelled")]
    ZephyrPassCancelled,
    /// ZephyrPass session lacks the `services` scope needed for ticket minting; re-consent required.
    #[error("ZephyrPass session requires re-authorization for service access")]
    ZephyrPassInsufficientScope,
    /// ZephyrPass session lacks the `sync` scope needed for cloud sync; incremental consent required.
    #[error("ZephyrPass session requires authorization for cloud sync")]
    ZephyrPassSyncInsufficientScope,
    /// Remote cloud-sync document uses a higher schema version than this client supports.
    #[error("cloud sync data was written by a newer version of ZephyrVox")]
    ZephyrPassSyncSchemaTooNew,
    /// General ZephyrPass OAuth or API error detail.
    #[error("ZephyrPass error: {0}")]
    ZephyrPassAuthFailed(String),
    /// Uploaded avatar exceeds server size limits.
    #[error("avatar image exceeds maximum size")]
    AvatarTooLarge,
    /// Uploaded server icon exceeds server size limits (`server.icon_too_large`).
    #[error("server icon image exceeds maximum size")]
    ServerIconTooLarge,
    /// Generic HTTP request payload exceeded the server's maximum allowed size (`413`).
    #[error("request payload exceeds maximum size")]
    PayloadTooLarge,
    /// Server rate limit triggered (`429`).
    #[error("rate limited; try again shortly")]
    RateLimited,
    /// Server is temporarily unavailable or shutting down (`server.unavailable`).
    #[error("server is temporarily unavailable")]
    ServerUnavailable,
    /// Server is currently overloaded (`server.overloaded`).
    #[error("server is overloaded")]
    ServerOverloaded,
    /// Realtime control connection is currently offline or not yet live.
    #[error("control connection is not live")]
    NotConnected,
    /// Transport or DNS/TLS connection failure.
    #[error("network error: {0}")]
    Network(String),
    /// UDP voice media path could not be reached or timed out during validation.
    #[error("voice UDP path unreachable")]
    VoiceUnreachable,
    /// Local audio hardware, loopback capture, or DSP pipeline error.
    #[error("audio error: {0}")]
    Audio(String),
    /// Unexpected server or runtime internal error.
    #[error("internal error: {0}")]
    Internal(String),
}

/// Asynchronous loading lifecycle for on-demand control-plane reads and projections.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum AsyncResource<T> {
    /// No fetch has been issued for the current server or scope yet.
    #[default]
    Idle,
    /// Initial fetch is in flight with no cached payload yet (show skeleton placeholder).
    Loading,
    /// Cached payload is available and no refresh is in flight.
    Ready(T),
    /// A refresh is in flight while keeping the previously loaded payload visible.
    Refreshing(T),
    /// The last fetch failed and no fallback payload is cached.
    Error(AppError),
}

impl<T> AsyncResource<T> {
    /// Returns the cached payload when in [`Self::Ready`] or [`Self::Refreshing`].
    pub fn data(&self) -> Option<&T> {
        match self {
            Self::Ready(value) | Self::Refreshing(value) => Some(value),
            Self::Idle | Self::Loading | Self::Error(_) => None,
        }
    }

    /// Returns `true` when an initial load with no cached data is in progress.
    pub const fn is_loading_initial(&self) -> bool {
        matches!(self, Self::Loading)
    }

    /// Returns `true` when a background refresh is in progress over cached data.
    pub const fn is_refreshing(&self) -> bool {
        matches!(self, Self::Refreshing(_))
    }

    /// Returns `true` when either an initial load or refresh is in progress.
    pub const fn is_busy(&self) -> bool {
        matches!(self, Self::Loading | Self::Refreshing(_))
    }

    /// Returns the last fetch error when in [`Self::Error`].
    pub fn error(&self) -> Option<&AppError> {
        match self {
            Self::Error(err) => Some(err),
            _ => None,
        }
    }

    /// Returns `true` when no load has started yet (`Idle` only).
    ///
    /// [`Self::Error`] returns `false` so UI render passes do not enter tight automatic retry
    /// loops on persistent 403/500/network errors; callers trigger retries explicitly.
    pub const fn needs_fetch(&self) -> bool {
        matches!(self, Self::Idle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn async_resource_lifecycle_predicates_match_states() {
        let idle: AsyncResource<Vec<u32>> = AsyncResource::Idle;
        assert!(idle.needs_fetch());
        assert!(!idle.is_busy());
        assert!(!idle.is_loading_initial());
        assert!(!idle.is_refreshing());
        assert!(idle.data().is_none());

        let loading: AsyncResource<Vec<u32>> = AsyncResource::Loading;
        assert!(!loading.needs_fetch());
        assert!(loading.is_busy());
        assert!(loading.is_loading_initial());
        assert!(!loading.is_refreshing());
        assert!(loading.data().is_none());

        let ready = AsyncResource::Ready(vec![1, 2, 3]);
        assert!(!ready.needs_fetch());
        assert!(!ready.is_busy());
        assert_eq!(ready.data(), Some(&vec![1, 2, 3]));

        let refreshing = AsyncResource::Refreshing(vec![1, 2, 3]);
        assert!(!refreshing.needs_fetch());
        assert!(refreshing.is_busy());
        assert!(!refreshing.is_loading_initial());
        assert!(refreshing.is_refreshing());
        assert_eq!(refreshing.data(), Some(&vec![1, 2, 3]));

        let failed: AsyncResource<Vec<u32>> = AsyncResource::Error(AppError::Forbidden);
        assert!(!failed.needs_fetch());
        assert!(!failed.is_busy());
        assert!(failed.data().is_none());
    }

    #[test]
    fn local_voice_mute_state_transition_matrix_restores_prior_mic() {
        use LocalVoiceMuteState::*;

        // Deafen from live mic -> undeafen restores live mic.
        let s = Live.toggle_deafen();
        assert_eq!(s, DeafenedRestoreMic);
        assert!(s.is_mic_muted() && s.is_deafened());
        let s = s.toggle_deafen();
        assert_eq!(s, Live);
        assert!(!s.is_mic_muted() && !s.is_deafened());

        // Deafen from manually muted mic -> undeafen keeps mic muted.
        let s = Live.toggle_mic();
        assert_eq!(s, SelfMuted);
        assert!(s.is_mic_muted() && !s.is_deafened());
        let s = s.toggle_deafen();
        assert_eq!(s, DeafenedKeepMuted);
        assert!(s.is_mic_muted() && s.is_deafened());
        let s = s.toggle_deafen();
        assert_eq!(s, SelfMuted);
        assert!(s.is_mic_muted() && !s.is_deafened());

        // Toggling mic from either deafened state opens both mic and speaker.
        assert_eq!(DeafenedRestoreMic.toggle_mic(), Live);
        assert_eq!(DeafenedKeepMuted.toggle_mic(), Live);
        assert_eq!(SelfMuted.toggle_mic(), Live);

        // No state ever exposes an unmuted mic while deafened.
        for state in [Live, SelfMuted, DeafenedRestoreMic, DeafenedKeepMuted] {
            assert!(!(!state.is_mic_muted() && state.is_deafened()));
        }
    }

    #[test]
    fn dynamic_audio_defaults_use_stable_non_localized_ids() {
        let settings = LocalAudioSettings::default();
        assert_eq!(settings.input_device, SYSTEM_DEFAULT_DEVICE_ID);
        assert_eq!(settings.output_device, SYSTEM_DEFAULT_DEVICE_ID);

        let inputs = AudioDeviceEntry::default_input_devices();
        assert!(
            inputs.iter().any(|d| d.id == SYSTEM_DEFAULT_DEVICE_ID
                && d.kind == AudioDeviceKind::SystemDefaultInput)
        );

        let outputs = AudioDeviceEntry::default_output_devices();
        assert!(
            outputs.iter().any(|d| d.id == SYSTEM_DEFAULT_DEVICE_ID
                && d.kind == AudioDeviceKind::SystemDefaultOutput)
        );

        let sources = DesktopAudioSourceEntry::default_primary_sources();
        assert!(
            sources
                .iter()
                .any(|s| s.kind == DesktopAudioSourceKind::SystemLoopback)
        );
    }

    #[test]
    fn quick_sources_match_running_windows_and_exclude_from_fallback() {
        let presets = DesktopQuickSource::default_presets();
        assert!(
            presets.iter().any(|p| p.executable == "cloudmusic.exe"
                && p.kind == DesktopAudioSourceKind::MusicPlayer)
        );

        let spotify_idle = DesktopAudioSourceEntry::application_window(
            "winproc:100",
            "Spotify",
            "spotify.exe",
            false,
        );
        let spotify_active = DesktopAudioSourceEntry::application_window(
            "winproc:200",
            "Spotify",
            "spotify.exe",
            true,
        );
        let obs = DesktopAudioSourceEntry::application_window(
            "winproc:300",
            "OBS Studio",
            "obs64.exe",
            false,
        );
        let windows = vec![spotify_idle, spotify_active, obs];

        let spotify_preset = presets
            .iter()
            .find(|p| p.executable == "spotify.exe")
            .expect("spotify preset");
        assert_eq!(
            resolve_quick_source_window(spotify_preset, &windows, None).map(|w| w.id.as_str()),
            Some("winproc:200")
        );
        assert_eq!(
            resolve_quick_source_window(spotify_preset, &windows, Some("winproc:100"))
                .map(|w| w.id.as_str()),
            Some("winproc:100")
        );

        let fallback = filter_fallback_desktop_windows(&windows, &presets);
        let fallback_ids: Vec<&str> = fallback.iter().map(|w| w.id.as_str()).collect();
        assert_eq!(fallback_ids, vec!["winproc:300"]);
        assert_eq!(
            normalize_quick_source_executable("  \"C:\\Apps\\OBS\\obs64.exe\" "),
            "obs64.exe"
        );

        let catalog = DesktopQuickSource::catalog_presets();
        assert!(catalog.len() > presets.len());
        let catalog_exes: Vec<&str> = catalog.iter().map(|p| p.executable.as_str()).collect();
        let default_exes: Vec<&str> = presets.iter().map(|p| p.executable.as_str()).collect();
        assert_eq!(&catalog_exes[..default_exes.len()], default_exes.as_slice());
        assert!(
            catalog
                .iter()
                .any(|p| p.executable == "chrome.exe" && p.kind == DesktopAudioSourceKind::Browser)
        );
    }

    #[test]
    fn close_window_behavior_resolution_and_remember_semantics() {
        assert_eq!(CloseWindowBehavior::default(), CloseWindowBehavior::Ask);
        assert_eq!(CloseWindowBehavior::Ask.resolve_close(), None);
        assert_eq!(
            CloseWindowBehavior::HideToTray.resolve_close(),
            Some(CloseWindowAction::HideToTray)
        );
        assert_eq!(
            CloseWindowBehavior::Quit.resolve_close(),
            Some(CloseWindowAction::Quit)
        );

        // Confirming without "Don't ask again" keeps Ask intact.
        assert_eq!(
            CloseWindowBehavior::Ask.apply_dialog_choice(CloseWindowAction::HideToTray, false),
            CloseWindowBehavior::Ask
        );
        // Confirming with "Don't ask again" persists the selected outcome.
        assert_eq!(
            CloseWindowBehavior::Ask.apply_dialog_choice(CloseWindowAction::HideToTray, true),
            CloseWindowBehavior::HideToTray
        );
        assert_eq!(
            CloseWindowBehavior::Ask.apply_dialog_choice(CloseWindowAction::Quit, true),
            CloseWindowBehavior::Quit
        );

        // Key serialization round-trip.
        for behavior in [
            CloseWindowBehavior::Ask,
            CloseWindowBehavior::HideToTray,
            CloseWindowBehavior::Quit,
        ] {
            assert_eq!(
                CloseWindowBehavior::from_str_key(behavior.as_str()),
                behavior
            );
        }
        assert_eq!(
            CloseWindowBehavior::from_str_key("unknown"),
            CloseWindowBehavior::Ask
        );
    }

    #[test]
    fn vad_threshold_normalization_clamps_dbfs_and_migrates_legacy_sensitivity() {
        // Direct negative dBFS values clamp cleanly into [VAD_METER_MIN_DBFS, VAD_METER_MAX_DBFS].
        assert_eq!(normalize_vad_threshold_dbfs(-36.0), -36.0);
        assert_eq!(normalize_vad_threshold_dbfs(-90.0), VAD_METER_MIN_DBFS);
        assert_eq!(normalize_vad_threshold_dbfs(-1.0), VAD_METER_MAX_DBFS);

        // Non-negative legacy sensitivity percentages migrate to their exact prior dBFS threshold.
        assert_eq!(normalize_vad_threshold_dbfs(42.0), -36.0);
        assert_eq!(normalize_vad_threshold_dbfs(0.0), -15.0);
        assert_eq!(normalize_vad_threshold_dbfs(100.0), -65.0);

        // Non-finite inputs fall back to default.
        assert_eq!(
            normalize_vad_threshold_dbfs(f32::NAN),
            DEFAULT_VAD_THRESHOLD_DBFS
        );
        assert_eq!(
            normalize_vad_threshold_dbfs(f32::INFINITY),
            DEFAULT_VAD_THRESHOLD_DBFS
        );
    }

    #[test]
    fn dbfs_to_speaking_level_maps_speech_range_monotonically() {
        assert_eq!(dbfs_to_speaking_level(f32::NAN), 0.0);
        assert_eq!(dbfs_to_speaking_level(f32::NEG_INFINITY), 0.0);
        assert_eq!(dbfs_to_speaking_level(-80.0), 0.0);
        assert_eq!(dbfs_to_speaking_level(SPEAKING_LEVEL_MIN_DBFS), 0.0);
        assert_eq!(dbfs_to_speaking_level(SPEAKING_LEVEL_MAX_DBFS), 1.0);
        assert_eq!(dbfs_to_speaking_level(0.0), 1.0);

        let whisper = dbfs_to_speaking_level(-46.0);
        let normal = dbfs_to_speaking_level(-28.0);
        let loud = dbfs_to_speaking_level(-15.0);
        assert!(whisper > 0.15 && whisper < 0.35, "whisper={whisper}");
        assert!(normal > 0.55 && normal < 0.75, "normal={normal}");
        assert!(loud > 0.85 && loud < 0.96, "loud={loud}");
    }

    #[test]
    fn noise_suppression_level_round_trips_keys_and_defaults_to_moderate() {
        for level in LocalNoiseSuppressionLevel::ALL {
            assert_eq!(
                LocalNoiseSuppressionLevel::from_str_key(level.as_str()),
                level
            );
        }
        assert_eq!(
            LocalNoiseSuppressionLevel::from_str_key("unknown"),
            LocalNoiseSuppressionLevel::Moderate
        );
    }

    #[test]
    fn ai_noise_suppression_mode_round_trips_legacy_bool_and_enforces_mutual_exclusion() {
        for mode in LocalAiNoiseSuppressionMode::ALL {
            assert_eq!(
                LocalAiNoiseSuppressionMode::from_str_key(mode.as_str()),
                mode
            );
            let json = serde_json::to_string(&mode).unwrap();
            let decoded: LocalAiNoiseSuppressionMode = serde_json::from_str(&json).unwrap();
            assert_eq!(decoded, mode);
        }
        assert_eq!(
            serde_json::from_str::<LocalAiNoiseSuppressionMode>("false").unwrap(),
            LocalAiNoiseSuppressionMode::Off
        );
        assert_eq!(
            serde_json::from_str::<LocalAiNoiseSuppressionMode>("true").unwrap(),
            LocalAiNoiseSuppressionMode::Fast
        );
        assert_eq!(
            serde_json::from_str::<LocalAiNoiseSuppressionMode>("\"unknown_mode\"").unwrap(),
            LocalAiNoiseSuppressionMode::Off
        );

        let mut audio = LocalAudioSettings::default();
        assert_eq!(audio.ai_noise_suppression, LocalAiNoiseSuppressionMode::Off);
        assert_eq!(
            audio.noise_suppression,
            LocalNoiseSuppressionLevel::Moderate
        );

        // AI noise suppression is temporarily disabled; mutual-exclusion tests are commented out.
        // audio.set_ai_noise_suppression(LocalAiNoiseSuppressionMode::Auto);
        // assert_eq!(
        //     audio.ai_noise_suppression,
        //     LocalAiNoiseSuppressionMode::Auto
        // );
        // assert_eq!(audio.noise_suppression, LocalNoiseSuppressionLevel::Off);

        audio.set_noise_suppression(LocalNoiseSuppressionLevel::High);
        assert_eq!(audio.ai_noise_suppression, LocalAiNoiseSuppressionMode::Off);
        assert_eq!(audio.noise_suppression, LocalNoiseSuppressionLevel::High);

        // audio.ai_noise_suppression = LocalAiNoiseSuppressionMode::Quality;
        // audio.noise_suppression = LocalNoiseSuppressionLevel::VeryHigh;
        // audio.enforce_noise_suppression_exclusivity();
        // assert_eq!(
        //     audio.ai_noise_suppression,
        //     LocalAiNoiseSuppressionMode::Quality
        // );
        // assert_eq!(audio.noise_suppression, LocalNoiseSuppressionLevel::Off);
    }
}
