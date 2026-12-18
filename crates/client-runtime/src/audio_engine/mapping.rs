//! Pure conversions between `client-core`, `zephyrvox-sdk`, and `audiokit` types.

use audiokit::{PacketDuration, SourceId, SourceKey, StreamId, StreamKind};
use audiokit_engine::{
    AiNoiseSuppressionMode, DesktopCaptureTarget, EngineAudioSettings, InputMode, VoiceDspSettings,
    config::MAX_LOCAL_GAIN,
};
use audiokit_processing_sonora::NoiseSuppressionMode;
use client_core::model::{
    LocalAudioSettings, LocalInputMode, LocalNoiseSuppressionLevel, SYSTEM_DEFAULT_DEVICE_ID,
    SYSTEM_LOOPBACK_SOURCE_ID, SnowflakeId, VAD_METER_MAX_DBFS, VAD_METER_MIN_DBFS,
    normalize_vad_threshold_dbfs,
};
// Neural noise suppression is temporarily disabled.
// use client_core::model::LocalAiNoiseSuppressionMode;
use zephyrvox_sdk::StreamTypeId;

/// Default Opus maximum payload budget when no `VoiceSession` is attached yet.
pub const DEFAULT_MAX_PAYLOAD_BYTES: usize = 1200;

/// VAD hangover hold window in milliseconds after speech drops below the exit threshold.
const VAD_HANGOVER_MS: f32 = 260.0;

/// Hysteresis margin in dB between VAD activation and deactivation thresholds.
const VAD_HYSTERESIS_DB: f32 = 5.0;

/// Prefix identifying Windows per-process desktop loopback capture targets (`"winproc:<pid>"`).
const WINDOWS_PROCESS_TARGET_PREFIX: &str = "winproc:";

