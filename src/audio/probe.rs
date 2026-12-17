use lofty::file::{AudioFile, FileType, TaggedFile, TaggedFileExt};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use symphonia::core::{
    codecs::audio::well_known::*,
    common::Limit,
    formats::{TrackType, probe::Hint, well_known::*},
    io::{MediaSource, MediaSourceStream},
    meta::MetadataOptions,
};
use symphonia_common::apple::audio::alac::MagicCookie;
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
};

pub(crate) const TAG_LIMIT: usize = 6 << 20;

pub(crate) fn open_file(path: &Path) -> io::Result<(File, u64)> {
    let mut file = File::options()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected a regular media file",
        ));
    }
    let mut header = [0; 10];
    file.read_exact(&mut header)?;
    let mut offset = 0;
    if header.starts_with(b"ID3") {
        let size = header[6..]
            .iter()
            .fold(0usize, |n, b| (n << 7) | *b as usize);
        if size > TAG_LIMIT || header[6..].iter().any(|b| *b >= 128) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid or oversized ID3",
            ));
        }
        offset = size as u64 + 10;
        if offset > meta.len() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Truncated ID3",
            ));
        }
    }
    file.rewind()?;
    Ok((file, offset))
}

// MP4 ilst can ignore MetadataOptions. Seeking must not replenish this budget.
pub(crate) struct Limited {
    reader: io::Take<File>,
    start: u64,
    playback: Option<Arc<AtomicBool>>,
}

impl Limited {
    pub(crate) fn new(mut file: File, budget: u64) -> io::Result<Self> {
        Ok(Self {
            start: file.stream_position()?,
            reader: file.take(budget),
            playback: None,
        })
    }

    pub(crate) fn for_playback(file: File, allow: Arc<AtomicBool>) -> io::Result<Self> {
        let mut source = Self::new(file, LIMIT as u64)?;
        source.playback = Some(allow);
        Ok(source)
    }
}

impl Read for Limited {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self
            .playback
            .as_ref()
            .is_some_and(|allow| allow.load(Ordering::Relaxed))
        {
            return self.reader.get_mut().read(buf);
        }
        if self.reader.limit() == 0 {
            return Err(io::Error::other("Probe limit exceeded"));
        }
        self.reader.read(buf)
    }
}

impl Seek for Limited {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let invalid = || io::Error::from(io::ErrorKind::InvalidInput);
        let from = match from {
            SeekFrom::Start(pos) => {
                SeekFrom::Start(self.start.checked_add(pos).ok_or_else(invalid)?)
            }
            other => other,
        };
        self.reader
            .get_mut()
            .seek(from)?
            .checked_sub(self.start)
            .ok_or_else(invalid)
    }
}

impl MediaSource for Limited {
    fn is_seekable(&self) -> bool {
        true
    }
    fn byte_len(&self) -> Option<u64> {
        self.reader.get_ref().byte_len()?.checked_sub(self.start)
    }
}

#[test]
fn seek_does_not_reset_read_budget() {
    let file = File::open("tests/fixtures/aac-tagged.bin").unwrap();
    let mut reader = Limited::new(file, 8).unwrap();
    reader.read_exact(&mut [0; 8]).unwrap();
    reader.rewind().unwrap();
    assert!(reader.read_exact(&mut [0]).is_err());
}

pub const LIMIT: usize = 4 << 20;
#[derive(Default, Debug)]
pub struct Stream {
    pub codec: &'static str,
    pub container: &'static str,
    pub duration: Option<i64>,
    pub rate: Option<u32>,
    pub channels: Option<u32>,
    pub bits: Option<u32>,
    pub bitrate: Option<i64>,
    pub kind: Option<&'static str>,
    pub issue: Option<&'static str>,
}

