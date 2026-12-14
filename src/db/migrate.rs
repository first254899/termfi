use std::ffi::{OsStr, OsString};
use std::fs::{self, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::backup::Backup;
use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS, WIN32_ERROR};
use windows::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};
use windows::core::PCWSTR;

use super::{CatalogError, LATEST_SCHEMA_VERSION};

const MAX_CANDIDATE_ATTEMPTS: usize = 64;

static ARTIFACT_SEQ: AtomicU64 = AtomicU64::new(0);

/// Static catalog migration step.
#[derive(Debug, Clone, Copy)]
pub struct Migration {
    pub version: u32,
    pub sql: &'static str,
}

/// Ordered catalog migrations bundled into the executable.
pub const MIGRATIONS: &[Migration] = &[Migration {
    version: 1,
    sql: include_str!("../../migrations/0001.sql"),
}];

/// Result of read-only schema and migration-ledger inspection before any write occurs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemaState {
    /// Empty database file with `user_version = 0` and no user schema objects.
    Fresh,
    /// Valid catalog at `version` (`1..=LATEST_SCHEMA_VERSION`) whose `user_version` and
    /// `migrations` ledger agree.
    AtVersion(u32),
}

/// Inspect `PRAGMA user_version` and the `migrations` ledger without mutating the database.
pub fn inspect_schema(conn: &Connection, path: &Path) -> Result<SchemaState, CatalogError> {
    let raw_user_version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|source| CatalogError::Sqlite {
            path: path.to_path_buf(),
            operation: "read PRAGMA user_version",
            source,
        })?;

    if raw_user_version < 0 || u32::try_from(raw_user_version).is_err() {
        return Err(CatalogError::SchemaLedgerMismatch {
            path: path.to_path_buf(),
            user_version: 0,
            ledger_versions: Vec::new(),
            detail: format!("invalid PRAGMA user_version value {raw_user_version}"),
        });
    }
    let user_version = raw_user_version as u32;

    let has_migrations_table: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'migrations')",
            [],
            |row| row.get(0),
        )
        .map_err(|source| CatalogError::Sqlite {
            path: path.to_path_buf(),
            operation: "check migrations table existence",
            source,
        })?;

    let mut ledger_versions = Vec::new();
    if has_migrations_table {
        let mut stmt = conn
            .prepare("SELECT version FROM migrations ORDER BY version ASC")
            .map_err(|source| CatalogError::Sqlite {
                path: path.to_path_buf(),
                operation: "prepare migrations ledger query",
                source,
            })?;
        let rows = stmt
            .query_map([], |row| row.get::<_, i64>(0))
            .map_err(|source| CatalogError::Sqlite {
                path: path.to_path_buf(),
                operation: "read migrations ledger",
                source,
            })?;
        for row in rows {
            let raw = row.map_err(|source| CatalogError::Sqlite {
                path: path.to_path_buf(),
                operation: "decode migrations ledger row",
                source,
            })?;
            if raw <= 0 || u32::try_from(raw).is_err() {
                return Err(CatalogError::SchemaLedgerMismatch {
                    path: path.to_path_buf(),
                    user_version,
                    ledger_versions,
                    detail: format!("invalid migration version {raw} in migrations ledger"),
                });
            }
            ledger_versions.push(raw as u32);
        }
    }

    let max_ledger = ledger_versions.last().copied().unwrap_or(0);
    let max_seen = user_version.max(max_ledger);
    if max_seen > LATEST_SCHEMA_VERSION {
        return Err(CatalogError::NewerSchema {
            path: path.to_path_buf(),
            found_version: max_seen,
            max_supported: LATEST_SCHEMA_VERSION,
        });
    }

    if !has_migrations_table {
        if user_version != 0 {
            return Err(CatalogError::SchemaLedgerMismatch {
                path: path.to_path_buf(),
                user_version,
                ledger_versions,
                detail: "PRAGMA user_version is non-zero but migrations table is missing"
                    .to_string(),
            });
        }

        let object_count: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master \
                 WHERE type IN ('table', 'view', 'index', 'trigger') \
                 AND lower(substr(name, 1, 7)) <> 'sqlite_'",
                [],
                |row| row.get(0),
            )
            .map_err(|source| CatalogError::Sqlite {
                path: path.to_path_buf(),
                operation: "count existing schema objects",
                source,
            })?;

        if object_count > 0 {
            return Err(CatalogError::UnrecognizedCatalog {
                path: path.to_path_buf(),
                object_count,
            });
        }

        return Ok(SchemaState::Fresh);
    }

    if user_version == 0 {
        return Err(CatalogError::SchemaLedgerMismatch {
            path: path.to_path_buf(),
            user_version,
            ledger_versions,
            detail: "migrations table exists while PRAGMA user_version is 0".to_string(),
        });
    }

    let expected: Vec<u32> = (1..=user_version).collect();
    if ledger_versions != expected {
        return Err(CatalogError::SchemaLedgerMismatch {
            path: path.to_path_buf(),
            user_version,
            ledger_versions,
            detail: format!(
                "expected contiguous ledger {expected:?} for user_version={user_version}"
            ),
        });
    }

    if user_version >= 1 {
        validate_v1_schema_objects(conn, path)?;
    }

    Ok(SchemaState::AtVersion(user_version))
}

#[derive(Debug, Clone, Copy)]
enum ExpectedObjectKind {
    Table,
    Fts5VirtualTable,
    Index,
    Trigger,
}

impl ExpectedObjectKind {
    fn label(self) -> &'static str {
        match self {
            Self::Table => "table",
            Self::Fts5VirtualTable => "fts5 virtual table",
            Self::Index => "index",
            Self::Trigger => "trigger",
        }
    }
}

struct RequiredSchemaObject {
    name: &'static str,
    kind: ExpectedObjectKind,
}