/// Converts a client device identifier (`"default"` or OS endpoint ID) into AudioKit's optional ID.
pub fn map_device_id(device_id: &str) -> Option<String> {
    let trimmed = device_id.trim();
    if trimmed.is_empty() || trimmed == SYSTEM_DEFAULT_DEVICE_ID {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// Converts a UI volume percentage (`0.0..=150.0` / `200.0`) into a clamped linear AudioKit gain.
pub fn percent_to_gain(percent: f32) -> f32 {
    if !percent.is_finite() {
        return 1.0;
    }
    (percent / 100.0).clamp(0.0, MAX_LOCAL_GAIN)
}

/// Maps the UI voice activation threshold (`-65.0..=-5.0` dBFS, higher = stricter) into hybrid
/// energy + WebRTC RNN-VAD thresholds.
pub fn vad_threshold_to_input_mode(threshold_dbfs: f32) -> InputMode {
    let enter_dbfs = normalize_vad_threshold_dbfs(threshold_dbfs);
    let exit_dbfs = (enter_dbfs - VAD_HYSTERESIS_DB).max(-100.0);
    // Scale RNN speech probability from 0.65 (-65 dBFS easiest) up to 0.90 (-5 dBFS strictest),
    // landing near 0.75 at the -40 dBFS default to suppress stationary fan/room floor noise.
    let span = (VAD_METER_MAX_DBFS - VAD_METER_MIN_DBFS).max(1.0);
    let strictness = ((enter_dbfs - VAD_METER_MIN_DBFS) / span).clamp(0.0, 1.0);
    let speech_probability_threshold = (0.65 + 0.25 * strictness).clamp(0.65, 0.90);
    InputMode::VoiceActivity {
        enter_dbfs,
        exit_dbfs,
        hangover_ms: VAD_HANGOVER_MS,
        speech_probability_threshold,
    }
}

/// Computes the effective Opus packet duration, stepping down packet rate by one tier when server
/// congestion is active and `auto_overload_downgrade` is enabled.
pub fn effective_opus_ptime(
    preferred_ms: u16,
    overloaded: bool,
    auto_overload_downgrade: bool,
) -> PacketDuration {
    let base = PacketDuration::try_from(preferred_ms).unwrap_or(PacketDuration::Ms20);
    if !overloaded || !auto_overload_downgrade {
        return base;
    }
    match base {
        PacketDuration::Ms10 => PacketDuration::Ms20,
        PacketDuration::Ms20 => PacketDuration::Ms40,
        PacketDuration::Ms40 | PacketDuration::Ms60 => PacketDuration::Ms60,
    }
}

// Neural noise suppression is temporarily disabled; keep backend selection logic commented out.
// /// Resolves the active AudioKit neural denoiser backend from the client-local mode and detected
// /// game state (`Auto` selects lightweight `Rnnoise` while gaming and `DeepFilterNet` otherwise).
// pub const fn effective_ai_noise_suppression(
//     mode: LocalAiNoiseSuppressionMode,
//     game_active: bool,
// ) -> AiNoiseSuppressionMode {
//     match mode {
//         LocalAiNoiseSuppressionMode::Off => AiNoiseSuppressionMode::Off,
//         LocalAiNoiseSuppressionMode::Auto => {
//             if game_active {
//                 AiNoiseSuppressionMode::Rnnoise
//             } else {
//                 AiNoiseSuppressionMode::DeepFilterNet
//             }
//         }
//         LocalAiNoiseSuppressionMode::Fast => AiNoiseSuppressionMode::Rnnoise,
//         LocalAiNoiseSuppressionMode::Quality => AiNoiseSuppressionMode::DeepFilterNet,
//     }
// }

/// Translates [`LocalAudioSettings`] and live runtime modifiers into [`EngineAudioSettings`].
pub fn map_settings(
    local: &LocalAudioSettings,
    ptt_active: bool,
    overloaded: bool,
    max_payload_bytes: usize,
) -> EngineAudioSettings {
    let input_mode = match local.input_mode {
        LocalInputMode::PushToTalk => InputMode::PushToTalk { active: ptt_active },
        LocalInputMode::Vad => vad_threshold_to_input_mode(local.vad_threshold),
    };

    // Neural noise suppression is temporarily disabled; always force Off and preserve standard NS.
    // let ai_noise_suppression =
    //     effective_ai_noise_suppression(local.ai_noise_suppression, game_active);
    // let noise_suppression = if ai_noise_suppression != AiNoiseSuppressionMode::Off {
    //     NoiseSuppressionMode::Off
    // } else { ... };
    let ai_noise_suppression = AiNoiseSuppressionMode::Off;
    let noise_suppression = match local.noise_suppression {
        LocalNoiseSuppressionLevel::Off => NoiseSuppressionMode::Off,
        LocalNoiseSuppressionLevel::Low => NoiseSuppressionMode::Low,
        LocalNoiseSuppressionLevel::Moderate => NoiseSuppressionMode::Moderate,
        LocalNoiseSuppressionLevel::High => NoiseSuppressionMode::High,
        LocalNoiseSuppressionLevel::VeryHigh => NoiseSuppressionMode::VeryHigh,
    };

    EngineAudioSettings {
        input_device_id: map_device_id(&local.input_device),
        output_device_id: map_device_id(&local.output_device),
        input_gain: percent_to_gain(local.input_volume),
        output_gain: percent_to_gain(local.output_volume),
        desktop_capture_gain: percent_to_gain(local.desktop_volume),
        mic_muted: local.is_mic_muted(),
        speaker_deafened: local.is_deafened(),
        input_mode,
        opus_ptime: effective_opus_ptime(
            local.opus_ptime_ms,
            overloaded,
            local.auto_overload_downgrade,
        ),
        dsp: VoiceDspSettings {
            aec_enabled: local.aec_enabled,
            noise_suppression,
            ai_noise_suppression,
            high_pass_filter: true,
            agc_enabled: local.agc_enabled,
            adaptive_gain: local.agc_enabled,
        },
        max_payload_bytes: max_payload_bytes.clamp(64, 4000),
        ..EngineAudioSettings::default()
    }
}

/// Parses a client desktop capture source identifier into an AudioKit [`DesktopCaptureTarget`].
///
/// Supports [`SYSTEM_LOOPBACK_SOURCE_ID`] (`"system_loopback"`) and Windows process targets
/// formatted as `"winproc:<pid>"`.
pub fn parse_desktop_capture_target(
    source_id: &str,
    output_device_id: Option<String>,
) -> Result<DesktopCaptureTarget, String> {
    let trimmed = source_id.trim();
    if trimmed == SYSTEM_LOOPBACK_SOURCE_ID {
        return Ok(DesktopCaptureTarget::SystemLoopback { output_device_id });
    }
    if let Some(raw_pid) = trimmed.strip_prefix(WINDOWS_PROCESS_TARGET_PREFIX) {
        let pid = raw_pid
            .parse::<u32>()
            .map_err(|_| format!("invalid desktop capture process ID: {source_id}"))?;
        if pid == 0 {
            return Err("desktop capture target PID must be nonzero".to_owned());
        }
        return Ok(DesktopCaptureTarget::ProcessTree {
            process_id: pid,
            include_tree: true,
        });
    }
    Err(format!("unsupported desktop capture source: {source_id}"))
}

/// Builds an AudioKit [`SourceKey`] from a participant Snowflake ID and ZVX1 stream type.
pub fn source_key_for(user_id: SnowflakeId, stream_type: StreamTypeId) -> Option<SourceKey> {
    let raw = u64::try_from(user_id.raw()).ok()?;
    let source = SourceId::new(raw).ok()?;
    let stream = StreamId::new(u16::from(stream_type.get())).ok()?;
    Some(SourceKey { source, stream })
}

/// Recovers the participant [`SnowflakeId`] from a remote voice (`StreamTypeId::MIC`) [`SourceKey`].
pub fn user_id_from_voice_source_key(key: SourceKey) -> Option<SnowflakeId> {
    if key.stream.get() != u16::from(StreamTypeId::MIC.get()) {
        return None;
    }
    let raw = i64::try_from(key.source.get()).ok()?;
    Some(SnowflakeId::new(raw))
}

/// Maps an inbound ZVX1 [`StreamTypeId`] to its AudioKit [`StreamKind`].
pub const fn stream_kind_for(stream_type: StreamTypeId) -> Option<StreamKind> {
    match stream_type.get() {
        1 => Some(StreamKind::Voice),
        2 => Some(StreamKind::Desktop),
        _ => None,
    }
}

/// Maps an outbound AudioKit [`StreamKind`] to its ZVX1 [`StreamTypeId`].
pub const fn stream_type_for(kind: StreamKind) -> Option<StreamTypeId> {
    match kind {
        StreamKind::Voice => Some(StreamTypeId::MIC),
        StreamKind::Desktop => Some(StreamTypeId::DESKTOP_AUDIO),
        StreamKind::Other => None,
    }
}

/// Extracts the encoded Opus [`PacketDuration`] from an RFC 6716 packet TOC header.
///
/// Inspects the TOC configuration number (`bits 7..3`) and frame-count code (`bits 1..0`),
/// reading byte 1 for code-3 multi-frame packets. Returns `None` for empty packets, invalid
/// code-3 counts, or durations outside AudioKit's supported `10 / 20 / 40 / 60 ms` set.
pub fn inspect_opus_packet_duration(payload: &[u8]) -> Option<PacketDuration> {
    let toc = *payload.first()?;
    let config = toc >> 3;
    let frame_half_ms: u32 = match config {
        // SILK-only (NB/MB/WB): 10, 20, 40, 60 ms.
        0..=11 => match config % 4 {
            0 => 20,
            1 => 40,
            2 => 80,
            _ => 120,
        },
        // Hybrid (SWB/FB): 10, 20 ms.
        12..=15 => match (config - 12) % 2 {
            0 => 20,
            _ => 40,
        },
        // CELT-only (NB/WB/SWB/FB): 2.5, 5, 10, 20 ms.
        _ => match config % 4 {
            0 => 5,
            1 => 10,
            2 => 20,
            _ => 40,
        },
    };

    let frame_count: u32 = match toc & 0x03 {
        0 => 1,
        1 | 2 => 2,
        _ => {
            let count = u32::from(*payload.get(1)? & 0x3F);
            if count == 0 || count > 48 {
                return None;
            }
            count
        }
    };

    match frame_half_ms.checked_mul(frame_count)? {
        20 => Some(PacketDuration::Ms10),
        40 => Some(PacketDuration::Ms20),
        80 => Some(PacketDuration::Ms40),
        120 => Some(PacketDuration::Ms60),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use audiokit::backend::AudioEncoder as _;
    use audiokit::{AudioFormat, ChannelLayout};
    use audiokit_codec_opus::{OpusConfig, OpusEncoder, OpusProfile};
    use client_core::model::{LocalAiNoiseSuppressionMode, LocalVoiceMuteState};

    #[test]
    fn settings_mapping_translates_devices_gains_vad_dsp_and_overload() {
        let mut local = LocalAudioSettings {
            input_device: "wasapi:{mic-1}".into(),
            output_device: SYSTEM_DEFAULT_DEVICE_ID.into(),
            input_volume: 125.0,
            output_volume: 80.0,
            desktop_volume: 50.0,
            input_mode: LocalInputMode::Vad,
            vad_threshold: -36.0,
            opus_ptime_ms: 20,
            auto_overload_downgrade: true,
            ai_noise_suppression: LocalAiNoiseSuppressionMode::Off,
            aec_enabled: true,
            noise_suppression: LocalNoiseSuppressionLevel::Moderate,
            agc_enabled: false,
            mute_state: LocalVoiceMuteState::SelfMuted,
            ..LocalAudioSettings::default()
        };

        let mapped = map_settings(&local, false, false, 1180);
        assert_eq!(mapped.input_device_id.as_deref(), Some("wasapi:{mic-1}"));
        assert_eq!(mapped.output_device_id, None);
        assert!((mapped.input_gain - 1.25).abs() < 1e-5);
        assert!((mapped.output_gain - 0.80).abs() < 1e-5);
        assert!((mapped.desktop_capture_gain - 0.50).abs() < 1e-5);
        assert!(mapped.mic_muted);
        assert!(!mapped.speaker_deafened);
        assert_eq!(mapped.opus_ptime, PacketDuration::Ms20);
        assert_eq!(mapped.max_payload_bytes, 1180);
        assert!(mapped.dsp.aec_enabled);
        assert_eq!(mapped.dsp.noise_suppression, NoiseSuppressionMode::Moderate);
        assert_eq!(mapped.dsp.ai_noise_suppression, AiNoiseSuppressionMode::Off);
        assert!(!mapped.dsp.agc_enabled);
        assert!(!mapped.dsp.adaptive_gain);
        assert!(mapped.validate().is_ok());

        // Enabling AGC turns on full WebRTC AGC2 (both gain controller and adaptive digital gain).
        local.agc_enabled = true;
        let with_agc = map_settings(&local, false, false, 1180);
        assert!(with_agc.dsp.agc_enabled);
        assert!(with_agc.dsp.adaptive_gain);
        assert!(with_agc.validate().is_ok());
        local.agc_enabled = false;

        // Every background noise suppression level maps 1:1 to Sonora's NS modes when AI NS is off.
        for (level, expected_mode) in [
            (LocalNoiseSuppressionLevel::Off, NoiseSuppressionMode::Off),
            (LocalNoiseSuppressionLevel::Low, NoiseSuppressionMode::Low),
            (
                LocalNoiseSuppressionLevel::Moderate,
                NoiseSuppressionMode::Moderate,
            ),
            (LocalNoiseSuppressionLevel::High, NoiseSuppressionMode::High),
            (
                LocalNoiseSuppressionLevel::VeryHigh,
                NoiseSuppressionMode::VeryHigh,
            ),
        ] {
            local.noise_suppression = level;
            let ns_mapped = map_settings(&local, false, false, 1180);
            assert_eq!(ns_mapped.dsp.noise_suppression, expected_mode);
        }

        // AI noise suppression is temporarily disabled: any mode forces AiNoiseSuppressionMode::Off
        // while preserving the selected classical Sonora NS level.
        local.noise_suppression = LocalNoiseSuppressionLevel::VeryHigh;
        for mode in [
            LocalAiNoiseSuppressionMode::Fast,
            LocalAiNoiseSuppressionMode::Quality,
            LocalAiNoiseSuppressionMode::Auto,
        ] {
            local.ai_noise_suppression = mode;
            let mapped_disabled = map_settings(&local, false, false, 1180);
            assert_eq!(
                mapped_disabled.dsp.ai_noise_suppression,
                AiNoiseSuppressionMode::Off
            );
            assert_eq!(
                mapped_disabled.dsp.noise_suppression,
                NoiseSuppressionMode::VeryHigh
            );
        }
        // local.ai_noise_suppression = LocalAiNoiseSuppressionMode::Fast;
        // let fast = map_settings(&local, false, false, false, 1180);
        // assert_eq!(
        //     fast.dsp.ai_noise_suppression,
        //     AiNoiseSuppressionMode::Rnnoise
        // );
        // assert_eq!(fast.dsp.noise_suppression, NoiseSuppressionMode::Off);
        //
        // local.ai_noise_suppression = LocalAiNoiseSuppressionMode::Quality;
        // let quality = map_settings(&local, false, false, true, 1180);
        // assert_eq!(
        //     quality.dsp.ai_noise_suppression,
        //     AiNoiseSuppressionMode::DeepFilterNet
        // );
        // assert_eq!(quality.dsp.noise_suppression, NoiseSuppressionMode::Off);
        //
        // local.ai_noise_suppression = LocalAiNoiseSuppressionMode::Auto;
        // let auto_idle = map_settings(&local, false, false, false, 1180);
        // assert_eq!(
        //     auto_idle.dsp.ai_noise_suppression,
        //     AiNoiseSuppressionMode::DeepFilterNet
        // );
        // assert_eq!(auto_idle.dsp.noise_suppression, NoiseSuppressionMode::Off);
        // let auto_gaming = map_settings(&local, false, false, true, 1180);
        // assert_eq!(
        //     auto_gaming.dsp.ai_noise_suppression,
        //     AiNoiseSuppressionMode::Rnnoise
        // );
        // assert_eq!(auto_gaming.dsp.noise_suppression, NoiseSuppressionMode::Off);

        local.ai_noise_suppression = LocalAiNoiseSuppressionMode::Off;
        local.noise_suppression = LocalNoiseSuppressionLevel::Moderate;

        // Higher dBFS threshold requires louder speech and higher RNN confidence to trigger.
        let sensitive = vad_threshold_to_input_mode(-60.0);
        let strict = vad_threshold_to_input_mode(-15.0);
        match (sensitive, strict) {
            (
                InputMode::VoiceActivity {
                    enter_dbfs: s_enter,
                    exit_dbfs: s_exit,
                    speech_probability_threshold: s_prob,
                    ..
                },
                InputMode::VoiceActivity {
                    enter_dbfs: l_enter,
                    speech_probability_threshold: l_prob,
                    ..
                },
            ) => {
                assert!(s_enter < l_enter);
                assert!(s_exit < s_enter);
                assert!(s_prob < l_prob);
            }
            _ => panic!("expected VoiceActivity modes"),
        }

        // Overload steps ptime up one tier when enabled, and NS VeryHigh maps cleanly.
        local.noise_suppression = LocalNoiseSuppressionLevel::VeryHigh;
        local.input_mode = LocalInputMode::PushToTalk;
        let overloaded = map_settings(&local, true, true, 1200);
        assert_eq!(overloaded.opus_ptime, PacketDuration::Ms40);
        assert_eq!(
            overloaded.input_mode,
            InputMode::PushToTalk { active: true }
        );
        assert_eq!(
            overloaded.dsp.noise_suppression,
            NoiseSuppressionMode::VeryHigh
        );
        assert!(overloaded.validate().is_ok());

        local.auto_overload_downgrade = false;
        let no_downgrade = map_settings(&local, false, true, 1200);
        assert_eq!(no_downgrade.opus_ptime, PacketDuration::Ms20);
    }

    #[test]
    fn desktop_capture_target_parses_system_and_windows_process_ids() {
        assert_eq!(
            parse_desktop_capture_target(SYSTEM_LOOPBACK_SOURCE_ID, Some("wasapi:{out}".into())),
            Ok(DesktopCaptureTarget::SystemLoopback {
                output_device_id: Some("wasapi:{out}".into()),
            })
        );
        assert_eq!(
            parse_desktop_capture_target("winproc:4242", None),
            Ok(DesktopCaptureTarget::ProcessTree {
                process_id: 4242,
                include_tree: true,
            })
        );
        assert!(parse_desktop_capture_target("winproc:0", None).is_err());
        assert!(parse_desktop_capture_target("winproc:abc", None).is_err());
        assert!(parse_desktop_capture_target("unknown:1", None).is_err());
    }

    #[test]
    fn opus_toc_inspector_matches_real_opus_encoder_for_all_ptimes() {
        let opus_cfg = OpusConfig::default();
        for (profile, layout) in [
            (OpusProfile::Voice, ChannelLayout::Mono),
            (OpusProfile::Desktop, ChannelLayout::Stereo),
        ] {
            let format = AudioFormat::new(48_000, layout).expect("valid format");
            for duration in [
                PacketDuration::Ms10,
                PacketDuration::Ms20,
                PacketDuration::Ms40,
                PacketDuration::Ms60,
            ] {
                let mut encoder = OpusEncoder::new(format, duration, profile, opus_cfg, 1200)
                    .expect("opus encoder");
                let samples = duration
                    .frames(format)
                    .expect("frames")
                    .interleaved_samples(format)
                    .expect("samples");
                let pcm: Vec<f32> = (0..samples)
                    .map(|idx| ((idx as f32) * 0.05).sin() * 0.25)
                    .collect();
                let mut out = vec![0_u8; 1200];
                let len = encoder
                    .encode_into(&pcm, &mut out)
                    .expect("encode opus packet");
                assert_eq!(
                    inspect_opus_packet_duration(&out[..len]),
                    Some(duration),
                    "TOC duration mismatch for {profile:?} {duration:?}"
                );
            }
        }

        // Malformed or unsupported packets return None cleanly.
        assert_eq!(inspect_opus_packet_duration(&[]), None);
        assert_eq!(inspect_opus_packet_duration(&[0x03]), None);
        assert_eq!(inspect_opus_packet_duration(&[0x03, 0x00]), None);
    }

    #[test]
    fn voice_source_key_round_trips_user_id_and_ignores_desktop_stream() {
        let uid = SnowflakeId::new(987_654_321);
        let mic_key = source_key_for(uid, StreamTypeId::MIC).expect("mic key");
        let desktop_key = source_key_for(uid, StreamTypeId::DESKTOP_AUDIO).expect("desktop key");

        assert_eq!(user_id_from_voice_source_key(mic_key), Some(uid));
        assert_eq!(user_id_from_voice_source_key(desktop_key), None);
    }
}
