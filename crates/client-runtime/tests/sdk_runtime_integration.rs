//! End-to-end integration tests verifying [`SdkRuntime`] against `zephyrvox-testkit`
//! (in-process HTTP, WebSocket, and loopback encrypted ZVX1 UDP voice peers).

use client_core::model::{
    ActivityPrivacy, AppError, AudioDeviceEntry, AudioDeviceKind, AuthRevokedReason, AvatarAsset,
    AvatarUploadInput, ClientSettings, CloseWindowAction, CloseWindowBehavior,
    DesktopAudioSourceEntry, DesktopAudioSourceKind, DesktopQuickSource, LocalInputMode,
    LocalUserAudio, LocalVoiceMuteState, PresenceStatus, RegistrationMode,
    SYSTEM_DEFAULT_DEVICE_ID, ServerCard, ServerConnectionState, SnowflakeId, ThemePreference,
    UpdateGroupInput, Visibility,
};
use client_core::runtime::{EventSender, RuntimeEvent, VoiceTelemetry};
use client_platform::{
    ActivityDetector, ActivitySignal, ActivitySnapshot, AudioDeviceEnumerator,
    AudioDeviceInventory, DesktopCaptureCapabilities, DesktopCaptureEnumerator,
    MediaListeningObservation, MediaPlaybackState, PlatformBundle, PlatformError,
    PowerNetworkEvent, PowerNetworkMonitor,
};
use client_runtime::{SdkRuntime, SdkRuntimeConfig};
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use zephyrvox_sdk as sdk;
use zephyrvox_testkit::{MockHttpTransport, MockUdpVoicePeer, MockWsConnector, fixtures};

fn unique_test_dir(name: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    std::env::temp_dir().join(format!("zephyrvox-sdk-rt-it-{name}-{nanos}"))
}

fn spawn_test_runtime(
    name: &str,
) -> (
    std::path::PathBuf,
    client_core::runtime::RuntimeHandle,
    client_core::runtime::RuntimeChannels,
    Arc<MockHttpTransport>,
    Arc<MockWsConnector>,
) {
    let dir = unique_test_dir(name);
    let platform = PlatformBundle::for_testing(&dir);
    let http = Arc::new(MockHttpTransport::new());
    let ws = Arc::new(MockWsConnector::new());
    let cfg = SdkRuntimeConfig::new(platform)
        .with_worker_threads(2)
        .with_http_transport(Arc::clone(&http) as _)
        .with_ws_connector(Arc::clone(&ws) as _);
    let (runtime, channels) = SdkRuntime::spawn_with_config(cfg);
    (dir, runtime, channels, http, ws)
}

fn login_response_json(user_id: u64, username: &str, nickname: &str) -> serde_json::Value {
    json!({
        "access_token": "access-tok-1",
        "refresh_token": "refresh-tok-1",
        "access_expires_in_ms": 900_000,
        "access_expires_at": 2_000_000,
        "server_time": 1_100_000,
        "user": {
            "id": user_id.to_string(),
            "username": username,
            "nickname": nickname,
            "avatar": null
        }
    })
}

async fn complete_ws_handshake(
    ws_handle: &mut zephyrvox_testkit::MockWsHandle,
    control_id: sdk::ControlConnectionId,
    snapshot: &sdk::StateSnapshot,
) {
    ws_handle.send_ready(control_id, 900_000);
    // Cold-start SDK fetches `GET /api/v1/state/snapshot` first and sends `sync.hello` with that cursor.
    let hello = tokio::time::timeout(Duration::from_secs(5), ws_handle.recv_json())
        .await
        .expect("timed out waiting for sync.hello")
        .expect("ws stream closed before sync.hello")
        .expect("valid sync.hello json");
    assert_eq!(hello["type"], "sync.hello");
    let sync_id = hello["data"]["sync_id"].as_u64().unwrap_or(1);

    ws_handle.send_sync_complete(
        sync_id,
        &snapshot.cursor,
        snapshot.stream_epoch,
        snapshot.geid,
        snapshot.state_version,
    );
}

