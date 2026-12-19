# ZephyrVox DesktopNative Technical Architecture

This directory records progressive technology selections, module boundaries, implementation designs, and deferred decisions separately from the behavioral contracts in [`spec/`](../spec/overview.md) and the visual/interaction design guidelines in [`DESIGN.md`](../DESIGN.md).

## Document Index

| Document | Responsibility |
| --- | --- |
| [Phase 1 Technology Architecture Decisions](first-phase-technology.md) | Locked technology stack for Phase 1 (UI + Mock debugging), single-crate module boundaries, Mock debugging design, and deferred decisions for Phases 2 and 3 |
| [Runtime and Audio Pipeline Architecture](runtime-and-audio-pipeline.md) | Multi-crate workspace boundaries, `zephyrvox-sdk` runtime and `AudioKit` duplex voice / desktop audio / sound cue integration, and automated test layering |

## Maintenance Boundaries

- Behavioral contracts belong in [`../spec/`](../spec/README.md), and visual/interaction specifications belong in [`../DESIGN.md`](../DESIGN.md). Architecture documents link to them instead of duplicating specifications.
- **Progressive Locking Principle**: Record concrete decisions only for phases that are active or about to begin. For unstarted phases (such as real networking, UDP voice, and audio pipelines), document target boundaries and open items without locking specific third-party libraries prematurely.
- Architectural designs must not weaken specification requirements. Any change to observable behavior must be reflected in the corresponding spec first.

## Front Matter Format

Except for this index, every architecture document begins with YAML front matter using the same field order and format as [`../spec/README.md`](../spec/README.md#front-matter-格式):

```yaml
---
title: "Document Title"
document_id: "zephyr-client-arch-unique-document-id"
status: "draft"
version: "0.1"
language: "en"
last_updated: "2026-12-19"
---
```

- `title`: Matches the meaning of the top-level heading.
- `document_id`: Unique within `architecture/` and non-conflicting with identifiers in `spec/`.
- `status`: Maturity of the architecture design (for example, `draft` or `active`).
- `version`: Document version, independent of the application version.
- `language`: BCP 47 language tag (`en` for architecture documents).
- `last_updated`: `YYYY-MM-DD` date, updated only when document content changes substantially.
