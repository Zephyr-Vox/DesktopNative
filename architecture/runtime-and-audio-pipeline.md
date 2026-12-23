---
title: "Runtime and Audio Pipeline Architecture"
document_id: "zephyr-client-arch-runtime-and-audio-pipeline"
status: "active"
version: "0.1"
language: "en"
last_updated: "2026-12-23"
---

# Runtime and Audio Pipeline Architecture

This document describes the multi-crate workspace layering, integration boundaries, and data flows connecting the `zephyrvox-sdk` network control plane and the `AudioKit` audio engine in ZephyrVox DesktopNative. External behavioral contracts live in [`../spec/overview.md`](../spec/overview.md), and Phase 1 UI/Mock selections live in [`first-phase-technology.md`](first-phase-technology.md).

## 1. Workspace Layering and Unidirectional Dependency Boundaries

The client is split into six packages by responsibility, enforcing unidirectional dependencies that are guarded automatically by root-package architecture unit tests:

```text
desktop-native (GPUI UI Shell: src/app, src/ui, src/platform)
  ├── client-core      Pure domain models, settings structs, and ClientRuntime / RuntimeEvent / LocalAudioCommand contracts
  ├── game-catalog     Unified offline game catalog, non-game denylist, process matcher, and bidirectional game-title localization
  ├── client-platform  OS platform capabilities (storage, credentials, single-instance lock & IPC, tray, global hotkeys, audio device enumeration/hotplug, desktop window discovery, activity detection, power/network)
  ├── client-mock      Hardware-free, network-free in-memory MockRuntime (--mock / ZEPHYRVOX_MOCK=1)
  └── client-runtime   Production SdkRuntime (the only crate depending on zephyrvox-sdk, AudioKit, and Tokio together)
```

- `src/app` and `src/ui` consume only `client-core` contracts, `game-catalog` localization lookups, and `client-platform` window/tray abstractions; they **never depend directly** on `client-runtime`, `client-mock`, `zephyrvox-sdk`, `audiokit*`, `cpal`, `hound`, or `tokio`.
- `client-core`, `game-catalog`, `client-platform`, and `client-mock` remain free of GPUI, `zephyrvox-sdk`, `audiokit*`, and `tokio`.

## 2. `AudioKit` Integration Architecture

`client-runtime` isolates the audio backend behind the `AudioEngine` trait. Production builds wire `AudioKitEngine` (built on `audiokit-engine`), while tests can inject either `StubAudioEngine` or an `AudioKitEngine` backed by `VirtualAudioHost`.

### 2.1 Standby-First Lifecycle and Unified Output Stream

- At startup, the engine enters `EngineLifecycleState::Standby`: neither microphone nor speaker devices are opened, and the audio worker thread blocks on a condition variable (zero idle CPU).
- **UI Sound Cues (`SoundCue`)**: The legacy standalone `cpal` output pipeline in the UI shell has been removed. The six bundled WAV cues are decoded once at `client-runtime` startup into `SoundCuePcm` and submitted through `LocalAudioCommand::PlaySoundCue` into `AudioKit`'s `StreamKind::Other` mixing bus. While in `Standby`, the engine lazily opens the user-selected output device and automatically releases it after 500 ms of idle time once playback finishes; during an active call, cues mix directly into the same output stream through the master limiter alongside remote audio, avoiding dual-stream conflicts and strictly respecting the selected output device and volume.
- **Voice Channel Attachment (`AttachSession` / `DetachSession`)**: Joining a voice channel opens the selected output and input devices (automatically degrading to `Active { listen_only: true }` with an `AppError::Audio` notification when no microphone is present or permission is denied). Switching channels within the same server keeps the hardware streams open and clears only stale remote tracks to prevent device-reopen pops. Leaving a channel or invalidating the session returns the engine to `Standby`.

### 2.2 Duplex UDP Media Bridge and Dynamic Frame-Duration Switching

