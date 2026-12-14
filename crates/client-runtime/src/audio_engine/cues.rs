//! Embedded UI sound cue WAV decoding into `audiokit-engine` PCM buffers.

use audiokit_engine::SoundCuePcm;
use client_core::model::SoundCue;
use std::io::Cursor;
use std::sync::Arc;

const MIC_UNMUTE_WAV: &[u8] = include_bytes!("../../../../assets/audio/mic-unmute.wav");
const MIC_MUTE_WAV: &[u8] = include_bytes!("../../../../assets/audio/mic-mute.wav");
const SPEAKER_UNDEAFEN_WAV: &[u8] = include_bytes!("../../../../assets/audio/speaker-undeafen.wav");
const SPEAKER_DEAFEN_WAV: &[u8] = include_bytes!("../../../../assets/audio/speaker-deafen.wav");
const CHANNEL_JOIN_WAV: &[u8] = include_bytes!("../../../../assets/audio/channel-join.wav");
const CHANNEL_LEAVE_WAV: &[u8] = include_bytes!("../../../../assets/audio/channel-leave.wav");

/// Pre-decoded embedded UI sound cue bank indexed by [`SoundCue::index`].
pub type DecodedCueBank = [Option<Arc<SoundCuePcm>>; 6];

/// Decodes all embedded UI sound cue WAV blobs once into reusable [`SoundCuePcm`] buffers.
pub fn decode_embedded_cues() -> DecodedCueBank {
    std::array::from_fn(|idx| {
        let cue = SoundCue::ALL[idx];
        match decode_wav(wav_bytes(cue)) {
            Ok(pcm) => Some(Arc::new(pcm)),
            Err(err) => {
                tracing::warn!(
                    target: "client_runtime::audio",
                    ?cue,
                    %err,
                    "failed to decode embedded UI sound cue"
                );
                None
            }
        }
    })
}

// Returns the embedded WAV byte slice for `cue`.
const fn wav_bytes(cue: SoundCue) -> &'static [u8] {
    match cue {
        SoundCue::MicUnmute => MIC_UNMUTE_WAV,
        SoundCue::MicMute => MIC_MUTE_WAV,
        SoundCue::SpeakerUndeafen => SPEAKER_UNDEAFEN_WAV,
        SoundCue::SpeakerDeafen => SPEAKER_DEAFEN_WAV,
        SoundCue::ChannelJoin => CHANNEL_JOIN_WAV,
        SoundCue::ChannelLeave => CHANNEL_LEAVE_WAV,
    }
}

// Decodes an in-memory WAV blob into normalized interleaved floating-point PCM.
fn decode_wav(bytes: &[u8]) -> Result<SoundCuePcm, String> {
    let mut reader = hound::WavReader::new(Cursor::new(bytes))
        .map_err(|err| format!("invalid WAV header: {err}"))?;
    let spec = reader.spec();
    if spec.channels == 0 || spec.channels > 2 || spec.sample_rate == 0 {
        return Err(format!(
            "unsupported WAV stream parameters: {} Hz, {} ch",
            spec.sample_rate, spec.channels
        ));
    }

    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| format!("float WAV decode error: {err}"))?,
        hound::SampleFormat::Int => {
            let max_amp = ((1_i64 << spec.bits_per_sample.saturating_sub(1)) as f32).max(1.0);
            reader
                .samples::<i32>()
                .map(|sample| sample.map(|v| (v as f32 / max_amp).clamp(-1.0, 1.0)))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|err| format!("integer WAV decode error: {err}"))?
        }
    };

    if samples.is_empty() {
        return Err("WAV contains no PCM samples".to_owned());
    }

    Ok(SoundCuePcm {
        sample_rate_hz: spec.sample_rate,
        channels: spec.channels as u8,
        samples: Arc::from(samples),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_audio_cues_decode_to_valid_pcm() {
        let bank = decode_embedded_cues();
        for cue in SoundCue::ALL {
            let pcm = bank[cue.index()]
                .as_ref()
                .unwrap_or_else(|| panic!("expected valid PCM for {cue:?}"));
            assert_eq!(pcm.sample_rate_hz, 44_100);
            assert_eq!(pcm.channels, 2);
            assert!(
                !pcm.samples.is_empty(),
                "decoded cue {cue:?} must contain audio frames"
            );
            assert_eq!(pcm.samples.len() % usize::from(pcm.channels), 0);
            assert!(
                pcm.samples.iter().all(|s| s.is_finite() && s.abs() <= 1.0),
                "decoded cue {cue:?} samples must be finite and normalized"
            );
        }
    }
}
