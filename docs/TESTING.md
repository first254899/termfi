# Verification and release evidence

## TF-08.2 ReplayGain

Run `cargo test --locked --bin termfi replay -- --nocapture`. A 1 kHz
S16 sine at 48 kHz and quarter-scale amplitude produced these digital RMS
measurements at unity volume. The tolerance is 0.1 dB.

| Gain | Preamp | Linear peak | Expected dB | Measured dB |
|---:|---:|---:|---:|---:|
| −9 | +2 | absent | −7.000 | −7.001 |
| +3 | +3 | 0.25 | +6.000 | +5.999 |
| +6 | +6 | 0.50 | +6.021 | +6.020 |

Two 480-frame FLAC segments shared a single DSP chunk. Track mode changed
from −3 to −12 dB at frame 480. Album mode held −9 dB across both.
Tests also cover missing or malformed tags, invalid peaks, the 10 ms ramp,
keyboard selection and portable settings persistence.

With `TERMFI_TEST_OUTPUT` set to the AB13X WASAPI ID, run
`cargo test --release --locked --test data_dir_cli native_replay_gain_cli -- --ignored --nocapture`.
The portable release read a silent 44.1 kHz mono FLAC with +6 dB track
gain, 0.8 track peak, −7 dB album gain and 0.95 album peak. With +1 dB
preamp it reported Off +0.00, Track +1.94 and Album −6.00 dB before volume.
Each run delivered 7,200 frames with zero reported underruns and unchanged
fixture bytes. The native queue join also passed in Album mode.
Speakers (AB13X USB Audio) used driver 10.0.26100.10248, shared 48 kHz
stereo F32 and a 480-frame period. Silent tests verify routing and timing.
The amplitude figures above come from software samples, without DAC capture.
The Windows toolchain, locked versions and features match TF-08.1 below.

## TF-08.1 source joins

The playback worker pre-opens the next sequential entry within two seconds
of the declared end. It checks the queue revision and transport generation
before switching decoders. Matching sources keep one shared stream, DSP
and resampler. Only the final source drains the tail. The presentation
clock splits history and triggers the session entry update. A failed
session update stops playback and restores the committed entry paused.

| Pair | Reference and result |
|---|---|
| WAV PCM S16 mono 44.1 kHz | Two 6,615-frame clips including a marked successor matched continuous PCM at 48 kHz, 14,400 stereo F32 frames. |
| FLAC S16 mono 44.1 kHz | Two 6,615-frame clips matched 14,400 stereo F32 frames at 48 kHz. |
| FLAC 24-bit stereo 48 kHz | Two 480-frame extrema clips shorter than prefill matched 960 frames at 48 kHz and 882 frames at 44.1 kHz. |
| WAV float, MP3, AAC, ALAC, Vorbis | Unqualified. Ordinary transitions preserve existing decoder trim behavior. |
| Opus | Index only. |

Only matching codec, sample format, precision, channel layout and rate with
known lengths are eligible. Shuffle, repeat-one, wraparound and insufficient
lookahead use ordinary transitions. The worker stages one successor. A run
of very short clips can exhaust it before the next queue acknowledgement.

Run `cargo test --locked --bin termfi join` for byte comparisons and queue
failure cases. The simulated endpoint requests 647, 951 and 721 frames in
rotation. Tests also reject bad headers, empty files, mismatched formats,
MP3 padding and stale queue revisions. Edits after append invalidate the
stream and re-prime from the presented position.

On 2026-12-18, setting `TERMFI_TEST_OUTPUT` to the AB13X ID and running
`cargo test --locked --bin termfi native_gapless_join -- --ignored --nocapture`
played two queue entries for one silent two-second WAV. Speakers (AB13X
USB Audio), driver 10.0.26100.10248, converted mono 44.1 kHz S16 to shared
48 kHz stereo F32 with a 480-frame period. The join had zero reported
underruns. SQLite selected entry 2 and recorded two ended intervals of
2,000 ms within 1 ms. This does not establish audible or DAC continuity.

