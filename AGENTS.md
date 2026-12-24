# ZephyrVox DesktopNative Agent Guide

## Documentation Index

- [`README.md`](README.md): End-user and newcomer overview covering positioning, highlights, running from source, and documentation links; never include internal module inventories, coverage thresholds, or developer checklists.
- [`DESIGN.md`](DESIGN.md): Visual language, three-column workbench layout, `gpui-kit` style boundaries, unified settings structure, and UI acceptance criteria.
- [`spec/README.md`](spec/README.md): Client behavioral specifications covering observable behavior, consistency invariants, and server integration boundaries.
- [`architecture/README.md`](architecture/README.md): Workspace layering, technology selections, module boundaries, and implementation designs.
- Keep index entries and relative links synchronized whenever adding, moving, or renaming documentation; never duplicate the same contract across multiple files.

## Repository Boundaries & Engineering Principles

- **Server contract ownership**: This repository is the Rust 2024 native desktop client for the sibling `community-server` repository. `community-server` is the single source of truth for HTTP, WebSocket, and UDP wire contracts; this repository maintains only client-side behavior specs and adapter models.
- **Pre-1.0 architecture-first policy**: The product is pre-`1.0.0` and carries no backward-compatibility obligation for local config formats, mock fixtures, internal traits, state models, or persisted UI preferences. Never insert compatibility shims or patch workarounds; refactor cleanly and update documentation together.
- **Refactor-driven development (no glue patches)**: When implementing a feature or fixing a defect, if it cannot fit naturally and cleanly into the current design without glue or patch code, reject the patch approach and refactor the architecture directly. Only deviate when constrained by a hard performance limit or disproportionate refactor cost, and confirm with the user first.
- **Unidirectional workspace dependency boundaries** (guarded by automated tests in `src/main.rs`):
  - `client-core`: Pure domain models, settings schemas, and backend/runtime traits; must remain free of `gpui-kit`, SDK, audio engine, and `tokio` dependencies.
  - `game-catalog`: Standalone offline game catalog, denylist, process matcher, and display-name localizer; must remain free of `gpui-kit`, SDK, audio engine, and `tokio` dependencies.
  - `client-platform`: OS capabilities (storage, credentials, single-instance lock & IPC, tray, global hotkeys, audio device discovery, desktop window enumeration, activity detection, power/network); must remain free of `gpui-kit`, SDK, audio engine, and `tokio` dependencies.
  - `client-mock`: Hardware-free, network-free in-memory `MockRuntime` implementing `client-core` contracts for offline UI development and testing.
  - `client-runtime`: Production `SdkRuntime` — the only crate combining `zephyrvox-sdk`, `AudioKit`, and `tokio`.
  - `src/app` and `src/ui`: Consume only `client-core`, `game-catalog`, and `client-platform` UI/window abstractions; never import `client-runtime`, `client-mock`, `zephyrvox-sdk`, `audiokit*`, `cpal`, or `tokio`.
- **Standard verification**: Validate changes with `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace --lib`, `cargo test --bin ZephyrVox`, and `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps`. All new or modified non-UI pure logic (state machines, parsers, validation, audio/telemetry math, mock behavior, platform IPC) must include unit tests; do not enforce artificial line-coverage percentages on pure GPUI render code.
- **Build cache hygiene**: Run `cargo clean` periodically when `target/` grows excessively after large builds or milestone commits.

## Commit Conventions

- Use English Conventional Commits for all commit titles: `<type>(<scope>): <imperative English description>` (for example, `feat(ui): implement voice channel tree and double-click join`).
- Allowed `type` values: `feat`, `fix`, `refactor`, `style`, `docs`, `chore`, `test`, `build`, `ci`, `perf`.
- `scope` is required and must be a concise English module or domain name (such as `ui`, `model`, `platform`, `catalog`, `voice`, `mock`, `i18n`, `design`, `spec`, `architecture`, `repo`).
- Write the description in concise imperative English, matching `community-server` commit style.
- Keep each commit focused on one logical change; after implementation and verification, present the proposed commit message and wait for user confirmation before committing.

## Release Notes Guidelines

Applies to user-facing release notes for ZephyrVox DesktopNative, aimed at end users and community administrators.

### Core Rules

- Write release notes in Chinese; preserve commands, flags, config keys, URL schemes, protocol fields, and version numbers verbatim in inline code.
- Focus on user-observable feature changes, breaking changes, and upgrade steps; omit internal refactor details, test coverage numbers, CI scripts, or development process notes.
- Include only sections that have entries for the release; omit empty sections entirely.
- Do not repeat the release title in the body (start sections at `##`); use concise `- **主题**：说明` bullet points.

