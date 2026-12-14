---
title: "运行时与音频管线架构"
document_id: "zephyr-client-arch-runtime-and-audio-pipeline"
status: "active"
version: "0.1"
language: "zh-CN"
last_updated: "2026-12-14"
---

# 运行时与音频管线架构

本文记录 ZephyrVox DesktopNative 多 crate Workspace 演进后的运行时分层、`zephyrvox-sdk` 网络控制面与 `AudioKit` 音频引擎的集成边界及数据流设计。外部行为契约见 [`../spec/overview.md`](../spec/overview.md)，首期 UI 与 Mock 选型见 [`first-phase-technology.md`](first-phase-technology.md)。

## 1. Workspace 分层与单向依赖边界

客户端按职责拆分为 5 个包，严格维持单向依赖并通过根包架构单测自动守护：

```text
desktop-native (GPUI UI Shell: src/app, src/ui, src/platform)
  ├── client-core      纯领域模型、设置结构、ClientRuntime / RuntimeEvent / LocalAudioCommand 契约
  ├── client-platform  OS 平台能力（存储、凭证、托盘、全局热键、音频设备枚举/热插拔、桌面窗口发现、活动检测、电源/网络）
  ├── client-mock      无硬件无网络的内存 MockRuntime（--mock / ZEPHYRVOX_MOCK=1）
  └── client-runtime   生产 SdkRuntime（唯一同时依赖 zephyrvox-sdk、AudioKit 与 Tokio 的 crate）
```

- `src/app` 与 `src/ui` 只消费 `client-core` 契约与 `client-platform` 窗口/托盘抽象，**不直接依赖** `client-runtime`、`client-mock`、`zephyrvox-sdk`、`audiokit*`、`cpal`、`hound` 或 `tokio`。
- `client-core`、`client-platform`、`client-mock` 均保持无 GPUI、无 `zephyrvox-sdk`、无 `audiokit*`、无 `tokio`。

## 2. `AudioKit` 集成架构

`client-runtime` 通过抽象 trait `AudioEngine` 隔离音频引擎实现，生产环境默认装配 `AudioKitEngine`（基于 `audiokit-engine`），测试可按需注入 `StubAudioEngine` 或基于 `VirtualAudioHost` 的 `AudioKitEngine`。

### 2.1 Standby-first 生命周期与统一输出流

- 启动时以 `EngineLifecycleState::Standby` 运行：不打开任何麦克风与扬声器设备，音频工作线程阻塞在条件变量上（零空闲 CPU）。
- **界面提示音（`SoundCue`）**：原 UI 壳层的独立 `cpal` 输出管线已彻底移除；6 个内嵌 WAV 提示音由 `client-runtime` 启动时解码一次为 `SoundCuePcm`，经 `LocalAudioCommand::PlaySoundCue` 统一送入 `AudioKit` 的 `StreamKind::Other` 混音总线。Standby 状态下按需懒打开用户选定的输出设备并在播放结束空闲 500 ms 后自动回收，通话中直接与远端音频在同一输出流内经主限幅器混音输出，避免双输出流冲突且严格遵循用户选定的输出设备与音量。
- **语音频道附着（`AttachSession` / `DetachSession`）**：加入语音频道时打开所选输出与输入设备（无麦或权限被拒时自动降级为 `Active { listen_only: true }` 并通过 `AppError::Audio` 提示）；同服务器跨频道切换时保持硬件流开启仅清理旧频道远端轨道，避免设备重开爆音；离开频道或会话失效时回到 `Standby`。

### 2.2 双工 UDP 媒体桥接与动态帧长切换