const REQUIRED_V1_OBJECTS: &[RequiredSchemaObject] = &[
    // Core tables
    RequiredSchemaObject {
        name: "migrations",
        kind: ExpectedObjectKind::Table,
    },
    RequiredSchemaObject {
        name: "roots",
        kind: ExpectedObjectKind::Table,
    },
    RequiredSchemaObject {
        name: "scans",
        kind: ExpectedObjectKind::Table,
    },
    RequiredSchemaObject {
        name: "artists",
        kind: ExpectedObjectKind::Table,
    },
    RequiredSchemaObject {
        name: "albums",
        kind: ExpectedObjectKind::Table,
    },
    RequiredSchemaObject {
        name: "genres",
        kind: ExpectedObjectKind::Table,
    },
    RequiredSchemaObject {
        name: "tracks",
        kind: ExpectedObjectKind::Table,
    },
    RequiredSchemaObject {
        name: "locations",
        kind: ExpectedObjectKind::Table,
    },
    RequiredSchemaObject {
        name: "folders",
        kind: ExpectedObjectKind::Table,
    },
    RequiredSchemaObject {
        name: "track_artists",
        kind: ExpectedObjectKind::Table,
    },
    RequiredSchemaObject {
        name: "track_genres",
        kind: ExpectedObjectKind::Table,
    },
    RequiredSchemaObject {
        name: "playlists",
        kind: ExpectedObjectKind::Table,
    },
    RequiredSchemaObject {
        name: "playlist_tracks",
        kind: ExpectedObjectKind::Table,
    },
    RequiredSchemaObject {
        name: "favorites",
        kind: ExpectedObjectKind::Table,
    },
    RequiredSchemaObject {
        name: "history",
        kind: ExpectedObjectKind::Table,
    },
    RequiredSchemaObject {
        name: "stats",
        kind: ExpectedObjectKind::Table,
    },
    RequiredSchemaObject {
        name: "queue_entries",
        kind: ExpectedObjectKind::Table,
    },
    RequiredSchemaObject {
        name: "session",
        kind: ExpectedObjectKind::Table,
    },
    RequiredSchemaObject {
        name: "shuffle_order",
        kind: ExpectedObjectKind::Table,
    },
    RequiredSchemaObject {
        name: "shuffle_history",
        kind: ExpectedObjectKind::Table,
    },
    RequiredSchemaObject {
        name: "search_docs",
        kind: ExpectedObjectKind::Table,
    },
    // External-content FTS5 virtual tables
    RequiredSchemaObject {
        name: "tokens",
        kind: ExpectedObjectKind::Fts5VirtualTable,
    },
    RequiredSchemaObject {
        name: "substrings",
        kind: ExpectedObjectKind::Fts5VirtualTable,
    },
    // Explicit indexes
    RequiredSchemaObject {
        name: "albums_browse",
        kind: ExpectedObjectKind::Index,
    },
    RequiredSchemaObject {
        name: "albums_artist",
        kind: ExpectedObjectKind::Index,
    },
    RequiredSchemaObject {
        name: "tracks_title",
        kind: ExpectedObjectKind::Index,
    },
    RequiredSchemaObject {
        name: "tracks_album",
        kind: ExpectedObjectKind::Index,
    },
    RequiredSchemaObject {
        name: "current_path",
        kind: ExpectedObjectKind::Index,
    },
    RequiredSchemaObject {
        name: "folder_children",
        kind: ExpectedObjectKind::Index,
    },
    RequiredSchemaObject {
        name: "file_identity",
        kind: ExpectedObjectKind::Index,
    },
    RequiredSchemaObject {
        name: "file_digest",
        kind: ExpectedObjectKind::Index,
    },
    RequiredSchemaObject {
        name: "missing_sweep",
        kind: ExpectedObjectKind::Index,
    },
    RequiredSchemaObject {
        name: "folders_page",
        kind: ExpectedObjectKind::Index,
    },
    RequiredSchemaObject {
        name: "artist_tracks",
        kind: ExpectedObjectKind::Index,
    },
    RequiredSchemaObject {
        name: "genre_tracks",
        kind: ExpectedObjectKind::Index,
    },
    RequiredSchemaObject {
        name: "history_recent",
        kind: ExpectedObjectKind::Index,
    },
    RequiredSchemaObject {
        name: "history_track",
        kind: ExpectedObjectKind::Index,
    },
    RequiredSchemaObject {
        name: "remaining_slots",
        kind: ExpectedObjectKind::Index,
    },
    // FTS synchronization triggers
    RequiredSchemaObject {
        name: "search_insert",
        kind: ExpectedObjectKind::Trigger,
    },
    RequiredSchemaObject {
        name: "search_delete",
        kind: ExpectedObjectKind::Trigger,
    },
    RequiredSchemaObject {
        name: "search_update",
        kind: ExpectedObjectKind::Trigger,
    },
];

fn is_virtual_table_sql(sql: Option<&str>) -> bool {
    let Some(raw) = sql else {
        return false;
    };
    let normalized = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    normalized
        .to_ascii_lowercase()
        .starts_with("create virtual table ")
}

fn is_fts5_virtual_table_sql(sql: Option<&str>) -> bool {
    let Some(raw) = sql else {
        return false;
    };
    let normalized = raw
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    normalized.starts_with("create virtual table ") && normalized.contains(" using fts5")
}

