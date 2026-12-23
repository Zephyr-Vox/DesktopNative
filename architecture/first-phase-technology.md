---
title: "Phase 1 Technology Architecture Decisions"
document_id: "zephyr-client-arch-first-phase-technology"
status: "archived"
version: "0.1"
language: "en"
last_updated: "2026-12-23"
---

# Phase 1 Technology Architecture Decisions

> **Historical record**: This document preserves the initial Phase 1 single-crate (UI + Mock) baseline prior to workspace extraction. For the active 6-crate production architecture — including `zephyrvox-sdk`, `AudioKit`, `game-catalog`, and OS platform services — see [`runtime-and-audio-pipeline.md`](runtime-and-audio-pipeline.md).

This document records the technology stack and module boundaries locked for Phase 1 (UI + Mock debugging) of ZephyrVox DesktopNative, along with decisions intentionally deferred to later phases under the progressive locking principle. External behavioral contracts live in [`../spec/overview.md`](../spec/overview.md), and desktop layout and interaction standards live in [`../DESIGN.md`](../DESIGN.md).

## 1. Phase 1 Scope

Phase 1 delivers only an interactive desktop UI backed by an in-memory Mock backend to validate the three-column workbench layout, HeiBox-inspired voice interaction flows, unified management settings pages, edge/error states, and `gpui-kit` Chinese IME and DPI scaling behavior on target platforms.

Phase 1 **does not** integrate real HTTP/WebSocket networking, TLS certificate pinning, local credential persistence, the UDP voice protocol, real audio capture/codecs, or OS global hotkeys and system tray support.

## 2. Locked Technology Stack for Phase 1

| Area | Decision | Boundary & Rationale |
| --- | --- | --- |
| Language & Edition | Rust (stable) + Edition `2024` | Matches the package configuration; delivers native performance and lossless 64-bit integers while preparing for future networking and media extensions |
| UI Framework & Components | `gpui-kit` (locked to `1.0.0`) | Unifies the official `gpui` (`0.3.0`) / `gpui_platform` (`0.3.0`) default backend with `gpui-base`, `gpui-component`, and bundled `gpui-kit-assets` (`1.0.0`); adopts built-in styles and semantic themes directly to keep styling maintenance low |
| Global Typography | Embedded `MiSans` (Medium 380 / Demibold 450 / Bold 630 static OTF, free for commercial use) + `Noto Sans` Regular fallback | Registered with the text system before `gpui_kit::init` and applied globally to `font_family` and `mono_font_family` so Latin and Chinese glyphs render consistently via embedded `MiSans` without crashing on fontless systems or falling back to Songti/JP/KR glyphs |
| Internationalization (i18n) | `rust-i18n` (`4.2+`) | Matches the native `rust-i18n` mechanism used by `gpui-kit` / `gpui-component`; maintains `en` (`fallback`) and `zh-CN` dictionaries under `locales/` and calls `rust_i18n::extend!(gpui_component)` so runtime language switching updates both app and component library copy |
| UI State & Reactivity | Native GPUI `Entity<T>` + `Context::notify` | Fits a unidirectional state tree and incremental event-driven updates for smooth local repaints |
| Phase 1 Async Execution | Native GPUI foreground/background executors (`cx.spawn`) | Drives only UI events and Mock timers in Phase 1; avoids introducing `tokio` prematurely |
| Domain Modeling & Serialization | `serde`, `serde_json`, `thiserror` | Defines strongly typed domain models, error enums, and optional Mock scenario fixtures |
| Development Diagnostics | `tracing` + `tracing-subscriber` | Supports state-transition and interaction tracing during early development without building a heavy telemetry pipeline |
| Dev-mode UI Performance | `[profile.dev.package."*"] opt-level = 2` | Avoids low frame rates from unoptimized GPUI generics in Debug builds while keeping incremental compilation of application code fast |

## 3. Phase 1 Module Boundaries and Evolution Path

Phase 1 uses a single-package layout while maintaining strict internal module boundaries under `src/` to allow seamless extraction later:

```text
assets/fonts/      # Embedded MiSans static OTF fonts, Noto Sans fallback font, and license
locales/           # i18n YAML translation catalogs (en / zh-CN, isolated namespace without colliding with gpui_component)
src/
├── main.rs        # Entry point: initializes logging, loads embedded fonts, registers i18n and gpui_component extensions, wires the Mock backend, and launches the window
├── fonts.rs       # Embedded MiSans loader and global Theme font registration
├── i18n.rs        # Locale enum and runtime switching helpers
├── model/         # Pure domain models, 64-bit ID types, Store snapshot/event models, and backend abstraction traits
├── mock/          # In-memory simulator, scenario fixtures, and timer event source implementing model backend traits
├── ui/            # gpui-kit view layer: onboarding/auth flows, three-column workbench, unified settings overlays, and Debug panel
└── app/           # Application wiring: bridges the model Store, locale preferences, and selected backend to GPUI entities
```

- **Unidirectional Dependency Constraints**:
  - `model` must not depend on `gpui-kit` or `mock`;
  - `ui` consumes only state and command interfaces exposed by `model` and `app`, and never accesses `mock` internals directly;
  - The UI Debug panel mounts as an isolated subview bound to debug controls to switch identity roles (Owner / Admin / Member), toggle UI locale (`en` / `zh-CN`), simulate peer speaking and desktop audio streams, switch cross-device voice ownership, and trigger `412` conflicts, live permission revocations, congestion warnings, and forced-logout dialogs.
- **Workspace Extraction Trigger**: When Phase 2 introduces real networking and local persistence, or Phase 3 adds audio/media dependencies that make a single package too heavy to compile or separate cleanly, promote `model`, `mock`, `ui`, and new backends into dedicated Cargo Workspace crates. Because Phase 1 strictly preserves the `model` boundary, extraction requires no rewrite of the UI layer.

## 4. Deferred Decisions for Later Phases

Under the progressive locking principle, the following areas **do not** pre-select or lock specific crates prior to entering their respective phases; only the required capability boundaries are defined:

### Deferred to Phase 2 (Control Plane Integration & Persistence)
- HTTP client and custom TLS leaf-certificate SPKI SHA-256 fingerprint verification
- WebSocket client library (must support `Authorization: Bearer` upgrade headers, RFC 6455 Ping/Pong, and custom close codes)
- Background networking async runtime selection (for example, whether to introduce Tokio and how messages bridge to the GPUI main thread)
- Persistence strategy for multi-server profiles, sync cursors, and sensitive tokens stored in the OS keychain
- Native file picker and client-side validation/cropping image libraries for avatar uploads

### Deferred to Phase 3 (UDP Voice Pipeline & Audio Engine)
- UDP media transport and cryptography implementation (`ZVX1` frame codec, `HKDF-SHA256`, `AES-256-GCM`, path validation, and replay protection)
- Cross-platform audio capture, playback, and mixing engine
- Opus codec bindings, resampling, and speech processing (AEC / NS / AGC / VAD)
- Platform-specific desktop audio (`desktop_audio`) loopback and per-application capture backends (Windows / macOS / Linux)
- Global hotkeys (push-to-talk / global mute) and system tray integration
