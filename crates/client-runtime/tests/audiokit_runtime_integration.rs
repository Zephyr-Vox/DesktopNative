//! End-to-end audio integration tests exercising [`SdkRuntime`] wired to [`AudioKitEngine`] over
//! [`VirtualAudioHost`] and encrypted loopback ZVX2 UDP transport (`zephyrvox-testkit`).

use audiokit::backend::AudioEncoder as _;
use audiokit::{AudioFormat, ChannelLayout, PacketDuration};
use audiokit_codec_opus::{OpusConfig, OpusEncoder, OpusProfile};
use audiokit_engine::{AudioHost, EngineLifecycleState, VirtualAudioHost};
use audiokit_platform::ports::CaptureFlags;
use client_core::model::{
    LocalAudioSettings, LocalInputMode, LocalUserAudio, SYSTEM_LOOPBACK_SOURCE_ID, ServerCard,
    SnowflakeId, SoundCue,
};
use client_core::runtime::{LocalAudioCommand, RuntimeEvent};
use client_platform::PlatformBundle;
use client_runtime::{AudioEngine, AudioKitEngine, SdkRuntime, SdkRuntimeConfig};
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
    std::env::temp_dir().join(format!("zephyrvox-audiokit-rt-it-{name}-{nanos}"))
}

fn sine_mono(sample_rate: u32, frames: usize, freq_hz: f32, amp: f32) -> Vec<f32> {
    (0..frames)
        .map(|i| {
            let t = i as f32 / sample_rate as f32;
            (2.0 * std::f32::consts::PI * freq_hz * t).sin() * amp
        })
        .collect()
}

fn sine_stereo(sample_rate: u32, frames: usize, freq_hz: f32, amp: f32) -> Vec<f32> {
    let mut out = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let t = i as f32 / sample_rate as f32;
        let s = (2.0 * std::f32::consts::PI * freq_hz * t).sin() * amp;
        out.push(s);
        out.push(s * 0.8);
    }
    out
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

async fn connect_and_join_voice(
    name: &str,
    host: Arc<dyn AudioHost>,
    initial_audio: LocalAudioSettings,
) -> (
    std::path::PathBuf,
    client_core::runtime::RuntimeHandle,
    client_core::runtime::RuntimeChannels,
    Arc<AudioKitEngine>,
    String,
    zephyrvox_testkit::MockWsHandle,
    MockUdpVoicePeer,
) {
    let dir = unique_test_dir(name);
    let platform = PlatformBundle::for_testing(&dir);
    let http = Arc::new(MockHttpTransport::new());
    let ws = Arc::new(MockWsConnector::new());
    let engine = Arc::new(
        AudioKitEngine::new_with_host(host, initial_audio.clone())
            .expect("initialize AudioKitEngine"),
    );

    let cfg = SdkRuntimeConfig::new(platform)
        .with_audio_engine(Arc::clone(&engine) as _)
        .with_worker_threads(2)
        .with_http_transport(Arc::clone(&http) as _)
        .with_ws_connector(Arc::clone(&ws) as _);
    let (runtime, channels) = SdkRuntime::spawn_with_config(cfg);
    runtime.send_audio_command(LocalAudioCommand::UpdateAudioSettings(initial_audio));

    let voice_sid =
        sdk::VoiceSessionId::parse_hex("0123456789abcdef0123456789abcdef").expect("voice sid");
    let session_key = sdk::transport::voice::SessionKey::from_bytes([0x42_u8; 32]);
    let key_b64 = "QkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkI=";
    let mut udp_peer = MockUdpVoicePeer::bind(voice_sid, Some(&session_key))
        .await
        .expect("bind loopback udp peer");
    let udp_port = udp_peer.local_addr().port();

    let uid = sdk::Snowflake::new(1001).expect("uid");
    let cid = sdk::Snowflake::new(2001).expect("cid");
    let control_id = sdk::ControlConnectionId::parse_hex("fedcba9876543210fedcba9876543210")
        .expect("control id");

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

    // Verify standby before joining voice: no mic/playback open and zero denoise model resident.
    assert_eq!(
        engine.engine_telemetry().expect("telemetry").lifecycle,
        EngineLifecycleState::Standby
    );
    assert_eq!(engine.active_denoise_model_arch(), None);

    let ws_responder = tokio::spawn(async move {
        let cmd = tokio::time::timeout(Duration::from_secs(5), ws_handle.recv_json())
            .await
            .expect("timed out waiting for voice.join")
            .expect("ws closed")
            .expect("valid json");
        assert_eq!(cmd["op"], "cmd");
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
        udp_peer
            .complete_handshake()
            .await
            .expect("complete ZVX2 UDP handshake");
        udp_peer
    });

    runtime
        .join_voice_channel(profile.id.clone(), SnowflakeId::new(2001))
        .await
        .expect("join voice channel");
    let ws_handle = ws_responder.await.expect("ws join ack");
    let udp_peer = udp_task.await.expect("udp ready");

    // Wait until AudioKit enters Active duplex mode.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if engine.engine_telemetry().expect("telemetry").lifecycle
            == (EngineLifecycleState::Active { listen_only: false })
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        engine.engine_telemetry().expect("telemetry").lifecycle,
        EngineLifecycleState::Active { listen_only: false }
    );

    (
        dir, runtime, channels, engine, profile.id, ws_handle, udp_peer,
    )
}