- **Uplink (`AudioKit` → `zephyrvox-sdk::VoiceSession`)**: `EngineEventSink::on_outbound_packet` pushes Protocol v2 `OutboundMedia` (`CodecId::OPUS`, explicit `ptime_ms`, per-stream `stream_epoch`, `channel_seq`) directly from the audio worker thread to `VoiceSession::try_send_media` with zero polling (`StreamKind::Voice -> StreamTypeId::MIC(1)`, `StreamKind::Desktop -> StreamTypeId::DESKTOP_AUDIO(2)`), and propagates `VoiceSession::max_payload()` into `EngineAudioSettings::max_payload_bytes`.
- **Downlink (`VoiceSession::subscribe_media()` → `AudioKit`)**: A background Tokio task constructs `SourceKey` from `(SourceId = speaker_id, StreamId = stream_type)` so that a member's voice stream and desktop audio stream maintain independent decoders, jitter buffers, and per-user mixing parameters. Inbound ZVX2 frames carry explicit `codec_id`, `ptime_ms` (`10 / 20 / 40 / 60 ms`), `stream_epoch`, and `channel_seq` directly in the wire header (eliminating Opus TOC sniffing); whenever a session switches or a remote peer bumps `stream_epoch` / changes `ptime_ms`, incrementing `StreamEpoch` prompts `AudioKit` to rebuild the decoder seamlessly.
- **Automatic Overload Downgrade**: Subscribes to `CongestionLevel::Overloaded` in server `voice.stats`. When `auto_overload_downgrade` is enabled, the outbound frame duration steps up one tier (`10 → 20 → 40 → 60 ms`) to lower packet rate (PPS), and reverts automatically once congestion returns to `Normal`.

### 2.3 Settings Mapping, Multi-Server Isolation, and Event Loop Closure

- **Device and Desktop Source Mapping**: `"default"` maps to `None` (follows the OS default endpoint), while `"wasapi:..."` / `"pulseaudio:..."` pass directly to `cpal`. Desktop audio source `"system_loopback"` maps to `DesktopCaptureTarget::SystemLoopback`, and Windows process targets `"winproc:<pid>"` map to `DesktopCaptureTarget::ProcessTree { process_id, include_tree: true }`.
- **Hybrid RNN-VAD and DSP**: The UI "voice activation sensitivity" (`0..=100`, default `42`) maps uniformly in `client-core` to energy gate thresholds (`enter_dbfs = -15.0 - 0.50 * sensitivity`, `exit_dbfs = enter_dbfs - 5.0`, `hangover_ms = 260 ms`), working jointly with `AudioKit`'s built-in pure-Rust WebRTC RNN-VAD (`SonoraSpeechVad`, `speech_probability_threshold = 0.90 - 0.0025 * sensitivity`, confirmed across 3 consecutive frames / 30 ms) to suppress false triggers from steady fan or background noise. `ai_noise_suppression` maps to Sonora `VeryHigh` suppression, `ns_enabled` maps to `Moderate`, and `aec_enabled` / `agc_enabled` map directly to Sonora APM toggles.
- **Multi-Server Per-User Mixing and Departure Cleanup**: `attach_voice_session_for(server_id, ...)` loads the target server's `user_audio` mix table from the persistent `SettingsStore` and clears leftover overrides from other servers. When a snapshot shows a remote peer leaving the current channel, the runtime proactively issues `RemoveRemoteSource` to release decoding resources.
- **Telemetry, Live Metering, and Error Feedback**: `local_speaking` and `local_input_dbfs` from `EngineEventSink::on_telemetry` flow back to the UI via `VoiceTelemetry`, driving local speaking highlights and the settings live input level meter (with VAD threshold marker). `DesktopCaptureEnded` forwards as `RuntimeEvent::DesktopAudioStopped { reason }` so the UI resets sharing state immediately and shows a non-blocking notice when a target process exits or capture fails. `CaptureDegraded` and `DeviceLost` surface through the global `RuntimeEvent::BackgroundError` (`AppError::Audio`) channel.

## 3. Automated Testing Layers

- **Pure Logic Unit Tests** (`client-runtime::audio_engine::{cues, mapping}`): Verify decoding of all bundled cue WAVs, settings and sensitivity mappings, desktop source parsing, and ZVX2 `PacketDuration` ↔ `ptime_ms` mapping.
- **Hardware-Free Control Plane Integration Tests** (`crates/client-runtime/tests/sdk_runtime_integration.rs`): Inject `StubAudioEngine` and `zephyrvox-testkit` to rapidly verify Protocol v2 login, state sync, keyset pagination, permissions, voice ownership isolation, device hotplug, media caching, and persistence.
- **Virtual-Hardware End-to-End Audio Integration Tests** (`crates/client-runtime/tests/audiokit_runtime_integration.rs`): Combine the real `SdkRuntime`, `AudioKitEngine` (`VirtualAudioHost`), and encrypted loopback ZVX2 UDP (`MockUdpVoicePeer`) to validate lazy Standby cue playback, full-duplex Opus transport, local speaking telemetry, dynamic remote 20 ms → 40 ms frame-duration switching via wire `ptime_ms`/`stream_epoch`, per-user muting, and desktop audio capture and abnormal-termination feedback end to end.