- **上行（`AudioKit` → `zephyrvox-sdk::VoiceSession`）**：通过 `EngineEventSink::on_outbound_packet` 在音频工作线程零轮询直推 `OutboundMedia` 至 `VoiceSession::try_send_media`（`StreamKind::Voice -> StreamTypeId::MIC(1)`、`StreamKind::Desktop -> StreamTypeId::DESKTOP_AUDIO(2)`），并同步 `VoiceSession::max_payload()` 到 `EngineAudioSettings::max_payload_bytes`。
- **下行（`VoiceSession::subscribe_media()` → `AudioKit`）**：在 Tokio 后台任务中按 `(SourceId = speaker_id, StreamId = stream_type)` 构造 `SourceKey`，确保同一成员的语音流与桌面音频流拥有独立解码器、抖动缓冲与单人混音参数；通过解析 RFC 6716 Opus TOC 字节识别实际包长（`10 / 20 / 40 / 60 ms`），在会话切换或远端动态更改帧长时递增 `StreamEpoch` 触发 `AudioKit` 无缝重建解码器。
- **过载自动降帧**：监听服务端 `voice.stats` 的 `CongestionLevel::Overloaded`，当启用 `auto_overload_downgrade` 时自动将发送帧长升一档（`10 → 20 → 40 → 60 ms`）以降低发包 PPS，恢复 `Normal` 后自动还原。

### 2.3 设置映射、多服务器隔离与事件闭环

- **设备与桌面源映射**：`"default"` 映射为 `None`（跟随 OS 默认端点），`"wasapi:..."` / `"pulseaudio:..."` 直接透传给 `cpal`；桌面音频源 `"system_loopback"` 映射为 `DesktopCaptureTarget::SystemLoopback`，Windows 进程目标 `"winproc:<pid>"` 映射为 `DesktopCaptureTarget::ProcessTree { process_id, include_tree: true }`。
- **混合 RNN-VAD 与 DSP**：UI「语音触发灵敏度」（`0..=100`，默认 `42`）在 `client-core` 中统一映射为能量激活门限（`enter_dbfs = -15.0 - 0.50 * sensitivity`，`exit_dbfs = enter_dbfs - 5.0`，`hangover_ms = 260 ms`），并与 `AudioKit` 内置的 WebRTC 纯 Rust RNN-VAD（`SonoraSpeechVad`，`speech_probability_threshold = 0.90 - 0.0025 * sensitivity`，连续 3 帧 / 30 ms 确认）协同门控，抑制稳态风扇与底噪误触发；`ai_noise_suppression` 映射为 Sonora `VeryHigh` 降噪，`ns_enabled` 映射为 `Moderate`，`aec_enabled` / `agc_enabled` 直映 Sonora APM 开关。
- **多服务器单人混音与离场清理**：`attach_voice_session_for(server_id, ...)` 时从本地持久化 `SettingsStore` 载入目标服务器的 `user_audio` 混音表并重置其他服务器的残余覆写；当快照检测到同频道远端成员离场时主动调用 `RemoveRemoteSource` 释放解码资源。
- **遥测、实时电平与异常回流**：`EngineEventSink::on_telemetry` 的 `local_speaking` 与 `local_input_dbfs` 经 `VoiceTelemetry` 回流至 UI，分别驱动本端说话高亮与设置页实时输入电平条（含 VAD 阈值标线）；`DesktopCaptureEnded` 转发为 `RuntimeEvent::DesktopAudioStopped { reason }`，确保目标进程退出或采集失败时 UI 立即复位共享状态并弹出非阻塞提示；`CaptureDegraded` 与 `DeviceLost` 经全局 `RuntimeEvent::BackgroundError`（`AppError::Audio`）呈现。

## 3. 自动化测试分层

- **纯逻辑单测**（`client-runtime::audio_engine::{cues, mapping}`）：校验全部内嵌提示音 WAV 解码、设置与灵敏度映射、桌面源解析，以及使用真实 `OpusEncoder` 生成的 10/20/40/60 ms 单/双声道包校验 RFC 6716 TOC 帧长解析。
- **无硬件控制面集成测试**（`crates/client-runtime/tests/sdk_runtime_integration.rs`）：注入 `StubAudioEngine` 与 `zephyrvox-testkit`，高速验证登录、同步、权限、语音归属隔离、热插拔与持久化。
- **虚拟硬件全链路音频集成测试**（`crates/client-runtime/tests/audiokit_runtime_integration.rs`）：组合真实 `SdkRuntime` + `AudioKitEngine`（`VirtualAudioHost`）+ 加密回环 ZVX1 UDP（`MockUdpVoicePeer`），端到端验证 Standby 懒播放提示音、全双工 Opus 收发、本端说话指示、远端 20 ms→40 ms 动态帧长切换、单人静音及桌面音频采集与异常终止回流。
