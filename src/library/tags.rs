use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use windows::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;

use lofty::config::{GlobalOptions, ParseOptions, apply_global_options};
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::{Accessor, ItemKey, Tag};
use unicode_normalization::UnicodeNormalization;

use crate::audio::probe::{Limited, Stream};

// Allow tag framing and base64 expansion around a 4 MiB picture.
const TAG_LIMIT: usize = 6 << 20;

pub(crate) fn key(value: &str) -> String {
    value
        .nfc()
        .collect::<String>()
        .to_lowercase()
        .nfc()
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Default, Debug)]
pub(crate) struct Media {
    pub title: Option<String>,
    pub artists: Vec<String>,
    pub album_artist: Option<String>,
    pub album: Option<String>,
    pub release: Option<String>,
    pub genres: Vec<String>,
    pub year: Option<u16>,
    pub track: Option<u32>,
    pub disc: Option<u32>,
    pub gain: Option<f64>,
    pub peak: Option<f64>,
    pub album_gain: Option<f64>,
    pub album_peak: Option<f64>,
    pub art_key: Option<String>,
    pub stream: Stream,
}

fn replay(value: &str, peak: bool) -> Option<f64> {
    let value = value.trim();
    let value = if !peak && value.to_ascii_lowercase().ends_with("db") {
        value[..value.len() - 2].trim_end()
    } else {
        value
    };
    value
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && (!peak || *v > 0.0))
}

fn fields(tags: &[&Tag]) -> super::Result<Media> {
    use ItemKey::*;
    let mut remaining = 64 * 1024usize;
    for item in tags.iter().flat_map(|t| t.items()) {
        remaining = remaining
            .checked_sub(32 + item.value().text().map_or(0, str::len))
            .ok_or("Excessive metadata")?;
    }
    let values = |k| {
        tags.iter()
            .map(|t| t.get_strings(k).map(str::trim).filter(|s| !s.is_empty()))
            .find(|v| v.clone().next().is_some())
            .into_iter()
            .flatten()
    };
    let first = |k| values(k).next().map(str::to_owned);
    let many = |k| {
        let mut seen = std::collections::HashSet::new();
        values(k)
            .filter(|s| seen.insert(key(s)))
            .map(str::to_owned)
            .collect()
    };
    Ok(Media {
        title: first(TrackTitle),
        artists: many(TrackArtist),
        album_artist: first(AlbumArtist),
        album: first(AlbumTitle),
        release: first(MusicBrainzReleaseId),
        genres: many(Genre),
        year: tags.iter().find_map(|t| t.date()).map(|d| d.year),
        track: values(TrackNumber).find_map(|s| s.parse().ok()),
        disc: values(DiscNumber).find_map(|s| s.parse().ok()),
        gain: values(ReplayGainTrackGain).find_map(|s| replay(s, false)),
        peak: values(ReplayGainTrackPeak).find_map(|s| replay(s, true)),
        album_gain: values(ReplayGainAlbumGain).find_map(|s| replay(s, false)),
        album_peak: values(ReplayGainAlbumPeak).find_map(|s| replay(s, true)),
        ..Media::default()
    })
}

fn header(file: &mut File) -> super::Result<u64> {
    let mut h = [0; 10];
    file.read_exact(&mut h)?;
    let mut offset = 0;
    if h.starts_with(b"ID3") {
        let size = h[6..].iter().fold(0usize, |n, b| (n << 7) | *b as usize);
        if size > TAG_LIMIT || h[6..].iter().any(|b| *b >= 128) {
            return Err("Invalid or oversized ID3".into());
        }
        if size as u64 + 10 > file.metadata()?.len() {
            return Err("Truncated ID3".into());
        }
        offset = size as u64 + 10;
    }
    file.rewind()?;
    Ok(offset)
}

pub(super) fn open(path: &Path) -> super::Result<(File, u64)> {
    apply_global_options(GlobalOptions::new().allocation_limit(TAG_LIMIT));
    let mut file = File::options()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    let offset = header(&mut file)?;
    Ok((file, offset))
}

pub(super) fn read(path: &Path) -> super::Result<Media> {
    let (mut file, offset) = open(path)?;
    let size = file.metadata()?.len();
    let options = ParseOptions::new().read_cover_art(false);
    let probe = Probe::new(BufReader::new(Limited::new(file.try_clone()?, 8 << 20)?))
        .options(options)
        .guess_file_type()?;
    let mut adts_lc = false;
    let tagged = if probe.file_type() == Some(lofty::file::FileType::Aac) {
        let aac = lofty::aac::AacFile::read_from(&mut probe.into_inner(), options)?;
        adts_lc =
            aac.properties().audio_object_type() == lofty::mp4::AudioObjectType::AacLowComplexity;
        aac.into()
    } else {
        probe.read()?
    };
    let mut tags: Vec<_> = tagged.tags().iter().collect();
    tags.sort_by_key(|t| t.tag_type() != tagged.primary_tag_type());
    let mut media = fields(&tags)?;
    let p = tagged.properties();
    let m = &mut media.stream;
    m.duration = i64::try_from(p.duration().as_millis())
        .ok()
        .filter(|n| *n > 0);
    m.rate = p.sample_rate().filter(|n| *n > 0);
    m.channels = p.channels().filter(|n| *n > 0).map(u32::from);
    // Lofty already handled ID3. Keep Symphonia's budget for the stream.
    file.seek(SeekFrom::Start(offset))?;
    crate::audio::probe::fill(file, adts_lc, &tagged, m)?;
    if m.codec == "Vorbis"
        && let Some(kbps) = p.audio_bitrate().filter(|b| *b > 0)
    {
        m.bitrate = Some(i64::from(kbps) * 1000);
        m.kind = Some("nominal");
    } else if let Some(ms) = m.duration
        && let Some(rate) = size.checked_mul(8000).and_then(|n| i64::try_from(n).ok())
    {
        m.bitrate = Some(rate / ms);
        m.kind = Some("file average");
    }
    Ok(media)
}
