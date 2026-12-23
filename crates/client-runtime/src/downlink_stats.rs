//! Client-side rolling-window downlink media diagnostics (bitrate, packet loss, and jitter).
//!
//! Tracks authenticated inbound ZVX2 media frames per `(speaker_id, stream_type)` using wrapping
//! 16-bit `channel_seq` gap detection, out-of-order late-arrival recovery, silence-pause
//! re-baselining, and RFC 3550-style inter-arrival jitter relative to nominal `ptime_ms`.

use std::collections::HashMap;
use std::time::{Duration, Instant};

const LOSS_WINDOW_SECS: u64 = 10;
const BITRATE_WINDOW_SECS: u64 = 5;
const BUCKET_COUNT: usize = LOSS_WINDOW_SECS as usize;
const TALKSPURT_GAP: Duration = Duration::from_millis(250);
const STREAM_REBASELINE_GAP: Duration = Duration::from_secs(2);
const MAX_FORWARD_SEQ_GAP: u16 = 250;

/// Snapshot of client-measured downlink media quality across all active remote voice/desktop streams.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct DownlinkStatsSnapshot {
    /// Rolling downlink packet loss percentage (`0.0..=100.0`).
    pub packet_loss_percent: f64,
    /// Recent aggregate downlink payload bitrate in bits per second.
    pub bitrate_bps: u64,
    /// Smoothed downlink inter-arrival jitter in milliseconds (`0` when idle).
    pub jitter_ms: i64,
}

impl DownlinkStatsSnapshot {
    /// Returns a quantized display key matching the signal flyout's precision (`0.1 kbps`,
    /// `0.1%`, `1 ms`) so telemetry updates fire only when visible numbers change.
    pub fn display_key(self) -> (u64, u64, i64) {
        let bitrate_tenths_kbps = ((self.bitrate_bps as f64) / 100.0).round() as u64;
        let loss_tenths_pct = (self.packet_loss_percent.clamp(0.0, 100.0) * 10.0).round() as u64;
        (bitrate_tenths_kbps, loss_tenths_pct, self.jitter_ms)
    }
}

// One-second ring-buffer slot aggregating downlink packet and payload byte counts.
#[derive(Debug, Clone, Copy, Default)]
struct Bucket {
    second_index: Option<u64>,
    packets_received: u64,
    packets_expected: u64,
    bytes: u64,
}

// Per-`(speaker_id, stream_type)` sequence tracking state for gap and re-baseline detection.
#[derive(Debug, Clone, Copy)]
struct StreamState {
    wire_epoch: u16,
    max_seq: u16,
    last_arrival: Instant,
}

/// Bounded rolling-window tracker computing aggregate downlink bitrate, packet loss, and jitter.
#[derive(Debug)]
pub struct DownlinkDiagnostics {
    origin: Option<Instant>,
    buckets: [Bucket; BUCKET_COUNT],
    streams: HashMap<(u64, u8), StreamState>,
    jitter_ms: f64,
    has_jitter: bool,
    last_media_at: Option<Instant>,
}

impl Default for DownlinkDiagnostics {
    fn default() -> Self {
        Self::new()
    }
}

impl DownlinkDiagnostics {
    /// Creates an empty [`DownlinkDiagnostics`] window.
    pub fn new() -> Self {
        Self {
            origin: None,
            buckets: [Bucket::default(); BUCKET_COUNT],
            streams: HashMap::new(),
            jitter_ms: 0.0,
            has_jitter: false,
            last_media_at: None,
        }
    }

    /// Clears all accumulated buckets and per-stream sequence state.
    pub fn reset(&mut self) {
        self.origin = None;
        self.buckets = [Bucket::default(); BUCKET_COUNT];
        self.streams.clear();
        self.jitter_ms = 0.0;
        self.has_jitter = false;
        self.last_media_at = None;
    }

