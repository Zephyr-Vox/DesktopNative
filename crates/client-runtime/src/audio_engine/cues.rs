//! Lazy external Ogg Opus (RFC 7845) UI sound cue decoder and cache for `audiokit-engine`.
//!
//! Cue assets live outside the main binary under `<resources>/audio/*.opus` and are decoded on
//! first playback so startup incurs zero audio I/O and disabled UI sounds consume zero heap RAM.

use audiokit::backend::{AudioDecoder, DecodeRequest};
use audiokit::{AudioFormat, ChannelLayout, PacketDuration};
use audiokit_codec_opus::OpusDecoder;
use audiokit_engine::SoundCuePcm;
use client_core::model::SoundCue;
use client_platform::resolve_resource_file;
use std::sync::{Arc, Mutex as StdMutex};

const OPUS_SAMPLE_RATE_HZ: u32 = 48_000;
const OPUS_FRAME_DURATION: PacketDuration = PacketDuration::Ms20;
const OPUS_FRAME_SAMPLES: usize = 960; // 20 ms at 48 kHz
const OGG_PAGE_HEADER_MIN_LEN: usize = 27;

enum CueSlot {
    Unloaded,
    Loaded(Arc<SoundCuePcm>),
    Missing,
}

/// On-demand decoded UI sound cue bank indexed by [`SoundCue::index`].
pub struct LazyCueBank {
    slots: StdMutex<[CueSlot; 6]>,
}

impl Default for LazyCueBank {
    fn default() -> Self {
        Self::new()
    }
}

impl LazyCueBank {
    /// Creates an empty cue bank with zero preloaded PCM buffers.
    pub fn new() -> Self {
        Self {
            slots: StdMutex::new(std::array::from_fn(|_| CueSlot::Unloaded)),
        }
    }

    /// Returns the decoded PCM buffer for `cue`, reading and decoding its external `.opus` asset
    /// on first use.
    pub fn get_or_load(&self, cue: SoundCue) -> Option<Arc<SoundCuePcm>> {
        let idx = cue.index();
        {
            let guard = self.slots.lock().unwrap_or_else(|e| e.into_inner());
            match &guard[idx] {
                CueSlot::Loaded(pcm) => return Some(Arc::clone(pcm)),
                CueSlot::Missing => return None,
                CueSlot::Unloaded => {}
            }
        }

        // Perform disk I/O and Opus decoding outside the mutex lock.
        let loaded = load_external_cue(cue);
        let mut guard = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        match &guard[idx] {
            CueSlot::Loaded(existing) => Some(Arc::clone(existing)),
            _ => match loaded {
                Ok(pcm) => {
                    let shared = Arc::new(pcm);
                    guard[idx] = CueSlot::Loaded(Arc::clone(&shared));
                    Some(shared)
                }
                Err(err) => {
                    tracing::warn!(
                        target: "client_runtime::audio",
                        ?cue,
                        path = cue_relative_path(cue),
                        %err,
                        "failed to load external UI sound cue"
                    );
                    guard[idx] = CueSlot::Missing;
                    None
                }
            },
        }
    }
}

// Returns the relative path under the external resources root for `cue`.
const fn cue_relative_path(cue: SoundCue) -> &'static str {
    match cue {
        SoundCue::MicUnmute => "audio/mic-unmute.opus",
        SoundCue::MicMute => "audio/mic-mute.opus",
        SoundCue::SpeakerUndeafen => "audio/speaker-undeafen.opus",
        SoundCue::SpeakerDeafen => "audio/speaker-deafen.opus",
        SoundCue::ChannelJoin => "audio/channel-join.opus",
        SoundCue::ChannelLeave => "audio/channel-leave.opus",
    }
}

fn load_external_cue(cue: SoundCue) -> Result<SoundCuePcm, String> {
    let rel = cue_relative_path(cue);
    let path = resolve_resource_file(rel)
        .ok_or_else(|| format!("resource file not found in search paths: {rel}"))?;
    let bytes = std::fs::read(&path).map_err(|err| format!("read {}: {err}", path.display()))?;
    decode_ogg_opus(&bytes)
}

