use std::collections::{HashSet, VecDeque};
use std::error::Error;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::{self, JoinHandle};

use rusqlite::{ErrorCode, OptionalExtension, Transaction, TransactionBehavior};

use super::migrate::{
    BackupReport, HealthStatus, IntegrityMode, check_catalog_health, create_verified_backup,
    preserve_damaged_catalog, rebuild_fts_indexes, reconcile_interrupted_restore,
};
use super::{Catalog, CatalogError};

use crate::audio::probe::Stream;
use crate::library::identity::{DIGEST_LEN, Digest, Snapshot};
use crate::library::scan::{blob, decode};
use crate::library::tags::{Media, key};

fn release_key(media: &Media, album: &str, root: i64, parent: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let mut append = |bytes: &[u8]| {
        write!(out, "{:08x}", bytes.len()).unwrap();
        for byte in bytes {
            write!(out, "{byte:02x}").unwrap();
        }
    };
    if let Some(id) = media.release.as_ref().filter(|s| {
        s.len() == 36
            && s.bytes().enumerate().all(|(i, b)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    b == b'-'
                } else {
                    b.is_ascii_hexdigit()
                }
            })
    }) {
        append(id.to_ascii_lowercase().as_bytes());
    } else {
        append(album.as_bytes());
        if let Some(name) = &media.album_artist {
            append(key(name).as_bytes());
        } else {
            append(&root.to_le_bytes());
            append(parent);
        }
    }
    out
}

fn artist(tx: &Transaction, name: &str) -> rusqlite::Result<i64> {
    tx.prepare_cached("INSERT INTO artists(name,name_key) VALUES(?,?) ON CONFLICT(name_key) DO UPDATE SET name=artists.name RETURNING id")?
        .query_row((name,key(name)), |r|r.get(0))
}

pub(crate) fn index_track(
    tx: &Transaction,
    track: i64,
    root: i64,
    parent: &[u8],
    stem: &str,
    parsed: Result<&Media, &str>,
) -> rusqlite::Result<()> {
    let m = match parsed {
        Ok(media) => media,
        Err(issue) => {
            tx.execute("UPDATE tracks SET play_issue=? WHERE id=?", (issue, track))?;
            tx.execute(
                "INSERT INTO search_docs(track_id,body) VALUES(?,?) ON CONFLICT DO NOTHING",
                (track, format!("{0}\n{0}", key(stem))),
            )?;
            return Ok(());
        }
    };
    let title = m.title.as_deref().unwrap_or(stem);
    let mut album_title = m.album.clone();
    let mut album_artist = m.album_artist.clone();
    let album: Option<i64> = if let Some(name) = &m.album {
        let normalized = key(name);
        let release = release_key(m, &normalized, root, parent);
        // A shared release has one display credit. Keep its existing documents consistent.
        let shared = tx.prepare_cached(
            "SELECT a.id,a.title,r.name FROM albums a LEFT JOIN artists r ON r.id=a.album_artist_id
             WHERE release_key=? AND EXISTS(SELECT 1 FROM tracks WHERE album_id=a.id AND id<>?)"
        )?.query_row((&release, track),|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        if let Some((id, title, credit)) = shared {
            album_title = Some(title);
            album_artist = credit;
            Some(id)
        } else {
            let credit = album_artist.as_deref().map(|a| artist(tx, a)).transpose()?;
            Some(tx.prepare_cached("INSERT INTO albums(title,title_key,release_key,album_artist_id) VALUES(?,?,?,?)
                ON CONFLICT(release_key) DO UPDATE SET title=excluded.title,title_key=excluded.title_key,
                album_artist_id=excluded.album_artist_id RETURNING id")?
                .query_row((name,normalized,release,credit),|r|r.get(0))?)
        }
    } else {
        None
    };
    tx.prepare_cached("UPDATE tracks SET title=?,title_key=?,album_id=?,year=?,track_no=?,disc_no=?,
        duration_ms=?,codec=?,container=?,bitrate_bps=?,rate_hz=?,valid_bits=?,channels=?,bitrate_kind=?,
        track_gain_db=?,album_gain_db=?,track_peak=?,album_peak=?,art_key=?,play_issue=? WHERE id=?")?
        .execute(rusqlite::params![title,key(title),album,m.year,m.track,m.disc,m.stream.duration,m.stream.codec,m.stream.container,
        m.stream.bitrate,m.stream.rate,m.stream.bits,m.stream.channels,m.stream.kind,m.gain,m.album_gain,m.peak,m.album_peak,m.art_key,m.stream.issue,track])?;
    tx.execute("DELETE FROM track_artists WHERE track_id=?", [track])?;
    tx.execute("DELETE FROM track_genres WHERE track_id=?", [track])?;
    for (pos, name) in m.artists.iter().enumerate() {
        tx.prepare_cached("INSERT INTO track_artists VALUES(?,?,?)")?
            .execute((track, artist(tx, name)?, pos as i64))?;
    }
    for name in &m.genres {
        let id:i64=tx.prepare_cached("INSERT INTO genres(name,name_key) VALUES(?,?) ON CONFLICT(name_key) DO UPDATE SET name=genres.name RETURNING id")?
            .query_row((name,key(name)), |r|r.get(0))?;
        tx.prepare_cached("INSERT INTO track_genres VALUES(?,?)")?
            .execute((track, id))?;
    }
    let body = std::iter::once(title)
        .chain(
            m.artists
                .iter()
                .chain(&album_artist)
                .chain(&album_title)
                .chain(&m.genres)
                .map(String::as_str),
        )
        .chain([stem])
        .map(key)
        .collect::<Vec<_>>()
        .join("\n");
    tx.prepare_cached("INSERT INTO search_docs(track_id,body) VALUES(?,?) ON CONFLICT(track_id) DO UPDATE SET body=excluded.body")?.execute((track,body))?;
    Ok(())
}

fn ensure_identity_stage(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS identity_stage(
            id INTEGER PRIMARY KEY,
            root_id INTEGER NOT NULL,
            generation INTEGER NOT NULL,
            rel BLOB NOT NULL,
            volume BLOB NOT NULL,
            file_id BLOB NOT NULL,
            birth_ticks INTEGER NOT NULL,
            size INTEGER NOT NULL,
            mtime_ticks INTEGER NOT NULL,
            digest BLOB,
            ok INTEGER NOT NULL,
            issue TEXT NOT NULL DEFAULT '',
            title TEXT,
            album_artist TEXT,
            album TEXT,
            release TEXT,
            year INTEGER,
            track_no INTEGER,
            disc_no INTEGER,
            track_gain REAL,
            track_peak REAL,
            album_gain REAL,
            album_peak REAL,
            art_key TEXT,
            codec TEXT NOT NULL DEFAULT '',
            container TEXT NOT NULL DEFAULT '',
            duration_ms INTEGER,
            rate_hz INTEGER,
            channels INTEGER,
            valid_bits INTEGER,
            bitrate_bps INTEGER,
            bitrate_kind TEXT,
            stream_issue TEXT,
            UNIQUE(root_id, generation, rel)
        );
        CREATE INDEX IF NOT EXISTS temp.stage_digest ON identity_stage(size,digest);
        CREATE INDEX IF NOT EXISTS temp.stage_file ON identity_stage(volume,file_id);
        CREATE TEMP TABLE IF NOT EXISTS identity_stage_artists(
            stage_id INTEGER NOT NULL,
            pos INTEGER NOT NULL,
            name TEXT NOT NULL,
            PRIMARY KEY(stage_id, pos)
        );
        CREATE TEMP TABLE IF NOT EXISTS identity_stage_genres(
            stage_id INTEGER NOT NULL,
            pos INTEGER NOT NULL,
            name TEXT NOT NULL,
            PRIMARY KEY(stage_id, pos)
        );",
    )
}

pub(crate) fn clear_identity_stage_all(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    ensure_identity_stage(tx)?;
    tx.execute_batch(
        "DELETE FROM identity_stage_artists;
         DELETE FROM identity_stage_genres;
         DELETE FROM identity_stage;",
    )
}

pub(crate) fn stage_observation(
    tx: &Transaction<'_>,
    root: i64,
    generation: i64,
    snapshot: &Snapshot,
    digest: Option<&Digest>,
    parsed: &Result<Media, String>,
) -> rusqlite::Result<()> {
    ensure_identity_stage(tx)?;
    let (volume, file_id) = snapshot.key.split_at(8);
    let media = parsed.as_ref().ok();
    tx.execute(
        "INSERT INTO identity_stage(
            root_id, generation, rel, volume, file_id, birth_ticks, size, mtime_ticks, digest,
            ok, issue, title, album_artist, album, release, year, track_no, disc_no,
            track_gain, track_peak, album_gain, album_peak, art_key, codec, container,
            duration_ms, rate_hz, channels, valid_bits, bitrate_bps, bitrate_kind, stream_issue)
         VALUES (
            :root, :generation, :rel, :volume, :file_id, :birth_ticks, :size, :mtime_ticks, :digest,
            :ok, :issue, :title, :album_artist, :album, :release, :year, :track_no, :disc_no,
            :track_gain, :track_peak, :album_gain, :album_peak, :art_key, :codec, :container,
            :duration_ms, :rate_hz, :channels, :valid_bits, :bitrate_bps, :bitrate_kind, :stream_issue)",
        rusqlite::named_params! {
            ":root": root,
            ":generation": generation,
            ":rel": blob(&snapshot.rel),
            ":volume": volume,
            ":file_id": file_id,
            ":birth_ticks": snapshot.birth,
            ":size": snapshot.size,
            ":mtime_ticks": snapshot.modified,
            ":digest": digest.map(|digest| digest.as_slice()),
            ":ok": media.is_some(),
            ":issue": parsed.as_ref().err().map(String::as_str).unwrap_or(""),
            ":title": media.and_then(|media| media.title.as_deref()),
            ":album_artist": media.and_then(|media| media.album_artist.as_deref()),
            ":album": media.and_then(|media| media.album.as_deref()),
            ":release": media.and_then(|media| media.release.as_deref()),
            ":year": media.and_then(|media| media.year).map(i64::from),
            ":track_no": media.and_then(|media| media.track).map(i64::from),
            ":disc_no": media.and_then(|media| media.disc).map(i64::from),
            ":track_gain": media.and_then(|media| media.gain),
            ":track_peak": media.and_then(|media| media.peak),
            ":album_gain": media.and_then(|media| media.album_gain),
            ":album_peak": media.and_then(|media| media.album_peak),
            ":art_key": media.and_then(|media| media.art_key.as_deref()),
            ":codec": media.map(|media| media.stream.codec).unwrap_or(""),
            ":container": media.map(|media| media.stream.container).unwrap_or(""),
            ":duration_ms": media.and_then(|media| media.stream.duration),
            ":rate_hz": media.and_then(|media| media.stream.rate).map(i64::from),
            ":channels": media.and_then(|media| media.stream.channels).map(i64::from),
            ":valid_bits": media.and_then(|media| media.stream.bits).map(i64::from),
            ":bitrate_bps": media.and_then(|media| media.stream.bitrate),
            ":bitrate_kind": media.and_then(|media| media.stream.kind),
            ":stream_issue": media.and_then(|media| media.stream.issue),
        },
    )?;
    if let Ok(media) = parsed {
        let stage_id = tx.last_insert_rowid();
        for (pos, name) in media.artists.iter().enumerate() {
            tx.prepare_cached(
                "INSERT INTO identity_stage_artists(stage_id,pos,name) VALUES(?,?,?)",
            )?
            .execute((stage_id, pos as i64, name.as_str()))?;
        }
        for (pos, name) in media.genres.iter().enumerate() {
            tx.prepare_cached(
                "INSERT INTO identity_stage_genres(stage_id,pos,name) VALUES(?,?,?)",
            )?
            .execute((stage_id, pos as i64, name.as_str()))?;
        }
    }
    Ok(())
}

struct StageRow {
    id: i64,
    rel: Vec<u8>,
    parent: Vec<u8>,
    stem: String,
    volume: Vec<u8>,
    file_id: Vec<u8>,
    birth: i64,
    size: i64,
    modified: i64,
    digest: Option<Digest>,
    parsed: Result<Media, String>,
}

fn digest_from_blob(bytes: Option<Vec<u8>>) -> Option<Digest> {
    let bytes = bytes?;
    if bytes.len() != DIGEST_LEN {
        return None;
    }
    let mut digest = [0u8; DIGEST_LEN];
    digest.copy_from_slice(&bytes);
    Some(digest)
}

fn static_codec(value: &str) -> &'static str {
    match value {
        "MP3" => "MP3",
        "FLAC" => "FLAC",
        "PCM" => "PCM",
        "AAC" => "AAC",
        "ALAC" => "ALAC",
        "Vorbis" => "Vorbis",
        "Opus" => "Opus",
        "Unknown" => "Unknown",
        _ => "",
    }
}

