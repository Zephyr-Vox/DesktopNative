//! End-to-end integration tests verifying [`SdkRuntime`] against `zephyrvox-testkit`
//! (in-process HTTP, WebSocket, and loopback encrypted ZVX2 UDP voice peers).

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
use client_runtime::{SdkRuntime, SdkRuntimeConfig, StubAudioEngine};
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
        .with_audio_engine(Arc::new(StubAudioEngine))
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
            "auth_source": "local",
            "username": username,
            "nickname": nickname,
            "avatar": null,
            "avatar_hash": null
        }
    })
}

async fn complete_ws_handshake(
    ws_handle: &mut zephyrvox_testkit::MockWsHandle,
    control_id: sdk::ControlConnectionId,
    snapshot: &sdk::StateSnapshot,
) {
    ws_handle.send_ready(control_id, 900_000);
    let sub = tokio::time::timeout(Duration::from_secs(5), ws_handle.recv_json())
        .await
        .expect("timed out waiting for sync.subscribe")
        .expect("ws stream closed before sync.subscribe")
        .expect("valid sync.subscribe json");
    assert_eq!(sub["op"], "cmd");
    assert_eq!(sub["name"], "sync.subscribe");
    let cmd_id = sub["id"].as_str().expect("sync.subscribe id");

    ws_handle.send_sync_ok(
        cmd_id,
        &snapshot.server_id,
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
    let mut bad_meta = fixtures::sample_metadata();
    bad_meta.protocol_version = 99;
    http.enqueue_ok(200, &bad_meta);

    let card = ServerCard::parse("zephyrvox://127.0.0.1:8745?v=2").expect("parse card");
    let mismatch_profile = runtime
        .add_server(card.clone())
        .await
        .expect("add mismatch");
    assert_eq!(
        mismatch_profile.connection,
        ServerConnectionState::ProtocolMismatch { server_version: 99 }
    );

    // 2. Uninitialized server with disabled registration -> `ActivationRequired` + `RegistrationMode::Disabled`.
    let mut act_meta = fixtures::sample_metadata();
    if let Some(srv) = act_meta.default_server.as_mut() {
        srv.name = "Fresh Guild".to_owned();
    }
    act_meta.auth.activation_required = true;
    act_meta.auth.registration_mode = sdk::RegistrationMode::Disabled;
    http.enqueue_ok(200, &act_meta);

    let fresh_profile = runtime.add_server(card).await.expect("add fresh");
    assert_eq!(fresh_profile.display_name, "Fresh Guild");
    assert_eq!(
        fresh_profile.connection,
        ServerConnectionState::ActivationRequired
    );
    assert_eq!(
        fresh_profile.auth_status.registration_mode,
        RegistrationMode::Disabled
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
        "zephyrvoxs://127.0.0.1:8745?v=2&fp={expected_hex}"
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
    let mut ok_meta = fixtures::sample_metadata();
    if let Some(srv) = ok_meta.default_server.as_mut() {
        srv.name = "Pinned Guild".to_owned();
    }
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

    http.enqueue_ok(200, &fixtures::sample_metadata());
    let card = ServerCard::parse("zephyrvox://127.0.0.1:8745?v=2").expect("parse card");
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

    // Keyset-paginated `list_users` across 2 pages (`next_cursor` -> `null`).
    let make_user = |id: u64, name: &str| {
        json!({
            "id": id.to_string(),
            "auth_source": "local",
            "username": name,
            "nickname": name,
            "avatar": null,
            "avatar_hash": null,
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
            "next_cursor": "cursor_page_2"
        }),
    );
    http.enqueue_ok(
        200,
        &json!({
            "items": [make_user(1003, "carol")],
            "next_cursor": null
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

    http.enqueue_ok(200, &fixtures::sample_metadata());
    let card = ServerCard::parse("zephyrvox://127.0.0.1:8745?v=2").expect("parse card");
    let profile = runtime.add_server(card).await.expect("add server");
    runtime.set_active_server(&profile.id);

    let snapshot = fixtures::sample_snapshot(uid, cid);
    let server_id_sdk = snapshot.server_id.clone();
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
        assert_eq!(cmd["op"], "cmd");
        assert_eq!(cmd["name"], "voice.join");
        let cmd_id = cmd["id"].as_str().expect("id string").to_owned();
        ws_handle.send_command_ok(
            &cmd_id,
            "voice.join",
            Some(&server_id_sdk),
            &json!({
                "action": "created",
                "channel_id": cid.to_string(),
                "voice_session_id": voice_sid.to_hex(),
                "endpoint": { "host": "127.0.0.1", "port": udp_port },
                "encrypted": true,
                "key": key_b64,
                "max_payload": 1138,
                "self_muted": false,
                "self_deafened": false
            }),
        );
        ws_handle
    });

    let udp_task = tokio::spawn(async move {
        udp_peer
            .complete_handshake()
            .await
            .expect("complete ZVX2 UDP path handshake");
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
        assert_eq!(cmd["op"], "cmd");
        assert_eq!(cmd["name"], "voice.leave");
        let cmd_id = cmd["id"].as_str().expect("id string").to_owned();
        ws_handle.send_command_ok(
            &cmd_id,
            "voice.leave",
            Some(&fixtures::sample_server_id()),
            &json!({}),
        );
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

    http.enqueue_ok(200, &fixtures::sample_metadata());
    let card = ServerCard::parse("zephyrvox://127.0.0.1:8745?v=2").expect("parse card");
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

    ws_handle.send_auth_revoked(sdk::AuthRevokedReason::Banned);

    // Wait for `ServersChanged` carrying `ServerConnectionState::Revoked(Banned)`.
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(ev) = channels.events.recv().await {
            if let RuntimeEvent::ServersChanged(servers) = ev
                && servers.iter().any(|s| {
                    s.id == profile.id
                        && s.connection == ServerConnectionState::Revoked(AuthRevokedReason::Banned)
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn voice_kicked_evicts_voice_and_keeps_connection_ready_and_rejoinable() {
    let (dir, runtime, mut channels, http, ws) = spawn_test_runtime("voice-kicked");
    let uid = sdk::Snowflake::new(1001).expect("uid");
    let cid = sdk::Snowflake::new(2001).expect("cid");
    let control_id =
        sdk::ControlConnectionId::parse_hex("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb").expect("ctrl id");
    let voice_sid_1 =
        sdk::VoiceSessionId::parse_hex("cccccccccccccccccccccccccccccccc").expect("voice sid 1");
    let voice_sid_2 =
        sdk::VoiceSessionId::parse_hex("dddddddddddddddddddddddddddddddd").expect("voice sid 2");

    let session_key = sdk::transport::voice::SessionKey::from_bytes([0_u8; 32]);
    let mut udp_peer = MockUdpVoicePeer::bind(voice_sid_1, Some(&session_key))
        .await
        .expect("bind mock udp peer");
    let udp_port = udp_peer.local_addr().port();

    http.enqueue_ok(200, &fixtures::sample_metadata());
    let card = ServerCard::parse("zephyrvox://127.0.0.1:8745?v=2").expect("parse card");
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

    // 1. Outbound channel voice kick triggers POST /api/v2/servers/{server_id}/channels/{id}/members/{user_id}/kick.
    http.enqueue_ok(204, &json!({}));
    runtime
        .kick_channel_member(
            profile.id.clone(),
            SnowflakeId::new(2001),
            SnowflakeId::new(1002),
        )
        .await
        .expect("kick_channel_member HTTP call");
    assert!(http.recorded_requests().iter().any(|req| {
        format!("{:?}", req.method).eq_ignore_ascii_case("post")
            && req.url.path().ends_with("/channels/2001/members/1002/kick")
    }));

    // 2. Join voice locally, complete the initial UDP handshake, and confirm server authority projection.
    let udp_task = tokio::spawn(async move {
        udp_peer
            .complete_handshake()
            .await
            .expect("complete udp handshake");
        udp_peer
    });
    let join_responder = spawn_voice_join_responder(ws_handle, 2001, voice_sid_1, udp_port);
    runtime
        .join_voice_channel(profile.id.clone(), SnowflakeId::new(2001))
        .await
        .expect("join voice");
    let ws_handle = join_responder.await.expect("join responder");
    let _udp_peer = udp_task.await.expect("udp task");

    let authority_joined = sdk::VoiceAuthority {
        channel_id: cid,
        voice_session_id: voice_sid_1,
        voice_authority_generation: 1.into(),
        device_id: "desktop-test".to_owned(),
        state: sdk::VoiceAuthorityState::Attached {
            control_connection_id: control_id,
        },
    };
    ws_handle.send_state_event(&sdk::StateEvent {
        server_id: fixtures::sample_server_id(),
        geid: sdk::Geid::new(2),
        cursor: Some(sdk::Cursor::new("cursor_2").expect("cursor")),
        scope: sdk::Scope::Server,
        causation_id: None,
        ts: 2000,
        kind: sdk::StateEventKind::VoiceAuthorityUpdated {
            authority: Some(authority_joined),
            previous_voice_session_id: None,
            reason: sdk::VoiceAuthorityReason::Joined,
        },
    });

    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(ev) = channels.events.recv().await {
            if let RuntimeEvent::SnapshotUpdated {
                server_id,
                snapshot: Some(snap),
            } = ev
                && server_id == profile.id
                && snap.voice_stage == client_core::model::VoiceConnectionStage::Connected
                && snap.self_state.voice_authority.is_some()
            {
                return;
            }
        }
        panic!("event stream closed waiting for Connected voice stage");
    })
    .await
    .expect("timed out waiting for Connected voice stage");

    // 3. Server kicks local user from the voice channel: clears voice authority & stage while
    // keeping WS control session `Ready` (never transitioning to Revoked/Unauthenticated).
    ws_handle.send_state_event(&sdk::StateEvent {
        server_id: fixtures::sample_server_id(),
        geid: sdk::Geid::new(3),
        cursor: Some(sdk::Cursor::new("cursor_3").expect("cursor")),
        scope: sdk::Scope::Channel { id: cid },
        causation_id: None,
        ts: 2001,
        kind: sdk::StateEventKind::ChannelMemberLeft {
            user_id: uid,
            channel_id: cid,
        },
    });
    ws_handle.send_state_event(&sdk::StateEvent {
        server_id: fixtures::sample_server_id(),
        geid: sdk::Geid::new(4),
        cursor: Some(sdk::Cursor::new("cursor_4").expect("cursor")),
        scope: sdk::Scope::Server,
        causation_id: None,
        ts: 2002,
        kind: sdk::StateEventKind::VoiceAuthorityUpdated {
            authority: None,
            previous_voice_session_id: Some(voice_sid_1),
            reason: sdk::VoiceAuthorityReason::Kicked,
        },
    });

    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(ev) = channels.events.recv().await {
            match ev {
                RuntimeEvent::ServersChanged(servers) => {
                    if let Some(srv) = servers.iter().find(|s| s.id == profile.id) {
                        assert_ne!(
                            srv.connection,
                            ServerConnectionState::Unauthenticated,
                            "voice kick must not log user out"
                        );
                        assert!(
                            !matches!(srv.connection, ServerConnectionState::Revoked(_)),
                            "voice kick must not revoke auth session"
                        );
                    }
                }
                RuntimeEvent::SnapshotUpdated {
                    server_id,
                    snapshot: Some(snap),
                } if server_id == profile.id
                    && snap.self_state.voice_authority.is_none()
                    && snap.voice_stage
                        == client_core::model::VoiceConnectionStage::Disconnected =>
                {
                    return;
                }
                _ => {}
            }
        }
        panic!("event stream closed waiting for voice eviction snapshot");
    })
    .await
    .expect("timed out waiting for voice eviction snapshot");

    assert_eq!(
        runtime
            .initial_servers()
            .into_iter()
            .find(|s| s.id == profile.id)
            .expect("server present")
            .connection,
        ServerConnectionState::Ready
    );

    // 4. Immediately rejoin the same voice channel on the existing WS control session.
    let rejoin_responder = spawn_voice_join_responder(ws_handle, 2001, voice_sid_2, udp_port);
    runtime
        .join_voice_channel(profile.id.clone(), SnowflakeId::new(2001))
        .await
        .expect("immediate voice rejoin after kick must succeed");
    let _ws_handle = rejoin_responder.await.expect("rejoin responder");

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

    fn is_watching(&self) -> bool {
        self.tx.lock().expect("fake capture tx").is_some()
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
                if frame["op"] == "cmd" && frame["name"] == "presence.set" {
                    let cmd_id = frame["id"].as_str().expect("id").to_owned();
                    ws.send_command_ok(
                        &cmd_id,
                        "presence.set",
                        Some(&fixtures::sample_server_id()),
                        &json!({ "command_id": "1" }),
                    );
                    return frame["body"].clone();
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
        .with_audio_engine(Arc::new(StubAudioEngine))
        .with_worker_threads(2)
        .with_http_transport(Arc::clone(&http) as _)
        .with_ws_connector(Arc::clone(&ws) as _);
    let (runtime, _channels) = SdkRuntime::spawn_with_config(cfg);

    let uid = sdk::Snowflake::new(1001).expect("uid");
    let cid = sdk::Snowflake::new(2001).expect("cid");
    let snapshot = fixtures::sample_snapshot(uid, cid);

    // Register and sign into Server A and Server B.
    let card_a = ServerCard::parse("zephyrvox://127.0.0.1:8745?v=2").expect("card a");
    let card_b = ServerCard::parse("zephyrvox://127.0.0.1:8746?v=2").expect("card b");
    http.enqueue_ok(200, &fixtures::sample_metadata());
    let srv_a = runtime.add_server(card_a).await.expect("add srv a");
    http.enqueue_ok(200, &fixtures::sample_metadata());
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
    expected.audio.vad_threshold = -42.0;
    expected.audio.ptt_hotkey = "F13".to_owned();
    expected.audio.mute_hotkey = "Ctrl+Alt+M".to_owned();
    expected.audio.deafen_hotkey = "Ctrl+Alt+D".to_owned();
    expected.audio.opus_ptime_ms = 40;
    expected.audio.auto_overload_downgrade = false;
    expected.audio.ai_noise_suppression = client_core::model::LocalAiNoiseSuppressionMode::Off;
    expected.audio.aec_enabled = false;
    expected.audio.noise_suppression = client_core::model::LocalNoiseSuppressionLevel::High;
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
async fn avatar_upload_caches_and_fetch_media_serves_from_disk_cache() {
    let (dir, runtime, mut channels, http, ws) = spawn_test_runtime("avatar-flow");

    let mut meta = fixtures::sample_metadata();
    meta.media_base_url = "/api/v2/media".to_owned();
    http.enqueue_ok(200, &meta);

    let card = ServerCard::parse("zephyrvox://127.0.0.1:8745?v=2").expect("parse card");
    let profile = runtime.add_server(card).await.expect("add server");
    assert_eq!(profile.metadata.media_base_url, "/api/v2/media");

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

    // Enqueue avatar upload response (`UserAccount`) and immediate post-upload cache warm GET response.
    let transcoded_jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F'];
    http.enqueue_ok(
        200,
        &json!({
            "id": "100",
            "auth_source": "local",
            "username": "alice",
            "nickname": "Alice",
            "avatar": "777.jpg",
            "avatar_hash": null
        }),
    );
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

    // Subsequent `fetch_media` must hit the disk cache without consuming any HTTP response.
    let cached = runtime
        .fetch_media(server_id.clone(), "777.jpg".to_owned())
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
    let http = Arc::new(MockHttpTransport::new());
    let ws = Arc::new(MockWsConnector::new());
    let mut platform = PlatformBundle::for_testing(&dir);
    platform.desktop_capture = Arc::clone(&fake_capture) as _;

    let cfg = SdkRuntimeConfig::new(platform)
        .with_audio_engine(Arc::new(StubAudioEngine))
        .with_worker_threads(1)
        .with_http_transport(Arc::clone(&http) as _)
        .with_ws_connector(Arc::clone(&ws) as _);
    let (runtime, mut channels) = SdkRuntime::spawn_with_config(cfg);

    // Standby outside voice does NOT start OS window hooks or scan windows on cold boot.
    assert!(!fake_capture.is_watching());
    assert!(runtime.initial_running_windows().is_empty());
    assert_eq!(
        runtime.initial_settings().audio.desktop_quick_sources,
        DesktopQuickSource::default_presets()
    );

    // One-shot refresh (e.g. opening Voice Settings) populates running windows without starting
    // the persistent watcher.
    runtime.refresh_running_audio_windows();
    let ev = tokio::time::timeout(Duration::from_secs(2), channels.events.recv())
        .await
        .expect("one-shot refresh timeout")
        .expect("event channel open");
    match ev {
        RuntimeEvent::RunningAudioWindowsChanged(list) => assert_eq!(list, vec![win1.clone()]),
        other => panic!("expected RunningAudioWindowsChanged, got {other:?}"),
    }
    assert_eq!(runtime.initial_running_windows(), vec![win1.clone()]);
    assert!(!fake_capture.is_watching());

    // Joining a voice channel starts the live desktop capture watcher, forwards changes
    // (deduplicating identical lists), and leaving voice shuts the watcher down cleanly.
    let uid = sdk::Snowflake::new(1001).expect("uid");
    let cid = sdk::Snowflake::new(2001).expect("cid");
    let control_id = sdk::ControlConnectionId::parse_hex("fedcba9876543210fedcba9876543210")
        .expect("control id");
    let voice_sid =
        sdk::VoiceSessionId::parse_hex("0123456789abcdef0123456789abcdef").expect("voice sid");
    let session_key = sdk::transport::voice::SessionKey::from_bytes([0x42_u8; 32]);
    let key_b64 = "QkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkI=";
    let mut udp_peer = MockUdpVoicePeer::bind(voice_sid, Some(&session_key))
        .await
        .expect("bind loopback udp peer");
    let udp_port = udp_peer.local_addr().port();

    http.enqueue_ok(200, &fixtures::sample_metadata());
    let card = ServerCard::parse("zephyrvox://127.0.0.1:8745?v=2").expect("parse card");
    let profile = runtime.add_server(card).await.expect("add server");
    let snapshot = fixtures::sample_snapshot(uid, cid);
    let server_id_sdk = snapshot.server_id.clone();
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

    let ws_join_task = tokio::spawn(async move {
        let cmd = tokio::time::timeout(Duration::from_secs(5), ws_handle.recv_json())
            .await
            .expect("voice.join timeout")
            .expect("ws closed")
            .expect("valid json");
        assert_eq!(cmd["name"], "voice.join");
        let cmd_id = cmd["id"].as_str().expect("id").to_owned();
        ws_handle.send_command_ok(
            &cmd_id,
            "voice.join",
            Some(&server_id_sdk),
            &json!({
                "action": "created",
                "channel_id": cid.to_string(),
                "voice_session_id": voice_sid.to_hex(),
                "endpoint": { "host": "127.0.0.1", "port": udp_port },
                "encrypted": true,
                "key": key_b64,
                "max_payload": 1138,
                "self_muted": false,
                "self_deafened": false
            }),
        );
        ws_handle
    });
    let udp_task = tokio::spawn(async move {
        udp_peer.complete_handshake().await.expect("udp handshake");
        udp_peer
    });
    runtime
        .join_voice_channel(profile.id.clone(), SnowflakeId::new(2001))
        .await
        .expect("join voice");
    let mut ws_handle = ws_join_task.await.expect("ws join");
    let _udp_peer = udp_task.await.expect("udp ready");
    assert!(fake_capture.is_watching());

    // Duplicate emission is ignored; real change arrives on RuntimeEvent::RunningAudioWindowsChanged.
    fake_capture.emit(vec![win1.clone()]);
    fake_capture.emit(vec![win1.clone(), win2.clone()]);
    let updated_list = tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(ev) = channels.events.recv().await {
            if let RuntimeEvent::RunningAudioWindowsChanged(list) = ev {
                return list;
            }
        }
        panic!("event channel closed");
    })
    .await
    .expect("capture event timeout");
    assert_eq!(updated_list, vec![win1.clone(), win2.clone()]);
    assert_eq!(runtime.initial_running_windows(), vec![win1, win2]);

    // Leaving voice stops the desktop capture watcher cleanly.
    let ws_leave_task = tokio::spawn(async move {
        let cmd = tokio::time::timeout(Duration::from_secs(5), ws_handle.recv_json())
            .await
            .expect("voice.leave timeout")
            .expect("ws closed")
            .expect("valid json");
        assert_eq!(cmd["name"], "voice.leave");
        let cmd_id = cmd["id"].as_str().expect("id").to_owned();
        ws_handle.send_command_ok(
            &cmd_id,
            "voice.leave",
            Some(&fixtures::sample_server_id()),
            &json!({}),
        );
    });
    runtime
        .leave_voice_channel(profile.id.clone())
        .await
        .expect("leave voice");
    ws_leave_task.await.expect("ws leave");
    assert!(!fake_capture.is_watching());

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
        default_input_id: Some(usb_mic.id.clone()),
        default_output_id: None,
    };
    let fake_devices = Arc::new(FakeAudioDeviceEnumerator::new(initial.clone()));
    let spy_audio = Arc::new(SpyAudioEngine::default());
    let mut platform = PlatformBundle::for_testing(&dir);
    platform.audio_devices = Arc::clone(&fake_devices) as _;

    let cfg = SdkRuntimeConfig::new(platform)
        .with_audio_engine(Arc::clone(&spy_audio) as _)
        .with_worker_threads(1);
    let (runtime, mut channels) = SdkRuntime::spawn_with_config(cfg);

    assert_eq!(runtime.initial_input_devices(), initial.inputs);
    assert_eq!(runtime.initial_output_devices(), initial.outputs);

    // Emit duplicate inventory -> neither InputDevicesChanged nor OutputDevicesChanged fires.
    fake_devices.emit(initial.clone());

    // Add output headphones (becoming new OS default output) while keeping inputs unchanged ->
    // only OutputDevicesChanged fires and AudioEngine is notified of the default output switch.
    let updated = AudioDeviceInventory {
        inputs: vec![default_in.clone(), usb_mic.clone()],
        outputs: vec![default_out.clone(), headphones.clone()],
        default_input_id: Some(usb_mic.id.clone()),
        default_output_id: Some(headphones.id.clone()),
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

    // Remove USB mic (clearing OS default input) while keeping outputs unchanged ->
    // only InputDevicesChanged fires and AudioEngine is notified of the default input change.
    let unplugged = AudioDeviceInventory {
        inputs: vec![default_in.clone()],
        outputs: vec![default_out.clone(), headphones.clone()],
        default_input_id: None,
        default_output_id: Some(headphones.id.clone()),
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

    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    while spy_audio.default_device_changes().len() < 2 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        spy_audio.default_device_changes(),
        vec![(false, true), (true, false)]
    );

    drop(runtime);
    let _ = std::fs::remove_dir_all(&dir);
}

// ===========================================================================
// P0 Bug Reproduction & Regression Tests
// ===========================================================================

/// Spy [`client_runtime::AudioEngine`] recording every `attach_voice_session` call
/// and tracking the currently attached voice session ID.
#[derive(Default)]
struct SpyAudioEngine {
    attached: Mutex<Option<sdk::VoiceSessionId>>,
    history: Mutex<Vec<Option<sdk::VoiceSessionId>>>,
    default_changes: Mutex<Vec<(bool, bool)>>,
    recording_starts: Mutex<Vec<(String, String)>>,
}

impl SpyAudioEngine {
    fn current_session_id(&self) -> Option<sdk::VoiceSessionId> {
        *self.attached.lock().expect("spy attached mutex")
    }

    fn history(&self) -> Vec<Option<sdk::VoiceSessionId>> {
        self.history.lock().expect("spy history mutex").clone()
    }

    fn default_device_changes(&self) -> Vec<(bool, bool)> {
        self.default_changes
            .lock()
            .expect("spy default changes mutex")
            .clone()
    }

    fn recording_starts(&self) -> Vec<(String, String)> {
        self.recording_starts
            .lock()
            .expect("spy recording starts mutex")
            .clone()
    }
}

impl client_runtime::AudioEngine for SpyAudioEngine {
    fn apply_settings(&self, _settings: client_core::model::LocalAudioSettings) {}
    fn update_peer_mix(&self, _user_id: SnowflakeId, _audio: LocalUserAudio) {}
    fn on_os_default_device_changed(&self, input_changed: bool, output_changed: bool) {
        self.default_changes
            .lock()
            .expect("spy default changes mutex")
            .push((input_changed, output_changed));
    }
    fn attach_voice_session(&self, session: Option<sdk::VoiceSession>) {
        let sid = session.as_ref().map(sdk::VoiceSession::session_id);
        *self.attached.lock().expect("spy attached mutex") = sid;
        self.history.lock().expect("spy history mutex").push(sid);
    }
    fn start_recording(
        &self,
        server_name: String,
        channel_name: String,
        _timestamp_label: Option<String>,
    ) {
        self.recording_starts
            .lock()
            .expect("spy recording starts mutex")
            .push((server_name, channel_name));
    }
    fn start_desktop_capture(&self, _source_id: String) {}
    fn stop_desktop_capture(&self) {}
    fn shutdown(&self) {}
}

/// Helper: adds a server, logs in, completes WS handshake, and returns `(ServerProfile, MockWsHandle)`.
#[allow(clippy::too_many_arguments)]
async fn add_and_login_server(
    runtime: &client_core::runtime::RuntimeHandle,
    http: &MockHttpTransport,
    ws: &MockWsConnector,
    card_url: &str,
    user_id: u64,
    username: &str,
    channel_id: u64,
    control_hex: &str,
) -> (
    client_core::model::ServerProfile,
    zephyrvox_testkit::MockWsHandle,
) {
    let uid = sdk::Snowflake::new(user_id).expect("uid");
    let cid = sdk::Snowflake::new(channel_id).expect("cid");
    let control_id = sdk::ControlConnectionId::parse_hex(control_hex).expect("ctrl id");

    http.enqueue_ok(200, &fixtures::sample_metadata());
    let card = ServerCard::parse(card_url).expect("parse card");
    let profile = runtime.add_server(card).await.expect("add server");

    let snapshot = fixtures::sample_snapshot(uid, cid);
    http.enqueue_ok(200, &login_response_json(user_id, username, username));
    http.enqueue_ok(200, &snapshot);
    let mut ws_handle = ws.enqueue_session();

    let snap_for_ws = snapshot.clone();
    let ws_task = tokio::spawn(async move {
        complete_ws_handshake(&mut ws_handle, control_id, &snap_for_ws).await;
        ws_handle
    });
    runtime
        .login(profile.id.clone(), username.into(), "secret123".into())
        .await
        .expect("login");
    let ws_handle = ws_task.await.expect("ws ready");
    (profile, ws_handle)
}

/// Helper: responds to one `voice.join` command on `ws_handle` and returns the handle.
fn spawn_voice_join_responder(
    mut ws_handle: zephyrvox_testkit::MockWsHandle,
    channel_id: u64,
    voice_sid: sdk::VoiceSessionId,
    udp_port: u16,
) -> tokio::task::JoinHandle<zephyrvox_testkit::MockWsHandle> {
    let key_b64 = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
    tokio::spawn(async move {
        loop {
            let cmd = tokio::time::timeout(Duration::from_secs(5), ws_handle.recv_json())
                .await
                .expect("timed out waiting for voice.join")
                .expect("ws closed before voice.join")
                .expect("valid json");
            let cmd_id = cmd["id"].as_str().unwrap_or("1").to_owned();
            if cmd["name"] == "presence.set" {
                ws_handle.send_command_ok(
                    &cmd_id,
                    "presence.set",
                    Some(&fixtures::sample_server_id()),
                    &json!({ "command_id": "1" }),
                );
                continue;
            }
            assert_eq!(cmd["op"], "cmd");
            assert_eq!(cmd["name"], "voice.join");
            ws_handle.send_command_ok(
                &cmd_id,
                "voice.join",
                Some(&fixtures::sample_server_id()),
                &json!({
                    "action": "created",
                    "channel_id": channel_id.to_string(),
                    "voice_session_id": voice_sid.to_hex(),
                    "endpoint": { "host": "127.0.0.1", "port": udp_port },
                    "encrypted": true,
                    "key": key_b64,
                    "max_payload": 1138,
                    "self_muted": false,
                    "self_deafened": false
                }),
            );
            return ws_handle;
        }
    })
}

/// Helper: waits for a `voice.leave` command on `ws_handle` and acknowledges it.
async fn expect_voice_leave(
    ws_handle: &mut zephyrvox_testkit::MockWsHandle,
    timeout: Duration,
) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return false;
        }
        match tokio::time::timeout(remaining, ws_handle.recv_json()).await {
            Ok(Some(Ok(cmd))) => {
                let cmd_id = cmd["id"].as_str().unwrap_or("1").to_owned();
                if cmd["op"] == "cmd" && cmd["name"] == "voice.leave" {
                    ws_handle.send_command_ok(
                        &cmd_id,
                        "voice.leave",
                        Some(&fixtures::sample_server_id()),
                        &json!({}),
                    );
                    return true;
                }
                if cmd["op"] == "cmd" && cmd["name"] == "presence.set" {
                    ws_handle.send_command_ok(
                        &cmd_id,
                        "presence.set",
                        Some(&fixtures::sample_server_id()),
                        &json!({ "command_id": "1" }),
                    );
                }
            }
            _ => return false,
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn p0_shutdown_leaves_active_voice_before_closing() {
    let (dir, runtime, _channels, http, ws) = spawn_test_runtime("p0-shutdown-voice");
    let voice_sid =
        sdk::VoiceSessionId::parse_hex("aaaa1111aaaa1111aaaa1111aaaa1111").expect("voice sid");
    let session_key = sdk::transport::voice::SessionKey::from_bytes([0_u8; 32]);
    let mut udp_peer = MockUdpVoicePeer::bind(voice_sid, Some(&session_key))
        .await
        .expect("bind udp");
    let udp_port = udp_peer.local_addr().port();

    let (profile, ws_handle) = add_and_login_server(
        &runtime,
        &http,
        &ws,
        "zephyrvox://127.0.0.1:8745?v=2",
        1001,
        "alice",
        2001,
        "10101010101010101010101010101010",
    )
    .await;

    let ws_responder = spawn_voice_join_responder(ws_handle, 2001, voice_sid, udp_port);
    let udp_task = tokio::spawn(async move {
        let _ = udp_peer.complete_handshake().await;
        udp_peer
    });
    runtime
        .join_voice_channel(profile.id.clone(), SnowflakeId::new(2001))
        .await
        .expect("join voice");
    let mut ws_handle = ws_responder.await.expect("ws join ack");
    let _udp_peer = udp_task.await.expect("udp handshake");

    // Shutting down the runtime while in voice MUST send `voice.leave` over WS
    // before closing the connection so the server does not hold a 15s detached grace session.
    let leave_watcher =
        tokio::spawn(
            async move { expect_voice_leave(&mut ws_handle, Duration::from_secs(3)).await },
        );

    runtime.shutdown().await;
    let saw_leave = leave_watcher.await.expect("leave watcher");
    assert!(
        saw_leave,
        "expected runtime.shutdown() to send voice.leave before closing WS"
    );

    drop(runtime);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn p0_cold_start_clears_orphaned_detached_voice_for_same_device_only() {
    let device_id = "dev-local-crash-test-001";
    let stored_tokens = client_platform::StoredTokenPair {
        access_token: "access-tok-1".into(),
        refresh_token: "refresh-tok-1".into(),
        access_expires_in_ms: 900_000,
        access_expires_at: 9_999_999_999_000,
        server_time: 1_000_000,
    };

    let uid = sdk::Snowflake::new(1001).expect("uid");
    let cid = sdk::Snowflake::new(2001).expect("cid");
    let sid_same =
        sdk::VoiceSessionId::parse_hex("11112222333344445555666677778888").expect("sid 1");
    let sid_other =
        sdk::VoiceSessionId::parse_hex("88887777666655554444333322221111").expect("sid 2");

    let mut snap_same = fixtures::sample_snapshot(uid, cid);
    snap_same.state.self_state.voice_authority = Some(sdk::VoiceAuthority {
        channel_id: cid,
        voice_session_id: sid_same,
        voice_authority_generation: 1.into(),
        device_id: device_id.to_owned(),
        state: sdk::VoiceAuthorityState::Detached {
            detach_expires_at: 9_999_999,
        },
    });

    let mut snap_other = fixtures::sample_snapshot(uid, cid);
    snap_other.state.self_state.voice_authority = Some(sdk::VoiceAuthority {
        channel_id: cid,
        voice_session_id: sid_other,
        voice_authority_generation: 1.into(),
        device_id: "dev-another-phone-999".to_owned(),
        state: sdk::VoiceAuthorityState::Detached {
            detach_expires_at: 9_999_999,
        },
    });

    // Case 1: Same device detached orphan -> cold-start MUST issue `voice.leave`.
    let dir1 = unique_test_dir("p0-orphan-same");
    std::fs::create_dir_all(dir1.join("config")).expect("dir1");
    std::fs::write(
        dir1.join("config").join("servers.json"),
        serde_json::to_string_pretty(&json!({
            "version": 2,
            "device_id": device_id,
            "servers": [{
                "id": "srv-same-dev",
                "display_name": "Same Device Guild",
                "card": { "tls": false, "host": "127.0.0.1", "port": 8745, "base_path": "", "fingerprint": null, "server_id": null, "invite": null },
                "activity_privacy": "Public"
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    let plat1 = PlatformBundle::for_testing(&dir1);
    plat1
        .secrets
        .save_tokens("srv-same-dev", &stored_tokens)
        .unwrap();
    let http1 = Arc::new(MockHttpTransport::new());
    let ws1 = Arc::new(MockWsConnector::new());
    http1.enqueue_ok(200, &fixtures::sample_metadata());
    http1.enqueue_ok(200, &snap_same);
    let mut ws_handle1 = ws1.enqueue_session();
    let ctrl1 =
        sdk::ControlConnectionId::parse_hex("aaaa0000aaaa0000aaaa0000aaaa0000").expect("ctrl1");
    let snap1_clone = snap_same.clone();
    let hs1 = tokio::spawn(async move {
        complete_ws_handshake(&mut ws_handle1, ctrl1, &snap1_clone).await;
        expect_voice_leave(&mut ws_handle1, Duration::from_secs(2)).await
    });

    let cfg1 = SdkRuntimeConfig::new(plat1)
        .with_worker_threads(2)
        .with_http_transport(Arc::clone(&http1) as _)
        .with_ws_connector(Arc::clone(&ws1) as _);
    let (rt1, _ch1) = SdkRuntime::spawn_with_config(cfg1);
    let saw_same_leave = hs1.await.expect("hs1");
    assert!(
        saw_same_leave,
        "expected cold-start runtime to clear orphaned detached voice belonging to the SAME device_id"
    );
    drop(rt1);
    let _ = std::fs::remove_dir_all(&dir1);

    // Case 2: Different device detached voice -> MUST NOT issue `voice.leave`.
    let dir2 = unique_test_dir("p0-orphan-other");
    std::fs::create_dir_all(dir2.join("config")).expect("dir2");
    std::fs::write(
        dir2.join("config").join("servers.json"),
        serde_json::to_string_pretty(&json!({
            "version": 2,
            "device_id": device_id,
            "servers": [{
                "id": "srv-other-dev",
                "display_name": "Other Device Guild",
                "card": { "tls": false, "host": "127.0.0.1", "port": 8746, "base_path": "", "fingerprint": null, "server_id": null, "invite": null },
                "activity_privacy": "Public"
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    let plat2 = PlatformBundle::for_testing(&dir2);
    plat2
        .secrets
        .save_tokens("srv-other-dev", &stored_tokens)
        .unwrap();
    let http2 = Arc::new(MockHttpTransport::new());
    let ws2 = Arc::new(MockWsConnector::new());
    http2.enqueue_ok(200, &fixtures::sample_metadata());
    http2.enqueue_ok(200, &snap_other);
    let mut ws_handle2 = ws2.enqueue_session();
    let ctrl2 =
        sdk::ControlConnectionId::parse_hex("bbbb0000bbbb0000bbbb0000bbbb0000").expect("ctrl2");
    let snap2_clone = snap_other.clone();
    let hs2 = tokio::spawn(async move {
        complete_ws_handshake(&mut ws_handle2, ctrl2, &snap2_clone).await;
        expect_voice_leave(&mut ws_handle2, Duration::from_millis(400)).await
    });

    let cfg2 = SdkRuntimeConfig::new(plat2)
        .with_worker_threads(2)
        .with_http_transport(Arc::clone(&http2) as _)
        .with_ws_connector(Arc::clone(&ws2) as _);
    let (rt2, _ch2) = SdkRuntime::spawn_with_config(cfg2);
    let saw_other_leave = hs2.await.expect("hs2");
    assert!(
        !saw_other_leave,
        "must NOT clear detached voice owned by a DIFFERENT device_id"
    );
    drop(rt2);
    let _ = std::fs::remove_dir_all(&dir2);
}

#[tokio::test]
async fn p0_set_active_server_and_add_server_sync_snapshot_and_sync_state() {
    let (dir, runtime, mut channels, http, ws) = spawn_test_runtime("p0-multi-switch");

    let (srv_a, _ws_a) = add_and_login_server(
        &runtime,
        &http,
        &ws,
        "zephyrvox://127.0.0.1:8745?v=2",
        1001,
        "alice",
        2001,
        "11111111111111111111111111111111",
    )
    .await;
    let (srv_b, _ws_b) = add_and_login_server(
        &runtime,
        &http,
        &ws,
        "zephyrvox://127.0.0.1:8746?v=2",
        1002,
        "bob",
        2002,
        "22222222222222222222222222222222",
    )
    .await;

    // Drain prior events.
    while channels.events.try_recv().is_some() {}

    // Switching active server to Server A MUST emit SnapshotUpdated for Server A with Alice's snapshot.
    runtime.set_active_server(&srv_a.id);
    let mut saw_snap_a = false;
    let mut saw_sync_a = false;
    while let Some(ev) = channels.events.try_recv() {
        match ev {
            RuntimeEvent::SnapshotUpdated {
                server_id,
                snapshot: Some(snap),
            } if server_id == srv_a.id && snap.self_state.id == SnowflakeId::new(1001) => {
                saw_snap_a = true;
            }
            RuntimeEvent::InitialSyncChanged {
                server_id,
                syncing: false,
            } if server_id == srv_a.id => {
                saw_sync_a = true;
            }
            _ => {}
        }
    }
    assert!(
        saw_snap_a,
        "set_active_server must emit SnapshotUpdated for the target server"
    );
    assert!(
        saw_sync_a,
        "set_active_server must emit InitialSyncChanged for the target server"
    );

    // Adding a fresh unauthenticated Server C must focus it and emit SnapshotUpdated(None) for C.
    let mut meta_c = fixtures::sample_metadata();
    if let Some(srv) = meta_c.default_server.as_mut() {
        srv.name = "Guild C".to_owned();
    }
    http.enqueue_ok(200, &meta_c);
    let card_c = ServerCard::parse("zephyrvox://127.0.0.1:8747?v=2").expect("card c");
    let srv_c = runtime.add_server(card_c).await.expect("add srv c");

    let mut saw_snap_c_none = false;
    while let Some(ev) = channels.events.try_recv() {
        if let RuntimeEvent::SnapshotUpdated {
            server_id,
            snapshot: None,
        } = ev
            && server_id == srv_c.id
        {
            saw_snap_c_none = true;
        }
    }
    assert!(
        saw_snap_c_none,
        "add_server must emit SnapshotUpdated(None) for the newly added server"
    );

    // Switching back to Server B emits Bob's snapshot.
    runtime.set_active_server(&srv_b.id);
    let mut saw_snap_b = false;
    while let Some(ev) = channels.events.try_recv() {
        if let RuntimeEvent::SnapshotUpdated {
            server_id,
            snapshot: Some(snap),
        } = ev
            && server_id == srv_b.id
            && snap.self_state.id == SnowflakeId::new(1002)
        {
            saw_snap_b = true;
        }
    }
    assert!(
        saw_snap_b,
        "switching back to Server B must emit Bob's snapshot"
    );

    drop(runtime);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn p0_update_server_card_preserves_slot_on_probe_failure_and_clears_tokens_on_endpoint_change()
 {
    let dir = unique_test_dir("p0-update-card");
    let platform = PlatformBundle::for_testing(&dir);
    let secrets = Arc::clone(&platform.secrets);
    let http = Arc::new(MockHttpTransport::new());
    let ws = Arc::new(MockWsConnector::new());
    let cfg = SdkRuntimeConfig::new(platform)
        .with_audio_engine(Arc::new(StubAudioEngine))
        .with_worker_threads(2)
        .with_http_transport(Arc::clone(&http) as _)
        .with_ws_connector(Arc::clone(&ws) as _);
    let (runtime, _channels) = SdkRuntime::spawn_with_config(cfg);

    let (srv, _ws_handle) = add_and_login_server(
        &runtime,
        &http,
        &ws,
        "zephyrvox://127.0.0.1:8745?v=2",
        1001,
        "alice",
        2001,
        "33333333333333333333333333333333",
    )
    .await;
    assert!(runtime.initial_snapshot(&srv.id).is_some());
    assert!(secrets.load_tokens(&srv.id).unwrap().is_some());

    // 1. Editing to an unreachable endpoint must FAIL without overwriting the live slot, snapshot, or servers.json.
    http.enqueue(Err(sdk::HttpError::Transport("connection refused".into())));
    let bad_card = ServerCard::parse("zephyrvox://10.255.255.1:9999?v=2").expect("bad card");
    let err = runtime
        .update_server_card(srv.id.clone(), bad_card)
        .await
        .expect_err("probe failure should return Err");
    assert!(matches!(err, AppError::Network(_)));

    let intact_profile = runtime
        .initial_servers()
        .into_iter()
        .find(|s| s.id == srv.id)
        .expect("server still present");
    assert_eq!(
        intact_profile.card.host, "127.0.0.1",
        "failed update_server_card must NOT overwrite the existing card host"
    );
    assert_eq!(intact_profile.card.port, 8745);
    assert!(
        runtime.initial_snapshot(&srv.id).is_some(),
        "failed update_server_card must NOT wipe the live snapshot"
    );
    let persisted_raw = std::fs::read_to_string(dir.join("config").join("servers.json"))
        .expect("read servers.json");
    assert!(
        !persisted_raw.contains("10.255.255.1"),
        "failed update_server_card must NOT persist the unreachable host to servers.json"
    );

    // 2. Editing to a DIFFERENT reachable host MUST clear stored tokens so old credentials are never sent to the new host.
    let mut new_host_meta = fixtures::sample_metadata();
    if let Some(srv) = new_host_meta.default_server.as_mut() {
        srv.name = "Different Host Guild".to_owned();
    }
    http.enqueue_ok(200, &new_host_meta);
    let new_card = ServerCard::parse("zephyrvox://127.0.0.1:9998?v=2").expect("new card");
    let updated = runtime
        .update_server_card(srv.id.clone(), new_card)
        .await
        .expect("update to reachable new endpoint");
    assert_eq!(updated.card.port, 9998);
    assert_eq!(updated.connection, ServerConnectionState::Unauthenticated);
    assert!(
        secrets.load_tokens(&srv.id).unwrap().is_none(),
        "changing server endpoint MUST clear stored tokens so old credentials cannot leak to a new host"
    );

    drop(runtime);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn p0_cold_start_offline_and_terminal_close_do_not_hang_in_reconnecting() {
    // Part A: Persisted server with stored tokens whose initial probe fails must NOT hang in `Reconnecting`.
    let dir = unique_test_dir("p0-cold-offline");
    std::fs::create_dir_all(dir.join("config")).expect("config dir");
    std::fs::write(
        dir.join("config").join("servers.json"),
        serde_json::to_string_pretty(&json!({
            "version": 2,
            "device_id": "dev-offline-test",
            "servers": [{
                "id": "srv-offline",
                "display_name": "Offline Guild",
                "card": { "tls": false, "host": "127.0.0.1", "port": 8745, "base_path": "", "fingerprint": null, "server_id": null, "invite": null },
                "activity_privacy": "Public"
            }]
        }))
        .unwrap(),
    )
    .unwrap();

    let platform = PlatformBundle::for_testing(&dir);
    let stored_tokens = client_platform::StoredTokenPair {
        access_token: "access-tok-1".into(),
        refresh_token: "refresh-tok-1".into(),
        access_expires_in_ms: 900_000,
        access_expires_at: 9_999_999_999_000,
        server_time: 1_000_000,
    };
    platform
        .secrets
        .save_tokens("srv-offline", &stored_tokens)
        .unwrap();

    let http = Arc::new(MockHttpTransport::new());
    let ws = Arc::new(MockWsConnector::new());
    http.enqueue(Err(sdk::HttpError::Transport("network unreachable".into())));

    let cfg = SdkRuntimeConfig::new(platform)
        .with_audio_engine(Arc::new(StubAudioEngine))
        .with_worker_threads(2)
        .with_http_transport(Arc::clone(&http) as _)
        .with_ws_connector(Arc::clone(&ws) as _);
    let (runtime, mut channels) = SdkRuntime::spawn_with_config(cfg);

    // Wait for bootstrap probe to settle.
    let settled_conn = tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(ev) = channels.events.recv().await {
            if let RuntimeEvent::ServersChanged(servers) = ev
                && let Some(srv) = servers.into_iter().find(|s| s.id == "srv-offline")
                && srv.connection != ServerConnectionState::Syncing
            {
                return srv.connection;
            }
        }
        panic!("event channel closed before cold-start probe settled");
    })
    .await
    .expect("timed out waiting for cold-start probe failure");

    assert!(
        matches!(settled_conn, ServerConnectionState::Offline { .. }),
        "failed cold-start probe must transition to Offline, got {settled_conn:?}"
    );

    // Calling `runtime.reconnect` once the server becomes reachable MUST recover to `Ready`.
    let uid = sdk::Snowflake::new(1001).expect("uid");
    let cid = sdk::Snowflake::new(2001).expect("cid");
    let snap_re = fixtures::sample_snapshot(uid, cid);
    http.enqueue_ok(200, &fixtures::sample_metadata());
    http.enqueue_ok(200, &snap_re);
    let mut ws_re = ws.enqueue_session();
    let ctrl_re =
        sdk::ControlConnectionId::parse_hex("99999999999999999999999999999999").expect("ctrl re");
    let snap_re_clone = snap_re.clone();
    let hs_re = tokio::spawn(async move {
        complete_ws_handshake(&mut ws_re, ctrl_re, &snap_re_clone).await;
        ws_re
    });
    runtime
        .reconnect("srv-offline".to_owned())
        .await
        .expect("reconnect succeeds once server is reachable");
    let _ws_re = hs_re.await.expect("reconnected ws");
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(ev) = channels.events.recv().await {
            if let RuntimeEvent::ServersChanged(servers) = ev
                && servers
                    .iter()
                    .any(|s| s.id == "srv-offline" && s.connection == ServerConnectionState::Ready)
            {
                return;
            }
        }
        panic!("event channel closed before reconnect reached Ready");
    })
    .await
    .expect("timed out waiting for Ready after reconnect");

    drop(runtime);
    let _ = std::fs::remove_dir_all(&dir);

    // Part B: Terminal WS close (`1000 Normal`) must transition to `Offline` (NOT `Reconnecting`).
    let (dir2, rt2, mut ch2, http2, ws2) = spawn_test_runtime("p0-terminal-close");
    let (srv, ws_handle) = add_and_login_server(
        &rt2,
        &http2,
        &ws2,
        "zephyrvox://127.0.0.1:8745?v=2",
        1001,
        "alice",
        2001,
        "44444444444444444444444444444444",
    )
    .await;
    while ch2.events.try_recv().is_some() {}

    ws_handle.send(sdk::transport::realtime::WebSocketMessage::Close(Some((
        1000,
        "server shutting down".to_owned(),
    ))));

    let closed_conn = tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(ev) = ch2.events.recv().await {
            if let RuntimeEvent::ServersChanged(servers) = ev
                && let Some(s) = servers.into_iter().find(|s| s.id == srv.id)
                && s.connection != ServerConnectionState::Ready
            {
                return s.connection;
            }
        }
        panic!("event channel closed before terminal WS close settled");
    })
    .await
    .expect("timed out waiting for terminal WS close transition");

    assert!(
        matches!(closed_conn, ServerConnectionState::Offline { .. }),
        "terminal ClientEvent::Closed must transition to Offline, got {closed_conn:?}"
    );

    drop(rt2);
    let _ = std::fs::remove_dir_all(&dir2);
}

#[tokio::test]
async fn p0_multi_server_voice_ownership_isolates_detach_and_leaves_previous_on_switch() {
    let dir = unique_test_dir("p0-voice-ownership");
    let spy_audio = Arc::new(SpyAudioEngine::default());
    let platform = PlatformBundle::for_testing(&dir);
    let http = Arc::new(MockHttpTransport::new());
    let ws = Arc::new(MockWsConnector::new());
    let cfg = SdkRuntimeConfig::new(platform)
        .with_worker_threads(2)
        .with_audio_engine(Arc::clone(&spy_audio) as _)
        .with_http_transport(Arc::clone(&http) as _)
        .with_ws_connector(Arc::clone(&ws) as _);
    let (runtime, _channels) = SdkRuntime::spawn_with_config(cfg);

    let sid_a = sdk::VoiceSessionId::parse_hex("aaaa0000000000000000000000000001").expect("sid a");
    let sid_b = sdk::VoiceSessionId::parse_hex("bbbb0000000000000000000000000002").expect("sid b");
    let session_key = sdk::transport::voice::SessionKey::from_bytes([0_u8; 32]);
    let mut udp_a = MockUdpVoicePeer::bind(sid_a, Some(&session_key))
        .await
        .expect("bind udp a");
    let mut udp_b = MockUdpVoicePeer::bind(sid_b, Some(&session_key))
        .await
        .expect("bind udp b");

    let udp_a_port = udp_a.local_addr().port();
    let udp_b_port = udp_b.local_addr().port();

    let (srv_a, ws_a) = add_and_login_server(
        &runtime,
        &http,
        &ws,
        "zephyrvox://127.0.0.1:8745?v=2",
        1001,
        "alice",
        2001,
        "55555555555555555555555555555555",
    )
    .await;
    let (srv_b, ws_b) = add_and_login_server(
        &runtime,
        &http,
        &ws,
        "zephyrvox://127.0.0.1:8746?v=2",
        1002,
        "bob",
        2002,
        "66666666666666666666666666666666",
    )
    .await;
    let (srv_c, _ws_c) = add_and_login_server(
        &runtime,
        &http,
        &ws,
        "zephyrvox://127.0.0.1:8747?v=2",
        1003,
        "carol",
        2003,
        "77777777777777777777777777777777",
    )
    .await;

    // 1. Join voice on Server A.
    let join_a = spawn_voice_join_responder(ws_a, 2001, sid_a, udp_a_port);
    let udp_a_task = tokio::spawn(async move {
        let _ = udp_a.complete_handshake().await;
        udp_a
    });
    runtime
        .join_voice_channel(srv_a.id.clone(), SnowflakeId::new(2001))
        .await
        .expect("join voice a");
    let mut ws_a = join_a.await.expect("ws a join ack");
    let _udp_a = udp_a_task.await.expect("udp a");
    assert_eq!(spy_audio.current_session_id(), Some(sid_a));

    // 2. Logging out Server C (non-owner) MUST NOT detach Server A's active voice session.
    http.enqueue(Ok(sdk::transport::http::HttpResponse {
        status: 204,
        headers: Vec::new(),
        body: bytes::Bytes::new(),
    }));
    runtime.logout(srv_c.id.clone()).await.expect("logout c");
    assert_eq!(
        spy_audio.current_session_id(),
        Some(sid_a),
        "logging out a non-owning server MUST NOT detach the active voice server's AudioEngine session"
    );

    // 3. Joining voice on Server B MUST leave Server A's voice first and then attach Server B.
    let leave_a =
        tokio::spawn(async move { expect_voice_leave(&mut ws_a, Duration::from_secs(3)).await });
    let join_b = spawn_voice_join_responder(ws_b, 2002, sid_b, udp_b_port);
    let udp_b_task = tokio::spawn(async move {
        let _ = udp_b.complete_handshake().await;
        udp_b
    });
    runtime
        .join_voice_channel(srv_b.id.clone(), SnowflakeId::new(2002))
        .await
        .expect("join voice b");
    let _ws_b = join_b.await.expect("ws b join ack");
    let _udp_b = udp_b_task.await.expect("udp b");

    let left_a = leave_a.await.expect("leave a task");
    assert!(
        left_a,
        "joining voice on Server B MUST leave Server A's active voice first"
    );
    assert_eq!(spy_audio.current_session_id(), Some(sid_b));
    let _ = spy_audio.history();

    drop(runtime);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn p1_realtime_state_events_emit_targeted_admin_cache_invalidations() {
    let (dir, runtime, mut channels, http, ws) = spawn_test_runtime("p1-admin-invalidation");
    let (srv, ws_handle) = add_and_login_server(
        &runtime,
        &http,
        &ws,
        "zephyrvox://127.0.0.1:8745?v=2",
        1001,
        "alice",
        2001,
        "88888888888888888888888888888888",
    )
    .await;
    while channels.events.try_recv().is_some() {}

    let cid = sdk::Snowflake::new(2001).expect("cid");
    ws_handle.send_state_event(&sdk::StateEvent {
        server_id: fixtures::sample_server_id(),
        geid: sdk::Geid::new(10),
        cursor: None,
        scope: sdk::Scope::Channel { id: cid },
        causation_id: None,
        ts: 2_000_000,
        kind: sdk::StateEventKind::AccessUpdated {
            scope: sdk::Scope::Channel { id: cid },
            version: sdk::EntityVersion::new(2),
        },
    });
    ws_handle.send_state_event(&sdk::StateEvent {
        server_id: fixtures::sample_server_id(),
        geid: sdk::Geid::new(11),
        cursor: None,
        scope: sdk::Scope::Server,
        causation_id: None,
        ts: 2_000_100,
        kind: sdk::StateEventKind::ModerationUpdated {
            scope: sdk::Scope::Server,
            moderation_epoch: sdk::ModerationEpoch::new(2),
        },
    });

    let mut saw_acl = false;
    let mut saw_mutes = false;
    tokio::time::timeout(Duration::from_secs(3), async {
        while !(saw_acl && saw_mutes) {
            let Some(ev) = channels.events.recv().await else {
                panic!("event channel closed before admin invalidations arrived");
            };
            if let RuntimeEvent::AdminCacheInvalidated { server_id, targets } = ev
                && server_id == srv.id
            {
                if targets.contains(
                    &client_core::runtime::AdminCacheInvalidation::ChannelAccess(SnowflakeId::new(
                        2001,
                    )),
                ) {
                    saw_acl = true;
                }
                if targets.contains(&client_core::runtime::AdminCacheInvalidation::Mutes) {
                    saw_mutes = true;
                }
            }
        }
    })
    .await
    .expect("timed out waiting for AdminCacheInvalidated events");

    drop(runtime);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn p1_logout_clears_state_resiliently_and_invites_use_relative_duration_ms() {
    let (dir, runtime, mut channels, http, ws) = spawn_test_runtime("p1-duration-and-logout");
    let (srv, _ws_handle) = add_and_login_server(
        &runtime,
        &http,
        &ws,
        "zephyrvox://127.0.0.1:8746?v=2",
        1001,
        "alice",
        2001,
        "99999999999999999999999999999999",
    )
    .await;
    while channels.events.try_recv().is_some() {}

    // Protocol v2 create_invite sends relative `duration_ms` so clock skew cannot break expiry.
    http.enqueue_ok(
        201,
        &json!({
            "code": "INVITE-CAL",
            "invite": {
                "id": "555",
                "role_key": "member",
                "max_uses": 5,
                "uses_left": 5,
                "expires_at": 9_003_600_000_i64,
                "created_at": 9_000_000_000_i64
            }
        }),
    );
    let created = runtime
        .create_invite(
            srv.id.clone(),
            client_core::model::CreateInviteInput {
                role_key: "member".into(),
                uses: 5,
                expires_in_hours: Some(1),
            },
        )
        .await
        .expect("create invite");
    assert_eq!(created.code, "INVITE-CAL");

    let recorded = http.recorded_requests();
    let invite_req = recorded
        .iter()
        .rev()
        .find(|r| r.url.path().contains("/invites"))
        .expect("recorded create_invite HTTP request");
    let body_json: serde_json::Value =
        serde_json::from_slice(invite_req.body.as_deref().unwrap_or_default())
            .expect("invite body json");
    assert_eq!(body_json["duration_ms"], 3_600_000);
    assert_eq!(body_json["max_uses"], 5);
    assert!(body_json.get("expires_at").is_none());

    // Even when the remote `/auth/logout` HTTP request fails (e.g. server unreachable),
    // `runtime.logout` MUST still complete local cleanup and transition to `Unauthenticated`.
    http.enqueue_error(
        503,
        sdk::ErrorCode::ServerUnavailable,
        "server offline",
        true,
    );
    runtime
        .logout(srv.id.clone())
        .await
        .expect("resilient local logout should succeed even if remote revoke fails");
    assert!(
        runtime.initial_snapshot(&srv.id).is_none(),
        "snapshot must be cleared after logout"
    );
    let updated_profile = runtime
        .initial_servers()
        .into_iter()
        .find(|p| p.id == srv.id)
        .expect("server profile remains registered");
    assert_eq!(
        updated_profile.connection,
        ServerConnectionState::Unauthenticated
    );

    drop(runtime);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn voice_state_syncs_on_join_toggle_and_projects_remote_member_updates() {
    let (dir, runtime, mut channels, http, ws) = spawn_test_runtime("voice-state-sync");
    let sid = sdk::VoiceSessionId::parse_hex("dddddddddddddddddddddddddddddddd").expect("sid");
    let mut udp = MockUdpVoicePeer::bind(sid, None)
        .await
        .expect("bind mock udp peer");
    let udp_port = udp.local_addr().port();
    let (srv, mut ws_handle) = add_and_login_server(
        &runtime,
        &http,
        &ws,
        "zephyrvox://127.0.0.1:8747?v=2",
        1001,
        "alice",
        2001,
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    )
    .await;
    while channels.events.try_recv().is_some() {}

    // Pre-mute locally before joining voice so `voice.join` carries `self_muted: true`.
    let mut audio_cfg = runtime.initial_settings().audio;
    audio_cfg.mute_state = client_core::model::LocalVoiceMuteState::SelfMuted;
    runtime.send_audio_command(
        client_core::runtime::LocalAudioCommand::UpdateAudioSettings(audio_cfg.clone()),
    );

    let join_responder = tokio::spawn(async move {
        let mut saw_join_muted = false;
        while let Ok(Some(Ok(frame))) =
            tokio::time::timeout(Duration::from_secs(3), ws_handle.recv_json()).await
        {
            if frame["op"] == "cmd" && frame["name"] == "voice.join" {
                assert_eq!(frame["body"]["self_muted"], true);
                assert_eq!(frame["body"]["self_deafened"], false);
                saw_join_muted = true;
                let cmd_id = frame["id"].as_str().expect("id");
                ws_handle.send_command_ok(
                    cmd_id,
                    "voice.join",
                    Some(&fixtures::sample_server_id()),
                    &json!({
                        "action": "created",
                        "voice_session_id": sid.to_hex(),
                        "channel_id": "2001",
                        "endpoint": { "host": "127.0.0.1", "port": udp_port },
                        "encrypted": false,
                        "max_payload": 1154,
                        "self_muted": true,
                        "self_deafened": false
                    }),
                );
                break;
            }
        }
        assert!(saw_join_muted, "expected voice.join with self_muted=true");
        ws_handle
    });

    let udp_task = tokio::spawn(async move {
        let _ = udp.complete_handshake().await;
        udp
    });
    runtime
        .join_voice_channel(srv.id.clone(), SnowflakeId::new(2001))
        .await
        .expect("join voice");
    let mut ws_handle = join_responder.await.expect("join responder");
    let _udp = udp_task.await.expect("udp handshake");

    // Toggle deafen locally -> runtime reconciles via WS `voice.state.set`.
    audio_cfg.mute_state = client_core::model::LocalVoiceMuteState::DeafenedKeepMuted;
    runtime.send_audio_command(
        client_core::runtime::LocalAudioCommand::UpdateAudioSettings(audio_cfg),
    );

    let state_req = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let frame = ws_handle
                .recv_json()
                .await
                .expect("expected WS frame")
                .expect("valid json frame");
            if frame["op"] == "cmd" && frame["name"] == "voice.state.set" {
                break frame;
            }
        }
    })
    .await
    .expect("timed out waiting for voice.state.set");
    assert_eq!(state_req["body"]["self_muted"], true);
    assert_eq!(state_req["body"]["self_deafened"], true);
    ws_handle.send_command_ok(
        state_req["id"].as_str().expect("id"),
        "voice.state.set",
        Some(&fixtures::sample_server_id()),
        &json!({
            "self_muted": true,
            "self_deafened": true
        }),
    );

    // Incoming `channel.member.updated` for remote user 1002 updates snapshot's VoiceMembership.
    let cid = sdk::Snowflake::new(2001).expect("cid");
    let bob_id = sdk::Snowflake::new(1002).expect("bob");
    ws_handle.send_state_event(&sdk::StateEvent {
        server_id: fixtures::sample_server_id(),
        geid: sdk::Geid::new(30),
        cursor: None,
        scope: sdk::Scope::Channel { id: cid },
        causation_id: None,
        ts: 3_000_000,
        kind: sdk::StateEventKind::ChannelMemberUpdated(sdk::VoiceMembership {
            user_id: bob_id,
            channel_id: cid,
            joined_at: 2_999_000,
            muted: true,
            deafened: true,
        }),
    });

    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let Some(ev) = channels.events.recv().await else {
                panic!("event channel closed waiting for member update");
            };
            if let RuntimeEvent::SnapshotUpdated {
                server_id,
                snapshot: Some(snap),
            } = ev
                && server_id == srv.id
                && let Some(member) = snap.voice_membership(SnowflakeId::new(1002))
                && member.muted
                && member.deafened
            {
                break;
            }
        }
    })
    .await
    .expect("snapshot projected remote muted/deafened state");

    drop(runtime);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn unreachable_udp_voice_surfaces_error_clears_validating_and_sends_valid_leave() {
    let (dir, runtime, mut channels, http, ws) = spawn_test_runtime("voice-unreachable");
    let sid = sdk::VoiceSessionId::parse_hex("efefefefefefefefefefefefefefefef").expect("sid");
    // Bind a silent blackhole UDP socket that never answers PING/PATH_CHALLENGE.
    let blackhole = tokio::net::UdpSocket::bind("127.0.0.1:0")
        .await
        .expect("bind blackhole udp");
    let udp_port = blackhole.local_addr().expect("blackhole addr").port();

    let (srv, mut ws_handle) = add_and_login_server(
        &runtime,
        &http,
        &ws,
        "zephyrvox://127.0.0.1:8748?v=2",
        1001,
        "alice",
        2001,
        "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
    )
    .await;
    while channels.events.try_recv().is_some() {}

    let join_responder = tokio::spawn(async move {
        let frame = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let msg = ws_handle
                    .recv_json()
                    .await
                    .expect("expected WS frame")
                    .expect("valid json");
                if msg["op"] == "cmd" && msg["name"] == "voice.join" {
                    break msg;
                }
            }
        })
        .await
        .expect("timed out waiting for voice.join");
        let cmd_id = frame["id"].as_str().expect("id");
        ws_handle.send_command_ok(
            cmd_id,
            "voice.join",
            Some(&fixtures::sample_server_id()),
            &json!({
                "action": "created",
                "voice_session_id": sid.to_hex(),
                "channel_id": "2001",
                "endpoint": { "host": "127.0.0.1", "port": udp_port },
                "encrypted": false,
                "max_payload": 1154,
                "self_muted": false,
                "self_deafened": false
            }),
        );
        ws_handle
    });

    runtime
        .join_voice_channel(srv.id.clone(), SnowflakeId::new(2001))
        .await
        .expect("join voice");
    let mut ws_handle = join_responder.await.expect("join responder");

    // Wait for UDP validation timeout (~5s): runtime must surface AppError::VoiceUnreachable,
    // clear validating state, and automatically emit WS `voice.leave` with exact `voice_session_id`.
    let mut saw_unreachable_error = false;
    let mut saw_validating_cleared = false;
    tokio::time::timeout(Duration::from_secs(8), async {
        while !(saw_unreachable_error && saw_validating_cleared) {
            let Some(ev) = channels.events.recv().await else {
                panic!("event channel closed waiting for unreachable voice cleanup");
            };
            match ev {
                RuntimeEvent::BackgroundError {
                    server_id,
                    error: AppError::VoiceUnreachable,
                } if server_id == srv.id => {
                    saw_unreachable_error = true;
                }
                RuntimeEvent::VoicePathValidatingChanged {
                    server_id,
                    validating: false,
                } if server_id == srv.id => {
                    saw_validating_cleared = true;
                }
                _ => {}
            }
        }
    })
    .await
    .expect("expected VoiceUnreachable background error and validating=false");

    let leave_frame = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let msg = ws_handle
                .recv_json()
                .await
                .expect("expected auto voice.leave")
                .expect("valid json");
            if msg["op"] == "cmd" && msg["name"] == "voice.leave" {
                break msg;
            }
        }
    })
    .await
    .expect("timed out waiting for automatic voice.leave");
    assert_eq!(
        leave_frame["body"]["voice_session_id"],
        sid.to_hex(),
        "automatic voice.leave must carry the exact voice_session_id"
    );
    ws_handle.send_command_ok(
        leave_frame["id"].as_str().expect("id"),
        "voice.leave",
        Some(&fixtures::sample_server_id()),
        &json!({}),
    );

    // Snapshot must report Disconnected voice stage (never fake Connected).
    let snap = runtime
        .initial_snapshot(&srv.id)
        .expect("snapshot still present");
    assert_eq!(
        snap.voice_stage,
        client_core::model::VoiceConnectionStage::Disconnected
    );

    let _ = blackhole.local_addr();
    drop(runtime);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_recording_ignores_stale_or_detached_voice_channel_and_forwards_active_owner() {
    use client_core::runtime::LocalAudioCommand;

    let dir = unique_test_dir("start-recording-guard");
    let http = Arc::new(MockHttpTransport::new());
    let ws = Arc::new(MockWsConnector::new());
    let spy = Arc::new(SpyAudioEngine::default());
    let (runtime, _channels) = SdkRuntime::spawn_with_config(
        SdkRuntimeConfig::new(PlatformBundle::for_testing(&dir))
            .with_audio_engine(spy.clone())
            .with_worker_threads(2)
            .with_http_transport(http.clone())
            .with_ws_connector(ws.clone()),
    );

    let voice_sid =
        sdk::VoiceSessionId::parse_hex("dddd2222dddd2222dddd2222dddd2222").expect("voice sid");
    let session_key = sdk::transport::voice::SessionKey::from_bytes([0_u8; 32]);
    let udp_peer = MockUdpVoicePeer::bind(voice_sid, Some(&session_key))
        .await
        .expect("bind udp");
    let udp_port = udp_peer.local_addr().port();

    let (profile, ws_handle) = add_and_login_server(
        &runtime,
        &http,
        &ws,
        "zephyrvox://127.0.0.1:8759?v=2",
        1001,
        "alice",
        2001,
        "11111111111111111111111111111111",
    )
    .await;

    // 1. Before joining any voice channel, StartRecording must be ignored.
    runtime.send_audio_command(LocalAudioCommand::StartRecording {
        server_id: profile.id.clone(),
        channel_id: SnowflakeId::new(2001),
    });
    assert!(spy.recording_starts().is_empty());

    // 2. Join channel 2001.
    let ws_task = spawn_voice_join_responder(ws_handle, 2001, voice_sid, udp_port);
    runtime
        .join_voice_channel(profile.id.clone(), SnowflakeId::new(2001))
        .await
        .expect("join voice");
    let mut ws_handle = ws_task.await.expect("ws join ack");

    // 3. Stale channel ID or wrong server ID must be ignored.
    runtime.send_audio_command(LocalAudioCommand::StartRecording {
        server_id: profile.id.clone(),
        channel_id: SnowflakeId::new(9999),
    });
    runtime.send_audio_command(LocalAudioCommand::StartRecording {
        server_id: "other-server".into(),
        channel_id: SnowflakeId::new(2001),
    });
    assert!(spy.recording_starts().is_empty());

    // 4. Matching active `(server_id, channel_id)` must forward cleanly with labels.
    runtime.send_audio_command(LocalAudioCommand::StartRecording {
        server_id: profile.id.clone(),
        channel_id: SnowflakeId::new(2001),
    });
    let starts = spy.recording_starts();
    assert_eq!(starts.len(), 1);
    assert_eq!(starts[0].0, profile.display_name);
    assert!(!starts[0].1.is_empty());

    // 5. After leaving voice, StartRecording must once again be ignored.
    let leave_ack = tokio::spawn(async move {
        let _ = expect_voice_leave(&mut ws_handle, Duration::from_secs(3)).await;
        ws_handle
    });
    runtime
        .leave_voice_channel(profile.id.clone())
        .await
        .expect("leave voice");
    let _ws_handle = leave_ack.await.expect("leave ack");

    runtime.send_audio_command(LocalAudioCommand::StartRecording {
        server_id: profile.id.clone(),
        channel_id: SnowflakeId::new(2001),
    });
    assert_eq!(spy.recording_starts().len(), 1);

    drop(udp_peer);
    drop(runtime);
    let _ = std::fs::remove_dir_all(&dir);
}
