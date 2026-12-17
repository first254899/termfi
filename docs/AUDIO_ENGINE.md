# Transport and PCM delivery

## TF-06.1 persistent queue

The UI submits one edit at a time with the expected session revision. The interactive writer transaction checks the revision, updates the order and session together, and returns the new queue only after commit. A conflict reloads the queue for retry. Each occurrence has its own ID. Moving it preserves the running stream. Removing the current entry loads the following entry paused or stops at the end. On restart the current entry starts paused at zero. Timed position checkpoints belong to TF-07.2.

Manual Next bypasses repeat-one. Repeat-all wraps at the end. The player remembers failed entry IDs during a skip sequence and stops when none remain. A restored offline entry stays paused until the user acts.

On 2026-12-17, 126 binary, 7 audio contract and 18 CLI tests passed on stable Windows x64 MSVC, rustc 1.100.1 (20ddd0171), Cargo 1.100.1 (3acc79c0c), Windows SDK 10.0.26100.0. No dependency or feature changes. rusqlite 0.43.0 retained default, bundled, backup and hooks. The tests include transaction rollback, stale revisions, reopen, stop during a write and end-of-track during reorder.

For the separate native check set `TERMFI_TEST_OUTPUT` to an ID from `termfi --list-outputs` and run `cargo test --locked --bin termfi native_queue_transport -- --ignored --nocapture`. Speakers (Realtek(R) Audio), Realtek High Definition Audio(SST) driver 6.0.9553.1, opened a generated silent 44.1 kHz mono S16 WAV as 48 kHz stereo F32 with a 480-frame period. The original entry kept playing through both moves. Removing it selected the duplicate paused at zero. Resume and Stop passed. Reopening with both entries unavailable in repeat-all stayed paused until Resume, then stopped after one traversal. The WAV remained unchanged.

## TF-05.4 interactive transport

The playback worker resolves the track ID against a private catalog reader and verifies root and file identity before opening media. TF-06.1 supersedes the original temporary page queue.

TF-05.2 through TF-05.4 verification on 2026-12-17 passed 120 binary, 7 audio contract and 18 CLI tests, strict Clippy, the harness and portable release smoke. Attached-console restoration and the silent transport test passed separately. The earlier Realtek speaker test reported 48,000 output frames, estimated source frame 44,100 and zero underruns for explicit, saved and default selections.

The UI submits up to 16 commands without waiting. Stop and shutdown invalidate the active generation independently of capacity. The callback checks that generation before consuming PCM. The worker drops the previous stream before reopening and processes queued seek deltas before decoding. Compressed seeks check cancellation between packets. Presentation estimates reach the UI at most ten times per second during steady playback. The volume control applies to newly produced frames.

