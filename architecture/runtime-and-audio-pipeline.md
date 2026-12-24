---
title: "Runtime and Audio Pipeline Architecture"
document_id: "zephyr-client-arch-runtime-and-audio-pipeline"
status: "active"
version: "0.3"
language: "en"
last_updated: "2026-12-24"
---

# Runtime and Audio Pipeline Architecture

This document describes the 6-crate workspace layering, integration boundaries, audio and telemetry pipelines, unified offline game catalog, and desktop platform services in ZephyrVox DesktopNative. External behavioral contracts live in [`../spec/overview.md`](../spec/overview.md), and the historical Phase 1 baseline lives in [`first-phase-technology.md`](first-phase-technology.md).

## 1. Workspace Layering and Unidirectional Dependency Boundaries

The client is split into six packages by responsibility, enforcing unidirectional dependencies guarded automatically by root-package architecture unit tests in `src/main.rs`:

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

## 2. `AudioKit` Integration, Telemetry, and Recording

`client-runtime` isolates the audio backend behind the `AudioEngine` trait. Production builds wire `AudioKitEngine` (built on `audiokit-engine`), while tests can inject either `StubAudioEngine` or an `AudioKitEngine` backed by `VirtualAudioHost`.

### 2.1 Standby-First Lifecycle and Unified Output Stream

- At startup, the engine enters `EngineLifecycleState::Standby`: neither microphone nor speaker devices are opened, neural denoiser weights are unloaded (0 bytes resident), and the audio worker thread blocks on a condition variable (zero idle CPU).
- **UI Sound Cues (`SoundCue`)**: External sidecar Ogg Opus cues (`resources/audio/*.opus`) are decoded lazily on first playback by `LazyCueBank` into `SoundCuePcm` and submitted through `LocalAudioCommand::PlaySoundCue` into `AudioKit`'s `StreamKind::Other` mixing bus. While in `Standby`, the engine lazily opens the selected output device and releases it after 500 ms of idle time; during an active call, cues mix directly into the active output stream through the master limiter alongside remote audio.
- **Voice Channel Attachment (`AttachSession` / `DetachSession`)**: Joining a voice channel opens the selected output and input devices (degrading to `Active { listen_only: true }` with an `AppError::Audio` notice if no microphone is available or permission is denied), starts the OS desktop audio window watcher on demand, and loads the selected `.zvdenoise` model asynchronously on a blocking worker when AI noise suppression is enabled. Switching channels within the same server keeps hardware streams and loaded weights active and clears only stale remote tracks. Leaving a channel or invalidating the session stops the desktop window watcher, releases loaded neural denoiser weights off-thread, and returns the engine to `Standby`.

### 2.2 Duplex UDP Media Bridge, Downlink Diagnostics, and Overload Handling

- **Uplink (`AudioKit` → `zephyrvox-sdk::VoiceSession`)**: `EngineEventSink::on_outbound_packet` pushes Protocol v2 `OutboundMedia` (`CodecId::OPUS`, explicit `ptime_ms`, per-stream `stream_epoch`, `channel_seq`) directly from the audio worker thread to `VoiceSession::try_send_media` with zero polling (`StreamKind::Voice -> StreamTypeId::MIC(1)`, `StreamKind::Desktop -> StreamTypeId::DESKTOP_AUDIO(2)`), propagating `VoiceSession::max_payload()` into `EngineAudioSettings::max_payload_bytes`.
- **Downlink (`VoiceSession::subscribe_media()` → `AudioKit`)**: A background Tokio task maps `(SourceId = speaker_id, StreamId = stream_type)` to `SourceKey` so each member's microphone and desktop audio streams maintain independent decoders, jitter buffers, and per-user mix parameters. Inbound `ZVX2` headers carry explicit `codec_id`, `ptime_ms` (`10 / 20 / 40 / 60 ms`), `stream_epoch`, and `channel_seq`; bumping `StreamEpoch` on wire epoch or frame-duration changes resets decoders cleanly.
- **Client-Side Downlink Telemetry (`downlink_stats.rs`)**: Alongside server-reported uplink `voice.stats`, the inbound media bridge feeds authenticated frames into `DownlinkDiagnostics` to compute rolling-window downlink bitrate (5 s), wrapping 16-bit sequence packet loss with out-of-order recovery and pause/epoch re-baselining (10 s), and RFC 3550-style inter-arrival jitter. Snapshots publish at 1 Hz (coalesced by display precision) into `VoiceStats` so the signal flyout presents unified `↑ up • ↓ down` diagnostics.
- **Automatic Overload Downgrade**: Subscribes to `CongestionLevel::Overloaded` in server `voice.stats`. When `auto_overload_downgrade` is enabled, outbound `ptime_ms` steps up one tier (`10 → 20 → 40 → 60 ms`) to reduce packet rate and reverts automatically once congestion clears.

### 2.3 Settings Mapping, Recording, and Multi-Server Isolation