    /// Records one authenticated inbound media frame received at `now`.
    #[allow(clippy::too_many_arguments)]
    pub fn observe_at(
        &mut self,
        now: Instant,
        speaker_id: u64,
        stream_type: u8,
        stream_epoch: u16,
        channel_seq: u16,
        ptime_ms: u8,
        payload_bytes: usize,
    ) {
        let origin = *self.origin.get_or_insert(now);
        let sec = now.saturating_duration_since(origin).as_secs();
        let slot = (sec as usize) % BUCKET_COUNT;
        if self.buckets[slot].second_index != Some(sec) {
            self.buckets[slot] = Bucket {
                second_index: Some(sec),
                packets_received: 0,
                packets_expected: 0,
                bytes: 0,
            };
        }
        let bucket = &mut self.buckets[slot];
        bucket.bytes = bucket.bytes.saturating_add(payload_bytes as u64);

        let key = (speaker_id, stream_type);
        match self.streams.get_mut(&key) {
            None => {
                bucket.packets_received += 1;
                bucket.packets_expected += 1;
                self.streams.insert(
                    key,
                    StreamState {
                        wire_epoch: stream_epoch,
                        max_seq: channel_seq,
                        last_arrival: now,
                    },
                );
            }
            Some(state) => {
                let elapsed = now.saturating_duration_since(state.last_arrival);
                let rebaseline =
                    state.wire_epoch != stream_epoch || elapsed >= STREAM_REBASELINE_GAP;

                if rebaseline {
                    bucket.packets_received += 1;
                    bucket.packets_expected += 1;
                    state.wire_epoch = stream_epoch;
                    state.max_seq = channel_seq;
                } else {
                    let forward_delta = channel_seq.wrapping_sub(state.max_seq);
                    if forward_delta == 0 {
                        // Duplicate packet; ignore for expected/received loss accounting.
                    } else if forward_delta < 0x8000 {
                        bucket.packets_received += 1;
                        if forward_delta <= MAX_FORWARD_SEQ_GAP {
                            bucket.packets_expected += u64::from(forward_delta);
                        } else {
                            bucket.packets_expected += 1;
                        }
                        state.max_seq = channel_seq;

                        // Update RFC 3550-style inter-arrival jitter within active talkspurts.
                        if forward_delta == 1 && elapsed < TALKSPURT_GAP && ptime_ms > 0 {
                            let expected_ms = f64::from(ptime_ms);
                            let actual_ms = elapsed.as_secs_f64() * 1000.0;
                            let variation_ms = (actual_ms - expected_ms).abs();
                            if !self.has_jitter {
                                self.jitter_ms = variation_ms;
                                self.has_jitter = true;
                            } else {
                                self.jitter_ms += (variation_ms - self.jitter_ms) / 16.0;
                            }
                        }
                    } else {
                        // Out-of-order late arrival behind `max_seq` cancels prior gap count.
                        bucket.packets_received += 1;
                    }
                }
                state.last_arrival = now;
            }
        }
        self.last_media_at = Some(now);
    }