### Standard Section Order

1. **Opening summary** (required, 1–2 sentences, no heading): Overview of the release focus and headline changes.
2. **`## 破坏性变更与升级注意`** (required at top when breaking changes or minimum server protocol changes apply): Actionable guidance for configuration, protocol version, certificate trust, or migration steps.
3. **`## 新增功能`**: New user-visible UI, voice, sync, or administration capabilities.
4. **`## 优化与修复`**: User-visible improvements and fixes affecting performance, stability, audio quality, security prompts, or UX.

## UI Copy & Internationalization (i18n)

- Avoid explanatory subtitles, filler descriptions, and redundant helper labels by default; convey meaning through layout hierarchy, grouping, field names, live status indicators, button labels, and interactive feedback.
- Retain distinct field labels, action names, status indicators, error feedback, accessibility text, and explicit confirmations for destructive or security-sensitive actions (such as SPKI fingerprint mismatch, password change revoking all sessions, ownership transfer, and one-time plaintext invite reveal).
- **Strict i18n coverage**: All user-visible UI text (buttons, labels, placeholders, badges, errors, confirmations, accessibility labels) must come from `locales/` translation keys; never hardcode English or Chinese copy in UI source files.
- Maintain complete key parity between `en` (default fallback) and `zh-CN` in `locales/`, updating both catalogs whenever adding, modifying, or removing keys and keeping `gpui-kit` component locales synchronized at runtime.

## Code Comments & Rustdoc Guidelines

### Language & Principles

- **English-only in code and project documentation**: All source comments (`//`), Rustdoc (`///` / `//!`), log messages, internal error strings, test descriptions, and repository technical docs (`README.md`, `DESIGN.md`, `spec/`, `architecture/`, `AGENTS.md`) must use clear, idiomatic English. Communicate with the user in the user's language.
- Keep comments self-contained and concise, describing contracts, intent, or invariants without depending on external documents.
- Describe only the current implementation; never record development phases, future roadmaps, task progress, or temporary workflow notes in code comments.
- Avoid restating what the code already expresses verbatim, and omit low-signal boilerplate comments.
- Match Rust standard library documentation style: direct, accurate, and free of filler.

### File & Module Layout

- Avoid dumping unrelated logic into monolithic `main.rs` or `lib.rs` files; split modules cleanly by responsibility.
- Continue subdividing modules when a single file grows overly long; use `<module>/mod.rs` for directories containing submodules and `<module>.rs` for single-file modules without creating unnecessary nested folders.

### Public API Documentation

- Every public or extensible item must carry complete English Rustdoc (`///`), and crate roots and modules must carry module-level docs (`//!`).
- Cover public types, traits, functions, methods, associated items, macros, public struct fields, enum variants and variant fields, constants, and public re-exports.
- Document purpose, preconditions, observable behavior, and contracts concisely; use standard Rustdoc headings (`# Arguments`, `# Returns`, `# Errors`, `# Panics`, `# Safety`) where applicable.
- Field docs state meaning, units, bounds, and default/nullable semantics; constant docs explain the invariant or contract rather than repeating the identifier.

### Internal Implementation Comments

- Private and `pub(crate)` helper functions, internal types, and local wrappers should carry a concise single-line English comment immediately above their declaration explaining their responsibility.
- Explain responsibility, rationale, or non-obvious constraints rather than narrating line-by-line steps.

### Complex Logic & `unsafe`

- Document non-obvious algorithms, subtle invariants, and design trade-offs directly above the relevant code so maintainers understand why the code is written that way and what invariants must hold.
- Every `unsafe` block or `unsafe impl` must include an adjacent English `// SAFETY:` comment justifying its soundness invariants and preconditions.

### Method Sectioning

- Split multi-step functions and state transitions into logical sections separated by blank lines, each introduced by a plain English purpose comment (for example, `// Validate input and update selected channel`), without `seg:` prefixes.
- Do not add artificial comments inside trivial one-line accessors or self-evident single-expression render helpers.
- Describe intent or behavior directly without numbering (for example, `// Switch active voice channel and update focus`).

### Prohibited Comment Forms

- Never use decorative divider lines (such as `//===========` or `//-----------`); separate logical sections with purpose comments and blank lines.
- Never write numbered step comments (such as `// 1.` or `// Step 1`); describe purpose directly.
- Never write comments that depend on external documents or describe development phases, future plans, or task progress.