- **Device and Desktop Source Mapping**: `"default"` maps to `None` (follows the OS default endpoint), while `"wasapi:..."` / `"pulseaudio:..."` pass directly to `cpal`. Desktop audio source `"system_loopback"` maps to `DesktopCaptureTarget::SystemLoopback`, and Windows process targets `"winproc:<pid>"` map to `DesktopCaptureTarget::ProcessTree { process_id, include_tree: true }`.
- **Hybrid RNN-VAD, DSP, and On-Demand SIMD Neural Denoising**: Voice activation thresholds map in `client-core` onto `AudioKit`'s pure-Rust WebRTC RNN-VAD (`SonoraSpeechVad`) and Sonora APM controls (`aec_enabled`, `noise_suppression`, `agc_enabled`). AI noise suppression (`Off`, `Auto`, `Fast`, `Quality`) runs pure-Rust SIMD neural kernels in `audiokit-processing-denoise` (`Split-Band GTCRN` for `Fast` / gaming in `Auto`, `DeepFilterNet3-LL` for `Quality` / non-gaming in `Auto`) backed by external `.zvdenoise` weight archives (`resources/models/`). Capture DSP runs `HPF + Linear AEC3 -> Neural Denoiser -> Post-AGC2 + Limiter -> VAD/Gate -> Opus` (automatically bypassing classical Sonora NS whenever neural denoising is active), keeping audio/DSP crates compiled at `opt-level = 3` in release builds.
- **Voice Channel Recording**: Captures post-mix voice audio locally using Opus encoding with configurable pre-record ring buffering, duration limits, bitrate, and storage quotas, keeping all recording settings strictly device-local.
- **Multi-Server Isolation and Persistence**: `SettingsStore` performs debounced atomic writes to `settings.json` with synchronous `flush_settings()` on exit. `SyncedSettingsPayload` projects only portable preferences for ZephyrPass cloud sync; device-local fields (`ui_scale`, `window_geometry`, `audio` device IDs, `recording`, `user_audio`, `log_level`, `hide_startup_console`) never trigger or get overwritten by cloud sync.

## 3. Unified Game Catalog and Desktop Platform Services

- **Unified Offline Game Catalog (`crates/game-catalog`)**:
  - Stores categorized non-game exclusions (`data/denylist.json`) and tiered game shards (`data/games/curated_*.json`, optional `imported_*.json`) as a single source of truth shared by Windows process detection (`client-platform`) and UI presence localization (`src/ui/components/games.rs`).
  - `build.rs` directly shares `src/schema.rs` and `src/normalize.rs` to validate schema invariants (unique IDs, unique aliases, unique Steam AppIDs, denylist safety, and disambiguation of shared executables via `path_suffix` or `window_titles`) and packs a deflate-compressed bundle into the binary, loaded lazily into an $O(1)$ `GameCatalogIndex` with overlay merging support.
  - `scripts/sync-game-catalog.py` provides an offline/online importer for generating schema-valid `imported` shards against the curated baseline and denylist.
- **Release-Only Single-Instance Lock & Activation IPC (`crates/client-platform/src/single_instance.rs`)**:
  - Enforced in release builds (`#[cfg(not(debug_assertions))]`) per canonicalized data directory so isolated `ZEPHYRVOX_DATA_DIR` launches never collide while duplicate launches against the same profile forward their CLI arguments to the primary instance and exit silently.
  - Uses a session-local Named Mutex + overlapped Named Pipe (`PIPE_REJECT_REMOTE_CLIENTS`) + `AllowSetForegroundWindow` on Windows, and an advisory file lock + `0600` Unix Domain Socket on Linux/macOS, relying on OS handle reclamation so abnormal exits never leave stale locks.
- **Window Lifecycle & Geometry Persistence (`src/platform/mod.rs`)**:
  - `DesktopSession` coordinates `QuitMode::Explicit` tray residency, single-instance activation restoration, and ordered exit teardown (capturing final window geometry, flushing settings, shutting down `SdkRuntime`, and releasing the single-instance guard last).
  - `observe_window_bounds` and pre-hide/pre-quit snapshots persist normalized `WindowGeometry` (`width`, `height`, `maximized`), preserving windowed restore dimensions across maximize transitions, ignoring minimized/transient states, and clamping restored sizes to the active display.

## 4. Automated Testing Layers

- **Pure Domain & Catalog Unit Tests** (`client-core`, `game-catalog`, `client-platform`): Verify settings sanitization, portable vs device-local cloud-sync isolation, catalog disambiguation and bidirectional localization, single-instance lock & IPC forwarding, and window geometry clamping/capture.
- **Runtime & Audio Unit Tests** (`client-runtime`): Verify lazy sidecar Opus cue decoding, `.zvdenoise` model resolution/loading, settings and VAD/AI-NS mappings, desktop source parsing, ZVX2 `PacketDuration` ↔ `ptime_ms` mapping, activity FSM transitions, and `DownlinkDiagnostics` rolling-window bitrate/loss/jitter math.
- **Architecture Boundary & UI Token Tests** (`src/main.rs`, `src/ui/`): Enforce unidirectional crate dependency boundaries across `src/app`, `src/ui`, and all headless crates; verify i18n `en` / `zh-CN` key parity, icon asset presence, embedded font headers, and window minimum-size layout budgets.
- **Hardware-Free Control Plane Integration Tests** (`crates/client-runtime/tests/sdk_runtime_integration.rs`): Inject `StubAudioEngine` and `zephyrvox-testkit` to verify Protocol v2 login, state sync, keyset pagination, permissions, voice ownership isolation, device hotplug, on-demand desktop window watcher lifecycle, media caching, and persistence.
- **Virtual-Hardware End-to-End Audio Integration Tests** (`crates/client-runtime/tests/audiokit_runtime_integration.rs`): Combine real `SdkRuntime`, `AudioKitEngine` (`VirtualAudioHost`), and encrypted loopback ZVX2 UDP (`MockUdpVoicePeer`) to validate Standby cue playback, on-demand neural denoiser loading/hot-switching/teardown, full-duplex Opus transport, speaking telemetry, dynamic frame-duration switching, per-user muting, and desktop audio capture end to end.
