# PCM processing

Construct a plan on format or preset change; swap at a decode-block boundary. The strict path carries decoded integers directly into validated sample packing. The processed path converts signed PCM to normalized f32 (scale by 2^(bits-1)); sanitize nonfinite floats to zero and count them. Process 512-frame blocks with a short final block. Separate analysis from the mandatory playback path.

```text
decoded PCM -> channel layout -> ReplayGain + preamp -> 10 biquads/channel
            -> Rubato if rates differ -> digital volume -> peak/clip tap
            -> saturating endpoint conversion -> ring
                                      tap -> RMS/FFT -> UI
```

- **ReplayGain.** Off, Track or Album. Parse signed dB tags and optional positive linear peaks on import. Album mode uses album gain/peak as a pair, falling back to track pair, then unity. Ignore malformed or nonfinite tags. Gain multiplier is 10^((gain_db+preamp_db)/20). With peak protection cap gain at 1/peak where valid. EQ can still clip. Preamp range -24..+12 dB. Volume 0..100 maps to (v/100)^2, with exact mute and unity endpoints. Ramp live gain changes across 10 ms. Apply the next track's gain at its boundary.
- **Equalizer.** Ten cascaded peaking biquads, default centers 31, 62, 125, 250, 500, 1000, 2000, 4000, 8000, 16000 Hz; independently adjustable frequency, Q 0.1..10 and gain -12..+12 dB. Clamp edited frequency to 20 Hz..0.45*rate, bypass out-of-band stored bands on a lower-rate device. With w=2πf/fs, A=10^(dB/40), a=sin(w)/(2Q), use b=[1+aA,-2cos(w),1-aA], denominator=[1+a/A,-2cos(w),1-a/A]. Normalize by denominator[0], use transposed direct form II with independent f64 state per channel. Unity bands bypass. Crossfade old/new filter chains over 10 ms for edits. Reinitialize on seek or discontinuity.
- **Resampling.** Use a fixed ratio sinc resampler configured once per constant-rate segment. Preallocate planar input/output and scratch, query its required input size and output delay, accumulate partial input and trim priming/tail against expected output-frame length using cumulative rational counts. Preserve filter state across qualified same-format joins. Report source and output rates to UI.
- **Conversion.** Clamp at representable endpoints, round once to nearest integer with documented tie rule (ties to even), pack per negotiated format. Count out-of-range values before clipping and flag overs on float output too. Processed integer conversion uses no dither in the first release. Stereo meter reports L/R separately; mono mirrors only in display. Absolute peak and sqrt(mean(x²)) over 50 ms, convert to dBFS with floor -96 dB. Hold clip indicator for 1 s.
- **Spectrum.** Copy a lossy stereo downmix tap on the worker only while visible. Analysis worker applies a 2048-point Hann window and 50% overlap, RustFFT with preplanned scratch, scale magnitude by coherent window gain and aggregate logarithmic bins from 20 Hz to Nyquist. Publish at most 20 frames/s. Drop a whole analysis block on congestion. Disable analysis in strict mode.

**Gate.** Unity bypass matches integer vectors; impulse and swept-sine tests check finite output, center gain ±0.2 dB and L/R isolation. A 1 kHz sine has RMS 3.01 dB below peak and dominant FFT bin within one bin. Test 44.1->48 kHz duration within one frame after delay compensation, near-Nyquist rejection, peak clamp, missing tags, preset switch and clipping on boosted EQ. [Audio EQ Cookbook](https://www.w3.org/TR/audio-eq-cookbook/) · [RustFFT scratch interface](https://docs.rs/rustfft/latest/rustfft/trait.Fft.html)
