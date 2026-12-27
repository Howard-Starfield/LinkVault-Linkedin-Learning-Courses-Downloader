# YouTube history and caption inspection after #55

The reference revision is `9ba2fb9aea3aae9e132fc851d71541303bddaa9c`.
The IPC contract, application identifiers, data paths and updater configuration
are unchanged.

## Dependency compatibility

The locked dependency graph was checked with cargo-audit 0.23.0 and RustSec
revision `3efcfee55d810116c8a14adfd04077b56cf006b0`. Both scans reported zero
vulnerabilities. Informational warnings fell from 12 to 4 without exclusions.

| Finding | Decision |
| --- | --- |
| [RUSTSEC-2024-0429](https://rustsec.org/advisories/RUSTSEC-2024-0429.html) | GTK 0.18 required glib 0.18, including the unsound string iterator. Tauri 2.13.1 uses GTK 0.19 with glib 0.22.11, above the fixed 0.20 floor. GTK is absent from the Windows MSVC tree. |
| [RUSTSEC-2026-0717](https://rustsec.org/advisories/RUSTSEC-2026-0717.html) | The X11 display-handle issue affects Linux and BSD. The old tauri-runtime-wry 2.11 required tao 0.35. The new 2.14.0 uses tao 0.38.0, above the fixed 0.37.2 floor. |
| proc-macro-error and five unic crates | The GTK and Tauri tooling upgrades removed these unmaintained dependencies from the lockfile. |
| [Chrono](https://rustsec.org/advisories/RUSTSEC-2026-0543.html) | All versions are unmaintained. Keep 0.4.44 for this change. Replacing the direct dependency needs separate tests for local scheduling, UTC timestamps, scan expiration and serialized dates across providers. |
| [zvariant](https://rustsec.org/advisories/RUSTSEC-2026-0370.html), [zbus_names](https://rustsec.org/advisories/RUSTSEC-2026-0371.html), [zvariant_derive](https://rustsec.org/advisories/RUSTSEC-2026-0372.html) | Opener and single-instance depend on zbus 5. The standalone crates were folded into zbus 6. Recheck when both plugins support that major version. Adding zbus 6 directly would leave the old graph in place. |

Tauri 2.12 can resolve patched tao but retains GTK 0.18. Tauri 2.13 requires
Rust 1.92 and its compatible dialog 2.9 and filesystem 2.8 plugins require
1.94. The project minimum moves from Rust 1.89.0 to 1.94.1, the toolchain
already used for Windows verification and packaging. Older source builds must
upgrade Rust. The frontend API, CLI and dialog bindings follow their Rust
counterparts. No new direct crate, vendored fork or capability was added.
The lockfile changes include native GTK, Wry and WebView2 bindings. Exercise
native dialogs, tray, single-instance activation and update checks on Windows
before shipping.

## Schema 14 and rollback

Startup installs `idx_workflow_runs_terminal_history` after the existing verified
backup of a populated older database. Only terminal runs occupy index space.
Transitions into or out of those states incur index maintenance. The index
orders each workflow type by descending creation time and ID, including ties.
The first page and the exclusive cursor use separate prepared statements.
Both stream row IDs and project one large request at a time in one read snapshot.

The index is additive. A failed create leaves the old version intact. An
interruption between index creation and the version bump can be retried.
The installer rejects a conflicting definition without dropping it.
Older binaries reject version 14, so dropping the index alone cannot roll back.

1. Quit the application completely, including the tray process. Preserve a
   separate copy of the current data directory, including any WAL and SHM files.
2. Restore the verified `*.pre-migration-v13-to-v14-*.bak` to the original
   database filename in an offline copy of the data directory. Keep newer
   WAL and SHM files out of the restored directory. For earlier source versions
   use the corresponding backup and matching binary.
3. Check the restored copy with `PRAGMA quick_check` and `PRAGMA user_version`
   before reopening it with the previous binary. This restores the database
   to backup time. Preserve later writes separately for reconciliation.

## Caption helpers

One discovery guard covers the whole request. Cached results need no guard
or helper permits. On misses the existing blocking caller and at most one
scoped worker borrow permits from the same two-slot runtime semaphore.
A single miss stays on the caller. No plan lock spans helper work. Each
success is validated against the plan and cached immediately, including
successful siblings of failed calls. The first error in request order wins
among concurrent errors. Cancellation stops admission and reaches both
managed helpers via the original operation. The guard outlives both workers.
Media downloads remain sequential.

The existing five-minute timeout, 64 MiB stdout and 256 KiB stderr caps still
apply to each invocation. Two captures can therefore retain up to 128 MiB
of stdout plus parsing, verification and process overhead. Unselected items
do not start work. No CPU or network speedup is assumed for actual helpers.

## Reproduction

Run from the repository root with the locked dependencies.

```sh
cargo audit --file apps/desktop/src-tauri/Cargo.lock
npm run verify:persistence
npm run cargo:test -- --locked --lib youtube_paired_ -- --ignored --nocapture --test-threads=1
```

The history fixture compares the #55 key query and v13 indexes with the new
statements and index on the same 50,000 in-memory rows. It checks identical
100-key pages across ties, mixed states and workflow types. Each median uses
11 samples after one warm-up. This isolates key selection and excludes
database opening, JSON projection and rendering.

The transcript fixture alternates one available permit and two through the
same command on fresh plans with 20 misses. Each fake helper sleeps 10 ms
and returns parsed fixture tracks. It verifies 20 launches and identical
cached replay with zero additional launches. Each median uses seven samples
after one warm-up. These are synthetic latency measurements, with no live
provider requests or timing assertions in CI.

## Cloud test-profile sample

Debian 13 x86-64, Rust 1.94.1, bundled SQLite, debug symbols disabled and
a four-CPU quota. The sample below ran with other unit tests idle while
Clippy was checking the crate. Repeat on the target system before using
these timings for capacity planning.

| Median elapsed time | Before | After |
| --- | ---: | ---: |
| First 100 history keys | 161.66 ms | 0.029 ms |
| 100 keys before (500, run-05005) | 83.07 ms | 0.042 ms |
| 20 synthetic uncached inspections | 213.75 ms | 104.87 ms |

The history fixture measures the part of the read that previously sorted
candidate keys. Page projection can still dominate end-to-end latency.
The terminal index and absence of a temporary sort are checked by a separate
query-plan test. The cursor plan also has to use the creation time as a
search bound.