Windows x64 MSVC used stable rustc 1.100.1 (20ddd0171), SDK 10.0.26100.0
and the unchanged lockfile. CPAL 0.18.2 and Rubato 0.16.2 disable defaults.
Rtrb 0.4.1 uses defaults. Symphonia 0.6.1 disables defaults and enables
mp3, flac, wav, pcm, aac, isomp4, alac, ogg, vorbis and all-meta.

## TF-07.2 MVP follow-up, 2026-12-18

With the same Windows toolchain and locked features as the session build,
an invalid volume alongside strict output and a permissive backup left a
silent track paused. A future config version also disabled playback.
Regression tests cover completion during pause and seek, stale completion
after replacement, live navigation and stale playlist revisions.

Run `cargo test --release --locked --bin termfi large_queue_profile -- --ignored --nocapture`.
On Balanced power, the test selects successive entries in a 10,000-entry
in-memory SQLite queue and draws to a 100×26 Ratatui test terminal. After
one warmup, 100 samples gave median / p95 / maximum of 4.385 / 6.325 / 7.417 ms
before and 0.541 / 0.788 / 1.013 ms after limiting row formatting and
reusing unchanged queue rows. This excludes disk, worker scheduling, audio
and physical terminal latency. Restore still loads full collections and
structural changes still reload the affected list or queue.

## TF-07.2 session restore, 2026-12-18

The locked Windows x64 MSVC build used rustc 1.100.1, commit 20ddd0171,
and SDK 10.0.26100.0. Serde 1.0.229 uses default and derive. TOML 1.2.3
uses its default display, parse, serde and std features.

All 166 automated Rust tests passed. The process exit test kept queue entry
2 at 4,312 ms and revision 9 after an interrupted transaction. Other tests
covered stale writes, duration clamping, simulated SQLite disk exhaustion,
a locked preference file, portable restart, malformed settings and a newer
configuration version. Attached console restoration passed separately.
Two interactive launches of the release executable in a temporary portable
folder verified that raising volume from 50 to 60 persisted in TOML and
appeared on the second launch.

Run the ignored `native_session_restore` test with `TERMFI_TEST_OUTPUT` set
to an ID from `--list-outputs`. The test scans a silent 44.1 kHz mono S16 WAV
and plays it through the selected device. On Realtek speakers with driver
6.0.9553.1, shared 48 kHz stereo F32 and a 480-frame period, SQLite saved
5,008 ms during playback. After pause and a five-second seek, new playback
and queue workers restored the same entry paused at 10,018 ms. The test
verified volume 35, the amber theme, the pinned device and resume past
11 seconds. The silent queue and transport tests passed without a USB
disconnect. The audible speaker test was skipped.

## TF-07.1 seeded shuffle, 2026-12-18

With seed zero and queue IDs 1 through 8, random mode drew 3, 6, 1, 4, 5, 7,
2 and 8. Closing the database after Previous and reopening it preserved the
forward history and the remaining order. An injected failure on the session
write rolled back the draw and its history row.

Both modes passed 100 seeds each with eight copies of one track by one artist.
Each copy appeared once within eight draws. For a fixed cycle of N eligible
entries, each new draw consumes one slot. A continuously available entry
therefore waits at most N draws. History replay and repeat-one pause that count.
New entries wait for the next cycle. The smart shuffle test placed a better
candidate at slot 33 and verified it became eligible only after the first draw.

All 161 automated Rust tests passed. Three audio hardware tests stayed disabled.
The attached console restoration test passed separately. The build used rustc
1.100.1, commit 20ddd0171, x86_64-pc-windows-msvc and Windows SDK 10.0.26100.0.
Windows provided the seed through the existing Win32_Security_Cryptography
feature. The SQLite and terminal crate features match TF-06.2 below.

## TF-06.3 listening history · 2026-12-17

