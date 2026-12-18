use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use symphonia::core::{
    codecs::audio::{AudioDecoder, well_known::*},
    common::Limit,
    errors::Error,
    formats::{FormatReader, SeekMode, SeekTo, TrackType, probe::Hint, well_known::*},
    io::MediaSourceStream,
    meta::MetadataOptions,
    units::{TimeBase, Timestamp},
};
use symphonia_common::apple::audio::alac::MagicCookie;

use super::format::Format;
use super::probe::{LIMIT, Limited, open_file};

pub(super) const BLOCK_FRAMES: usize = 1024;

fn media_error(error: Error) -> io::Error {
    match error {
        Error::IoError(err) => err,
        Error::Unsupported(_) | Error::SeekError(_) => {
            io::Error::new(io::ErrorKind::Unsupported, error)
        }
        _ => io::Error::new(io::ErrorKind::InvalidData, error),
    }
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

pub(super) struct Decoder {
    reader: Box<dyn FormatReader>,
    codec: Box<dyn AudioDecoder>,
    pub(super) name: &'static str,
    pub(super) track_id: u32,
    wav: bool,
    time_base: Option<TimeBase>,
    start_ts: Timestamp,
    expected_frames: Option<u64>,
    valid_bits: Option<u32>,
    format: Option<Format>,
    frame: u64,
    offset: usize,
    pending: usize,
    failed: bool,
}

pub(super) struct Block<'a> {
    pub start_frame: u64,
    pub frames: usize,
    pub format: &'a Format,
}

impl Decoder {
    // Only these demuxers provide a verified PCM length without lossy priming.
    pub(super) fn join_length(&self) -> Option<u64> {
        self.expected_frames
            .filter(|&n| n > 0 && self.frame <= n && matches!(self.name, "WAV PCM" | "FLAC"))
    }

    pub(super) fn position(&self) -> u64 {
        self.frame
    }

