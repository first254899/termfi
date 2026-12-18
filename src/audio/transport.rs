use super::{ReplayGain, ReplayTags, decode::Decoder, dsp::Dsp, shared::Endpoint};
use super::{
    delivery::{self, Clock, Feed, Render},
    format::Format,
};
use std::io;
use std::path::Path;

pub(crate) struct Playback {
    tags: ReplayTags,
    new_source: bool,
    accounted: u64,
    base: u64,
    boundary: Option<u64>,
    staged: Option<Source>,
    endpoint: Endpoint,
    decoder: Decoder,
    dsp: Dsp,
    format: Format,
    pcm: Vec<u8>,
    draining: bool,
    decode_error: Option<io::Error>,
}

struct Source {
    tags: ReplayTags,
    decoder: Decoder,
    pcm: Vec<u8>,
}

impl Source {
    fn stage(
        path: &Path,
        format: &Format,
        codec: &str,
        tags: ReplayTags,
    ) -> io::Result<Option<Self>> {
        let mut decoder = Decoder::open(path, None)?;
        let mut pcm = Vec::new();
        if decoder.name != codec
            || decoder
                .next_block(&mut pcm)?
                .is_none_or(|b| b.format != format)
            || decoder.join_length().is_none()
        {
            return Ok(None);
        }
        Ok(Some(Self { decoder, pcm, tags }))
    }
}

impl Playback {
    pub(crate) fn open(
        path: &Path,
        start: u64,
        endpoint: Endpoint,
        volume: u8,
        tags: ReplayTags,
        cancelled: &dyn Fn() -> bool,
    ) -> io::Result<Self> {
        let mut decoder = Decoder::open(path, None)?;
        if start != 0 {
            decoder.seek_until(path, start, cancelled)?;
        }
        let mut pcm = Vec::new();
        let format = decoder
            .next_block(&mut pcm)?
            .ok_or_else(|| io::Error::other("No audio at requested position"))?
            .format
            .clone();
        let dsp = Dsp::new(&format, endpoint.rate, endpoint.channels, volume)?;
        Ok(Self {
            accounted: start,
            tags,
            new_source: true,
            base: 0,
            boundary: None,
            staged: None,
            endpoint,
            decoder,
            dsp,
            format,
            pcm,
            draining: false,
            decode_error: None,
        })
    }

    pub(crate) fn rate(&self) -> u32 {
        self.format.rate
    }

    pub(crate) fn near_end(&self) -> bool {
        !self.draining
            && self.boundary.is_none()
            && self
                .decoder
                .join_length()
                .is_some_and(|n| n - self.decoder.position() <= 2 * u64::from(self.rate()))
    }

    pub(crate) fn stage(&mut self, path: &Path, tags: ReplayTags) -> bool {
        self.staged = Source::stage(path, &self.format, self.decoder.name, tags)
            .ok()
            .flatten();
        self.staged.is_some()
    }

    pub(crate) fn discard_stage(&mut self) {
        self.staged = None;
    }

    pub(crate) fn signal(&self) -> String {
        format!(
            "{} Hz {} ch {:?} → Shared {} Hz {} ch F32",
            self.rate(),
            self.format.channels.count(),
            self.format.storage,
            self.endpoint.rate,
            self.endpoint.channels
        )
    }

    pub(crate) fn progress(&mut self) -> (u64, u64) {
        let _ = self.endpoint.out.poll();
        let absolute = self.endpoint.out.clock.source_position(self.rate());
        let cursor = absolute
            .min(self.boundary.unwrap_or(u64::MAX))
            .saturating_sub(self.base);
        progress(cursor, &mut self.accounted)
    }

    pub(crate) fn at_boundary(&self) -> bool {
        self.boundary == Some(self.base + self.accounted)
    }

    pub(crate) fn cross_boundary(&mut self) {
        self.base += self.accounted;
        self.accounted = 0;
        self.boundary = None;
    }

    pub(crate) fn uninterrupted(&self) -> bool {
        self.endpoint
            .out
            .clock
            .counts
            .underruns
            .load(std::sync::atomic::Ordering::Acquire)
            == 0
    }

