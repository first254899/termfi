# Runtime architecture

One executable, one process, synchronous workers. main owns shutdown and terminal lifetime. Narrow traits at hardware and test-clock boundaries keep policy testable with synthetic frames and events.

```text
keyboard / media keys -> App reducer -> effects -> audio control -> decode + DSP
                           |    ^                       |               |
                           |    | events          stream owner          v
                           |    +-------------- telemetry      RTRB output bytes
                           |                                          |
                           v                                      render -> DAC
                     query worker -> WAL reader
watch -> dirty roots -> scan coordinator -> Rayon workers -> DB writer -> WAL
                                                              |
                                                        committed revision
```

## Planned source tree

```text
src/
  main.rs              paths, composition, shutdown
  app/{mod,events,queue,shuffle,config}.rs
  ui/{mod,input,layout,screens}.rs
  db/{mod,writer,browse,search,migrate}.rs
  library/{mod,scan,tags,identity,watch,art}.rs
  audio/{mod,decode,transport,shared,exclusive,format,dsp,analysis}.rs
  windows/{mod,devices,media}.rs
migrations/0001.sql
tests/                 integration fixtures, fake device and release workloads
```

## Owners and backpressure

| Owner | Input and initial limit | Contract on saturation |
|---|---|---|
| UI/main | Crossterm poll and completion inbox 64 | Drain up to 32 messages per iteration. Coalesce ticks/progress. Queue up to 8 pending user intents locally, show Busy on further input. Reserve shutdown via atomic flag. |
| Query | Latest query slot + generation, one private reader | Replace obsolete searches, cancel expired SQLite work, publish bounded pages |
| DB writer | User writes 32, scan batches 4 | Acknowledge durable changes after commit. Serve user writes between batches; after 8 user commits serve a scan batch. Workers may wait outside transactions. |
| Scanner | Single coordinator, private two-thread Rayon pool, path chunks 32 | Process one chunk at a time. Throttle to one parser during low playback fill. Cancel between files and bounded reads. |
| Watch | Hints 256 | Overflow sets per-root dirty bit, triggers reconciliation |
| Audio control | Commands 16 | UI uses try_send and busy feedback; coalesce unstarted seeks. Stop/exit use dedicated generation invalidation. |
| Decode/DSP | One active pipeline, one bounded lookahead | Preallocate buffers per negotiated format. Producer backs off on full ring; only producer can wait. |
| Output | One RTRB producer and consumer per stream | Consume whole frames or fill silence. No calls into UI, scanner or DB. |
| Analysis | Optional lossy tap 4 blocks | Skip analysis on saturation; expose latest completed snapshot only |

Background notifications can wait with cancellation outside locks. Critical completions use bounded delivery/retry with shutdown escape. Revision and telemetry updates use latest-value semantics. Pass IDs and pages across threads. An object owning a connection, decoder or COM stream stays on its thread.

## Interfaces and failures

Control completions have bounded latency in the UI loop. Use Crossterm poll on the main thread with a maximum 16 ms wait during active work and 50 ms when idle. Poll the inbox before sleeping again and draw only when dirty. Shutdown and emergency stop use separate atomic flags, even while command queues are full. The producer's fill telemetry uses high/low thresholds (resume indexing above 75%, throttle below 25%) to avoid repeated scan worker changes.

```rust
struct TrackId(i64);
struct Generation(u64);
struct Page<T> { rows: Vec<T>, next: Option<Cursor>, revision: u64 }
enum Effect { Read(Query), Write(Mutation), Audio(AudioCmd), Scan(ScanCmd), SaveConfig }
fn reduce(state: &mut AppState, event: Event, effects: &mut Vec<Effect>);
trait CatalogReader { fn page(&mut self, q: &Query) -> Result<Page<Row>, DbError>; }
```

Use enums for recoverable causes (offline root, unsupported codec/format, busy device, stale result, corrupt DB, full disk) with operation, identity and underlying error. The boundary maps them to localized screen text and retry actions. Log subscriber writes only off the render thread, rotates 2 x 1 MiB and omits tag text and full paths by default. No logging to the active terminal.

Shutdown invalidates producer generations, signals workers, stops the backend, saves cursor, flushes committed writes, releases resources and restores the terminal even on panic. Keep terminal restoration independent of slow device/file teardown. A blocked external drive syscall may delay worker exit; write resumable scan state before entering it.
