use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use walkdir::WalkDir;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
};

use super::identity::{self, Digest, PathAbsence, Snapshot};
use super::{Result, art, write};
use crate::app::config::reject_network_path;
use crate::db::writer::CatalogWriter;

pub(crate) fn blob(path: &Path) -> Vec<u8> {
    path.as_os_str()
        .encode_wide()
        .flat_map(u16::to_le_bytes)
        .collect()
}

pub(crate) fn decode(bytes: &[u8]) -> Result<PathBuf> {
    let (pairs, tail) = bytes.as_chunks::<2>();
    let units: Vec<_> = pairs.iter().copied().map(u16::from_le_bytes).collect();
    if !tail.is_empty() || units.contains(&0) || units.is_empty() {
        return Err("Invalid root path in catalog".into());
    }
    Ok(OsString::from_wide(&units).into())
}

pub(crate) fn reparse(meta: &fs::Metadata) -> bool {
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
}

// The first eight bytes identify the volume. The rest identify the opened object.
pub(crate) fn inspect(path: &Path) -> io::Result<([u8; 24], fs::Metadata)> {
    let file = File::options()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    let meta = file.metadata()?;
    if reparse(&meta) {
        return Err(io::Error::other("Reparse point"));
    }
    let mut info = FILE_ID_INFO::default();
    // SAFETY: file owns the handle throughout the call and info is the requested output type.
    unsafe {
        GetFileInformationByHandleEx(
            HANDLE(file.as_raw_handle()),
            FileIdInfo,
            (&raw mut info).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )?;
    }
    let mut key = [0; 24];
    key[..8].copy_from_slice(&info.VolumeSerialNumber.to_le_bytes());
    key[8..].copy_from_slice(&info.FileId.Identifier);
    Ok((key, meta))
}

