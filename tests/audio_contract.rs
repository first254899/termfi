//! Hardware-free audio qualification.
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::io::Cursor;

use lofty::prelude::{Accessor, TaggedFileExt};
use lofty::probe::Probe;
use std::sync::atomic::Ordering::Relaxed;
use symphonia::core::formats::{TrackType, probe::Hint};
use symphonia::core::io::MediaSourceStream;

#[path = "../src/audio/delivery.rs"]
mod delivery;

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

#[path = "audio/render.rs"]
mod render;
use render::request;

#[test]
fn wrap_and_underrun_keep_frame_order_and_device_clock() {
    let (mut feed, mut sink, mut clock) = delivery::stream(16, 1, vec![0, 128], 7, 42).unwrap();
    feed.configure_period(1);
    let counts = sink.counters();
    assert_eq!(clock.entry, 7);
    assert_eq!(feed.write(&[1]), None);
    assert_eq!(feed.write(&[1, 2]), Some(2));
    assert_eq!(request::<2>(&mut sink, false), [0, 128]);
    assert_eq!(feed.write(&[3, 4, 5, 6]), Some(4));
    assert_eq!(request::<4>(&mut sink, false), [1, 2, 3, 4]);
    assert_eq!(feed.write(&[7, 8, 9, 10, 11, 12, 13, 14]), Some(6));
    assert_eq!(feed.write(&[13, 14]), Some(0));
    assert_eq!(
        request::<10>(&mut sink, false),
        [5, 6, 7, 8, 9, 10, 11, 12, 0, 128]
    );
    assert_eq!(clock.advance(2), 1);
    assert_eq!(clock.advance(1), 1);
    assert_eq!(clock.advance(8), 6);
    assert_eq!(clock.source_position(16), 48);
    sink.present(std::time::Duration::from_millis(125), 16);
    assert_eq!(counts.presented.load(Relaxed), 6);
    assert_eq!(clock.counts.underruns.load(Relaxed), 1);
    assert_eq!(clock.counts.silence.load(Relaxed), 2);
    assert_eq!(clock.counts.media.load(Relaxed), 6);
}

#[test]
fn source_clock_scales_media_across_silence_and_fractional_spans() {
    let (mut feed, mut sink, mut clock) = delivery::stream(48000, 480, vec![0], 7, 42).unwrap();
    feed.write(&[1; 160]).unwrap();
    feed.finish();
    request::<1>(&mut sink, false);
    request::<159>(&mut sink, false);
    request::<16>(&mut sink, false);
    clock.advance(1);
    assert_eq!(clock.source_position(44100), 42);
    clock.advance(160);
    assert_eq!(clock.source_position(44100), 42 + 147);
    clock.advance(176);
    assert_eq!(clock.source_position(96000), 42 + 320);
    clock.advance(0);
    assert_eq!(clock.source_position(44100), 42 + 147);
}

#[test]
fn paused_seek_switch_and_stop_invalidate_stale_frames() {
    let (mut old, mut sink, clock) = delivery::stream(40, 1, vec![128], 1, 0).unwrap();
    old.write(&[1, 2, 3, 4]).unwrap();
    assert_eq!(request::<1>(&mut sink, true), [128]);
    let generation = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(7));
    sink.generation = Some((generation.clone(), 7));
    generation.store(8, std::sync::atomic::Ordering::Release);
    assert_eq!(request::<2>(&mut sink, false), [128; 2]);
    assert_eq!(clock.counts.media.load(Relaxed), 0);
    clock.counts.stopped.store(true, Relaxed);
    assert_eq!(old.write(&[5]), None);
    assert_eq!(request::<2>(&mut sink, false), [128; 2]);
    let (mut next, mut sink, mut clock) = delivery::stream(40, 1, vec![128], 2, 42).unwrap();
    next.write(&[20]).unwrap();
    next.finish();
    assert_eq!(request::<3>(&mut sink, false), [20, 128, 128]);
    assert_eq!(clock.advance(3), 1);
    assert_eq!(clock.source_position(40), 43);
    assert_eq!(clock.counts.underruns.load(Relaxed), 0);
    assert!(delivery::stream(384000, 1, vec![0; 512], 1, 0).is_none());
}

#[test]
fn full_ledger_preserves_pending_media() {
    let (mut feed, mut sink, mut clock) = delivery::stream(1200, 1, vec![0], 1, 0).unwrap();
    feed.write(&[1; 257]).unwrap();
    feed.finish();
    for _ in 0..256 {
        assert_eq!(request::<1>(&mut sink, false), [1]);
    }
    assert_eq!(request::<1>(&mut sink, false), [0]);
    assert_eq!(clock.advance(257), 256);
    assert_eq!(request::<1>(&mut sink, false), [1]);
    assert_eq!(clock.advance(258), 257);
}

// Reference policy over a persisted shuffle permutation, pending TF-06/07.
// A duplicate track has distinct entry IDs. Natural end honors repeat-one,
// manual next always consumes another slot, and repeat-all starts a new cycle.
#[test]
fn shuffled_queue_repeats_by_entry_and_exhausts_once() {
    let mut current = None;
    let slots = [(12, 7), (13, 9), (11, 7)];
    let mut cursor = 0;
    let mut next = |mode: &str, manual: bool| {
        if manual || mode != "one" {
            if cursor + 1 < slots.len() {
                cursor += 1;
            } else if mode == "all" {
                cursor = 0;
            } else {
                current = None;
                return None;
            }
        }
        let (entry, track) = slots[cursor];
        let (mut feed, mut sink, clock) = delivery::stream(40, 1, vec![0], entry, 0).unwrap();
        feed.write(&[track]).unwrap();
        feed.finish();
        current = Some(clock);
        Some((entry, request::<1>(&mut sink, false)[0]))
    };
    assert_eq!(next("one", false), Some((12, 7)));
    assert_eq!(next("one", true), Some((13, 9)));
    assert_eq!(next("off", false), Some((11, 7)));
    assert_eq!(next("all", false), Some((12, 7)));
    assert_eq!(next("off", false), Some((13, 9)));
    assert_eq!(next("off", false), Some((11, 7)));
    assert_eq!(next("off", false), None);
    assert!(current.is_none());
}
