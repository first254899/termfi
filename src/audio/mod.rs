mod decode;
mod delivery;
mod dsp;
pub(crate) mod exclusive;
mod format;
pub mod probe;
pub(crate) mod shared;
mod transport;
pub(crate) use dsp::{ReplayGain, ReplayTags};
pub(crate) use transport::Playback;

use std::{io, path::PathBuf, thread};

pub(crate) fn decode_check(
    path: PathBuf,
    seek_frame: Option<u64>,
    track_id: Option<u32>,
) -> io::Result<String> {
    thread::Builder::new().name("termfi-decode".into()).spawn(move || {
            let mut decoder = decode::Decoder::open(&path, track_id)?;
        if let Some(frame) = seek_frame {
            decoder.seek(&path, frame)?;
        }
        let codec = decoder.name;
        let track_id = decoder.track_id;
        let mut bytes = Vec::new();
        let mut sink = None;
        let mut start=0;
        let mut frames = 0;
        let mut source = None;
        while let Some(block) = decoder.next_block(&mut bytes)? {
            if source.is_none() {
                start=block.start_frame;
                sink=Some(transport::FakeSink::new(block.format,track_id,start)?);
                source = Some(format!(
                    "{codec}, track {track_id}, {} Hz, {} channels ({:?}), {:?}, valid bits {:?}, start frame {}",
                    block.format.rate, block.format.channels.count(), block.format.channels,
                    block.format.storage, block.format.valid_bits, block.start_frame
                ));
            }
            frames += block.frames as u64;
            if let Some(sink)=&mut sink {sink.submit(&bytes)?;}
        }
        let source = source.ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "No decoded frames at this position"))?;
        let crc=sink.ok_or_else(||io::Error::other("Missing PCM sink"))?.finish(track_id,start+frames)?;
        Ok(format!("{source}, {frames} frames, PCM CRC32 {crc:08x}"))
    })?.join().map_err(|_| io::Error::other("Decode worker stopped unexpectedly"))?
}