#[tokio::test]
async fn audiokit_standby_cue_duplex_voice_local_speaking_and_peer_mute() {
    let virtual_host = Arc::new(VirtualAudioHost::new());

    // 1. Standby UI cue playback lazily opens virtual playback and outputs real audio.
    let dir = unique_test_dir("standby-cue");
    let platform = PlatformBundle::for_testing(&dir);
    let cue_engine = Arc::new(
        AudioKitEngine::new_with_host(
            Arc::clone(&virtual_host) as _,
            LocalAudioSettings::default(),
        )
        .expect("cue engine"),
    );
    let (cue_rt, _cue_ch) = SdkRuntime::spawn_with_config(
        SdkRuntimeConfig::new(platform)
            .with_audio_engine(Arc::clone(&cue_engine) as _)
            .with_worker_threads(1),
    );
    assert!(virtual_host.take_playback_egress().is_none());
    cue_rt.send_audio_command(LocalAudioCommand::PlaySoundCue(SoundCue::ChannelJoin));

    let mut cue_spk = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline && cue_spk.is_none() {
        cue_spk = virtual_host.take_playback_egress();
        if cue_spk.is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    let mut cue_spk = cue_spk.expect("PlaySoundCue should lazily open playback in Standby");
    let mut cue_audible = 0_usize;
    for _ in 0..40 {
        cue_spk.begin_callback();
        for _ in 0..480 {
            let f = cue_spk.next_frame(None);
            if f.samples[0].abs() > 0.005 || f.samples[1].abs() > 0.005 {
                cue_audible += 1;
            }
        }
        if cue_audible >= 100 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(8)).await;
    }
    assert!(
        cue_audible >= 100,
        "expected audible UI sound cue PCM in Standby, got {cue_audible}"
    );
    cue_rt.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);

    // 2. Full duplex voice session over encrypted UDP with Push-to-Talk + remote Opus decode.
    let duplex_host = Arc::new(VirtualAudioHost::new());
    let initial_audio = LocalAudioSettings {
        input_mode: LocalInputMode::PushToTalk,
        aec_enabled: false,
        noise_suppression: client_core::model::LocalNoiseSuppressionLevel::Off,
        agc_enabled: false,
        ..LocalAudioSettings::default()
    };
    let (dir, runtime, channels, engine, server_id, mut ws_handle, mut udp_peer) =
        connect_and_join_voice("duplex-voice", Arc::clone(&duplex_host) as _, initial_audio).await;
    runtime.send_audio_command(LocalAudioCommand::UpdateAudioSettings(LocalAudioSettings {
        input_mode: LocalInputMode::PushToTalk,
        aec_enabled: false,
        noise_suppression: client_core::model::LocalNoiseSuppressionLevel::Off,
        agc_enabled: false,
        ..LocalAudioSettings::default()
    }));
    runtime.send_audio_command(LocalAudioCommand::SetPushToTalkActive(true));

    let mut mic_in = duplex_host.take_mic_ingress().expect("virtual mic opened");
    let mut spk_out = duplex_host
        .take_playback_egress()
        .expect("virtual speaker opened");

    // Feed local mic tone and verify real encrypted C2S Opus packets arrive on UDP peer AND
    // local speaking lights up in `VoiceTelemetry.speaking_users`.
    let mic_tone = sine_mono(48_000, 480, 440.0, 0.35);
    let mut received_c2s_voice = 0_usize;
    let mut saw_local_speaking = false;
    let uplink_deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    while tokio::time::Instant::now() < uplink_deadline
        && (received_c2s_voice < 3 || !saw_local_speaking)
    {
        mic_in.begin_callback();
        for &s in &mic_tone {
            mic_in.push(&[s], None, CaptureFlags::default());
        }
        if let Ok(Ok((sdk::transport::voice::DecodedC2S::Media { media, .. }, _))) =
            tokio::time::timeout(Duration::from_millis(12), udp_peer.recv_c2s()).await
            && media.stream_type == sdk::StreamTypeId::MIC
            && !media.payload.is_empty()
        {
            received_c2s_voice += 1;
        }
        let telem = channels.telemetry.borrow_cloned();
        if telem.speaking_users.contains(&SnowflakeId::new(1001)) {
            saw_local_speaking = true;
        }
    }
    assert!(
        received_c2s_voice >= 3,
        "expected encoded Opus voice packets over UDP, got {received_c2s_voice}"
    );
    assert!(
        saw_local_speaking,
        "expected local user 1001 in VoiceTelemetry.speaking_users while transmitting"
    );

    // Push remote peer 1002 Opus packets at 20 ms, then dynamically switch mid-session to 40 ms
    // to verify RFC 6716 TOC inspection + automatic StreamEpoch re-registration.
    let peer_uid = sdk::Snowflake::new(1002).expect("peer uid");
    let mono_48k = AudioFormat::new(48_000, ChannelLayout::Mono).expect("mono 48k");
    let mut enc20 = OpusEncoder::new(
        mono_48k,
        PacketDuration::Ms20,
        OpusProfile::Voice,
        OpusConfig::default(),
        1200,
    )
    .expect("enc20");
    let mut enc40 = OpusEncoder::new(
        mono_48k,
        PacketDuration::Ms40,
        OpusProfile::Voice,
        OpusConfig::default(),
        1200,
    )
    .expect("enc40");
    let remote_tone_20 = sine_mono(48_000, 960, 520.0, 0.4);
    let remote_tone_40 = sine_mono(48_000, 1920, 620.0, 0.4);
    let mut opus_buf = vec![0_u8; 1200];

    let mut seq: u16 = 1;
    for _ in 0..8 {
        let len = enc20
            .encode_into(&remote_tone_20, &mut opus_buf)
            .expect("enc20");
        udp_peer
            .send_media(sdk::StreamTypeId::MIC, seq, peer_uid, &opus_buf[..len])
            .await
            .expect("send 20ms s2c");
        seq = seq.wrapping_add(1);
    }
    let mut audible_20 = 0_usize;
    for _ in 0..25 {
        spk_out.begin_callback();
        for _ in 0..480 {
            let f = spk_out.next_frame(None);
            if f.samples[0].abs() > 0.02 {
                audible_20 += 1;
            }
        }
        tokio::time::sleep(Duration::from_millis(8)).await;
    }
    assert!(
        audible_20 >= 100,
        "expected audible decoded 20 ms remote voice, got {audible_20}"
    );

    // Mid-session ptime change to 40 ms with ZVX2 explicit ptime_ms & stream_epoch bump.
    for _ in 0..6 {
        let len = enc40
            .encode_into(&remote_tone_40, &mut opus_buf)
            .expect("enc40");
        udp_peer
            .send_media_with_meta(
                sdk::StreamTypeId::MIC,
                sdk::CodecId::OPUS,
                40,
                2,
                seq,
                peer_uid,
                &opus_buf[..len],
            )
            .await
            .expect("send 40ms s2c");
        seq = seq.wrapping_add(1);
    }
    let mut audible_40 = 0_usize;
    for _ in 0..30 {
        spk_out.begin_callback();
        for _ in 0..480 {
            let f = spk_out.next_frame(None);
            if f.samples[0].abs() > 0.02 {
                audible_40 += 1;
            }
        }
        tokio::time::sleep(Duration::from_millis(8)).await;
    }
    assert!(
        audible_40 >= 100,
        "expected seamless remote 40 ms ptime switch decode, got {audible_40}"
    );

    // Locally mute remote peer 1002 and verify playback goes silent.
    runtime.send_audio_command(LocalAudioCommand::UpdateUserAudio {
        server_id: server_id.clone(),
        user_id: SnowflakeId::new(1002),
        audio: LocalUserAudio {
            mic_muted: true,
            ..LocalUserAudio::default()
        },
    });
    tokio::time::sleep(Duration::from_millis(30)).await;
    // Drain any pre-mute fade tail.
    for _ in 0..15 {
        spk_out.begin_callback();
        for _ in 0..480 {
            let _ = spk_out.next_frame(None);
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    for _ in 0..4 {
        let len = enc40
            .encode_into(&remote_tone_40, &mut opus_buf)
            .expect("enc40");
        udp_peer
            .send_media_with_meta(
                sdk::StreamTypeId::MIC,
                sdk::CodecId::OPUS,
                40,
                2,
                seq,
                peer_uid,
                &opus_buf[..len],
            )
            .await
            .expect("send muted s2c");
        seq = seq.wrapping_add(1);
    }
    let mut muted_peak = 0.0_f32;
    for _ in 0..15 {
        spk_out.begin_callback();
        for _ in 0..480 {
            let f = spk_out.next_frame(None);
            muted_peak = muted_peak.max(f.samples[0].abs()).max(f.samples[1].abs());
        }
        tokio::time::sleep(Duration::from_millis(6)).await;
    }
    assert!(
        muted_peak < 1e-3,
        "muted peer audio should be silent, peak={muted_peak}"
    );

    // Peer leaves (`remove_peer`) and later rejoins sending fresh packets: local mute must persist.
    engine.remove_peer(SnowflakeId::new(2002));
    tokio::time::sleep(Duration::from_millis(25)).await;
    for _ in 0..5 {
        let len = enc40
            .encode_into(&remote_tone_40, &mut opus_buf)
            .expect("enc40");
        udp_peer
            .send_media_with_meta(
                sdk::StreamTypeId::MIC,
                sdk::CodecId::OPUS,
                40,
                2,
                seq,
                peer_uid,
                &opus_buf[..len],
            )
            .await
            .expect("send rejoined muted s2c");
        seq = seq.wrapping_add(1);
    }
    let mut rejoin_muted_peak = 0.0_f32;
    for _ in 0..15 {
        spk_out.begin_callback();
        for _ in 0..480 {
            let f = spk_out.next_frame(None);
            rejoin_muted_peak = rejoin_muted_peak
                .max(f.samples[0].abs())
                .max(f.samples[1].abs());
        }
        tokio::time::sleep(Duration::from_millis(6)).await;
    }
    assert!(
        rejoin_muted_peak < 1e-3,
        "muted peer audio must remain silent after peer leave/rejoin, peak={rejoin_muted_peak}"
    );

    // Graceful leave returns AudioKit to Standby and clears local speaking.
    let leave_responder = tokio::spawn(async move {
        let cmd = tokio::time::timeout(Duration::from_secs(5), ws_handle.recv_json())
            .await
            .expect("voice.leave timeout")
            .expect("ws closed")
            .expect("json");
        assert_eq!(cmd["op"], "cmd");
        assert_eq!(cmd["name"], "voice.leave");
        let cmd_id = cmd["id"].as_str().unwrap().to_owned();
        ws_handle.send_command_ok(
            &cmd_id,
            "voice.leave",
            Some(&fixtures::sample_server_id()),
            &json!({}),
        );
    });
    runtime
        .leave_voice_channel(server_id)
        .await
        .expect("leave voice");
    leave_responder.await.expect("leave ack");

    let detach_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < detach_deadline
        && engine.engine_telemetry().expect("telemetry").lifecycle != EngineLifecycleState::Standby
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        engine.engine_telemetry().expect("telemetry").lifecycle,
        EngineLifecycleState::Standby
    );
    assert!(
        !channels
            .telemetry
            .borrow_cloned()
            .speaking_users
            .contains(&SnowflakeId::new(1001))
    );

    runtime.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn audiokit_desktop_capture_streams_type_2_and_reports_stop_and_invalid_source() {
    let host = Arc::new(VirtualAudioHost::new());
    let (dir, runtime, mut channels, engine, _server_id, _ws_handle, mut udp_peer) =
        connect_and_join_voice(
            "desktop-capture",
            Arc::clone(&host) as _,
            LocalAudioSettings::default(),
        )
        .await;

    // Platform bundle defaults use StubDesktopCaptureEnumerator (unsupported), so runtime gates
    // desktop sharing off in the UI even though VirtualAudioHost itself supports loopback.
    assert!(engine.desktop_capture_supported());
    assert!(!runtime.desktop_audio_supported());

    // 1. Invalid source immediately emits DesktopAudioStopped with a diagnostic reason.
    runtime.send_audio_command(LocalAudioCommand::StartDesktopAudio {
        source_id: "unsupported:source".into(),
    });
    let invalid_reason = tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(ev) = channels.events.recv().await {
            if let RuntimeEvent::DesktopAudioStopped { reason } = ev {
                return reason;
            }
        }
        panic!("event channel closed");
    })
    .await
    .expect("timed out waiting for invalid source DesktopAudioStopped");
    assert!(
        invalid_reason.is_some(),
        "invalid desktop source must report a reason"
    );

    // 2. Valid system_loopback opens virtual desktop capture and sends StreamTypeId::DESKTOP_AUDIO.
    runtime.send_audio_command(LocalAudioCommand::StartDesktopAudio {
        source_id: SYSTEM_LOOPBACK_SOURCE_ID.to_owned(),
    });
    let mut desk_in = None;
    let open_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < open_deadline && desk_in.is_none() {
        desk_in = host.take_desktop_ingress();
        if desk_in.is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    let mut desk_in = desk_in.expect("desktop loopback ingress opened");

    let stereo_tone = sine_stereo(48_000, 480, 660.0, 0.3);
    let mut received_desktop_pkts = 0_usize;
    let send_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < send_deadline && received_desktop_pkts < 3 {
        desk_in.begin_callback();
        for frame in stereo_tone.as_chunks::<2>().0 {
            desk_in.push(frame, None, CaptureFlags::default());
        }
        if let Ok(Ok((sdk::transport::voice::DecodedC2S::Media { media, .. }, _))) =
            tokio::time::timeout(Duration::from_millis(12), udp_peer.recv_c2s()).await
            && media.stream_type == sdk::StreamTypeId::DESKTOP_AUDIO
            && !media.payload.is_empty()
        {
            received_desktop_pkts += 1;
        }
    }
    assert!(
        received_desktop_pkts >= 3,
        "expected encoded desktop Opus packets on stream type 2, got {received_desktop_pkts}"
    );

    // 3. Explicit StopDesktopAudio emits DesktopAudioStopped { reason: None }.
    runtime.send_audio_command(LocalAudioCommand::StopDesktopAudio);
    let stop_reason = tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(ev) = channels.events.recv().await {
            if let RuntimeEvent::DesktopAudioStopped { reason } = ev {
                return reason;
            }
        }
        panic!("event channel closed");
    })
    .await
    .expect("timed out waiting for StopDesktopAudio event");
    assert_eq!(stop_reason, None);

    runtime.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn ptt_state_does_not_leak_from_vad_and_input_level_meter_updates_live() {
    let host = Arc::new(VirtualAudioHost::new());
    let vad_audio = LocalAudioSettings {
        input_mode: LocalInputMode::Vad,
        vad_threshold: -36.0,
        aec_enabled: false,
        noise_suppression: client_core::model::LocalNoiseSuppressionLevel::Moderate,
        agc_enabled: false,
        ..LocalAudioSettings::default()
    };
    let (dir, runtime, channels, _engine, _server_id, _ws, _udp) =
        connect_and_join_voice("ptt-isolation", Arc::clone(&host) as _, vad_audio.clone()).await;

    let mut mic_in = host.take_mic_ingress().expect("virtual mic opened");
    let mut spk_out = host.take_playback_egress().expect("virtual speaker opened");

    // 1. Pressing PTT while in VAD mode must NOT arm PTT state or leak into PushToTalk later.
    runtime.send_audio_command(LocalAudioCommand::SetPushToTalkActive(true));
    let mut ptt_audio = vad_audio.clone();
    ptt_audio.input_mode = LocalInputMode::PushToTalk;
    runtime.send_audio_command(LocalAudioCommand::UpdateAudioSettings(ptt_audio.clone()));

    let tone = sine_mono(48_000, 480, 440.0, 0.25);
    let mut saw_level = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline && !saw_level {
        mic_in.begin_callback();
        for &s in &tone {
            mic_in.push(&[s], None, CaptureFlags::default());
        }
        spk_out.begin_callback();
        for _ in 0..480 {
            let _ = spk_out.next_frame(None);
        }
        let telem = channels.telemetry.borrow_cloned();
        if telem.local_input_dbfs.is_some_and(|db| db > -30.0) {
            saw_level = true;
        }
        assert!(
            !telem.speaking_users.contains(&SnowflakeId::new(1001)),
            "stale PTT press from VAD mode leaked into PushToTalk and triggered local speaking"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        saw_level,
        "expected VoiceTelemetry.local_input_dbfs to report live microphone RMS level, got {:?}",
        channels.telemetry.borrow_cloned().local_input_dbfs
    );

    // 2. Activating PTT in PushToTalk mode lights up speaking, and switching back to VAD
    //    (with silent input) clears speaking cleanly.
    runtime.send_audio_command(LocalAudioCommand::SetPushToTalkActive(true));
    let speak_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < speak_deadline
        && !channels
            .telemetry
            .borrow_cloned()
            .speaking_users
            .contains(&SnowflakeId::new(1001))
    {
        mic_in.begin_callback();
        for &s in &tone {
            mic_in.push(&[s], None, CaptureFlags::default());
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        channels
            .telemetry
            .borrow_cloned()
            .speaking_users
            .contains(&SnowflakeId::new(1001)),
        "expected local user speaking while PushToTalk is held"
    );

    runtime.send_audio_command(LocalAudioCommand::SetPushToTalkActive(false));
    let clear_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < clear_deadline
        && channels
            .telemetry
            .borrow_cloned()
            .speaking_users
            .contains(&SnowflakeId::new(1001))
    {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(
        !channels
            .telemetry
            .borrow_cloned()
            .speaking_users
            .contains(&SnowflakeId::new(1001)),
        "releasing PushToTalk must clear local speaking in VoiceTelemetry"
    );

    runtime.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn auto_ai_noise_suppression_loads_on_demand_hot_switches_and_releases_on_standby() {
    use audiokit_engine::ModelArch;
    use client_core::model::{LocalAiNoiseSuppressionMode, LocalNoiseSuppressionLevel};

    let host = Arc::new(VirtualAudioHost::new());
    let mut audio = LocalAudioSettings {
        input_mode: LocalInputMode::PushToTalk,
        aec_enabled: false,
        agc_enabled: false,
        ..LocalAudioSettings::default()
    };
    audio.set_ai_noise_suppression(LocalAiNoiseSuppressionMode::Auto);
    assert_eq!(audio.noise_suppression, LocalNoiseSuppressionLevel::Off);

    // `connect_and_join_voice` asserts Standby has zero resident denoise weights prior to join.
    let (dir, runtime, _channels, engine, server_id, mut ws_handle, _udp) =
        connect_and_join_voice("auto-ai-ns", Arc::clone(&host) as _, audio).await;

    let mut mic_in = host.take_mic_ingress().expect("virtual mic opened");
    let tone = sine_mono(48_000, 480, 440.0, 0.25);
    runtime.send_audio_command(LocalAudioCommand::SetPushToTalkActive(true));

    // 1. Outside games: Auto dynamically loads DeepFilterNet3-LL and processes audio cleanly.
    let load_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < load_deadline
        && engine.active_denoise_model_arch() != Some(ModelArch::DeepFilterNet3Ll)
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        engine.active_denoise_model_arch(),
        Some(ModelArch::DeepFilterNet3Ll)
    );

    let initial_pkts = engine
        .engine_telemetry()
        .map_or(0, |t| t.capture_stats.packets);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    while tokio::time::Instant::now() < deadline
        && engine
            .engine_telemetry()
            .is_none_or(|t| t.capture_stats.packets <= initial_pkts + 1)
    {
        mic_in.begin_callback();
        for &s in &tone {
            mic_in.push(&[s], None, CaptureFlags::default());
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let telem_idle = engine.engine_telemetry().expect("telemetry");
    assert!(telem_idle.capture_stats.packets > initial_pkts + 1);
    assert_eq!(telem_idle.last_error, None);

    // 2. Game becomes active: Auto hot-switches to lightweight Split-Band GTCRN cleanly.
    engine.set_game_active(true);
    let switch_game_deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    while tokio::time::Instant::now() < switch_game_deadline
        && engine.active_denoise_model_arch() != Some(ModelArch::GtcrnSplitBand)
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        engine.active_denoise_model_arch(),
        Some(ModelArch::GtcrnSplitBand)
    );

    let before_game_pkts = engine
        .engine_telemetry()
        .map_or(0, |t| t.capture_stats.packets);
    let game_deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    while tokio::time::Instant::now() < game_deadline
        && engine
            .engine_telemetry()
            .is_none_or(|t| t.capture_stats.packets <= before_game_pkts + 2)
    {
        mic_in.begin_callback();
        for &s in &tone {
            mic_in.push(&[s], None, CaptureFlags::default());
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let telem_game = engine.engine_telemetry().expect("telemetry");
    assert!(telem_game.capture_stats.packets > before_game_pkts + 2);
    assert_eq!(telem_game.last_error, None);

    // 3. Game exits: Auto switches back to DeepFilterNet3-LL cleanly.
    engine.set_game_active(false);
    let switch_idle_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < switch_idle_deadline
        && engine.active_denoise_model_arch() != Some(ModelArch::DeepFilterNet3Ll)
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        engine.active_denoise_model_arch(),
        Some(ModelArch::DeepFilterNet3Ll)
    );

    let after_game_pkts = engine
        .engine_telemetry()
        .map_or(0, |t| t.capture_stats.packets);
    let exit_deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    while tokio::time::Instant::now() < exit_deadline
        && engine
            .engine_telemetry()
            .is_none_or(|t| t.capture_stats.packets <= after_game_pkts + 2)
    {
        mic_in.begin_callback();
        for &s in &tone {
            mic_in.push(&[s], None, CaptureFlags::default());
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let telem_exit = engine.engine_telemetry().expect("telemetry");
    assert!(telem_exit.capture_stats.packets > after_game_pkts + 2);
    assert_eq!(telem_exit.last_error, None);

    // 4. Leaving voice returns to Standby and releases resident model weights immediately.
    let leave_responder = tokio::spawn(async move {
        let cmd = tokio::time::timeout(Duration::from_secs(5), ws_handle.recv_json())
            .await
            .expect("voice.leave timeout")
            .expect("ws closed")
            .expect("json");
        assert_eq!(cmd["op"], "cmd");
        assert_eq!(cmd["name"], "voice.leave");
        let cmd_id = cmd["id"].as_str().unwrap().to_owned();
        ws_handle.send_command_ok(
            &cmd_id,
            "voice.leave",
            Some(&fixtures::sample_server_id()),
            &json!({}),
        );
    });
    runtime
        .leave_voice_channel(server_id)
        .await
        .expect("leave voice");
    leave_responder.await.expect("leave ack");

    let detach_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < detach_deadline
        && engine.engine_telemetry().expect("telemetry").lifecycle != EngineLifecycleState::Standby
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        engine.engine_telemetry().expect("telemetry").lifecycle,
        EngineLifecycleState::Standby
    );
    assert_eq!(engine.active_denoise_model_arch(), None);

    runtime.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn os_default_device_change_reopens_only_when_following_system_default() {
    use audiokit::ClockDomain;
    use audiokit_engine::{
        AudioHost, AudioHostError, DesktopCaptureCapabilities, DesktopCaptureTarget,
        DeviceDescriptor,
    };
    use audiokit_platform::host::{CaptureHandle, PlaybackHandle};
    use std::sync::Mutex as StdMutex;

    struct SwitchableVirtualHost {
        inner: VirtualAudioHost,
        default_input: StdMutex<String>,
        default_output: StdMutex<String>,
    }

    impl AudioHost for SwitchableVirtualHost {
        fn list_devices(&self) -> Result<Vec<DeviceDescriptor>, AudioHostError> {
            self.inner.list_devices()
        }

        fn default_device_id(&self, output: bool) -> Option<String> {
            let guard = if output {
                self.default_output.lock().unwrap()
            } else {
                self.default_input.lock().unwrap()
            };
            Some(guard.clone())
        }

        fn desktop_capabilities(&self) -> DesktopCaptureCapabilities {
            self.inner.desktop_capabilities()
        }

        fn open_microphone(
            &self,
            device_id: Option<&str>,
            preferred: audiokit::AudioFormat,
            queue_ms: u16,
            domain: ClockDomain,
        ) -> Result<CaptureHandle, AudioHostError> {
            let mut handle = self
                .inner
                .open_microphone(device_id, preferred, queue_ms, domain)?;
            handle.resolved_device_id = device_id
                .map(str::to_owned)
                .or_else(|| self.default_device_id(false));
            Ok(handle)
        }

        fn open_playback(
            &self,
            device_id: Option<&str>,
            preferred: audiokit::AudioFormat,
            queue_ms: u16,
            prebuffer_ms: u16,
        ) -> Result<PlaybackHandle, AudioHostError> {
            let mut handle =
                self.inner
                    .open_playback(device_id, preferred, queue_ms, prebuffer_ms)?;
            handle.resolved_device_id = device_id
                .map(str::to_owned)
                .or_else(|| self.default_device_id(true));
            Ok(handle)
        }

        fn open_desktop_capture(
            &self,
            target: DesktopCaptureTarget,
            preferred: audiokit::AudioFormat,
            queue_ms: u16,
            domain: ClockDomain,
        ) -> Result<CaptureHandle, AudioHostError> {
            self.inner
                .open_desktop_capture(target, preferred, queue_ms, domain)
        }
    }

    let host = Arc::new(SwitchableVirtualHost {
        inner: VirtualAudioHost::new(),
        default_input: StdMutex::new("wasapi:mic-a".into()),
        default_output: StdMutex::new("wasapi:spk-a".into()),
    });
    let default_audio = LocalAudioSettings::default();
    let (dir, runtime, _channels, engine, _server_id, _ws, _udp) = connect_and_join_voice(
        "default-device-reopen",
        Arc::clone(&host) as _,
        default_audio.clone(),
    )
    .await;

    let _mic_1 = host.inner.take_mic_ingress().expect("initial mic opened");
    let _spk_1 = host
        .inner
        .take_playback_egress()
        .expect("initial speaker opened");

    // 1. While following `"default"`, OS default changing A -> B reopens both input & output streams.
    *host.default_input.lock().unwrap() = "wasapi:mic-b".into();
    *host.default_output.lock().unwrap() = "wasapi:spk-b".into();
    engine.on_os_default_device_changed(true, true);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    let mut mic_2 = None;
    let mut spk_2 = None;
    while tokio::time::Instant::now() < deadline && (mic_2.is_none() || spk_2.is_none()) {
        if mic_2.is_none() {
            mic_2 = host.inner.take_mic_ingress();
        }
        if spk_2.is_none() {
            spk_2 = host.inner.take_playback_egress();
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        mic_2.is_some(),
        "expected default input stream to reopen on OS default change"
    );
    assert!(
        spk_2.is_some(),
        "expected default output stream to reopen on OS default change"
    );

    // 2. Duplicate notification while already on B must NOT reopen redundantly.
    engine.on_os_default_device_changed(true, true);
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(host.inner.take_mic_ingress().is_none());
    assert!(host.inner.take_playback_egress().is_none());

    // 3. Pin to explicit hardware device IDs -> OS default changing B -> C must NOT reopen either stream.
    let mut pinned = default_audio;
    pinned.input_device = "wasapi:pinned-mic".into();
    pinned.output_device = "wasapi:pinned-spk".into();
    engine.apply_settings(pinned);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    let mut mic_pinned = None;
    let mut spk_pinned = None;
    while tokio::time::Instant::now() < deadline && (mic_pinned.is_none() || spk_pinned.is_none()) {
        if mic_pinned.is_none() {
            mic_pinned = host.inner.take_mic_ingress();
        }
        if spk_pinned.is_none() {
            spk_pinned = host.inner.take_playback_egress();
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(mic_pinned.is_some() && spk_pinned.is_some());

    *host.default_input.lock().unwrap() = "wasapi:mic-c".into();
    *host.default_output.lock().unwrap() = "wasapi:spk-c".into();
    engine.on_os_default_device_changed(true, true);
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(
        host.inner.take_mic_ingress().is_none(),
        "pinned hardware mic must not reopen when OS default changes"
    );
    assert!(
        host.inner.take_playback_egress().is_none(),
        "pinned hardware speaker must not reopen when OS default changes"
    );

    runtime.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}