fn static_container(value: &str) -> &'static str {
    match value {
        "WAV" => "WAV",
        "MP4" => "MP4",
        "ADTS" => "ADTS",
        "MP3" => "MP3",
        "FLAC" => "FLAC",
        "Ogg" => "Ogg",
        "MPEG" => "MPEG",
        _ => "",
    }
}

fn static_bitrate_kind(value: &str) -> Option<&'static str> {
    match value {
        "nominal" => Some("nominal"),
        "file average" => Some("file average"),
        _ => None,
    }
}

fn static_stream_issue(value: &str) -> Option<&'static str> {
    match value {
        "Unsupported or unreadable stream" => Some("Unsupported or unreadable stream"),
        "No playback decoder" => Some("No playback decoder"),
        "Unsupported AAC profile" => Some("Unsupported AAC profile"),
        _ => None,
    }
}

fn load_staged(
    tx: &Transaction<'_>,
    after: i64,
    root: i64,
    generation: i64,
) -> rusqlite::Result<Vec<StageRow>> {
    ensure_identity_stage(tx)?;
    let mut staged = Vec::new();
    {
        let mut stmt = tx.prepare(
            "SELECT id, rel, volume, file_id, birth_ticks, size, mtime_ticks, digest,
                ok, issue, title, album_artist, album, release, year, track_no, disc_no,
                track_gain, track_peak, album_gain, album_peak, art_key, codec, container,
                duration_ms, rate_hz, channels, valid_bits, bitrate_bps, bitrate_kind, stream_issue
             FROM identity_stage WHERE root_id=?1 AND generation=?2 AND id>?3 ORDER BY id LIMIT 32",
        )?;
        let mut rows = stmt.query((root, generation, after))?;
        while let Some(row) = rows.next()? {
            let rel_blob: Vec<u8> = row.get("rel")?;
            let rel = decode(&rel_blob).map_err(|_| rusqlite::Error::InvalidQuery)?;
            let parent = blob(rel.parent().unwrap_or(std::path::Path::new("")));
            let stem = rel
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let digest = digest_from_blob(row.get("digest")?);
            let ok: bool = row.get("ok")?;
            let parsed = if ok {
                let codec: String = row.get("codec")?;
                let container: String = row.get("container")?;
                let bitrate_kind: Option<String> = row.get("bitrate_kind")?;
                let stream_issue: Option<String> = row.get("stream_issue")?;
                Ok(Media {
                    title: row.get("title")?,
                    artists: Vec::new(),
                    album_artist: row.get("album_artist")?,
                    album: row.get("album")?,
                    release: row.get("release")?,
                    genres: Vec::new(),
                    year: row.get::<_, Option<i64>>("year")?.map(|v| v as u16),
                    track: row.get::<_, Option<i64>>("track_no")?.map(|v| v as u32),
                    disc: row.get::<_, Option<i64>>("disc_no")?.map(|v| v as u32),
                    gain: row.get("track_gain")?,
                    peak: row.get("track_peak")?,
                    album_gain: row.get("album_gain")?,
                    album_peak: row.get("album_peak")?,
                    art_key: row.get("art_key")?,
                    stream: Stream {
                        codec: static_codec(&codec),
                        container: static_container(&container),
                        duration: row.get("duration_ms")?,
                        rate: row.get::<_, Option<i64>>("rate_hz")?.map(|v| v as u32),
                        channels: row.get::<_, Option<i64>>("channels")?.map(|v| v as u32),
                        bits: row.get::<_, Option<i64>>("valid_bits")?.map(|v| v as u32),
                        bitrate: row.get("bitrate_bps")?,
                        kind: bitrate_kind.as_deref().and_then(static_bitrate_kind),
                        issue: stream_issue.as_deref().and_then(static_stream_issue),
                    },
                })
            } else {
                Err(row.get::<_, Option<String>>("issue")?.unwrap_or_default())
            };
            staged.push(StageRow {
                id: row.get("id")?,
                rel: rel_blob,
                parent,
                stem,
                volume: row.get("volume")?,
                file_id: row.get("file_id")?,
                birth: row.get("birth_ticks")?,
                size: row.get("size")?,
                modified: row.get("mtime_ticks")?,
                digest,
                parsed,
            });
        }
    }
    let mut artist_stmt =
        tx.prepare("SELECT name FROM identity_stage_artists WHERE stage_id=? ORDER BY pos")?;
    let mut genre_stmt =
        tx.prepare("SELECT name FROM identity_stage_genres WHERE stage_id=? ORDER BY pos")?;
    for row in &mut staged {
        if let Ok(media) = &mut row.parsed {
            media.artists = artist_stmt
                .query_map([row.id], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            media.genres = genre_stmt
                .query_map([row.id], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
        }
    }
    Ok(staged)
}

pub(crate) struct IdentityCandidate {
    pub location_id: i64,
    pub root_id: i64,
    pub rel: Vec<u8>,
    pub root_path: Vec<u8>,
    pub root_volume: Option<Vec<u8>>,
}

pub(crate) fn identity_candidates(
    tx: &Transaction<'_>,
    root: i64,
    generation: i64,
) -> rusqlite::Result<Vec<IdentityCandidate>> {
    ensure_identity_stage(tx)?;
    let mut stmt = tx.prepare(
        "SELECT DISTINCT l.id, l.root_id, l.rel, r.path, r.volume
         FROM identity_stage s
         JOIN locations l ON l.state <> 'retired'
            AND ((l.volume=s.volume AND l.file_id=s.file_id)
                 OR (l.digest IS NOT NULL AND l.size=s.size AND l.digest=s.digest))
         JOIN roots r ON r.id=l.root_id
         WHERE s.root_id=?1 AND s.generation=?2 AND r.state='online'
         ORDER BY l.id",
    )?;
    let rows = stmt.query_map((root, generation), |row| {
        Ok(IdentityCandidate {
            location_id: row.get(0)?,
            root_id: row.get(1)?,
            rel: row.get(2)?,
            root_path: row.get(3)?,
            root_volume: row.get(4)?,
        })
    })?;
    rows.collect()
}

fn rebind_staged(
    tx: &Transaction<'_>,
    location: i64,
    track: i64,
    root: i64,
    generation: i64,
    row: &StageRow,
) -> rusqlite::Result<()> {
    tx.prepare_cached(
        "UPDATE locations SET root_id=?1, rel=?2, parent=?3, volume=?4, file_id=?5,
            birth_ticks=?6, size=?7, mtime_ticks=?8, digest=?9, seen_gen=?10, state='present'
         WHERE id=?11",
    )?
    .execute(rusqlite::params![
        root,
        row.rel,
        row.parent,
        row.volume,
        row.file_id,
        row.birth,
        row.size,
        row.modified,
        row.digest.as_ref().map(|digest| digest.as_slice()),
        generation,
        location,
    ])?;
    index_track(
        tx,
        track,
        root,
        &row.parent,
        &row.stem,
        row.parsed.as_ref().map_err(String::as_str),
    )
}

fn create_staged_track(
    tx: &Transaction<'_>,
    root: i64,
    generation: i64,
    row: &StageRow,
) -> rusqlite::Result<()> {
    tx.prepare_cached("INSERT INTO tracks(title,title_key) VALUES(?,?)")?
        .execute((row.stem.as_str(), key(&row.stem)))?;
    let track = tx.last_insert_rowid();
    tx.prepare_cached(
        "INSERT INTO locations(track_id, root_id, rel, parent, volume, file_id, birth_ticks,
            size, mtime_ticks, digest, seen_gen, state)
         VALUES (?,?,?,?,?,?,?,?,?,?,?,'present')",
    )?
    .execute(rusqlite::params![
        track,
        root,
        row.rel,
        row.parent,
        row.volume,
        row.file_id,
        row.birth,
        row.size,
        row.modified,
        row.digest.as_ref().map(|digest| digest.as_slice()),
        generation,
    ])?;
    index_track(
        tx,
        track,
        root,
        &row.parent,
        &row.stem,
        row.parsed.as_ref().map_err(String::as_str),
    )
}

pub(crate) fn staged_snapshots(
    tx: &Transaction<'_>,
    root: i64,
    generation: i64,
    after: i64,
) -> rusqlite::Result<Vec<(i64, Snapshot)>> {
    let mut stmt = tx.prepare_cached(
        "SELECT id,rel,volume,file_id,birth_ticks,size,mtime_ticks FROM identity_stage
         WHERE root_id=? AND generation=? AND id>? ORDER BY id LIMIT 128",
    )?;
    stmt.query_map((root, generation, after), |row| {
        let mut key = [0; 24];
        key[..8].copy_from_slice(&row.get::<_, [u8; 8]>(2)?);
        key[8..].copy_from_slice(&row.get::<_, [u8; 16]>(3)?);
        Ok((
            row.get(0)?,
            Snapshot {
                rel: decode(row.get_ref(1)?.as_blob()?)
                    .map_err(|_| rusqlite::Error::InvalidQuery)?,
                key,
                birth: row.get(4)?,
                size: row.get(5)?,
                modified: row.get(6)?,
            },
        ))
    })?
    .collect()
}

pub(crate) fn reconcile_staged(
    tx: &Transaction<'_>,
    root: i64,
    generation: i64,
    confirmed_absent: &HashSet<i64>,
    cancel: &std::sync::atomic::AtomicBool,
) -> rusqlite::Result<()> {
    // Retire replacements only in the transaction that publishes their successors.
    tx.execute(
        "UPDATE locations SET state='retired' WHERE root_id=?1 AND state<>'retired'
         AND rel IN (SELECT rel FROM identity_stage WHERE root_id=?1 AND generation=?2)",
        (root, generation),
    )?;
    let mut ids = tx.prepare(
        "SELECT l.id,l.track_id,l.birth_ticks FROM locations l JOIN roots r ON r.id=l.root_id
         WHERE l.state<>'retired' AND r.state='online' AND l.volume=?1 AND l.file_id=?2 LIMIT 2",
    )?;
    let mut digests = tx.prepare(
        "SELECT l.id,l.track_id,NOT EXISTS(
            SELECT 1 FROM identity_stage s WHERE s.volume=l.volume AND s.file_id=l.file_id
         ) FROM locations l JOIN roots r ON r.id=l.root_id
         WHERE l.state<>'retired' AND r.state='online' AND l.size=?1 AND l.digest=?2 LIMIT 2",
    )?;
    let mut unique_id = tx.prepare(
        "SELECT NOT EXISTS(SELECT 1 FROM identity_stage WHERE volume=? AND file_id=? AND id<>?)",
    )?;
    let mut unique_digest = tx.prepare(
        "SELECT NOT EXISTS(SELECT 1 FROM identity_stage WHERE size=? AND digest=? AND id<>?)",
    )?;
    let mut after = 0;
    let mut consumed = HashSet::new();
    loop {
        let staged = load_staged(tx, after, root, generation)?;
        if staged.is_empty() {
            return Ok(());
        }
        for row in staged {
            if cancel.load(Ordering::Acquire) {
                return Ok(()); // The caller rolls back the entire sweep savepoint.
            }
            after = row.id;
            let mut matches = ids.query((&row.volume, &row.file_id))?;
            let candidate: Option<(i64, i64)> = if let Some(found) = matches.next()? {
                let pair = (found.get(0)?, found.get(1)?);
                let birth = found.get::<_, Option<i64>>(2)?;
                (birth == Some(row.birth)
                    && matches.next()?.is_none()
                    && unique_id.query_row((&row.volume, &row.file_id, row.id), |r| r.get(0))?)
                .then_some(pair)
            } else if let Some(hash) = &row.digest {
                let mut by_hash = digests.query((row.size, hash.as_slice()))?;
                if let Some(found) = by_hash.next()? {
                    let pair = (found.get(0)?, found.get(1)?);
                    // A staged rename can have new bytes. Reserve its ID before matching copies.
                    (found.get::<_, bool>(2)?
                        && by_hash.next()?.is_none()
                        && unique_digest
                            .query_row((row.size, hash.as_slice(), row.id), |r| r.get(0))?)
                    .then_some(pair)
                } else {
                    None
                }
            } else {
                None
            };
            drop(matches);
            if let Some((location, track)) = candidate
                && confirmed_absent.contains(&location)
                && consumed.insert(location)
            {
                rebind_staged(tx, location, track, root, generation, &row)?;
            } else {
                create_staged_track(tx, root, generation, &row)?;
            }
        }
    }
}