#[tokio::test]
async fn add_server_detects_protocol_mismatch_and_activation_mode() {
    let (dir, runtime, _channels, http, _ws) = spawn_test_runtime("probe");

    // 1. Incompatible protocol version -> saved profile with `ProtocolMismatch`.
    let mut bad_meta = fixtures::sample_metadata(9000);
    bad_meta.protocol_version = 2;
    http.enqueue_ok(200, &bad_meta);

    let card = ServerCard::parse("zephyrvox://127.0.0.1:8745?v=1").expect("parse card");
    let mismatch_profile = runtime
        .add_server(card.clone())
        .await
        .expect("add mismatch");
    assert_eq!(
        mismatch_profile.connection,
        ServerConnectionState::ProtocolMismatch { server_version: 2 }
    );

    // 2. Uninitialized server with closed registration -> `ActivationRequired` + `RegistrationMode::Closed`.
    let mut act_meta = fixtures::sample_metadata(9001);
    act_meta.server.name = "Fresh Guild".to_owned();
    act_meta.auth.activation_required = true;
    act_meta.auth.registration_mode = sdk::RegistrationMode::Closed;
    http.enqueue_ok(200, &act_meta);

    let fresh_profile = runtime.add_server(card).await.expect("add fresh");
    assert_eq!(fresh_profile.display_name, "Fresh Guild");
    assert_eq!(
        fresh_profile.connection,
        ServerConnectionState::ActivationRequired
    );
    assert_eq!(
        fresh_profile.auth_status.registration_mode,
        RegistrationMode::Closed
    );

    drop(runtime);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn tls_pin_mismatch_accept_updates_card_and_persists() {
    let (dir, runtime, _channels, http, _ws) = spawn_test_runtime("tls-pin");

    let expected_hex = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let actual_hex = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
    let expected_fp = sdk::Fingerprint::parse(expected_hex).expect("expected fp");
    let actual_fp = sdk::Fingerprint::parse(actual_hex).expect("actual fp");

    http.enqueue(Err(sdk::HttpError::TlsPinMismatch {
        expected: expected_fp,
        actual: actual_fp,
    }));

    let card = ServerCard::parse(&format!(
        "zephyrvoxs://127.0.0.1:8745?v=1&fp={expected_hex}"
    ))
    .expect("parse tls card");
    let profile = runtime
        .add_server(card)
        .await
        .expect("add server records fingerprint mismatch");
    assert_eq!(
        profile.connection,
        ServerConnectionState::FingerprintMismatch {
            expected: expected_hex.to_owned(),
            received: actual_hex.to_owned(),
        }
    );

    // Accepting the presented fingerprint updates the card, re-probes, and persists to servers.json.
    let mut ok_meta = fixtures::sample_metadata(9000);
    ok_meta.server.name = "Pinned Guild".to_owned();
    http.enqueue_ok(200, &ok_meta);

    let accepted = runtime
        .accept_presented_fingerprint(profile.id.clone())
        .await
        .expect("accept presented fingerprint");
    assert_eq!(accepted.display_name, "Pinned Guild");
    assert_eq!(accepted.connection, ServerConnectionState::Unauthenticated);
    assert_eq!(accepted.card.fingerprint.as_deref(), Some(actual_hex));

    let persisted_raw = std::fs::read_to_string(dir.join("config").join("servers.json"))
        .expect("read persisted servers.json");
    assert!(persisted_raw.contains(actual_hex));

    drop(runtime);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn login_snapshot_sync_paginated_list_412_and_logout() {
    let (dir, runtime, mut channels, http, ws) = spawn_test_runtime("login-rpc");
    let uid = sdk::Snowflake::new(1001).expect("uid");
    let cid = sdk::Snowflake::new(2001).expect("cid");
    let control_id =
        sdk::ControlConnectionId::parse_hex("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").expect("ctrl id");

    http.enqueue_ok(200, &fixtures::sample_metadata(9000));
    let card = ServerCard::parse("zephyrvox://127.0.0.1:8745?v=1").expect("parse card");
    let profile = runtime.add_server(card).await.expect("add server");
    runtime.set_active_server(&profile.id);

    // Prepare login + HTTP snapshot + WS session.
    let snapshot = fixtures::sample_snapshot(uid, cid);
    http.enqueue_ok(200, &login_response_json(1001, "alice", "Alice"));
    http.enqueue_ok(200, &snapshot);
    let mut ws_handle = ws.enqueue_session();

    let snap_for_ws = snapshot.clone();
    let ws_task = tokio::spawn(async move {
        complete_ws_handshake(&mut ws_handle, control_id, &snap_for_ws).await;
        ws_handle
    });

    runtime
        .login(profile.id.clone(), "alice".into(), "secret".into())
        .await
        .expect("login and sync");
    let _ws_handle = ws_task.await.expect("ws handshake task");

    let cached_snap = runtime
        .initial_snapshot(&profile.id)
        .expect("cached snapshot available after live sync");
    assert_eq!(cached_snap.self_state.id, SnowflakeId::new(1001));
    assert_eq!(cached_snap.self_state.nickname, "Alice");
    assert!(!cached_snap.local_device_id.is_empty());

    // Paginated `list_users` across 2 pages (`total = 3`).
    let make_user = |id: u64, name: &str| {
        json!({
            "id": id.to_string(),
            "username": name,
            "nickname": name,
            "avatar": null,
            "roles": ["member"],
            "banned": false,
            "last_login_at": null,
            "created_at": 1000
        })
    };
    http.enqueue_ok(
        200,
        &json!({
            "items": [make_user(1001, "alice"), make_user(1002, "bob")],
            "total": 3,
            "limit": 100,
            "offset": 0
        }),
    );
    http.enqueue_ok(
        200,
        &json!({
            "items": [make_user(1003, "carol")],
            "total": 3,
            "limit": 100,
            "offset": 2
        }),
    );
    let users = runtime
        .list_users(profile.id.clone())
        .await
        .expect("collect paginated users");
    assert_eq!(users.len(), 3);
    assert_eq!(users[2].username, "carol");

    // 412 PreconditionFailed maps to `AppError::PreconditionFailed`.
    http.enqueue_error(
        412,
        sdk::ErrorCode::RequestPreconditionFailed,
        "stale etag",
        false,
    );
    let err = runtime
        .update_group(
            profile.id.clone(),
            UpdateGroupInput {
                group_id: SnowflakeId::new(500),
                if_match: "\"group:500:1\"".into(),
                name: "Renamed".into(),
                position: 1,
                visibility: Visibility::Public,
            },
        )
        .await
        .expect_err("expected 412 precondition failed");
    assert_eq!(err, AppError::PreconditionFailed);

    // Logout clears snapshot and returns profile to `Unauthenticated`.
    http.enqueue(Ok(sdk::transport::http::HttpResponse {
        status: 204,
        headers: Vec::new(),
        body: bytes::Bytes::new(),
    }));
    runtime.logout(profile.id.clone()).await.expect("logout");
    assert!(runtime.initial_snapshot(&profile.id).is_none());

    // Confirm SnapshotUpdated(None) was emitted onto the ordered event channel.
    let mut saw_cleared = false;
    while let Some(ev) = channels.events.try_recv() {
        if matches!(ev, RuntimeEvent::SnapshotUpdated { snapshot: None, .. }) {
            saw_cleared = true;
        }
    }
    assert!(saw_cleared, "expected SnapshotUpdated(None) on logout");

    drop(runtime);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn voice_join_udp_handshake_speaker_telemetry_and_leave() {
    let (dir, runtime, mut channels, http, ws) = spawn_test_runtime("voice-udp");
    let uid = sdk::Snowflake::new(1001).expect("uid");
    let speaker_uid = sdk::Snowflake::new(1002).expect("speaker uid");
    let cid = sdk::Snowflake::new(2001).expect("cid");
    let control_id =
        sdk::ControlConnectionId::parse_hex("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb").expect("ctrl id");
    let voice_sid =
        sdk::VoiceSessionId::parse_hex("cccccccccccccccccccccccccccccccc").expect("voice sid");

    // 32 zero bytes in standard base64 for AES-256-GCM encrypted loopback UDP testing.
    let session_key = sdk::transport::voice::SessionKey::from_bytes([0_u8; 32]);
    let key_b64 = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
    let mut udp_peer = MockUdpVoicePeer::bind(voice_sid, Some(&session_key))
        .await
        .expect("bind mock udp peer");
    let udp_port = udp_peer.local_addr().port();

    http.enqueue_ok(200, &fixtures::sample_metadata(udp_port));
    let card = ServerCard::parse("zephyrvox://127.0.0.1:8745?v=1").expect("parse card");
    let profile = runtime.add_server(card).await.expect("add server");
    runtime.set_active_server(&profile.id);

    let snapshot = fixtures::sample_snapshot(uid, cid);
    http.enqueue_ok(200, &login_response_json(1001, "alice", "Alice"));
    http.enqueue_ok(200, &snapshot);
    let mut ws_handle = ws.enqueue_session();

    let snap_for_ws = snapshot.clone();
    let ws_task = tokio::spawn(async move {
        complete_ws_handshake(&mut ws_handle, control_id, &snap_for_ws).await;
        ws_handle
    });
    runtime
        .login(profile.id.clone(), "alice".into(), "secret".into())
        .await
        .expect("login");
    let mut ws_handle = ws_task.await.expect("ws ready");

    // Spawn WS responder for `voice.join` and UDP loopback handshake + media frame.
    let ws_responder = tokio::spawn(async move {
        let cmd = tokio::time::timeout(Duration::from_secs(5), ws_handle.recv_json())
            .await
            .expect("timed out waiting for voice.join")
            .expect("ws closed")
            .expect("valid json");
        assert_eq!(cmd["type"], "voice.join");
        let req_id = cmd["request_id"]
            .as_str()
            .expect("request_id string")
            .to_owned();
        ws_handle.send_json(&json!({
            "type": "command.ok",
            "request_id": req_id,
            "data": {
                "command_type": "voice.join",
                "action": "created",
                "channel_id": cid.to_string(),
                "voice_session_id": voice_sid.to_hex(),
                "encrypted": true,
                "key": key_b64,
                "max_payload": 1158,
                "expires_at": 9_999_999
            }
        }));
        ws_handle
    });

    let udp_task = tokio::spawn(async move {
        udp_peer
            .complete_handshake()
            .await
            .expect("complete ZVX1 UDP path handshake");
        udp_peer
            .send_media(sdk::StreamTypeId::MIC, 1, speaker_uid, b"fake-opus-frame")
            .await
            .expect("send s2c media");
        udp_peer
    });

    runtime
        .join_voice_channel(profile.id.clone(), SnowflakeId::new(2001))
        .await
        .expect("join voice channel");
    let mut ws_handle = ws_responder.await.expect("ws join ack");
    let _udp_peer = udp_task.await.expect("udp handshake & media");

    // Wait for debounced active-speaker `VoiceTelemetry` pushed over the watch channel.
    let telemetry: VoiceTelemetry = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let current = channels.telemetry.borrow_cloned();
            if current.speaking_users.contains(&SnowflakeId::new(1002)) {
                return current;
            }
            if channels.telemetry.changed().await.is_none() {
                panic!("telemetry channel closed unexpectedly");
            }
        }
    })
    .await
    .expect("timed out waiting for active speaker telemetry");
    assert_eq!(telemetry.server_id, profile.id);
    assert!(telemetry.speaking_users.contains(&SnowflakeId::new(1002)));

    // Respond to `voice.leave` cleanly.
    let leave_responder = tokio::spawn(async move {
        let cmd = tokio::time::timeout(Duration::from_secs(5), ws_handle.recv_json())
            .await
            .expect("timed out waiting for voice.leave")
            .expect("ws closed")
            .expect("valid json");
        assert_eq!(cmd["type"], "voice.leave");
        let req_id = cmd["request_id"]
            .as_str()
            .expect("request_id string")
            .to_owned();
        ws_handle.send_json(&json!({
            "type": "command.ok",
            "request_id": req_id,
            "data": { "command_type": "voice.leave" }
        }));
    });
    runtime
        .leave_voice_channel(profile.id.clone())
        .await
        .expect("leave voice");
    leave_responder.await.expect("ws leave ack");

    drop(runtime);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn auth_revoked_transitions_server_profile_and_clears_snapshot() {
    let (dir, runtime, mut channels, http, ws) = spawn_test_runtime("auth-revoked");
    let uid = sdk::Snowflake::new(1001).expect("uid");
    let cid = sdk::Snowflake::new(2001).expect("cid");
    let control_id =
        sdk::ControlConnectionId::parse_hex("dddddddddddddddddddddddddddddddd").expect("ctrl id");

    http.enqueue_ok(200, &fixtures::sample_metadata(9000));
    let card = ServerCard::parse("zephyrvox://127.0.0.1:8745?v=1").expect("parse card");
    let profile = runtime.add_server(card).await.expect("add server");
    runtime.set_active_server(&profile.id);

    let snapshot = fixtures::sample_snapshot(uid, cid);
    http.enqueue_ok(200, &login_response_json(1001, "alice", "Alice"));
    http.enqueue_ok(200, &snapshot);
    let mut ws_handle = ws.enqueue_session();

    let snap_for_ws = snapshot.clone();
    let ws_task = tokio::spawn(async move {
        complete_ws_handshake(&mut ws_handle, control_id, &snap_for_ws).await;
        ws_handle
    });
    runtime
        .login(profile.id.clone(), "alice".into(), "secret".into())
        .await
        .expect("login");
    let ws_handle = ws_task.await.expect("ws ready");

    ws_handle.send_auth_revoked(sdk::AuthRevokedReason::Kicked);

    // Wait for `ServersChanged` carrying `ServerConnectionState::Revoked(Kicked)`.
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(ev) = channels.events.recv().await {
            if let RuntimeEvent::ServersChanged(servers) = ev
                && servers.iter().any(|s| {
                    s.id == profile.id
                        && s.connection == ServerConnectionState::Revoked(AuthRevokedReason::Kicked)
                })
            {
                return;
            }
        }
        panic!("event stream closed before auth.revoked state update");
    })
    .await
    .expect("timed out waiting for auth.revoked transition");

    assert!(runtime.initial_snapshot(&profile.id).is_none());

    drop(runtime);
    let _ = std::fs::remove_dir_all(&dir);
}