Each playback starts a new token on the first presented source frames. Pause, seek
and output replacement keep the token. Each output stream starts measuring from
its own source origin, excluding seek jumps and device silence. The control worker
queues a checkpoint at first presentation, every five seconds of heard media
and on suspension. A crash can lose frames since the last committed checkpoint.

The catalog writer closes open rows as interrupted on startup. Only open rows
accept updates. Terminal writes and track relinking use the same statistics query.
Recent displays the newest 100 intervals in local time after commit. Enter replays
the selected track by catalog ID, including when titles match.

The fake presentation clock covered repeated polls, backward and forward seeks,
resampling and underrun silence. SQLite tests covered short and unknown durations,
duplicate terminal events, a failed statistics write and restart with an open row.
All 154 automated Rust tests passed on the TF-06.2 toolchain and locked features
below. Attached Windows console restoration passed separately.

The ignored `native_queue_transport` test also passed separately on Speakers
(Realtek(R) Audio), driver 6.0.9553.1, shared 48 kHz stereo F32, 480-frame period.
Play a silent 44.1 kHz mono S16 WAV, remove the current entry, resume its duplicate,
seek forward five seconds at one second and press Next. The cursor reached six
seconds. Both history rows measured 1,000–4,999 ms each, with one skip and zero
plays. This checks the presentation clock, without measuring acoustic output.

## TF-06.2 collections · 2026-12-17

`collections_keyboard_reopen_and_revision_conflict` passed on rustc 1.100.1
(20ddd0171, x86_64-pc-windows-msvc), Windows SDK 10.0.26100.0. The locked build used
rusqlite with default, bundled, backup and hooks, Ratatui with crossterm_0_29
and Crossterm with defaults. No dependencies changed.

The keyboard test reopened a temporary catalog with same-title tracks in order
73, 42, 73 and only track 73 favorited. Enqueuing preserved both copies.
Blank and duplicate names were rejected. A stale delete reloaded the playlist
before a fresh confirmation succeeded. The full Rust suite passed 152 tests
with three hardware tests ignored. Attached console restoration passed separately.

## Verification matrix

Use deterministic pure Rust tests first, temp-directory SQLite integration tests second and native Windows device tests for platform promises. No internet or external test service during runs. Generate tiny synthetic PCM/metadata locally or check in short redistributable fixtures with provenance, expected PCM hashes, trim lengths and license. Mark physical-hardware tests explicitly and record a manual result.

| Suite | Stimulus | Required observation |
|---|---|---|
| Transport | Fake sink with programmable block sizes, clock, underrun, pause, seek and loss during seek | Silence bounded to deficit, cursor excludes silence, no stale generation plays, no callback allocation (test allocator scoped to render thread) |
| Catalog | Migration from every shipped version, abrupt kill mid-batch and after commit, disk-full injection, multi-reader with writer | foreign_key_check empty; user rows intact; FTS integrity and all old playlist references resolve |
| Scanner | 100k paths, long UTF-16, Thai, missing metadata, locked folder, disconnected volume, case-only rename, copy, watcher overflow and cancelled full rebuild | Correct seen generation; no mass missing and no automatic ambiguous merge |
| Search and UI | Thai combining text, short literals, malformed syntax, fuzzy limited recall, stale worker result and resize while modal open | Deterministic pages, no escaping bugs, complete short search, stable selection, terminal restored |
| Queue/session | Duplicate entries, reorder/remove current, seeded skewed artist corpus, crash between shuffle and cursor write | Atomic queue and cycle, repeat termination, fairness bound, paused restore |
| Codec/DSP | PCM/FLAC integer extrema, VBR MP3, ALAC/AAC MP4, ADTS, Vorbis, Opus index-only, malformed tags, joins, sweeps, silence | Expected decode/unsupported reason, correct rate/depth/channel map, finite samples, reference join length and PCM tolerances |
| Windows output | Onboard shared + USB DAC, endpoint busy, unsupported rates, default change, unplug, suspend/resume | Correct route and state, no surprise strict fallback, recover cursor, balanced COM handles after 100 open/close cycles |
| Distribution | Clean Windows 11 VM, no Rust/MSVC installation, standard user, offline, portable folder with spaces/Thai | Start, scan, search, play, restart, eject cleanly after exit; all app data under selected root |

