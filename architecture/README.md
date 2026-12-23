# ZephyrVox DesktopNative Technical Architecture

This directory records workspace layering, technology selections, module boundaries, and implementation designs separately from the behavioral contracts in [`spec/`](../spec/overview.md) and the visual/interaction guide in [`DESIGN.md`](../DESIGN.md).

## Document Index

| Document | Responsibility |
| :--- | :--- |
| [Runtime and Audio Pipeline Architecture](runtime-and-audio-pipeline.md) | Active 6-crate workspace boundaries, `zephyrvox-sdk` control plane, `AudioKit` duplex voice/recording/telemetry pipeline, unified `game-catalog`, desktop platform services, and automated test layers |
| [Phase 1 Technology Architecture Decisions](first-phase-technology.md) | Historical baseline recording the initial single-crate UI + Mock selections prior to multi-crate workspace extraction |

## Maintenance Boundaries

- Behavioral contracts belong in [`../spec/`](../spec/README.md), and visual/interaction standards belong in [`../DESIGN.md`](../DESIGN.md). Architecture documents link to them instead of duplicating specifications.
- **Architecture-first refactoring**: When a feature or fix cannot fit cleanly within existing boundaries, refactor the underlying architecture rather than introducing compatibility shims or glue patches, and update the corresponding architecture document.
- Architectural designs must not weaken specification invariants. Any change to observable behavior must be reflected in the corresponding spec first.

## Front Matter Format

Except for this index, every architecture document begins with YAML front matter matching [`../spec/README.md`](../spec/README.md#front-matter-format):

```yaml
---
title: "Document Title"
document_id: "zephyr-client-arch-unique-document-id"
status: "active"
version: "0.1"
language: "en"
last_updated: "2026-12-23"
---
```

- `title`: Matches the top-level heading.
- `document_id`: Unique within `architecture/` and non-conflicting with identifiers in `spec/`.
- `status`: Lifecycle state of the architecture document (`draft`, `active`, or `archived`).
- `version`: Document version, independent of the application version.
- `language`: BCP 47 language tag (`en`).
- `last_updated`: `YYYY-MM-DD`, updated when document content changes substantially.
