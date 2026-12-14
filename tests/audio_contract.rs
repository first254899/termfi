//! Hardware-free qualification of planned dependencies. No production decoder yet.
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::io::Cursor;

use lofty::prelude::{Accessor, TaggedFileExt};
use lofty::probe::Probe;
use rtrb::{Consumer, Producer, RingBuffer};
use symphonia::core::formats::{TrackType, probe::Hint};
use symphonia::core::io::MediaSourceStream;

#[path = "audio/render.rs"]
mod render;

fn wav(samples: &[i16]) -> Vec<u8> {
    let mut bytes = b"RIFF".to_vec();
    let size = (samples.len() * 2) as u32;
    bytes.extend((36 + size).to_le_bytes());
    bytes.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    bytes.extend(44100u32.to_le_bytes());
    bytes.extend(88200u32.to_le_bytes());
    bytes.extend(b"\x02\0\x10\0data");
    bytes.extend(size.to_le_bytes());
    bytes.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
    bytes
}

fn decode(bytes: Vec<u8>) -> Result<Vec<i16>, Box<dyn std::error::Error>> {
    let stream = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
    let mut reader = symphonia::default::get_probe().probe(
        &Hint::new(),
        stream,
        Default::default(),
        Default::default(),
    )?;
    let track = reader.default_track(TrackType::Audio).ok_or("no audio")?;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .ok_or("no codec")?;
    let mut decoder =
        symphonia::default::get_codecs().make_audio_decoder(params, &Default::default())?;
    let mut pcm = Vec::new();
    while let Some(packet) = reader.next_packet()? {
        let block = decoder.decode(&packet)?;
        let offset = pcm.len();
        pcm.resize(offset + block.samples_interleaved(), 0);
        block.copy_to_slice_interleaved(&mut pcm[offset..]);
    }
    Ok(pcm)
}

#[test]
fn wav_extrema_and_malformed_headers() {
    let samples = [i16::MIN, -1, 0, 1, i16::MAX];
    assert_eq!(decode(wav(&samples)).unwrap(), samples);
    for invalid in [
        vec![],
        b"not a media stream".to_vec(),
        wav(&samples)[..23].to_vec(),
    ] {
        assert!(decode(invalid).is_err());
    }
}

#[test]
fn lofty_reads_utf8_id3_title_and_rejects_truncated_tag() {
    // ID3v2.4 TIT2, encoding 3 (UTF-8). Both synchsafe sizes fit one byte.
    let title = "เพลงกลางคืน กิ๊ฟ";
    let size = title.len() as u8 + 1;
    let mut tag = b"ID3\x04\0\0\0\0\0".to_vec();
    tag.push(10 + size);
    tag.extend(b"TIT2\0\0\0");
    tag.extend([size, 0, 0, 3]);
    tag.extend(title.as_bytes());
    let parse = |bytes| {
        Probe::new(Cursor::new(bytes))
            .guess_file_type()
            .unwrap()
            .read()
    };
    assert!(parse(tag[..12].to_vec()).is_err());
    // MPEG-1 Layer III, 128 kbps at 44.1 kHz. Only the headers are used for tagging.
    for _ in 0..3 {
        tag.extend([0xff, 0xfb, 0x90, 0x64]);
        tag.resize(tag.len() + 413, 0);
    }
    let file = parse(tag).unwrap();
    assert_eq!(file.primary_tag().unwrap().title().as_deref(), Some(title));
}

// This allocator belongs only to this integration test executable. Count both
// allocations and last-owner drops on the calling thread, excluding setup.
struct Meter;
thread_local! {
    static HEAP: Cell<Option<usize>> = const { Cell::new(None) };
}

fn count() {
    let _ = HEAP.try_with(|c| c.set(c.get().map(|n| n.saturating_add(1))));
}

// SAFETY: forward the unchanged layouts and pointers to the system allocator.
// GlobalAlloc's default realloc and alloc_zeroed go through these methods.
unsafe impl GlobalAlloc for Meter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count();
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOC: Meter = Meter;

