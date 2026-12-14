# Dependency qualification

These are API baselines for a native x86_64-pc-windows-msvc build. Documentation establishes available interfaces. A single resolved lockfile, target build and hardware smoke tests are separate gates. The starter has an empty dependency section. Keep Rust 2024 and record stable rustc -Vv, Cargo, MSVC tools and Windows SDK when resolving. Build-time package retrieval is permissible on the build machine; the release executable has no runtime network dependency.

| Component / candidate | Selection and compatibility check | Upstream evidence |
|---|---|---|
| Ratatui 0.30.2 / Crossterm 0.29 | Select Ratatui's crossterm_0_29 backend, keep Crossterm Windows/events support. One input reader uses synchronous poll/read. Test raw mode, mouse and restoration in Terminal. | [Backend features](https://docs.rs/crate/ratatui/0.30.2/features), [events](https://docs.rs/crossterm/0.29.0/crossterm/event/) |
| Symphonia 0.6.1 | Enable mp3, flac, wav, pcm, aac, isomp4, alac, ogg, vorbis, all-meta. Probe actual files. AAC-LC is the advertised AAC profile. The codec list has no Opus decoder. Ogg demux alone cannot play Opus. | [Codec/container and gapless matrix](https://docs.rs/symphonia/0.6.1/src/symphonia/lib.rs.html), [flags](https://docs.rs/crate/symphonia/0.6.1/features), [ADTS reader](https://docs.rs/symphonia-codec-aac/latest/symphonia_codec_aac/struct.AdtsReader.html) |
| CPAL 0.18.2 | Native Windows WASAPI shared host, endpoint IDs and typed sample dispatch; keep ASIO disabled. Probe default config and actually build/start a stream. A successful shared open may involve system conversion. | [Windows API example](https://docs.rs/cpal/0.18.2/x86_64-pc-windows-msvc/cpal/), [changes](https://docs.rs/crate/cpal/0.18.2/source/CHANGELOG.md) |
| windows-rs | Select windows bindings for COM, Foundation, Media Audio, KernelStreaming, Multimedia, Threading, Storage FileSystem, Security Cryptography and Shell known folders. Add Media/Win32 interop for SMTC in Phase 11. Keep COM types private to the native backend; resolve exact features against the chosen release. | [Generated bindings](https://microsoft.github.io/windows-docs-rs/), [Windows SDK format contract](https://learn.microsoft.com/en-us/windows/win32/coreaudio/device-formats) |
| rusqlite 0.43 / SQLite FTS5 | Enable bundled and backup. Build bundled C with MSVC. Check sqlite_version, compile_options, actually create both tokenizers and run migration/search tests. No system sqlite.dll or loadable extension lookup. | [rusqlite features](https://docs.rs/crate/rusqlite/0.43.0/features), [bundled build](https://docs.rs/crate/libsqlite3-sys/latest/source/build.rs), [SQLite tokenizers](https://sqlite.org/fts5.html#tokenizers) |
| Lofty 0.26 | Metadata, primary tags, pictures and per-format properties. Exercise MP3/ID3, FLAC/Vorbis comments, MP4 atoms, WAV and Ogg tags separately. Unknown fields stay NULL. Its format support does not add playback codecs. | [Supported formats](https://docs.rs/lofty/0.26.0/lofty/) |
| WalkDir 2.5 / Notify 9 | Bounded recursive iteration with follow_links(false) plus Windows reparse checks; recommended native watcher. Reconcile after overflow. | [WalkDir](https://docs.rs/walkdir/2.5.0/walkdir/struct.WalkDir.html), [Notify limitations](https://docs.rs/notify/9.0.0/notify/) |
| Rayon 1.12 | Private ThreadPoolBuilder with explicit thread count; avoid global pool competing with audio. | [Rayon](https://docs.rs/rayon/1.12.0/rayon/) |
| nucleo-matcher 0.3.1 | Matcher with reused scratch for bounded candidate reranking. Own substring recall in SQLite. | [Matcher](https://docs.rs/nucleo-matcher/0.3.1/nucleo_matcher/) |
| RustFFT 6.4.1 | Plan forward FFT once, query scratch size, process_with_scratch, normalize magnitude in analyzer. | [FFT trait](https://docs.rs/rustfft/6.4.1/rustfft/trait.Fft.html) |
| Rubato 0.16.2 | Deliberately target documented planar API, SincFixedIn and process_into_buffer. Verify output_delay and actual emitted frame counts including EOF. Later major lines require a separate adapter review. | [Resampler interface](https://docs.rs/rubato/0.16.2/rubato/trait.Resampler.html) |
| RTRB 0.4.1 | Fixed-capacity single producer/consumer and slice chunks. Confirm wrap and full/empty behavior with frame-aligned transactions. | [RTRB](https://docs.rs/rtrb/0.4.1/rtrb/) |
| Serde 1 / TOML 1 | Enable serde derive and TOML serialization/parsing/display support. Round-trip defaults, old configs and non-ASCII strings. | [Derives](https://serde.rs/derive.html), [TOML](https://docs.rs/toml/latest/toml/) |
| Tracing 0.1 | Structured diagnostic events on control threads. Use tracing-subscriber fmt with a capped file writer. | [Tracing](https://docs.rs/tracing/latest/tracing/), [subscriber](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/fmt/) |
| Unicode helpers | unicode-normalization for NFC, unicode-segmentation for graphemes, unicode-width for cells. Align versions with UI dependencies where compatible. | [Normalization](https://docs.rs/unicode-normalization/latest/unicode_normalization/), [segmentation](https://docs.rs/unicode-segmentation/latest/unicode_segmentation/), [width](https://docs.rs/unicode-width/latest/unicode_width/) |

## Release evidence

### Native baseline checked on 2026-12-09

A disposable Rust 2024 binary resolved and built all direct dependencies together on x86_64-pc-windows-msvc with rustc 1.100.1 (20ddd0171) and Cargo 1.100.1. The locked debug binary ran offline after package fetch. The initial graph included windows 0.101.0 alongside CPAL's 0.62.2. Selecting windows **0.62.2** directly reduced the resolution from 246 packages to 233. Use that unified version for the baseline. Resolve a product lockfile when the first implementation dependencies land.

Direct versions in the successful graph:

```text
cpal 0.18.2                 crossterm 0.29.0           lofty 0.26.0
notify 9.0.0                nucleo-matcher 0.3.1       ratatui 0.30.2
rayon 1.12.0                rtrb 0.4.1                 rubato 0.16.2
rusqlite 0.43.0             rustfft 6.4.1              serde 1.0.229
symphonia 0.6.1             toml 1.2.3+spec-1.1.0      tracing 0.1.44
tracing-subscriber 0.3.23   unicode-normalization 0.1.26
unicode-segmentation 1.13.3 unicode-width 0.2.3        walkdir 2.5.1
windows 0.62.2
```

Ratatui and Symphonia used default-features=false with the explicit flags in the table. Serde added derive and rusqlite added bundled,backup. The windows probe enabled Win32_Foundation, Win32_System_Com, Win32_Media_Audio, Win32_Media_KernelStreaming, Win32_Media_Multimedia, Win32_System_Threading, Win32_Storage_FileSystem, Win32_Security_Cryptography, Win32_UI_Shell, Media and Win32_System_WinRT. Other direct crates retained defaults. Reproduce in a disposable project with cargo generate-lockfile, cargo fetch --locked and cargo run --offline --locked. Add finer-grained COM interop or window-message features when their Phase 9/11 calls land.

The probe executed the [initial migration](DATABASE.md) against bundled SQLite 3.54.1, matched กลาง within เพลงกลางคืน through the external-content trigram index and round-tripped a byte through RTRB. Symphonia's registry supplied decoders for MP3, AAC, ALAC, FLAC, Vorbis and signed 16-bit LE PCM, and returned no decoder for Opus. Package source confirmed CPAL initializes Windows output with AUDCLNT_SHAREMODE_SHARED and AUTOCONVERTPCM. These checks cover the dependency graph, schema and registry. Codec files, device negotiation, strict output and timing have separate integration tests.

### TF-00.1 MSVC stack qualification (2026-12-09)

- **Toolchain & SDK:**
  - `rustc 1.100.1 (20ddd0171 2026-11-25)` (`x86_64-pc-windows-msvc`, LLVM 23.1.5)
  - `cargo 1.100.1 (3acc79c0c 2026-11-05)`
  - MSVC `cl.exe` `19.51.36260` for x64 (VS 18 BuildTools, toolset `14.51.36231`)
  - Windows SDK `10.0.26100.0` (`C:\Program Files (x86)\Windows Kits\10\`)
  - Host OS: Windows 11 (`10.0.26300` x64)
- **Dependency graph audit (`--target x86_64-pc-windows-msvc`):**
  - Total locked packages: 233 (169 active on `x86_64-pc-windows-msvc`).
  - Duplicate versions (`cargo tree -d --target x86_64-pc-windows-msvc`): zero duplicates for `windows` (unified on `0.62.2` with `cpal 0.18.2`) and `crossterm` (unified on `0.29.0` with `ratatui 0.30.2` feature `crossterm_0_29`). Only build-time proc-macro dependency `syn` appears twice (`2.0.119` and `3.0.10`).
  - Highest MSRV across target packages (`cargo metadata`): Rust `1.91` (`notify 9.0.0`, `notify-types 2.3.1`), followed by `1.89` (`rusqlite 0.43.0`, `lofty 0.26.0`, `ogg_pager 0.8.0`).
  - License inventory (169 target packages): 155 permissive (`MIT`, `Apache-2.0`, `Unlicense`, `Zlib`, `BSL-1.0`, `0BSD`, `CC0-1.0`, `Unicode-3.0`) and 14 `MPL-2.0` (`symphonia*` and `nucleo-matcher`; retain source-notice obligations for Phase 12 packaging).
- **Offline runtime probe results (`cargo test --offline --locked`, 6/6 passed):**
  - `rusqlite 0.43.0` (`bundled,backup`): SQLite `3.54.1` with `ENABLE_FTS5`; executed full `0001` migration from [DATABASE](DATABASE.md); verified `unicode61 remove_diacritics 0` token match, Thai trigram match (`กลาง` inside `เพลงกลางคืน`), online `Backup::run_to_completion`, and FK rejection of orphan `favorites` insert.
  - `symphonia 0.6.1`: uses 0.6 `AudioCodecId` (`symphonia::core::codecs::audio::well_known::CODEC_ID_*`) and `CodecRegistry::get_audio_decoder`; confirmed registered decoders for `MP3`, `FLAC`, `AAC`, `ALAC`, `VORBIS`, `PCM_S16LE`, `PCM_S24LE`, `PCM_S32LE`, `PCM_F32LE`, and confirmed `CODEC_ID_OPUS` returns `None` (unsupported).
  - `rtrb 0.4.1`: verified `write_chunk`/`read_chunk`, wrap-around, full-ring rejection, and empty state.
  - `cpal 0.18.2`: enumerated `Wasapi` host (`output_devices=3`, default `Headphones (EDIFIER W830NB)`).
  - `windows 0.62.2`: verified `WAVEFORMATEX` (18 B), `WAVEFORMATEXTENSIBLE` (40 B), `AUDCLNT_SHAREMODE_EXCLUSIVE`, `IMMDeviceEnumerator`, CNG SHA-256 `BCryptOpenAlgorithmProvider`/`BCryptCloseAlgorithmProvider`, `SHGetKnownFolderPath(FOLDERID_LocalAppData)`, and `CoInitializeEx`/`CoUninitialize`.
  - Auxiliary interfaces (`ratatui 0.30.2`, `crossterm 0.29.0`, `lofty 0.26.0`, `walkdir 2.5.1`, `notify 9.0.0`, `rayon 1.12.0`, `nucleo-matcher 0.3.1`, `rustfft 6.4.1`, `rubato 0.16.2`, `serde 1.0.229`, `toml 1.2.3`, `tracing 0.1.44`, `tracing-subscriber 0.3.23`, `unicode-normalization 0.1.26`, `unicode-segmentation 1.13.3`, `unicode-width 0.2.3`) compiled and passed basic smoke assertions.
- **Product manifest status:** `Cargo.toml` remains dependency-free until each consumer task lands; `Cargo.lock` is generated and locked for the product binary.

### Implementation and release gates

Phase 0 resolves candidates in a disposable target probe, records cargo tree -e features --target x86_64-pc-windows-msvc, duplicate versions (especially Crossterm and windows bindings), license inventory and compiler minimums from cargo metadata. Build and test a locked graph on native stable. Keep only current phase dependencies in the product manifest. Detect source-incompatible feature changes by compiling calls for ring chunks, DB backup/FTS5, decoder registry, CPAL enumeration and native format support before accepting the baseline. If two windows versions resolve, pass endpoint IDs across that boundary, never a COM wrapper from another crate version.

Qualify each codec with tagged, untagged and damaged fixtures; record container, profile, seek behavior, bit representation and gapless result. For example MP4/ALAC lossless decode can work while the demuxer's gapless handling remains unqualified. An Opus extension requires an explicit decoder decision covering pre-skip, final granule trim, channel mapping, portable linking and licensing. Leave playback disabled until that passes. Release audit includes transitive native binaries, CRT availability, MPL obligations for Symphonia and relevant codec licensing review. Perform clean Windows VM inspection of imported DLLs and run disconnected.