pub(crate) fn relink_tracks(
    tx: &Transaction<'_>,
    historical_track: i64,
    provisional_track: i64,
) -> rusqlite::Result<()> {
    if historical_track == provisional_track {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let historical_exists: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM tracks WHERE id=?)",
        [historical_track],
        |row| row.get(0),
    )?;
    let provisional_exists: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM tracks WHERE id=?)",
        [provisional_track],
        |row| row.get(0),
    )?;
    if !historical_exists || !provisional_exists {
        return Err(rusqlite::Error::QueryReturnedNoRows);
    }
    struct LocationData {
        root_id: i64,
        rel: Vec<u8>,
        parent: Vec<u8>,
        volume: Option<Vec<u8>>,
        file_id: Option<Vec<u8>>,
        birth_ticks: Option<i64>,
        size: i64,
        mtime_ticks: i64,
        digest: Option<Vec<u8>>,
        seen_gen: i64,
    }
    let provisional_location = tx
        .query_row(
            "SELECT root_id, rel, parent, volume, file_id, birth_ticks, size, mtime_ticks,
                digest, seen_gen, state
             FROM locations WHERE track_id=? ORDER BY state='present' DESC, id LIMIT 1",
            [provisional_track],
            |row| {
                let state: String = row.get(10)?;
                if state == "present" {
                    Ok(LocationData {
                        root_id: row.get(0)?,
                        rel: row.get(1)?,
                        parent: row.get(2)?,
                        volume: row.get(3)?,
                        file_id: row.get(4)?,
                        birth_ticks: row.get(5)?,
                        size: row.get(6)?,
                        mtime_ticks: row.get(7)?,
                        digest: row.get(8)?,
                        seen_gen: row.get(9)?,
                    })
                } else {
                    Err(rusqlite::Error::QueryReturnedNoRows)
                }
            },
        )
        .optional()?
        .ok_or(rusqlite::Error::QueryReturnedNoRows)?;
    let historical_location: Option<i64> = tx
        .query_row(
            "SELECT id FROM locations WHERE track_id=? ORDER BY state='retired', id LIMIT 1",
            [historical_track],
            |row| row.get(0),
        )
        .optional()?;

    let favorite_added: Option<i64> = tx
        .query_row(
            "SELECT added_ms FROM favorites WHERE track_id=?",
            [provisional_track],
            |row| row.get(0),
        )
        .optional()?;
    let provisional_stats: Option<(i64, i64, Option<i64>)> = tx
        .query_row(
            "SELECT plays, skips, last_play_ms FROM stats WHERE track_id=?",
            [provisional_track],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let provisional_doc: Option<String> = tx
        .query_row(
            "SELECT body FROM search_docs WHERE track_id=?",
            [provisional_track],
            |row| row.get(0),
        )
        .optional()?;

    tx.execute(
        "DELETE FROM locations WHERE track_id=?",
        [provisional_track],
    )?;
    if let Some(location_id) = historical_location {
        tx.execute(
            "UPDATE locations SET root_id=?1, rel=?2, parent=?3, volume=?4, file_id=?5,
                birth_ticks=?6, size=?7, mtime_ticks=?8, digest=?9, seen_gen=?10, state='present'
             WHERE id=?11",
            rusqlite::params![
                provisional_location.root_id,
                provisional_location.rel,
                provisional_location.parent,
                provisional_location.volume,
                provisional_location.file_id,
                provisional_location.birth_ticks,
                provisional_location.size,
                provisional_location.mtime_ticks,
                provisional_location.digest,
                provisional_location.seen_gen,
                location_id,
            ],
        )?;
    } else {
        tx.execute(
            "INSERT INTO locations(track_id, root_id, rel, parent, volume, file_id, birth_ticks,
                size, mtime_ticks, digest, seen_gen, state)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,'present')",
            rusqlite::params![
                historical_track,
                provisional_location.root_id,
                provisional_location.rel,
                provisional_location.parent,
                provisional_location.volume,
                provisional_location.file_id,
                provisional_location.birth_ticks,
                provisional_location.size,
                provisional_location.mtime_ticks,
                provisional_location.digest,
                provisional_location.seen_gen,
            ],
        )?;
    }

    tx.execute(
        "UPDATE tracks SET
            (title, title_key, album_id, year, track_no, disc_no, duration_ms, codec, container,
             bitrate_bps, rate_hz, valid_bits, channels, bitrate_kind, art_key, track_gain_db,
             album_gain_db, track_peak, album_peak, play_issue) =
            (SELECT title, title_key, album_id, year, track_no, disc_no, duration_ms, codec,
                    container, bitrate_bps, rate_hz, valid_bits, channels, bitrate_kind, art_key,
                    track_gain_db, album_gain_db, track_peak, album_peak, play_issue
             FROM tracks WHERE id=?2)
         WHERE id=?1",
        (historical_track, provisional_track),
    )?;

    tx.execute(
        "UPDATE history SET track_id=?1 WHERE track_id=?2",
        (historical_track, provisional_track),
    )?;
    // play_token is unique across tracks. Equal timestamps can represent separate plays.
    if let Some(added_ms) = favorite_added {
        tx.execute(
            "INSERT INTO favorites(track_id, added_ms) VALUES (?1, ?2)
             ON CONFLICT(track_id) DO UPDATE SET added_ms=MIN(favorites.added_ms, excluded.added_ms)",
            (historical_track, added_ms),
        )?;
    }
    tx.execute(
        "DELETE FROM favorites WHERE track_id=?",
        [provisional_track],
    )?;
    tx.execute(
        "UPDATE playlist_tracks SET track_id=?1 WHERE track_id=?2",
        (historical_track, provisional_track),
    )?;
    if tx.execute(
        "UPDATE queue_entries SET track_id=?1 WHERE track_id=?2",
        (historical_track, provisional_track),
    )? > 0
    {
        tx.execute("UPDATE session SET revision=revision+1 WHERE id=1", [])?;
    }
    tx.execute(
        "UPDATE shuffle_history SET track_id=?1 WHERE track_id=?2",
        (historical_track, provisional_track),
    )?;
    tx.execute(
        "DELETE FROM track_artists WHERE track_id=?",
        [historical_track],
    )?;
    tx.execute(
        "INSERT INTO track_artists(track_id, artist_id, pos)
         SELECT ?1, artist_id, pos FROM track_artists WHERE track_id=?2",
        (historical_track, provisional_track),
    )?;
    tx.execute(
        "DELETE FROM track_artists WHERE track_id=?",
        [provisional_track],
    )?;
    tx.execute(
        "DELETE FROM track_genres WHERE track_id=?",
        [historical_track],
    )?;
    tx.execute(
        "INSERT INTO track_genres(track_id, genre_id)
         SELECT ?1, genre_id FROM track_genres WHERE track_id=?2",
        (historical_track, provisional_track),
    )?;
    tx.execute(
        "DELETE FROM track_genres WHERE track_id=?",
        [provisional_track],
    )?;
    if let Some(body) = provisional_doc {
        tx.execute(
            "INSERT INTO search_docs(track_id,body) VALUES (?1,?2)
             ON CONFLICT(track_id) DO UPDATE SET body=excluded.body",
            (historical_track, body),
        )?;
    }
    tx.execute(
        "DELETE FROM search_docs WHERE track_id=?",
        [provisional_track],
    )?;

    let has_history = refresh_stats(tx, historical_track)?;
    let target_stats: Option<(i64, i64, Option<i64>)> = tx
        .query_row(
            "SELECT plays, skips, last_play_ms FROM stats WHERE track_id=?",
            [historical_track],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    tx.execute("DELETE FROM stats WHERE track_id=?", [provisional_track])?;
    let merged_stats = if has_history {
        None
    } else if let (Some((plays_a, skips_a, last_a)), Some((plays_b, skips_b, last_b))) =
        (target_stats, provisional_stats)
    {
        let last = match (last_a, last_b) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
        Some((plays_a + plays_b, skips_a + skips_b, last))
    } else {
        target_stats.or(provisional_stats)
    };
    if let Some((plays, skips, last_play_ms)) = merged_stats {
        tx.execute(
            "INSERT INTO stats(track_id, plays, skips, last_play_ms) VALUES (?1,?2,?3,?4)
             ON CONFLICT(track_id) DO UPDATE SET
                plays=excluded.plays, skips=excluded.skips, last_play_ms=excluded.last_play_ms",
            rusqlite::params![historical_track, plays, skips, last_play_ms],
        )?;
    }
    tx.execute("DELETE FROM tracks WHERE id=?", [provisional_track])?;
    Ok(())
}

// Relinking and finalization must classify the same rows. Legacy completed and
// skipped rows predate measured intervals and retain their recorded outcome.
pub(crate) fn refresh_stats(tx: &Transaction<'_>, track: i64) -> rusqlite::Result<bool> {
    Ok(tx.execute(
        "WITH intervals AS (
           SELECT started_ms,reason, CASE
             WHEN reason='completed' THEN 1
             WHEN reason LIKE 'skip%' THEN 0
             WHEN heard_ms >= CASE WHEN duration_ms BETWEEN 1 AND 59999
               THEN (duration_ms+1)/2 ELSE 30000 END THEN 1 ELSE 0 END AS played
           FROM history JOIN tracks ON tracks.id=history.track_id
           WHERE track_id=?1 AND reason!='open')
         INSERT INTO stats(track_id,plays,skips,last_play_ms)
         SELECT ?1,sum(played),sum(played=0 AND (reason='next' OR reason LIKE 'skip%')),
                max(CASE WHEN played OR reason LIKE 'skip%' THEN started_ms END)
         FROM intervals HAVING count(*)>0
         ON CONFLICT(track_id) DO UPDATE SET plays=excluded.plays,skips=excluded.skips,
             last_play_ms=excluded.last_play_ms",
        [track],
    )? != 0)
}

#[derive(PartialEq)]
pub(crate) struct RelinkCandidate {
    pub historical_track: i64,
    pub historical_title: String,
    pub historical_path: String,
    pub provisional_track: i64,
    pub provisional_title: String,
    pub provisional_path: String,
}

pub(crate) fn pending_relinks(tx: &Transaction<'_>) -> rusqlite::Result<Vec<RelinkCandidate>> {
    let mut stmt = tx.prepare(
        "SELECT h.track_id, ht.title, hr.path, h.rel, p.track_id, pt.title, pr.path, p.rel
         FROM locations h
         JOIN tracks ht ON ht.id=h.track_id
         JOIN roots hr ON hr.id=h.root_id
         JOIN locations p ON p.state='present' AND p.track_id<>h.track_id
            AND ((h.size=p.size AND h.digest IS NOT NULL AND h.digest=p.digest)
                 OR (h.volume=p.volume AND h.file_id=p.file_id
                     AND (h.birth_ticks IS NULL OR p.birth_ticks IS NULL
                          OR h.birth_ticks=p.birth_ticks)))
         JOIN tracks pt ON pt.id=p.track_id
         JOIN roots pr ON pr.id=p.root_id
         WHERE h.state='missing' AND hr.state='online' AND pr.state='online'
         ORDER BY h.track_id, p.track_id LIMIT 101",
    )?;
    let rows = stmt.query_map([], |row| {
        let historical_root: Vec<u8> = row.get(2)?;
        let provisional_root: Vec<u8> = row.get(6)?;
        let historical_rel: Vec<u8> = row.get(3)?;
        let provisional_rel: Vec<u8> = row.get(7)?;
        Ok(RelinkCandidate {
            historical_track: row.get(0)?,
            historical_title: row.get(1)?,
            historical_path: display_path(&historical_root, &historical_rel),
            provisional_track: row.get(4)?,
            provisional_title: row.get(5)?,
            provisional_path: display_path(&provisional_root, &provisional_rel),
        })
    })?;
    rows.collect()
}

fn display_path(root: &[u8], rel: &[u8]) -> String {
    match (decode(root), decode(rel)) {
        (Ok(root), Ok(rel)) => root.join(rel).display().to_string(),
        _ => "<invalid path>".into(),
    }
}

/// Default bounded capacity for interactive UI write requests (queue edits, playlists, favorites).
pub const INTERACTIVE_QUEUE_CAPACITY: usize = 64;

/// Default bounded capacity for background write requests (indexer batches, checkpoints).
pub const BACKGROUND_QUEUE_CAPACITY: usize = 256;

