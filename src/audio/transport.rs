use super::{decode::Decoder, dsp::Dsp, shared::Endpoint};
use super::{
    delivery::{self, Clock, Feed, Render},
    format::Format,
};
use std::io;
use std::path::Path;

pub(crate) struct Playback {
    accounted: u64,
    endpoint: Endpoint,
    decoder: Decoder,
    dsp: Dsp,
    format: Format,
    pcm: Vec<u8>,
    draining: bool,
    decode_error: Option<io::Error>,
}

impl Playback {
    pub(crate) fn open(
        path: &Path,
        start: u64,
        endpoint: Endpoint,
        volume: u8,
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
        progress(&self.endpoint.out.clock, self.rate(), &mut self.accounted)
    }

    pub(crate) fn lost(&self) -> bool {
        self.endpoint
            .out
            .clock
            .counts
            .stopped
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) fn pump(&mut self, volume: u8, cancelled: &dyn Fn() -> bool) -> io::Result<bool> {
        let out = &mut self.endpoint.out;
        if self.draining {
            if out.poll()? >= self.dsp.emitted {
                return self.decode_error.take().map_or(Ok(true), Err);
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        } else {
            self.dsp.set_volume(volume);
            self.dsp
                .push(&self.format, &self.pcm, |bytes| out.write(bytes, cancelled))?;
            match self.decoder.next_block(&mut self.pcm) {
                Ok(Some(_)) => return Ok(false),
                Ok(None) => {}
                Err(e) => self.decode_error = Some(e),
            }
            self.dsp.finish(|bytes| out.write(bytes, cancelled))?;
            out.feed.finish();
            self.draining = true;
        }
        Ok(false)
    }
}

fn progress(clock: &Clock, rate: u32, accounted: &mut u64) -> (u64, u64) {
    let cursor = clock.source_position(rate);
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
            heard += progress(&clock, 44100, &mut accounted).1;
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
