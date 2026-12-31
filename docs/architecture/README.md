# LinkedVault Architecture

This directory is the source of truth for LinkedVault's desktop architecture.
The product name is LinkedVault; the Rust crate and related internal IDs remain
`linkvault` / `LinkVaultData` where renaming would break storage or tooling.
Implementation plans and code reviews must begin here instead of inferring the
design from whichever provider was implemented most recently.

## Current and proposed decisions

- [ADR-001: Unified workflow modular monolith](adr-001-unified-workflow-modular-monolith.md)
- [ADR-002: Newspaper clippings as provider-owned managed assets](adr-002-newspaper-clippings-managed-assets.md)
- [Frontend/Rust ownership boundary](frontend-rust-ownership-boundary.md)
- [Library Home and local browser access](library-home.md)
- [Newspaper Clippings V1 master PRD](../specs/newspaper-clippings-v1/README.md)
- [YouTube transcript player roadmap](../specs/youtube-transcript-player-roadmap.md) (proposed)
- [Unified workflow migration plan](unified-workflow-migration-plan.md)
- [Phase 0 source-layout migration spec](../specs/phase-0-source-layout-migration.md)
- [Phase 1 persistence foundation spec](../specs/phase-1-persistence-foundation.md)
- [Phase 1 Windows release baseline](../performance/persistence-baseline-windows-2026-07-26.json)
- [Phase 1 Windows native smoke](../performance/persistence-native-smoke-windows-2026-07-26.json)

The status inside each ADR or specification is authoritative. A linked document
may still be Proposed and therefore does not authorize implementation.

## Target backend layout

```text
apps/desktop/src-tauri/src/
  app/                    Tauri lifecycle, shared database and application services
  workflow/               Shared durable workflow kernel
    domain/               State and transition rules
    application/          Planning, supervision, retry and cancellation
    ports/                Repository and external-service contracts
    infrastructure/       SQLite, runtime, filesystem and telemetry adapters
  providers/
    linkedin/             LinkedIn-specific discovery and artifact behavior
    coursera/             Coursera-specific discovery and artifact behavior
    newspaper/            Newspaper-specific catalog, download and reader behavior
    youtube/              Public video discovery, captions, downloads and playback
  lib.rs                  Composition root only
  main.rs                 Executable entry point only
```

The source tree will reach this layout incrementally. A directory's presence
does not imply that its future behavior has already been implemented.

## Database writer

The existing writer has two submission methods. `execute` runs a closure
independently and is the choice for operations that manage transactions or
coordinate files. `execute_grouped` accepts short SQL-only saves such as
reading position, playback progress and the shared Home preference.

The worker collects up to eight consecutive grouped requests for up to one
millisecond before starting a transaction. It runs each closure once in order
with its own savepoint. A failed closure rolls back its changes. A failed
transaction fails every pending acknowledgement. Callers receive success
only after the shared commit with WAL and `synchronous=FULL`. An independent
request or shutdown ends the group without reordering the queue.

The writer orders requests as received. A lost reply can follow a successful
commit. Within one app window the reader keeps its retry ahead of the next
page, and the players send progress in order and wait on Back. YouTube
treats an unconfirmed save as unknown when deciding whether to save on close.
Home keeps a layout submission open until it settles. These rules allow
intentional rewinds even when timestamps tie. They do not resolve conflicts
between devices.

Newspaper coverage uses one mark per page and retains the furthest page.
Replaying an unchanged video sample or settings value leaves its timestamp
intact. File operations, clipping IDs and note revisions keep their existing
transaction and recovery paths.

The release timing check uses the grouped path with eight producers, each
waiting for 100 individual acknowledgements. All 800 writes must finish in
under five seconds, with a snapshot read under 250 ms. The persistence suite also
exercises 800 independent writes through `execute`.

## Boundary rules

1. A provider MAY depend on public workflow ports and shared application
   services.
2. The workflow kernel MUST NOT depend on a provider.
3. One provider MUST NOT import another provider's internal modules.
4. `lib.rs` MUST remain the composition root rather than acquire domain logic.
5. New providers MUST NOT create a new scheduler, generic job table,
   cancellation runtime, or frontend processing loop.
6. Provider-specific domain data MUST remain provider-owned.
7. Credentials MUST remain provider-owned opaque values and MUST NOT enter
   workflow payloads, events, or logs.

Temporary crate-root compatibility exports are permitted only during the
strangler migration. Each compatibility export must point into one of the
owned modules above and must be removed after its consumers migrate.
