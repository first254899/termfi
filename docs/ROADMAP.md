# Incremental delivery

Each phase ends in a runnable native build or an independently executable subsystem test. The [task graph](TASKS.md) names the minimum prerequisites. The phase gate also requires all earlier phase gates for a cumulative release.

| Phase | Deliverable | Work items | Exit demonstration |
|---:|---|---|---|
| 0 | Project initialization | TF-00.1 through TF-00.2 | Resolve the native build and path policy; prove dependency interfaces in isolation. |
| 1 | TUI shell and mock data | TF-01.1 through TF-01.2 | Navigate every planned route with mock rows and restore the terminal after exit. |
| 2 | SQLite database and migrations | TF-02.1 through TF-02.2 | Create, migrate, back up and reopen a catalog with synchronized FTS and intact user data. |
| 3 | Music library indexer | TF-03.1 through TF-03.5 | Index multiple roots while preserving references through cancellation, moves and unplug. |
| 4 | Library browsing and search | TF-04.1 through TF-04.3 | Browse real collections and return bounded Unicode search results under concurrent scans. |
| 5 | Shared-mode audio playback | TF-05.1 through TF-05.4 | Play supported media to a selected shared endpoint; recover transport after seek and loss. |
| 6 | Playback queue and playlists | TF-06.1 through TF-06.3 | Edit durable collections and record actual heard history. |
| 7 | Smart shuffle and session persistence | TF-07.1 through TF-07.2 | Ship MVP after cycle fairness, restore and native shared-output smoke tests pass. |
| 8 | Gapless playback and ReplayGain | TF-08.1 through TF-08.2 | Qualify individual codec/container joins and measured gain behavior. |
| 9 | Native WASAPI exclusive backend | TF-09.1 through TF-09.3 | Open a real exclusive device, report exact-path eligibility and qualify physical claims. |
| 10 | DSP and visualization | TF-10.1 through TF-10.2 | Validate filters and meters; prove optional analysis cannot starve output. |
| 11 | Windows media integration | TF-11.1 through TF-11.2 | Route supported Windows media controls through the existing reducer. |
| 12 | Optimization and distribution | TF-12.1 through TF-12.2 | Publish a portable native artifact with measured budgets and offline clean-machine evidence. |

## Release decisions

Phases 0–4 produce the catalog preview. Phase 5 first plays a selected file. Phase 7 is the first full MVP; mock controls must have been replaced or hidden until supported. Phases 8–11 add independently qualified audio/integration capabilities. Phase 12 decides distribution readiness from clean-machine and measured workload results. Keep shared mode usable if the exclusive or system-media gates are unavailable on a particular endpoint.

Record each phase's compiler/lock revision, tests, fixtures, machine and known limitations. A failed hardware gate leaves the corresponding capability unqualified. A missed performance target requires an explicit release decision with measurements.

## Phase status log

- **Phase 3 (2026-12-18)** — TF-03.1 through TF-03.4 passed native gates and independent review. [TF-03.5](PROGRESS.md#tf-035-verification-2026-12-15) passed automated and native local checks. Physical flash-drive testing is permanently waived.

- **Phase 0 (Completed — 2026-12-09):** `TF-00.1` and `TF-00.2` completed on `x86_64-pc-windows-msvc` (`rustc 1.100.1`, MSVC `19.51.36260`, Windows SDK `10.0.26100.0`). Dependency stack qualified via disposable probe (6/6 offline tests passed); product `Cargo.lock` locked with `windows 0.62.2`; data directory resolution (`FOLDERID_LocalAppData\TermFi` and `--portable` `<exe_dir>\data`), UNC/remote-drive rejection, single-instance `CreateFileW(FILE_SHARE_NONE)` guard, and atomic `MoveFileExW` write/replace verification (including Astra-verified P1 collision/ownership fix).
- **Phase 1 (Completed — 2026-12-09; cleared by Astra):** `TF-01.1` (Astra-cleared in attached Windows console: echo-disabled `0x1f3`/`0x7` preserved after `q`) and `TF-01.2` (Astra-cleared after attached-console First Light regression and 36/36 passing tests: pure reducer/effects, full keyboard action map, all 17 mock wireframes, unified displayed-track identity across album/genre/playlist drill-downs, real `TitleAsc`/`AlbumOrder` sorting on top-level `Tracks` and `GenreTracks`, fixed `Disc/track order`/`Playlist order` on album and playlist drill-downs omitting `[s] Sort` from footer/Help and ignoring `s`, `Loading`/`Empty`/`Offline`/`Error` states, 51 content-pane `TestBackend` snapshots + exact route-sequence keyboard replay). Next phase: Phase 2 (`TF-02.1`).
- **Phase 2 (Completed — 2026-12-12)** — Astra cleared `TF-02.1` on 2026-12-09. `TF-02.2` passed [independent review](PROGRESS.md#independent-review-2026-12-12) after fixes to WAL restore, interrupted recovery and writer shutdown. All 69 Rust tests and portable release smoke passed. The next eligible item is `TF-03.1`.
