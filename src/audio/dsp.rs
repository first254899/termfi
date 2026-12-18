use super::format::Format;
use rubato::{
    Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};
use std::io;
use symphonia::core::audio::{Channels, Position, sample::SampleFormat};

const CHUNK: usize = 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ReplayGain {
    #[default]
    Off,
    Track,
    Album,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct ReplayTags {
    pub track: Option<f64>,
    pub track_peak: Option<f64>,
    pub album: Option<f64>,
    pub album_peak: Option<f64>,
}

impl ReplayTags {
    pub(crate) fn multiplier(self, mode: ReplayGain, preamp: f64) -> f32 {
        let pair = |gain: Option<f64>, peak| gain.filter(|db| db.is_finite()).map(|db| (db, peak));
        let track = pair(self.track, self.track_peak);
        let selected = match mode {
            ReplayGain::Off => None,
            ReplayGain::Track => track,
            ReplayGain::Album => pair(self.album, self.album_peak).or(track),
        };
        let Some((db, peak)) = selected else {
            return 1.0;
        };
        let mut gain = 10f64.powf((db + preamp) / 20.);
        if let Some(p) = peak.filter(|p| p.is_finite() && *p > 0.) {
            gain = gain.min(p.recip());
        }
        let gain = gain as f32;
        if gain.is_finite() && gain > 0. {
            gain
        } else {
            1.
        }
    }
}

struct Ramp {
    value: f32,
    target: f32,
    left: u32,
}

impl Ramp {
    fn new(value: f32) -> Self {
        Self {
            value,
            target: value,
            left: 0,
        }
    }
    fn set(&mut self, target: f32, rate: u32) {
        if target != self.target {
            self.target = target;
            self.left = rate.div_ceil(100);
        }
    }
    fn step(&mut self) -> f32 {
        if self.left != 0 {
            self.value += (self.target - self.value) / self.left as f32;
            self.left -= 1;
        }
        self.value
    }
}

fn volume_gain(volume: u8) -> f32 {
    (f32::from(volume.min(100)) / 100.).powi(2)
}

pub(super) struct Dsp {
    input: Vec<Vec<f32>>,
    output: Vec<Vec<f32>>,
    resampler: Option<SincFixedIn<f32>>,
    source: u32,
    rate: u32,
    volume: Ramp,
    replay: Ramp,
    frames: u64,
    pub emitted: u64,
    bytes: Vec<u8>,
}

fn sample(kind: SampleFormat, b: &[u8]) -> f32 {
    use SampleFormat::*;
    let value = match kind {
        S8 => b[0] as i8 as f32 / 128.,
        U8 => (b[0] as f32 - 128.) / 128.,
        S16 => i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.,
        U16 => (u16::from_le_bytes([b[0], b[1]]) as f32 - 32768.) / 32768.,
        S24 | U24 => {
            i32::from_le_bytes([
                0,
                b[0],
                b[1],
                b[2] ^ if matches!(kind, U24) { 128 } else { 0 },
            ]) as f32
                / 2147483648.
        }
        S32 | U32 => {
            i32::from_le_bytes([
                b[0],
                b[1],
                b[2],
                b[3] ^ if matches!(kind, U32) { 128 } else { 0 },
            ]) as f32
                / 2147483648.
        }
        F32 => f32::from_le_bytes(b.try_into().unwrap()),
        F64 => f64::from_le_bytes(b.try_into().unwrap()) as f32,
    };
    if value.is_finite() { value } else { 0. }
}

impl Dsp {
    pub(super) fn set_volume(&mut self, volume: u8) {
        self.volume.set(volume_gain(volume), self.rate);
    }
    pub(super) fn set_replay(&mut self, gain: f32, boundary: bool) {
        if boundary {
            self.replay = Ramp::new(gain);
        } else {
            self.replay.set(gain, self.source);
        }
    }
    pub fn new(format: &Format, rate: u32, channels: usize, volume: u8) -> io::Result<Self> {
        let source = format.rate;
        let count = format.channels.count();
        if !(1..=2).contains(&channels)
            || !(1..=channels).contains(&count)
            || !matches!(&format.channels, Channels::Positioned(p)
                if Some(*p) == Position::from_wave_channel_count(count as u32)
                    || (count == 1 && *p == Position::FRONT_CENTER))
        {
            return Err(io::Error::other(
                "Unsupported layout: need mono or matching stereo",
            ));
        }
        if !(8000..=384000).contains(&source) || !(8000..=384000).contains(&rate) || volume > 100 {
            return Err(io::Error::other("Unsupported rate or volume"));
        }
        let mut output = Vec::new();
        let resampler = if source != rate {
            let params = SincInterpolationParameters {
                sinc_len: 256,
                f_cutoff: 0.95,
                interpolation: SincInterpolationType::Cubic,
                oversampling_factor: 128,
                window: WindowFunction::BlackmanHarris2,
            };
            let r = SincFixedIn::new(rate as f64 / source as f64, 1., params, CHUNK, channels)
                .map_err(io::Error::other)?;
            output = r.output_buffer_allocate(true);
            // SincFixedIn withholds its delay from the first block. Drain it at EOF.
            Some(r)
        } else {
            None
        };
        Ok(Self {
            input: vec![Vec::with_capacity(CHUNK); channels],
            output,
            resampler,
            source,
            rate,
            volume: Ramp::new(volume_gain(volume)),
            replay: Ramp::new(1.),
            frames: 0,
            emitted: 0,
            bytes: Vec::new(),
        })
    }

    fn target(&self) -> u64 {
        ((self.frames as u128 * self.rate as u128 + self.source as u128 / 2) / self.source as u128)
            as u64
    }

    fn flush(&mut self, send: &mut impl FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
        let remaining = self.target() - self.emitted;
        let (planes, n) = if let Some(r) = &mut self.resampler {
            for plane in &mut self.input {
                plane.resize(CHUNK, 0.);
            }
            let (_, n) = r
                .process_into_buffer(&self.input, &mut self.output, None)
                .map_err(io::Error::other)?;
            (&self.output, n)
        } else {
            (&self.input, self.input[0].len())
        };
        let take = n.min(remaining as usize);
        self.bytes.clear();
        for i in 0..take {
            let volume = self.volume.step();
            for plane in planes {
                let value = plane[i] * volume;
                let value = if value.is_finite() {
                    value.clamp(-1., 1.)
                } else {
                    0.
                };
                self.bytes.extend_from_slice(&value.to_le_bytes());
            }
        }
        for plane in &mut self.input {
            plane.clear()
        }
        if take > 0 {
            send(&self.bytes)?;
        }
        self.emitted += take as u64;
        Ok(())
    }

    pub fn push(
        &mut self,
        format: &Format,
        pcm: &[u8],
        mut send: impl FnMut(&[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        let count = format.channels.count();
        let size = format.sample_width();
        let width = size * count;
        if !pcm.len().is_multiple_of(width) {
            return Err(io::Error::other("Unaligned PCM"));
        }
        for frame in pcm.chunks_exact(width) {
            let gain = self.replay.step();
            for (ch, plane) in self.input.iter_mut().enumerate() {
                let offset = (ch % count) * size;
                let value = sample(format.storage, &frame[offset..offset + size]) * gain;
                plane.push(if value.is_finite() { value } else { 0. });
            }
            self.frames += 1;
            if self.input[0].len() == CHUNK {
                self.flush(&mut send)?
            }
        }
        Ok(())
    }

    pub fn finish(&mut self, mut send: impl FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
        while self.emitted < self.target() {
            let before = self.emitted;
            self.flush(&mut send)?;
            if before == self.emitted {
                return Err(io::Error::other("Resampler stalled"));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mono(rate: u32) -> Format {
        Format {
            rate,
            channels: Channels::Positioned(Position::FRONT_CENTER),
            storage: SampleFormat::S16,
            valid_bits: Some(16),
        }
    }

    #[test]
    fn replay_pairs_fallback_cap_and_invalid_values() {
        use ReplayGain::*;
        let tags = ReplayTags {
            track: Some(6.),
            track_peak: Some(0.8),
            album: Some(-6.),
            album_peak: Some(0.4),
        };
        assert_eq!(tags.multiplier(Off, 12.), 1.);
        assert_eq!(tags.multiplier(Track, 0.), 1.25);
        assert_eq!(tags.multiplier(Album, 6.), 1.);
        assert_eq!(ReplayTags::default().multiplier(Album, 12.), 1.);
        assert_eq!(
            ReplayTags {
                album: Some(f64::NAN),
                ..tags
            }
            .multiplier(Album, 0.),
            1.25
        );
        assert_eq!(
            ReplayTags {
                track: Some(f64::INFINITY),
                ..tags
            }
            .multiplier(Track, 0.),
            1.
        );
        for peak in [
            None,
            Some(-0.1),
            Some(0.),
            Some(f64::NAN),
            Some(f64::INFINITY),
        ] {
            let album = ReplayTags {
                album: Some(6.),
                album_peak: peak,
                ..tags
            };
            assert!((album.multiplier(Album, 0.) - 1.9952623).abs() < 1e-5);
        }
    }

    #[test]
    fn replay_sine_amplitude_and_live_ramp() {
        let format = mono(48000);
        let pcm: Vec<_> = (0..4800)
            .flat_map(|i| {
                let tone = (std::f32::consts::TAU * i as f32 / 48.).sin();
                ((tone * 8192.) as i16).to_le_bytes()
            })
            .collect();
        for (gain, preamp, peak, expected) in [
            (-9., 2., None, -7.),
            (3., 3., Some(0.25), 6.),
            (6., 6., Some(0.5), 20. * 2f32.log10()),
        ] {
            let tags = ReplayTags {
                track: Some(gain),
                track_peak: peak,
                ..Default::default()
            };
            let mut dsp = Dsp::new(&format, 48000, 1, 100).unwrap();
            dsp.set_replay(tags.multiplier(ReplayGain::Track, preamp), true);
            let mut samples = vec![];
            let mut send = |b: &[u8]| {
                samples.extend(b.as_chunks::<4>().0.iter().map(|v| f32::from_le_bytes(*v)));
                Ok(())
            };
            dsp.push(&format, &pcm, &mut send).unwrap();
            dsp.finish(send).unwrap();
            assert_eq!(samples.len(), 4800);
            let rms = (samples.iter().map(|v| v * v).sum::<f32>() / 4800.).sqrt();
            let measured = 20. * (rms * std::f32::consts::SQRT_2 / 0.25).log10();
            eprintln!("requested {expected:.3} dB, measured {measured:.3} dB");
            assert!((measured - expected).abs() < 0.1);
        }
        let mut ramp = Ramp::new(1.);
        for i in 1..=480 {
            ramp.set(0., 48000);
            assert!((ramp.step() - (1. - i as f32 / 480.)).abs() < 1e-5);
        }
        assert_eq!(ramp.step(), 0.);
        assert_eq!([0, 50, 100].map(volume_gain), [0., 0.25, 1.]);
    }

    #[test]
    fn rate_pitch_gain_and_tail_across_blocks() {
        for (source, rate) in [(44100, 48000), (48000, 44100), (48000, 48000)] {
            let format = mono(source);
            let mut dsp = Dsp::new(&format, rate, 2, 50).unwrap();
            let mut output = Vec::new();
            let mut send = |bytes: &[u8]| {
                for pair in bytes.as_chunks::<8>().0 {
                    assert_eq!(pair[..4], pair[4..]);
                    output.push(f32::from_le_bytes(pair[..4].try_into().unwrap()));
                }
                Ok(())
            };
            let tone =
                |i: u32, hz: u32| (std::f32::consts::TAU * 440. * i as f32 / hz as f32).sin();
            let pcm: Vec<_> = (0..source / 10)
                .flat_map(|i| ((tone(i, source) * 16384.) as i16).to_le_bytes())
                .collect();
            for block in pcm.chunks(514) {
                dsp.push(&format, block, &mut send).unwrap();
            }
            dsp.finish(send).unwrap();
            assert_eq!(output.len(), rate as usize / 10);
            for (i, value) in output.iter().enumerate().take(output.len() - 50).skip(50) {
                let expected = tone(i as u32, rate) * 0.125;
                assert!(
                    (value - expected).abs() < 0.025,
                    "{source}->{rate} at {i}: {value} vs {expected}"
                );
            }
        }
    }

    #[test]
    fn rejects_bad_layout_and_partial_samples() {
        let mut format = mono(44100);
        let mut dsp = Dsp::new(&format, 48000, 2, 50).unwrap();
        assert!(dsp.push(&format, &[1], |_| Ok(())).is_err());
        format.channels = Channels::Discrete(6);
        assert!(Dsp::new(&format, 48000, 2, 50).is_err());
    }
}