pub(crate) fn directory(path: &Path) -> Result<[u8; 24]> {
    if path.components().any(|c| matches!(c, Component::ParentDir))
        || !path.is_absolute()
        || !matches!(path.components().next(),
        Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
    {
        return Err("Choose an absolute local drive path".into());
    }
    reject_network_path(path)?;
    for parent in path.ancestors() {
        if reparse(&fs::symlink_metadata(parent)?) {
            return Err("Choose a directory outside reparse points".into());
        }
    }
    let (key, meta) = inspect(path)?;
    if !meta.is_dir() {
        return Err("Choose a directory".into());
    }
    fs::read_dir(path)?;
    Ok(key)
}

pub(super) struct Root {
    pub id: i64,
    pub path: PathBuf,
    key: Vec<u8>,
}

impl Root {
    pub(super) fn valid(&self) -> bool {
        identity::root_accessible(&self.path, &self.key)
    }

    pub(super) fn covers(&self, path: &Path) -> bool {
        contains(path, &self.key).unwrap_or(true)
    }

    pub(super) fn is_within(&self, path: &Path) -> bool {
        match inspect(path) {
            Ok((key, _)) => contains(&self.path, &key).unwrap_or(true),
            Err(err) => err.kind() != io::ErrorKind::NotFound,
        }
    }
}

pub(super) fn detach(writer: &CatalogWriter, id: i64) -> Result<()> {
    write(writer, move |tx| {
        if tx.execute(
            "UPDATE roots SET state='detached' WHERE id=? AND state!='detached'",
            [id],
        )? != 1
        {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        Ok(())
    })
}

pub(super) fn roots(db: &Connection) -> Result<Vec<Root>> {
    let mut query =
        db.prepare("SELECT id,path,volume FROM roots WHERE state!='detached' ORDER BY id")?;
    let mut rows = query.query([])?;
    let mut roots = Vec::new();
    while let Some(row) = rows.next()? {
        roots.push(Root {
            id: row.get(0)?,
            path: decode(&row.get::<_, Vec<u8>>(1)?)?,
            key: row.get::<_, Option<Vec<u8>>>(2)?.unwrap_or_default(),
        });
    }
    Ok(roots)
}

fn contains(path: &Path, key: &[u8]) -> Result<bool> {
    for ancestor in fs::canonicalize(path)?.ancestors() {
        if inspect(ancestor)?.0 == key {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn add(writer: &CatalogWriter, db: &Connection, path: PathBuf) -> Result<Root> {
    let key = directory(&path)?;
    for other in roots(db)? {
        if path.starts_with(&other.path)
            || other.path.starts_with(&path)
            || contains(&path, &other.key)?
            || (other.key.get(..8) == Some(&key[..8]) && contains(&other.path, &key)?)
        {
            return Err("Root overlaps an existing library".into());
        }
    }
    let bytes = blob(&path);
    let label = path.display().to_string();
    let id = write(writer, move |tx| {
        tx.query_row(
            "INSERT INTO roots(path,volume,label,state) VALUES(?,?,?,'online')
             ON CONFLICT(path) DO UPDATE SET state='online'
             WHERE roots.state='detached' AND roots.volume=excluded.volume RETURNING id",
            params![bytes, key.as_slice(), label],
            |r| r.get(0),
        )
    })?;
    Ok(Root {
        id,
        path,
        key: key.to_vec(),
    })
}

pub(super) fn verify_relink(db: &Connection, old: i64, new: i64) -> Result<()> {
    let roots = roots(db)?;
    for track in [old, new] {
        let (id, bytes) = db.query_row(
            "SELECT root_id,rel FROM locations WHERE track_id=?",
            [track],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?)),
        )?;
        let root = roots.iter().find(|r| r.id == id).ok_or("Detached root")?;
        let rel = decode(&bytes)?;
        let expected = if track == old {
            PathAbsence::Absent
        } else {
            PathAbsence::Present
        };
        if !identity::root_accessible(&root.path, &root.key)
            || identity::old_path_state(&root.path, &rel) != expected
        {
            return Err("Path changed or offline. Rescan before relinking.".into());
        }
        if track == new {
            let file = snapshot(root, &root.path.join(rel))?;
            db.query_row(
                "SELECT 1 FROM locations WHERE track_id=? AND volume=? AND file_id=?
                 AND birth_ticks=? AND size=? AND mtime_ticks=?",
                params![
                    track,
                    &file.key[..8],
                    &file.key[8..],
                    file.birth,
                    file.size,
                    file.modified
                ],
                |_| Ok(()),
            )?;
        }
    }
    Ok(())
}

fn snapshot(root: &Root, path: &Path) -> Result<Snapshot> {
    let (key, meta) = inspect(path)?;
    if !meta.is_file() || key[..8] != root.key[..8] {
        return Err("File changed during enumeration".into());
    }
    Ok(Snapshot {
        rel: path.strip_prefix(&root.path)?.into(),
        key,
        size: meta.file_size().try_into()?,
        modified: meta.last_write_time() as i64,
        birth: meta.creation_time() as i64,
    })
}

enum Observation {
    Seen {
        snapshot: Snapshot,
        art_key: Option<String>,
        digest: Option<Digest>,
    },
    Parsed {
        snapshot: Snapshot,
        digest: Option<Digest>,
        parsed: Box<std::result::Result<super::tags::Media, String>>,
    },
}

impl Observation {
    fn snapshot(&self) -> &Snapshot {
        match self {
            Self::Seen { snapshot, .. } | Self::Parsed { snapshot, .. } => snapshot,
        }
    }
}

#[derive(Clone, Copy)]
struct Pass {
    root: i64,
    generation: i64,
    rebuild: bool,
}

impl Pass {
    fn check(self, tx: &Transaction) -> rusqlite::Result<()> {
        tx.query_row(
            "SELECT 1 FROM scans JOIN roots ON roots.id=scans.root_id
             WHERE root_id=? AND generation=? AND scans.state='running' AND roots.state='online'",
            (self.root, self.generation),
            |_| Ok(()),
        )
    }

    fn observe(
        self,
        db: &Connection,
        root: &Root,
        path: &Path,
        art_dir: &Path,
        cancel: &AtomicBool,
        fingerprint_budget: &mut u32,
    ) -> Result<Observation> {
        let f = snapshot(root, path)?;
        let same = db
            .prepare_cached(
                "SELECT l.digest, t.art_key,
                    (l.volume IS NULL OR l.volume=?3) AND (l.file_id IS NULL OR l.file_id=?4)
                        AND (l.birth_ticks IS NULL OR l.birth_ticks=?5),
                    l.size=?6 AND l.mtime_ticks=?7,
                    d.track_id IS NOT NULL AND t.play_issue IS NOT 'Cannot read file'
                 FROM locations l JOIN tracks t ON t.id=l.track_id
                 LEFT JOIN search_docs d ON d.track_id=l.track_id
                 WHERE l.root_id=?1 AND l.rel=?2 AND l.state!='retired'",
            )?
            .query_row(
                params![
                    self.root,
                    blob(&f.rel),
                    &f.key[..8],
                    &f.key[8..],
                    f.birth,
                    f.size,
                    f.modified
                ],
                |r| {
                    Ok((
                        r.get::<_, Option<Vec<u8>>>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, bool>(2)?,
                        r.get::<_, bool>(3)?,
                        r.get::<_, bool>(4)?,
                    ))
                },
            )
            .optional()?;
        if let Some((old_digest, art_key, compatible, same_stat, ready)) = same
            && !self.rebuild
            && compatible
            && same_stat
            && ready
        {
            let recovered = if art_key.as_deref().is_some_and(|k| art::intact(art_dir, k)) {
                None
            } else {
                // Backfill pre-art catalogs and repair evictions without rewriting metadata.
                art::cache(path, art_dir)
            };
            let mut digest_update = None;
            let has_digest = old_digest
                .as_deref()
                .is_some_and(|digest| digest.len() == identity::DIGEST_LEN);
            if !has_digest && *fingerprint_budget > 0 {
                *fingerprint_budget -= 1;
                if let Ok(Some(digest)) = identity::digest_file(path, cancel) {
                    digest_update = Some(digest);
                }
            }
            if (recovered.is_some() || digest_update.is_some()) && snapshot(root, path)? != f {
                return Err("File changed while reading".into());
            }
            return Ok(Observation::Seen {
                snapshot: f,
                art_key: recovered,
                digest: digest_update,
            });
        }
        let mut parsed = std::panic::catch_unwind(|| super::tags::read(path))
            .map_err(|_| "Media parser failed".to_string())
            .and_then(|r| {
                r.map_err(|e| {
                    if e.downcast_ref::<io::Error>()
                        .is_some_and(|e| e.kind() != io::ErrorKind::UnexpectedEof)
                    {
                        "Cannot read file".to_string()
                    } else {
                        "Invalid or unsupported media".to_string()
                    }
                })
            });
        if let Ok(media) = &mut parsed {
            media.art_key = art::cache(path, art_dir);
        }
        let digest = match identity::digest_file(path, cancel) {
            Ok(Some(digest)) => Some(digest),
            _ => None,
        };
        if snapshot(root, path)? != f {
            return Err("File changed while reading".into());
        }
        Ok(Observation::Parsed {
            snapshot: f,
            digest,
            parsed: Box::new(parsed),
        })
    }

    fn batch(self, tx: &Transaction, files: Vec<Observation>) -> rusqlite::Result<usize> {
        self.check(tx)?;
        let mut same = 0;
        let mut lookup = tx.prepare_cached(
            "SELECT id,(volume IS NULL OR volume=?1) AND (file_id IS NULL OR file_id=?2)
                AND (birth_ticks IS NULL OR birth_ticks=?3),
                volume IS NOT NULL AND file_id IS NOT NULL AND birth_ticks IS NOT NULL
                AND size=? AND mtime_ticks=?,track_id
             FROM locations WHERE root_id=? AND rel=? AND state!='retired'",
        )?;
        for observation in &files {
            let file = observation.snapshot();
            let rel = blob(&file.rel);
            let (volume, id) = file.key.split_at(8);
            let known = lookup
                .query_row(
                    params![
                        volume,
                        id,
                        file.birth,
                        file.size,
                        file.modified,
                        self.root,
                        rel
                    ],
                    |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, bool>(1)?,
                            row.get::<_, bool>(2)?,
                            row.get::<_, i64>(3)?,
                        ))
                    },
                )
                .optional()?;
            let title = file.rel.file_stem().unwrap_or_default().to_string_lossy();
            let parent = blob(file.rel.parent().unwrap());
            match observation {
                Observation::Seen {
                    art_key, digest, ..
                } => {
                    let Some((location, true, _, track)) = known else {
                        return Err(rusqlite::Error::InvalidQuery);
                    };
                    if let Some(key) = art_key {
                        tx.execute("UPDATE tracks SET art_key=? WHERE id=?", (key, track))?;
                    }
                    if let Some(digest) = digest {
                        tx.prepare_cached(
                            "UPDATE locations SET seen_gen=?,state='present',digest=? WHERE id=?",
                        )?
                        .execute((
                            self.generation,
                            digest.as_slice(),
                            location,
                        ))?;
                    } else {
                        tx.prepare_cached(
                            "UPDATE locations SET seen_gen=?,state='present' WHERE id=?",
                        )?
                        .execute((self.generation, location))?;
                    }
                    same += 1;
                }
                Observation::Parsed {
                    snapshot,
                    digest,
                    parsed,
                } => {
                    let digest_bytes = digest.as_ref().map(|digest| digest.as_slice());
                    match known {
                        Some((location, true, _, track)) => {
                            tx.prepare_cached(
                                "UPDATE locations SET volume=?,file_id=?,birth_ticks=?,size=?,mtime_ticks=?,digest=?,
                                seen_gen=?,state='present' WHERE id=?",
                            )?
                            .execute((
                                volume,
                                id,
                                file.birth,
                                file.size,
                                file.modified,
                                digest_bytes,
                                self.generation,
                                location,
                            ))?;
                            crate::db::writer::index_track(
                                tx,
                                track,
                                self.root,
                                &parent,
                                &title,
                                parsed.as_ref().as_ref().map_err(String::as_str),
                            )?;
                        }
                        Some((_, false, _, _)) | None => {
                            crate::db::writer::stage_observation(
                                tx,
                                self.root,
                                self.generation,
                                snapshot,
                                digest.as_ref(),
                                parsed.as_ref(),
                            )?;
                        }
                    }
                }
            }
        }
        tx.execute(
            "UPDATE scans SET processed=processed+? WHERE root_id=?",
            (files.len() as i64, self.root),
        )?;
        Ok(same)
    }
}

