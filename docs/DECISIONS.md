# Architecture decision record

## TF-03.3 compressed pictures

An ID3v2.3 APIC frame with the compression flag can pass a small input budget and expand beyond 4 MiB. In Lofty 0.26.0 the default zlib reader feeds the picture parser's read_to_end without an output limit. Disable default features instead of trusting the frame's declared uncompressed length. The separate metadata pass skips APIC. Compressed ID3 frames can lose tags or artwork until a bounded decoder is available. Ordinary JPEG and PNG image compression is unaffected.

## TF-03.2 probe limits

The synthetic `alac-bare.bin` from FFmpeg 7.1 returned no depth through Lofty 0.26.0 generic properties or Symphonia 0.6.1 bits_per_sample. Use the existing symphonia-common 0.6.1 MagicCookie reader for ALAC configuration. Unknown depth stays NULL.

Symphonia 0.6.1 MP4 ilst data reads do not enforce MetadataOptions limits. Bound actual probe reads across seeks separately, disable Lofty artwork parsing up front and cap queued text. A stream beyond the probe budget can remain unqualified. This is a read budget, not a process memory guarantee.

## TF-05.1 producer decode

Symphonia 0.6.1 decoded the checked-in FFmpeg 7.1 AAC-in-MP4 silence fixtures to 8,192 frames and the Ogg Vorbis fixtures to 6,615. FFmpeg's corresponding trimmed references contain 7,168 and 6,487 frames. Record the actual decoder output and avoid applying a second trim to decoder-managed formats. TF-08.1 must verify container edit lists, delay and final padding against a marked signal before qualifying those joins. An alternative is to apply missing trim in TermFi once reliable packet or container evidence identifies it.

Symphonia's MP4 default selection returned track 1 for the dual-AAC fixture even though FFprobe reported the second stream as the default. Use the reader's default as a fallback and allow an explicit track ID in the diagnostic. Track 1 and track 2 decode independently. Compressed seeks replay from the start until fast seeking and codec preroll can be verified with non-silent vectors.

## Baseline

These decisions apply to the first implementation baseline. Change a decision by recording the failing case, alternatives, affected task IDs, data migration and new acceptance evidence.

| ID | Choice | Reason and cost | Revisit trigger |
|---|---|---|---|
| A01 | One Rust 2024 executable with synchronous owner threads | Matches blocking filesystem, SQLite and device APIs. Bounded channels expose overload. Explicit shutdown and fairness require tests. | A subsystem requires an async-only API with measured benefit. |
| A02 | Single SQLite WAL writer with interactive priority | Atomic metadata, history and queue updates; readers can render committed snapshots. Slow readers grow the WAL and long writes delay edits. | Measured contention after bounding transactions. |
| A03 | File-lineage track ID, retained missing rows | Renaming changes location while playlist entries and history keep IDs. Byte-identical copies remain independently addressable. Ambiguous moves need confirmation. | A cross-device identity scheme can demonstrate lower false merges. |
| A04 | Full-byte SHA-256 plus size for byte duplicates | Exact copied files can be reconciled; changing tags changes the digest. Background hashing costs I/O and is throttled. | Users need acoustic duplicate detection. |
| A05 | NFC/lowercase keys, separate word and trigram indexes | Thai contains works without a dictionary. Two FTS indexes cost disk space, and very short searches need a cancellable scan. | Measured disk use or short-query latency justifies a specialized index. |
| A06 | Keyset pages and bounded fuzzy candidate scoring | Keeps memory independent of catalog size in ordinary navigation. Approximate ranking may miss candidates; explicit deep search trades time for recall. | Candidate quality fails a representative query corpus. |
| A07 | CPAL shared first, native event-driven exclusive second | Shared supports mainstream devices. Native WASAPI exposes exact negotiation, format details and failure policy. Two backend lifecycles need device tests. | A backend can meet both contracts with equivalent evidence. |
| A08 | Separate exact integer path and processed float path | Avoids precision loss for 32-bit integer PCM and false bit-perfect claims. Integer packing and supported channel masks require dedicated fixtures. | A source format has demonstrably reversible packing and independent verification. |
| A09 | Per-format gapless qualification, Opus metadata only initially | Decoder and demuxer must agree on trim. Unsupported profiles remain browseable. A universal gapless promise would exceed verified capability. | Reproducible fixture/reference pair or qualified Opus extension. |
| A10 | Lossy visualization tap outside output callback | Bounded resource use under UI stalls and unchanged transport timing. Spectrum can skip updates. | Analysis demonstrably affects producer deadlines. |
| A11 | Seeded shuffle cycles with soft recent/credit penalties | A finite cycle guarantees eventual selection even for a one-artist queue. A small lookahead gives approximate spacing. | Corpus shows avoidable repetition or unacceptable writer latency. |
| A12 | SQLite session plus validated TOML preferences | Ordered entries and position commit together; settings stay editable. Separate durability domains mean preferences may lag a queue commit. | A future operation needs atomic changes across both domains. |
| A13 | Portable data beside executable only on explicit request | Predictable default on Windows and trivial USB copy after clean exit. A read-only executable directory cannot host portable state. WAL needs local filesystem semantics. | Network-hosted or multi-user catalogs become a requirement. |
| A14 | Optional desktop SMTC through owned window | Windows Terminal can host multiple processes and its visible HWND belongs to the host. The player owns a hidden desktop window and checks activation on a native build. | GetForWindow fails on supported installations; evaluate a desktop MediaPlayer session with its own lifecycle before promising media keys. |
| A15 | Budgets qualified on measured hardware | 50 MB resident and 500 ms startup depend on allocator, terminal, antivirus, storage and page cache. Measure first populated frame. Scanner and FFT peaks have separate reports. | Measurements miss targets or tested CPU/driver differs materially. |

The requested CPU designation is a test-rig description supplied by the project. Capture the actual Windows processor identifier before publishing results. USB driver buffering and Windows scheduling prevent a universal zero-interruption guarantee. A connected DAC that only reports sample rate leaves end-to-end bit accuracy unknown. A disconnected source and a live copy cannot establish a move without additional evidence.

The native dependency probe selected windows 0.62.2 to unify with CPAL's bindings. This removed 13 packages from the resolved graph and passed the same offline smoke test. Upgrade the two together after rechecking the native API surfaces. [Baseline and evidence](DEPENDENCIES.md)

[Symphonia capabilities](https://docs.rs/symphonia/0.6.1/src/symphonia/lib.rs.html) · [Desktop media controls interop](https://learn.microsoft.com/en-us/windows/win32/api/systemmediatransportcontrolsinterop/nf-systemmediatransportcontrolsinterop-isystemmediatransportcontrolsinterop-getforwindow) · [SQLite WAL concurrency](https://sqlite.org/wal.html)