    /// Computes the rolling-window downlink diagnostics snapshot at `now`.
    pub fn snapshot_at(&self, now: Instant) -> DownlinkStatsSnapshot {
        let Some(origin) = self.origin else {
            return DownlinkStatsSnapshot::default();
        };
        let current_sec = now.saturating_duration_since(origin).as_secs();
        let loss_min_sec = current_sec.saturating_sub(LOSS_WINDOW_SECS - 1);
        let bitrate_min_sec = current_sec.saturating_sub(BITRATE_WINDOW_SECS - 1);

        let mut received = 0u64;
        let mut expected = 0u64;
        let mut recent_bytes = 0u64;
        let mut earliest_recent_sec: Option<u64> = None;

        for bucket in &self.buckets {
            let Some(sec) = bucket.second_index else {
                continue;
            };
            if sec > current_sec || sec < loss_min_sec {
                continue;
            }
            received = received.saturating_add(bucket.packets_received);
            expected = expected.saturating_add(bucket.packets_expected);
            if sec >= bitrate_min_sec && bucket.bytes > 0 {
                recent_bytes = recent_bytes.saturating_add(bucket.bytes);
                earliest_recent_sec = Some(match earliest_recent_sec {
                    Some(prev) => prev.min(sec),
                    None => sec,
                });
            }
        }

        let total = expected.max(received);
        let packet_loss_percent = if total > 0 && expected > received {
            (((expected - received) as f64) * 100.0 / (total as f64)).clamp(0.0, 100.0)
        } else {
            0.0
        };

        let bitrate_bps = if recent_bytes > 0 {
            let active_secs = earliest_recent_sec
                .map(|start| (current_sec.saturating_sub(start) + 1).clamp(1, BITRATE_WINDOW_SECS))
                .unwrap_or(1);
            ((recent_bytes as f64) * 8.0 / (active_secs as f64)).round() as u64
        } else {
            0
        };

        let media_recent = self.last_media_at.is_some_and(|ts| {
            now.saturating_duration_since(ts) <= Duration::from_secs(LOSS_WINDOW_SECS)
        });
        let jitter_ms = if self.has_jitter && media_recent {
            self.jitter_ms.round() as i64
        } else {
            0
        };

        DownlinkStatsSnapshot {
            packet_loss_percent,
            bitrate_bps,
            jitter_ms,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steady_downlink_stream_computes_accurate_bitrate_zero_loss_and_low_jitter() {
        let mut diag = DownlinkDiagnostics::new();
        let start = Instant::now();

        // 50 packets/sec at 20ms ptime, 160 bytes/packet = 64,000 bps (64.0 kbps).
        for i in 0..100u16 {
            let ts = start + Duration::from_millis(u64::from(i) * 20);
            diag.observe_at(ts, 1001, 1, 1, i + 1, 20, 160);
        }

        let snap = diag.snapshot_at(start + Duration::from_millis(1980));
        assert_eq!(snap.packet_loss_percent, 0.0);
        assert_eq!(snap.jitter_ms, 0);
        assert!(
            (60_000..=68_000).contains(&snap.bitrate_bps),
            "expected ~64 kbps, got {} bps",
            snap.bitrate_bps
        );
    }

    #[test]
    fn sequence_gaps_out_of_order_recovery_and_jitter_are_tracked_accurately() {
        let mut diag = DownlinkDiagnostics::new();
        let start = Instant::now();

        // Receive seqs 1, 2, (drop 3), 4, 5, (drop 6), 7, 8, 9, 10 -> 2 dropped out of 10 = 20%.
        let seqs = [1u16, 2, 4, 5, 7, 8, 9, 10];
        for (idx, &seq) in seqs.iter().enumerate() {
            // Introduce +/-6ms arrival jitter on sequential pairs.
            let jitter_offset = if idx % 2 == 0 { 0 } else { 6 };
            let ts = start + Duration::from_millis(u64::from(seq) * 20 + jitter_offset);
            diag.observe_at(ts, 2002, 1, 1, seq, 20, 120);
        }

        let snap = diag.snapshot_at(start + Duration::from_millis(250));
        assert!(
            (snap.packet_loss_percent - 20.0).abs() < 0.01,
            "expected 20.0% loss, got {}",
            snap.packet_loss_percent
        );
        assert!(snap.jitter_ms > 0, "expected non-zero jitter");

        // Late arrival of seq 3 recovers one lost packet -> 1 dropped out of 10 = 10%.
        diag.observe_at(start + Duration::from_millis(260), 2002, 1, 1, 3, 20, 120);
        let recovered = diag.snapshot_at(start + Duration::from_millis(270));
        assert!(
            (recovered.packet_loss_percent - 10.0).abs() < 0.01,
            "expected 10.0% loss after out-of-order recovery, got {}",
            recovered.packet_loss_percent
        );
    }

    #[test]
    fn idle_window_decays_bitrate_loss_and_jitter_back_to_zero() {
        let mut diag = DownlinkDiagnostics::new();
        let start = Instant::now();

        diag.observe_at(start, 3003, 2, 1, 1, 20, 500);
        diag.observe_at(start + Duration::from_millis(32), 3003, 2, 1, 2, 20, 500);
        let active = diag.snapshot_at(start + Duration::from_millis(50));
        assert!(active.bitrate_bps > 0);
        assert!(active.jitter_ms > 0);

        let idle = diag.snapshot_at(start + Duration::from_secs(12));
        assert_eq!(idle.bitrate_bps, 0);
        assert_eq!(idle.packet_loss_percent, 0.0);
        assert_eq!(idle.jitter_ms, 0);
    }

    #[test]
    fn epoch_change_or_silence_pause_rebaselines_without_phantom_loss() {
        let mut diag = DownlinkDiagnostics::new();
        let start = Instant::now();

        diag.observe_at(start, 4004, 1, 1, 10, 20, 100);
        // Encoder reset with new epoch and jumped sequence should not count as loss.
        diag.observe_at(start + Duration::from_millis(40), 4004, 1, 2, 1, 20, 100);
        // Silence pause > 2s with jumped sequence should also re-baseline cleanly.
        diag.observe_at(start + Duration::from_secs(3), 4004, 1, 2, 200, 20, 100);

        let snap = diag.snapshot_at(start + Duration::from_secs(3) + Duration::from_millis(20));
        assert_eq!(snap.packet_loss_percent, 0.0);
    }
}