#[derive(Default)]
struct FakeActivityDetector {
    tx: Mutex<Option<EventSender<ActivitySignal>>>,
    snap: Mutex<ActivitySnapshot>,
}

impl FakeActivityDetector {
    fn emit(&self, signal: ActivitySignal) {
        if let Some(tx) = self.tx.lock().expect("fake activity tx").as_ref() {
            tx.send(signal);
        }
    }
}

impl ActivityDetector for FakeActivityDetector {
    fn is_supported(&self) -> bool {
        true
    }

    fn start(&self, event_tx: EventSender<ActivitySignal>) -> Result<(), PlatformError> {
        *self.tx.lock().expect("fake activity tx") = Some(event_tx);
        Ok(())
    }

    fn snapshot(&self) -> ActivitySnapshot {
        self.snap.lock().expect("fake activity snap").clone()
    }

    fn shutdown(&self) {
        *self.tx.lock().expect("fake activity tx") = None;
    }
}

#[derive(Default)]
struct FakePowerMonitor {
    tx: Mutex<Option<EventSender<PowerNetworkEvent>>>,
}

impl FakePowerMonitor {
    fn emit(&self, ev: PowerNetworkEvent) {
        if let Some(tx) = self.tx.lock().expect("fake power tx").as_ref() {
            tx.send(ev);
        }
    }
}