    pub(crate) fn lost(&self) -> bool {
        self.endpoint
            .out
            .clock
            .counts
            .stopped
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) fn pump(
        &mut self,
        volume: u8,
        (mode, preamp): (ReplayGain, f64),
        cancelled: &dyn Fn() -> bool,
        approve: impl FnOnce() -> bool,
    ) -> io::Result<bool> {
        let out = &mut self.endpoint.out;
        if self.draining {
            if out.poll()? >= self.dsp.emitted {
                return self.decode_error.take().map_or(Ok(true), Err);
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        } else {
            self.dsp.set_volume(volume);
            self.dsp
                .set_replay(self.tags.multiplier(mode, preamp), self.new_source);
            self.new_source = false;
            self.dsp
                .push(&self.format, &self.pcm, |bytes| out.write(bytes, cancelled))?;
            match self.decoder.next_block(&mut self.pcm) {
                Ok(Some(_)) => return Ok(false),
                Ok(None) => {
                    if let Some(next) = self.staged.take()
                        && self.decoder.join_length() == Some(self.decoder.position())
                        && !cancelled()
                        && approve()
                    {
                        self.boundary = Some(self.base + self.decoder.position());
                        self.decoder = next.decoder;
                        self.tags = next.tags;
                        self.new_source = true;
                        self.pcm = next.pcm;
                        return Ok(false);
                    }
                }
                Err(e) => self.decode_error = Some(e),
            }
            self.dsp.finish(|bytes| out.write(bytes, cancelled))?;
            out.feed.finish();
            self.draining = true;
        }
        Ok(false)
    }
}

fn progress(cursor: u64, accounted: &mut u64) -> (u64, u64) {
    let delta = cursor.saturating_sub(*accounted);
    *accounted = cursor;
    (cursor, delta)
}

#[test]
fn history_presentation_clock_excludes_seek_and_underrun() {
    let mut heard = 0;
    for origin in [0, 480000, 12000] {
        let (mut feed, mut render, mut clock) =
            delivery::stream(48000, 480, vec![0], 7, origin).unwrap();
        let mut accounted = origin;
        assert_eq!(feed.write(&[1; 4800]), Some(4800));
        assert_eq!(render.fill(&mut [0; 5280], false), 4800);
        for device in [0, 80, 80, 4800, 5280] {
            clock.advance(device);
            heard += progress(clock.source_position(44100), &mut accounted).1;
        }
        assert_eq!(accounted, origin + 4410);
    }
    assert_eq!(heard, 13230);
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.endpoint
            .out
            .clock
            .counts
            .stopped
            .store(true, std::sync::atomic::Ordering::Release);
    }
}

pub(super) struct FakeSink {
    feed: Feed,
    render: Render,
    clock: Clock,
    out: Vec<u8>,
    width: usize,
    rate: u32,
    output: u64,
    digest: crc32fast::Hasher,
}

impl FakeSink {
    pub fn new(format: &Format, entry: u32, start: u64) -> io::Result<Self> {
        let period = (format.rate as usize).div_ceil(100);
        let silent = format.silence();
        let width = silent.len();
        let (feed, render, clock) = delivery::stream(format.rate, period, silent, entry, start)
            .ok_or_else(|| io::Error::other("Unsupported PCM ring size"))?;
        Ok(Self {
            feed,
            render,
            clock,
            out: vec![0; period * width],
            width,
            rate: format.rate,
            output: 0,
            digest: crc32fast::Hasher::new(),
        })
    }

    fn pump(&mut self) -> usize {
        let media = self.render.fill(&mut self.out, false);
        self.output += (self.out.len() / self.width) as u64;
        self.clock.advance(self.output);
        self.digest.update(&self.out[..media * self.width]);
        media
    }

    pub fn submit(&mut self, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            let n = self
                .feed
                .write(bytes)
                .ok_or_else(|| io::Error::other("Stopped or unaligned PCM"))?;
            bytes = &bytes[n..];
            if !bytes.is_empty() && self.pump() == 0 {
                return Err(io::Error::other("PCM delivery stalled"));
            }
        }
        Ok(())
    }

    pub fn finish(mut self, entry: u32, end: u64) -> io::Result<u32> {
        self.feed.finish();
        while self.pump() != 0 {}
        if self.clock.entry != entry
            || self.clock.source_position(self.rate) != end
            || self
                .clock
                .counts
                .underruns
                .load(std::sync::atomic::Ordering::Relaxed)
                != 0
        {
            return Err(io::Error::other("Incomplete PCM delivery"));
        }
        Ok(self.digest.finalize())
    }
}

#[cfg(test)]
mod joins {
    use super::*;

    fn compare(file: &str, frames: usize, output_rate: u32, approve: bool) {
        let path = Path::new(file);
        compare_pair(path, path, frames, output_rate, approve);
    }

    fn compare_pair(path: &Path, next: &Path, frames: usize, output_rate: u32, approve: bool) {
        let (endpoint, mut render) = Endpoint::simulated(output_rate);
        let mut player =
            Playback::open(path, 0, endpoint, 100, ReplayTags::default(), &|| false).unwrap();
        assert!(player.near_end());
        assert!(player.stage(next, ReplayTags::default()));
        let mut input = Vec::new();
        for part in [path, next].into_iter().take(if approve { 2 } else { 1 }) {
            let mut decoder = Decoder::open(part, None).unwrap();
            let mut block = Vec::new();
            while decoder.next_block(&mut block).unwrap().is_some() {
                input.extend_from_slice(&block);
            }
        }
        let mut dsp = Dsp::new(&player.format, output_rate, 2, 100).unwrap();
        let mut reference = Vec::new();
        let mut write = |b: &[u8]| {
            reference.extend_from_slice(b);
            Ok(())
        };
        dsp.push(&player.format, &input, &mut write).unwrap();
        dsp.finish(write).unwrap();
        let total = frames * if approve { 2 } else { 1 };
        let expected =
            (total * output_rate as usize + player.rate() as usize / 2) / player.rate() as usize;
        assert_eq!(reference.len(), expected * 8);
        let mut actual = Vec::new();
        let mut crossed = false;
        let mut heard = 0;
        for i in 0..1000 {
            let done = player
                .pump(100, (ReplayGain::Off, 0.), &|| false, || approve)
                .unwrap();
            let (cursor, delta) = player.progress();
            heard += delta;
            if player.at_boundary() {
                player.cross_boundary();
                assert!(approve && !crossed);
                assert_eq!(cursor, frames as u64);
                crossed = true;
                heard += player.progress().1;
            }
            if done {
                break;
            }
            let mut out = vec![0; [647, 951, 721][i % 3] * 8];
            let n = render.fill(&mut out, false);
            actual.extend_from_slice(&out[..n * 8]);
            render.present(std::time::Duration::ZERO, output_rate);
        }
        assert_eq!(crossed, approve);
        assert_eq!(actual.len(), reference.len());
        assert!(actual == reference, "split and continuous PCM differ");
        assert!(heard.abs_diff(total as u64) <= 1);
        assert!(player.uninterrupted());
    }

