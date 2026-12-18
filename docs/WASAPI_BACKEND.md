# Windows output contract

## TF-09.1 exclusive probe

In Devices, press `P` to test 48 kHz stereo with 24 valid bits on the highlighted endpoint. For a file, run `termfi --probe-exclusive tests/fixtures/flac-stereo-24.bin` and repeat with `--output ID` from `--list-outputs`. The probe packs the first decoded block, initializes the client, reads its buffer size and releases it without starting playback. A busy endpoint can refuse this check.

Realtek High Definition Audio(SST) driver 6.0.9553.1 accepted 24-in-24 extensible PCM at 48 kHz stereo with 512 frames via default and pinned selection. Missing IDs and lossy MP3 were refused. Alignment retry and legacy fallback have synthetic coverage. Streaming and physical bit accuracy remain unverified.

Tested on x86_64-pc-windows-msvc with rustc 1.100.1 (20ddd0171), Windows SDK 10.0.26100.0 and windows 0.62.2 with added Win32_Media_Audio, Win32_Media_KernelStreaming, Win32_System_Com_StructuredStorage and Win32_System_Variant features.

## TF-05.4 recovery check

On 2026-12-18 the playing-only rerun passed on Speakers (AB13X USB Audio),
USB Audio Device driver 10.0.26100.10248. The silent 210-second mono S16
44.1 kHz fixture used shared stereo F32 at 48 kHz with a 480-frame period.
After rapid seeks from 1 s to 6 s, playback resumed and advanced to 7 s.
Physical disconnection produced DeviceLost at 13 s. Reconnecting restored
Playing at 14 s on the same pinned endpoint. Stop returned to Idle at 0 s.
The test verified the fixture bytes were unchanged. This closes the active
disconnect check left open by the earlier run.

On 2026-12-17 the pinned Speakers (AB13X USB Audio) endpoint used USB Audio Device driver 10.0.26100.10248. A generated silent 44.1 kHz mono S16 WAV in a temporary catalog opened at 48 kHz stereo F32 with a 480-frame period. Playback paused at 1 s. Three rapid seeks (+5, +5, −5 s) landed at 6 s. Unplugging entered DeviceLost at 6 s. Reconnecting the same device restored Paused at 6 s. Resume advanced to 7 s. The second disconnect window expired when the track ended, so unplug during active playback remains unverified. A separate uninterrupted rerun confirmed Stop returned to Idle at 0 s.

To repeat, set `TERMFI_TEST_OUTPUT` to the WASAPI ID from `termfi --list-outputs`. Set `TERMFI_TEST_UNPLUG` to `paused`, `playing` or `both`, or leave it unset for uninterrupted transport. Run `cargo test --locked --bin termfi native_transport_recovery -- --ignored --nocapture` and follow the prompts. This measures reported timing and device transitions only.

## TF-05.3 shared playback

CPAL queues the start command asynchronously. The worker waits for the presentation counter to advance through prefill silence before saving a selection. A stream fault or five seconds without progress aborts startup and preserves the previous pin.

The clock counts presented media in endpoint frames for draining. It converts the cumulative count to source frames using the source-to-endpoint rate ratio, rounds down once and adds the seek origin. The estimate excludes silence. Rounding the resampled length can shift the final estimate for short inputs.

Run `termfi --list-outputs` to find WASAPI IDs. The star marks the current default. Play one file with `termfi --play-shared "song.flac" --volume 25`. Volume is a linear percentage from 0 to 100 and defaults to 50 for each invocation. Use `--output "wasapi:..."` to pin a device or `--output default` to follow the Windows default on subsequent opens. The ID and name hint are saved in the data directory's `shared-output.txt` after the stream starts. Use `--portable` for a separate local selection. An unavailable pin fails explicitly.

The worker opens F32 at the device's default rate and channel count. It accepts mono or stereo with matching positions and duplicates mono for stereo. Unsupported layouts and failed F32 opens report errors. Rubato SincFixedIn buffers lookahead, so the producer pads the final block and limits output to the rounded rate ratio without discarding the first samples. The callback estimates presentation from CPAL timestamps. The CLI drains the final span before closing. Interactive controls and recovery are TF-05.4.

### Verification on Windows x64 MSVC

Rust 1.100.1 (20ddd0171), Cargo 1.100.1, Windows SDK 10.0.26100.0. CPAL 0.18.2 and Rubato 0.16.2 both disable default features. No ASIO or FFT resampler. RTRB 0.4.1 retains default/std.

Set TERMFI_TEST_OUTPUT to the speaker ID printed above. Run `cargo test --locked --test data_dir_cli native_shared_speakers -- --ignored --nocapture` with the intended speakers also selected as the Windows default. The portable test generates a one-second 440 Hz mono S16 WAV at 44.1 kHz and plays it at 10% digital gain via explicit ID, saved selection and default. Speakers (Realtek(R) Audio), Realtek High Definition Audio(SST) driver 6.0.9553.1, opened at 48 kHz stereo F32 with a 480-frame period. Each run reported 48,000 output frames and zero underruns. The fixture remained byte-identical.

