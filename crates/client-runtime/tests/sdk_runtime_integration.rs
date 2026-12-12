//! End-to-end integration tests verifying [`SdkRuntime`] against `zephyrvox-testkit`
//! (in-process HTTP, WebSocket, and loopback encrypted ZVX1 UDP voice peers).

use client_core::model::{
    AppError, AuthRevokedReason, RegistrationMode, ServerCard, ServerConnectionState, SnowflakeId,
    UpdateGroupInput, Visibility,
};
use client_core::runtime::{RuntimeEvent, VoiceTelemetry};
use client_platform::PlatformBundle;
use client_runtime::{SdkRuntime, SdkRuntimeConfig};
use serde_json::json;
use std::sync::Arc;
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