    #[test]
    fn replay_switches_at_source_boundary_inside_one_dsp_chunk() {
        let path = Path::new("tests/fixtures/flac-stereo-24.bin");
        let tags = |db| ReplayTags {
            track: Some(db),
            album: Some(-9.),
            ..Default::default()
        };
        for mode in [ReplayGain::Track, ReplayGain::Album] {
            let (endpoint, mut render) = Endpoint::simulated(48000);
            let mut player = Playback::open(path, 0, endpoint, 100, tags(-3.), &|| false).unwrap();
            assert!(player.stage(path, tags(-12.)));
            for _ in 0..2 {
                player.pump(100, (mode, 0.), &|| false, || true).unwrap();
            }
            let mut out = vec![0; 960 * 8];
            assert_eq!(render.fill(&mut out, false), 960);
            for (frame, bytes) in out.as_chunks::<8>().0.iter().enumerate().step_by(4) {
                let sample = f32::from_le_bytes(bytes[..4].try_into().unwrap());
                let db = 20. * sample.abs().log10();
                let expected = if mode == ReplayGain::Album {
                    -9.
                } else if frame < 480 {
                    -3.
                } else {
                    -12.
                };
                assert!((db - expected).abs() < 0.1, "frame {frame} measured {db}");
            }
        }
    }

    #[test]
    fn split_matches_continuous_and_rejected_revision_drains_only_first() {
        compare("tests/fixtures/flac-stereo-24.bin", 480, 48000, true);
        compare("tests/fixtures/flac-stereo-24.bin", 480, 44100, true);
        compare("tests/fixtures/wav-bare.bin", 6615, 48000, true);
        compare("tests/fixtures/flac-bare.bin", 6615, 48000, true);
        compare("tests/fixtures/wav-bare.bin", 6615, 48000, false);
    }

    #[test]
    fn marked_wav_successor_and_bad_headers() {
        use std::{fs, io::Write};
        let path = Path::new("tests/fixtures/wav-bare.bin");
        let next = std::env::temp_dir().join(format!(
            "termfi-join-{:?}.wav",
            windows::core::GUID::new().unwrap()
        ));
        let mut wav = fs::read(path).unwrap();
        wav[44..48].copy_from_slice(&[0, 127, 0, 128]);
        fs::File::create_new(&next)
            .unwrap()
            .write_all(&wav)
            .unwrap();
        compare_pair(path, &next, 6615, 48000, true);
        let (endpoint, _) = Endpoint::simulated(48000);
        let mut player =
            Playback::open(path, 0, endpoint, 100, ReplayTags::default(), &|| false).unwrap();
        fs::write(&next, &wav[..23]).unwrap();
        assert!(!player.stage(&next, ReplayTags::default()));
        wav[4..8].copy_from_slice(&36u32.to_le_bytes());
        wav[40..44].fill(0);
        fs::write(&next, &wav[..44]).unwrap();
        assert!(!player.stage(&next, ReplayTags::default()));
        fs::remove_file(next).unwrap();
    }

    #[test]
    fn padding_and_incompatible_formats_are_not_joined() {
        let (endpoint, _) = Endpoint::simulated(48000);
        let mp3 = Playback::open(
            Path::new("tests/fixtures/mp3-bare.bin"),
            0,
            endpoint,
            100,
            ReplayTags::default(),
            &|| false,
        )
        .unwrap();
        assert!(!mp3.near_end());
        let (endpoint, _) = Endpoint::simulated(48000);
        let mut player = Playback::open(
            Path::new("tests/fixtures/flac-bare.bin"),
            0,
            endpoint,
            100,
            ReplayTags::default(),
            &|| false,
        )
        .unwrap();
        assert!(!player.stage(
            Path::new("tests/fixtures/flac-stereo-24.bin"),
            ReplayTags::default()
        ));
        assert!(!player.stage(
            Path::new("tests/fixtures/wav-bare.bin"),
            ReplayTags::default()
        ));
    }
}