// Decodes a single-stream RFC 7845 Ogg Opus blob (20 ms frames, mono or stereo) into 48 kHz
// interleaved floating-point PCM with sample-accurate `pre_skip` and EOS granule trimming.
fn decode_ogg_opus(bytes: &[u8]) -> Result<SoundCuePcm, String> {
    let (packets, final_granule) = parse_ogg_packets(bytes)?;
    if packets.len() < 3 {
        return Err("Ogg Opus stream missing required headers or audio packets".into());
    }

    // Parse RFC 7845 Section 5.1 OpusHead identification header.
    let head = &packets[0];
    if head.len() < 19 || &head[..8] != b"OpusHead" {
        return Err("invalid OpusHead identification header".into());
    }
    if head[8] != 1 {
        return Err(format!("unsupported OpusHead version: {}", head[8]));
    }
    let channels = head[9];
    let layout = match channels {
        1 => ChannelLayout::Mono,
        2 => ChannelLayout::Stereo,
        other => return Err(format!("unsupported Opus channel count: {other}")),
    };
    let pre_skip = usize::from(u16::from_le_bytes([head[10], head[11]]));
    let output_gain_q78 = i16::from_le_bytes([head[16], head[17]]);
    if head[18] != 0 {
        return Err(format!(
            "unsupported Opus channel mapping family: {}",
            head[18]
        ));
    }

    // Validate RFC 7845 Section 5.2 OpusTags comment header.
    let tags = &packets[1];
    if tags.len() < 8 || &tags[..8] != b"OpusTags" {
        return Err("invalid OpusTags comment header".into());
    }

    // Decode all 20 ms Opus audio packets at native 48 kHz.
    let format = AudioFormat::new(OPUS_SAMPLE_RATE_HZ, layout)
        .map_err(|err| format!("invalid Opus audio format: {err}"))?;
    let mut decoder = OpusDecoder::new(format, OPUS_FRAME_DURATION)
        .map_err(|err| format!("create Opus decoder: {err}"))?;
    let ch = usize::from(channels);
    let samples_per_pkt = OPUS_FRAME_SAMPLES * ch;
    let mut frame_buf = vec![0.0_f32; samples_per_pkt];
    let mut pcm = Vec::with_capacity((packets.len() - 2) * samples_per_pkt);

    for pkt in &packets[2..] {
        let decoded_frames = decoder
            .decode_into(DecodeRequest::Packet(pkt), &mut frame_buf)
            .map_err(|err| format!("Opus decode error: {err}"))?;
        let sample_count = (decoded_frames.get() as usize) * ch;
        pcm.extend_from_slice(&frame_buf[..sample_count]);
    }

    // Apply RFC 7845 output gain when nonzero and clamp to normalized `-1.0..=1.0`.
    if output_gain_q78 != 0 {
        let gain = 10.0_f32.powf(f32::from(output_gain_q78) / (20.0 * 256.0));
        for sample in &mut pcm {
            *sample = (*sample * gain).clamp(-1.0, 1.0);
        }
    } else {
        for sample in &mut pcm {
            *sample = sample.clamp(-1.0, 1.0);
        }
    }

    // Trim encoder lookahead (`pre_skip`) and tail padding using the final page granule position.
    let decoded_total_frames = pcm.len() / ch;
    let end_frame = if final_granule > 0 {
        usize::try_from(final_granule)
            .unwrap_or(decoded_total_frames)
            .min(decoded_total_frames)
    } else {
        decoded_total_frames
    };
    if pre_skip >= end_frame {
        return Err("Ogg Opus stream produced zero audio frames after pre_skip trim".into());
    }
    let trimmed = pcm[pre_skip * ch..end_frame * ch].to_vec();
    if trimmed.is_empty() {
        return Err("Ogg Opus stream contains no PCM samples".into());
    }

    Ok(SoundCuePcm {
        sample_rate_hz: OPUS_SAMPLE_RATE_HZ,
        channels,
        samples: Arc::from(trimmed),
    })
}

// Extracts complete Ogg packets and the last nonzero granule position from a single-stream Ogg file.
fn parse_ogg_packets(bytes: &[u8]) -> Result<(Vec<Vec<u8>>, u64), String> {
    let mut pos = 0usize;
    let mut packets: Vec<Vec<u8>> = Vec::new();
    let mut current: Vec<u8> = Vec::new();
    let mut final_granule: u64 = 0;

    while pos < bytes.len() {
        if pos + OGG_PAGE_HEADER_MIN_LEN > bytes.len() {
            return Err("truncated Ogg page header".into());
        }
        if &bytes[pos..pos + 4] != b"OggS" {
            return Err("invalid OggS capture pattern".into());
        }
        if bytes[pos + 4] != 0 {
            return Err(format!("unsupported Ogg version: {}", bytes[pos + 4]));
        }
        let header_type = bytes[pos + 5];
        let granule = u64::from_le_bytes(
            bytes[pos + 6..pos + 14]
                .try_into()
                .expect("8-byte granule slice"),
        );
        if granule != u64::MAX && granule > 0 {
            final_granule = granule;
        }
        let page_segments = usize::from(bytes[pos + 26]);
        let seg_table_start = pos + OGG_PAGE_HEADER_MIN_LEN;
        let seg_table_end = seg_table_start + page_segments;
        if seg_table_end > bytes.len() {
            return Err("truncated Ogg segment table".into());
        }

        if (header_type & 0x01) == 0 && !current.is_empty() {
            return Err("unexpected non-continued Ogg page while packet is incomplete".into());
        }
        let mut data_pos = seg_table_end;
        for &seg_len in &bytes[seg_table_start..seg_table_end] {
            let len = usize::from(seg_len);
            if data_pos + len > bytes.len() {
                return Err("truncated Ogg page payload".into());
            }
            current.extend_from_slice(&bytes[data_pos..data_pos + len]);
            data_pos += len;
            if seg_len < 255 {
                packets.push(std::mem::take(&mut current));
            }
        }
        pos = data_pos;
    }

    if !current.is_empty() {
        return Err("unterminated Ogg packet at end of stream".into());
    }

    Ok((packets, final_granule))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_opus_audio_cues_lazy_load_and_decode_to_valid_pcm() {
        let bank = LazyCueBank::new();
        for cue in SoundCue::ALL {
            let pcm = bank
                .get_or_load(cue)
                .unwrap_or_else(|| panic!("expected valid external Opus PCM for {cue:?}"));
            assert_eq!(pcm.sample_rate_hz, 48_000);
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

            // Second lookup hits the cached Arc without re-decoding.
            let cached = bank.get_or_load(cue).expect("cached cue");
            assert!(Arc::ptr_eq(&pcm, &cached));
        }
    }

    #[test]
    fn ogg_opus_decoder_rejects_corrupt_streams() {
        assert!(decode_ogg_opus(b"").is_err());
        assert!(decode_ogg_opus(b"not-an-ogg-file").is_err());
    }
}
