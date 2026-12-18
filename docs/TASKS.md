# Gemini Neon implementation backlog

Take one task at a time. Paths below are relative to the repository; braces enumerate sibling modules. Add a focused test in the touched module or tests/ for each required test. Every task uses the shared definition of done: the normal entry point exercises the change, required tests and [agent checks](../AGENTS.md) pass, the acceptance result is recorded, and hardware-dependent observations are attributed to the tested configuration. A blocked hardware gate is recorded as pending. The final line of each task adds its local completion evidence.

## Phase 0 — Project initialization

### TF-00.1 · Qualify native stack

- **Status.** Completed (2026-12-09).
- **Objective.** Qualify native stack.
- **Dependencies.** None.
- **Files.** `Cargo.toml`, `Cargo.lock`, `docs/DEPENDENCIES.md`.
- **Implementation.** Use disposable MSVC probe described in DEPENDENCIES; record SDK, stable compiler, features and runtime probes. Add crates to product only as consumed.
- **Expected behavior.** Windows calls link and bundled FTS runs.
- **Edge cases.** Duplicate backend crate versions; stale SDK.
- **Required tests.** Compile all selected interfaces; execute trigram and decoder probes.
- **Acceptance criteria.** Versioned dependency evidence or documented substitute for each failed capability.
- **Definition of done.** Meet the shared gate and attach the qualify native stack test results to this task's handoff.
- **Completion evidence.** Qualified on `x86_64-pc-windows-msvc` (`rustc 1.100.1`, MSVC `19.51.36260`, Windows SDK `10.0.26100.0`). Disposable probe locked 233 packages (169 target-active; 0 duplicate `windows`/`crossterm` crates; highest MSRV `1.91`), compiled all planned interfaces, and passed 6/6 offline tests (SQLite `3.54.1` FTS5 `unicode61` + Thai trigram `กลาง` in `เพลงกลางคืน` + backup + FK rejection, Symphonia `0.6.1` codec registry + Opus unsupported check, RTRB chunks, CPAL WASAPI enumeration, `windows 0.62.2` WASAPI/CNG/KnownFolder/COM, and auxiliary crates). Product `Cargo.lock` generated and verified with `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked`, and `cargo build --locked --release`. See [DEPENDENCIES](DEPENDENCIES.md).

### TF-00.2 · Resolve data directory

