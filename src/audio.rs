//! Embedded UI sound cue playback built on `cpal` + `hound` (aligned with `AudioKit`).
//!
//! All six WAV assets are embedded into the binary so audio cues work without external asset
//! files. Decoding, resampling, and `cpal` output stream lifecycle run on a dedicated background
//! thread so triggering cues from GPUI event handlers never blocks the UI thread.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, StreamConfig};
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

const MIC_UNMUTE_WAV: &[u8] = include_bytes!("../assets/audio/mic-unmute.wav");
const MIC_MUTE_WAV: &[u8] = include_bytes!("../assets/audio/mic-mute.wav");
const SPEAKER_UNDEAFEN_WAV: &[u8] = include_bytes!("../assets/audio/speaker-undeafen.wav");
const SPEAKER_DEAFEN_WAV: &[u8] = include_bytes!("../assets/audio/speaker-deafen.wav");
const CHANNEL_JOIN_WAV: &[u8] = include_bytes!("../assets/audio/channel-join.wav");
const CHANNEL_LEAVE_WAV: &[u8] = include_bytes!("../assets/audio/channel-leave.wav");

const MAX_CONCURRENT_CUES: usize = 8;
const IDLE_STREAM_TIMEOUT: Duration = Duration::from_secs(3);

/// Discrete local UI feedback sound effects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundCue {
    /// Microphone enabled / unmuted (`1-1`).
    MicUnmute,
    /// Microphone disabled / muted (`1-2`).
    MicMute,
    /// Speaker enabled / undeafened (`2-1`).
    SpeakerUndeafen,
    /// Speaker disabled / deafened (`2-2`).
    SpeakerDeafen,
    /// Entered or switched into a voice channel (`3-1`).
    ChannelJoin,
    /// Left the active voice channel (`3-2`).
    ChannelLeave,
}

impl SoundCue {
    const ALL: [Self; 6] = [
        Self::MicUnmute,
        Self::MicMute,
        Self::SpeakerUndeafen,
        Self::SpeakerDeafen,
        Self::ChannelJoin,
        Self::ChannelLeave,
    ];

    // Returns the dense array slot for this cue.
    const fn index(self) -> usize {
        match self {
            Self::MicUnmute => 0,
            Self::MicMute => 1,
            Self::SpeakerUndeafen => 2,
            Self::SpeakerDeafen => 3,
            Self::ChannelJoin => 4,
            Self::ChannelLeave => 5,
        }
    }

    // Returns the raw embedded WAV bytes for this cue.
    const fn wav_bytes(self) -> &'static [u8] {
        match self {
            Self::MicUnmute => MIC_UNMUTE_WAV,
            Self::MicMute => MIC_MUTE_WAV,
            Self::SpeakerUndeafen => SPEAKER_UNDEAFEN_WAV,
            Self::SpeakerDeafen => SPEAKER_DEAFEN_WAV,
            Self::ChannelJoin => CHANNEL_JOIN_WAV,
            Self::ChannelLeave => CHANNEL_LEAVE_WAV,
        }
    }
}

/// Decoded interleaved floating-point PCM buffer for a single cue.
#[derive(Debug, Clone)]
struct DecodedCue {
    sample_rate: u32,
    channels: u16,
    samples: Arc<[f32]>,
}

// Single in-flight cue instance being mixed inside the real-time audio callback.
struct ActiveCue {
    samples: Arc<[f32]>,
    cursor: usize,
    gain: f32,
}

// Shared mixer state accessed by the worker thread (pushing cues) and audio callback (try_lock).
struct MixerState {
    active: Vec<ActiveCue>,
}

// Active `cpal` output stream owned exclusively by the background audio worker thread.
struct ActiveOutput {
    _stream: cpal::Stream,
    mixer: Arc<Mutex<MixerState>>,
    playing: Arc<AtomicBool>,
    errored: Arc<AtomicBool>,
    sample_rate: u32,
    channels: u16,
}

/// Non-blocking local sound cue player backed by a dedicated background `cpal` worker thread.
pub struct SoundEngine {
    tx: mpsc::Sender<(SoundCue, f32)>,
}

impl SoundEngine {
    /// Spawns the background sound cue worker thread and pre-decodes embedded WAV assets.
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel::<(SoundCue, f32)>();
        let spawn_result = std::thread::Builder::new()
            .name("zv-ui-audio".to_string())
            .spawn(move || run_audio_worker(rx));
        if let Err(err) = spawn_result {
            tracing::warn!(%err, "failed to spawn UI audio worker thread");
        }
        Self { tx }
    }

    /// Enqueues `cue` for asynchronous playback scaled by `volume_percent` (`0.0..=200.0`).
    ///
    /// Never blocks the UI thread and silently degrades if no audio device is available.
    pub fn play(&self, cue: SoundCue, volume_percent: f32) {
        let gain = (volume_percent / 100.0).clamp(0.0, 2.0);
        if gain <= 0.001 {
            return;
        }
        let _ = self.tx.send((cue, gain));
    }
}

impl Default for SoundEngine {
    fn default() -> Self {
        Self::new()
    }
}

