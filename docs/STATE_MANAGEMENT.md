# Application state and durable intent

AppState owns route stack, focused pane, modal, query sequence, selected IDs and cached pages, desired settings, latest transport snapshot and pending operation IDs. The database is authoritative for collections. The audio owner is authoritative for presented playback. All input, including media keys, maps to the same commands.

```rust
enum Event {
    Input(Action), Resize(u16,u16), Tick,
    PageReady { request: u64, revision: u64, page: Page<Row> },
    Committed { operation: u64, revision: u64 },
    Rejected { operation: u64, error: AppError },
    ScanProgress(Progress), Transport(PlaybackSnapshot), DevicesChanged,
    Shutdown,
}
struct PlaybackSnapshot { generation: u64, entry: Option<EntryId>,
    state: TransportState, position_ms: u64, source: Option<Format>,
    output: Option<Format>, underruns: u64 }
```

The reducer runs synchronously on the UI thread. Input creates effects with an operation token; a worker commits or rejects them. Retain selection by entity ID when replacing pages, choose nearest surviving row after a deletion. Tag requests with view and filter so that completions after navigation cannot replace another screen. User writes use expected collection revision and transactions. On conflict reload and offer retry. Queue mutation acknowledgement invalidates any staged successor with an older revision.

## Queue, history and shuffle

Queue membership is by entry ID, allowing a track to appear twice. Starting an unqueued track appends it and makes it current after commit. Removing the current entry stops playback and selects its successor paused. Moving entries preserves the cursor. History records one completed listening interval per play token (random 128 bits), accumulated presented time excluding seeks and silence. On pause/checkpoint upsert its heard time; on terminal reason finalize it and stats in one transaction. Count a play at half the known duration or 30 seconds, whichever comes first, otherwise count a manual next as a skip. Unknown duration uses 30 seconds. Repeated finalization checks prior reason and cannot increment statistics twice. On unclean exit close open intervals as interrupted. Recently played displays started sessions newest first.

Use a permutation without replacement of eligible queue entries per cycle. Smart mode uses the same persisted order, with an adjustable choice within the remaining suffix. Materialize only compact IDs in the shuffle builder off UI; bound memory by paging huge queues and persisting slots. Queue mutation and permutation changes share a writer transaction.

```text
start cycle: read eligible entries in pos/id order
shuffle in place with seeded Fisher-Yates; persist slot and PRNG state
next random: consume first unused slot
next smart: read first 32 unused slots with credits, album and stats
  minimize tuple (track in last 20, any shared artist in last 3,
                  same known album as last 2, lifetime plays, shuffled slot)
  mark winner used; append history; checkpoint cursor/state atomically
when remaining empty: end, or begin next cycle for repeat-all
```

For deterministic vectors use SplitMix64 with wrapping unsigned arithmetic, rejection sampling for unbiased bounded draws, persisted little-endian 8-byte state. Seed normal runs from Windows system RNG. Keep the last 256 shuffle entries. Previous walks this history and Next retraces forward before consuming new draws. Store the exact occurrence in session.history_seq in the same transaction as the current entry. Replaying history leaves the unused order intact. Skip deleted or newly unavailable entries. Both shuffle modes freeze membership on first draw and defer additions until the next cycle. Removing an entry drops only its slot. Unknown artist/album never counts as overlap. If all candidates violate constraints the lexicographic minimum still progresses. Repeat-one intentionally holds one entry. Test a single artist, identical tracks, empty queue, restart mid-cycle, deletion of history cursor and 100 seeds covering each original entry once.

## Storage and startup

Resolve FOLDERID_LocalAppData/TermFi by default or exe-parent/data with --portable. Under it keep library.sqlite3, config.toml, art/, backups/ and logs/. Reject unwritable portable folders with the resolved path. Single-instance guard keyed to canonical data directory, acquired before DB open. Queue/current track (via entry), position, repeat and shuffle state live together in SQLite. Save cursor every 5 s while playing and on pause/seek/stop/exit; include entry and generation and reject stale writes. Restore paused, clamp position; mark inaccessible media and allow Skip. Volume, theme, mouse, pinned endpoint/backend, strict preference and named 10-band EQ presets live in versioned TOML. Values must be finite and in DSP ranges. Use defaults for absent fields, preserve unsupported newer files read-only. Malformed config remains available for repair. Save validated data to a sibling temp, flush, use Windows replace/move semantics and retain the last good copy. Disclose failed saves. Last configured strict route stays strict on restart.

A terminal guard restores cursor, raw mode, alternate screen and mouse on normal exit and unwind. Migrations and scans report progress without delaying initial shell. No auto-play at startup.

### Configuration example

In Settings, press Enter on Theme or Mouse to change it. The built-in themes
are `terminal` and `amber`. To add a theme, set `theme = "ocean"` and define
`[themes.ocean]` with colors such as `accent = [23, 42, 99]`. The keys are
`text`, `background`, `accent`, `selected`, `subdued` and `error`. Each accepts
an RGB triple or `"terminal"`.

The player reads the old `shared-output.txt` pin if no `config.toml` exists.
The next settings save writes TOML. The previous file stays in
`config.toml.bak`. If the current file is invalid or newer, the terminal
player uses the backup or defaults and leaves the original untouched.
Repair the file and restart to enable saves. Strict and exclusive routes
cannot play through the shared backend. EQ settings persist for the later DSP phase.

Quit to restore the current track paused on the next launch. Stop clears
the active entry and position. A crash can lose playback since the last
committed checkpoint.

```toml
version = 1
theme = "terminal"
mouse = false
volume = 80

[output]
backend = "shared"
follow_default = true
strict = false

[dsp]
replay_gain = "off"
preamp_db = 0.0
eq_enabled = false
preset = "Flat"
```

In Settings, press Enter on ReplayGain to cycle Off, Track and Album.
The saved TOML values are `off`, `track` and `album`. Configure
`preamp_db` from −24 to +12 dB. Album mode falls back to the track
gain when album gain is missing. Each gain uses only its own optional peak.
Valid positive peaks always limit the boost. Off and untagged tracks use
unity gain before volume. Volume now follows the squared slider fraction,
so 50% gives 25% amplitude. Live changes ramp over 10 ms.

For a pinned device store device_id and display_hint under output. A custom theme maps semantic color names to RGB triples or Terminal defaults. Each custom preset stores an ordered array of exactly ten tables with hz, q and gain_db fields under presets.<name>. The built-in Flat preset uses the centers in DSP. An invalid preset disables that preset with a settings error and keeps the prior active plan. Store timestamps and RNG state independent of UI language and time zone.
