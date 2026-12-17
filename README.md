# TermFi

TermFi is an offline terminal music player in development for Windows 11 x64. In Library, press `a` to add an absolute local folder, `r` to rescan or `c` to cancel. TermFi indexes tags and stream properties in SQLite. See [current progress](docs/PROGRESS.md) and the [Windows coding harness](docs/HARNESS.md).

In Tracks, a folder or search results, press Enter to play the first queued copy of a track or add it if missing. Press `e` to append a separate copy without interrupting playback. The queue and repeat mode persist across restarts. The selected track reopens paused at the beginning.

In Queue, Enter plays the selected entry, `K` and `J` move it, Delete removes it and `r` cycles repeat off, all and one. Removing the current entry pauses on its successor. Space pauses or resumes, `x` stops, `n` skips ahead and `N` goes back or restarts the current track after three seconds. Adjust volume with `+` and `-`. In Playing, use Left and Right to seek five seconds. In Devices, select a named output or the Windows default with Enter. See [shared playback](docs/WASAPI_BACKEND.md) for formats and recovery.

In Library, press `R` and type `rebuild` to reread all roots. Press `D` and type `detach` to stop tracking the selected root while keeping files and history. Re-add the same directory to reconnect it. File changes trigger background scans. Roots containing the catalog use periodic scans to avoid reacting to TermFi's own writes.

After a rescan, close TermFi and run `termfi --relink` (add `--portable` for portable catalogs) to [review possible matches](docs/LIBRARY_INDEXER.md#tf-034-identity-reconciliation). Confirm only when the two paths represent the same track. Confirmation merges catalog references and leaves the files untouched.

## Start here

Read the [product specification](docs/SPECIFICATION.md), [architecture](docs/ARCHITECTURE.md) and [engineering decisions](docs/DECISIONS.md). Use the [phase gates](docs/ROADMAP.md), [implementation tasks](docs/TASKS.md) and [agent instructions](AGENTS.md) to implement one verifiable change at a time.

| Work area | Contracts |
|---|---|
| Library | [Database and migration SQL](docs/DATABASE.md), [indexer](docs/LIBRARY_INDEXER.md), [search](docs/SEARCH_ENGINE.md) |
| Interaction | [Screen designs](docs/UI_DESIGN.md), [events and persistence](docs/STATE_MANAGEMENT.md) |
| Sound | [Playback](docs/AUDIO_ENGINE.md), [WASAPI](docs/WASAPI_BACKEND.md), [DSP](docs/DSP.md) |
| Qualification | [Dependencies](docs/DEPENDENCIES.md), [tests and benchmarks](docs/TESTING.md) |

The planned distribution is a native executable launched from Windows Terminal. By default data lives under `%LOCALAPPDATA%\TermFi`. Launching with `--portable` selects a writable data folder beside the executable. Playback, indexing and search require only local resources.
