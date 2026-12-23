---
title: "ZephyrVox DesktopNative Overview Specification"
document_id: "zephyr-client-overview"
status: "active"
version: "0.2"
language: "en"
last_updated: "2026-12-23"
---

# ZephyrVox DesktopNative Overview Specification

> Defines the product scope, Protocol v2 server integration baseline, client behavioral invariants, and subsystem boundaries for ZephyrVox DesktopNative.

## 1. Scope and Server Integration Baseline

ZephyrVox DesktopNative is a native desktop client targeting ZephyrVox Protocol v2 servers (control plane `/api/v2`, `protocol_version = 2`, UDP media protocol `ZVX2`).

- **Multi-community isolation**: The client maintains multiple independent local community profiles, isolating connection endpoints, TLS fingerprints, `server_id`, credentials, sync cursors, per-server user audio mixes, and activity privacy. Desktop-wide ZephyrPass OAuth 2.0 sessions are isolated per issuer and shared across servers that accept that issuer for short-lived ticket exchange.
- **Supported server capabilities**:
  - Protocol v2 ServerCard onboarding (`zephyrvox://` plaintext and `zephyrvoxs://` with standard WebPKI HTTPS or pinned leaf-certificate SPKI SHA-256 fingerprint, optional `base_path` and `server` tenant ID) and metadata discovery (`GET /api/v2/metadata`).
  - Three authentication modes (`local_only`, `hybrid`, `zephyrpass_only`): first-owner activation (local or ZephyrPass), open/invite-only/closed registration, ZephyrPass OAuth 2.0 + PKCE loopback browser sign-in and ticket exchange, multi-device rotating refresh sessions, profile/avatar management, custom server identity (`server.manage`), and optional ZephyrPass encrypted cloud sync for portable settings and server lists.
  - Ordered WebSocket 5-key envelope synchronization (full snapshots, cursor replay, live incremental events, live visibility updates) and global presence/activity updates.
  - Channel groups, permanent and temporary voice channels, text/announcement channel structure, and private ACLs (including private parent-group `grant_parent` authorization).
  - WebSocket RPC voice join/switch/leave (with dynamic UDP endpoint allocation), encrypted `ZVX2` UDP duplex media transport (explicit `codec_id`, `ptime_ms`, `stream_epoch`, and `channel_seq`), independent `mic` and `desktop_audio` streams, and server-reported uplink `voice.stats` paired with client-measured downlink diagnostics.
  - RBAC roles, bindings, scoped permission matrices (inherited vs local overrides), ownership transfer, three-tier scoped mutes (`server` / `group` / `channel` × `voice` / `desktop_audio` / `text`), voice channel kicks, member and invite administration, and live server metrics.
- **Explicit non-goals (must not be fabricated client-side)**:
  - Text/announcement message sending and message history (not exposed by the server).
  - Video or screen-image streaming.
  - Remote speaking indicators outside the user's currently joined voice channel.

## 2. Core Client Invariants

Whether running against the production `SdkRuntime` or the offline `MockRuntime`, observable client behavior must preserve these invariants:

- **Transport security never downgrades**: `zephyrvoxs://` with `fp` must verify the leaf certificate's SPKI SHA-256 fingerprint; `zephyrvoxs://` without `fp` uses standard WebPKI HTTPS verification. Any TLS or fingerprint failure blocks connection with no fallback to plaintext, and `zephyrvox://` connections surface a persistent plaintext warning.
- **Presence and voice ownership stay separate**: WebSocket maintains server presence across multiple devices, while at most one device holds an active UDP voice session per account at a time. Other devices display the active ownership state and offer explicit one-click takeover.
- **Server-authoritative state convergence**: All mutations execute through control-plane commands (with idempotency keys and `If-Match` preconditions where required). Local state converges strictly from snapshots and ordered event streams, handling `412` optimistic-lock conflicts, live visibility revocations, and `auth.revoked` (`4002`) forced logouts cleanly.
- **Lossless 64-bit identifiers**: Server 63-bit Snowflake IDs are represented as lossless 64-bit integer domain types across storage, IPC, and UI boundaries.
- **Strict portable vs device-local settings separation**: Preferences tied to physical hardware or displays — UI scale, audio device bindings, local per-user audio mixes, recording paths/quotas, diagnostic log level, startup console visibility, and main window geometry (`width`, `height`, `maximized`) — remain strictly device-local and are never pushed to or overwritten by ZephyrPass cloud sync.
- **Consistent runtime localization**: All user-facing copy resolves through translation catalogs with complete `en` (fallback) and `zh-CN` parity; switching locales takes effect immediately across application views and `gpui-kit` components.
- **Honest confirmation for destructive actions**: Password changes revoking all sessions, ownership transfers, account deletions, permission removals affecting active voice members, and one-time plaintext invite reveals require explicit user confirmation or clear one-time presentation.
- **Scoped single-instance lifecycle in release builds**: Release builds enforce one active process per data directory, forwarding secondary launch activations (and CLI arguments) to focus or restore the primary window while allowing independent data directories to run side by side.

## 3. Client Subsystems

- **Control plane & sync**: HTTP/WebSocket Protocol v2 sessions, single-flight token refresh, OS credential storage, multi-server registry, and optional ZephyrPass cloud sync (3-way server merge and portable settings sync).
- **Duplex voice & media diagnostics**: Standby-first audio lifecycle, Opus uplink/downlink over encrypted `ZVX2` UDP, system/per-application desktop audio sharing, hybrid VAD and DSP controls, client-side rolling downlink telemetry (bitrate, packet loss, jitter), and local Opus voice channel recording with pre-record buffering and storage quotas.
- **Offline activity detection & localization**: Unified compile-time-validated game catalog shared across OS foreground process matching, non-game denylist filtering, storefront manifest resolution, and bidirectional display-name localization, paired with local media-session detection and per-server privacy controls.
- **Desktop shell integration**: Custom title bar, native system tray with explicit quit vs hide-to-tray behavior, global hotkeys (push-to-talk, mute, deafen), remembered window geometry, automatic update checks/installation, and diagnostic log rotation and export.

## 4. Boundaries Between Spec, Design, and Architecture

- `spec/` defines client-observable behavior, invariants, and external integration contracts.
- [`../DESIGN.md`](../DESIGN.md) defines visual language, layout dimensions, interaction conventions, and UI acceptance criteria.
- [`../architecture/`](../architecture/README.md) documents crate boundaries, concrete library selections, and internal implementation flows; architecture choices must never weaken or alter specification invariants.
