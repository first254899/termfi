mod decode;
mod format;
pub mod probe;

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
        let mut digest = crc32fast::Hasher::new();
        let mut frames = 0;
        let mut source = None;
        while let Some(block) = decoder.next_block(&mut bytes)? {
            if source.is_none() {
                source = Some(format!(
                    "{codec}, track {track_id}, {} Hz, {} channels ({:?}), {:?}, valid bits {:?}, start frame {}",
                    block.format.rate, block.format.channels.count(), block.format.channels,
                    block.format.storage, block.format.valid_bits, block.start_frame
                ));
            }
            frames += block.frames as u64;
            digest.update(&bytes);
        }
        let source = source.ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "No decoded frames at this position"))?;
        Ok(format!("{source}, {frames} frames, PCM CRC32 {:08x}", digest.finalize()))
    })?.join().map_err(|_| io::Error::other("Decode worker stopped unexpectedly"))?
}
