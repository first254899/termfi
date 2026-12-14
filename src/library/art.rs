use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

use lofty::config::ParseOptions;
use lofty::file::TaggedFileExt;
use lofty::picture::PictureType;
use lofty::probe::Probe;
use rusqlite::Connection;
use windows::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
use windows::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;

use super::{Result, scan::reparse, tags};
use crate::app::config::atomic_write_file;
use crate::audio::probe::{LIMIT, Limited};

pub(super) const CAPACITY: i64 = 128 << 20;

fn digest(bytes: &[u8]) -> Result<String> {
    let mut hash = [0; 32];
    // SAFETY: CNG's SHA-256 pseudo-handle needs no key and writes 32 bytes.
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, bytes, &mut hash).ok()? };
    Ok(hash.iter().map(|b| format!("{b:02x}")).collect())
}

fn key(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

// Check the encoded envelope only. Never allocate from pixel dimensions.
fn png(mut data: &[u8]) -> Option<()> {
    data = data.strip_prefix(b"\x89PNG\r\n\x1a\n")?;
    if !data.starts_with(b"\0\0\0\rIHDR") || data.get(8..16)?.as_chunks::<4>().0.contains(&[0; 4]) {
        return None;
    }
    let mut pixels = false;
    loop {
        let len = u32::from_be_bytes(data.get(..4)?.try_into().ok()?) as usize;
        let chunk = data.get(4..8 + len)?;
        if data.get(8 + len..12 + len)? != crc32fast::hash(chunk).to_be_bytes() {
            return None;
        }
        data = &data[12 + len..];
        match &chunk[..4] {
            b"IDAT" => pixels |= len > 0,
            b"IEND" => return (pixels && len == 0 && data.is_empty()).then_some(()),
            _ => {}
        }
    }
}

fn jpeg(mut data: &[u8]) -> Option<()> {
    data = data.strip_prefix(b"\xff\xd8")?.strip_suffix(b"\xff\xd9")?;
    let mut frame = false;
    loop {
        data = data.strip_prefix(&[0xff])?;
        while data.first() == Some(&0xff) {
            data = &data[1..];
        }
        let (&marker, rest) = data.split_first()?;
        let len = u16::from_be_bytes(rest.get(..2)?.try_into().ok()?) as usize;
        let segment = rest.get(2..len)?;
        data = &rest[len..];
        match marker {
            0xc0..=0xc3 => {
                frame = segment.len() == 6 + 3 * *segment.get(5)? as usize
                    && segment[5] != 0
                    && segment[1..3] != [0; 2]
                    && segment[3..5] != [0; 2];
            }
            0xda => {
                return (frame
                    && !data.is_empty()
                    && *segment.first()? != 0
                    && segment.len() == 4 + 2 * segment[0] as usize)
                    .then_some(());
            }
            _ => {}
        }
    }
}

fn valid(data: &[u8]) -> bool {
    data.len() <= LIMIT && (png(data).is_some() || jpeg(data).is_some())
}

fn directory(dir: &Path) -> bool {
    fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir() && !reparse(&m))
}

pub(super) fn intact(dir: &Path, name: &str) -> bool {
    if !key(name) || !directory(dir) {
        return false;
    }
    let check = || -> Result<bool> {
        let file = File::options()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(dir.join(name))?;
        let meta = file.metadata()?;
        if !meta.is_file() || reparse(&meta) || meta.len() > LIMIT as u64 {
            return Ok(false);
        }
        let mut data = vec![0; meta.len() as usize];
        (&file).read_exact(&mut data)?;
        Ok(valid(&data) && digest(&data)? == name)
    };
    check().unwrap_or(false)
}

fn extract(path: &Path, dir: &Path) -> Result<String> {
    let (file, _) = tags::open(path)?;
    let reader = Limited::new(file, 8 << 20)?;
    let tagged = Probe::new(BufReader::new(reader))
        .options(ParseOptions::new().read_properties(false))
        .guess_file_type()?
        .read()?;
    let picture = tagged
        .tags()
        .iter()
        .flat_map(|tag| tag.pictures())
        .filter(|p| valid(p.data()))
        .min_by_key(|p| p.pic_type() != PictureType::CoverFront)
        .ok_or("No supported cover")?;
    let name = digest(picture.data())?;
    if !directory(dir) {
        fs::create_dir(dir)?;
    }
    if !intact(dir, &name) {
        atomic_write_file(&dir.join(&name), picture.data())?;
    }
    Ok(name)
}

pub(super) fn cache(path: &Path, dir: &Path) -> Option<String> {
    std::panic::catch_unwind(|| extract(path, dir).ok())
        .ok()
        .flatten()
}

// Spill the cache inventory to a private temporary DB, keeping the catalog read-only.
pub(super) fn prune(db: &Connection, dir: &Path, capacity: i64) -> Result<()> {
    if !directory(dir) {
        return Ok(());
    }
    let mut inventory = Connection::open("")?;
    let files = inventory.transaction()?;
    files.execute_batch("CREATE TABLE cache(key TEXT PRIMARY KEY, accessed INTEGER, size INTEGER, live INTEGER DEFAULT 0) WITHOUT ROWID")?;
    for item in fs::read_dir(dir)? {
        let entry = item?;
        let meta = entry.metadata()?;
        if reparse(&meta) || !meta.is_file() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if key(name) {
            let accessed = i64::try_from(meta.last_access_time())?;
            files
                .prepare_cached("INSERT INTO cache(key,accessed,size) VALUES(?,?,?)")?
                .execute((name, accessed, i64::try_from(meta.len())?))?;
        } else if name
            .strip_prefix(".termfi.tmp.")
            .and_then(|s| s.split_once('.'))
            .is_some_and(|(pid, seq)| pid.parse::<u32>().is_ok() && seq.parse::<u64>().is_ok())
        {
            let _ = fs::remove_file(entry.path());
        }
    }
    let mut tracks = db.prepare("SELECT art_key FROM tracks WHERE length(art_key)=64")?;
    for name in tracks.query_map([], |row| row.get::<_, String>(0))? {
        files
            .prepare_cached("UPDATE cache SET live=1 WHERE key=?")?
            .execute([name?])?;
    }
    let mut total: i64 =
        files.query_row("SELECT coalesce(sum(size),0) FROM cache", [], |r| r.get(0))?;
    let mut stmt = files.prepare("SELECT key,size,live FROM cache ORDER BY live,accessed,key")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        if total <= capacity && row.get::<_, bool>(2)? {
            break;
        }
        if fs::remove_file(dir.join(row.get::<_, String>(0)?)).is_ok() {
            total -= row.get::<_, i64>(1)?;
        }
    }
    Ok(())
}