- **Status.** Completed (2026-12-09).
- **Objective.** Resolve data directory.
- **Dependencies.** TF-00.1.
- **Files.** `src/main.rs`, `src/app/config.rs`.
- **Implementation.** Resolve known folder or --portable sibling data; create per-directory instance guard and verify write/replace semantics.
- **Expected behavior.** One writable owner per data directory.
- **Edge cases.** Read-only USB, UNC, same path alias, second instance.
- **Required tests.** Temp roots, portable mode, failed lock and denied write.
- **Acceptance criteria.** Paths and actionable startup errors match the persistence contract.
- **Definition of done.** Meet the shared gate and attach the resolve data directory test results to this task's handoff.
- **Completion evidence.** Implemented `DataDirMode`, `DataPaths`, `DataDirError`, `DataDirOwner` (Windows `SHGetKnownFolderPath(FOLDERID_LocalAppData)`, `--portable` `<exe_dir>\data`, UNC & `DRIVE_REMOTE` rejection, `CreateFileW(FILE_SHARE_NONE)` canonical per-directory lock, and `MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)` atomic write/replace verification) in `src/app/config.rs`, wired through `src/main.rs` with `windows 0.62.2` (`Win32_Foundation`, `Win32_Security`, `Win32_Storage_FileSystem`, `Win32_System_Com`, `Win32_UI_Shell`). P1 data-loss fix (2026-12-09): startup write probe and `atomic_write_file` now create candidates exclusively (`create_new(true)`), retry occupied names with fresh candidates without modifying/deleting pre-existing files, and use `OwnedFileGuard` so cleanup removes only files created by the current invocation while keeping atomic replacement on the owned probe. Verified with `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, and `cargo test --locked` (12 unit + 2 CLI integration tests passed, 0 failed, including deterministic probe/temp collision sentinel preservation, exhausted-candidate preservation, and forced replacement-failure destination preservation). Hardware gates remaining for later phases: physical read-only USB media and clean-VM offline portable verification (Phases 3 and 12).

## Phase 1 — TUI shell and mock data

### TF-01.1 · Build terminal shell

- **Status.** Completed and verified by Astra (2026-12-09).
- **Objective.** Build terminal shell.
- **Dependencies.** TF-00.2.
- **Files.** `src/main.rs`, `src/ui/{mod,input,layout}.rs`.
- **Implementation.** Implement RAII terminal guard, event poll, modal focus and responsive three-region frame.
- **Expected behavior.** Keyboard and optional mouse navigate at narrow widths.
- **Edge cases.** Panic, zero-size, key release, pasted controls.
- **Required tests.** TestBackend snapshots and native restoration smoke.
- **Acceptance criteria.** Shell exits to original terminal mode on all exercised paths.
- **Definition of done.** Meet the shared gate and attach the build terminal shell test results to this task's handoff.
- **Completion evidence.** Added `ratatui 0.30.2` (`crossterm_0_29`), `crossterm 0.29.0`, `unicode-segmentation 1.13.3`, `unicode-width 0.2.3`, and `windows` feature `Win32_System_Console` (99 locked packages). Implemented responsive four-tier layout (`Wide >=100` 20-col rail, `Medium 60..100` 12-col rail, `Narrow 32..60` 1-line nav bar, `Compact <32x8` resize hint, safe at `0x0`) and ANSI/control sanitization + Thai grapheme-width truncation in `src/ui/layout.rs`; Crossterm poll/read loop (`16 ms` active / `50 ms` idle), key-release filtering, repeat limiting, opt-in mouse, and sanitized paste in `src/ui/input.rs`; RAII `TerminalGuard` with exact pre-mutation Win32 `GetConsoleMode` capture (`STD_INPUT_HANDLE` and `STD_OUTPUT_HANDLE`), independent per-step cleanup (`run_cleanup_steps`) so one failure cannot skip remaining reversals, and exact `SetConsoleMode` restoration after `disable_raw_mode()` (fixing Astra's echo-disabled `0x1f3 -> 0x1f7` `ENABLE_ECHO_INPUT` regression across normal quit, event-loop error, panic unwind, and partial setup failure) in `src/ui/mod.rs`; wired into `src/main.rs` while preserving `--portable`/`--help` and data-directory startup. Astra verified `termfi.exe --portable` in an attached Windows console: echo-disabled input mode `0x1f3` and output mode `0x7` were preserved after `q`.

### TF-01.2 · Wire route and action map

- **Status.** Completed and verified by Astra (2026-12-09).
- **Objective.** Wire route and action map.
- **Dependencies.** TF-01.1.
- **Files.** `src/app/{mod,events}.rs`, `src/ui/screens.rs`.
- **Implementation.** Implement reducer/effects, all 17 mock routes, key help, drill-down, mock loading/error/offline/empty states.
- **Expected behavior.** Route stack retains selection and status during input.
- **Edge cases.** Escape in modal; Thai graphemes; long lists.
- **Required tests.** Per-route snapshots and input replay.
- **Acceptance criteria.** Every wireframe reachable with keyboard and back navigation.
- **Definition of done.** Meet the shared gate and attach the wire route and action map test results to this task's handoff.
- **Completion evidence.** Implemented pure synchronous `reduce(state, event, effects)`, `AppState::new_mock`, `Route` (all 17 routes), `RouteFrame`/`RouteContext` drill-down stack, unified `displayed_track_ids()`/`displayed_tracks()`/`selected_displayed_track()` source across rendering, selection, playback, favorites, and sorting (`TitleAsc` vs `AlbumOrder` by `(album, disc_no, track_no, id)` retaining selected track ID and viewport visibility on top-level `Tracks` and `GenreTracks`; fixed `Disc/track order` on `AlbumTracks` and `Playlist order` on `PlaylistEntries` with `[s] Sort` omitted from footer/Help and `s` ignored), `Action`, `Effect`, `Event`, live `live_key_bindings` map, and distinct `Ready`/`Loading`/`Empty`/`Offline`/`Error` states in `src/app/events.rs`; full keyboard action translation in `src/ui/input.rs`; all 17 responsive wireframes + narrow-width compact status bar + modal overlay in `src/ui/screens.rs`; wired through `src/ui/mod.rs` and `src/main.rs`. Toolchain: `rustc 1.100.1`, Cargo `1.100.1`, MSVC `19.51.36260`, Windows SDK `10.0.26100.0`; crates: `ratatui 0.30.2` (`crossterm_0_29`, `default-features=false`), `crossterm 0.29.0`, `unicode-segmentation 1.13.3`, `unicode-width 0.2.3`, `windows 0.62.2` (`Win32_Foundation`, `Win32_Security`, `Win32_Storage_FileSystem`, `Win32_System_Com`, `Win32_System_Console`, `Win32_UI_Shell`). Verified with `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, and `cargo test --locked` (34 unit + 2 CLI integration = 36 passed, 0 failed), including content-pane assertions across all 51 per-route snapshots, exact visited route sequence replay, Astra's `Night Bus` playback & favorites regression, `Tracks` sort reordering + retained-ID visibility regression, and `fixed_order_album_and_playlist_views_omit_sort_and_ignore_s` (First Light `j, j, Tab, j, l, l, s` + playlist drill-down + genre sort). Pending interactive check: live attached-console `j, j, Tab, j, l, l, s` spot-check on `termfi.exe --portable` (headless runner has no attached console; exact keystroke replay verified through `run_app_loop`).

## Phase 2 — SQLite database and migrations

### TF-02.1 · Install catalog migration

