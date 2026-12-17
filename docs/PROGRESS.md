# TermFi Implementation Progress

## TF-05.4 · Interactive shared playback

The live TUI now plays catalog rows, maintains a page-sized queue, shows the estimated source position and switches shared endpoints. The [AB13X recovery check](WASAPI_BACKEND.md#tf-054-recovery-check) confirmed paused USB recovery. Disconnect during active playback remains unverified.

TF-05.2 through TF-05.4 verification on 2026-12-17 passed 120 binary, 7 audio contract and 18 CLI tests, strict Clippy, the harness and portable release smoke. Attached-console restoration and the silent transport test passed separately. The earlier Realtek speaker test reported 48,000 output frames, estimated source frame 44,100 and zero underruns for explicit, saved and default selections.

## Current Status

- **Current phase** — Phase 3 in progress.
- **Last completed task** — `TF-03.4` · Reconcile file identity. Independent review passed 2026-12-15.
- **Next planned task** — `TF-03.5` · Monitor and rebuild. Implemented and independently reviewed. Removable-root smoke remains pending.
- **Phase 4 work in progress** — TF-04.1 catalog browsing proceeded while the TF-03.5 physical USB test was deferred. Its prerequisites are TF-03.2 and TF-01.2.
- **TF-04.2 and TF-04.3** — Exact, Thai and fuzzy search use the live catalog reader. The TF-03.5 physical gate remains open.
- **TF-05.1** — Producer blocks and source-frame seeking are available through the read-only decode diagnostic.
- **Engineering support (2026-12-12)** — [Windows Codex harness](HARNESS.md) added at the TF-02.2 baseline. Hook and synthetic audio qualification do not advance product phase approval.

## TF-05.1 decode to producer blocks

Codex implemented this task in the single-agent harness. The decoder runs on a dedicated worker and preserves sample storage, integer precision and channel order in blocks of up to 1,024 source frames. Verified tagged and untagged WAV, FLAC, ALAC, MP3, MP4 AAC-LC, ADTS AAC-LC and Vorbis. Opus returned an explicit index-only error. Test vectors check 24-bit stereo ordering and low bits in WAV, FLAC and ALAC, float bit patterns, multi-track selection, truncated input and seek/discard. AAC and Vorbis trim differences are recorded in [DECISIONS.md](DECISIONS.md).

Native Windows x64 MSVC uses rustc 1.100.1 (20ddd0171), Cargo 1.100.1 (3acc79c0c) and Windows SDK 10.0.26100.0. This task adds no crate dependencies or features. Symphonia 0.6.1 keeps mp3, flac, wav, pcm, aac, isomp4, alac, ogg, vorbis and all-meta enabled. Physical shared output belongs to TF-05.3. The TF-03.5 USB smoke remains deferred.

Format, Cargo check, strict Clippy, 109 binary tests, 5 audio contract tests, 17 CLI tests, release build and portable smoke passed. The release executable decoded the 24-bit FLAC reference from frame 125 and returned 355 frames with PCM CRC32 `01f49b2c`. SHA-256 of the executable is `0ad151a2b6244cb66f6b9e18de1318db32a996436dd784a88013bea817140951`.

## TF-04.3 fuzzy search

Pi proposed a candidate-gathering query and a top-100 heap. Codex corrected the gram count and heap ordering, added nucleo scoring and integrated Fuzzy mode and F3 into Search. The SQLite union merges ordered FTS hit IDs and deduplicates the two sources. The candidate heap holds at most 512 IDs. The full search streams catalog rows into a heap limited to 100 results. Equal scores use ascending track ID.

The tests cover 100,000 tracks, candidate and result limits, ties, Thai marks, transpositions, long fields, interrupted full search and F3 navigation. Native target is Windows x64 MSVC with stable Rust 1.100.1 and Windows SDK 10.0.26100.0. TF-04.3 adds nucleo-matcher 0.3.1 with default features and locks memchr 2.8.4 as a transitive dependency.

For the 100,000-track in-memory tie fixture, the candidate query and first two result pages took about 16 ms. The full-track query took about 312 ms. These are single debug-build samples for the query worker and exclude debounce and terminal rendering.

Format, all-target check, strict Clippy, 108 binary tests, 5 audio contract tests, 13 CLI tests, release build and portable smoke passed.

## TF-04.2 exact and Thai search

Pi proposed the ranked FTS query through the live budget gateway. Codex kept the literal escaping and keyset approach, corrected the incomplete SQL, and integrated the short-query scan, recent history, Search screen and cancellation.

Tests cover literal operators, Unicode normalization, Thai combining marks, recent history, retired rows, catalog retagging, SQLite interruption and replacement of stale results. On an in-memory 100,000-track corpus the current and adjacent SQL pages took about 71–84 ms for one- and two-scalar Thai queries, 3.35 ms for Thai trigram and 1.81 ms for the word prefix. These timings exclude debounce, terminal paint and hardware IME. A separate SQLite 3.53.4 plan probe found FTS virtual table searches with temporary sorting for ranked ties, and an integer primary-key range for short-page continuation.

The native target is Windows x64 MSVC with Rust 1.100.1 and Windows SDK 10.0.26100.0. The existing rusqlite 0.43.0 dependency now enables `hooks` alongside `bundled` and `backup` for statement cancellation.

Formatting, all-target Cargo check, strict Clippy, 104 binary tests, 5 audio contract tests, 13 CLI tests, release build and portable smoke all passed. The TF-03.5 USB smoke remains deferred.

## TF-04.1 catalog paging

Pi proposed the query patch through the existing DeepSeek budget gateway. Codex found incomplete query coverage and cursors that could cross filters. The integrated version uses typed, view-specific cursors, 80-row keyset pages and a dedicated read-only worker. Artists drill into albums, albums and genres into tracks, and folders retain their original path bytes. The reader fetches adjacent pages in the same snapshot and the UI drops stale replies and restores the selected parent row after Back.

The 100,000-row fixture checks the title keyset index and reversibility with duplicate titles. The tests also cover offline folders, missing and retired tracks, null disc and track values, and a rendered navigation snapshot. The sort that joins albums can use a temporary SQLite sort. No latency claim was made for that sort.

Native verification used stable Rust 1.100.1 (20ddd0171), Cargo 1.100.1 (3acc79c0c) and Windows SDK 10.0.26100.0 on x86_64-pc-windows-msvc. TF-04.1 adds no dependencies or crate features.

Format, Cargo check, strict Clippy, 99 binary tests, 5 audio contract tests, 13 CLI tests, release build and two portable launches passed.

## TF-03.5 verification, 2026-12-15

Notify 9.0.0 with default features feeds a coalesced dirty or lost signal to the coordinator. Library supports confirmed full rebuild and detach. The independent review found a potential feedback loop from catalog writes and a missed reconciliation after detach. Overlapping catalog roots now use periodic scans and remaining roots reconcile after watch installation. Follow-up review found no further Rust blocker.

| Native Windows x64 MSVC check | Result |
|---|---|
| Stable rustc 1.100.1 (20ddd0171), Cargo 1.100.1 (3acc79c0c), Windows SDK 10.0.26100.0 | Default project features, Notify 9.0.0 and notify-types 2.3.1, other direct crate features unchanged |
| Format, all-target check and Clippy with warnings denied | Passed |
| Locked tests and all-target rerun | 95 binary, 5 synthetic audio, 13 CLI passed per run |
| Watch and recovery | Real Windows notification in an owned temporary root, simulated storm and watch loss, overlapping portable data, surviving roots after detach, reused path rejection, cancellation, interrupted scan recovery, both FTS indexes and user references passed |
| Release | Optimized build and two portable launches passed. Executable SHA-256 `a31ffb270842781ae51a2c80e0f938e53e3559866517ef6b347d9a50f6b1c8e3` |

No removable volume was available. Before closing Phase 3, use an owned synthetic root on a removable volume, unplug during a pass, verify offline state and retained history, test another volume at the same letter, then reconnect the original and confirm reconciliation. Record volume identity, filesystem, adapter and driver. A local directory swap does not establish physical unplug behavior.

## TF-03.4 verification, 2026-12-15

Unmatched paths are spooled in writer-owned temporary tables until enumeration completes. The final transaction rebinds a unique FileIdInfo plus creation-time match only when exact parent/component enumeration confirms the old path is gone on a verified online root. Otherwise unique size/SHA-256 digest pairs rebind historical locations; copies, hard links, ambiguous groups, recycled IDs, offline roots and uncached cross-volume moves create independent provisional tracks. Same-path identity changes retire the old binding. Digest maintenance fingerprints existing rows in bounded batches, and `relink_tracks` merges provisional references transactionally without changing playlist or queue entry IDs.

| Native Windows x64 MSVC check | Observed result |
|---|---|
| `cargo fmt --all -- --check` and `cargo clippy --locked --all-targets -- -D warnings` | Both exited 0 |
| `cargo test --locked` | 86 binary, 5 synthetic audio contract and 13 CLI tests passed, 0 failed |
| `python -B tools/termfi.py release` | Formatting, check, Clippy, Python harness, all-target tests (86 + 5 + 13), release build and two portable launches passed |
| Attached Windows terminal | Explicit success marker for drop, error, panic and partial setup in both modes |
| Portable entry point | `cli_portable_rename_preserves_track_identity_across_restart` verified a real rename, cancelled relink retaining all three IDs, and confirmed relink retaining the historical ID and an independent copy |
| Identity corpus | Same-volume and case-only file/directory renames, both cross-root scan orders, copy-plus-delete digest move, true copy, hard link, same-path replacement, recycled FileIdInfo birth mismatch, ambiguous two-old/one-new and one-old/two-new digest groups, missing cached fingerprint, offline source and confirmed relink with foreign-key/FTS checks |

Stable `x86_64-pc-windows-msvc`, rustc 1.100.1 (20ddd0171), Cargo 1.100.1 (3acc79c0c); MSVC 19.52.37025.0 and Windows SDK 10.0.26100.0 unchanged from TF-03.3. No dependency changes; `Cargo.lock` unchanged.

Independent review reproduced and fixed four failures in isolated fixtures. Cancellation split a renamed track, duplicate destinations in different roots took over one historical ID, a copy claimed history before the edited original was matched, and relinking dropped one of three distinct play tokens with coincident timestamps. A further test removed the destination after staging and verified partial completion with the old binding intact. The scanner now defers retirement and publication until the final savepoint, verifies staged snapshots and reserves file identities across the scan request. See [matching and explicit relink](LIBRARY_INDEXER.md#tf-034-identity-reconciliation).

[Manifest features](../Cargo.toml) are unchanged at `764fe76`, including windows 0.62.2 with Win32_Security_Cryptography. Cargo.lock SHA-256 `b0551f4349564573d678e544c9848c5c114b09ea8738033b071e6051288c6bfd`. Release executable SHA-256 `8eea16058f2926494b90dfd9ec647e4633924933c9f3b087a4fec9a5df9fee53`.

Phase 3 remains open. Copy-and-delete fixtures simulated cross-volume moves. Physical unplug, drive-letter reuse, read-only removable media, mapped drives, large-library scan cost and clean offline VM checks remain unqualified. TF-03.5 has not started.

## TF-03.3 verification, 2026-12-14

The [scanner](LIBRARY_INDEXER.md#tf-033-embedded-artwork) caches encoded JPEG and PNG covers. Independent review identified compressed APIC expansion, continued Ogg packets and insufficient space for tag framing. The [compression decision](DECISIONS.md#tf-033-compressed-pictures), bounded reads on both Lofty passes and a 6 MiB tag envelope address those cases. The inclusive 4 MiB fixture also exposed a failed MP3 stream probe. Symphonia now seeks relative to the end of the leading ID3 tag. The reviewer rechecked the changes and reported no serious outstanding finding.

| Native Windows x64 MSVC check | Observed result |
|---|---|
| `cargo fmt --check` and `cargo clippy --locked --all-targets -- -D warnings` | Both exited 0 |
| `cargo test --locked` | 70 binary, 5 synthetic audio contract and 12 CLI tests passed, 0 failed. The separate console probe reported headless and skipped native mode checks. |
| `python -B tools/termfi.py release` | Formatting, check, Clippy, Python harness, all-target tests, optimized build and two portable launches passed |
| Synthetic artwork | One independently hashed PNG shared by MP3, WAV, FLAC, AAC-LC ADTS, AAC-LC MP4, ALAC MP4, Vorbis and Opus. Source bytes unchanged. Front preference, fallback, bad CRC, truncation, malformed JPEG, compressed APIC, exact limit and one byte over tested. |
| Cache faults | A directory at the destination blocked replacement and left the track searchable by title with a NULL key. Rescan repaired it. Startup replaced a partial file and removed an orphan and interrupted temp while leaving an unrelated file. Reduced test budgets verified access order and recovery after eviction. |
| Private reference, manual | Read-only ID3v2.3 inspection and isolated startup scan of a temporary copy in an artist folder. Front JPEG matched all 221,291 bytes at 640×640. MP3, artist, mixed Thai/English album, absent track number and absent album artist matched. Original SHA-256 and modification time were unchanged. No private fixture retained. |

Stable `x86_64-pc-windows-msvc`, rustc 1.100.1 (20ddd0171), Cargo 1.100.1 (3acc79c0c), MSVC 19.52.37025.0, Windows SDK 10.0.26100.0. Direct feature changes from TF-03.2 are Lofty 0.26.0 without defaults, crc32fast 1.5.6 with defaults and windows 0.62.2 with added `Win32_Security_Cryptography`. Other features unchanged. DUMPBIN reported x64, linker 14.52, bcrypt.dll and VCRUNTIME140.dll.

- Cargo.lock SHA-256 `B0551F4349564573D678E544C9848C5C114B09EA8738033B071E6051288C6BFD`
- Release executable SHA-256 `25F0436C17CF86380BD24F287F7115D0F1830BCC07D56CD1151156F65991BADE`

Phase 3 remains open. Large-library scan cost, physical USB unplug and letter reuse, read-only removable media, mapped drives, attached console and clean offline VM checks remain unqualified in this run. No playback or device claims.

## TF-03.2 verification, 2026-12-14

The [scanner](LIBRARY_INDEXER.md#tf-032-metadata) now populates existing catalog tables through startup and manual scans. The [fixture oracle](../tests/fixtures/README.md) covers bare and tagged MP3, FLAC, PCM WAV, AAC-LC ADTS, AAC-LC MP4, ALAC MP4, Vorbis and Opus. All 16 passed under a common .mp3 extension with byte comparisons after import. The ALAC fixture exposed missing depth, resolved using the [codec configuration](DECISIONS.md#tf-032-probe-limits).

Independent review found conflicting album fields on shared release UUIDs, a second-pass metadata limit gap, an unreliable ADTS header offset and untrimmed numeric tags. The reviewer checked the fixes and reported no outstanding serious defect. Regression cases covered conflicting release credits, reads across seeks, padded track numbers, Unicode credit deduplication, ReplayGain validation, oversized ID3, both FTS indexes after retag, startup enrichment with favorite preservation and an exclusive file lock followed by retry.

| Native Windows x64 MSVC gate | Result |
|---|---|
| `cargo fmt --check` and `cargo clippy --locked --all-targets -- -D warnings` | Both exited 0 |
| `cargo test --locked` | 65 binary, 5 audio contract and 12 CLI tests passed, 0 failed |
| `python -B tools/termfi.py release` | Formatting, check, Clippy, Python harness, all-target tests, optimized build and portable two-launch smoke passed |
| Attached console | Separate smoke verified both console modes on drop, error, caught panic and partial setup |

Stable `x86_64-pc-windows-msvc`, rustc 1.100.1 (20ddd0171), Cargo 1.100.1 (3acc79c0c), MSVC 19.52.37025.0 and Windows SDK 10.0.26100.0. Cargo.lock SHA-256 `3FD6F2CF2CCD6E28AD1DC462B729C59B5222DFEDC967D29EC16354710D1772D2`. Lofty 0.26.0, symphonia-common 0.6.1 and unicode-normalization 0.1.26 use defaults. Symphonia 0.6.1 disables defaults and enables `mp3,flac,wav,pcm,aac,isomp4,alac,ogg,vorbis,all-meta`. Other direct features match TF-03.1. Only rtrb remains test-only.

Phase 3 remains open. Physical USB disconnect and drive-letter reuse, read-only removable storage, mapped drives, large-library qualification and clean-machine testing remain pending. No playback or hardware qualification was performed. No artwork work started.

## TF-03.1 verification, 2026-12-14

Independent review reproduced a false complete scan with a junction named `cycle` hiding the stored path `Cycle\old.wav`. The scanner now compares component prefixes without changing stored UTF-16 keys. An uncertain comparison suppresses the sweep. The Windows junction regression passed with zero missing rows. The gates below passed again after the fix. A separate attached-console run of `native_windows_console_restoration_smoke` verified drop, error, panic and partial setup in both modes.

The Library screen now loads catalog roots. Use `a` with an absolute local directory, `r` to rescan all attached roots and `c` to cancel the current pass and remaining roots. Startup reconciles attached roots, including on redirected portable launches. The scanner handles file discovery and generation tracking only. Filename placeholders carry no parsed properties. Other browsing routes still use mock data.

The existing writer commits up to 32 observations at a time. The worker reports acknowledged counts, rechecks directory identity and fences the final sweep by running generation. A failed or interrupted enumeration keeps previously present, unseen locations intact. See [scanner storage and limits](LIBRARY_INDEXER.md#tf-031-discovery).

| Native Windows x64 MSVC check | Observed result |
|---|---|
| `cargo fmt --check` and `cargo clippy --locked --all-targets -- -D warnings` | Both exited 0 |
| `cargo test --locked` | 60 unit + 5 audio contract + 12 CLI tests passed, 0 failed |
| `python -B tools/termfi.py release` | fmt, check, Clippy, Python harness, all-target tests, release build and two-launch portable smoke passed |
| Scanner fixtures | 35 mixed-case files in a Thai subtree, UTF-16 round-trip including an unpaired surrogate, nested and duplicate roots, stat reuse and changed-size invalidation, real Windows junction cycle and hidden prior row |
| Failure fixtures | Injected subtree permission denial, cancellation after a batch acknowledgement, rejected late batch, directory replacement and simulated disconnect. History and playlist references survived. Two-root startup recovered an interrupted generation and left the inaccessible one partial. Portable CLI reopen preserved an offline history row. |
| UI | With the command receiver deliberately idle, the reducer and inbox handled progress, cancellation and navigation to Tracks before completion. No timing claim. |

Stable `x86_64-pc-windows-msvc`, rustc 1.100.1 (20ddd0171), Cargo 1.100.1 (3acc79c0c), MSVC 19.52.37025.0, Windows SDK 10.0.26100.0. Cargo.lock has 138 package entries including TermFi, SHA-256 `0DC6A1E7D3EC48131A5FE37F229F85821D86FDD90B4E18047FF9B40EBA2681FB`.

Direct defaults were WalkDir 2.5.1, Crossterm 0.29.0, unicode-segmentation 1.13.3 and unicode-width 0.2.3. rusqlite 0.43.0 added `bundled,backup` to defaults. windows 0.62.2 enabled defaults plus `Win32_Foundation, Win32_Security, Win32_Storage_FileSystem, Win32_System_Com, Win32_System_Console, Win32_UI_Shell`. Ratatui 0.30.2 requested only `crossterm_0_29`. Test dependencies were Lofty 0.26.0 and rtrb 0.4.1 with defaults and Symphonia 0.6.1 with only `wav,pcm`.

**Pending** — Interactive Library walkthrough, physical USB unplug and drive-letter reuse, read-only removable storage, mapped network drive rejection, 100k-path qualification and clean-VM distribution. The project hook blocked staging a separate interactive executable. Directory renames simulated disconnects. No audio hardware was tested.

## Completed Tasks

### TF-02.2 · Serialize writer and recovery

#### Independent review, 2026-12-12

**Phase 2 passed.** The portable executable reproduced two failures before the fixes. With a reader pinning the restore source, a successful restore returned only one of two committed history rows. With an orphan WAL and no main file, startup succeeded and created a new library.

- Restore now opens the source read-only and uses SQLite online backup to stage committed pages. The pinned-reader regression recovered both rows. Snapshot verification runs full integrity, foreign key and both FTS5 content checks. Backup stops on a busy or locked step and skips filenames with existing sidecars.
- Startup refuses a missing or empty main file with recovery evidence. A parked sidecar without a parked main file could be left over from cleanup after successful replacement. Both ambiguous fixtures now fail without changing the files. Reconciliation still reassembles the original set after interruption during parking. Replacement refuses an unexpected destination or live rollback journal.
- A writer panic now disconnects pending replies and rejects new work. The panic fixture reopened with no partial insert. Passive checkpoints reported incomplete progress while a reader held a snapshot and cleared after release.
- In `abrupt_writer_exit_preserves_only_committed_state`, child processes exited without Rust cleanup immediately after commit and during subsequent deletes. Both left the dirty marker and WAL. Reopen recovered the committed history value, two playlist references to one track, token and Thai trigram hits, and passed full integrity and foreign key checks.

**Native evidence** — stable `x86_64-pc-windows-msvc`, rustc 1.100.1 (20ddd0171), Cargo 1.100.1 (3acc79c0c), Windows SDK 10.0.26100.0, MSVC 19.52.37025.0, release PE linker 14.52. SQLite 3.54.1 via rusqlite 0.43.0 with `bundled,backup`. [Direct features](../Cargo.toml) and [harness dependency set](HARNESS.md) unchanged. Cargo.lock SHA-256 `f39c58cf2783b6af12b5323a18248fa78d2168fde9fe433bc41eb38f818983b8`.

| Gate | Result |
|---|---|
| `cargo fmt --check` and `cargo clippy --locked --all-targets -- -D warnings` | Passed |
| `cargo test --locked` | 53 binary, 5 synthetic audio, 11 portable CLI passed. Zero failures |
| `python -B tools/termfi.py release` | Formatting, all-target check, Clippy, Python harness, all-target tests (53 + 5 + 11), optimized build and two portable launches passed |

Release executable SHA-256 `1b170bafb025bbaff0bd5e27856ac3e3594cc20b2a3493006be13ce9823b3792`. The console smoke test counted as passing but returned early under redirected handles, confirmed with `--nocapture`. Earlier attached-console evidence remains separate. Process exits and injected SQLITE_FULL do not qualify physical power loss or full/read-only media. SMB, physical media and clean offline VM checks remain pending.

#### Implementation and prior review, 2026-12-09

- **Modified / Created Files:**
  - `src/db/writer.rs` (dedicated `termfi-db-writer` worker thread owning `Catalog`, bounded `Interactive` (64) and `Background` (256) priority queues, short `BEGIN IMMEDIATE` transactions, strictly post-commit `WriteNotification::Committed { operation, revision }` / `Rejected` UI notifications, 4 MiB passive WAL checkpointing with reader-blocked reporting, `.catalog.dirty` unclean-exit detection + fatal `CatalogError::DirtyMarkerFailed` if unwritable/obstructed, plus 7 unit tests)
  - `src/db/migrate.rs` (exclusive `create_new(true)` + `OwnedFileGuard` backup temp reservation, collision-retrying `MoveFileExW(MOVEFILE_WRITE_THROUGH)` final publication preserving pre-existing temp/final files byte-for-byte, SQLite online backup `create_verified_backup` / `create_verified_backup_with`, `check_catalog_health` separating `FtsOnlyCorrupt` from `CatalogCorrupt`, transactional `rebuild_fts_indexes`, `preserve_damaged_catalog`, `stage_restore_from_backup`, and park-and-rollback `confirm_replace_damaged_catalog` preserving a usable DB/WAL/SHM set on replacement failure)
  - `src/db/mod.rs` (exported `pub mod writer`, added `BackupFailed`/`CorruptCatalog`/`RecoveryFailed`/`ConfirmationRequired`/`DirtyMarkerFailed` variants, `CatalogError::is_sqlite_corruption`, pre-open 16-byte SQLite header validation, and corruption-preserving pragma error mapping)
  - `src/main.rs` (wired `CatalogWriter::start` through normal startup after `DataDirOwner::acquire` and exposed `termfi [--portable] --restore <backup> [--confirm-replace]` under the data-directory lock with staging, interactive stdin `"yes"` confirmation, and post-restore verification)
  - `tests/data_dir_cli.rs` (added `cli_portable_corrupt_catalog_preserves_sidecars_and_unclean_fts_recovers`, `cli_portable_restore_handles_cancel_sharing_violation_retry_and_history`, and `cli_portable_fails_when_dirty_marker_is_directory_and_recovers_after_removal`)
  - `docs/TASKS.md`, `docs/ROADMAP.md`, `docs/PROGRESS.md`, `CHANGELOG.md` (recorded Astra's `TF-02.1` sign-off and `TF-02.2` re-review evidence)
- **Astra Recovery Fixes (2026-12-09):**
  1. **Exclusive backup reservation & collision retry:** `create_verified_backup_with` reserves temp files exclusively (`create_new(true)` + `OwnedFileGuard`), retries temp and final collisions (publishing without `MOVEFILE_REPLACE_EXISTING`), cleans up only owned temp files on failure, and preserves pre-existing temp/final files byte-for-byte. Verified by `db::writer::tests::backup_retries_temp_and_final_collisions_preserving_existing_files_byte_for_byte` and `db::writer::tests::backup_exhausted_candidates_preserve_preexisting_files_and_clean_owned_only`.
  2. **CLI restore under data-directory lock & park-and-rollback replacement:** Exposed `termfi [--portable] --restore <backup> [--confirm-replace]` under `DataDirOwner::acquire` with staging, explicit stdin `"yes"` confirmation (or `--confirm-replace`), and park-and-rollback replacement in `confirm_replace_damaged_catalog` so a failed move (such as a real Windows `ERROR_SHARING_VIOLATION`) restores the original DB/WAL/SHM set intact and usable. Verified by `cli_portable_restore_handles_cancel_sharing_violation_retry_and_history` (covers cancellation, real Windows `FILE_SHARE_READ | FILE_SHARE_WRITE` sharing violation, `termfi.lock` enforcement, confirmed retry, and restored history + Thai trigram FTS).
  3. **Fatal actionable dirty-marker write failure:** `write_dirty_marker` rejects directories and unwritable paths with `CatalogError::DirtyMarkerFailed` (closing SQLite cleanly before returning). Verified by `cli_portable_fails_when_dirty_marker_is_directory_and_recovers_after_removal` (`data/.catalog.dirty` directory fails startup with actionable error; removing the directory restores clean startup).
  4. **Interrupted-restore reconciliation & checked rollback moves:** Added `reconcile_interrupted_restore` and `rollback_parked_files` in `src/db/migrate.rs`, invoked under `termfi.lock` before opening or creating `library.sqlite3` in both `open_and_recover_catalog` and `StartupCommand::Restore`. Unambiguous parked DB/WAL/SHM sets are reassembled before SQLite open (`StartupRecovery::RolledBackInterruptedRestore`); ambiguous states or failed rollback moves preserve every file, exit nonzero with `CatalogError::InterruptedRestore`, list all recovery file paths, and identify every file that failed to move. Verified by `cli_portable_recovers_interrupted_restore_after_db_move_and_after_sidecar_move` (covers interruption immediately after DB move and immediately after DB+WAL sidecar move with WAL-only history) and `cli_portable_rejects_uncertain_interrupted_restore_and_reports_failed_rollback_move` (covers conflicting live+parked DBs and a real Windows sharing violation blocking rollback move without ever creating an empty catalog).
- **Toolchain, SQLite & Dependency Features Tested:**
  - `rustc 1.100.1 (20ddd0171 2026-11-25)` (`x86_64-pc-windows-msvc`, LLVM 23.1.5), `cargo 1.100.1`, MSVC `19.51.36260`, Windows SDK `10.0.26100.0`
  - Bundled SQLite `3.54.1` (`ENABLE_FTS5` verified via `PRAGMA compile_options`)
  - `rusqlite 0.43.0` (`features = ["bundled", "backup"]`), `ratatui 0.30.2` (`default-features = false, features = ["crossterm_0_29"]`), `crossterm 0.29.0`, `unicode-segmentation 1.13.3`, `unicode-width 0.2.3`, `windows 0.62.2` (`Win32_Foundation`, `Win32_Security`, `Win32_Storage_FileSystem`, `Win32_System_Com`, `Win32_System_Console`, `Win32_UI_Shell`) — 112 locked packages
- **Tests Executed & Results:**
  - `cargo fmt --check`: passed (exit code 0)
  - `cargo clippy --locked --all-targets -- -D warnings`: passed (exit code 0, 0 warnings)
  - `cargo test --locked`: **59 passed, 0 failed** (49 unit tests + 10 portable CLI integration tests), including:
    - **Real/native tests:** concurrent WAL readers + bounded priority queues + post-commit revision notifications (`db::writer::tests::priority_queues_concurrent_readers_and_post_commit_notifications`), real cross-connection `SQLITE_BUSY` lock timeout past `busy_timeout=1500` (`db::writer::tests::preserves_committed_history_across_rollback_disk_full_and_lock_timeout`), real SQLite online backup against live uncheckpointed WAL pinned by a reader (`db::writer::tests::online_backup_captures_committed_data_in_live_wal`), deterministic backup temp/final collision tests (`db::writer::tests::backup_retries_temp_and_final_collisions_preserving_existing_files_byte_for_byte`, `db::writer::tests::backup_exhausted_candidates_preserve_preexisting_files_and_clean_owned_only`), real Windows sharing violation + cancellation + confirmed retry + restored history via `termfi.exe --portable --restore` (`cli_portable_restore_handles_cancel_sharing_violation_retry_and_history`), obstructing `data/.catalog.dirty` directory failure & recovery (`cli_portable_fails_when_dirty_marker_is_directory_and_recovers_after_removal`), and corrupt-catalog sidecar preservation + unclean FTS recovery (`cli_portable_corrupt_catalog_preserves_sidecars_and_unclean_fts_recovers`).
    - **Simulated/fault-injected tests:** injected pre-commit rollback, simulated `SQLITE_FULL` disk-full error, synthetic FTS5 shadow-table corruption (`tokens_docsize`/`substrings_docsize`), and synthetic header-corrupt catalog payload + `-wal`/`-shm` sidecars.
- **Pending Checks & Hardware Gates:**
  - Physical full-disk / read-only USB media, mapped SMB/UNC share, real power-loss crash testing, and clean-VM offline portable verification remain pending for Phases 3 and 12.

### TF-02.1 · Install catalog migration (2026-12-09; cleared by Astra 2026-12-09)

- **Astra Sign-Off (2026-12-09):** Cleared `TF-02.1` after 47/47 tests passed and independent portable-executable checks confirmed valid reopen and byte-for-byte preservation for three rejected catalogs (`sqliteXnotes`, dropped `roots`, dropped `search_update`).

- **Modified / Created Files:**
  - `Cargo.toml`, `Cargo.lock` (added `rusqlite 0.43.0` with `features = ["bundled", "backup"]`, `libsqlite3-sys 0.40.0`, SQLite `3.54.1`; 112 locked packages)
  - `migrations/0001.sql` (exact initial catalog schema from `docs/DATABASE.md`: tables, indexes, `session` singleton, external-content FTS5 `tokens` + `substrings`, sync triggers, `migrations` ledger row, and `PRAGMA user_version = 1`)
  - `src/db/migrate.rs` (read-only `inspect_schema` with literal `lower(substr(name, 1, 7)) <> 'sqlite_'` prefix exclusion and read-only `validate_v1_schema_objects` checking all 21 core tables, 2 FTS5 virtual tables, 15 indexes, and 3 sync triggers + their types before any write; `BEGIN IMMEDIATE` transactional `apply_pending_migrations` / `apply_migrations_with`; and `verify_schema_agreement`)
  - `src/db/mod.rs` (`Catalog::open` and `Catalog::open_reader`, `CatalogError` including `SchemaObjectInvalid`, verified per-connection pragmas `foreign_keys=ON`, `busy_timeout=1500`, `cache_size=-2048`, `journal_mode=WAL`, `synchronous=FULL` on writer, `query_only=ON` on reader, plus 8 unit tests)
  - `src/main.rs` (wired `Catalog::open(&owner.paths().db_path)` through normal startup after `DataDirOwner::acquire` with RAII `StartupSession` closing SQLite before releasing `termfi.lock`)
  - `tests/data_dir_cli.rs` (verified `library.sqlite3` creation on portable run and added `cli_portable_creates_reopens_catalog_and_rejects_newer_schema`, `cli_portable_rejects_sqlitex_unrecognized_db_byte_for_byte`, and `cli_portable_rejects_v1_catalog_missing_core_table_or_fts_trigger`)
  - `docs/TASKS.md`, `docs/PROGRESS.md`, `docs/ROADMAP.md`, `CHANGELOG.md` (recorded Phase 1 Astra sign-off and `TF-02.1` re-review verification evidence)
- **Astra Review Fixes (2026-12-09):**
  1. **Literal `sqlite_` reserved prefix check:** Replaced `name NOT LIKE 'sqlite_%'` (where `_` acted as a single-character wildcard matching `sqliteXnotes`) with `lower(substr(name, 1, 7)) <> 'sqlite_'`. Verified via unit test and `cli_portable_rejects_sqlitex_unrecognized_db_byte_for_byte`: `termfi.exe --portable` exits non-zero before enabling WAL or migrating, preserves `library.sqlite3` byte-for-byte with zero `-wal`/`-shm` sidecars, and keeps the sentinel row intact.
  2. **Read-only v1 schema object & type validation:** Added `validate_v1_schema_objects` in `inspect_schema` before any WAL/write step, validating all 21 tables, 2 FTS5 virtual tables (`tokens`, `substrings`), 15 explicit indexes, and 3 FTS sync triggers (`search_insert`, `search_delete`, `search_update`) and their exact types. Missing or wrong-type objects fail with `CatalogError::SchemaObjectInvalid` naming the object and preserving the file. Verified via unit tests (`roots` missing, `roots` as `view`, `substrings` missing, `tokens` as plain table, `search_update` trigger missing, `tracks_title` index missing) and portable CLI (`cli_portable_rejects_v1_catalog_missing_core_table_or_fts_trigger`).
- **Toolchain, SQLite & Dependency Features Tested:**
  - `rustc 1.100.1 (20ddd0171 2026-11-25)` (`x86_64-pc-windows-msvc`, LLVM 23.1.5), `cargo 1.100.1`, MSVC `19.51.36260`, Windows SDK `10.0.26100.0`
  - Bundled SQLite `3.54.1` (`ENABLE_FTS5` verified via `PRAGMA compile_options`)
  - `rusqlite 0.43.0` (`features = ["bundled", "backup"]`), `ratatui 0.30.2` (`default-features = false, features = ["crossterm_0_29"]`), `crossterm 0.29.0`, `unicode-segmentation 1.13.3`, `unicode-width 0.2.3`, `windows 0.62.2` (`Win32_Foundation`, `Win32_Security`, `Win32_Storage_FileSystem`, `Win32_System_Com`, `Win32_System_Console`, `Win32_UI_Shell`) — 112 locked packages
- **Tests Executed & Results:**
  - `cargo fmt --check`: passed (exit code 0)
  - `cargo clippy --locked --all-targets -- -D warnings`: passed (exit code 0, 0 warnings)
  - `cargo test --locked`: **47 passed, 0 failed** (42 unit tests + 5 CLI integration tests), including:
    - `db::tests::fresh_catalog_creation_reopen_and_pragmas`
    - `db::tests::rollback_after_injected_migration_failure_preserves_fresh_and_existing_data`
    - `db::tests::rejects_newer_catalog_without_modifying_file_or_data`
    - `db::tests::rejects_ledger_mismatch_and_unrecognized_db_without_modifying_data`
    - `db::tests::rejects_unrecognized_db_with_sqlitex_prefix_without_modifying_file`
    - `db::tests::rejects_existing_v1_catalog_with_missing_or_wrong_schema_objects`
    - `db::tests::foreign_key_rejects_orphan_rows`
    - `db::tests::exercises_both_fts_indexes_including_thai_trigram_and_triggers`
    - `cli_portable_creates_reopens_catalog_and_rejects_newer_schema`
    - `cli_portable_rejects_sqlitex_unrecognized_db_byte_for_byte`
    - `cli_portable_rejects_v1_catalog_missing_core_table_or_fts_trigger`
  - Direct portable executable smoke: `termfi.exe --portable` fresh create + reopen printed `catalog v1, wal, SQLite 3.54.1` and exited 0 on both runs.
- **Pending Checks & Scope Boundary:**
  - Serialized writer thread, priority queues, online backup/restore, and `quick_check`/`integrity_check` recovery remain scoped to `TF-02.2`.
  - Physical hardware gates (read-only USB media, mapped SMB/UNC share, clean-VM offline portable run) remain pending for Phases 3 and 12.

### TF-01.2 · Wire route and action map (2026-12-09; cleared by Astra 2026-12-09)

- **Astra Sign-Off (2026-12-09):** Cleared `TF-01.2` and Phase 1 after the attached-console First Light regression and 36 passing tests.

- **Modified / Created Files:**
  - `src/app/mod.rs`, `src/app/events.rs` (implemented `AppState::new_mock`, pure synchronous `reduce`, `Effect`, `Event`, `Action`, `Route` for all 17 documented routes, `RouteFrame`/`RouteContext` drill-down stack with selection retention, unified `displayed_track_ids()`/`displayed_tracks()`/`selected_displayed_track()` source across top-level/album/genre/playlist track views, real `TitleAsc`/`AlbumOrder` sorting with retained selected track ID and viewport visibility, live `live_key_bindings` map for Help, 120-track mock corpus, and `Ready`/`Loading`/`Empty`/`Offline`/`Error` states)
  - `src/ui/input.rs` (updated Crossterm event translation for full global & route-local keyboard action map while preserving release filtering, navigation-only repeat, sanitized paste, modal/text-input capture, and opt-in mouse)
  - `src/ui/screens.rs` (implemented all 17 documented wireframes from `docs/UI_DESIGN.md` using `state.displayed_tracks()`, scrollable 17-item nav rail, viewport-bounded list rendering, narrow-width compact status bar, distinct `Loading`/`Empty`/`Offline`/`Error` screens, and modal overlay)
  - `src/ui/mod.rs` (wired `AppState` + `reduce` + `render_app` into `run_app_loop` and `run_interactive_shell` through normal `src/main.rs` entry point; kept `TerminalGuard` exact Win32 console-mode restoration intact; strengthened per-route content-pane snapshots, exact route-sequence keyboard replay, `Night Bus` drill-down playback/favorites regression, and `Tracks` sort reordering/retention regression)
  - `docs/TASKS.md`, `docs/PROGRESS.md`, `docs/ROADMAP.md` (recorded `TF-01.1` Astra sign-off and `TF-01.2` re-review verification evidence)
- **Astra Review Fixes (2026-12-09):**
  1. **Unified displayed track identity (verified by Astra):** Added `AppState::displayed_track_ids()`, `displayed_tracks()`, and `selected_displayed_track()` as the single source of truth for `Route::Tracks` rendering, selection, `Enter` playback, and `f` favorite toggling across top-level, album, genre, and playlist drill-downs.
  2. **Real `Tracks` sorting (`s`) (verified by Astra):** `TitleAsc` orders by `(title.to_lowercase(), id)` and `AlbumOrder` orders by `(album.to_lowercase(), disc_no, track_no, id)`. Toggling `s` reorders the displayed rows, retains the selected track by ID, clamps scroll to keep it visible, and ensures `Enter` acts on the retained track.
  3. **Strengthened route & replay tests (verified by Astra):** All 51 per-route snapshots assert distinguishing content inside `regions.content`, and keyboard replay asserts exact visited `Route` sequence and restored selection after `Back`.
  4. **Fixed-order album & playlist drill-downs (ready for Astra final check):** Added `RouteContext::supports_track_sort()`. `AlbumTracks` (`First Light`) displays `"Disc/track order"` and `PlaylistEntries` displays `"Playlist order"` in the footer, both omit `[s] Sort` from the footer and contextual Help (`live_key_bindings`), and pressing `s` leaves global `track_sort`, `status_notice`, and row order unchanged. Sorting remains active in top-level `Tracks` and `GenreTracks`.
- **Toolchain & Dependency Features Tested:**
  - `rustc 1.100.1 (20ddd0171 2026-11-25)` (`x86_64-pc-windows-msvc`), `cargo 1.100.1`, MSVC `19.51.36260`, Windows SDK `10.0.26100.0`
  - `ratatui 0.30.2` (`default-features = false, features = ["crossterm_0_29"]`), `crossterm 0.29.0`, `unicode-segmentation 1.13.3`, `unicode-width 0.2.3`, `windows 0.62.2` (`Win32_Foundation`, `Win32_Security`, `Win32_Storage_FileSystem`, `Win32_System_Com`, `Win32_System_Console`, `Win32_UI_Shell`) — 99 locked packages
- **Tests Executed & Results:**
  - `cargo fmt --check`: passed (exit code 0)
  - `cargo clippy --locked --all-targets -- -D warnings`: passed (exit code 0, 0 warnings)
  - `cargo test --locked`: **36 passed, 0 failed** (34 unit tests + 2 CLI integration tests), including `fixed_order_album_and_playlist_views_omit_sort_and_ignore_s` covering First Light (`j, j, Tab, j, l, l, s`), playlist drill-down, contextual Help, and `GenreTracks` sorting.
- **Phase 1 Exit Gate & Pending Native Checks:**
  - **Phase 1 exit gate:** Automated checks pass and `TF-01.1` console restoration is Astra-cleared; `TF-01.2` is ready for Astra re-review.
  - **Pending interactive check:** Live attached-console walkthrough of `j, j, Tab, j, l, l, Enter` on `termfi.exe --portable` and visual Thai font-shaping spot-check in Windows Terminal (the tool runner is headless/piped without an attached console; `termfi.exe --portable` CLI integration tests passed and the exact keystroke replay passed through `run_app_loop`).

### TF-01.1 · Build terminal shell (2026-12-09; cleared by Astra 2026-12-09)

- **Astra Sign-Off (2026-12-09):** Cleared `TF-01.1` in an attached Windows console: `termfi.exe --portable` preserved the echo-disabled input mode `0x1f3` and output mode `0x7` after pressing `q`.
- **Modified / Created Files:**
  - `Cargo.toml`, `Cargo.lock`, `src/ui/{mod,input,layout}.rs`, `src/main.rs`
- **Tests Executed & Results:**
  - `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked` (32 passed, 0 failed at `TF-01.1` handoff; all preserved in `TF-01.2`'s 33/33 pass).

### TF-00.2 · Resolve data directory (2026-12-09; P1 fix independently verified by Astra 2026-12-09)

- **Astra Sign-Off (2026-12-09):** Independently verified the `TF-00.2` P1 startup data-loss fix on native Windows x64 MSVC: `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, and all 14 tests passed.

- **Modified / Created Files:**
  - `Cargo.toml`, `Cargo.lock` (added `windows 0.62.2` with `Win32_Foundation`, `Win32_Security`, `Win32_Storage_FileSystem`, `Win32_System_Com`, `Win32_UI_Shell`)
  - `src/app/mod.rs` (created app module root)
  - `src/app/config.rs` (implemented `DataDirMode`, `DataPaths`, `DataDirError`, `DataDirOwner`, `resolve_data_dir_path`, `atomic_write_file`, Windows KnownFolder resolution, UNC & `DRIVE_REMOTE` rejection, `CreateFileW(FILE_SHARE_NONE)` instance guard, exclusive probe/temp candidate creation with retry + `OwnedFileGuard` cleanup ownership, and `MoveFileExW` write/replace verification + 9 unit tests)
  - `src/main.rs` (wired `--portable` / `--help` CLI parsing and `DataDirOwner::acquire` startup path + 3 unit tests)
  - `tests/data_dir_cli.rs` (added 2 end-to-end CLI integration tests exercising `--help`, unknown flag rejection, `--portable` layout creation with Unicode/Thai path, and read-only lock failure)
  - `docs/TASKS.md`, `docs/ROADMAP.md`, `CHANGELOG.md`, `docs/PROGRESS.md` (updated tracking and evidence)
- **P1 Startup Data-Loss Fix (2026-12-09):**
  - Startup write probe (`verify_write_replace_with`) and `atomic_write_file` now create initial probe and temporary files exclusively (`OpenOptions::create_new(true)`) via `create_exclusive_candidate` and retry occupied names with fresh candidates (up to `MAX_CANDIDATE_ATTEMPTS = 64`).
  - Added `OwnedFileGuard`, constructed only after `create_new(true)` succeeds, so cleanup removes only files created by the current invocation and never overwrites or deletes pre-existing files on collision or failure.
  - Preserved `MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)` atomic replacement on the owned probe file through normal startup (`DataDirOwner::acquire_at`).
  - Added 3 deterministic regression tests:
    - `startup_probe_and_temp_collisions_preserve_sentinels_and_succeed`
    - `atomic_write_exhausted_temp_candidates_preserves_occupied_temp_and_destination`
    - `atomic_write_replacement_failure_preserves_destination_and_cleans_temp`
- **Tests Executed & Results:**
  - `cargo fmt --check`: passed (exit code 0)
  - `cargo clippy --locked --all-targets -- -D warnings`: passed (exit code 0, 0 warnings)
  - `cargo test --locked`: **14 passed, 0 failed** (12 unit tests in `src/main.rs` + `src/app/config.rs`, 2 integration tests in `tests/data_dir_cli.rs`)
- **Remaining Hardware Gates / Notes:**
  - Physical read-only USB media, mapped SMB/UNC network shares, removable-drive unplug, and clean-VM offline portable runs remain pending for Phases 3 and 12.
  - Awaiting Astra verification of the `TF-00.2` P1 fix before starting `TF-01.1`.

### TF-00.1 · Qualify native stack (2026-12-09)

- **Modified / Created Files:**
  - `Cargo.lock`, `docs/DEPENDENCIES.md`, `docs/TASKS.md`, `docs/ROADMAP.md`, `CHANGELOG.md`, `docs/PROGRESS.md`
- **Tests Executed & Results:**
  - Disposable MSVC stack probe (`cargo test --offline --locked`): **6 passed, 0 failed** + `cargo run --offline --locked` exited 0.
  - Product verification (`fmt`, `check`, `clippy -- -D warnings`, `test --locked`, `build --locked --release`): all passed.

## Remaining Work

- Remaining phases 3–12 work (`TF-03.4` through `TF-12.2`)