/// WAL file size threshold (~4 MiB) that triggers a passive checkpoint between batches.
pub const WAL_CHECKPOINT_THRESHOLD_BYTES: u64 = 4 * 1024 * 1024;

const DIRTY_MARKER_NAME: &str = ".catalog.dirty";

/// Priority lane for serialized catalog writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum WritePriority {
    Interactive,
    Background,
}

/// Configuration for the serialized writer worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WriterConfig {
    pub interactive_capacity: usize,
    pub background_capacity: usize,
    pub wal_checkpoint_threshold_bytes: u64,
}

impl Default for WriterConfig {
    fn default() -> Self {
        Self {
            interactive_capacity: INTERACTIVE_QUEUE_CAPACITY,
            background_capacity: BACKGROUND_QUEUE_CAPACITY,
            wal_checkpoint_threshold_bytes: WAL_CHECKPOINT_THRESHOLD_BYTES,
        }
    }
}

/// Recovery action taken during startup before enabling writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupRecovery {
    None,
    UncleanCheckPassed,
    RebuiltFts,
    RolledBackInterruptedRestore,
}

/// Metadata reported once the writer worker finishes startup open/migration/recovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriterStartupInfo {
    pub schema_version: u32,
    pub journal_mode: String,
    pub sqlite_version: String,
    pub recovery: StartupRecovery,
}

/// Classification of write failures reported to callers and the UI notification channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteErrorKind {
    QueueFull,
    LockTimeout,
    DiskFull,
    ConstraintViolation,
    Rollback,
    Shutdown,
    Sqlite,
}

/// Error returned when submitting or executing a serialized write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriterError {
    pub kind: WriteErrorKind,
    pub message: String,
}

impl fmt::Display for WriterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.message)
    }
}

impl Error for WriterError {}

/// Post-commit / rejection notification delivered to the UI thread.
///
/// `Committed` is emitted strictly AFTER `tx.commit()` returns `Ok(())`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteNotification {
    Committed {
        operation: u64,
        revision: u64,
    },
    Rejected {
        operation: u64,
        error: WriteErrorKind,
        message: String,
    },
}

/// Result of a passive WAL checkpoint (`PRAGMA wal_checkpoint(PASSIVE)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckpointReport {
    pub busy: i64,
    pub log_frames: i64,
    pub checkpointed_frames: i64,
    pub reader_blocked: bool,
}

type WriteTask = Box<dyn FnOnce(&Transaction<'_>) -> Result<(), rusqlite::Error> + Send>;

enum WriterCommand {
    Transaction {
        operation: u64,
        task: WriteTask,
        reply: Option<mpsc::Sender<Result<u64, WriterError>>>,
    },
    Backup {
        backups_dir: PathBuf,
        reply: mpsc::Sender<Result<BackupReport, CatalogError>>,
    },
    Checkpoint {
        reply: mpsc::Sender<Result<CheckpointReport, CatalogError>>,
    },
    IntegrityCheck {
        mode: IntegrityMode,
        reply: mpsc::Sender<HealthStatus>,
    },
}

struct QueueState {
    interactive: VecDeque<WriterCommand>,
    background: VecDeque<WriterCommand>,
    shutting_down: bool,
}

struct SharedQueue {
    state: Mutex<QueueState>,
    wake: Condvar,
    interactive_capacity: usize,
    background_capacity: usize,
}

// Disconnect queued replies even on unwind. The public handle still owns the queue,
// so dropping the worker's Arc alone would leave synchronous callers waiting forever.
struct WorkerLifetime(Arc<SharedQueue>);

impl Drop for WorkerLifetime {
    fn drop(&mut self) {
        let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        state.shutting_down = true;
        let interactive = std::mem::take(&mut state.interactive);
        let background = std::mem::take(&mut state.background);
        drop(state);
        // Tasks can own arbitrary captures. Run their destructors outside the mutex.
        drop((interactive, background));
    }
}

impl SharedQueue {
    fn new(config: WriterConfig) -> Self {
        Self {
            state: Mutex::new(QueueState {
                interactive: VecDeque::with_capacity(config.interactive_capacity.min(64)),
                background: VecDeque::with_capacity(config.background_capacity.min(64)),
                shutting_down: false,
            }),
            wake: Condvar::new(),
            interactive_capacity: config.interactive_capacity.max(1),
            background_capacity: config.background_capacity.max(1),
        }
    }

    fn push(&self, priority: WritePriority, cmd: WriterCommand) -> Result<(), WriterError> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.shutting_down {
            return Err(WriterError {
                kind: WriteErrorKind::Shutdown,
                message: "catalog writer is shutting down".to_string(),
            });
        }
        let (queue, cap) = match priority {
            WritePriority::Interactive => (&mut guard.interactive, self.interactive_capacity),
            WritePriority::Background => (&mut guard.background, self.background_capacity),
        };
        if queue.len() >= cap {
            return Err(WriterError {
                kind: WriteErrorKind::QueueFull,
                message: format!("{priority:?} writer queue is full (capacity {cap})"),
            });
        }
        queue.push_back(cmd);
        self.wake.notify_one();
        Ok(())
    }

    fn pop_next(&self) -> Option<WriterCommand> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(cmd) = guard.interactive.pop_front() {
                return Some(cmd);
            }
            if let Some(cmd) = guard.background.pop_front() {
                return Some(cmd);
            }
            if guard.shutting_down {
                return None;
            }
            guard = self.wake.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn begin_shutdown(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.shutting_down = true;
        self.wake.notify_all();
    }
}

/// Handle to the dedicated SQLite catalog writer thread.
pub struct CatalogWriter {
    queue: Arc<SharedQueue>,
    notifications: Option<Mutex<mpsc::Receiver<WriteNotification>>>,
    next_operation: AtomicU64,
    info: WriterStartupInfo,
    backups_dir: PathBuf,
    worker: Option<JoinHandle<()>>,
}

impl fmt::Debug for CatalogWriter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CatalogWriter")
            .field("info", &self.info)
            .field("backups_dir", &self.backups_dir)
            .finish()
    }
}

impl CatalogWriter {
    /// Start the owning SQLite writer thread with default bounded queue capacities.
    pub fn start(db_path: &Path, backups_dir: &Path) -> Result<Self, CatalogError> {
        Self::start_with_config(db_path, backups_dir, WriterConfig::default())
    }

    /// Start the owning SQLite writer thread with explicit queue/checkpoint configuration.
    pub fn start_with_config(
        db_path: &Path,
        backups_dir: &Path,
        config: WriterConfig,
    ) -> Result<Self, CatalogError> {
        let queue = Arc::new(SharedQueue::new(config));
        let worker_queue = Arc::clone(&queue);
        let (notify_tx, notify_rx) = mpsc::channel();
        let (startup_tx, startup_rx) = mpsc::channel();

        let worker_db_path = db_path.to_path_buf();
        let worker_backups_dir = backups_dir.to_path_buf();

        let worker = thread::Builder::new()
            .name("termfi-db-writer".to_string())
            .spawn(move || {
                let _lifetime = WorkerLifetime(Arc::clone(&worker_queue));
                run_writer_thread(
                    worker_db_path,
                    worker_backups_dir,
                    config,
                    worker_queue,
                    notify_tx,
                    startup_tx,
                );
            })
            .map_err(|err| CatalogError::RecoveryFailed {
                path: db_path.to_path_buf(),
                detail: format!("failed to spawn SQLite writer thread: {err}"),
            })?;

        let startup_result = startup_rx
            .recv()
            .map_err(|_| CatalogError::RecoveryFailed {
                path: db_path.to_path_buf(),
                detail: "SQLite writer thread exited before completing startup".to_string(),
            })?;

        match startup_result {
            Ok(info) => Ok(Self {
                queue,
                notifications: Some(Mutex::new(notify_rx)),
                next_operation: AtomicU64::new(1),
                info,
                backups_dir: backups_dir.to_path_buf(),
                worker: Some(worker),
            }),
            Err(err) => {
                let _ = worker.join();
                Err(err)
            }
        }
    }

    pub fn startup_info(&self) -> &WriterStartupInfo {
        &self.info
    }

    /// Take ownership of the UI post-commit / rejection notification receiver.
    #[allow(dead_code)]
    pub fn take_notifications(&mut self) -> Option<mpsc::Receiver<WriteNotification>> {
        self.notifications
            .take()
            .map(|rx| rx.into_inner().unwrap_or_else(|e| e.into_inner()))
    }