impl PowerNetworkMonitor for FakePowerMonitor {
    fn is_supported(&self) -> bool {
        true
    }

    fn start(&self, event_tx: EventSender<PowerNetworkEvent>) -> Result<(), PlatformError> {
        *self.tx.lock().expect("fake power tx") = Some(event_tx);
        Ok(())
    }

    fn shutdown(&self) {
        *self.tx.lock().expect("fake power tx") = None;
    }
}

struct FakeDesktopCaptureEnumerator {
    windows: Mutex<Vec<DesktopAudioSourceEntry>>,
    tx: Mutex<Option<EventSender<Vec<DesktopAudioSourceEntry>>>>,
}

impl FakeDesktopCaptureEnumerator {
    fn new(windows: Vec<DesktopAudioSourceEntry>) -> Self {
        Self {
            windows: Mutex::new(windows),
            tx: Mutex::new(None),
        }
    }

    fn emit(&self, next: Vec<DesktopAudioSourceEntry>) {
        *self.windows.lock().expect("fake windows") = next.clone();
        if let Some(tx) = self.tx.lock().expect("fake capture tx").as_ref() {
            tx.send(next);
        }
    }
}

impl DesktopCaptureEnumerator for FakeDesktopCaptureEnumerator {
    fn capabilities(&self) -> DesktopCaptureCapabilities {
        DesktopCaptureCapabilities {
            system_loopback: true,
            per_app_loopback: true,
        }
    }

    fn primary_sources(&self) -> Vec<DesktopAudioSourceEntry> {
        vec![DesktopAudioSourceEntry::system_loopback()]
    }

    fn list_running_windows(&self) -> Result<Vec<DesktopAudioSourceEntry>, PlatformError> {
        Ok(self.windows.lock().expect("fake windows").clone())
    }

    fn start_watcher(
        &self,
        changes_tx: EventSender<Vec<DesktopAudioSourceEntry>>,
    ) -> Result<(), PlatformError> {
        *self.tx.lock().expect("fake capture tx") = Some(changes_tx);
        Ok(())
    }

    fn shutdown(&self) {
        *self.tx.lock().expect("fake capture tx") = None;
    }
}