/// Read-only validation that all required v1 catalog objects exist with their contracted types.
fn validate_v1_schema_objects(conn: &Connection, path: &Path) -> Result<(), CatalogError> {
    let mut stmt = conn
        .prepare(
            "SELECT name, type, sql FROM sqlite_master \
             WHERE type IN ('table', 'view', 'index', 'trigger') \
             AND lower(substr(name, 1, 7)) <> 'sqlite_'",
        )
        .map_err(|source| CatalogError::Sqlite {
            path: path.to_path_buf(),
            operation: "prepare v1 schema object inspection",
            source,
        })?;

    let objects: Vec<(String, String, Option<String>)> = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .map_err(|source| CatalogError::Sqlite {
            path: path.to_path_buf(),
            operation: "query v1 schema objects",
            source,
        })?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|source| CatalogError::Sqlite {
            path: path.to_path_buf(),
            operation: "decode v1 schema object row",
            source,
        })?;

    for req in REQUIRED_V1_OBJECTS {
        let same_name: Vec<&(String, String, Option<String>)> = objects
            .iter()
            .filter(|(name, _, _)| name.eq_ignore_ascii_case(req.name))
            .collect();

        match req.kind {
            ExpectedObjectKind::Table => {
                if let Some((_, _, sql)) = same_name.iter().find(|(_, ty, _)| ty == "table") {
                    if is_virtual_table_sql(sql.as_deref()) {
                        return Err(CatalogError::SchemaObjectInvalid {
                            path: path.to_path_buf(),
                            object_name: req.name.to_string(),
                            expected_type: req.kind.label(),
                            found_type: Some("virtual table".to_string()),
                            detail: "v1 schema requires a regular table".to_string(),
                        });
                    }
                    continue;
                }
                let found_type = same_name.first().map(|(_, ty, _)| ty.clone());
                return Err(CatalogError::SchemaObjectInvalid {
                    path: path.to_path_buf(),
                    object_name: req.name.to_string(),
                    expected_type: req.kind.label(),
                    found_type,
                    detail: "required by v1 catalog migration".to_string(),
                });
            }
            ExpectedObjectKind::Fts5VirtualTable => {
                if let Some((_, _, sql)) = same_name.iter().find(|(_, ty, _)| ty == "table") {
                    if is_fts5_virtual_table_sql(sql.as_deref()) {
                        continue;
                    }
                    let actual = if is_virtual_table_sql(sql.as_deref()) {
                        "non-fts5 virtual table"
                    } else {
                        "table"
                    };
                    return Err(CatalogError::SchemaObjectInvalid {
                        path: path.to_path_buf(),
                        object_name: req.name.to_string(),
                        expected_type: req.kind.label(),
                        found_type: Some(actual.to_string()),
                        detail: "v1 schema requires an external-content FTS5 virtual table"
                            .to_string(),
                    });
                }
                let found_type = same_name.first().map(|(_, ty, _)| ty.clone());
                return Err(CatalogError::SchemaObjectInvalid {
                    path: path.to_path_buf(),
                    object_name: req.name.to_string(),
                    expected_type: req.kind.label(),
                    found_type,
                    detail: "required by v1 catalog migration".to_string(),
                });
            }
            ExpectedObjectKind::Index => {
                if same_name.iter().any(|(_, ty, _)| ty == "index") {
                    continue;
                }
                let found_type = same_name.first().map(|(_, ty, _)| ty.clone());
                return Err(CatalogError::SchemaObjectInvalid {
                    path: path.to_path_buf(),
                    object_name: req.name.to_string(),
                    expected_type: req.kind.label(),
                    found_type,
                    detail: "required by v1 catalog migration".to_string(),
                });
            }
            ExpectedObjectKind::Trigger => {
                if same_name.iter().any(|(_, ty, _)| ty == "trigger") {
                    continue;
                }
                let found_type = same_name.first().map(|(_, ty, _)| ty.clone());
                return Err(CatalogError::SchemaObjectInvalid {
                    path: path.to_path_buf(),
                    object_name: req.name.to_string(),
                    expected_type: req.kind.label(),
                    found_type,
                    detail: "required by v1 catalog migration".to_string(),
                });
            }
        }
    }

    Ok(())
}

/// Apply all pending migrations in ascending order, each inside an `IMMEDIATE` transaction.
pub fn apply_pending_migrations(
    conn: &mut Connection,
    path: &Path,
    current_version: u32,
) -> Result<(), CatalogError> {
    apply_migrations_with(conn, path, current_version, MIGRATIONS, |_, _| Ok(()))
}

/// Apply migrations with an optional pre-commit hook (used for deterministic rollback testing).
pub(crate) fn apply_migrations_with<F>(
    conn: &mut Connection,
    path: &Path,
    current_version: u32,
    migrations: &[Migration],
    mut before_commit: F,
) -> Result<(), CatalogError>
where
    F: FnMut(&Transaction<'_>, u32) -> Result<(), rusqlite::Error>,
{
    for migration in migrations {
        if migration.version <= current_version {
            continue;
        }

        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|source| CatalogError::MigrationFailed {
                path: path.to_path_buf(),
                version: migration.version,
                source,
            })?;

        tx.execute_batch(migration.sql)
            .map_err(|source| CatalogError::MigrationFailed {
                path: path.to_path_buf(),
                version: migration.version,
                source,
            })?;

        before_commit(&tx, migration.version).map_err(|source| CatalogError::MigrationFailed {
            path: path.to_path_buf(),
            version: migration.version,
            source,
        })?;

        tx.commit()
            .map_err(|source| CatalogError::MigrationFailed {
                path: path.to_path_buf(),
                version: migration.version,
                source,
            })?;
    }

    Ok(())
}

/// Verify that `PRAGMA user_version` and the `migrations` ledger agree on `expected_version`.
pub fn verify_schema_agreement(
    conn: &Connection,
    path: &Path,
    expected_version: u32,
) -> Result<(), CatalogError> {
    match inspect_schema(conn, path)? {
        SchemaState::AtVersion(version) if version == expected_version => Ok(()),
        SchemaState::AtVersion(version) => Err(CatalogError::SchemaLedgerMismatch {
            path: path.to_path_buf(),
            user_version: version,
            ledger_versions: (1..=version).collect(),
            detail: format!("expected schema version {expected_version}, found {version}"),
        }),
        SchemaState::Fresh => Err(CatalogError::SchemaLedgerMismatch {
            path: path.to_path_buf(),
            user_version: 0,
            ledger_versions: Vec::new(),
            detail: format!("catalog is still uninitialized; expected version {expected_version}"),
        }),
    }
}

/// Summary of a verified online SQLite backup snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupReport {
    pub path: PathBuf,
    pub schema_version: u32,
    pub page_count: i32,
}

/// Integrity check depth (`PRAGMA quick_check` on unclean startup vs `PRAGMA integrity_check` on demand).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum IntegrityMode {
    Quick,
    Full,
}