#[derive(Default)]
struct Counts {
    processed: usize,
    same: usize,
    errors: i64,
}

impl Counts {
    fn report(&self, id: i64, state: &str, started: Instant) -> String {
        format!(
            "#{id} {state} {} found, {} same, {} updated, {} errors, {}s",
            self.processed,
            self.same,
            self.processed - self.same,
            self.errors,
            started.elapsed().as_secs()
        )
    }
}

pub(super) struct Pending {
    pass: Pass,
    counts: Counts,
    started: Instant,
    failure: Option<Box<dyn std::error::Error>>,
}

pub(super) struct Scanner<'a> {
    pub art_dir: PathBuf,
    pub writer: &'a CatalogWriter,
    pub db: &'a Connection,
    pub cancel: Arc<AtomicBool>,
    pub progress: &'a dyn Fn(String),
}

impl Scanner<'_> {
    // A skipped junction is harmless unless it hides previously indexed paths.
    fn hides_locations(&self, root: &Root, path: &Path) -> Result<bool> {
        let rel = path.strip_prefix(&root.path)?;
        let len = i64::try_from(rel.as_os_str().encode_wide().count() * 2)?;
        // A case-only rename can hide an old subtree. Never fold stored path keys.
        let mut stmt = self.db.prepare(
            "SELECT substr(rel,1,?2) FROM locations WHERE root_id=?1 AND state='present'
             AND (length(rel)=?2 OR substr(rel,?2+1,2)=x'5c00')",
        )?;
        let mut rows = stmt.query((root.id, len))?;
        let folded = rel.to_str().map(str::to_uppercase);
        while let Some(row) = rows.next()? {
            if self.cancel.load(Ordering::Acquire) {
                return Ok(true);
            }
            let prefix = decode(row.get_ref(0)?.as_blob()?)?;
            match (prefix.to_str(), &folded) {
                (Some(old), Some(current)) if old.to_uppercase() != *current => {}
                _ => return Ok(true),
            }
        }
        Ok(false)
    }

    #[cfg(test)]
    pub fn run(&self, root: &Root) -> Result<(bool, String)> {
        self.walk(root, |entry| entry.metadata().map_err(Into::into))
    }

    #[cfg(test)]
    fn walk(
        &self,
        root: &Root,
        metadata: impl Fn(&walkdir::DirEntry) -> io::Result<fs::Metadata>,
    ) -> Result<(bool, String)> {
        write(self.writer, crate::db::writer::clear_identity_stage_all)?;
        let pending = self.enumerate(root, metadata, false)?;
        self.finish(root, pending)
    }

    fn confirmed_absent(&self, root: i64, generation: i64) -> Result<HashSet<i64>> {
        if self.cancel.load(Ordering::Acquire) {
            return Ok(HashSet::new());
        }
        let candidates = write(self.writer, move |tx| {
            crate::db::writer::identity_candidates(tx, root, generation)
        })?;
        let mut roots: HashMap<i64, Option<PathBuf>> = HashMap::new();
        let mut absent = HashSet::new();
        for candidate in candidates {
            if self.cancel.load(Ordering::Acquire) {
                break;
            }
            let verified = roots.entry(candidate.root_id).or_insert_with(|| {
                let path = decode(&candidate.root_path).ok()?;
                let key = candidate.root_volume.as_deref()?;
                identity::root_accessible(&path, key).then_some(path)
            });
            let Some(root_path) = verified.as_deref() else {
                continue;
            };
            let Ok(rel) = decode(&candidate.rel) else {
                continue;
            };
            if identity::old_path_state(root_path, &rel) == PathAbsence::Absent {
                absent.insert(candidate.location_id);
            }
        }
        Ok(absent)
    }

    pub(super) fn enumerate(
        &self,
        root: &Root,
        metadata: impl Fn(&walkdir::DirEntry) -> io::Result<fs::Metadata>,
        rebuild: bool,
    ) -> Result<Pending> {
        let id = root.id;
        let started = Instant::now();
        if !root.valid() {
            write(self.writer, move |tx| {
                tx.execute(
                    "UPDATE roots SET state='offline' WHERE id=? AND state!='detached'",
                    [id],
                )?;
                Ok(())
            })?;
            return Err(format!("Root {id} offline or identity changed").into());
        }
        let generation = write(self.writer, move |tx| {
            if tx.execute(
                "UPDATE roots SET state='online' WHERE id=? AND state!='detached'",
                [id],
            )? != 1
            {
                return Err(rusqlite::Error::QueryReturnedNoRows);
            }
            tx.query_row("INSERT INTO scans(root_id,generation,state,started_ms)
                VALUES(?,1,'running',CAST(unixepoch('subsec')*1000 AS INTEGER))
                ON CONFLICT(root_id) DO UPDATE SET generation=generation+1,state='running',
                processed=0,errors=0,started_ms=excluded.started_ms WHERE generation<9223372036854775807
                RETURNING generation", [id], |r| r.get(0))
        })?;
        let pass = Pass {
            root: id,
            generation,
            rebuild,
        };
        let mut counts = Counts::default();
        let report = |c: &Counts, state: &str| c.report(id, state, started);
        (self.progress)(report(&counts, "running"));
        let mut batch = Vec::with_capacity(32);
        let mut fingerprint_budget = 64u32;
        let mut since = Instant::now();
        let mut entries = WalkDir::new(&root.path)
            .follow_root_links(false)
            .follow_links(false)
            .min_depth(1)
            .into_iter();
        let mut failure = None;
        while !self.cancel.load(Ordering::Acquire) {
            let entry = entries.next();
            let done = entry.is_none();
            match entry {
                Some(Err(_)) => counts.errors += 1,
                Some(Ok(entry)) => {
                    let path = entry.path();
                    match metadata(&entry) {
                        Err(_) => {
                            counts.errors += 1;
                            if entry.file_type().is_dir() {
                                entries.skip_current_dir();
                            }
                        }
                        Ok(meta) if reparse(&meta) => {
                            if self.hides_locations(root, path).unwrap_or(true) {
                                counts.errors += 1;
                            }
                            if entry.file_type().is_dir() {
                                entries.skip_current_dir();
                            }
                        }
                        Ok(meta) if meta.is_file() && supported(path) => {
                            match pass.observe(
                                self.db,
                                root,
                                path,
                                &self.art_dir,
                                &self.cancel,
                                &mut fingerprint_budget,
                            ) {
                                Ok(file) => batch.push(file),
                                Err(_) => counts.errors += 1,
                            }
                        }
                        _ => {}
                    }
                }
                None => {}
            }
            if self.cancel.load(Ordering::Acquire) {
                break;
            }
            if done || batch.len() == 32 || since.elapsed() >= Duration::from_millis(50) {
                if !batch.is_empty() {
                    let files = std::mem::replace(&mut batch, Vec::with_capacity(32));
                    let n = files.len();
                    match write(self.writer, move |tx| pass.batch(tx, files)) {
                        Ok(same) => {
                            counts.processed += n;
                            counts.same += same;
                        }
                        Err(err) => {
                            counts.errors += 1;
                            failure = Some(err);
                            break;
                        }
                    }
                }
                (self.progress)(report(&counts, "running"));
                since = Instant::now();
            }
            if done {
                break;
            }
        }
        Ok(Pending {
            pass,
            counts,
            started,
            failure,
        })
    }

    pub(super) fn finish(&self, root: &Root, pending: Pending) -> Result<(bool, String)> {
        let Pending {
            pass,
            mut counts,
            started,
            failure,
        } = pending;
        let Pass {
            root: id,
            generation,
            ..
        } = pass;
        let absent = if counts.errors == 0 {
            self.confirmed_absent(id, generation)?
        } else {
            HashSet::new()
        };
        let mut after = 0;
        while counts.errors == 0 && !self.cancel.load(Ordering::Acquire) {
            let batch = write(self.writer, move |tx| {
                crate::db::writer::staged_snapshots(tx, id, generation, after)
            })?;
            let Some((last, _)) = batch.last() else { break };
            after = *last;
            if batch.iter().any(|(_, file)| {
                snapshot(root, &root.path.join(&file.rel)).as_ref().ok() != Some(file)
            }) {
                counts.errors += 1;
            }
        }
        let online = identity::root_accessible(&root.path, &root.key);
        if !online {
            counts.errors += 1;
        }

        let cancel = self.cancel.clone();
        let errors = counts.errors;
        let state = write(self.writer, move |tx| {
            pass.check(tx)?;

            let state = if cancel.load(Ordering::Acquire) {
                "cancelled"
            } else if errors != 0 {
                "partial"
            } else {
                tx.execute_batch("SAVEPOINT sweep")?;
                crate::db::writer::reconcile_staged(tx, id, generation, &absent, &cancel)?;
                tx.execute("UPDATE locations SET state='missing' WHERE root_id=? AND seen_gen<? AND state='present'",
                    (id,generation))?;
                if cancel.load(Ordering::Acquire) {
                    tx.execute_batch("ROLLBACK TO sweep; RELEASE sweep")?;
                    "cancelled"
                } else {
                    tx.execute_batch("RELEASE sweep")?;
                    "complete"
                }
            };
            if !online {
                tx.execute("UPDATE roots SET state='offline' WHERE id=?", [id])?;
            }
            tx.execute(
                "UPDATE scans SET state=?,errors=? WHERE root_id=?",
                (state, errors, id),
            )?;

            Ok(state)
        })?;
        if let Some(err) = failure {
            return Err(err);
        }
        Ok((state == "complete", counts.report(id, state, started)))
    }
}

fn supported(path: &Path) -> bool {
    path.extension().is_some_and(|ext| {
        [
            "mp3", "flac", "wav", "wave", "m4a", "mp4", "aac", "adts", "ogg", "oga", "opus", "alac",
        ]
        .iter()
        .any(|s| ext.eq_ignore_ascii_case(s))
    })
}

#[cfg(test)]
mod tests;