pub fn fill(
    file: File,
    adts_lc: bool,
    tagged: &TaggedFile,
    m: &mut Stream,
) -> Result<(), Box<dyn std::error::Error>> {
    let p = tagged.properties();
    let stream = MediaSourceStream::new(
        Box::new(Limited::new(file, LIMIT as u64)?),
        Default::default(),
    );
    let reader = symphonia::default::get_probe().probe(
        &Hint::new(),
        stream,
        Default::default(),
        MetadataOptions::default()
            .limit_tag_bytes(Limit::Maximum(LIMIT))
            .limit_visual_bytes(Limit::Maximum(0)),
    );
    let track = reader
        .as_ref()
        .ok()
        .and_then(|r| r.default_track(TrackType::Audio));
    let params = track.and_then(|t| t.codec_params.as_ref()?.audio());
    if let Some(t) = track {
        m.duration = m.duration.or_else(|| {
            Some((t.time_base?.calc_duration(t.duration?)?.as_secs_f64() * 1000.).round() as i64)
                .filter(|n| *n > 0)
        });
    }
    if let Some(a) = params {
        m.rate = m.rate.or(a.sample_rate);
        m.channels = m
            .channels
            .or_else(|| Some(a.channels.as_ref()?.count() as u32));
    }
    let format = reader.as_ref().ok().map(|r| r.format_info().format);
    let codec = params.map(|a| a.codec);
    (m.container, m.codec) = match (format, codec) {
        (
            Some(FORMAT_ID_WAVE),
            Some(
                CODEC_ID_PCM_U8 | CODEC_ID_PCM_S16LE | CODEC_ID_PCM_S24LE | CODEC_ID_PCM_S32LE
                | CODEC_ID_PCM_F32LE | CODEC_ID_PCM_F64LE,
            ),
        ) => ("WAV", "PCM"),
        (Some(FORMAT_ID_ISOMP4), Some(CODEC_ID_ALAC)) => ("MP4", "ALAC"),
        (Some(FORMAT_ID_ISOMP4), Some(CODEC_ID_AAC)) => ("MP4", "AAC"),
        (Some(FORMAT_ID_ADTS), Some(CODEC_ID_AAC)) => ("ADTS", "AAC"),
        (Some(FORMAT_ID_MP3), Some(CODEC_ID_MP3)) => ("MP3", "MP3"),
        (Some(FORMAT_ID_FLAC), Some(CODEC_ID_FLAC)) => ("FLAC", "FLAC"),
        (Some(FORMAT_ID_OGG), Some(CODEC_ID_VORBIS)) => ("Ogg", "Vorbis"),
        _ if tagged.file_type() == FileType::Opus => ("Ogg", "Opus"),
        _ => {
            m.issue = Some("Unsupported or unreadable stream");
            match tagged.file_type() {
                FileType::Mp4 => ("MP4", "Unknown"),
                FileType::Wav => ("WAV", "Unknown"),
                FileType::Aac => ("ADTS", "AAC"),
                FileType::Vorbis => ("Ogg", "Vorbis"),
                FileType::Flac => ("FLAC", "FLAC"),
                FileType::Mpeg => ("MPEG", "Unknown"),
                _ => return Err("Unsupported stream".into()),
            }
        }
    };
    if m.issue.is_none()
        && !codec.is_some_and(|id| {
            symphonia::default::get_codecs()
                .get_audio_decoder(id)
                .is_some()
        })
    {
        m.issue = Some("No playback decoder");
    }
    if m.codec == "AAC"
        && !(if m.container == "ADTS" {
            adts_lc
        } else {
            params
                .and_then(|a| a.extra_data.as_ref())
                .and_then(|d| d.first())
                .is_some_and(|b| b >> 3 == 2)
        })
    {
        m.issue = Some("Unsupported AAC profile");
    }
    if m.codec == "ALAC" {
        m.bits = params
            .and_then(|a| MagicCookie::read(a.extra_data.as_deref()?).ok())
            .map(|c| u32::from(c.bit_depth));
    } else if matches!(m.codec, "PCM" | "FLAC") {
        m.bits = params
            .and_then(|a| a.bits_per_sample)
            .or(p.bit_depth().map(u32::from))
            .filter(|b| *b > 0);
    }
    Ok(())
}