- **Status.** Completed and verified by Astra (2026-12-09).
- **Objective.** Install catalog migration.
- **Dependencies.** TF-00.1, TF-00.2.
- **Files.** `migrations/0001.sql`, `src/db/{mod,migrate}.rs`.
- **Implementation.** Apply DATABASE SQL transactionally; enforce version checks and per-connection pragmas.
- **Expected behavior.** Fresh catalog supports both FTS indexes.
- **Edge cases.** Newer DB, partial migration, orphan references.
- **Required tests.** Fresh/reopen/rollback; FK and Thai trigram probes.
- **Acceptance criteria.** Schema and migration ledger agree on every open.
- **Definition of done.** Meet the shared gate and attach the install catalog migration test results to this task's handoff.
- **Completion evidence.** Added `rusqlite 0.43.0` (`features = ["bundled", "backup"]`, `libsqlite3-sys 0.40.0`, SQLite `3.54.1` with `ENABLE_FTS5`; 112 locked packages in `Cargo.lock`). Added exact initial schema in `migrations/0001.sql` (embedded via `include_str!`), read-only pre-write schema/ledger inspection and `BEGIN IMMEDIATE` transactional migration runner in `src/db/migrate.rs`, and `Catalog::open` / `Catalog::open_reader` with verified per-connection pragmas (`foreign_keys=ON`, `busy_timeout=1500`, `cache_size=-2048`, `journal_mode=WAL`, `synchronous=FULL` on writer, `query_only=ON` on reader) in `src/db/mod.rs`. Wired catalog startup in `src/main.rs` after `DataDirOwner::acquire` (closing SQLite before releasing `termfi.lock`). Astra review fixes (2026-12-09): (1) replaced `name NOT LIKE 'sqlite_%'` wildcard filter with `lower(substr(name, 1, 7)) <> 'sqlite_'` so user tables such as `sqliteXnotes` are detected as unrecognized catalogs before WAL/migration with byte-for-byte preservation; (2) added read-only `validate_v1_schema_objects` in `inspect_schema` checking all 21 core tables, 2 FTS5 virtual tables (`tokens`, `substrings`), 15 explicit indexes, and 3 FTS sync triggers (`search_insert`, `search_delete`, `search_update`) and their exact types, reporting the missing or wrong object via `CatalogError::SchemaObjectInvalid` without modifying the file. Toolchain: `rustc 1.100.1`, Cargo `1.100.1`, MSVC `19.51.36260`, Windows SDK `10.0.26100.0`. Verified with `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, and `cargo test --locked` (42 unit + 5 CLI integration = 47 passed, 0 failed), including portable reproductions for `sqliteXnotes` byte-for-byte preservation, dropped `roots`, and dropped `search_update` trigger. Remaining work in Phase 2: `TF-02.2` (serialized writer and recovery).

### TF-02.2 · Serialize writer and recovery

- **Status.** Independent review passed on 2026-12-12. Phase 2 complete.
- **Final evidence.** [Recovery review and native gates](PROGRESS.md#independent-review-2026-12-12) cover pinned-WAL restore, ambiguous sidecars, abrupt exits, writer panic and checkpoint reporting. All 69 Rust tests and the portable release harness passed. The console probe returned early in this headless run.
- **Objective.** Serialize writer and recovery.
- **Dependencies.** TF-02.1.
- **Files.** `src/db/{writer,migrate}.rs`, `src/main.rs`.
- **Implementation.** Create priority queues, short transactions, revision notification, online backup and integrity/restore flow.
- **Expected behavior.** Bounded commits continue with concurrent readers.
- **Edge cases.** Full disk, lock timeout, corrupt index vs corrupt tables.
- **Required tests.** Fault-injected rollback, backup with live WAL, restore fixture.
- **Acceptance criteria.** Committed history survives failures; UI receives success only after commit.
- **Definition of done.** Meet the shared gate and attach the serialize writer and recovery test results to this task's handoff.
- **Completion evidence.** Implemented dedicated `termfi-db-writer` owning worker thread in `src/db/writer.rs` with bounded `Interactive` (64) and `Background` (256) priority queues (`WriteErrorKind::QueueFull` on overflow; interactive prioritized ahead of background), short `BEGIN IMMEDIATE` transactions, strictly post-commit revision notifications (`WriteNotification::Committed { operation, revision }` only after `tx.commit()` succeeds; `Rejected` on failure without advancing revision), passive WAL checkpointing at 4 MiB with reader-blocked reporting, and unclean-exit `.catalog.dirty` startup health checks. Implemented SQLite online backup (`rusqlite::backup::Backup::new`) with live WAL capture and post-backup verification, `IntegrityMode::Quick`/`Full` health classification separating `HealthStatus::FtsOnlyCorrupt` (auto-rebuilt transactionally via FTS5 `rebuild` without touching user tables) from `HealthStatus::CatalogCorrupt`, pre-open 16-byte SQLite header check preventing pager unlink of damaged `-wal`/`-shm` sidecars, matched-set damaged preservation (`backups/damaged-*`), staged restore under a new sibling filename, and explicit confirmation gate (`ConfirmationRequired`) before atomic `MoveFileExW` replacement in `src/db/migrate.rs` and `src/db/mod.rs`. Astra recovery fixes (2026-12-09): (1) `create_verified_backup` / `create_verified_backup_with` now exclusively reserve temp files (`create_new(true)` + `OwnedFileGuard`), retry temp and final collisions without `MOVEFILE_REPLACE_EXISTING`, clean up only owned temp files, and preserve pre-existing temp/final files byte-for-byte; (2) exposed `termfi [--portable] --restore <backup> [--confirm-replace]` in `src/main.rs` under the `DataDirOwner` single-instance lock with staging, interactive stdin `"yes"` confirmation (or `--confirm-replace`), and park-and-rollback replacement in `confirm_replace_damaged_catalog` preserving a usable original DB/WAL/SHM set on replacement failure (including real Windows `ERROR_SHARING_VIOLATION`); (3) `run_writer_thread` now fails startup with `CatalogError::DirtyMarkerFailed` if `.catalog.dirty` cannot be written (including when obstructed by a directory); (4) added `reconcile_interrupted_restore` before `Catalog::open` in `open_and_recover_catalog` and `StartupCommand::Restore` (under `termfi.lock`), unambiguously reassembling parked DB/WAL/SHM sets before SQLite open or failing nonzero with `CatalogError::InterruptedRestore` preserving all recovery files and identifying every failed rollback move (`rollback_parked_files`). Toolchain: `rustc 1.100.1`, Cargo `1.100.1`, MSVC `19.51.36260`, Windows SDK `10.0.26100.0`, bundled SQLite `3.54.1` (`ENABLE_FTS5`). Verified with `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, and `cargo test --locked` (49 unit + 10 CLI integration = 59 passed, 0 failed), including `backup_retries_temp_and_final_collisions_preserving_existing_files_byte_for_byte`, `backup_exhausted_candidates_preserve_preexisting_files_and_clean_owned_only`, `cli_portable_restore_handles_cancel_sharing_violation_retry_and_history`, `cli_portable_fails_when_dirty_marker_is_directory_and_recovers_after_removal`, `cli_portable_recovers_interrupted_restore_after_db_move_and_after_sidecar_move`, and `cli_portable_rejects_uncertain_interrupted_restore_and_reports_failed_rollback_move`. Deferred physical hardware gates: physical full/read-only USB volume and real power-loss tests (Phases 3 and 12).

