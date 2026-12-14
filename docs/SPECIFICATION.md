# Product contract

## Release boundaries

The usable MVP is the Phase 7 gate. On first launch Library offers Add root. On subsequent launch it opens cached navigation immediately and restores the queue paused. Enter drills from artist to album to tracks; Enter on a playable track starts playback. The status bar remains usable during scans, searches and device changes. The binary performs no telemetry, account lookup, remote artwork fetch or network update.

| Capability | MVP acceptance | Advanced gate |
|---|---|---|
| Library | Multiple non-overlapping local/removable roots, background import, change detection, progress/cancel, safe rebuild, duplicate grouping, offline/missing rows retained | 100k release stress qualification |
| Tags | Preserve original Unicode, multiple credited artists, album artist, album, title, genre, year, disc/track, properties, embedded cover cache; unknown values visible | Cache pressure and corrupt corpus qualification |
| Codecs | Probe bytes for MP3, FLAC, PCM WAV, AAC-LC ADTS/MP4, ALAC MP4, Vorbis Ogg. Index recognizable Opus with an unsupported-playback reason | Enable Opus playback only after decoder qualification |
| Listening | Shared output, device choice, volume, transport, queue edits, favorites, playlists, history, repeat, random/smart shuffle, resume paused | Fixture-qualified gapless, ReplayGain, exclusive output, meters, EQ and spectrum |
| Interface | Library, all tracks, artists, albums, genres, folders, search, now playing, queue, playlists, favorites, recent, devices, settings, help | Equalizer and spectrum become interactive in Phase 10 |
| Integration | Windows Terminal, keyboard and optional mouse, local and portable data | Windows media controls, clean-machine distribution |

Rate, bit depth and bitrate may be unknown. Preserve codec/container distinctions, e.g. M4A can contain AAC or ALAC. Never infer bit depth from decoded lossy PCM. Distinguish measured average and reported nominal bitrate. File copy duplicates keep independent identities. Removing a root detaches it and keeps references. Reattach by confirming the matching directory and volume.

## Engineering targets

Measure release x64 on the stated 8 GB Windows 11 laptop. Record the actual processor string, storage, terminal and DAC driver. Target under 50 MB working set during steady shared playback, under 500 ms start to interactive cached library, under 100 ms typical indexed search and keyboard response during scans, and zero underruns under ordinary local load. Record tails and cold-cache behavior separately. Specifications for those measurements are in [TESTING](TESTING.md).

Windows scheduling, driver behavior, storage stalls, malformed media and terminal font shaping can exceed these budgets. Strict exclusive playback is limited to supported lossless integer source/endpoint pairs. Standard Windows audio is soft real-time. Library and UI work have bounded memory and no lock on the render path.