    /// Submit a non-blocking write transaction to the specified priority queue and return its
    /// operation token. The UI receives `Committed { operation, revision }` only after commit.
    #[allow(dead_code)]
    pub fn submit<F>(&self, priority: WritePriority, task: F) -> Result<u64, WriterError>
    where
        F: FnOnce(&Transaction<'_>) -> Result<(), rusqlite::Error> + Send + 'static,
    {
        let operation = self.next_operation.fetch_add(1, Ordering::Relaxed);
        self.queue.push(
            priority,
            WriterCommand::Transaction {
                operation,
                task: Box::new(task),
                reply: None,
            },
        )?;
        Ok(operation)
    }

    /// Submit a write transaction and wait for the writer worker's post-commit result.
    #[allow(dead_code)]
    pub fn execute_sync<F>(
        &self,
        priority: WritePriority,
        task: F,
    ) -> Result<(u64, u64), WriterError>
    where
        F: FnOnce(&Transaction<'_>) -> Result<(), rusqlite::Error> + Send + 'static,
    {
        let operation = self.next_operation.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        self.queue.push(
            priority,
            WriterCommand::Transaction {
                operation,
                task: Box::new(task),
                reply: Some(tx),
            },
        )?;
        let revision = rx.recv().map_err(|_| WriterError {
            kind: WriteErrorKind::Shutdown,
            message: "writer thread terminated before replying".to_string(),
        })??;
        Ok((operation, revision))
    }

    /// Request a verified online backup snapshot on the owning writer thread (including live WAL).
    #[allow(dead_code)]
    pub fn create_backup(&self) -> Result<BackupReport, CatalogError> {
        let (tx, rx) = mpsc::channel();
        self.queue
            .push(
                WritePriority::Background,
                WriterCommand::Backup {
                    backups_dir: self.backups_dir.clone(),
                    reply: tx,
                },
            )
            .map_err(|err| CatalogError::BackupFailed {
                path: self.backups_dir.clone(),
                detail: err.to_string(),
            })?;
        rx.recv().map_err(|_| CatalogError::BackupFailed {
            path: self.backups_dir.clone(),
            detail: "writer thread exited before completing online backup".to_string(),
        })?
    }

    /// Request an explicit passive WAL checkpoint on the owning writer thread.
    #[allow(dead_code)]
    pub fn checkpoint_passive(&self) -> Result<CheckpointReport, CatalogError> {
        let (tx, rx) = mpsc::channel();
        self.queue
            .push(
                WritePriority::Background,
                WriterCommand::Checkpoint { reply: tx },
            )
            .map_err(|err| CatalogError::RecoveryFailed {
                path: self.backups_dir.clone(),
                detail: err.to_string(),
            })?;
        rx.recv().map_err(|_| CatalogError::RecoveryFailed {
            path: self.backups_dir.clone(),
            detail: "writer thread exited before completing checkpoint".to_string(),
        })?
    }

    /// Schedule an on-demand `PRAGMA quick_check` or `PRAGMA integrity_check` + FK + FTS5 check.
    #[allow(dead_code)]
    pub fn check_integrity(&self, mode: IntegrityMode) -> Result<HealthStatus, CatalogError> {
        let (tx, rx) = mpsc::channel();
        self.queue
            .push(
                WritePriority::Background,
                WriterCommand::IntegrityCheck { mode, reply: tx },
            )
            .map_err(|err| CatalogError::RecoveryFailed {
                path: self.backups_dir.clone(),
                detail: err.to_string(),
            })?;
        rx.recv().map_err(|_| CatalogError::RecoveryFailed {
            path: self.backups_dir.clone(),
            detail: "writer thread exited before completing integrity check".to_string(),
        })
    }

    /// Shut down the writer thread cleanly, closing SQLite and clearing the unclean-exit marker.
    #[allow(dead_code)]
    pub fn shutdown(mut self) {
        self.shutdown_inner();
    }

    fn shutdown_inner(&mut self) {
        self.queue.begin_shutdown();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for CatalogWriter {
    fn drop(&mut self) {
        self.shutdown_inner();
    }
}

/// Path to the unclean-exit marker next to `db_path`.
pub fn dirty_marker_path(db_path: &Path) -> PathBuf {
    db_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(DIRTY_MARKER_NAME)
}

fn wal_file_path(db_path: &Path) -> PathBuf {
    let mut os = OsString::from(db_path.as_os_str());
    os.push("-wal");
    PathBuf::from(os)
}

fn classify_rusqlite_error(err: &rusqlite::Error) -> WriteErrorKind {
    match err.sqlite_error_code() {
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => WriteErrorKind::LockTimeout,
        Some(ErrorCode::DiskFull) => WriteErrorKind::DiskFull,
        Some(ErrorCode::ConstraintViolation) => WriteErrorKind::ConstraintViolation,
        _ => match err {
            rusqlite::Error::InvalidQuery => WriteErrorKind::Rollback,
            _ => WriteErrorKind::Sqlite,
        },
    }
}

fn run_passive_checkpoint(
    conn: &rusqlite::Connection,
    path: &Path,
) -> Result<CheckpointReport, CatalogError> {
    conn.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| {
        let busy: i64 = row.get(0)?;
        let log_frames: i64 = row.get(1)?;
        let checkpointed_frames: i64 = row.get(2)?;
        Ok(CheckpointReport {
            busy,
            log_frames,
            checkpointed_frames,
            reader_blocked: busy != 0 || checkpointed_frames < log_frames,
        })
    })
    .map_err(|source| CatalogError::Sqlite {
        path: path.to_path_buf(),
        operation: "run passive WAL checkpoint",
        source,
    })
}

fn open_and_recover_catalog(
    db_path: &Path,
    backups_dir: &Path,
) -> Result<(Catalog, StartupRecovery), CatalogError> {
    // Check for an incomplete restore BEFORE opening or creating `library.sqlite3` so an
    // interrupted replacement can never auto-create an empty catalog over parked user data.
    let rolled_back_restore = reconcile_interrupted_restore(db_path)?;
    let marker = dirty_marker_path(db_path);
    let missing_or_empty = match fs::metadata(db_path) {
        Ok(meta) => meta.len() == 0,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
        Err(err) => {
            return Err(CatalogError::RecoveryFailed {
                path: db_path.to_path_buf(),
                detail: err.to_string(),
            });
        }
    };
    if missing_or_empty
        && (rolled_back_restore
            || marker.is_file()
            || super::migrate::has_sidecars(db_path).unwrap_or(true))
    {
        return Err(CatalogError::RecoveryFailed {
            path: db_path.to_path_buf(),
            detail: "missing or empty database with recovery artifacts; refusing initialization"
                .into(),
        });
    }

    let mut catalog = match Catalog::open(db_path) {
        Ok(cat) => cat,
        Err(err) if err.is_sqlite_corruption() => {
            let preserved = preserve_damaged_catalog(db_path, backups_dir)
                .ok()
                .map(Box::new);
            return Err(CatalogError::CorruptCatalog {
                path: db_path.to_path_buf(),
                detail: err.to_string(),
                preserved,
            });
        }
        Err(err) => return Err(err),
    };

    let recovery = if marker.exists() || rolled_back_restore {
        match check_catalog_health(catalog.connection(), IntegrityMode::Quick) {
            HealthStatus::Healthy => {
                if rolled_back_restore {
                    StartupRecovery::RolledBackInterruptedRestore
                } else {
                    StartupRecovery::UncleanCheckPassed
                }
            }
            HealthStatus::FtsOnlyCorrupt { .. } => {
                rebuild_fts_indexes(catalog.connection_mut(), db_path)?;
                StartupRecovery::RebuiltFts
            }
            HealthStatus::CheckFailed { detail } => {
                return Err(CatalogError::RecoveryFailed {
                    path: db_path.to_path_buf(),
                    detail,
                });
            }
            HealthStatus::CatalogCorrupt { detail } => {
                // Close all handles BEFORE preserving damaged DB + sidecars together.
                drop(catalog);
                let preserved = preserve_damaged_catalog(db_path, backups_dir)
                    .ok()
                    .map(Box::new);
                return Err(CatalogError::CorruptCatalog {
                    path: db_path.to_path_buf(),
                    detail,
                    preserved,
                });
            }
        }
    } else {
        StartupRecovery::None
    };

    Ok((catalog, recovery))
}

fn write_dirty_marker(marker: &Path) -> std::io::Result<()> {
    use std::io::Write;
    if marker.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::IsADirectory,
            "path is a directory, not a regular file",
        ));
    }
    // An existing marker already signals an unclean exit. Keep it continuously
    // present and never truncate a hard link to the catalog or another user file.
    if marker.try_exists()? {
        return fs::OpenOptions::new().write(true).open(marker)?.sync_all();
    }
    let mut file = fs::File::create_new(marker)?;
    write!(file, "pid={}", std::process::id())?;
    file.sync_all()?;
    Ok(())
}

fn run_writer_thread(
    db_path: PathBuf,
    backups_dir: PathBuf,
    config: WriterConfig,
    queue: Arc<SharedQueue>,
    notify_tx: mpsc::Sender<WriteNotification>,
    startup_tx: mpsc::Sender<Result<WriterStartupInfo, CatalogError>>,
) {
    let (mut catalog, recovery) = match open_and_recover_catalog(&db_path, &backups_dir) {
        Ok(res) => res,
        Err(err) => {
            let _ = startup_tx.send(Err(err));
            return;
        }
    };

    let marker = dirty_marker_path(&db_path);
    if let Err(err) = write_dirty_marker(&marker) {
        drop(catalog);
        let _ = startup_tx.send(Err(CatalogError::DirtyMarkerFailed {
            path: marker,
            detail: err.to_string(),
        }));
        return;
    }

    let info = WriterStartupInfo {
        schema_version: catalog.schema_version(),
        journal_mode: catalog.journal_mode().to_string(),
        sqlite_version: catalog.sqlite_version().to_string(),
        recovery,
    };
    if startup_tx.send(Ok(info)).is_err() {
        drop(catalog);
        let _ = fs::remove_file(&marker);
        return;
    }

    let mut revision: u64 = 0;

    while let Some(cmd) = queue.pop_next() {
        match cmd {
            WriterCommand::Transaction {
                operation,
                task,
                reply,
            } => {
                let commit_res = (|| -> Result<(), rusqlite::Error> {
                    let tx = catalog
                        .connection_mut()
                        .transaction_with_behavior(TransactionBehavior::Immediate)?;
                    task(&tx)?;
                    tx.commit()
                })();

                match commit_res {
                    Ok(()) => {
                        // Advance revision and notify UI strictly AFTER commit succeeds.
                        revision += 1;
                        let _ = notify_tx.send(WriteNotification::Committed {
                            operation,
                            revision,
                        });
                        if let Some(tx) = reply {
                            let _ = tx.send(Ok(revision));
                        }

                        // Passive checkpoint between batches when WAL grows past threshold.
                        if let Ok(meta) = fs::metadata(wal_file_path(&db_path))
                            && meta.len() >= config.wal_checkpoint_threshold_bytes
                        {
                            let _ = run_passive_checkpoint(catalog.connection(), &db_path);
                        }
                    }
                    Err(err) => {
                        let kind = classify_rusqlite_error(&err);
                        let message = err.to_string();
                        let _ = notify_tx.send(WriteNotification::Rejected {
                            operation,
                            error: kind,
                            message: message.clone(),
                        });
                        if let Some(tx) = reply {
                            let _ = tx.send(Err(WriterError { kind, message }));
                        }
                    }
                }
            }
            WriterCommand::Backup {
                backups_dir: target_dir,
                reply,
            } => {
                let res = create_verified_backup(
                    catalog.connection(),
                    &db_path,
                    &target_dir,
                    catalog.schema_version(),
                );
                let _ = reply.send(res);
            }
            WriterCommand::Checkpoint { reply } => {
                let res = run_passive_checkpoint(catalog.connection(), &db_path);
                let _ = reply.send(res);
            }
            WriterCommand::IntegrityCheck { mode, reply } => {
                let status = check_catalog_health(catalog.connection(), mode);
                let _ = reply.send(status);
            }
        }
    }

    // Close SQLite cleanly BEFORE clearing the unclean-exit marker.
    drop(catalog);
    let _ = fs::remove_file(&marker);
}

#[cfg(test)]
mod tests {
    use std::sync::Barrier;
    use std::time::Duration;

    use rusqlite::{Connection, ffi};

    use super::*;
    use crate::db::migrate::{confirm_replace_damaged_catalog, stage_restore_from_backup};