/// Classification of catalog health distinguishing FTS-only corruption from core catalog damage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HealthStatus {
    Healthy,
    CheckFailed {
        detail: String,
    },
    FtsOnlyCorrupt {
        tokens_failed: bool,
        substrings_failed: bool,
        detail: String,
    },
    CatalogCorrupt {
        detail: String,
    },
}

/// Preserved copy of a damaged catalog and its WAL/SHM sidecars kept together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreservedDamagedSet {
    pub directory: PathBuf,
    pub main_db: PathBuf,
    pub wal_sidecar: Option<PathBuf>,
    pub shm_sidecar: Option<PathBuf>,
}

/// Verified backup restored under a new sibling filename, awaiting explicit confirmation
/// before replacing the damaged catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedRestore {
    pub damaged_db: PathBuf,
    pub staged_path: PathBuf,
    pub source_backup: PathBuf,
    pub preserved_damaged: PreservedDamagedSet,
}

fn unix_ms_now() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn sidecar_path(db_path: &Path, suffix: &str) -> PathBuf {
    let mut os = OsString::from(db_path.as_os_str());
    os.push(suffix);
    PathBuf::from(os)
}

fn to_wide_null(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Removes an exclusively created temporary file on drop unless disarmed after publication.
struct OwnedFileGuard {
    path: Option<PathBuf>,
}

impl OwnedFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn path(&self) -> &Path {
        self.path.as_deref().unwrap_or_else(|| Path::new(""))
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for OwnedFileGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = fs::remove_file(path);
        }
    }
}

fn is_already_exists(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::AlreadyExists
        || matches!(
            err.raw_os_error().map(|c| WIN32_ERROR(c as u32)),
            Some(ERROR_ALREADY_EXISTS | ERROR_FILE_EXISTS)
        )
}

fn create_exclusive_file<F>(mut next_candidate: F) -> io::Result<(OwnedFileGuard, fs::File)>
where
    F: FnMut() -> PathBuf,
{
    for _ in 0..MAX_CANDIDATE_ATTEMPTS {
        let candidate = next_candidate();
        if has_sidecars(&candidate)? {
            continue;
        }
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((OwnedFileGuard::new(candidate), file)),
            Err(err) if is_already_exists(&err) => continue,
            Err(err) => return Err(err),
        }
    }

    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "exhausted candidate filenames while creating exclusive file",
    ))
}