// Background worker owning the decoded cue table and lazily managed `cpal` output stream.
fn run_audio_worker(rx: mpsc::Receiver<(SoundCue, f32)>) {
    let decoded: Vec<Option<DecodedCue>> = SoundCue::ALL
        .into_iter()
        .map(|cue| match decode_wav(cue.wav_bytes()) {
            Ok(pcm) => Some(pcm),
            Err(err) => {
                tracing::warn!(?cue, %err, "failed to decode embedded UI sound cue");
                None
            }
        })
        .collect();

    let mut output: Option<ActiveOutput> = None;

    loop {
        let next = if output.is_some() {
            match rx.recv_timeout(IDLE_STREAM_TIMEOUT) {
                Ok(item) => Some(item),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    // Release the OS audio stream once playback finishes and remains idle.
                    let is_idle = output
                        .as_ref()
                        .is_some_and(|out| !out.playing.load(Ordering::Acquire));
                    if is_idle {
                        output = None;
                    }
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(item) => Some(item),
                Err(_) => break,
            }
        };

        let Some((cue, gain)) = next else {
            continue;
        };
        let Some(source) = decoded.get(cue.index()).and_then(Option::as_ref) else {
            continue;
        };

        // Re-open the output stream if absent or if the backend reported an error.
        let needs_reopen = output
            .as_ref()
            .is_none_or(|out| out.errored.load(Ordering::Acquire));
        if needs_reopen {
            output = match open_output_stream() {
                Ok(stream) => Some(stream),
                Err(err) => {
                    tracing::warn!(%err, "UI sound cue playback unavailable");
                    None
                }
            };
        }

        let Some(out) = output.as_ref() else {
            continue;
        };

        let adapted = adapt_pcm(source, out.sample_rate, out.channels);
        if let Ok(mut mixer) = out.mixer.lock() {
            if mixer.active.len() >= MAX_CONCURRENT_CUES {
                mixer.active.remove(0);
            }
            mixer.active.push(ActiveCue {
                samples: adapted,
                cursor: 0,
                gain,
            });
            out.playing.store(true, Ordering::Release);
        }
    }
}

// Opens the default platform output device stream via `cpal::default_host()` (PulseAudio first on
// Linux when available, WASAPI on Windows, CoreAudio on macOS).
fn open_output_stream() -> Result<ActiveOutput, String> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| format!("no default audio output device on host {:?}", host.id()))?;
    let supported = device
        .default_output_config()
        .map_err(|err| format!("default output config failed on {:?}: {err}", host.id()))?;
    let sample_format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let sample_rate = config.sample_rate;
    let channels = config.channels;
    tracing::debug!(
        host = ?host.id(),
        sample_rate,
        channels,
        ?sample_format,
        "opened UI audio output stream"
    );

    let mixer = Arc::new(Mutex::new(MixerState {
        active: Vec::with_capacity(MAX_CONCURRENT_CUES),
    }));
    let playing = Arc::new(AtomicBool::new(false));
    let errored = Arc::new(AtomicBool::new(false));

    let err_flag = Arc::clone(&errored);
    let err_fn = move |err: cpal::Error| {
        tracing::warn!(%err, "UI audio output stream error");
        err_flag.store(true, Ordering::Release);
    };

    let stream = match sample_format {
        SampleFormat::F32 => build_stream::<f32>(&device, config, &mixer, &playing, err_fn)?,
        SampleFormat::F64 => build_stream::<f64>(&device, config, &mixer, &playing, err_fn)?,
        SampleFormat::I16 => build_stream::<i16>(&device, config, &mixer, &playing, err_fn)?,
        SampleFormat::I32 => build_stream::<i32>(&device, config, &mixer, &playing, err_fn)?,
        SampleFormat::U16 => build_stream::<u16>(&device, config, &mixer, &playing, err_fn)?,
        other => return Err(format!("unsupported audio output sample format: {other:?}")),
    };

    stream
        .play()
        .map_err(|err| format!("failed to start audio output stream: {err}"))?;

    Ok(ActiveOutput {
        _stream: stream,
        mixer,
        playing,
        errored,
        sample_rate,
        channels,
    })
}

// Builds a typed `cpal` output stream whose callback mixes active cues without allocating or blocking.
fn build_stream<T>(
    device: &cpal::Device,
    config: StreamConfig,
    mixer: &Arc<Mutex<MixerState>>,
    playing: &Arc<AtomicBool>,
    err_fn: impl FnMut(cpal::Error) + Send + 'static,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + FromSample<f32>,
{
    let mixer = Arc::clone(mixer);
    let playing = Arc::clone(playing);
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                mix_into_output(data, &mixer, &playing);
            },
            err_fn,
            None,
        )
        .map_err(|err| format!("failed to build output stream: {err}"))
}