## Phase 3 — Music library indexer

### TF-03.1 · Walk roots and track generations

- **Status.** Independent review passed 2026-12-14 after fixing the case-only junction regression.

- **Objective.** Walk roots and track generations.
- **Dependencies.** TF-02.2, TF-01.2.
- **Files.** `src/library/{mod,scan}.rs`, `src/ui/screens.rs`.
- **Implementation.** Add root commands, generation ledger, batched WalkDir, stat fast path, progress/cancel and safe sweep.
- **Expected behavior.** Only completed accessible scans mark absences.
- **Edge cases.** Junction loop, root overlap, interrupted generation.
- **Required tests.** Temp tree, cancel before sweep, unreadable subtree.
- **Acceptance criteria.** UI remains responsive and partial pass preserves unseen rows.
- **Definition of done.** Meet the shared gate and attach the walk roots and track generations test results to this task's handoff.
- **Verification.** [Native results and remaining gates](PROGRESS.md#tf-031-verification-2026-12-14) cover 77 passing Rust tests and portable release smoke. Partial and cancelled scans retained unseen rows.

### TF-03.2 · Extract media properties

- **Status.** Independent review passed 2026-12-14 after corrections to release grouping, probe limits, ADTS profile detection and number parsing.
- **Objective.** Extract media properties.
- **Dependencies.** TF-03.1.
- **Files.** `src/library/tags.rs`, `src/db/writer.rs`.
- **Implementation.** Probe supported file types, map normalized entities, ReplayGain and fallback properties; upsert documents in transaction.
- **Expected behavior.** Partial tags produce playable or explicitly unsupported rows.
- **Edge cases.** Multi-credit, unknown depth, Opus, malformed giant tag.
- **Required tests.** Tagged and bare fixtures per format plus retag FTS test.
- **Acceptance criteria.** Display fields, relations and search docs agree with fixture oracle.
- **Definition of done.** Meet the shared gate and attach the extract media properties test results to this task's handoff.
- **Verification.** [Native results](PROGRESS.md#tf-032-verification-2026-12-14) cover 16 format fixtures, retagging, recovery, 82 Rust tests and portable release smoke.

### TF-03.3 · Cache cover artwork

- **Status.** Completed 2026-12-14. [Verification and independent review](PROGRESS.md#tf-033-verification-2026-12-14) cover the eight-format fixture, read-only reference check, publication failures, eviction and recovery.
- **Objective.** Cache cover artwork.
- **Dependencies.** TF-03.2.
- **Files.** `src/library/art.rs`, `src/library/tags.rs`.
- **Implementation.** Select bounded encoded art, content-address via CNG, atomically publish and perform idle eviction.
- **Expected behavior.** Shared image occupies one cache file.
- **Edge cases.** Corrupt, oversized or partial writes, missing cache.
- **Required tests.** Failure injection and equal-art fixture.
- **Acceptance criteria.** Artwork failure leaves track indexable and no committed partial image.
- **Definition of done.** Meet the shared gate and attach the cache cover artwork test results to this task's handoff.

### TF-03.4 · Reconcile file identity

- **Status.** Independent review passed 2026-12-15.
- **Objective.** Reconcile file identity.
- **Dependencies.** TF-03.2.
- **Files.** `src/library/identity.rs`, `src/library/{mod,scan}.rs`, `src/library/scan/tests.rs`, `src/db/writer.rs`, `tests/data_dir_cli.rs`.
- **Implementation.** Implement file IDs, digest maintenance, staged reconciliation, confirmed relink and copy detection.
- **Expected behavior.** Playlist/history track IDs follow unambiguous moves.
- **Edge cases.** Hard links, same-path replacement, recycled ID, offline source.
- **Required tests.** Move/copy/rename cross-root corpus with playlist/history references.
- **Acceptance criteria.** All ambiguous matches retain independent tracks pending user action.
- **Completion evidence.** [Native results and review findings](PROGRESS.md#tf-034-verification-2026-12-15) cover 104 passing Rust tests, portable rename and confirmed relink, cancellation, cross-root ambiguity, references, full release and smoke. Physical unplug and drive-letter reuse remain pending.

### TF-03.5 · Monitor and rebuild

Implementation and independent review completed on 2026-12-15. [Automated and native local checks passed](PROGRESS.md#tf-035-verification-2026-12-15). The project owner permanently waived the physical removable-root smoke on 2026-12-18. Do not schedule it or claim physical verification.

- **Objective.** Monitor and rebuild.
- **Dependencies.** TF-03.3, TF-03.4.
- **Files.** `src/library/{watch,scan}.rs`, `src/ui/screens.rs`.
- **Implementation.** Debounce Notify hints, coalesce overflow, revalidate volume, reconnect, detach and rebuild derived data.
- **Expected behavior.** Watch loss recovers through generation scan.
- **Edge cases.** Drive letter reuse, event storm, interrupted rebuild.
- **Required tests.** Synthetic hints, simulated disconnect and path reuse, and native local watcher checks.
- **Acceptance criteria.** Reconciliation converges and rebuilding retains user rows.
- **Definition of done.** Meet the shared gate and attach the monitor and rebuild test results to this task's handoff.

## Phase 4 — Library browsing and search

### TF-04.1 · Page catalog views

- **Objective.** Page catalog views.
- **Dependencies.** TF-03.2, TF-01.2.
- **Files.** `src/db/browse.rs`, `src/ui/screens.rs`.
- **Implementation.** Implement artist/album/genre/folder and track keyset pages, current/adjacent cache and selection restore.
- **Expected behavior.** Large collections scroll without loading full metadata.
- **Edge cases.** Duplicate titles, null disc, nested folders, offline root.
- **Required tests.** 100k fixture query plans and navigation snapshots.
- **Acceptance criteria.** Each supported sort has deterministic forward/back pages.
- **Definition of done.** Meet the shared gate and attach the page catalog views test results to this task's handoff.

### TF-04.2 · Implement exact and Thai search

- **Objective.** Implement exact and Thai search.
- **Dependencies.** TF-04.1.
- **Files.** `src/db/search.rs`, `src/app/events.rs`.
- **Implementation.** Build literal word/prefix and trigram queries, short-query scan and cancellation by generation.
- **Expected behavior.** Results reflect the current confirmed query.
- **Edge cases.** Quoted operators, combining marks, one-scalar input.
- **Required tests.** Oracle vs both FTS indexes, rapid replacement test.
- **Acceptance criteria.** Latest request wins and all short-query matches are reachable.
- **Definition of done.** Meet the shared gate and attach the implement exact and thai search test results to this task's handoff.

### TF-04.3 · Rank fuzzy candidates

- **Objective.** Rank fuzzy candidates.
- **Dependencies.** TF-04.2.
- **Files.** `src/db/search.rs`, `src/ui/screens.rs`.
- **Implementation.** Add bounded candidate scoring, tie ordering and explicit exhaustive top-100 mode.
- **Expected behavior.** Fuzzy results identify approximate/limited mode.
- **Edge cases.** No matching gram, empty input, long fields.
- **Required tests.** Seeded ranking and interrupted deep search.
- **Acceptance criteria.** Candidate cap and result heap stay bounded at 100k tracks.
- **Definition of done.** Meet the shared gate and attach the rank fuzzy candidates test results to this task's handoff.

## Phase 5 — Shared-mode audio playback

### TF-05.1 · Decode to producer blocks

- **Objective.** Decode to producer blocks.
- **Dependencies.** TF-03.2.
- **Files.** `src/audio/{mod,decode,format}.rs`.
- **Implementation.** Probe/open selected file, decode packets, expose source representation, seek and bounded blocks.
- **Expected behavior.** File I/O stays on worker; source precision is retained.
- **Edge cases.** Unexpected EOF, multi-stream, unsupported codec.
- **Required tests.** Reference decode vectors and seek/discard checks.
- **Acceptance criteria.** Correct frame layout and explicit failure per codec fixture.
- **Definition of done.** Meet the shared gate and attach the decode to producer blocks test results to this task's handoff.

### TF-05.2 · Build real-time delivery

- **Objective.** Build real-time delivery.
- **Dependencies.** TF-05.1.
- **Files.** `src/audio/{mod,transport,format}.rs`.
- **Implementation.** Implement frame-aligned RTRB, prefill, producer backpressure, fake sink, silence counters and presentation spans.
- **Expected behavior.** Sink always receives a complete buffer.
- **Edge cases.** Wrap, short tracks, underrun, unsigned silence.
- **Required tests.** Variable-size sink and thread-local allocation counter.
- **Acceptance criteria.** Callback never allocates or waits; media clock excludes silence.
- **Definition of done.** Meet the shared gate and attach the build real-time delivery test results to this task's handoff.

### TF-05.3 · Open shared endpoint

- **Objective.** Open shared endpoint.
- **Dependencies.** TF-05.2.
- **Files.** `src/audio/{shared,format,dsp}.rs`, `src/windows/devices.rs`.
- **Implementation.** Enumerate CPAL endpoint IDs, negotiate config, add rate/layout conversion and digital volume on producer.
- **Expected behavior.** Default and pinned outputs show actual shared format.
- **Edge cases.** Non-default rate, missing DAC, unsupported channels.
- **Required tests.** Rate conversion vectors and native speakers smoke.
- **Acceptance criteria.** Supported files play at correct pitch and duration.
- **Definition of done.** Meet the shared gate and attach the open shared endpoint test results to this task's handoff.

### TF-05.4 · Connect transport controls

- **Objective.** Connect transport controls.
- **Dependencies.** TF-05.3, TF-04.1.
- **Files.** `src/audio/transport.rs`, `src/app/events.rs`, `src/ui/screens.rs`.
- **Implementation.** Wire load/pause/resume/stop/seek/previous, error transitions, device selection and recovery. Use ephemeral queue until Phase 6.
- **Expected behavior.** User sees presented position and active endpoint.
- **Edge cases.** Rapid seeks, unplug while paused, old callbacks.
- **Required tests.** Fake-clock transition matrix and shared unplug smoke.
- **Acceptance criteria.** No stale audio after generation changes; pause intent survives loss.
- **Definition of done.** Meet the shared gate and attach the connect transport controls test results to this task's handoff.

## Phase 6 — Playback queue and playlists

### TF-06.1 · Persist queue editing

- **Objective.** Persist queue editing.
- **Dependencies.** TF-05.4, TF-02.2.
- **Files.** `src/app/queue.rs`, `src/db/writer.rs`, `src/ui/screens.rs`.
- **Implementation.** Allocate entry IDs, reorder transactionally, handle removal and finite repeat/skip traversal.
- **Expected behavior.** Transport follows the committed queue revision.
- **Edge cases.** Duplicates, all entries unavailable, current removed.
- **Required tests.** Rollback and sequence tests for repeat/next/previous.
- **Acceptance criteria.** Queue screen and actual playback agree after every edit.
- **Definition of done.** Meet the shared gate and attach the persist queue editing test results to this task's handoff.

### TF-06.2 · Implement playlists and favorites

- **Objective.** Implement playlists and favorites.
- **Dependencies.** TF-06.1.
- **Files.** `src/db/{writer,browse}.rs`, `src/ui/screens.rs`.
- **Implementation.** Implement create/rename/delete, ordered add/move/remove, enqueue playlist and toggle favorite.
- **Expected behavior.** User collections persist independently of file paths.
- **Edge cases.** Empty names, duplicates, revision conflict.
- **Required tests.** Keyboard workflow and reopen tests.
- **Acceptance criteria.** Reload reproduces order and favorites exactly.
- **Definition of done.** Meet the shared gate and attach the implement playlists and favorites test results to this task's handoff.

### TF-06.3 · Account listening intervals

- **Objective.** Account listening intervals.
- **Dependencies.** TF-06.1.
- **Files.** `src/audio/transport.rs`, `src/db/{writer,browse}.rs`.
- **Implementation.** Track heard frames by play token; finalize once, update stats and recent screen in one transaction.
- **Expected behavior.** Seeks and underrun silence do not count as listening.
- **Edge cases.** Crash, repeated terminal event, short track.
- **Required tests.** Fake clock with duplicate commits and restart.
- **Acceptance criteria.** History and aggregate counts agree with qualifying intervals.
- **Definition of done.** Meet the shared gate and attach the account listening intervals test results to this task's handoff.

## Phase 7 — Smart shuffle and session persistence

### TF-07.1 · Implement seeded shuffle

- **Objective.** Implement seeded shuffle.
- **Dependencies.** TF-06.1, TF-06.3.
- **Files.** `src/app/shuffle.rs`, `src/db/writer.rs`.
- **Implementation.** Build cycle order, recent-history penalties and bounded candidate lookahead; persist generator and history cursor.
- **Expected behavior.** Random and smart modes cover eligible entries once per cycle.
- **Edge cases.** One artist, removals, new entries and history traversal.
- **Required tests.** Golden seed sequence, fairness and restart properties.
- **Acceptance criteria.** Stable-seed replay and starvation bound hold under stated membership policy.
- **Definition of done.** Meet the shared gate and attach the implement seeded shuffle test results to this task's handoff.

### TF-07.2 · Restore session and preferences

- **Objective.** Restore session and preferences.
- **Dependencies.** TF-07.1, TF-06.2.
- **Files.** `src/app/{config,queue}.rs`, `src/main.rs`.
- **Implementation.** Persist cursor and queue revision, atomic versioned TOML, validate presets, restore paused and recover malformed settings.
- **Expected behavior.** Last entry, time, device, volume and theme survive restart.
- **Edge cases.** Missing track, disk-full, future schema, stale checkpoint.
- **Required tests.** Crash/reopen, wrong-generation save, portable round-trip.
- **Acceptance criteria.** MVP end-to-end works offline with responsive library and shared audio.
- **Definition of done.** Meet the shared gate and attach the restore session and preferences test results to this task's handoff.

## Phase 8 — Gapless playback and ReplayGain

### TF-08.1 · Stage and join sources

- **Objective.** Stage and join sources.
- **Dependencies.** TF-07.2.
- **Files.** `src/audio/{decode,transport}.rs`.
- **Implementation.** Pre-open successor; append trimmed compatible spans; invalidate stale queue revisions and commit boundary by presentation clock.
- **Expected behavior.** Qualified album tracks join in one stream.
- **Edge cases.** MP3 padding, incompatible rates, track shorter than prefill.
- **Required tests.** Compare split/continuous references including frame count.
- **Acceptance criteria.** Publish passing codec/container matrix and mark unqualified paths.
- **Definition of done.** Meet the shared gate and attach the stage and join sources test results to this task's handoff.

### TF-08.2 · Apply ReplayGain

- **Objective.** Apply ReplayGain.
- **Dependencies.** TF-08.1.
- **Files.** `src/audio/dsp.rs`, `src/app/config.rs`.
- **Implementation.** Implement gain modes, finite parsing, preamp/peak cap and gain change at boundary.
- **Expected behavior.** Album gain is consistent across matching tracks.
- **Edge cases.** No tags, invalid peaks, clipping risk.
- **Required tests.** Reference amplitude tests and adjacent unequal tags.
- **Acceptance criteria.** Measured gain matches requested dB within 0.1 dB.
- **Definition of done.** Meet the shared gate and attach the apply replaygain test results to this task's handoff.

## Phase 9 — Native WASAPI exclusive backend

### TF-09.1 · Negotiate native exclusive formats

- **Objective.** Negotiate native exclusive formats.
- **Dependencies.** TF-05.3, TF-08.2.
- **Files.** `src/audio/{exclusive,format}.rs`, `src/windows/devices.rs`.
- **Implementation.** Implement endpoint enumeration, COM ownership, exact format probes, integer packing and alignment retry.
- **Expected behavior.** UI lists native capability or precise refusal.
- **Edge cases.** Busy device, 24-in-32, legacy PCM driver.
- **Required tests.** Fake HRESULT negotiation and integer extrema vectors.
- **Acceptance criteria.** Every accepted strict format preserves valid bits and channel order.
- **Definition of done.** Meet the shared gate and attach the negotiate native exclusive formats test results to this task's handoff.

### TF-09.2 · Service exclusive events

- **Objective.** Service exclusive events.
- **Dependencies.** TF-09.1.
- **Files.** `src/audio/exclusive.rs`, `src/audio/transport.rs`.
- **Implementation.** Implement event/stop loop, priming, MMCSS, render/release and deterministic handle cleanup.
- **Expected behavior.** Stream drains to a real DAC and stops promptly.
- **Edge cases.** Timeout, invalidation, misaligned period, release failure.
- **Required tests.** Fault-injected lifecycle and native hotplug soak.
- **Acceptance criteria.** Balanced resources and no unreported underruns.
- **Definition of done.** Meet the shared gate and attach the service exclusive events test results to this task's handoff.

### TF-09.3 · Qualify exact path and fallback

- **Objective.** Qualify exact path and fallback.
- **Dependencies.** TF-09.2.
- **Files.** `src/audio/format.rs`, `src/ui/screens.rs`, `docs/WASAPI_BACKEND.md`.
- **Implementation.** Enforce strict eligibility, expose retry/shared choice and run physical verification procedure.
- **Expected behavior.** Labels reflect route, processing and evidence.
- **Edge cases.** Shared fallback after busy endpoint, lossy input.
- **Required tests.** Negative DSP controls plus available digital/DAC bit test.
- **Acceptance criteria.** Capture evidence per route or explicitly record hardware-unverified status.
- **Definition of done.** Meet the shared gate and attach the qualify exact path and fallback test results to this task's handoff.

## Phase 10 — DSP and visualization

### TF-10.1 · Implement parametric equalizer

- **Objective.** Implement parametric equalizer.
- **Dependencies.** TF-08.2, TF-09.3.
- **Files.** `src/audio/dsp.rs`, `src/app/config.rs`, `src/ui/screens.rs`.
- **Implementation.** Implement validated ten-biquad chain, preset editing, block swap and strict bypass.
- **Expected behavior.** Band edits and presets apply without corrupting filter state.
- **Edge cases.** Low sample rate, NaN, boosted clipping, rapid edits.
- **Required tests.** Sweep/impulse tests and EQ screen workflow.
- **Acceptance criteria.** Center gain and channel isolation meet DSP gate.
- **Definition of done.** Meet the shared gate and attach the implement parametric equalizer test results to this task's handoff.

### TF-10.2 · Meter and visualize spectrum

- **Objective.** Meter and visualize spectrum.
- **Dependencies.** TF-10.1.
- **Files.** `src/audio/analysis.rs`, `src/ui/screens.rs`.
- **Implementation.** Implement bounded lossy analysis, stereo peak/RMS and clip status, FFT window/bins and throttled render.
- **Expected behavior.** Visible analyzer responds while stalled consumer drops frames.
- **Edge cases.** Silence, DC, mono and closing screen mid-analysis.
- **Required tests.** Known sine, overload/slow UI tests.
- **Acceptance criteria.** DSP meter tolerances pass and audio underruns do not increase under normal load.
- **Definition of done.** Meet the shared gate and attach the meter and visualize spectrum test results to this task's handoff.

## Phase 11 — Windows media integration

### TF-11.1 · Acquire desktop media session

- **Objective.** Acquire desktop media session.
- **Dependencies.** TF-07.2.
- **Files.** `src/windows/{mod,media}.rs`, `src/main.rs`.
- **Implementation.** Create owned hidden top-level HWND on message-pump thread, initialize WinRT, request SMTC via GetForWindow. Keep integration optional.
- **Expected behavior.** Desktop session activates on supported Windows builds.
- **Edge cases.** Pseudoconsole HWND, denied activation, exit during activation.
- **Required tests.** Native Terminal smoke and teardown handle audit.
- **Acceptance criteria.** Session availability reported; activation failure leaves playback usable.
- **Definition of done.** Meet the shared gate and attach the acquire desktop media session test results to this task's handoff.

### TF-11.2 · Bridge media keys and metadata

- **Objective.** Bridge media keys and metadata.
- **Dependencies.** TF-11.1.
- **Files.** `src/windows/media.rs`, `src/app/events.rs`.
- **Implementation.** Translate SMTC button events to normal actions, publish title/artist/timeline/play status; unregister tokens before teardown.
- **Expected behavior.** External pause/next changes the same transport state.
- **Edge cases.** Missing tags, rapid transitions, stale callback.
- **Required tests.** Injected event replay plus physical media keys.
- **Acceptance criteria.** System panel reflects current presented item and releases session on exit.
- **Definition of done.** Meet the shared gate and attach the bridge media keys and metadata test results to this task's handoff.

## Phase 12 — Optimization and distribution

### TF-12.1 · Measure and tune

- **Objective.** Measure and tune.
- **Dependencies.** TF-10.2, TF-11.2, TF-03.5, TF-04.3.
- **Files.** `tests/perf/`, `docs/TESTING.md`.
- **Implementation.** Generate seeded data, run cold/warm/scan/playback suites on target class; tune measured bottlenecks individually.
- **Expected behavior.** Published tables quantify latency, memory and interruptions.
- **Edge cases.** Cold cache, slow USB, concurrent import.
- **Required tests.** Repeat TESTING protocol with raw sample retention.
- **Acceptance criteria.** Targets met or measured misses documented for explicit release decision.
- **Definition of done.** Meet the shared gate and attach the measure and tune test results to this task's handoff.

### TF-12.2 · Package and qualify offline

- **Objective.** Package and qualify offline.
- **Dependencies.** TF-12.1.
- **Files.** `Cargo.toml`, `Cargo.lock`, `README.md`, `release/`.
- **Implementation.** Build locked x64 release, inspect imports and CRT, include notices and checksum, document portable mode.
- **Expected behavior.** Fresh standard-user machine can use zip/exe offline.
- **Edge cases.** No compiler/runtime installer, read-only portable root, Thai paths.
- **Required tests.** Clean disconnected VM plus real-device playback smoke.
- **Acceptance criteria.** Release contains portable executable, required notices and reproducible evidence.
- **Definition of done.** Meet the shared gate and attach the package and qualify offline test results to this task's handoff.