struct Sink {
    tx: Producer<i16>,
    rx: Consumer<i16>,
    generation: u64,
    paused: bool,
    position: usize,
}

impl Sink {
    fn new() -> Self {
        let (tx, rx) = RingBuffer::new(4);
        Self {
            tx,
            rx,
            generation: 1,
            paused: false,
            position: 0,
        }
    }

    fn submit(&mut self, generation: u64, frames: &[i16]) -> bool {
        generation == self.generation && self.tx.push_entire_slice(frames).is_ok()
    }

    fn seek(&mut self, position: usize) {
        (self.tx, self.rx) = RingBuffer::new(4);
        self.generation += 1;
        self.position = position;
    }

    fn stop(&mut self) {
        self.seek(0);
        self.paused = true;
    }

    fn request<const N: usize>(&mut self) -> [i16; N] {
        let mut block = [99; N];
        HEAP.set(Some(0));
        let media = render::fill(&mut self.rx, self.paused, &mut block);
        assert_eq!(HEAP.replace(None), Some(0));
        self.position += media;
        block
    }
}

#[test]
fn wrap_full_ring_and_underrun_keep_media_clock_and_sample_order() {
    let mut sink = Sink::new();
    assert!(sink.submit(1, &[1, 2, 3]));
    assert!(!sink.submit(1, &[4, 5]));
    assert_eq!(sink.request::<2>(), [1, 2]);
    assert!(sink.submit(1, &[4, 5, 6]));
    assert!(!sink.submit(1, &[7]));
    assert_eq!(sink.request::<5>(), [3, 4, 5, 6, 0]);
    assert_eq!(sink.request::<3>(), [0; 3]);
    assert_eq!(sink.position, 6);
}

#[test]
fn paused_seek_switch_and_stop_invalidate_stale_frames() {
    let mut sink = Sink::new();
    assert!(sink.submit(1, &[10, 11]));
    assert_eq!(sink.request::<1>(), [10]);
    sink.paused = true;
    sink.seek(42);
    assert!(!sink.submit(1, &[12]));
    assert!(sink.submit(2, &[20, 21]));
    assert_eq!(sink.request::<1>(), [0]);
    assert_eq!(sink.position, 42);
    sink.paused = false;
    assert_eq!(sink.request::<1>(), [20]);
    sink.seek(0); // Switch to the next track.
    assert!(!sink.submit(2, &[22]));
    assert!(sink.submit(3, &[30, 31]));
    assert_eq!(sink.request::<1>(), [30]);
    sink.stop();
    assert!(!sink.submit(3, &[32]));
    assert_eq!(sink.request::<2>(), [0, 0]);
    assert_eq!(sink.position, 0);
}

// Reference policy over a persisted shuffle permutation, pending TF-06/07.
// A duplicate track has distinct entry IDs. Natural end honors repeat-one,
// manual next always consumes another slot, and repeat-all starts a new cycle.
#[test]
fn shuffled_queue_repeats_by_entry_and_exhausts_once() {
    let mut sink = Sink::new();
    let slots = [(12, 7), (13, 9), (11, 7)];
    let mut cursor = 0;
    let mut next = |mode: &str, manual: bool| {
        if manual || mode != "one" {
            if cursor + 1 < slots.len() {
                cursor += 1;
            } else if mode == "all" {
                cursor = 0;
            } else {
                sink.stop();
                return None;
            }
        }
        sink.seek(0);
        let (entry, track) = slots[cursor];
        assert!(sink.submit(sink.generation, &[track]));
        Some((entry, sink.request::<1>()[0]))
    };
    assert_eq!(next("one", false), Some((12, 7)));
    assert_eq!(next("one", true), Some((13, 9)));
    assert_eq!(next("off", false), Some((11, 7)));
    assert_eq!(next("all", false), Some((12, 7)));
    assert_eq!(next("off", false), Some((13, 9)));
    assert_eq!(next("off", false), Some((11, 7)));
    assert_eq!(next("off", false), None);
    assert_eq!(sink.position, 0);
    assert_eq!(sink.request::<2>(), [0; 2]);
}