Synthetic vectors compare pitch, frame count, gain and channel duplication at 44.1 ↔ 48 kHz and unity rate. The heap meter covers TermFi's presentation and fill helpers. No acoustic or loopback measurement, CPAL-internal heap guarantee, USB disconnect test or exclusive-mode claim.

## Shared MVP

Use CPAL's WASAPI host, enumerate render endpoints, persist the device ID with backend namespace and a display-name hint. A Default selection follows the current default render endpoint; a named USB DAC stays pinned. Choose the default output config as baseline; try supported channel/rate/type combinations only if stream creation succeeds. Convert source to endpoint format on the producer. Start with mono duplication or exact stereo; for multichannel accept a known mask and matching layout, otherwise give an explicit unsupported-layout error. Shared mode status shows source -> stream format and Shared. The Windows mixer, APOs and endpoint volume are beyond the player's exactness claim. CPAL's device error callback only sets an atomic fault flag.

## Native exclusive

1. Use windows-rs with COM initialized on the owner thread. Enumerate active eRender endpoints through IMMDeviceEnumerator. Marshal IDs and plain data across threads. IMMNotificationClient callback posts a coalescible dirty flag; re-enumerate on owner, unregister on shutdown. For shared MVP use periodic off-thread enumeration plus stream error notifications until native notifications land.
2. Activate IAudioClient for selected IMMDevice. Build WAVEFORMATEXTENSIBLE with PCM/float subformat, channels, mask, valid bits, storage bits, block alignment and average bytes/sec. In strict mode offer only lossless integer mappings (e.g. 24 valid in 24 or 32) with exact rate and channel order. IsFormatSupported(EXCLUSIVE, fmt, NULL) must return S_OK. Try legacy WAVEFORMATEX for equivalent mono/stereo PCM where drivers require it. GetMixFormat describes shared mode.
3. GetDevicePeriod, select conservative default period, call Initialize(EXCLUSIVE, EVENTCALLBACK, duration, periodicity, fmt, NULL) with equal nonzero durations. On AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED call GetBufferSize, release client, reactivate and retry once with aligned frames converted to 100 ns units. Query actual frame count. Reject impossible allocations.
4. Create auto-reset event, SetEventHandle, obtain IAudioRenderClient, prime one full endpoint buffer then Start. Dedicated render thread waits on shutdown and device-ready events; use bounded wait to detect a stalled driver. For each wake acquire exactly GetBufferSize frames, copy or zero-fill, ReleaseBuffer exactly once. Only required WASAPI calls and the event wait are allowed here. Register MMCSS Audio/Pro Audio on this thread where available, revert on exit. Counters and HRESULT are observed by control. Keep COM activation, release and render on an explicitly initialized owner or marshal interfaces correctly; simplest is one owner running a command/event wait loop with setup/teardown outside buffer service.
5. On invalidation stop, release outstanding buffers/interfaces and close handles in reverse ownership order. Stop retry loops on cancellation. Retry pinned device at 1, 2, 4 then every 10 seconds while disconnected, preserving cursor and prior pause intent. For a busy or unsupported endpoint offer Retry, Choose device or Switch to shared. Strict mode requires explicit user selection of a processed path. Persist default-follow vs pinned policy. On shared fallback update label before starting sound.

## Exactness and hardware evidence

Strict eligibility requires lossless integer decoding, source bit precision preserved end-to-end, channel mask/order and sample rate matched, unity volume/preamp, bypass of ReplayGain/EQ/resampling/mixing/dither, and exact signed packing. Perform integer shifts with explicit sign extension and zero padding, including 24-in-32 left alignment. Reject lossy data, unknown effective depth and float round-trips. Strict status reads “Exclusive · exact PCM path”; underruns flag interrupted transport. A software eligibility check cannot certify a driver or DAC. Changing a processing control prompts leave-strict confirmation.

Generate deterministic WAV/FLAC reference PCM with signed extremes and low-bit toggles at 16/44.1, 24/48 and the DAC's supported higher rates. Disable enhancements and spatial processing; record device/driver, firmware, channel mask, valid/container bits, physical volume settings and exclusive support. Feed a bit-transparent digital loopback (S/PDIF out to independently qualified digital capture at matching clock/rate) and compare aligned, unpacked integer samples per channel after trimming start/end silence. Require zero mismatches, no dropouts, original channel order and no drift. For USB DACs without digital output use a manufacturer-supported bit-test stream and documented indicator, within its supported formats; otherwise hardware remains unverified. A lock light, sample-rate display, shared-mode WASAPI loopback or analog capture cannot establish bit equality. Run a negative control with -1 dB gain and verify failure. Report verified results per physical route and format only.

[Microsoft exclusive-mode streams](https://learn.microsoft.com/en-us/windows/win32/coreaudio/exclusive-mode-streams) · [IAudioClient initialization and alignment](https://learn.microsoft.com/windows/win32/api/audioclient/nf-audioclient-iaudioclient-initialize) · [Device formats](https://learn.microsoft.com/en-us/windows/win32/coreaudio/device-formats)