// Real-time audio callback: mixes active cues into `output` without blocking or heap allocations.
fn mix_into_output<T>(output: &mut [T], mixer: &Mutex<MixerState>, playing: &AtomicBool)
where
    T: SizedSample + FromSample<f32>,
{
    let zero = T::from_sample(0.0_f32);
    let Ok(mut state) = mixer.try_lock() else {
        output.fill(zero);
        return;
    };

    if state.active.is_empty() {
        output.fill(zero);
        playing.store(false, Ordering::Release);
        return;
    }

    for out_sample in output.iter_mut() {
        let mut mixed = 0.0_f32;
        for cue in &mut state.active {
            if let Some(&sample) = cue.samples.get(cue.cursor) {
                mixed += sample * cue.gain;
                cue.cursor += 1;
            }
        }
        *out_sample = T::from_sample(mixed.clamp(-1.0, 1.0));
    }

    state.active.retain(|cue| cue.cursor < cue.samples.len());
    if state.active.is_empty() {
        playing.store(false, Ordering::Release);
    }
}

// Decodes an in-memory WAV blob into normalized interleaved `f32` PCM samples via `hound`.
fn decode_wav(bytes: &[u8]) -> Result<DecodedCue, String> {
    let mut reader = hound::WavReader::new(Cursor::new(bytes))
        .map_err(|err| format!("invalid WAV header: {err}"))?;
    let spec = reader.spec();
    if spec.channels == 0 || spec.sample_rate == 0 {
        return Err("invalid WAV stream parameters".to_string());
    }

    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| format!("float WAV decode error: {err}"))?,
        hound::SampleFormat::Int => {
            let max_amp = ((1_i64 << (spec.bits_per_sample.saturating_sub(1))) as f32).max(1.0);
            reader
                .samples::<i32>()
                .map(|sample| sample.map(|v| (v as f32 / max_amp).clamp(-1.0, 1.0)))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|err| format!("integer WAV decode error: {err}"))?
        }
    };

    if samples.is_empty() {
        return Err("WAV contains no PCM samples".to_string());
    }

    Ok(DecodedCue {
        sample_rate: spec.sample_rate,
        channels: spec.channels,
        samples: Arc::from(samples),
    })
}

// Adapts a decoded cue to the target device sample rate and channel count using linear resampling.
fn adapt_pcm(source: &DecodedCue, dst_rate: u32, dst_channels: u16) -> Arc<[f32]> {
    if source.sample_rate == dst_rate && source.channels == dst_channels {
        return Arc::clone(&source.samples);
    }

    let src_ch = usize::from(source.channels.max(1));
    let dst_ch = usize::from(dst_channels.max(1));
    let src_frames = source.samples.len() / src_ch;
    if src_frames == 0 {
        return Arc::from(Vec::new());
    }

    let dst_frames =
        ((src_frames as u64 * u64::from(dst_rate)) / u64::from(source.sample_rate)).max(1) as usize;
    let ratio = f64::from(source.sample_rate) / f64::from(dst_rate);
    let mut out = Vec::with_capacity(dst_frames * dst_ch);

    for dst_idx in 0..dst_frames {
        let src_pos = dst_idx as f64 * ratio;
        let idx0 = (src_pos.floor() as usize).min(src_frames - 1);
        let idx1 = (idx0 + 1).min(src_frames - 1);
        let frac = (src_pos - idx0 as f64) as f32;

        // Read interpolated frame in source channel layout, then map to destination channels.
        let sample_at = |ch: usize| -> f32 {
            let s0 = source.samples[idx0 * src_ch + ch];
            let s1 = source.samples[idx1 * src_ch + ch];
            s0 + (s1 - s0) * frac
        };

        if dst_ch == 1 {
            let mut sum = 0.0_f32;
            for ch in 0..src_ch {
                sum += sample_at(ch);
            }
            out.push(sum / src_ch as f32);
        } else if src_ch == 1 {
            let mono = sample_at(0);
            for _ in 0..dst_ch {
                out.push(mono);
            }
        } else {
            for ch in 0..dst_ch {
                out.push(if ch < src_ch { sample_at(ch) } else { 0.0 });
            }
        }
    }

    Arc::from(out)
}

#[cfg(test)]
mod tests {
    use super::{SoundCue, adapt_pcm, decode_wav};

    #[test]
    fn embedded_audio_cues_decode_to_valid_pcm() {
        for cue in SoundCue::ALL {
            let decoded = decode_wav(cue.wav_bytes())
                .unwrap_or_else(|err| panic!("failed to decode {cue:?}: {err}"));
            assert_eq!(decoded.sample_rate, 44_100);
            assert_eq!(decoded.channels, 2);
            assert!(
                !decoded.samples.is_empty(),
                "decoded cue {cue:?} should contain audio frames"
            );
            assert_eq!(decoded.samples.len() % usize::from(decoded.channels), 0);
        }
    }

    #[test]
    fn adapt_pcm_resamples_rate_and_channel_layout() {
        let decoded = decode_wav(SoundCue::MicUnmute.wav_bytes()).expect("valid mic-unmute wav");
        let stereo_48k = adapt_pcm(&decoded, 48_000, 2);
        assert_eq!(stereo_48k.len() % 2, 0);
        assert!(stereo_48k.len() > decoded.samples.len());

        let mono_48k = adapt_pcm(&decoded, 48_000, 1);
        assert_eq!(mono_48k.len() * 2, stereo_48k.len());
    }
}
