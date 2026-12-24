# Specification Index and Authoring Guide

This directory maintains the client-side behavioral specifications for ZephyrVox DesktopNative. Cross-cutting contracts live in `spec/` directly, with focused subsystem specs added here as needed.

Technology selections and implementation architecture live in [`../architecture/`](../architecture/README.md), and visual layout and interaction rules live in [`../DESIGN.md`](../DESIGN.md). See [`overview.md`](overview.md#4-boundaries-between-spec-design-and-architecture) for how the three document sets divide responsibility.

## Document Index

- [`overview.md`](overview.md): Client scope, Protocol v2 server integration baseline, core behavioral invariants, and desktop subsystem boundaries.

## Front Matter Format

Every specification document starts with YAML front matter using the following field order:

```yaml
---
title: "Document Title"
document_id: "zephyr-client-unique-id"
status: "active"
version: "0.1"
language: "en"
last_updated: "2026-12-23"
---
```

- `title`: Matches the top-level document heading.
- `document_id`: Unique within `spec/` and stable across file moves unless the document's scope changes.
- `status`: Specification maturity (such as `draft` or `active`), not implementation progress.
- `version`: Specification revision, independent of the application or server protocol version.
- `language`: BCP 47 language tag (`en` for specifications).
- `last_updated`: `YYYY-MM-DD`, updated when specification content changes materially.

## Authoring Conventions

- Write specifications in clear, precise English while preserving exact code identifiers, URL schemes, HTTP/WebSocket/UDP field names, and protocol constants.
- `community-server` is the single source of truth for server HTTP/WebSocket/UDP wire contracts; this directory defines only client-observable behavior, consistency invariants, and failure-recovery rules without duplicating server API references.
- Update this index and any relative links whenever documents are split, renamed, or moved.
