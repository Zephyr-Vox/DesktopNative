---
title: "首期技术架构决策"
document_id: "zephyr-client-arch-first-phase-technology"
status: "draft"
version: "0.1"
language: "zh-CN"
last_updated: "2026-12-10"
---

# 首期技术架构决策

本文记录 ZephyrVox DesktopNative 第一阶段（UI + Mock 调试期）已固定的技术选型与模块边界，以及按渐进式原则明确暂不固定的后续阶段技术选型。外部行为契约见 [`../spec/overview.md`](../spec/overview.md)，桌面端布局与交互规范见 [`../DESIGN.md`](../DESIGN.md)。

## 1. 首期范围

第一阶段仅构建可交互的桌面端 UI 与内存 Mock 后端，用于验证三栏工作台布局、黑盒语音风格交互流程、统一管理设置页、异常边界态以及 `gpui-kit` 在目标平台上的中文 IME 与缩放体验。

首期**不接入**真实 HTTP / WebSocket 通信、TLS 证书固定、本地凭证持久化、UDP 语音协议、真实音频采集/编解码与系统全局热键/托盘。

## 2. 第一阶段已固定选型

| 领域 | 决策 | 边界与原因 |
|---|---|---|
| 编程语言与标准 | Rust（stable）+ Edition `2024` | 与当前包配置一致；原生性能、64 位整数无精度损失，兼顾后续底层网络与媒体扩展 |
| UI 框架与组件库 | `gpui-kit`（锁定 `0.13.0`） | 统一整合 `gpui` / `gpui-base` / `gpui-component` 与内置资源；直接采用原风格与语义主题，降低样式维护成本 |
| 全局字体 | 内嵌 `MiSans`（Medium 380 / Demibold 450 / Bold 630 静态 OTF，免费商用）+ `Noto Sans` Regular 回退 | 启动时在 `gpui_kit::init` 前注册到文本系统并全局覆盖 `font_family` 与 `mono_font_family`，中英文统一由内嵌 `MiSans` 渲染，避免无系统字体崩溃或回退到宋体/日韩字形 |
| 国际化（i18n） | `rust-i18n`（`4.2+`） | 与 `gpui-kit` / `gpui-component` 原生内置的 `rust-i18n` 机制完全一致；通过 `locales/` YAML 维护 `en`（`fallback`）与 `zh-CN` 文案并执行 `rust_i18n::extend!(gpui_component)`，运行时切换语言同步刷新应用与组件库文案 |
| UI 状态与响应式 | GPUI 原生 `Entity<T>` + `Context::notify` | 契合单向状态树与增量事件驱动，局部重绘保持桌面端流畅度 |
| UI 阶段异步执行 | GPUI 原生前台/后台执行器（`cx.spawn`） | 第一阶段仅驱动界面事件与 Mock 定时器，暂不引入 `tokio` |
| 领域建模与序列化 | `serde`、`serde_json`、`thiserror` | 定义强类型领域模型、错误枚举与可选 Mock 场景夹具 |
| 开发诊断日志 | `tracing` + `tracing-subscriber` | 仅用于首期开发态状态流转与交互排查，不构建复杂遥测管线 |
| 开发期编译性能 | `[profile.dev.package."*"] opt-level = 2` | 避免 GPUI 泛型在纯 Debug 模式下帧率偏低，同时保持业务代码快速增量编译 |

## 3. 首期模块边界与演进路径

首期保持单包结构，在 `src/` 内通过严格模块依赖维持后续可拆分性：

```text
assets/fonts/      # 内嵌 MiSans 静态 OTF 字体、Noto Sans 回退字体与授权协议
locales/           # i18n YAML 翻译资源（en / zh-CN，独立命名空间，不与 gpui_component 冲突）
src/
├── main.rs        # 启动入口：初始化日志、加载内嵌字体、注册 i18n 与 gpui_component 扩展、装配 Mock 后端、启动窗口
├── fonts.rs       # 内嵌 MiSans 字体加载与全局 Theme 字体应用
├── i18n.rs        # 语言枚举与运行时切换辅助
├── model/         # 纯领域模型、64 位 ID 类型、Store 快照/事件模型、后端抽象 trait
├── mock/          # 实现 model 后端 trait 的内存模拟器、场景夹具与定时器事件源
├── ui/            # gpui-kit 视图层：接入认证流、三栏工作台、统一设置页与 Debug 调试面板
└── app/           # 应用态装配：将 model Store、语言设置与所选后端桥接到 GPUI Entity
```

- **依赖单向约束**：
  - `model` 不依赖 `gpui-kit` 或 `mock`；
  - `ui` 仅消费 `model` 与 `app` 暴露的状态和命令接口，不直接触碰 `mock` 内部实现；
  - UI 调试面板作为独立子视图挂接在调试控制接口上，用于快速切换身份权限（Owner / Admin / Member）、即时切换界面语言（`en` / `zh-CN`）、模拟成员说话与桌面音频推流、切换跨设备语音归属以及触发 `412` 冲突、权限热收回、拥塞告警与强制下线弹窗。
- **Workspace 演进触发条件**：当进入第二阶段引入真实网络与本地存储，或第三阶段引入音频/媒体依赖导致单包编译或职责边界过重时，将 `model`、`mock`、`ui` 及新增后端平滑提升为独立 Cargo Workspace crate；因首期已严守 `model` 边界，拆分时无需重写 UI 层。

## 4. 暂不固定、留待后续阶段决策的事项

遵循渐进式技术固定原则，以下领域在对应阶段启动前**不预设、不锁定具体 crate 或实现库**，仅明确必须满足的能力边界：

### 留待第二阶段（控制面接入与持久化）确定
- HTTP 客户端与自定义 TLS 叶子证书 SPKI SHA-256 指纹校验实现
- WebSocket 客户端库（需支持 `Authorization: Bearer` 升级头、RFC 6455 Ping/Pong 与自定义关闭码）
- 后台网络异步运行时选型（如是否引入 Tokio 及与 GPUI 主线程之间的消息桥接通道）
- 本地多服务器配置、同步游标与系统钥匙串敏感 Token 的持久化方案
- 头像上传的原生文件选择与客户端预校验/裁切图片处理库

### 留待第三阶段（UDP 语音链路与音频引擎）确定
- UDP 媒体协议传输与加解密实现（`ZVX1` 帧编解码、`HKDF-SHA256`、`AES-256-GCM`、路径验证与防重放）
- 跨平台音频采集、播放与混音引擎
- Opus 编解码绑定、重采样与语音处理（AEC / NS / AGC / VAD）
- 分平台桌面音频（`desktop_audio`）回环/应用采集方案（Windows / macOS / Linux）
- 全局快捷键（按键说话 PTT / 全局闭麦）与系统托盘集成方案
