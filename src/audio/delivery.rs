#[path = "render.rs"]
mod render;
use rtrb::{Consumer, Producer, RingBuffer};
use std::sync::{
    Arc,
    atomic::{
        AtomicBool, AtomicU64,
        Ordering::{Acquire, Relaxed, Release},
    },
};

#[derive(Default)]
pub struct Counts {
    pub presented: AtomicU64,
    pub media: AtomicU64,
    pub silence: AtomicU64,
    pub underruns: AtomicU64,
    pub stopped: AtomicBool,
    eof: AtomicBool,
    ready: AtomicBool,
}

pub struct Feed {
    tx: Producer<u8>,
    width: usize,
    prefill: usize,
    counts: Arc<Counts>,
}

pub struct Render {
    pub generation: Option<(Arc<AtomicU64>, u64)>,
    rx: Consumer<u8>,
    silent: Vec<u8>,
    counts: Arc<Counts>,
    output: u64,
    spans: Producer<Span>,
}

#[derive(Clone, Copy)]
struct Span {
    output: u64,
    start: u64,
    frames: u64,
}

// One source per generation. Spans use endpoint frames, origin uses source frames.
pub struct Clock {
    spans: Consumer<Span>,
    pub counts: Arc<Counts>,
    pub entry: u32,
    origin: u64,
    rate: u32,
    presented: u64,
}

pub fn stream(
    rate: u32,
    period: usize,
    silent: Vec<u8>,
    entry: u32,
    origin: u64,
) -> Option<(Feed, Render, Clock)> {
    let width = silent.len();
    let capacity = (rate as usize).div_ceil(4);
    let bytes = capacity.checked_mul(width)?;
    if period == 0 || !(1..=8 * 1024 * 1024).contains(&bytes) {
        return None;
    }
    let prefill = period
        .saturating_mul(2)
        .max((rate as usize).div_ceil(10))
        .min(capacity)
        * width;
    let (tx, rx) = RingBuffer::new(bytes);
    let (send, spans) = RingBuffer::new(256);
    let counts = Arc::new(Counts::default());
    Some((
        Feed {
            tx,
            width,
            prefill,
            counts: counts.clone(),
        },
        Render {
            generation: None,
            rx,
            silent,
            counts: counts.clone(),
            output: 0,
            spans: send,
        },
        Clock {
            spans,
            counts,
            entry,
            origin,
            rate,
            presented: 0,
        },
    ))
}

impl Feed {
    pub fn configure_period(&mut self, frames: usize) {
        self.prefill = self.prefill.max(
            frames
                .saturating_mul(2)
                .saturating_mul(self.width)
                .min(self.tx.slots()),
        );
    }

    // Retry only the uncommitted suffix after the sink makes progress.
    pub fn write(&mut self, bytes: &[u8]) -> Option<usize> {
        if !bytes.len().is_multiple_of(self.width)
            || self.counts.stopped.load(Acquire)
            || self.counts.eof.load(Acquire)
        {
            return None;
        }
        let written = self.tx.push_partial_slice(bytes).0.len();
        self.prefill = self.prefill.saturating_sub(written);
        if self.prefill == 0 {
            self.counts.ready.store(true, Release)
        }
        Some(written)
    }
    pub fn finish(&self) {
        self.counts.eof.store(true, Release);
        self.counts.ready.store(true, Release);
    }
}

impl Render {
    pub fn counters(&self) -> Arc<Counts> {
        self.counts.clone()
    }
}

impl Clock {
    pub fn advance(&mut self, device_frame: u64) -> u64 {
        while let Ok(span) = self.spans.peek() {
            let played = device_frame.saturating_sub(span.output).min(span.frames);
            self.presented = self.presented.max(span.start.saturating_add(played));
            if played < span.frames {
                break;
            }
            let _ = self.spans.pop();
        }
        self.presented
    }

    pub fn source_position(&self, source_rate: u32) -> u64 {
        // Scale once across all spans so fractional frames survive callback boundaries.
        let frames = self.presented as u128 * source_rate as u128 / self.rate as u128;
        self.origin
            .saturating_add(u64::try_from(frames).unwrap_or(u64::MAX))
    }
}
