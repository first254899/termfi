use super::{Acquire, Relaxed, Render, Span};
impl Render {
    pub fn present(&self, latency: std::time::Duration, rate: u32) {
        let delay = (latency.as_nanos() * rate as u128).div_ceil(1_000_000_000) as u64;
        self.counts
            .presented
            .store(self.output.saturating_sub(delay), super::Release);
    }

    pub fn fill(&mut self, out: &mut [u8], paused: bool) -> usize {
        let width = self.silent.len();
        let request = out.len() / width;
        let active = !paused
            && self
                .generation
                .as_ref()
                .is_none_or(|(current, expected)| current.load(Acquire) == *expected)
            && self.counts.ready.load(Acquire)
            && !self.counts.stopped.load(Acquire)
            && out.len().is_multiple_of(width);
        let eof = self.counts.eof.load(Acquire);
        let (media, tail) = if active && self.spans.slots() > 0 {
            let (data, rest) = self.rx.pop_partial_slice(out);
            (data.len() / width, rest)
        } else {
            (0, out)
        };
        for (dst, src) in tail.iter_mut().zip(self.silent.iter().cycle()) {
            *dst = *src
        }
        if media > 0 {
            let start = self.counts.media.fetch_add(media as u64, Relaxed);
            // The sole writer reserved a free slot before consuming PCM.
            let _ = self.spans.push_entire_slice(&[Span {
                output: self.output,
                start,
                frames: media as u64,
            }]);
        }
        self.output = self.output.saturating_add(request as u64);
        self.counts
            .silence
            .fetch_add((request - media) as u64, Relaxed);
        if active && media < request && (!eof || self.rx.slots() > 0) {
            self.counts.underruns.fetch_add(1, Relaxed);
        }
        media
    }
}