Pause releases the endpoint and keeps the presented source frame. A paused seek validates the target without feeding samples. A failed seek keeps the previous cursor and pauses with an error. A lost endpoint retries after 1, 2, 4 and then 10 seconds while preserving pause intent. See [native recovery evidence](WASAPI_BACKEND.md#tf-054-recovery-check).

## TF-05.2 delivery verification

`--decode-check` now hashes media returned by a deterministic fake endpoint with a 10 ms period. Each stream owns one generation and one entry at the source rate with zero conversion delay. The fake device presents immediately. Control drains up to 256 pending spans and passes the absolute device frame to the clock. When the ledger fills, rendering supplies silence and preserves queued media. Invalidate the old stream before replacing it.

Windows x64 MSVC, rustc 1.100.1 (20ddd0171), SDK 10.0.26100.0, rtrb 0.4.1 default/std promoted to runtime with unchanged lockfile. Format and strict Clippy passed. 114 binary, 6 audio contract and 17 CLI tests passed. The thread-local heap meter covers variable requests, wrap, prefill, unsigned silence, short EOF, stop and ledger saturation. Real endpoint latency and driver behavior remain unverified until TF-05.3.

TF-05.1 decodes a selected stream on the file-owning worker. The producer reuses a byte buffer and copies at most 1,024 interleaved source frames per block. Each block carries its source-frame position, rate, channel layout, native sample storage and integer valid bits when known. On Windows x64 the PCM bytes are little-endian. A format change or decoder error stops the stream. Probe reads are bounded independently of normal decode reads.

Use `termfi --decode-check <media> [--track-id <id>] [--seek-frame <frame>]` for a read-only decode and PCM checksum through the executable. WAV PCM seeks to a preceding packet then discards to the requested source frame. Compressed formats reopen and decode from the beginning so the suffix retains decoder state. This seek is linear in source time. A failed seek leaves the active decoder and its pending samples intact. The diagnostic opens neither an audio endpoint nor a catalog.

Audio control owns one stream generation and desired transport state. A decode worker owns the file, packet reader, decoder, trim offsets, converters and DSP plan. Decoding and DSP are separate stages on the same worker to avoid an extra copy and queue. Control receives a resolved path and track/queue entry ID before opening media. Device negotiation and construction occur off the UI. A backend owns its stream and consumer until stop has quiesced rendering.

```rust
struct Format { rate: u32, channels: u16, mask: u32, storage: SampleType, valid_bits: u16 }
trait AudioBackend {
    fn devices(&mut self) -> Result<Vec<Endpoint>, AudioError>;
    fn negotiate(&mut self, req: &OutputRequest) -> Result<Format, AudioError>;
    fn open(&mut self, fmt: Format, input: RenderInput) -> Result<Box<dyn OutputStream>, AudioError>;
}
trait OutputStream {
    fn start(&mut self) -> Result<(), AudioError>;
    fn stop(&mut self) -> Result<(), AudioError>;
}
enum AudioCmd { Load(PlayRequest), Pause, Resume, Seek(u64), Stop, SetVolume(f32),
                StageNext(PlayRequest), Select(OutputRequest) }
```

Create a frame-aligned RTRB byte ring sized for 250 ms of negotiated output, rounded to whole frames. Ring bytes always match endpoint representation. Plan a silence frame per format (unsigned PCM midpoint). The producer commits complete frames in contiguous chunks or two wrap slices. Prefill at least two endpoint periods or 100 ms, bounded by capacity, or until short-file EOF. Refuse unsupported format/ring size combinations; cap ring storage at 8 MiB. Consumer reads available complete frames, fills the shortfall and increments atomics for submitted media frames, silence and underrun events; distinguish expected end-of-stream tail. Use only preallocated data and atomic counters on x64. No blocking sends, heap ownership drops, panicking indexing or tracing in render. Control samples counters at 10 Hz. Producer checks generation and stop while waiting on backpressure.

## State transitions

```text
Load -> Opening -> Priming -> Playing -> Draining -> Ended
                     ^           |  ^        |
                     |           |  +--------+ compatible staged successor
                     |           v
                     +-------- Paused
                     +-------- Seeking (preserve previous pause intent)
                     +-------- DeviceLost (after successful reopen)
Any active state -> Idle on Stop, Failed on unrecoverable error
```

| State/event | Action and destination |
|---|---|
| Idle, Ended, Failed or any state + Load | Invalidate old generation, stop/release stream, open media and negotiate -> Opening |
| Opening + ready | Start producer -> Priming; open/probe failure -> Failed with reason |
| Priming + threshold or short EOF | Start device -> Playing, or hold -> Paused if pause requested |
| Playing + Pause | Snapshot audible cursor, quiesce stream, flush pending endpoint frames and seek decoder on resume -> Paused |
| Paused + Resume | New generation, open/seek to saved source time -> Priming |
| Playing/Paused + Seek | Clamp to known duration, remember intent, invalidate ring and stage -> Seeking; seek preceding packet and decode/discard to target -> Priming or Paused |
| Playing + producer EOF | Drain queued media -> Draining; last presented frame -> Ended or staged next Playing |
| Active + endpoint loss | Snapshot conservative cursor, quiesce -> DeviceLost; reopen same endpoint and prime when recovered |
| Any + Stop | Invalidate generations, release stream and lookahead, reset position -> Idle |
| Active + decode error | Drain only validated frames, report track error -> Failed; queue policy advances at most one full eligible cycle |
| Any + stale completion | Ignore; cancellation retires resources on worker |

Unsupported seeks report a reason and retain previous cursor; if decoder state cannot roll back, reopen at last valid position or pause with error. Previous restarts the current item above 3 s, otherwise selects prior history. Manual next ignores repeat-one. Repeat-off ends at exhaustion; repeat-all starts a new cycle. Missing files skip with a visible reason and finite attempt budget.

## Position and boundaries

Maintain a bounded ledger of output-frame spans with entry ID, source start sample, source/output rate ratio and resampler delay. Advance only by consumed media; silence has no source position. Estimate presented frames from device timestamps/latency (WASAPI audio clock where available), clamp monotonically per generation and bound by submitted media. Account for silence intervals in the device timeline. Expose estimated position if latency is unknown. Never report producer decode head. Persist an approximate source-time cursor, not endpoint byte count. Ledger saturation backpressures the producer; control consumes boundary records before admitting more spans.

Stage one next decoder when remaining duration falls below 2 s, or at EOF for unknown lengths. Resolve its queue revision before appending. For compatible output maintain one stream and continuous output timeline. Apply supported delay/padding exactly once according to demux/decoder semantics; verify with fixtures. Preserve resampler phase for contiguous same-rate album segments and drain final tail only at sequence end. Commit now-playing and history when the boundary is presented. Queue edits invalidating an appended successor require stop/flush/reprime from current audible position; edits before append only cancel staging. Rate/mask changes in strict mode require a new stream and visible transition. Unknown trim, insufficient lookahead or incompatible device format means no gapless claim.

**Gate.** Fake sink requests variable odd frame counts, stalls and wraps; compare output bytes, pause/seek generation isolation, clock across an underrun and exact join length at a marked boundary. Test zero-length, truncated, VBR, no seek table and unequal-rate items.