## Automated coverage at TF-02.2

See the [Windows harness](HARNESS.md) for automatic gates and manual commands. Hardware-free Rust coverage includes reducer play/pause, seek clamps, switching and queue edits, TestBackend route snapshots, reader errors, panic cleanup, real SQLite migrations, Thai FTS5 updates, writer drain and channel disconnect, persisted shuffle slots and repeat settings, and portable CLI startup and recovery.

The integration test `tests/audio_contract.rs` generates PCM WAV and ID3 data in memory. It checks malformed inputs, actual decoding and Thai extraction. Its mock sink measures thread-local heap operations while consuming a mono i16 ring and exercises wrap, overflow, silence, generations, stop and repeat policy over a fixed shuffle order. The queue tests exercise the production shuffle generator. The mock sink cannot verify endpoint timing or device shutdown.

Run `cargo test --locked --bin termfi native_windows_console_restoration_smoke -- --test-threads=1 --nocapture` in a native console. Require the explicit verified message. Headless runners can return early. This checks drop, injected error, caught panic and partial setup with original and echo-disabled modes. It needs no audio device.

Physical audio is required for the Windows output row above, real shared/exclusive playback, unplug and recovery, audible joins, device latency, DAC capture and the playback portions of performance and distribution checks. Keep those results separate from compilation and synthetic tests.

## Repeatable performance run

Generate 100,000 track rows with fixed seed, 8k artists, 12k albums, duplicate names, Thai and Latin text, plus representative real encoded files on local SSD. Measure DB-only benchmarks separately from actual filesystem walks over 100k files. Record dataset generator revision, SQLite page counts, WAL, OS build/power mode, actual CPU, 8 GB RAM, terminal size/font, build hash, driver/endpoint and rate. Run release build outside debugger. Use QueryPerformanceCounter/Instant spans on control/UI and sample process counters from a separate observer.

1. Launch 30 times with populated index. Measure process creation to first usable populated library and response to injected navigation. Report median/p95 warm (target p95 <500 ms), first cold boot separately. A skeleton is not a populated library.
2. Replay 200 queries across common, rare, mixed-script and Thai trigram inputs. Measure final keystroke through first painted result including debounce, p50/p95 (typical p95 <100 ms). Report cold, short substring and deep fuzzy separately. Check results against an exhaustive small oracle.
3. Play 44.1 kHz stereo FLAC for 30 min, measure resident working set and private bytes every second after 60 s warmup. Target steady p95 working set <50 MB, median CPU <2% of total machine as an initial low-CPU target. Break out idle, active resampling, artwork import, exclusive and analyzer. Never force working-set trimming to meet a target.
4. During playback import 100k files, type/scroll at 10 events/s, update playlists and disconnect an unrelated root. Measure input-to-paint p95 <100 ms and maximum, render underruns (target zero in normal local playback), ring low-water, DB batch latency and queue high-water. Artificially stall a decoder separately to verify detection. Compare heard output to renderer counters where hardware permits.
5. Run two separated baseline sessions, retain raw samples, percentiles, peak RSS, scans/s and cold-cache results. Investigate misses with Windows Performance Recorder CPU/disk traces; tune one buffer, cache or worker count at a time. Report any missed target with measured impact and owner before release.

Exclusive sample-equality qualification follows [WASAPI_BACKEND](WASAPI_BACKEND.md). Interactive mock tests cannot establish terminal font shaping, USB driver timing, audible joins or exact DAC output. Record those as hardware/Terminal gates with evidence or clearly restricted capability labels.