async fn recv_presence_set(ws: &mut zephyrvox_testkit::MockWsHandle) -> serde_json::Value {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.recv())
            .await
            .expect("timed out waiting for presence.set")
            .expect("ws closed");
        match msg {
            sdk::transport::realtime::WebSocketMessage::Ping(payload) => {
                ws.send(sdk::transport::realtime::WebSocketMessage::Pong(payload));
            }
            sdk::transport::realtime::WebSocketMessage::Text(text) => {
                let frame: serde_json::Value =
                    serde_json::from_str(&text).expect("valid client json frame");
                if frame["type"] == "presence.set" {
                    let req_id = frame["request_id"].as_str().expect("request_id").to_owned();
                    ws.send_json(&json!({
                        "type": "command.ok",
                        "request_id": req_id,
                        "data": { "command_type": "presence.set", "command_id": "1" }
                    }));
                    return frame["data"].clone();
                }
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn multi_server_activity_sync_privacy_invisible_and_sleep_clear() {
    let dir = unique_test_dir("multi-presence");
    let fake_activity = Arc::new(FakeActivityDetector::default());
    let fake_power = Arc::new(FakePowerMonitor::default());

    let mut platform = PlatformBundle::for_testing(&dir);
    platform.activity = Arc::clone(&fake_activity) as _;
    platform.power = Arc::clone(&fake_power) as _;

    let http = Arc::new(MockHttpTransport::new());
    let ws = Arc::new(MockWsConnector::new());
    let cfg = SdkRuntimeConfig::new(platform)
        .with_worker_threads(2)
        .with_http_transport(Arc::clone(&http) as _)
        .with_ws_connector(Arc::clone(&ws) as _);
    let (runtime, _channels) = SdkRuntime::spawn_with_config(cfg);

    let uid = sdk::Snowflake::new(1001).expect("uid");
    let cid = sdk::Snowflake::new(2001).expect("cid");
    let snapshot = fixtures::sample_snapshot(uid, cid);

    // Register and sign into Server A and Server B.
    let card_a = ServerCard::parse("zephyrvox://127.0.0.1:8745?v=1").expect("card a");
    let card_b = ServerCard::parse("zephyrvox://127.0.0.1:8746?v=1").expect("card b");
    http.enqueue_ok(200, &fixtures::sample_metadata(9000));
    let srv_a = runtime.add_server(card_a).await.expect("add srv a");
    http.enqueue_ok(200, &fixtures::sample_metadata(9001));
    let srv_b = runtime.add_server(card_b).await.expect("add srv b");

    let ctrl_a =
        sdk::ControlConnectionId::parse_hex("11111111111111111111111111111111").expect("ctrl a");
    http.enqueue_ok(200, &login_response_json(1001, "alice", "Alice"));
    http.enqueue_ok(200, &snapshot);
    let mut ws_a = ws.enqueue_session();
    let snap_a = snapshot.clone();
    let hs_a = tokio::spawn(async move {
        complete_ws_handshake(&mut ws_a, ctrl_a, &snap_a).await;
        ws_a
    });
    runtime
        .login(srv_a.id.clone(), "alice".into(), "pw".into())
        .await
        .expect("login a");
    let mut ws_a = hs_a.await.expect("ws a ready");

    let ctrl_b =
        sdk::ControlConnectionId::parse_hex("22222222222222222222222222222222").expect("ctrl b");
    http.enqueue_ok(200, &login_response_json(1001, "alice", "Alice"));
    http.enqueue_ok(200, &snapshot);
    let mut ws_b = ws.enqueue_session();
    let snap_b = snapshot.clone();
    let hs_b = tokio::spawn(async move {
        complete_ws_handshake(&mut ws_b, ctrl_b, &snap_b).await;
        ws_b
    });
    runtime
        .login(srv_b.id.clone(), "alice".into(), "pw".into())
        .await
        .expect("login b");
    let mut ws_b = hs_b.await.expect("ws b ready");

    // 1. OS detects music playback -> both servers receive `"Midnight City - M83"` (`public`).
    fake_activity.emit(ActivitySignal::MediaChanged(Some(
        MediaListeningObservation {
            player_id: "spotify.exe".into(),
            display_name: "Midnight City - M83".into(),
            state: MediaPlaybackState::Playing,
        },
    )));
    let p_a1 = recv_presence_set(&mut ws_a).await;
    let p_b1 = recv_presence_set(&mut ws_b).await;
    assert_eq!(p_a1["activity"]["type"], "listening");
    assert_eq!(p_a1["activity"]["name"], "Midnight City - M83");
    assert_eq!(p_a1["activity"]["privacy"], "public");
    assert_eq!(p_b1["activity"]["type"], "listening");
    assert_eq!(p_b1["activity"]["name"], "Midnight City - M83");

    // 2. Toggle Server B privacy to `private` -> ONLY Server B pushes `privacy: "private"` immediately.
    runtime
        .set_activity_privacy(srv_b.id.clone(), ActivityPrivacy::Private)
        .await
        .expect("privacy b private");
    let p_b2 = recv_presence_set(&mut ws_b).await;
    assert_eq!(p_b2["activity"]["type"], "listening");
    assert_eq!(p_b2["activity"]["privacy"], "private");
    assert_eq!(
        runtime.initial_activity_privacy(&srv_b.id),
        ActivityPrivacy::Private
    );
    assert_eq!(
        runtime.initial_activity_privacy(&srv_a.id),
        ActivityPrivacy::Public
    );

    // 3. Toggle Server A status to `Invisible` (clears activity) then back to `Online` (restores activity).
    let (res_inv, p_a2) = tokio::join!(
        runtime.set_presence_status(srv_a.id.clone(), PresenceStatus::Invisible),
        recv_presence_set(&mut ws_a),
    );
    res_inv.expect("invisible a");
    assert_eq!(p_a2["status"], "invisible");
    assert!(p_a2["activity"].is_null());

    let (res_on, p_a3) = tokio::join!(
        runtime.set_presence_status(srv_a.id.clone(), PresenceStatus::Online),
        recv_presence_set(&mut ws_a),
    );
    res_on.expect("online a");
    assert_eq!(p_a3["status"], "online");
    assert_eq!(p_a3["activity"]["type"], "listening");
    assert_eq!(p_a3["activity"]["name"], "Midnight City - M83");
    assert_eq!(p_a3["activity"]["privacy"], "public");

    // Re-selecting the already-converged status resolves cleanly without redundant WS frames,
    // while `Offline` is rejected upfront.
    runtime
        .set_presence_status(srv_a.id.clone(), PresenceStatus::Online)
        .await
        .expect("idempotent online a");
    assert_eq!(
        runtime
            .set_presence_status(srv_a.id.clone(), PresenceStatus::Offline)
            .await,
        Err(AppError::InvalidInput)
    );

    // 4. Server A temporarily disconnects while game/music continues, then reconnects with an
    // empty server snapshot -> `last_synced_projection` triggers automatic re-sync on `Ready`.
    let mut ws_a_reconnected = ws.enqueue_session();
    drop(ws_a);
    let ctrl_a_re =
        sdk::ControlConnectionId::parse_hex("33333333333333333333333333333333").expect("ctrl a re");
    let snap_re = snapshot.clone();
    let hs_re = tokio::spawn(async move {
        complete_ws_handshake(&mut ws_a_reconnected, ctrl_a_re, &snap_re).await;
        ws_a_reconnected
    });
    // Trigger wake with music still playing in snapshot to simulate disconnect recovery + wake re-sync.
    *fake_activity.snap.lock().expect("fake snap") = ActivitySnapshot {
        foreground_game: None,
        background_games: Vec::new(),
        media_listening: Some(MediaListeningObservation {
            player_id: "spotify.exe".into(),
            display_name: "Midnight City - M83".into(),
            state: MediaPlaybackState::Playing,
        }),
        session_locked: false,
    };
    fake_power.emit(PowerNetworkEvent::SystemDidWake);
    let mut ws_a = hs_re.await.expect("reconnected ws a");
    let p_a_re = recv_presence_set(&mut ws_a).await;
    assert_eq!(p_a_re["status"], "online");
    assert_eq!(p_a_re["activity"]["type"], "listening");
    assert_eq!(p_a_re["activity"]["name"], "Midnight City - M83");
    assert_eq!(p_a_re["activity"]["privacy"], "public");

    // Server B also receives re-reconciled private activity after wake.
    let p_b_re = recv_presence_set(&mut ws_b).await;
    assert_eq!(p_b_re["activity"]["type"], "listening");
    assert_eq!(p_b_re["activity"]["privacy"], "private");

    // 5. System enters sleep -> best-effort clear sent to both live servers.
    fake_power.emit(PowerNetworkEvent::SystemWillSleep);
    let (p_a_sleep, p_b_sleep) =
        tokio::join!(recv_presence_set(&mut ws_a), recv_presence_set(&mut ws_b));
    assert!(p_a_sleep["activity"].is_null());
    assert!(p_b_sleep["activity"].is_null());

    drop(runtime);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn client_settings_persist_across_runtime_restarts() {
    let dir = unique_test_dir("settings-persist");

    let mut expected = ClientSettings {
        theme: ThemePreference::Light,
        locale: Some("zh-CN".to_owned()),
        close_window_behavior: CloseWindowBehavior::HideToTray,
        last_close_action: CloseWindowAction::HideToTray,
        active_server_id: Some("srv-saved".to_owned()),
        right_sidebar_open: false,
        ..ClientSettings::default()
    };
    expected.audio.input_device = "hw:mic-1".to_owned();
    expected.audio.output_device = "hw:out-1".to_owned();
    expected.audio.input_volume = 125.0;
    expected.audio.output_volume = 80.0;
    expected.audio.desktop_volume = 65.0;
    expected.audio.input_mode = LocalInputMode::PushToTalk;
    expected.audio.vad_threshold = 55.0;
    expected.audio.ptt_hotkey = "F13".to_owned();
    expected.audio.mute_hotkey = "Ctrl+Alt+M".to_owned();
    expected.audio.deafen_hotkey = "Ctrl+Alt+D".to_owned();
    expected.audio.opus_ptime_ms = 40;
    expected.audio.auto_overload_downgrade = false;
    expected.audio.ai_noise_suppression = true;
    expected.audio.aec_enabled = false;
    expected.audio.ns_enabled = false;
    expected.audio.agc_enabled = false;
    expected.audio.mute_state = LocalVoiceMuteState::SelfMuted;
    expected.set_user_audio(
        "srv-saved",
        SnowflakeId::new(42),
        LocalUserAudio {
            mic_volume: 145.0,
            desktop_volume: 30.0,
            mic_muted: true,
            desktop_muted: false,
        },
    );

    // Ephemeral capture state should be stripped when persisted.
    let mut to_save = expected.clone();
    to_save.audio.desktop_source = Some("system_loopback".to_owned());
    to_save.audio.local_desktop_audio_sharing = true;

    {
        let platform = PlatformBundle::for_testing(&dir);
        let (runtime, _channels) = SdkRuntime::spawn(platform);
        runtime.save_settings(to_save);
        runtime.flush_settings();
        drop(runtime);
    }

    {
        let platform = PlatformBundle::for_testing(&dir);
        let (runtime, _channels) = SdkRuntime::spawn(platform);
        let reloaded = runtime.initial_settings();
        assert_eq!(reloaded, expected);
        assert_eq!(reloaded.audio.desktop_source, None);
        assert!(!reloaded.audio.local_desktop_audio_sharing);
        drop(runtime);
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn avatar_upload_caches_and_fetch_avatar_serves_from_disk_cache() {
    let (dir, runtime, mut channels, http, ws) = spawn_test_runtime("avatar-flow");

    let mut meta = fixtures::sample_metadata(9010);
    meta.avatar_base_path = "/api/v1/avatars".to_owned();
    http.enqueue_ok(200, &meta);

    let card = ServerCard::parse("zephyrvox://127.0.0.1:8745?v=1").expect("parse card");
    let profile = runtime.add_server(card).await.expect("add server");
    assert_eq!(profile.metadata.avatar_base_path, "/api/v1/avatars");

    // Login + initial WS sync.
    let uid = sdk::Snowflake::new(100).expect("valid uid");
    let cid = sdk::Snowflake::new(200).expect("valid cid");
    let control_id = sdk::ControlConnectionId::from_bytes([7; 16]).expect("valid control id");
    let snap = fixtures::sample_snapshot(uid, cid);
    http.enqueue_ok(200, &login_response_json(100, "alice", "Alice"));
    http.enqueue_ok(200, &snap);
    let mut ws_handle = ws.enqueue_session();

    let server_id = profile.id.clone();
    let snap_for_ws = snap.clone();
    let ws_task = tokio::spawn(async move {
        complete_ws_handshake(&mut ws_handle, control_id, &snap_for_ws).await;
        ws_handle
    });
    runtime
        .login(server_id.clone(), "alice".into(), "pw".into())
        .await
        .expect("login succeeds");
    let _ws_handle = ws_task.await.expect("ws handshake task");

    // Enqueue avatar upload response and immediate post-upload cache warm GET response.
    let transcoded_jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F'];
    http.enqueue_ok(200, &json!({ "avatar": "777.jpg" }));
    http.enqueue(Ok(sdk::transport::http::HttpResponse {
        status: 200,
        headers: vec![("content-type".to_owned(), "image/jpeg".to_owned())],
        body: bytes::Bytes::from(transcoded_jpeg.clone()),
    }));

    // Upload a GIF with a non-ASCII source filename to verify format support & filename sanitization.
    let upload_input = AvatarUploadInput::from_bytes(
        Some(std::path::Path::new("我的头像.gif")),
        b"GIF89a\x01\x00\x01\x00".to_vec(),
    )
    .expect("gif upload input");
    assert_eq!(upload_input.filename, "avatar.gif");
    assert_eq!(upload_input.content_type, "image/gif");

    let uploaded_name = runtime
        .set_self_avatar(server_id.clone(), Some(upload_input))
        .await
        .expect("upload avatar");
    assert_eq!(uploaded_name.as_deref(), Some("777.jpg"));

    // Verify the final avatar upload progress event resets the bar to `None`.
    let mut last_progress: Option<Option<f32>> = None;
    while let Some(ev) = channels.events.try_recv() {
        if let RuntimeEvent::AvatarUploadProgress {
            server_id: sid,
            progress,
        } = ev
            && sid == server_id
        {
            last_progress = Some(progress);
        }
    }
    assert_eq!(last_progress, Some(None));

    // Subsequent `fetch_avatar` must hit the disk cache without consuming any HTTP response.
    let cached = runtime
        .fetch_avatar(server_id.clone(), "777.jpg".to_owned())
        .await
        .expect("fetch cached avatar");
    let AvatarAsset::File(cached_path) = cached else {
        panic!("expected cached AvatarAsset::File");
    };
    assert_eq!(
        std::fs::read(&cached_path).expect("read cached avatar"),
        transcoded_jpeg
    );

    // Deleting avatar succeeds and returns `None`.
    http.enqueue(Ok(sdk::transport::http::HttpResponse {
        status: 204,
        headers: Vec::new(),
        body: bytes::Bytes::new(),
    }));
    let deleted = runtime
        .set_self_avatar(server_id.clone(), None)
        .await
        .expect("delete avatar");
    assert_eq!(deleted, None);

    // Removing the server cleans up its cached avatar directory on disk.
    runtime
        .remove_server(server_id)
        .await
        .expect("remove server");
    assert!(!cached_path.exists());

    drop(runtime);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn desktop_capture_watcher_and_audio_settings_persist_across_restarts() {
    let dir = unique_test_dir("desktop-capture-persist");
    let win1 = DesktopAudioSourceEntry::application_window(
        "winproc:100",
        "YouTube - Google Chrome",
        "chrome.exe",
        true,
    );
    let win2 =
        DesktopAudioSourceEntry::application_window("winproc:200", "OBS 30.2", "obs64.exe", false);

    let fake_capture = Arc::new(FakeDesktopCaptureEnumerator::new(vec![win1.clone()]));
    let mut platform = PlatformBundle::for_testing(&dir);
    platform.desktop_capture = Arc::clone(&fake_capture) as _;

    let cfg = SdkRuntimeConfig::new(platform).with_worker_threads(1);
    let (runtime, mut channels) = SdkRuntime::spawn_with_config(cfg);

    assert_eq!(runtime.initial_running_windows(), vec![win1.clone()]);
    assert_eq!(
        runtime.initial_settings().audio.desktop_quick_sources,
        DesktopQuickSource::default_presets()
    );

    // Duplicate emission is ignored; real change arrives on RuntimeEvent::RunningAudioWindowsChanged.
    fake_capture.emit(vec![win1.clone()]);
    fake_capture.emit(vec![win1.clone(), win2.clone()]);
    let ev = tokio::time::timeout(Duration::from_secs(2), channels.events.recv())
        .await
        .expect("capture event timeout")
        .expect("event channel open");
    match ev {
        RuntimeEvent::RunningAudioWindowsChanged(list) => {
            assert_eq!(list, vec![win1.clone(), win2.clone()]);
        }
        other => panic!("expected RunningAudioWindowsChanged, got {other:?}"),
    }
    assert_eq!(runtime.initial_running_windows(), vec![win1, win2]);

    // Customize quick sources and set transient sharing flag, then drop runtime to flush disk.
    let mut updated_settings = runtime.initial_settings();
    updated_settings.audio.desktop_source = Some("winproc:200".into());
    updated_settings.audio.local_desktop_audio_sharing = true;
    updated_settings
        .audio
        .desktop_quick_sources
        .push(DesktopQuickSource {
            executable: "obs64.exe".into(),
            label: "OBS Studio".into(),
            kind: DesktopAudioSourceKind::ApplicationWindow,
        });
    runtime.save_settings(updated_settings);
    drop(runtime);

    // Cold-start a fresh runtime on the same directory and verify persisted quick sources & cleanup.
    let platform2 = PlatformBundle::for_testing(&dir);
    let (runtime2, _channels2) =
        SdkRuntime::spawn_with_config(SdkRuntimeConfig::new(platform2).with_worker_threads(1));
    let reloaded = runtime2.initial_settings().audio;
    assert!(!reloaded.local_desktop_audio_sharing);
    assert_eq!(reloaded.desktop_source, None);
    assert!(
        reloaded
            .desktop_quick_sources
            .iter()
            .any(|p| p.executable == "obs64.exe" && p.label == "OBS Studio")
    );

    drop(runtime2);
    let _ = std::fs::remove_dir_all(&dir);
}

struct FakeAudioDeviceEnumerator {
    inventory: Mutex<AudioDeviceInventory>,
    tx: Mutex<Option<EventSender<AudioDeviceInventory>>>,
}

impl FakeAudioDeviceEnumerator {
    fn new(inventory: AudioDeviceInventory) -> Self {
        Self {
            inventory: Mutex::new(inventory),
            tx: Mutex::new(None),
        }
    }

    fn emit(&self, next: AudioDeviceInventory) {
        *self.inventory.lock().expect("fake audio inv") = next.clone();
        if let Some(tx) = self.tx.lock().expect("fake audio tx").as_ref() {
            tx.send(next);
        }
    }
}

impl AudioDeviceEnumerator for FakeAudioDeviceEnumerator {
    fn is_supported(&self) -> bool {
        true
    }

    fn list_devices(&self) -> Result<AudioDeviceInventory, PlatformError> {
        Ok(self.inventory.lock().expect("fake audio inv").clone())
    }

    fn start_watcher(
        &self,
        changes_tx: EventSender<AudioDeviceInventory>,
    ) -> Result<(), PlatformError> {
        *self.tx.lock().expect("fake audio tx") = Some(changes_tx);
        Ok(())
    }

    fn shutdown(&self) {
        *self.tx.lock().expect("fake audio tx") = None;
    }
}

#[tokio::test]
async fn audio_device_inventory_initial_and_hotplug_diff_events() {
    let dir = unique_test_dir("audio-devices-hotplug");
    let default_in = AudioDeviceEntry {
        id: SYSTEM_DEFAULT_DEVICE_ID.to_string(),
        kind: AudioDeviceKind::SystemDefaultInput,
        raw_name: String::new(),
    };
    let default_out = AudioDeviceEntry {
        id: SYSTEM_DEFAULT_DEVICE_ID.to_string(),
        kind: AudioDeviceKind::SystemDefaultOutput,
        raw_name: String::new(),
    };
    let usb_mic = AudioDeviceEntry {
        id: "wasapi:{0.0.1.00000000}.{mic-1}".to_string(),
        kind: AudioDeviceKind::Hardware,
        raw_name: "USB Studio Mic".to_string(),
    };
    let headphones = AudioDeviceEntry {
        id: "wasapi:{0.0.0.00000000}.{spk-1}".to_string(),
        kind: AudioDeviceKind::Hardware,
        raw_name: "Headphones".to_string(),
    };

    let initial = AudioDeviceInventory {
        inputs: vec![default_in.clone(), usb_mic.clone()],
        outputs: vec![default_out.clone()],
    };
    let fake_devices = Arc::new(FakeAudioDeviceEnumerator::new(initial.clone()));
    let mut platform = PlatformBundle::for_testing(&dir);
    platform.audio_devices = Arc::clone(&fake_devices) as _;

    let cfg = SdkRuntimeConfig::new(platform).with_worker_threads(1);
    let (runtime, mut channels) = SdkRuntime::spawn_with_config(cfg);

    assert_eq!(runtime.initial_input_devices(), initial.inputs);
    assert_eq!(runtime.initial_output_devices(), initial.outputs);

    // Emit duplicate inventory -> neither InputDevicesChanged nor OutputDevicesChanged fires.
    fake_devices.emit(initial.clone());

    // Add output headphones while keeping inputs unchanged -> only OutputDevicesChanged fires.
    let updated = AudioDeviceInventory {
        inputs: vec![default_in.clone(), usb_mic.clone()],
        outputs: vec![default_out.clone(), headphones.clone()],
    };
    fake_devices.emit(updated.clone());

    let ev1 = tokio::time::timeout(Duration::from_secs(2), channels.events.recv())
        .await
        .expect("output event timeout")
        .expect("event channel open");
    match ev1 {
        RuntimeEvent::OutputDevicesChanged(devs) => assert_eq!(devs, updated.outputs),
        other => panic!("expected OutputDevicesChanged, got {other:?}"),
    }

    // Remove USB mic while keeping outputs unchanged -> only InputDevicesChanged fires and
    // initial_input_devices() reflects the updated snapshot.
    let unplugged = AudioDeviceInventory {
        inputs: vec![default_in.clone()],
        outputs: vec![default_out.clone(), headphones.clone()],
    };
    fake_devices.emit(unplugged.clone());

    let ev2 = tokio::time::timeout(Duration::from_secs(2), channels.events.recv())
        .await
        .expect("input event timeout")
        .expect("event channel open");
    match ev2 {
        RuntimeEvent::InputDevicesChanged(devs) => assert_eq!(devs, unplugged.inputs),
        other => panic!("expected InputDevicesChanged, got {other:?}"),
    }
    assert_eq!(runtime.initial_input_devices(), unplugged.inputs);
    assert_eq!(runtime.initial_output_devices(), unplugged.outputs);

    drop(runtime);
    let _ = std::fs::remove_dir_all(&dir);
}