    static WRITER_TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let seq = WRITER_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let path = std::env::temp_dir().join(format!("termfi_writer_{label}_{pid}_{seq}"));
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn collections_keyboard_reopen_and_revision_conflict() {
        use crate::app::{
            events::{AppState, FocusPane, Route, RouteFrame, reduce},
            queue::Client,
        };
        use crate::ui::{input::translate_event, screens::render_app};
        use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
        use ratatui::{Terminal, backend::TestBackend};
        let tmp = TempDir::new("collections");
        for seed in [true, false] {
            let writer =
                CatalogWriter::start(&tmp.path.join("library.sqlite3"), &tmp.path.join("backups"))
                    .unwrap();
            if seed {
                writer.execute_sync(WritePriority::Interactive,|tx|tx.execute_batch(
                    "INSERT INTO tracks(id,title,title_key) VALUES(42,'Same','same'),(73,'Same','same');
                     INSERT INTO queue_entries(track_id,pos) VALUES(42,0),(73,1);")).unwrap();
            }
            std::thread::scope(|scope| {
                let mut app = AppState::new_mock(String::new(), false);
                app.live_browse = true;
                app.focus = FocusPane::Content;
                let route =
                    |app: &mut AppState, r| app.route_stack = vec![RouteFrame::top_level(r)];
                route(&mut app, Route::Playlists);
                let mut worker = Client::start(scope, &writer, &mut app);
                let mut keys = |app: &mut AppState, text: &str| {
                    let mut effects = vec![];
                    for ch in text.chars().map(Some).chain([None]) {
                        if let Some(c) = ch {
                            let code = match c {
                                '\n' => KeyCode::Enter,
                                '~' => KeyCode::Delete,
                                '!' => KeyCode::Esc,
                                _ => KeyCode::Char(c),
                            };
                            let ev = translate_event(
                                Event::Key(KeyEvent::new(code, KeyModifiers::NONE)),
                                app.current_route(),
                                app.is_text_input_active(),
                                app.modal.is_some(),
                                false,
                            )
                            .unwrap();
                            reduce(app, ev, &mut effects);
                        }
                        let until = std::time::Instant::now() + Duration::from_secs(5);
                        while app.queue_state.pending.is_some() {
                            worker.poll(app, &mut effects);
                            assert!(std::time::Instant::now() < until);
                            std::thread::yield_now();
                        }
                    }
                };
                keys(&mut app, "");
                if seed {
                    keys(&mut app, "n  \n");
                    assert!(app.collections.lists.is_empty());
                    keys(&mut app, "nMix\nnmix\n");
                    assert_eq!(app.collections.lists.len(), 1);
                    keys(&mut app, "Ee");
                    assert_eq!(app.queue.len(), 2);
                    for w in [100, 55] {
                        let mut terminal = Terminal::new(TestBackend::new(w, 22)).unwrap();
                        terminal.draw(|frame| render_app(&app, frame)).unwrap();
                    }
                    keys(&mut app, "2\n");
                    route(&mut app, Route::Queue);
                    keys(&mut app, "aMix2\naMix2\njfaMix2\n");
                    route(&mut app, Route::Playlists);
                    keys(&mut app, "\nJ");
                    assert_eq!(app.current_frame().selected, 1);
                    keys(&mut app, "J");
                    assert_eq!(app.current_frame().selected, 2);
                    keys(&mut app, "~KaMix2\n");
                }
                let pl = &app.collections.lists[0];
                assert_eq!(pl.name, "Mix2");
                assert_eq!(
                    pl.entries.iter().map(|e| e.track).collect::<Vec<_>>(),
                    [73, 42, 73]
                );
                assert_eq!(
                    app.collections
                        .favorites
                        .iter()
                        .map(|e| e.track)
                        .collect::<Vec<_>>(),
                    [73]
                );
                if !seed {
                    keys(&mut app, "E");
                    assert_eq!(
                        app.queue.iter().map(|q| q.track_id).collect::<Vec<_>>(),
                        [42, 73, 73, 42, 73]
                    );
                    writer
                        .execute_sync(WritePriority::Interactive, |tx| {
                            tx.execute_batch("UPDATE playlists SET revision=revision+1")
                        })
                        .unwrap();
                    keys(&mut app, "~delete\n");
                    assert!(app.status_notice.as_deref().unwrap().contains("Reloaded"));
                    keys(&mut app, "~!");
                    assert_eq!(app.collections.lists.len(), 1);
                    keys(&mut app, "~delete\n");
                    assert!(app.collections.lists.is_empty());
                    route(&mut app, Route::Favorites);
                    keys(&mut app, "f");
                    assert!(app.collections.favorites.is_empty());
                }
            });
            writer.shutdown();
        }
    }

    #[test]
    fn queue_worker_restores_duplicate_entries_paused_and_retraces_shuffle_after_reopen() {
        use crate::app::{
            events::{AppState, Effect, TransportStatus},
            queue::{Client, Edit, Repeat},
        };
        let tmp = TempDir::new("queue");
        let path = tmp.path.join("library.sqlite3");
        let backups = tmp.path.join("backups");
        let run = |writer: &CatalogWriter, seed: bool| {
            std::thread::scope(|scope| {
                let mut app = AppState::new_mock(String::new(), false);
                app.live_browse = true;
                app.queue.clear();
                let mut worker = Client::start(scope, writer, &mut app);
                let mut effects = vec![];
                let mut wait = |state: &mut AppState| {
                    let until = std::time::Instant::now() + Duration::from_secs(5);
                    while state.queue_state.pending.is_some() {
                        worker.poll(state, &mut effects);
                        assert!(std::time::Instant::now() < until);
                        std::thread::yield_now();
                    }
                };
                wait(&mut app);
                if seed {
                    for edit in [
                        Edit::Start(42),
                        Edit::Append(42),
                        Edit::Repeat(Repeat::All),
                        Edit::Shuffle,
                        Edit::Shuffle,
                    ] {
                        app.request_queue(edit);
                        wait(&mut app);
                    }
                    app.queue_step(false, None);
                    wait(&mut app);
                    assert_eq!(app.playing_id, Some(app.queue[1].id));
                    app.queue_step(true, None);
                    wait(&mut app);
                    assert_eq!(
                        effects,
                        [
                            Effect::LoadTrack(42),
                            Effect::Advance(Some(42)),
                            Effect::LoadTrack(42)
                        ]
                    );
                } else {
                    assert_eq!(app.transport, TransportStatus::Paused);
                    assert_eq!(app.playing_id, Some(app.queue[0].id));
                    app.queue_step(false, None);
                    wait(&mut app);
                    assert_eq!(app.playing_id, Some(app.queue[1].id));
                    assert_eq!(
                        effects,
                        [Effect::LoadPaused(42, 0), Effect::Advance(Some(42))]
                    );
                }
                assert_eq!(app.queue.len(), 2);
                assert_eq!(app.queue_state.repeat, Repeat::All);
                assert_eq!(app.queue_state.shuffle.label(), "smart");
                [app.queue[0].id, app.queue[1].id]
            })
        };
        let writer = CatalogWriter::start(&path, &backups).unwrap();
        writer
            .execute_sync(WritePriority::Interactive, |tx| {
                tx.execute_batch(
                    "INSERT INTO tracks(id,title,title_key) VALUES(42,'Orbit','orbit');
                     INSERT INTO roots VALUES(1,x'01',NULL,'Music','online');
                     INSERT INTO locations(track_id,root_id,rel,parent,size,mtime_ticks,seen_gen,state)
                     VALUES(42,1,x'02',x'',1,0,1,'present');",
                )
            })
            .unwrap();
        let ids = run(&writer, true);
        writer.shutdown();
        let writer = CatalogWriter::start(&path, &backups).unwrap();
        assert_eq!(run(&writer, false), ids);
        writer.shutdown();
    }

    #[test]
    fn abrupt_writer_exit_preserves_only_committed_state() {
        const MODE: &str = "TERMFI_TEST_ABRUPT_WRITER_EXIT";
        if let Ok(mode) = std::env::var(MODE) {
            fs::create_dir("fixture").unwrap();
            let path = std::env::current_dir()
                .unwrap()
                .join("fixture/library.sqlite3");
            let writer = CatalogWriter::start(&path, Path::new("fixture/backups")).unwrap();
            writer
                .execute_sync(WritePriority::Interactive, |tx| {
                    tx.execute_batch(
                        "INSERT INTO tracks(id,title,title_key) VALUES(1,'Night','night');
                     INSERT INTO search_docs VALUES(1,'Night เพลงกลางคืน');
                     INSERT INTO queue_entries VALUES(1,1,0),(2,1,1);
                     UPDATE session SET entry_id=2,position_ms=4312,revision=9;
                     INSERT INTO playlists(id,name) VALUES(1,'Keep');
                     INSERT INTO playlist_tracks VALUES(1,1,1,0),(2,1,1,1);
                     INSERT INTO history VALUES(1,zeroblob(16),1,1,123,'completed');",
                    )
                })
                .unwrap();
            if mode == "mid" {
                writer
                    .execute_sync(WritePriority::Background, |tx| {
                        tx.execute_batch(
                            "UPDATE session SET entry_id=1,position_ms=0,revision=10;
                        DELETE FROM history; DELETE FROM playlist_tracks; DELETE FROM search_docs;",
                        )?;
                        std::process::exit(71);
                    })
                    .unwrap();
            }
            std::process::exit(72);
        }

        for (mode, code) in [("mid", 71), ("after", 72)] {
            let tmp = TempDir::new("abrupt");
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .current_dir(&tmp.path)
                .args([
                    "--exact",
                    "db::writer::tests::abrupt_writer_exit_preserves_only_committed_state",
                ])
                .env(MODE, mode)
                .output()
                .unwrap();
            assert_eq!(result.status.code(), Some(code), "{result:?}");
            let path = tmp.path.join("fixture/library.sqlite3");
            assert!(dirty_marker_path(&path).is_file());
            assert!(wal_file_path(&path).is_file());
            let writer = CatalogWriter::start(&path, &tmp.path.join("fixture/backups")).unwrap();
            assert_eq!(
                writer.startup_info().recovery,
                StartupRecovery::UncleanCheckPassed
            );
            assert_eq!(
                writer.check_integrity(IntegrityMode::Full).unwrap(),
                HealthStatus::Healthy
            );
            let reader = Catalog::open_reader(&path).unwrap();
            let scalar = |sql| {
                reader
                    .query_row(sql, [], |row| row.get::<_, i64>(0))
                    .unwrap()
            };
            assert_eq!(scalar("SELECT heard_ms FROM history"), 123);
            assert_eq!(
                scalar(
                    "SELECT count(*) FROM session WHERE entry_id=2 AND position_ms=4312 AND revision=9"
                ),
                1
            );
            assert_eq!(
                scalar("SELECT count(*) FROM playlist_tracks JOIN tracks ON tracks.id=track_id"),
                2
            );
            assert_eq!(
                scalar("SELECT rowid FROM tokens WHERE tokens MATCH 'night'"),
                1
            );
            assert_eq!(
                scalar("SELECT rowid FROM substrings WHERE substrings MATCH 'กลาง'"),
                1
            );
        }
    }

    #[test]
    fn writer_panic_disconnects_pending_replies_and_rejects_new_work() {
        let tmp = TempDir::new("panic");
        let path = tmp.path.join("library.sqlite3");
        let mut writer = CatalogWriter::start(&path, &tmp.path.join("backups")).unwrap();
        let events = writer.take_notifications().unwrap();
        let (release, wait) = mpsc::channel();
        writer
            .submit(WritePriority::Interactive, move |tx| {
                tx.execute_batch("INSERT INTO tracks(title,title_key) VALUES('lost','lost')")?;
                wait.recv().unwrap();
                panic!("injected transaction panic");
            })
            .unwrap();
        let (reply, pending) = mpsc::channel();
        writer
            .queue
            .push(
                WritePriority::Background,
                WriterCommand::Checkpoint { reply },
            )
            .unwrap();
        release.send(()).unwrap();
        assert!(matches!(
            pending.recv_timeout(Duration::from_secs(5)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
        assert!(matches!(
            events.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
        assert_eq!(
            writer
                .submit(WritePriority::Interactive, |_| Ok(()))
                .unwrap_err()
                .kind,
            WriteErrorKind::Shutdown
        );
        writer.shutdown();
        assert!(dirty_marker_path(&path).is_file());
        let reopened = CatalogWriter::start(&path, &tmp.path.join("backups")).unwrap();
        assert_eq!(
            reopened.startup_info().recovery,
            StartupRecovery::UncleanCheckPassed
        );
        assert_eq!(
            Catalog::open_reader(&path)
                .unwrap()
                .query_row("SELECT count(*) FROM tracks", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn shutdown_drains_queue_and_reopens_search_and_shuffle_state() {
        let tmp = TempDir::new("shutdown");
        let path = tmp.path.join("library.sqlite3");
        let mut writer = CatalogWriter::start(&path, &tmp.path.join("backups")).unwrap();
        let notifications = writer.take_notifications().unwrap();
        writer
            .submit(WritePriority::Background, |tx| {
                tx.execute_batch(
                    "
                INSERT INTO tracks(id,title,title_key) VALUES (1,'เพลงกลางคืน','เพลงกลางคืน');
                INSERT INTO search_docs VALUES (1,'เพลงกลางคืน');
                INSERT INTO queue_entries VALUES (11,1,0),(12,1,1),(13,1,2);
                INSERT INTO shuffle_order VALUES (12,5,0,1),(13,5,1,0),(11,5,2,0);
                UPDATE session SET entry_id=12, shuffle_mode='normal', cycle=5,
                    repeat_mode='one', rng=x'0102030405060708';
            ",
                )
            })
            .unwrap();
        writer.shutdown();
        assert!(matches!(
            notifications.try_recv(),
            Ok(WriteNotification::Committed { .. })
        ));
        assert!(matches!(
            notifications.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
        assert!(!dirty_marker_path(&path).exists());

        let catalog = Catalog::open(&path).unwrap();
        let db = catalog.connection();
        let scalar = |sql| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(
            scalar("SELECT rowid FROM substrings WHERE substrings MATCH 'กลาง'"),
            1
        );
        assert_eq!(
            scalar(
                "SELECT entry_id FROM session WHERE repeat_mode='one'
            AND shuffle_mode='normal' AND hex(rng)='0102030405060708'"
            ),
            12
        );
        let next = "SELECT entry_id FROM shuffle_order WHERE used=0
            AND cycle=(SELECT cycle FROM session) ORDER BY slot LIMIT 1";
        assert_eq!(scalar(next), 13);
        db.execute_batch(
            "DELETE FROM queue_entries WHERE id=13;
                          UPDATE session SET repeat_mode='all';
                          UPDATE search_docs SET body='เสียงดนตรี';",
        )
        .unwrap();
        assert_eq!(scalar(next), 11);
        assert_eq!(
            scalar("SELECT count(*) FROM substrings WHERE substrings MATCH 'กลาง'"),
            0
        );
        assert_eq!(
            scalar("SELECT rowid FROM substrings WHERE substrings MATCH 'ดนตรี'"),
            1
        );
        assert_eq!(
            scalar("SELECT entry_id FROM session WHERE repeat_mode='all'"),
            12
        );
        db.execute_batch("DELETE FROM queue_entries WHERE id=12;")
            .unwrap();
        assert_eq!(scalar("SELECT entry_id IS NULL FROM session"), 1);
        assert_eq!(scalar("SELECT count(*) FROM shuffle_order"), 1);
    }

    #[test]
    fn priority_queues_concurrent_readers_and_post_commit_notifications() {
        let tmp = TempDir::new("priority_concurrent");
        let db_path = tmp.path.join("library.sqlite3");
        let backups_dir = tmp.path.join("backups");

        let config = WriterConfig {
            interactive_capacity: 2,
            background_capacity: 2,
            wal_checkpoint_threshold_bytes: WAL_CHECKPOINT_THRESHOLD_BYTES,
        };
        let mut writer =
            CatalogWriter::start_with_config(&db_path, &backups_dir, config).expect("start writer");
        let notify_rx = writer.take_notifications().expect("notification rx");

        // Block the worker on op 1 so we can deterministically fill background + interactive queues.
        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        let entered_w = Arc::clone(&entered);
        let release_w = Arc::clone(&release);

        let op_gate = writer
            .submit(WritePriority::Background, move |tx| {
                entered_w.wait();
                release_w.wait();
                tx.execute(
                    "INSERT INTO tracks(title, title_key) VALUES('Gate', 'gate')",
                    [],
                )?;
                Ok(())
            })
            .expect("submit gate op");

        // Wait until worker has popped `op_gate` and is inside the transaction.
        entered.wait();

        let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));
        let o_bg1 = Arc::clone(&order);
        let o_bg2 = Arc::clone(&order);
        let o_int = Arc::clone(&order);

        let op_bg1 = writer
            .submit(WritePriority::Background, move |tx| {
                o_bg1.lock().unwrap().push("bg1");
                tx.execute(
                    "INSERT INTO tracks(title, title_key) VALUES('BG1', 'bg1')",
                    [],
                )?;
                Ok(())
            })
            .expect("submit bg1");

        let op_bg2 = writer
            .submit(WritePriority::Background, move |tx| {
                o_bg2.lock().unwrap().push("bg2");
                tx.execute(
                    "INSERT INTO tracks(title, title_key) VALUES('BG2', 'bg2')",
                    [],
                )?;
                Ok(())
            })
            .expect("submit bg2");

        // Background queue capacity is 2 -> 3rd background op must fail fast with QueueFull.
        let full_err = writer
            .submit(WritePriority::Background, |_| Ok(()))
            .expect_err("background queue must enforce bound");
        assert_eq!(full_err.kind, WriteErrorKind::QueueFull);

        // Interactive queue still accepts work and must run BEFORE queued background ops.
        let op_int = writer
            .submit(WritePriority::Interactive, move |tx| {
                o_int.lock().unwrap().push("interactive");
                tx.execute(
                    "INSERT INTO tracks(title, title_key) VALUES('Interactive', 'interactive')",
                    [],
                )?;
                Ok(())
            })
            .expect("submit interactive");

        // Verify UI has NOT received any Committed notification before `op_gate` commits.
        assert!(notify_rx.try_recv().is_err());

        // Spawn concurrent readers while the writer drains all queued commits.
        let reader_path = db_path.clone();
        let reader_handle = thread::spawn(move || {
            let reader = Catalog::open_reader(&reader_path).expect("open concurrent reader");
            let mut max_seen = 0i64;
            for _ in 0..40 {
                let count: i64 = reader
                    .query_row("SELECT count(*) FROM tracks", [], |r| r.get(0))
                    .expect("concurrent count");
                max_seen = max_seen.max(count);
                thread::sleep(Duration::from_millis(2));
            }
            max_seen
        });

        release.wait();

        // Collect all 4 post-commit notifications in execution order.
        let mut received = Vec::new();
        for _ in 0..4 {
            received.push(
                notify_rx
                    .recv_timeout(Duration::from_secs(5))
                    .expect("receive commit notification"),
            );
        }

        assert_eq!(
            received,
            vec![
                WriteNotification::Committed {
                    operation: op_gate,
                    revision: 1,
                },
                WriteNotification::Committed {
                    operation: op_int,
                    revision: 2,
                },
                WriteNotification::Committed {
                    operation: op_bg1,
                    revision: 3,
                },
                WriteNotification::Committed {
                    operation: op_bg2,
                    revision: 4,
                },
            ]
        );
        assert_eq!(*order.lock().unwrap(), vec!["interactive", "bg1", "bg2"]);

        let _ = reader_handle.join().expect("reader thread");

        // After notifications arrive, a fresh reader sees all 4 committed tracks.
        let final_reader = Catalog::open_reader(&db_path).expect("final reader");
        let total: i64 = final_reader
            .query_row("SELECT count(*) FROM tracks", [], |r| r.get(0))
            .expect("count tracks");
        assert_eq!(total, 4);

        writer.shutdown();
        assert!(!dirty_marker_path(&db_path).exists());
    }

    #[test]
    fn preserves_committed_history_across_rollback_disk_full_and_lock_timeout() {
        let tmp = TempDir::new("fault_injection");
        let db_path = tmp.path.join("library.sqlite3");
        let backups_dir = tmp.path.join("backups");

        let mut writer = CatalogWriter::start(&db_path, &backups_dir).expect("start writer");
        let notify_rx = writer.take_notifications().expect("notify rx");

        // 1. Commit baseline user track + favorite + listening history.
        let (op1, rev1) = writer
            .execute_sync(WritePriority::Interactive, |tx| {
                tx.execute(
                    "INSERT INTO tracks(title, title_key) VALUES('Night Bus', 'night bus')",
                    [],
                )?;
                let track_id = tx.last_insert_rowid();
                tx.execute(
                    "INSERT INTO favorites(track_id, added_ms) VALUES(?1, 1700000000000)",
                    [track_id],
                )?;
                tx.execute(
                    "INSERT INTO history(play_token, track_id, started_ms, heard_ms, reason) \
                     VALUES(X'0102030405060708090A0B0C0D0E0F10', ?1, 1700000000000, 45000, 'completed')",
                    [track_id],
                )?;
                Ok(())
            })
            .expect("commit baseline history");
        assert_eq!(rev1, 1);
        assert_eq!(
            notify_rx.recv().unwrap(),
            WriteNotification::Committed {
                operation: op1,
                revision: 1,
            }
        );

        // 2. Injected rollback after mutating history/favorites inside transaction.
        let rollback_err = writer
            .execute_sync(WritePriority::Interactive, |tx| {
                tx.execute("DELETE FROM favorites", [])?;
                tx.execute("DELETE FROM history", [])?;
                Err(rusqlite::Error::InvalidQuery)
            })
            .expect_err("injected rollback must fail");
        assert_eq!(rollback_err.kind, WriteErrorKind::Rollback);
        assert!(matches!(
            notify_rx.recv().unwrap(),
            WriteNotification::Rejected {
                error: WriteErrorKind::Rollback,
                ..
            }
        ));

        // 3. Simulated SQLITE_FULL (disk-full) error before commit.
        let disk_full_err = writer
            .execute_sync(WritePriority::Interactive, |tx| {
                tx.execute("UPDATE session SET position_ms=9999", [])?;
                tx.execute("DELETE FROM history", [])?;
                Err(rusqlite::Error::SqliteFailure(
                    ffi::Error::new(ffi::SQLITE_FULL),
                    Some("simulated disk full".to_string()),
                ))
            })
            .expect_err("simulated disk-full must fail");
        assert_eq!(disk_full_err.kind, WriteErrorKind::DiskFull);
        assert!(matches!(
            notify_rx.recv().unwrap(),
            WriteNotification::Rejected {
                error: WriteErrorKind::DiskFull,
                ..
            }
        ));

        // 4. Real SQLite lock timeout (SQLITE_BUSY) caused by an external connection holding
        //    an IMMEDIATE write transaction past `busy_timeout = 1500 ms`.
        {
            let blocker = Connection::open(&db_path).expect("open external blocker");
            blocker
                .execute_batch("BEGIN IMMEDIATE;")
                .expect("acquire external write lock");

            let lock_err = writer
                .execute_sync(WritePriority::Interactive, |tx| {
                    tx.execute(
                        "INSERT INTO tracks(title, title_key) VALUES('Blocked', 'blocked')",
                        [],
                    )?;
                    Ok(())
                })
                .expect_err("external write lock must trigger SQLITE_BUSY timeout");
            assert_eq!(lock_err.kind, WriteErrorKind::LockTimeout);
            assert!(matches!(
                notify_rx.recv().unwrap(),
                WriteNotification::Rejected {
                    error: WriteErrorKind::LockTimeout,
                    ..
                }
            ));

            blocker
                .execute_batch("ROLLBACK;")
                .expect("release external lock");
        }

        // 5. After all three failures, committed history is untouched and next write advances to rev 2.
        let (op_after, rev_after) = writer
            .execute_sync(WritePriority::Interactive, |tx| {
                tx.execute(
                    "INSERT INTO tracks(title, title_key) VALUES('After Recovery', 'after recovery')",
                    [],
                )?;
                Ok(())
            })
            .expect("write succeeds after lock clears");
        assert_eq!(rev_after, 2);
        assert_eq!(
            notify_rx.recv().unwrap(),
            WriteNotification::Committed {
                operation: op_after,
                revision: 2,
            }
        );

        let reader = Catalog::open_reader(&db_path).expect("verify surviving history");
        let position: i64 = reader
            .query_row("SELECT position_ms FROM session", [], |r| r.get(0))
            .unwrap();
        assert_eq!(position, 0);
        let fav_count: i64 = reader
            .query_row("SELECT count(*) FROM favorites", [], |r| r.get(0))
            .expect("count favorites");
        let hist_row: (i64, String) = reader
            .query_row(
                "SELECT heard_ms, reason FROM history WHERE play_token = X'0102030405060708090A0B0C0D0E0F10'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .expect("history row preserved");
        assert_eq!(fav_count, 1);
        assert_eq!(hist_row, (45_000, "completed".to_string()));
    }

    #[test]
    fn online_backup_captures_committed_data_in_live_wal() {
        let tmp = TempDir::new("backup_live_wal");
        let db_path = tmp.path.join("library.sqlite3");
        let backups_dir = tmp.path.join("backups");

        let writer = CatalogWriter::start(&db_path, &backups_dir).expect("start writer");

        // Commit initial row so WAL exists.
        writer
            .execute_sync(WritePriority::Interactive, |tx| {
                tx.execute(
                    "INSERT INTO tracks(title, title_key) VALUES('Initial', 'initial')",
                    [],
                )?;
                Ok(())
            })
            .expect("commit initial");

        // Pin an older WAL snapshot with a live reader so subsequent commits remain in the live WAL.
        let pinned_reader = Catalog::open_reader(&db_path).expect("open pinned reader");
        pinned_reader
            .execute_batch("BEGIN DEFERRED;")
            .expect("begin reader snapshot");
        let initial_count: i64 = pinned_reader
            .query_row("SELECT count(*) FROM tracks", [], |r| r.get(0))
            .expect("pin snapshot");
        assert_eq!(initial_count, 1);

        // Commit new history + Thai search_doc while reader holds the old snapshot.
        writer
            .execute_sync(WritePriority::Interactive, |tx| {
                tx.execute(
                    "INSERT INTO tracks(title, title_key) VALUES('เพลงกลางคืน', 'เพลงกลางคืน')",
                    [],
                )?;
                let track_id = tx.last_insert_rowid();
                tx.execute(
                    "INSERT INTO history(play_token, track_id, started_ms, heard_ms, reason) \
                     VALUES(X'AABBCCDDEEFF00112233445566778899', ?1, 1700000001000, 32000, 'completed')",
                    [track_id],
                )?;
                tx.execute(
                    "INSERT INTO search_docs(track_id, body) VALUES(?1, 'เพลงกลางคืน กรุงเทพ')",
                    [track_id],
                )?;
                Ok(())
            })
            .expect("commit live wal row");

        // Passive checkpoint reports the pinned reader blocking full checkpointing.
        let cp = writer.checkpoint_passive().expect("passive checkpoint");
        assert!(cp.log_frames > 0, "WAL should contain committed frames");
        assert!(cp.reader_blocked && cp.checkpointed_frames < cp.log_frames);

        // Online backup must still capture the committed WAL rows!
        let backup = writer.create_backup().expect("online backup with live WAL");
        assert!(backup.path.is_file());
        assert_eq!(backup.schema_version, 1);

        pinned_reader
            .execute_batch("COMMIT;")
            .expect("release pinned reader");
        drop(pinned_reader);
        assert!(!writer.checkpoint_passive().unwrap().reader_blocked);
        writer.shutdown();

        // Inspect backup independently and assert WAL-resident rows + Thai FTS are present.
        let backup_reader = Catalog::open_reader(&backup.path).expect("open verified backup");
        let track_count: i64 = backup_reader
            .query_row("SELECT count(*) FROM tracks", [], |r| r.get(0))
            .expect("count backup tracks");
        let hist_count: i64 = backup_reader
            .query_row("SELECT count(*) FROM history", [], |r| r.get(0))
            .expect("count backup history");
        let thai_hits: i64 = backup_reader
            .query_row(
                "SELECT count(*) FROM substrings WHERE substrings MATCH '\"กลาง\"'",
                [],
                |r| r.get(0),
            )
            .expect("thai trigram in backup");
        assert_eq!(track_count, 2);
        assert_eq!(hist_count, 1);
        assert_eq!(thai_hits, 1);
    }

    #[test]
    fn unclean_exit_recovers_fts_only_corruption_while_preserving_history() {
        let tmp = TempDir::new("fts_only_recovery");
        let db_path = tmp.path.join("library.sqlite3");
        let backups_dir = tmp.path.join("backups");

        {
            let writer = CatalogWriter::start(&db_path, &backups_dir).expect("start writer");
            writer
                .execute_sync(WritePriority::Interactive, |tx| {
                    tx.execute(
                        "INSERT INTO tracks(title, title_key) VALUES('เพลงกลางคืน', 'เพลงกลางคืน')",
                        [],
                    )?;
                    let track_id = tx.last_insert_rowid();
                    tx.execute(
                        "INSERT INTO favorites(track_id, added_ms) VALUES(?1, 1700000002000)",
                        [track_id],
                    )?;
                    tx.execute(
                        "INSERT INTO history(play_token, track_id, started_ms, heard_ms, reason) \
                         VALUES(X'11223344556677889900AABBCCDDEEFF', ?1, 1700000002000, 60000, 'completed')",
                        [track_id],
                    )?;
                    tx.execute(
                        "INSERT INTO search_docs(track_id, body) VALUES(?1, 'เพลงกลางคืน กรุงเทพ')",
                        [track_id],
                    )?;
                    Ok(())
                })
                .expect("seed user data");
            writer.shutdown();
        }

        // Simulate FTS-only corruption (out-of-sync FTS5 shadow tables while core tables stay valid)
        // plus an unclean-exit marker.
        {
            let conn = Connection::open(&db_path).expect("open for fts corruption");
            conn.execute_batch("DELETE FROM tokens_docsize; DELETE FROM substrings_docsize;")
                .expect("corrupt FTS5 shadow tables");
            assert!(matches!(
                check_catalog_health(&conn, IntegrityMode::Quick),
                HealthStatus::FtsOnlyCorrupt {
                    tokens_failed: true,
                    substrings_failed: true,
                    ..
                }
            ));
        }
        fs::write(dirty_marker_path(&db_path), "simulated-unclean-exit")
            .expect("write dirty marker");

        // Startup detects unclean exit, identifies FTS-only failure, rebuilds derived FTS, and succeeds.
        let writer = CatalogWriter::start(&db_path, &backups_dir).expect("recover FTS on startup");
        assert_eq!(writer.startup_info().recovery, StartupRecovery::RebuiltFts);
        assert_eq!(
            writer
                .check_integrity(IntegrityMode::Full)
                .expect("full integrity check"),
            HealthStatus::Healthy
        );

        let reader = Catalog::open_reader(&db_path).expect("read recovered catalog");
        let thai_hits: i64 = reader
            .query_row(
                "SELECT count(*) FROM substrings WHERE substrings MATCH '\"กลาง\"'",
                [],
                |r| r.get(0),
            )
            .expect("thai trigram after rebuild");
        let hist_heard: i64 = reader
            .query_row("SELECT heard_ms FROM history", [], |r| r.get(0))
            .expect("history preserved");
        let fav_count: i64 = reader
            .query_row("SELECT count(*) FROM favorites", [], |r| r.get(0))
            .expect("favorites preserved");
        assert_eq!(thai_hits, 1);
        assert_eq!(hist_heard, 60_000);
        assert_eq!(fav_count, 1);
    }

    #[test]
    fn corrupt_catalog_preserves_sidecars_and_requires_confirmation_to_restore() {
        let tmp = TempDir::new("corrupt_restore");
        let db_path = tmp.path.join("library.sqlite3");
        let backups_dir = tmp.path.join("backups");

        // 1. Seed a valid catalog and create a verified online backup.
        let backup = {
            let writer = CatalogWriter::start(&db_path, &backups_dir).expect("start writer");
            writer
                .execute_sync(WritePriority::Interactive, |tx| {
                    tx.execute(
                        "INSERT INTO tracks(title, title_key) VALUES('Saved Song', 'saved song')",
                        [],
                    )?;
                    let track_id = tx.last_insert_rowid();
                    tx.execute(
                        "INSERT INTO history(play_token, track_id, started_ms, heard_ms, reason) \
                         VALUES(X'DEADBEEFCAFEBABE0123456789ABCDEF', ?1, 1700000003000, 90000, 'completed')",
                        [track_id],
                    )?;
                    Ok(())
                })
                .expect("commit user history");
            let report = writer.create_backup().expect("create verified backup");
            writer.shutdown();
            report
        };

        // 2. Corrupt the main catalog file and leave sibling -wal and -shm sidecars present.
        let wal_path = wal_file_path(&db_path);
        let mut shm_os = OsString::from(db_path.as_os_str());
        shm_os.push("-shm");
        let shm_path = PathBuf::from(shm_os);

        fs::write(
            &db_path,
            b"THIS-IS-NOT-A-VALID-SQLITE-DATABASE-HEADER-CORRUPT",
        )
        .expect("write corrupt db");
        fs::write(&wal_path, b"corrupt-wal-sidecar").expect("write corrupt wal");
        fs::write(&shm_path, b"corrupt-shm-sidecar").expect("write corrupt shm");
        let corrupt_bytes = fs::read(&db_path).expect("read corrupt bytes");

        // 3. Startup must detect corruption, preserve DB + sidecars together, and refuse to auto-create.
        let err = CatalogWriter::start(&db_path, &backups_dir)
            .expect_err("corrupt catalog must fail startup");
        match err {
            CatalogError::CorruptCatalog {
                preserved: Some(set),
                ..
            } => {
                assert_eq!(fs::read(&set.main_db).unwrap(), corrupt_bytes);
                assert_eq!(
                    fs::read(set.wal_sidecar.as_ref().expect("preserved wal")).unwrap(),
                    b"corrupt-wal-sidecar"
                );
                assert_eq!(
                    fs::read(set.shm_sidecar.as_ref().expect("preserved shm")).unwrap(),
                    b"corrupt-shm-sidecar"
                );
            }
            other => panic!("expected CorruptCatalog with preserved set, got {other:?}"),
        }
        // Original damaged catalog is NOT replaced automatically.
        assert_eq!(fs::read(&db_path).unwrap(), corrupt_bytes);

        // 4. Stage restore from verified backup under a new sibling name.
        let staged = stage_restore_from_backup(&backup.path, &db_path, &backups_dir)
            .expect("stage verified backup restore");
        assert!(staged.staged_path.is_file());
        assert_ne!(staged.staged_path, db_path);
        assert_eq!(fs::read(&db_path).unwrap(), corrupt_bytes);

        // 5. Replacement MUST be rejected without explicit confirmation.
        let unconfirmed = confirm_replace_damaged_catalog(&staged, false)
            .expect_err("unconfirmed replacement must be rejected");
        assert!(matches!(
            unconfirmed,
            CatalogError::ConfirmationRequired { .. }
        ));
        assert_eq!(fs::read(&db_path).unwrap(), corrupt_bytes);
        assert!(staged.staged_path.is_file());

        // 6. After explicit confirmation, damaged catalog is replaced and user history is restored.
        confirm_replace_damaged_catalog(&staged, true).expect("confirmed replacement succeeds");
        assert!(!staged.staged_path.exists());

        let restored_writer =
            CatalogWriter::start(&db_path, &backups_dir).expect("open restored catalog");
        let reader = Catalog::open_reader(&db_path).expect("read restored catalog");
        let (title, heard_ms): (String, i64) = reader
            .query_row(
                "SELECT t.title, h.heard_ms FROM tracks t JOIN history h ON h.track_id = t.id",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .expect("read restored history");
        assert_eq!(title, "Saved Song");
        assert_eq!(heard_ms, 90_000);
        restored_writer.shutdown();
    }

    #[test]
    fn backup_retries_temp_and_final_collisions_preserving_existing_files_byte_for_byte() {
        use crate::db::migrate::create_verified_backup_with;

        let tmp = TempDir::new("backup_collisions");
        let db_path = tmp.path.join("library.sqlite3");
        let backups_dir = tmp.path.join("backups");
        fs::create_dir_all(&backups_dir).expect("create backups dir");

        let catalog = Catalog::open(&db_path).expect("open fresh catalog");
        catalog
            .connection()
            .execute(
                "INSERT INTO tracks(title, title_key) VALUES('Collision Safe', 'collision safe')",
                [],
            )
            .expect("insert track");

        // Pre-create colliding temp and final sentinel files.
        let occupied_tmp = backups_dir.join("occupied.tmp.sqlite3");
        let occupied_final = backups_dir.join("occupied.final.sqlite3");
        let tmp_sentinel = b"PREEXISTING-TEMP-SENTINEL-DO-NOT-TOUCH";
        let final_sentinel = b"PREEXISTING-FINAL-SENTINEL-DO-NOT-TOUCH";
        fs::write(&occupied_tmp, tmp_sentinel).expect("write temp sentinel");
        fs::write(&occupied_final, final_sentinel).expect("write final sentinel");

        let stray_wal = backups_dir.join("fresh-2.tmp.sqlite3-wal");
        let stray_shm = backups_dir.join("fresh-2.final.sqlite3-shm");
        fs::write(&stray_wal, tmp_sentinel).unwrap();
        fs::write(&stray_shm, final_sentinel).unwrap();
        let mut tmp_calls = 0usize;
        let mut final_calls = 0usize;
        let report = create_verified_backup_with(
            catalog.connection(),
            &db_path,
            &backups_dir,
            1,
            |dir| {
                tmp_calls += 1;
                if tmp_calls == 1 {
                    occupied_tmp.clone()
                } else {
                    dir.join(format!("fresh-{tmp_calls}.tmp.sqlite3"))
                }
            },
            |dir| {
                final_calls += 1;
                if final_calls == 1 {
                    occupied_final.clone()
                } else {
                    dir.join(format!("fresh-{final_calls}.final.sqlite3"))
                }
            },
        )
        .expect("backup should retry past occupied temp and final names");

        assert_eq!(tmp_calls, 3);
        assert_eq!(final_calls, 3);
        assert_eq!(fs::read(stray_wal).unwrap(), tmp_sentinel);
        assert_eq!(fs::read(stray_shm).unwrap(), final_sentinel);
        assert_eq!(report.path, backups_dir.join("fresh-3.final.sqlite3"));
        assert!(report.path.is_file());

        // Pre-existing temp and final files must remain byte-for-byte untouched.
        assert_eq!(fs::read(&occupied_tmp).unwrap(), tmp_sentinel);
        assert_eq!(fs::read(&occupied_final).unwrap(), final_sentinel);

        // Published backup must contain the committed track.
        let reader = Catalog::open_reader(&report.path).expect("open published backup");
        let title: String = reader
            .query_row("SELECT title FROM tracks", [], |r| r.get(0))
            .expect("read backed-up track");
        assert_eq!(title, "Collision Safe");
    }

    #[test]
    fn backup_exhausted_candidates_preserve_preexisting_files_and_clean_owned_only() {
        use crate::db::migrate::create_verified_backup_with;

        let tmp = TempDir::new("backup_exhausted");
        let db_path = tmp.path.join("library.sqlite3");
        let backups_dir = tmp.path.join("backups");
        fs::create_dir_all(&backups_dir).expect("create backups dir");

        let catalog = Catalog::open(&db_path).expect("open fresh catalog");

        // Case A: All temp candidates collide with a pre-existing file -> fail & preserve sentinel.
        let occupied_tmp = backups_dir.join("always-occupied.tmp");
        let tmp_sentinel = b"KEEP-OCCUPIED-TMP";
        fs::write(&occupied_tmp, tmp_sentinel).expect("write temp sentinel");

        let err_tmp = create_verified_backup_with(
            catalog.connection(),
            &db_path,
            &backups_dir,
            1,
            |_| occupied_tmp.clone(),
            |dir| dir.join("unused.final"),
        )
        .expect_err("exhausted temp candidates must fail");
        assert!(matches!(err_tmp, CatalogError::BackupFailed { .. }));
        assert_eq!(fs::read(&occupied_tmp).unwrap(), tmp_sentinel);

        // Case B: Owned temp succeeds, all final candidates collide -> fail, remove owned temp,
        //         and preserve pre-existing final sentinel byte-for-byte.
        let owned_tmp = backups_dir.join("owned-clean-me.tmp");
        let occupied_final = backups_dir.join("always-occupied.final");
        let final_sentinel = b"KEEP-OCCUPIED-FINAL";
        fs::write(&occupied_final, final_sentinel).expect("write final sentinel");

        let err_final = create_verified_backup_with(
            catalog.connection(),
            &db_path,
            &backups_dir,
            1,
            |_| owned_tmp.clone(),
            |_| occupied_final.clone(),
        )
        .expect_err("exhausted final candidates must fail");
        assert!(matches!(err_final, CatalogError::BackupFailed { .. }));
        assert!(
            !owned_tmp.exists(),
            "owned temp file must be cleaned up on publish failure"
        );
        assert_eq!(fs::read(&occupied_final).unwrap(), final_sentinel);
    }
}