pub(super) fn has_sidecars(path: &Path) -> io::Result<bool> {
    for suffix in ["-wal", "-shm", "-journal"] {
        if sidecar_path(path, suffix).try_exists()? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn move_file_no_replace(src: &Path, dst: &Path) -> io::Result<()> {
    let src_wide = to_wide_null(src.as_os_str());
    let dst_wide = to_wide_null(dst.as_os_str());
    // SAFETY: Both paths are valid NUL-terminated UTF-16 strings in the same volume/directory.
    // Omitting `MOVEFILE_REPLACE_EXISTING` guarantees pre-existing destinations are never overwritten.
    let res = unsafe {
        MoveFileExW(
            PCWSTR(src_wide.as_ptr()),
            PCWSTR(dst_wide.as_ptr()),
            MOVEFILE_WRITE_THROUGH,
        )
    };
    if res.is_err() {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn next_backup_tmp_path(backups_dir: &Path) -> PathBuf {
    let seq = ARTIFACT_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    backups_dir.join(format!(".backup-tmp-{pid}-{seq}.sqlite3"))
}

fn next_backup_final_path(backups_dir: &Path, schema_version: u32) -> PathBuf {
    let seq = ARTIFACT_SEQ.fetch_add(1, Ordering::Relaxed);
    let ts = unix_ms_now();
    backups_dir.join(format!("library-v{schema_version}-{ts}-{seq}.sqlite3"))
}

fn copy_and_sync_file(src: &Path, dst: &Path) -> io::Result<()> {
    let mut source = fs::File::open(src)?;
    let mut file = OpenOptions::new().write(true).create_new(true).open(dst)?;
    io::copy(&mut source, &mut file)?;
    file.sync_all()?;
    Ok(())
}

/// Run SQLite's online backup API from `source` (including committed pages still in the live WAL),
/// verify the resulting snapshot, and publish it under `backups_dir` without overwriting any
/// pre-existing temp or final files.
pub fn create_verified_backup(
    source: &Connection,
    source_path: &Path,
    backups_dir: &Path,
    schema_version: u32,
) -> Result<BackupReport, CatalogError> {
    create_verified_backup_with(
        source,
        source_path,
        backups_dir,
        schema_version,
        next_backup_tmp_path,
        |dir| next_backup_final_path(dir, schema_version),
    )
}

pub(crate) fn create_verified_backup_with<T, F>(
    source: &Connection,
    source_path: &Path,
    backups_dir: &Path,
    schema_version: u32,
    mut next_tmp: T,
    mut next_final: F,
) -> Result<BackupReport, CatalogError>
where
    T: FnMut(&Path) -> PathBuf,
    F: FnMut(&Path) -> PathBuf,
{
    fs::create_dir_all(backups_dir).map_err(|err| CatalogError::BackupFailed {
        path: source_path.to_path_buf(),
        detail: format!(
            "failed to prepare backups directory '{}': {err}",
            backups_dir.display()
        ),
    })?;

    // Exclusively reserve a fresh temp file before handing it to SQLite so pre-existing files
    // are never opened, overwritten, or deleted on cleanup.
    let (mut tmp_guard, reserved_file) =
        create_exclusive_file(|| next_tmp(backups_dir)).map_err(|err| {
            CatalogError::BackupFailed {
                path: source_path.to_path_buf(),
                detail: format!("failed to reserve exclusive backup temp file: {err}"),
            }
        })?;
    drop(reserved_file);

    let tmp_path = tmp_guard.path().to_path_buf();

    let page_count = (|| -> Result<i32, CatalogError> {
        let mut dest = Connection::open_with_flags(
            &tmp_path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|err| CatalogError::BackupFailed {
            path: source_path.to_path_buf(),
            detail: format!(
                "failed to open reserved backup file '{}': {err}",
                tmp_path.display()
            ),
        })?;

        let backup = Backup::new(source, &mut dest).map_err(|err| CatalogError::BackupFailed {
            path: source_path.to_path_buf(),
            detail: format!("failed to initialize SQLite online backup: {err}"),
        })?;
        // A single step holds one snapshot. run_to_completion retries BUSY/LOCKED
        // indefinitely, which can stall all queued writes and shutdown.
        match backup.step(-1) {
            Ok(rusqlite::backup::StepResult::Done) => Ok(backup.progress().pagecount),
            result => Err(CatalogError::BackupFailed {
                path: source_path.to_path_buf(),
                detail: format!("SQLite online backup did not complete: {result:?}"),
            }),
        }
    })()?;

    verify_backup_file(&tmp_path, schema_version).map_err(|err| CatalogError::BackupFailed {
        path: source_path.to_path_buf(),
        detail: format!("backup verification failed: {err}"),
    })?;

    // Publish atomically without replacing any pre-existing final backup file, retrying collisions.
    for _ in 0..MAX_CANDIDATE_ATTEMPTS {
        let final_path = next_final(backups_dir);
        if has_sidecars(&final_path).map_err(|err| CatalogError::BackupFailed {
            path: final_path.clone(),
            detail: err.to_string(),
        })? {
            continue;
        }
        match move_file_no_replace(&tmp_path, &final_path) {
            Ok(()) => {
                tmp_guard.disarm();
                return Ok(BackupReport {
                    path: final_path,
                    schema_version,
                    page_count,
                });
            }
            Err(err) if is_already_exists(&err) => continue,
            Err(err) => {
                return Err(CatalogError::BackupFailed {
                    path: source_path.to_path_buf(),
                    detail: format!(
                        "failed to publish verified backup '{}': {err}",
                        final_path.display()
                    ),
                });
            }
        }
    }

    Err(CatalogError::BackupFailed {
        path: source_path.to_path_buf(),
        detail: "exhausted candidate filenames while publishing verified backup".to_string(),
    })
}

/// Apply pending migrations after taking a verified online backup whenever advancing an existing
/// catalog (`current_version > 0`). A failed backup blocks the migration.
#[allow(dead_code)]
pub fn apply_migrations_with_pre_backup(
    conn: &mut Connection,
    path: &Path,
    backups_dir: &Path,
    current_version: u32,
    migrations: &[Migration],
) -> Result<Option<BackupReport>, CatalogError> {
    let has_pending = migrations.iter().any(|m| m.version > current_version);
    if !has_pending {
        return Ok(None);
    }

    let backup = if current_version > 0 {
        Some(create_verified_backup(
            conn,
            path,
            backups_dir,
            current_version,
        )?)
    } else {
        None
    };

    apply_migrations_with(conn, path, current_version, migrations, |_, _| Ok(()))?;
    Ok(backup)
}

/// Open a backup file and verify schema agreement, quick_check, foreign keys, and FTS5
/// (`integrity-check` with `rank=1`).
///
/// Note: SQLite's FTS5 `integrity-check` command uses `INSERT` syntax and therefore requires a
/// non-`query_only` handle even though it performs no mutations; we only execute verification
/// pragmas/queries and FTS5 `integrity-check`.
pub fn verify_backup_file(backup_path: &Path, expected_version: u32) -> Result<(), CatalogError> {
    let conn = Connection::open_with_flags(
        backup_path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|source| CatalogError::OpenFailed {
        path: backup_path.to_path_buf(),
        source,
    })?;

    conn.execute_batch("PRAGMA foreign_keys = ON;")
        .map_err(|source| CatalogError::Sqlite {
            path: backup_path.to_path_buf(),
            operation: "configure backup verification pragmas",
            source,
        })?;

    verify_schema_agreement(&conn, backup_path, expected_version)?;

    match check_catalog_health(&conn, IntegrityMode::Full) {
        HealthStatus::Healthy => Ok(()),
        HealthStatus::CheckFailed { detail }
        | HealthStatus::FtsOnlyCorrupt { detail, .. }
        | HealthStatus::CatalogCorrupt { detail } => Err(CatalogError::BackupFailed {
            path: backup_path.to_path_buf(),
            detail,
        }),
    }
}

/// Check catalog integrity, separating core table/FK corruption from derived FTS5-only corruption.
pub fn check_catalog_health(conn: &Connection, mode: IntegrityMode) -> HealthStatus {
    let pragma = match mode {
        IntegrityMode::Quick => "PRAGMA quick_check",
        IntegrityMode::Full => "PRAGMA integrity_check",
    };

    let check_rows: Result<Vec<String>, rusqlite::Error> = (|| {
        let mut stmt = conn.prepare(pragma)?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect()
    })();

    match check_rows {
        Ok(rows) if rows.len() == 1 && rows[0].eq_ignore_ascii_case("ok") => {}
        Ok(rows) => {
            return HealthStatus::CatalogCorrupt {
                detail: format!("{pragma} failed: {}", rows.join("; ")),
            };
        }
        Err(err) => {
            return HealthStatus::CatalogCorrupt {
                detail: format!("{pragma} error: {err}"),
            };
        }
    }

    let fk_count: Result<usize, rusqlite::Error> = (|| {
        let mut stmt = conn.prepare("PRAGMA foreign_key_check")?;
        let mut rows = stmt.query([])?;
        let mut count = 0usize;
        while rows.next()?.is_some() {
            count += 1;
        }
        Ok(count)
    })();

    match fk_count {
        Ok(0) => {}
        Ok(n) => {
            return HealthStatus::CatalogCorrupt {
                detail: format!("PRAGMA foreign_key_check reported {n} violation(s)"),
            };
        }
        Err(err) => {
            return HealthStatus::CatalogCorrupt {
                detail: format!("PRAGMA foreign_key_check error: {err}"),
            };
        }
    }

    let tokens_err = conn
        .execute(
            "INSERT INTO tokens(tokens, rank) VALUES('integrity-check', 1)",
            [],
        )
        .err();
    let substrings_err = conn
        .execute(
            "INSERT INTO substrings(substrings, rank) VALUES('integrity-check', 1)",
            [],
        )
        .err();

    // Contention, I/O errors and read-only connections are not evidence of broken indexes.
    for err in tokens_err.iter().chain(substrings_err.iter()) {
        if err.sqlite_error_code() != Some(rusqlite::ErrorCode::DatabaseCorrupt) {
            return HealthStatus::CheckFailed {
                detail: format!("FTS verification could not complete: {err}"),
            };
        }
    }
    if tokens_err.is_some() || substrings_err.is_some() {
        let mut details = Vec::new();
        if let Some(ref e) = tokens_err {
            details.push(format!("tokens: {e}"));
        }
        if let Some(ref e) = substrings_err {
            details.push(format!("substrings: {e}"));
        }
        return HealthStatus::FtsOnlyCorrupt {
            tokens_failed: tokens_err.is_some(),
            substrings_failed: substrings_err.is_some(),
            detail: details.join("; "),
        };
    }

    HealthStatus::Healthy
}

/// Rebuild both external-content FTS5 indexes transactionally without modifying any user tables,
/// then re-verify with FTS5 `integrity-check` (`rank = 1`).
pub fn rebuild_fts_indexes(conn: &mut Connection, path: &Path) -> Result<(), CatalogError> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|source| CatalogError::Sqlite {
            path: path.to_path_buf(),
            operation: "begin FTS rebuild transaction",
            source,
        })?;

    tx.execute_batch(
        "INSERT INTO tokens(tokens) VALUES('rebuild');\n\
         INSERT INTO substrings(substrings) VALUES('rebuild');",
    )
    .map_err(|source| CatalogError::Sqlite {
        path: path.to_path_buf(),
        operation: "rebuild derived FTS5 indexes",
        source,
    })?;

    tx.commit().map_err(|source| CatalogError::Sqlite {
        path: path.to_path_buf(),
        operation: "commit FTS rebuild transaction",
        source,
    })?;

    match check_catalog_health(conn, IntegrityMode::Quick) {
        HealthStatus::Healthy => Ok(()),
        HealthStatus::CheckFailed { detail }
        | HealthStatus::FtsOnlyCorrupt { detail, .. }
        | HealthStatus::CatalogCorrupt { detail } => Err(CatalogError::RecoveryFailed {
            path: path.to_path_buf(),
            detail: format!("FTS rebuild completed but post-rebuild verification failed: {detail}"),
        }),
    }
}

/// Preserve a damaged catalog file together with its `-wal` and `-shm` sidecars in a dedicated
/// snapshot directory under `backups_dir`. Original files are left untouched.
pub fn preserve_damaged_catalog(
    db_path: &Path,
    backups_dir: &Path,
) -> Result<PreservedDamagedSet, CatalogError> {
    let seq = ARTIFACT_SEQ.fetch_add(1, Ordering::Relaxed);
    let ts = unix_ms_now();
    let dir = backups_dir.join(format!("damaged-{ts}-{seq}"));
    fs::create_dir_all(&dir).map_err(|err| CatalogError::RecoveryFailed {
        path: db_path.to_path_buf(),
        detail: format!(
            "failed to create damaged-catalog directory '{}': {err}",
            dir.display()
        ),
    })?;

    let base_name = db_path
        .file_name()
        .unwrap_or_else(|| OsStr::new("library.sqlite3"));
    let main_dst = dir.join(base_name);
    let present = |path: &Path| {
        path.try_exists()
            .map_err(|err| CatalogError::RecoveryFailed {
                path: path.to_path_buf(),
                detail: err.to_string(),
            })
    };
    if present(db_path)? {
        copy_and_sync_file(db_path, &main_dst).map_err(|err| CatalogError::RecoveryFailed {
            path: db_path.to_path_buf(),
            detail: format!(
                "failed to preserve damaged catalog '{}': {err}",
                db_path.display()
            ),
        })?;
    }

    let wal_src = sidecar_path(db_path, "-wal");
    let wal_sidecar = if present(&wal_src)? {
        let dst = sidecar_path(&main_dst, "-wal");
        copy_and_sync_file(&wal_src, &dst).map_err(|err| CatalogError::RecoveryFailed {
            path: wal_src.clone(),
            detail: format!(
                "failed to preserve WAL sidecar '{}': {err}",
                wal_src.display()
            ),
        })?;
        Some(dst)
    } else {
        None
    };

    let shm_src = sidecar_path(db_path, "-shm");
    let shm_sidecar = if present(&shm_src)? {
        let dst = sidecar_path(&main_dst, "-shm");
        copy_and_sync_file(&shm_src, &dst).map_err(|err| CatalogError::RecoveryFailed {
            path: shm_src.clone(),
            detail: format!(
                "failed to preserve SHM sidecar '{}': {err}",
                shm_src.display()
            ),
        })?;
        Some(dst)
    } else {
        None
    };

    Ok(PreservedDamagedSet {
        directory: dir,
        main_db: main_dst,
        wal_sidecar,
        shm_sidecar,
    })
}

/// Verify `backup_path`, preserve `target_db_path` and its sidecars together, and stage the
/// verified backup under a new sibling filename without replacing `target_db_path`.
#[allow(dead_code)]
pub fn stage_restore_from_backup(
    backup_path: &Path,
    target_db_path: &Path,
    backups_dir: &Path,
) -> Result<StagedRestore, CatalogError> {
    // Use a read-only SQLite snapshot. Copying the main file alone loses committed WAL
    // frames when a concurrent reader prevents checkpointing.
    let source = Connection::open_with_flags(backup_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|source| CatalogError::OpenFailed {
            path: backup_path.to_path_buf(),
            source,
        })?;
    let parent = target_db_path
        .parent()
        .ok_or_else(|| CatalogError::RecoveryFailed {
            path: target_db_path.to_path_buf(),
            detail: "target catalog path has no parent directory".to_string(),
        })?;
    let staged_path = create_verified_backup_with(
        &source,
        backup_path,
        parent,
        LATEST_SCHEMA_VERSION,
        next_backup_tmp_path,
        |dir| {
            let seq = ARTIFACT_SEQ.fetch_add(1, Ordering::Relaxed);
            dir.join(format!("{STAGED_RESTORE_PREFIX}{}-{seq}", unix_ms_now()))
        },
    )?
    .path;
    drop(source);
    let preserved_damaged = preserve_damaged_catalog(target_db_path, backups_dir)?;

    Ok(StagedRestore {
        damaged_db: target_db_path.to_path_buf(),
        staged_path,
        source_backup: backup_path.to_path_buf(),
        preserved_damaged,
    })
}

const PARK_DB_PREFIX: &str = ".termfi-restore-park-db-";
const PARK_WAL_PREFIX: &str = ".termfi-restore-park-wal-";
const PARK_SHM_PREFIX: &str = ".termfi-restore-park-shm-";
const STAGED_RESTORE_PREFIX: &str = "library.sqlite3.restored-";

fn next_park_path(parent: &Path, label: &str) -> PathBuf {
    let seq = ARTIFACT_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    parent.join(format!(".termfi-restore-park-{label}-{pid}-{seq}"))
}

fn park_existing_file(
    src: &Path,
    parent: &Path,
    label: &str,
) -> Result<Option<PathBuf>, io::Error> {
    if !src.try_exists()? {
        return Ok(None);
    }
    for _ in 0..MAX_CANDIDATE_ATTEMPTS {
        let park = next_park_path(parent, label);
        match move_file_no_replace(src, &park) {
            Ok(()) => return Ok(Some(park)),
            Err(err) if is_already_exists(&err) => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "exhausted park filenames during catalog replacement",
    ))
}

/// Attempt every rollback move in `moves`, checking each result and returning a list of
/// human-readable failure descriptions identifying any file that failed to move back.
fn rollback_parked_files(moves: &[(&Option<PathBuf>, &Path)]) -> Vec<String> {
    let mut failures = Vec::new();
    for (parked_opt, orig_dst) in moves {
        if let Some(parked_src) = parked_opt
            && let Err(err) = move_file_no_replace(parked_src, orig_dst)
        {
            failures.push(format!(
                "'{}' -> '{}' ({err})",
                parked_src.display(),
                orig_dst.display()
            ));
        }
    }
    failures
}

/// Inspect `db_path`'s parent directory for leftover `.termfi-restore-park-*` files from an
/// interrupted restore before opening or creating `library.sqlite3`.
///
/// - If no parked files exist, returns `Ok(false)`.
/// - If the original DB/WAL/SHM set can be unambiguously reassembled without overwriting any
///   existing file, moves each parked file back (checking every move result) and returns `Ok(true)`.
/// - If recovery is uncertain (multiple parked files, conflicting live files, missing main DB) or
///   any rollback move fails, preserves every file and returns `Err(CatalogError::InterruptedRestore)`
///   listing all recovery file paths and any failed moves.
pub fn reconcile_interrupted_restore(db_path: &Path) -> Result<bool, CatalogError> {
    let Some(parent) = db_path.parent() else {
        return Ok(false);
    };
    if !parent.is_dir() {
        return Ok(false);
    }

    let mut parked_dbs = Vec::new();
    let mut parked_wals = Vec::new();
    let mut parked_shms = Vec::new();
    let mut staged_files = Vec::new();

    let entries = fs::read_dir(parent).map_err(|err| CatalogError::RecoveryFailed {
        path: db_path.to_path_buf(),
        detail: format!(
            "failed to scan '{}' for interrupted restore artifacts: {err}",
            parent.display()
        ),
    })?;

    for entry in entries {
        let entry = entry.map_err(|err| CatalogError::RecoveryFailed {
            path: db_path.to_path_buf(),
            detail: format!(
                "failed to read directory entry in '{}': {err}",
                parent.display()
            ),
        })?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.starts_with(PARK_DB_PREFIX) {
            parked_dbs.push(entry.path());
        } else if name_str.starts_with(PARK_WAL_PREFIX) {
            parked_wals.push(entry.path());
        } else if name_str.starts_with(PARK_SHM_PREFIX) {
            parked_shms.push(entry.path());
        } else if name_str.starts_with(STAGED_RESTORE_PREFIX) {
            staged_files.push(entry.path());
        }
    }

    if parked_dbs.is_empty() && parked_wals.is_empty() && parked_shms.is_empty() {
        return Ok(false);
    }

    parked_dbs.sort();
    parked_wals.sort();
    parked_shms.sort();
    staged_files.sort();

    let wal_path = sidecar_path(db_path, "-wal");
    let shm_path = sidecar_path(db_path, "-shm");

    let collect_recovery_files = || -> Vec<PathBuf> {
        let mut all = Vec::new();
        if db_path.exists() {
            all.push(db_path.to_path_buf());
        }
        if wal_path.exists() {
            all.push(wal_path.clone());
        }
        if shm_path.exists() {
            all.push(shm_path.clone());
        }
        all.extend(parked_dbs.iter().cloned());
        all.extend(parked_wals.iter().cloned());
        all.extend(parked_shms.iter().cloned());
        all.extend(staged_files.iter().cloned());
        all
    };

    if parked_dbs.len() > 1 || parked_wals.len() > 1 || parked_shms.len() > 1 {
        return Err(CatalogError::InterruptedRestore {
            path: db_path.to_path_buf(),
            detail:
                "multiple parked restore files exist; cannot safely choose which set to restore"
                    .to_string(),
            recovery_files: collect_recovery_files(),
        });
    }

    if !parked_dbs.is_empty() && db_path.exists() {
        return Err(CatalogError::InterruptedRestore {
            path: db_path.to_path_buf(),
            detail: "both live library.sqlite3 and a parked database exist".to_string(),
            recovery_files: collect_recovery_files(),
        });
    }

    if parked_dbs.is_empty() {
        return Err(CatalogError::InterruptedRestore {
            path: db_path.to_path_buf(),
            detail: "parked sidecars without a parked database may belong to a prior catalog"
                .to_string(),
            recovery_files: collect_recovery_files(),
        });
    }

    if !parked_wals.is_empty() && wal_path.exists() {
        return Err(CatalogError::InterruptedRestore {
            path: db_path.to_path_buf(),
            detail: "both live library.sqlite3-wal and a parked WAL sidecar exist".to_string(),
            recovery_files: collect_recovery_files(),
        });
    }

    if !parked_shms.is_empty() && shm_path.exists() {
        return Err(CatalogError::InterruptedRestore {
            path: db_path.to_path_buf(),
            detail: "both live library.sqlite3-shm and a parked SHM sidecar exist".to_string(),
            recovery_files: collect_recovery_files(),
        });
    }

    let parked_db = parked_dbs.first().cloned();
    let parked_wal = parked_wals.first().cloned();
    let parked_shm = parked_shms.first().cloned();

    let failures = rollback_parked_files(&[
        (&parked_shm, &shm_path),
        (&parked_wal, &wal_path),
        (&parked_db, db_path),
    ]);

    if !failures.is_empty() {
        return Err(CatalogError::InterruptedRestore {
            path: db_path.to_path_buf(),
            detail: format!("rollback move failed for: {}", failures.join("; ")),
            recovery_files: collect_recovery_files(),
        });
    }

    Ok(true)
}

/// Replace the damaged catalog with a previously staged verified restore ONLY after explicit
/// user confirmation (`confirmed == true`).
///
/// Preserves a usable original DB/WAL/SHM set if replacement fails at any step (for example due
/// to a Windows sharing violation) by parking the original files and rolling them back on error,
/// checking every rollback move result.
pub fn confirm_replace_damaged_catalog(
    staged: &StagedRestore,
    confirmed: bool,
) -> Result<(), CatalogError> {
    if !confirmed {
        return Err(CatalogError::ConfirmationRequired {
            damaged_db: staged.damaged_db.clone(),
            staged_path: staged.staged_path.clone(),
        });
    }

    let journal = sidecar_path(&staged.damaged_db, "-journal");
    for path in [&staged.staged_path, &staged.damaged_db] {
        let conflict = if path == &staged.staged_path {
            has_sidecars(path)
        } else {
            journal.try_exists()
        };
        if conflict.map_err(|err| CatalogError::RecoveryFailed {
            path: path.clone(),
            detail: err.to_string(),
        })? {
            return Err(CatalogError::RecoveryFailed {
                path: path.clone(),
                detail: "unexpected staged sidecars or live rollback journal".to_string(),
            });
        }
    }
    verify_backup_file(&staged.staged_path, LATEST_SCHEMA_VERSION)?;

    let parent = staged
        .damaged_db
        .parent()
        .ok_or_else(|| CatalogError::RecoveryFailed {
            path: staged.damaged_db.clone(),
            detail: "target catalog path has no parent directory".to_string(),
        })?;

    let wal_path = sidecar_path(&staged.damaged_db, "-wal");
    let shm_path = sidecar_path(&staged.damaged_db, "-shm");

    let parked_db = park_existing_file(&staged.damaged_db, parent, "db").map_err(|err| {
        CatalogError::RecoveryFailed {
            path: staged.damaged_db.clone(),
            detail: format!(
                "could not replace '{}' ({err}); original database and sidecars remain untouched",
                staged.damaged_db.display()
            ),
        }
    })?;

    let parked_wal = match park_existing_file(&wal_path, parent, "wal") {
        Ok(parked) => parked,
        Err(err) => {
            let rb_failures = rollback_parked_files(&[(&parked_db, &staged.damaged_db)]);
            let rb_note = if rb_failures.is_empty() {
                "original database and sidecars were restored intact".to_string()
            } else {
                format!(
                    "rollback move failed for: {}; remaining files preserved",
                    rb_failures.join("; ")
                )
            };
            return Err(CatalogError::RecoveryFailed {
                path: wal_path,
                detail: format!("could not park WAL sidecar ({err}); {rb_note}"),
            });
        }
    };

    let parked_shm = match park_existing_file(&shm_path, parent, "shm") {
        Ok(parked) => parked,
        Err(err) => {
            let rb_failures = rollback_parked_files(&[
                (&parked_wal, &wal_path),
                (&parked_db, &staged.damaged_db),
            ]);
            let rb_note = if rb_failures.is_empty() {
                "original database and sidecars were restored intact".to_string()
            } else {
                format!(
                    "rollback move failed for: {}; remaining files preserved",
                    rb_failures.join("; ")
                )
            };
            return Err(CatalogError::RecoveryFailed {
                path: shm_path,
                detail: format!("could not park SHM sidecar ({err}); {rb_note}"),
            });
        }
    };

    // The destination should be vacant. Never overwrite an unexpected new file.
    if let Err(err) = move_file_no_replace(&staged.staged_path, &staged.damaged_db) {
        let rb_failures = rollback_parked_files(&[
            (&parked_shm, &shm_path),
            (&parked_wal, &wal_path),
            (&parked_db, &staged.damaged_db),
        ]);
        let rb_note = if rb_failures.is_empty() {
            "original database and sidecars were restored intact".to_string()
        } else {
            format!(
                "rollback move failed for: {}; remaining files preserved",
                rb_failures.join("; ")
            )
        };
        return Err(CatalogError::RecoveryFailed {
            path: staged.damaged_db.clone(),
            detail: format!("atomic catalog replacement failed ({err}); {rb_note}"),
        });
    }

    // Replacement succeeded: clean up parked originals (the preserved damaged copy remains in backups/).
    for parked in [parked_shm, parked_wal, parked_db].into_iter().flatten() {
        let _ = fs::remove_file(parked);
    }

    Ok(())
}