    pub(super) fn open(path: &Path, track_id: Option<u32>) -> io::Result<Self> {
        let (mut file, offset) = open_file(path)?;
        file.seek(SeekFrom::Start(offset))?;
        let mut first = [0; 3];
        file.read_exact(&mut first)?;
        file.seek(SeekFrom::Start(offset))?;
        let allow = Arc::new(AtomicBool::new(false));
        let stream = MediaSourceStream::new(
            Box::new(Limited::for_playback(file, allow.clone())?),
            Default::default(),
        );
        let reader = symphonia::default::get_probe()
            .probe(
                &Hint::new(),
                stream,
                Default::default(),
                MetadataOptions::default()
                    .limit_tag_bytes(Limit::Maximum(LIMIT))
                    .limit_visual_bytes(Limit::Maximum(0)),
            )
            .map_err(media_error)?;
        let track = if let Some(id) = track_id {
            reader
                .tracks()
                .iter()
                .find(|track| track.id == id)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Unknown track ID"))?
        } else {
            reader
                .default_track(TrackType::Audio)
                .ok_or_else(|| invalid("No audio track"))?
        };
        let params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .ok_or_else(|| invalid("Selected audio track has no codec parameters"))?;
        let container = reader.format_info().format;
        let (name, valid_bits) = match (container, params.codec) {
            (FORMAT_ID_WAVE, CODEC_ID_PCM_U8) => {
                ("WAV PCM", Some(params.bits_per_sample.unwrap_or(8)))
            }
            (FORMAT_ID_WAVE, CODEC_ID_PCM_S16LE) => {
                ("WAV PCM", Some(params.bits_per_sample.unwrap_or(16)))
            }
            (FORMAT_ID_WAVE, CODEC_ID_PCM_S24LE) => {
                ("WAV PCM", Some(params.bits_per_sample.unwrap_or(24)))
            }
            (FORMAT_ID_WAVE, CODEC_ID_PCM_S32LE) => {
                ("WAV PCM", Some(params.bits_per_sample.unwrap_or(32)))
            }
            (FORMAT_ID_WAVE, CODEC_ID_PCM_F32LE | CODEC_ID_PCM_F64LE) => ("WAV Float", None),
            (FORMAT_ID_FLAC, CODEC_ID_FLAC) => ("FLAC", params.bits_per_sample),
            (FORMAT_ID_ISOMP4, CODEC_ID_ALAC) => (
                "MP4 ALAC",
                params
                    .extra_data
                    .as_deref()
                    .and_then(|extra| MagicCookie::read(extra).ok())
                    .map(|cookie| u32::from(cookie.bit_depth)),
            ),
            (FORMAT_ID_ADTS, CODEC_ID_AAC)
                if first[0] == 0xff && (first[1] & 0xf6) == 0xf0 && first[2] >> 6 == 1 =>
            {
                ("ADTS AAC-LC", None)
            }
            (FORMAT_ID_ISOMP4, CODEC_ID_AAC)
                if params
                    .extra_data
                    .as_ref()
                    .and_then(|extra| extra.first())
                    .is_some_and(|first| first >> 3 == 2) =>
            {
                ("MP4 AAC-LC", None)
            }
            (FORMAT_ID_MP3, CODEC_ID_MP3) => ("MP3", None),
            (FORMAT_ID_OGG, CODEC_ID_VORBIS) => ("Ogg Vorbis", None),
            (_, CODEC_ID_OPUS) => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Opus is index-only",
                ));
            }
            (_, CODEC_ID_AAC) => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Unsupported AAC profile",
                ));
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Unsupported audio codec/container",
                ));
            }
        };
        let codec = symphonia::default::get_codecs()
            .make_audio_decoder(params, &Default::default())
            .map_err(media_error)?;
        let wav = container == FORMAT_ID_WAVE;
        let expected_frames = if wav || params.codec == CODEC_ID_FLAC {
            track.num_frames
        } else {
            None
        };
        let (track_id, time_base, start_ts) = (track.id, track.time_base, track.start_ts);
        allow.store(true, Ordering::Relaxed);
        Ok(Self {
            reader,
            codec,
            name,
            track_id,
            wav,
            time_base,
            start_ts,
            expected_frames,
            valid_bits,
            format: None,
            frame: 0,
            offset: 0,
            pending: 0,
            failed: false,
        })
    }

    fn refill(&mut self) -> io::Result<bool> {
        if self.failed {
            return Err(invalid("Decoder stopped after a media error"));
        }
        if self.pending > 0 {
            return Ok(true);
        }
        self.failed = true;
        while let Some(packet) = self.reader.next_packet().map_err(media_error)? {
            if packet.track_id != self.track_id {
                continue;
            }
            if packet.data.len() > LIMIT {
                return Err(invalid("Audio packet exceeds size limit"));
            }
            let buffer = self.codec.decode(&packet).map_err(media_error)?;
            if buffer.is_empty() {
                continue;
            }
            let format = Format::from_buffer(&buffer, self.valid_bits)
                .ok_or_else(|| invalid("Invalid source layout or sample precision"))?;
            if self
                .format
                .as_ref()
                .is_some_and(|previous| *previous != format)
            {
                return Err(invalid("Source format changed midstream"));
            }
            self.format = Some(format);
            self.offset = 0;
            self.pending = buffer.frames();
            self.failed = false;
            return Ok(true);
        }
        if self.expected_frames.is_some_and(|end| self.frame < end) {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Audio ended before its declared frame count",
            ));
        }
        self.failed = false;
        Ok(false)
    }

    pub(super) fn next_block(&mut self, pcm: &mut Vec<u8>) -> io::Result<Option<Block<'_>>> {
        pcm.clear();
        if !self.refill()? {
            return Ok(None);
        }
        let start_frame = self.frame;
        let frames = self.pending.min(BLOCK_FRAMES);
        self.codec
            .last_decoded()
            .slice(self.offset..self.offset + frames)
            .copy_bytes_to_vec_interleaved(pcm);
        self.advance(frames);
        Ok(Some(Block {
            start_frame,
            frames,
            format: self.format.as_ref().expect("refill set format"),
        }))
    }

    fn advance(&mut self, frames: usize) {
        self.frame += frames as u64;
        self.offset += frames;
        self.pending -= frames;
    }

    pub(super) fn seek(&mut self, path: &Path, target: u64) -> io::Result<()> {
        self.seek_until(path, target, || false)
    }

    pub(super) fn seek_until(
        &mut self,
        path: &Path,
        target: u64,
        cancelled: impl Fn() -> bool,
    ) -> io::Result<()> {
        if self
            .expected_frames
            .is_some_and(|end| target > end || (self.wav && target == end))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Target is beyond the end of the audio",
            ));
        }
        let mut next = Self::open(path, Some(self.track_id))?;
        if self.name != next.name
            || self.track_id != next.track_id
            || self.expected_frames != next.expected_frames
        {
            return Err(invalid("Selected stream changed during seek"));
        }
        if next.wav && target != 0 && next.expected_frames.is_some() {
            next.refill()?;
            let rate = next
                .format
                .as_ref()
                .ok_or_else(|| invalid("No source frames"))?
                .rate;
            if next.time_base == TimeBase::try_from_recip(rate) && next.start_ts.get() == 0 {
                let ts = i64::try_from(target).map_err(|_| invalid("Target timestamp overflow"))?;
                let result = next
                    .reader
                    .seek(
                        SeekMode::Accurate,
                        SeekTo::Timestamp {
                            ts: Timestamp::new(ts),
                            track_id: next.track_id,
                        },
                    )
                    .map_err(media_error)?;
                next.frame = u64::try_from(result.actual_ts.get())
                    .ok()
                    .filter(|frame| *frame <= target && result.track_id == next.track_id)
                    .ok_or_else(|| invalid("Seek did not return a preceding packet"))?;
                next.codec.reset();
                next.pending = 0;
            }
        }
        // shortcut: compressed seeks replay from the start until codec preroll is qualified.
        while next.frame < target {
            if cancelled() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            if !next.refill()? {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Target is beyond the end of the audio",
                ));
            }
            next.advance(
                next.pending
                    .min(usize::try_from(target - next.frame).unwrap_or(usize::MAX)),
            );
        }
        if let (Some(before), Some(after)) = (&self.format, &next.format)
            && before != after
        {
            return Err(invalid("Source format changed during seek"));
        }
        *self = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_seek_rejects_exact_eof_and_beyond_without_changing_position() {
        let path = Path::new("tests/fixtures/wav-bare.bin");
        let mut decoder = Decoder::open(path, None).unwrap();
        let end = decoder.expected_frames.unwrap();
        decoder.seek(path, 1).unwrap();
        for target in [end, end + 1] {
            let error = decoder.seek(path, target).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            assert_eq!(decoder.frame, 1);
        }
    }

    #[test]
    fn failed_compressed_seek_retains_pending_native_block() {
        let path = Path::new("tests/fixtures/mp3-bare.bin");
        let mut decoder = Decoder::open(path, None).unwrap();
        let mut pcm = Vec::new();
        let first = decoder.next_block(&mut pcm).unwrap().unwrap();
        assert_eq!(first.start_frame, 0);
        let expected = first.frames as u64;
        assert_eq!(
            decoder.seek_until(path, 1, || true).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        assert!(decoder.seek(path, 12_000).is_err());
        let next = decoder.next_block(&mut pcm).unwrap().unwrap();
        assert_eq!(next.start_frame, expected);
        assert!(next.frames > 0 && next.frames <= BLOCK_FRAMES);
    }
}
