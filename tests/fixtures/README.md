# TF-03.2 metadata fixtures

These synthetic silence clips and invented tags are dedicated to the public domain under [CC0 1.0](https://creativecommons.org/publicdomain/zero/1.0/). No recordings were used. Each row covers both `<name>-bare.bin` and `<name>-tagged.bin`. Bare clips lack title, artist and album. Tagged clips have title **Orbit**, artist **Nova** and album **Sky**.

FFmpeg 7.1 essentials (Gyan Windows build) generated 150 ms of mono silence with `-f lavfi -i anullsrc=r=44100:cl=mono:d=0.15 -map_metadata -1 -flags:a +bitexact -fflags +bitexact`. Opus uses 48000 Hz. Tagged clips add `-metadata title=Orbit -metadata artist=Nova -metadata album=Sky`. WAV, FLAC and ALAC carry 16-bit samples. Leave lossy depth unknown.

| Name | Encoder and muxer options | Start skip / end discard | Decoded samples |
|---|---|---:|---:|
| mp3 | `-c:a libmp3lame -q:a 3 -f mp3` | 1105 / 344 | 6615 |
| flac | `-c:a flac -metadata_header_padding 0 -f flac` | 0 / 0 | 6615 |
| wav | `-c:a pcm_s16le -f wav` | 0 / 0 | 6615 |
| adts | `-c:a aac -f adts`, tagged adds `-write_id3v2 1` | 0 / 0 | 8192 |
| aac | `-c:a aac -f mp4` | 1024 / 0 | 7168 |
| alac | `-c:a alac -sample_fmt s16p -f mp4` | 0 / 0 | 6615 |
| vorbis | `-c:a libvorbis -f ogg` | 0 / 233 | 6487 |
| opus | `-c:a libopus -f ogg` | 312 / 168 | 7200 |

Trim counts come from FFprobe packet side data, with zero for absent values. SHA-256 covers raw mono PCM from `ffmpeg -v error -i <fixture> -f s16le -` after FFmpeg's default trimming. Decoder output lengths can differ from container duration. Tests use the checked-in bytes offline.

| Samples | PCM SHA-256 |
|---:|---|
| 6615 | `d394c8a3b9303e1abd8d977455a8bba9547bd2f853ec2e2b0c1f48088d0e0088` |
| 8192 | `4fe7b59af6de3b665b67788cc2f99892ab827efae3a467342b3bb4e3bc8e5bfe` |
| 7168 | `90b446c6472fde83a94e15bcef5e4b2ea20522db2c242448f6a825bb2a3f42b1` |
| 6487 | `6d5db939f2387e915302b8a3d10baf1c45d8739afd1a6246b8300b4aae2fefa3` |
| 7200 | `9202e68fbe5587e30738f2f118e87e10202a6eabd7297e1299978ed53c3a8f46` |
