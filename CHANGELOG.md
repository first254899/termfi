# Changelog

All notable changes to TermFi are recorded in this file.

## [Unreleased]

### Phase 3 — Music library indexer

- **TF-03.4 (2026-12-15)** — Reconcile moves and renames with Windows FileIdInfo and cached full-file SHA-256 fingerprints while preserving track IDs and user references. Same-path replacements retire the old binding. Hard links, copies, ambiguous digest groups, recycled IDs and offline sources remain independent; confirmed relink merges references transactionally.

- **TF-03.3 (2026-12-14)** — Cache embedded JPEG and PNG covers during scans. Shared images use one file. Missing or damaged cache entries can recover on rescan. A cache failure leaves the track available.

- **TF-03.2 (2026-12-14)** — Index tags, credits, stream properties, ReplayGain and search documents. Preserve known metadata on read failure and flag Opus for indexing only.

- **TF-03.1 (2026-12-14)** — Add local roots, scan supported filenames, view progress and cancel from Library. Interrupted scans preserve unseen rows and retry on startup. A skipped junction now protects prior paths even when its casing changed.

### Phase 2 — SQLite database and migrations

- **TF-02.2 (2026-12-12)** — Restoring a database with an active reader now includes committed history still in its WAL. Startup preserves unpaired recovery files and stops before creating or modifying a library. Backup avoids sidecar collisions, checkpoints report incomplete progress, and a writer panic releases queued callers.

- **TF-02.2 (2026-12-09):** Implemented the serialized `termfi-db-writer` worker thread (`src/db/writer.rs`) with bounded interactive/background priority queues, short `BEGIN IMMEDIATE` transactions, strictly post-commit revision notifications, 4 MiB passive WAL checkpointing, exclusive-reservation collision-safe online backup capturing live WAL (`src/db/migrate.rs`), unclean-exit `quick_check`/`foreign_key_check`/FTS5 health checks separating FTS-only rebuild from catalog corruption, fatal actionable startup error if `.catalog.dirty` cannot be written, matched-set damaged DB + sidecar preservation, and CLI `termfi [--portable] --restore <backup> [--confirm-replace]` under the data-directory lock with staging, explicit confirmation, and park-and-rollback replacement preserving a usable original DB/WAL/SHM set on failure, plus pre-open interrupted-restore reconciliation and checked rollback moves (`src/main.rs`; 59/59 tests passing).
- **TF-02.1 (2026-12-09; cleared by Astra):** Added `rusqlite 0.43.0` (`bundled`, `backup`; bundled SQLite `3.54.1` with `ENABLE_FTS5`), embedded initial catalog schema (`migrations/0001.sql`), read-only pre-write schema/ledger verification (including literal `sqlite_` reserved-prefix exclusion and full v1 schema object/type validation) and `BEGIN IMMEDIATE` transactional migrations (`src/db/migrate.rs`), WAL + per-connection pragma enforcement (`src/db/mod.rs`), and startup wiring after data-directory lock acquisition (`src/main.rs`). Verified fresh/reopen, rollback after injected migration failure, zero-write rejection of newer/mismatched/unrecognized (`sqliteXnotes`) and tampered v1 (dropped `roots`/FTS trigger) catalogs, FK orphan rejection, both FTS5 indexes (including Thai trigram `กลาง` in `เพลงกลางคืน`), and portable executable reproductions (47/47 tests passing; cleared by Astra).

### Phase 1 — TUI shell and mock data

- **TF-01.2 (2026-12-09; cleared by Astra):** Implemented pure synchronous reducer/effects, all 17 mock routes, keyboard action map, unified displayed-track identity, real `TitleAsc`/`AlbumOrder` sorting on top-level `Tracks` and `GenreTracks`, fixed `Disc/track order`/`Playlist order` on album/playlist drill-downs, and 51 content-pane `TestBackend` snapshots + keyboard replay (36/36 tests passing; Phase 1 signed off).
- **TF-01.1 (2026-12-09; cleared by Astra):** Built responsive four-tier Ratatui/Crossterm terminal shell with RAII exact Win32 console-mode restoration (`0x1f3`/`0x7` verified in attached Windows console).

### Phase 0 — Project initialization

- **TF-00.2 (2026-12-09):** Implemented Windows data directory resolution (`%LOCALAPPDATA%\TermFi` via `SHGetKnownFolderPath` and `--portable` `<exe_dir>\data`), UNC and mapped-network-drive rejection (`GetDriveTypeW`), canonical single-instance locking (`CreateFileW` with `FILE_SHARE_NONE`), atomic sibling write/replace (`MoveFileExW` with `MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH`), and CLI startup wiring in `src/main.rs` and `src/app/config.rs`. Added 9 unit tests and 2 CLI integration tests (`tests/data_dir_cli.rs`).
- **TF-00.1 (2026-12-09):** Qualified the native `x86_64-pc-windows-msvc` dependency stack via a disposable MSVC probe (`rustc 1.100.1`, MSVC `19.51.36260`, Windows SDK `10.0.26100.0`). Verified SQLite `3.54.1` bundled FTS5 (`unicode61` + Thai trigram) and online backup, Symphonia `0.6.1` codec registry (and Opus unsupported behavior), RTRB ring chunks, CPAL WASAPI enumeration, `windows 0.62.2` native APIs, and auxiliary crates with zero duplicate `windows`/`crossterm` crates. Generated product `Cargo.lock` and recorded dependency evidence in `docs/DEPENDENCIES.md`.
