pub(crate) mod browse;
pub mod migrate;
pub(crate) mod search;
pub mod writer;

use std::error::Error;
use std::fmt;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, ErrorCode, OpenFlags};

use self::migrate::{PreservedDamagedSet, SchemaState};

/// Latest catalog schema version supported by this binary.
pub const LATEST_SCHEMA_VERSION: u32 = 1;

/// Per-connection SQLite busy timeout in milliseconds (`docs/DATABASE.md`).
pub const BUSY_TIMEOUT_MS: i64 = 1_500;

/// Initial per-connection page cache budget in KiB (`-2048` = 2 MiB; `docs/DATABASE.md`).
pub const INITIAL_CACHE_SIZE_KIB: i64 = -2_048;

/// Structured errors for catalog open, pragma enforcement, and schema migration.
#[derive(Debug)]
pub enum CatalogError {
    OpenFailed {
        path: PathBuf,
        source: rusqlite::Error,
    },
    PragmaFailed {
        path: PathBuf,
        pragma: &'static str,
        detail: String,
    },
    WalUnsupported {
        path: PathBuf,
        returned_mode: String,
    },
    NewerSchema {
        path: PathBuf,
        found_version: u32,
        max_supported: u32,
    },
    SchemaLedgerMismatch {
        path: PathBuf,
        user_version: u32,
        ledger_versions: Vec<u32>,
        detail: String,
    },
    SchemaObjectInvalid {
        path: PathBuf,
        object_name: String,
        expected_type: &'static str,
        found_type: Option<String>,
        detail: String,
    },
    UnrecognizedCatalog {
        path: PathBuf,
        object_count: i64,
    },
    MigrationFailed {
        path: PathBuf,
        version: u32,
        source: rusqlite::Error,
    },
    BackupFailed {
        path: PathBuf,
        detail: String,
    },
    CorruptCatalog {
        path: PathBuf,
        detail: String,
        preserved: Option<Box<PreservedDamagedSet>>,
    },
    RecoveryFailed {
        path: PathBuf,
        detail: String,
    },
    ConfirmationRequired {
        damaged_db: PathBuf,
        staged_path: PathBuf,
    },
    DirtyMarkerFailed {
        path: PathBuf,
        detail: String,
    },
    InterruptedRestore {
        path: PathBuf,
        detail: String,
        recovery_files: Vec<PathBuf>,
    },
    Sqlite {
        path: PathBuf,
        operation: &'static str,
        source: rusqlite::Error,
    },
}

impl fmt::Display for CatalogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OpenFailed { path, source } => write!(
                f,
                "failed to open catalog '{}': {source} (existing files were left untouched)",
                path.display()
            ),
            Self::PragmaFailed {
                path,
                pragma,
                detail,
            } => write!(
                f,
                "failed to configure SQLite pragma '{pragma}' for '{}': {detail}",
                path.display()
            ),
            Self::WalUnsupported {
                path,
                returned_mode,
            } => write!(
                f,
                "catalog '{}' could not enable SQLite WAL journal mode (SQLite returned '{returned_mode}'). \
                 TermFi requires local writable storage that supports WAL sidecars.",
                path.display()
            ),
            Self::NewerSchema {
                path,
                found_version,
                max_supported,
            } => write!(
                f,
                "catalog '{}' uses schema version {found_version}, which is newer than this \
                 version of TermFi supports (max {max_supported}). Upgrade TermFi to open this \
                 catalog; existing user data was not modified.",
                path.display()
            ),
            Self::SchemaLedgerMismatch {
                path,
                user_version,
                ledger_versions,
                detail,
            } => write!(
                f,
                "catalog '{}' schema version (user_version={user_version}) and migration ledger \
                 ({ledger_versions:?}) do not agree: {detail}. Existing user data was not modified.",
                path.display()
            ),
            Self::SchemaObjectInvalid {
                path,
                object_name,
                expected_type,
                found_type,
                detail,
            } => match found_type {
                Some(actual) => write!(
                    f,
                    "catalog '{}' schema validation failed: required {expected_type} '{object_name}' \
                     has unexpected type '{actual}' ({detail}). Existing user data was not modified.",
                    path.display()
                ),
                None => write!(
                    f,
                    "catalog '{}' schema validation failed: missing required {expected_type} \
                     '{object_name}' ({detail}). Existing user data was not modified.",
                    path.display()
                ),
            },
            Self::UnrecognizedCatalog { path, object_count } => write!(
                f,
                "catalog '{}' contains {object_count} existing SQLite schema object(s) without a \
                 TermFi migrations ledger. Refusing to overwrite existing data.",
                path.display()
            ),
            Self::MigrationFailed {
                path,
                version,
                source,
            } => write!(
                f,
                "catalog '{}' migration to version {version} failed and was rolled back: {source}",
                path.display()
            ),
            Self::BackupFailed { path, detail } => write!(
                f,
                "online backup failed for catalog '{}': {detail}",
                path.display()
            ),
            Self::CorruptCatalog {
                path,
                detail,
                preserved,
            } => match preserved {
                Some(set) => write!(
                    f,
                    "catalog '{}' is corrupt ({detail}). Damaged database and sidecars were \
                     preserved together in '{}'. Existing files were not overwritten; restore a \
                     verified backup and confirm replacement before continuing.",
                    path.display(),
                    set.directory.display()
                ),
                None => write!(
                    f,
                    "catalog '{}' is corrupt ({detail}). Existing files were not overwritten.",
                    path.display()
                ),
            },
            Self::RecoveryFailed { path, detail } => write!(
                f,
                "catalog recovery failed for '{}': {detail}",
                path.display()
            ),
            Self::ConfirmationRequired {
                damaged_db,
                staged_path,
            } => write!(
                f,
                "explicit confirmation is required before replacing damaged catalog '{}' with \
                 verified backup staged at '{}'",
                damaged_db.display(),
                staged_path.display()
            ),
            Self::DirtyMarkerFailed { path, detail } => write!(
                f,
                "failed to write catalog dirty marker '{}' ({detail}). Remove any obstructing \
                 directory or fix folder permissions before starting TermFi.",
                path.display()
            ),
            Self::InterruptedRestore {
                path,
                detail,
                recovery_files,
            } => {
                let files = recovery_files
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                write!(
                    f,
                    "incomplete catalog restore detected for '{}' ({detail}). All recovery files \
                     were preserved untouched: [{files}]. Resolve the conflict before restarting TermFi.",
                    path.display()
                )
            }
            Self::Sqlite {
                path,
                operation,
                source,
            } => write!(
                f,
                "SQLite error while trying to {operation} on '{}': {source}",
                path.display()
            ),
        }
    }
}

impl Error for CatalogError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::OpenFailed { source, .. }
            | Self::MigrationFailed { source, .. }
            | Self::Sqlite { source, .. } => Some(source),
            Self::PragmaFailed { .. }
            | Self::WalUnsupported { .. }
            | Self::NewerSchema { .. }
            | Self::SchemaLedgerMismatch { .. }
            | Self::SchemaObjectInvalid { .. }
            | Self::UnrecognizedCatalog { .. }
            | Self::BackupFailed { .. }
            | Self::CorruptCatalog { .. }
            | Self::RecoveryFailed { .. }
            | Self::ConfirmationRequired { .. }
            | Self::DirtyMarkerFailed { .. }
            | Self::InterruptedRestore { .. } => None,
        }
    }
}

impl CatalogError {
    /// Returns true only when this error indicates underlying SQLite file corruption
    /// (distinct from safe TF-02.1 rejections of foreign, newer, or mismatched catalogs).
    pub fn is_sqlite_corruption(&self) -> bool {
        let source = match self {
            Self::OpenFailed { source, .. } | Self::Sqlite { source, .. } => source,
            _ => return false,
        };
        matches!(
            source.sqlite_error_code(),
            Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
        )
    }
}

/// Open, migrated, and pragma-verified SQLite catalog handle.
#[derive(Debug)]
pub struct Catalog {
    conn: Connection,
    path: PathBuf,
    schema_version: u32,
    journal_mode: String,
    sqlite_version: String,
}

impl Catalog {
    /// Open or initialize the local SQLite catalog at `path`.
    ///
    /// Preserves existing data on every failure path:
    /// - Newer schemas (`user_version` or `migrations` > `LATEST_SCHEMA_VERSION`) are rejected
    ///   before any write or WAL header mutation occurs.
    /// - Mismatched `user_version`/`migrations` ledgers and non-TermFi SQLite files are rejected
    ///   without modification.
    /// - Pending migrations run inside `BEGIN IMMEDIATE ... COMMIT` and roll back atomically on
    ///   any error.
    pub fn open(path: &Path) -> Result<Self, CatalogError> {
        // Before opening an existing non-empty file with SQLite's read-write pager (which may
        // unlink invalid WAL/SHM sidecars on close), verify the 16-byte SQLite 3 magic header.
        if let Ok(meta) = std::fs::metadata(path)
            && meta.len() > 0
        {
            use std::io::Read;
            let mut header = [0u8; 16];
            let mut file = std::fs::File::open(path).map_err(|err| CatalogError::OpenFailed {
                path: path.to_path_buf(),
                source: rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CANTOPEN),
                    Some(err.to_string()),
                ),
            })?;
            let valid_header =
                file.read_exact(&mut header).is_ok() && &header == b"SQLite format 3\0";
            if !valid_header {
                return Err(CatalogError::OpenFailed {
                    path: path.to_path_buf(),
                    source: rusqlite::Error::SqliteFailure(
                        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_NOTADB),
                        Some("file header is not a valid SQLite 3 database".to_string()),
                    ),
                });
            }
        }

        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let mut conn = Connection::open_with_flags(path, flags).map_err(|source| {
            CatalogError::OpenFailed {
                path: path.to_path_buf(),
                source,
            }
        })?;

        configure_common_pragmas(&conn, path)?;

        // Inspect schema before enabling WAL or running writes so newer or mismatched catalogs
        // are never mutated.
        let state = migrate::inspect_schema(&conn, path)?;

        let journal_mode = enable_and_verify_wal(&conn, path)?;
        configure_writer_pragmas(&conn, path)?;

        let current_version = match state {
            SchemaState::Fresh => 0,
            SchemaState::AtVersion(v) => v,
        };
        if current_version < LATEST_SCHEMA_VERSION {
            migrate::apply_pending_migrations(&mut conn, path, current_version)?;
        }

        migrate::verify_schema_agreement(&conn, path, LATEST_SCHEMA_VERSION)?;

        let sqlite_version = query_sqlite_version(&conn, path)?;
        Ok(Self {
            conn,
            path: path.to_path_buf(),
            schema_version: LATEST_SCHEMA_VERSION,
            journal_mode,
            sqlite_version,
        })
    }

    /// Open a verified read-only (`query_only=ON`) connection against an already-migrated catalog.
    #[allow(dead_code)]
    pub fn open_reader(path: &Path) -> Result<Connection, CatalogError> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(path, flags).map_err(|source| {
            CatalogError::OpenFailed {
                path: path.to_path_buf(),
                source,
            }
        })?;

        configure_common_pragmas(&conn, path)?;
        configure_reader_pragmas(&conn, path)?;
        migrate::verify_schema_agreement(&conn, path, LATEST_SCHEMA_VERSION)?;
        Ok(conn)
    }

    #[allow(dead_code)]
    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    #[allow(dead_code)]
    pub fn connection_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    #[allow(dead_code)]
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn schema_version(&self) -> u32 {
        self.schema_version
    }

    pub fn journal_mode(&self) -> &str {
        &self.journal_mode
    }

    pub fn sqlite_version(&self) -> &str {
        &self.sqlite_version
    }
}

fn map_pragma_error(path: &Path, pragma: &'static str, source: rusqlite::Error) -> CatalogError {
    if matches!(
        source.sqlite_error_code(),
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
    ) {
        return CatalogError::Sqlite {
            path: path.to_path_buf(),
            operation: "configure SQLite pragma",
            source,
        };
    }
    CatalogError::PragmaFailed {
        path: path.to_path_buf(),
        pragma,
        detail: source.to_string(),
    }
}

fn configure_common_pragmas(conn: &Connection, path: &Path) -> Result<(), CatalogError> {
    conn.execute_batch(&format!(
        "PRAGMA foreign_keys = ON;\n\
         PRAGMA busy_timeout = {BUSY_TIMEOUT_MS};\n\
         PRAGMA cache_size = {INITIAL_CACHE_SIZE_KIB};"
    ))
    .map_err(|source| map_pragma_error(path, "common", source))?;

    verify_int_pragma(conn, path, "foreign_keys", 1)?;
    verify_int_pragma(conn, path, "busy_timeout", BUSY_TIMEOUT_MS)?;
    verify_int_pragma(conn, path, "cache_size", INITIAL_CACHE_SIZE_KIB)?;
    Ok(())
}

fn configure_writer_pragmas(conn: &Connection, path: &Path) -> Result<(), CatalogError> {
    conn.execute_batch("PRAGMA synchronous = FULL;")
        .map_err(|source| map_pragma_error(path, "synchronous", source))?;
    // SQLite reports synchronous=FULL as 2.
    verify_int_pragma(conn, path, "synchronous", 2)?;
    Ok(())
}

#[allow(dead_code)]
fn configure_reader_pragmas(conn: &Connection, path: &Path) -> Result<(), CatalogError> {
    conn.execute_batch("PRAGMA query_only = ON;")
        .map_err(|source| map_pragma_error(path, "query_only", source))?;
    verify_int_pragma(conn, path, "query_only", 1)?;
    Ok(())
}

fn enable_and_verify_wal(conn: &Connection, path: &Path) -> Result<String, CatalogError> {
    let returned_mode: String = conn
        .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
        .map_err(|source| map_pragma_error(path, "journal_mode", source))?;

    if !returned_mode.eq_ignore_ascii_case("wal") {
        return Err(CatalogError::WalUnsupported {
            path: path.to_path_buf(),
            returned_mode,
        });
    }

    Ok(returned_mode.to_ascii_lowercase())
}

fn verify_int_pragma(
    conn: &Connection,
    path: &Path,
    pragma: &'static str,
    expected: i64,
) -> Result<(), CatalogError> {
    let actual: i64 = conn
        .query_row(&format!("PRAGMA {pragma}"), [], |row| row.get(0))
        .map_err(|source| map_pragma_error(path, pragma, source))?;

    if actual != expected {
        return Err(CatalogError::PragmaFailed {
            path: path.to_path_buf(),
            pragma,
            detail: format!("expected {expected}, got {actual}"),
        });
    }
    Ok(())
}

fn query_sqlite_version(conn: &Connection, path: &Path) -> Result<String, CatalogError> {
    conn.query_row("SELECT sqlite_version()", [], |row| row.get(0))
        .map_err(|source| CatalogError::Sqlite {
            path: path.to_path_buf(),
            operation: "query sqlite_version()",
            source,
        })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    use rusqlite::{Connection, ErrorCode};

    use super::migrate::{
        MIGRATIONS, Migration, SchemaState, apply_migrations_with, inspect_schema,
    };
    use super::*;

    static DB_TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let seq = DB_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let path = std::env::temp_dir().join(format!("termfi_db_{label}_{pid}_{seq}"));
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
    fn fresh_catalog_creation_reopen_and_pragmas() {
        let tmp = TempDir::new("fresh_reopen");
        let db_path = tmp.path.join("library.sqlite3");

        {
            let catalog = Catalog::open(&db_path).expect("fresh catalog open");
            assert_eq!(catalog.path(), db_path.as_path());
            assert_eq!(catalog.schema_version(), LATEST_SCHEMA_VERSION);
            assert_eq!(catalog.journal_mode(), "wal");
            assert!(
                catalog.sqlite_version().starts_with("3."),
                "unexpected SQLite version: {}",
                catalog.sqlite_version()
            );

            let conn = catalog.connection();
            let fk: i64 = conn
                .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
                .expect("foreign_keys");
            let busy: i64 = conn
                .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
                .expect("busy_timeout");
            let sync: i64 = conn
                .query_row("PRAGMA synchronous", [], |r| r.get(0))
                .expect("synchronous");
            let cache: i64 = conn
                .query_row("PRAGMA cache_size", [], |r| r.get(0))
                .expect("cache_size");
            let user_ver: i64 = conn
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .expect("user_version");
            assert_eq!(fk, 1);
            assert_eq!(busy, BUSY_TIMEOUT_MS);
            assert_eq!(sync, 2);
            assert_eq!(cache, INITIAL_CACHE_SIZE_KIB);
            assert_eq!(user_ver, 1);

            // Verify ENABLE_FTS5 is compiled into bundled SQLite.
            let mut opt_stmt = conn
                .prepare("PRAGMA compile_options")
                .expect("compile_options");
            let opts: Vec<String> = opt_stmt
                .query_map([], |r| r.get(0))
                .expect("query compile_options")
                .map(|r| r.expect("compile_option row"))
                .collect();
            assert!(
                opts.iter().any(|o| o == "ENABLE_FTS5"),
                "bundled SQLite must include ENABLE_FTS5"
            );

            // Verify migrations ledger and session singleton row.
            let ledger: Vec<i64> = conn
                .prepare("SELECT version FROM migrations ORDER BY version ASC")
                .expect("prepare ledger")
                .query_map([], |r| r.get(0))
                .expect("query ledger")
                .map(|r| r.expect("ledger row"))
                .collect();
            assert_eq!(ledger, vec![1]);

            let session_count: i64 = conn
                .query_row("SELECT count(*) FROM session WHERE id = 1", [], |r| {
                    r.get(0)
                })
                .expect("session singleton");
            assert_eq!(session_count, 1);

            // Insert user data to verify persistence across reopen.
            conn.execute(
                "INSERT INTO tracks(title, title_key) VALUES('Night Bus', 'night bus')",
                [],
            )
            .expect("insert track");
            let track_id = conn.last_insert_rowid();
            conn.execute(
                "INSERT INTO favorites(track_id, added_ms) VALUES(?1, 1700000000000)",
                [track_id],
            )
            .expect("insert favorite");
        }

        // Reopen catalog and verify schema agreement and persisted data.
        let reopened = Catalog::open(&db_path).expect("reopen catalog");
        assert_eq!(reopened.schema_version(), 1);
        assert_eq!(reopened.journal_mode(), "wal");
        let title: String = reopened
            .connection()
            .query_row(
                "SELECT t.title FROM tracks t JOIN favorites f ON f.track_id = t.id",
                [],
                |r| r.get(0),
            )
            .expect("read persisted track");
        assert_eq!(title, "Night Bus");

        // Verify reader connection enforces query_only=ON and rejects writes.
        let reader = Catalog::open_reader(&db_path).expect("open reader");
        let query_only: i64 = reader
            .query_row("PRAGMA query_only", [], |r| r.get(0))
            .expect("query_only");
        assert_eq!(query_only, 1);
        let write_err = reader
            .execute(
                "INSERT INTO tracks(title, title_key) VALUES('Blocked', 'blocked')",
                [],
            )
            .expect_err("reader must reject writes");
        assert_eq!(write_err.sqlite_error_code(), Some(ErrorCode::ReadOnly));
    }

    #[test]
    fn rollback_after_injected_migration_failure_preserves_fresh_and_existing_data() {
        // Case 1: Injected failure before commit on a fresh database rolls back all DDL and user_version.
        let tmp = TempDir::new("rollback_fresh");
        let db_path = tmp.path.join("library.sqlite3");

        {
            let mut conn = Connection::open(&db_path).expect("open fresh conn");
            configure_common_pragmas(&conn, &db_path).expect("common pragmas");
            enable_and_verify_wal(&conn, &db_path).expect("enable wal");
            configure_writer_pragmas(&conn, &db_path).expect("writer pragmas");

            let err = apply_migrations_with(&mut conn, &db_path, 0, MIGRATIONS, |tx, version| {
                assert_eq!(version, 1);
                // Confirm the migration actually ran inside the transaction before we inject failure.
                let ver: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
                assert_eq!(ver, 1);
                Err(rusqlite::Error::InvalidQuery)
            })
            .expect_err("injected failure must fail migration");
            assert!(matches!(
                err,
                CatalogError::MigrationFailed { version: 1, .. }
            ));

            // Transaction must have rolled back completely: user_version=0 and zero user tables.
            assert_eq!(
                inspect_schema(&conn, &db_path).expect("inspect after rollback"),
                SchemaState::Fresh
            );
            let obj_count: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE name NOT LIKE 'sqlite_%'",
                    [],
                    |r| r.get(0),
                )
                .expect("count sqlite_master");
            assert_eq!(obj_count, 0);
        }

        // Subsequent normal open succeeds cleanly after the rolled-back attempt.
        let mut catalog = Catalog::open(&db_path).expect("normal open after rollback");
        catalog
            .connection()
            .execute(
                "INSERT INTO tracks(title, title_key) VALUES('Saved Track', 'saved track')",
                [],
            )
            .expect("insert track");
        let track_id = catalog.connection().last_insert_rowid();
        catalog
            .connection()
            .execute(
                "INSERT INTO playlists(name, revision) VALUES('Keep Me', 3)",
                [],
            )
            .expect("insert playlist");
        let playlist_id = catalog.connection().last_insert_rowid();
        catalog
            .connection()
            .execute(
                "INSERT INTO playlist_tracks(playlist_id, track_id, pos) VALUES(?1, ?2, 0)",
                [playlist_id, track_id],
            )
            .expect("insert playlist track");

        // Case 2: Broken future migration v2 fails mid-batch; existing v1 user data survives intact.
        let broken_v2 = [Migration {
            version: 2,
            sql: "DELETE FROM playlist_tracks;\n\
                  INSERT INTO migrations VALUES(2, unixepoch());\n\
                  PRAGMA user_version = 2;\n\
                  INSERT INTO nonexistent_table VALUES(1);",
        }];
        let err =
            apply_migrations_with(catalog.connection_mut(), &db_path, 1, &broken_v2, |_, _| {
                Ok(())
            })
            .expect_err("broken v2 migration must fail");
        assert!(matches!(
            err,
            CatalogError::MigrationFailed { version: 2, .. }
        ));

        // Verify schema stayed at v1 and playlist_tracks row was NOT deleted.
        assert_eq!(
            inspect_schema(catalog.connection(), &db_path).expect("inspect after v2 rollback"),
            SchemaState::AtVersion(1)
        );
        let preserved: (String, i64) = catalog
            .connection()
            .query_row(
                "SELECT p.name, pt.track_id \
                 FROM playlists p JOIN playlist_tracks pt ON pt.playlist_id = p.id",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .expect("existing user playlist row must survive rollback");
        assert_eq!(preserved, ("Keep Me".to_string(), track_id));
    }

    #[test]
    fn rejects_newer_catalog_without_modifying_file_or_data() {
        let tmp = TempDir::new("newer_catalog");
        let db_path = tmp.path.join("library.sqlite3");

        // Build a v2 catalog in DELETE journal mode with user data, then close it cleanly.
        {
            let conn = Connection::open(&db_path).expect("create v2 catalog");
            conn.execute_batch(
                "PRAGMA foreign_keys = ON;\n\
                 BEGIN IMMEDIATE;\n\
                 CREATE TABLE migrations(version INTEGER PRIMARY KEY, applied_s INTEGER NOT NULL);\n\
                 CREATE TABLE user_sentinel(id INTEGER PRIMARY KEY, note TEXT NOT NULL);\n\
                 INSERT INTO user_sentinel VALUES(1, 'do-not-touch');\n\
                 INSERT INTO migrations VALUES(1, unixepoch());\n\
                 INSERT INTO migrations VALUES(2, unixepoch());\n\
                 PRAGMA user_version = 2;\n\
                 COMMIT;",
            )
            .expect("seed v2 catalog");
        }

        let bytes_before = fs::read(&db_path).expect("read v2 bytes before");
        let err = Catalog::open(&db_path).expect_err("v2 catalog must be rejected");
        assert!(
            matches!(
                err,
                CatalogError::NewerSchema {
                    found_version: 2,
                    max_supported: 1,
                    ..
                }
            ),
            "unexpected error: {err:?}"
        );
        assert!(
            err.to_string().contains("schema version 2"),
            "error message should mention found version: {err}"
        );

        // File must be completely untouched (no WAL sidecars, identical bytes).
        assert!(!tmp.path.join("library.sqlite3-wal").exists());
        assert!(!tmp.path.join("library.sqlite3-shm").exists());
        let bytes_after = fs::read(&db_path).expect("read v2 bytes after");
        assert_eq!(bytes_before, bytes_after);
    }

    #[test]
    fn rejects_ledger_mismatch_and_unrecognized_db_without_modifying_data() {
        // Case A: user_version=1 with empty migrations table.
        let tmp_a = TempDir::new("mismatch_empty_ledger");
        let path_a = tmp_a.path.join("library.sqlite3");
        {
            let conn = Connection::open(&path_a).expect("create mismatch db");
            conn.execute_batch(
                "CREATE TABLE migrations(version INTEGER PRIMARY KEY, applied_s INTEGER NOT NULL);\n\
                 PRAGMA user_version = 1;",
            )
            .expect("seed mismatch");
        }
        let err_a = Catalog::open(&path_a).expect_err("empty ledger must fail");
        assert!(matches!(err_a, CatalogError::SchemaLedgerMismatch { .. }));

        // Case B: migrations=[1] while user_version=0.
        let tmp_b = TempDir::new("mismatch_zero_version");
        let path_b = tmp_b.path.join("library.sqlite3");
        {
            let conn = Connection::open(&path_b).expect("create mismatch db b");
            conn.execute_batch(
                "CREATE TABLE migrations(version INTEGER PRIMARY KEY, applied_s INTEGER NOT NULL);\n\
                 INSERT INTO migrations VALUES(1, unixepoch());\n\
                 PRAGMA user_version = 0;",
            )
            .expect("seed mismatch b");
        }
        let err_b = Catalog::open(&path_b).expect_err("version 0 with ledger must fail");
        assert!(matches!(err_b, CatalogError::SchemaLedgerMismatch { .. }));

        // Case C: Non-TermFi SQLite DB (user_version=0, no migrations table, existing table).
        let tmp_c = TempDir::new("unrecognized_db");
        let path_c = tmp_c.path.join("library.sqlite3");
        {
            let conn = Connection::open(&path_c).expect("create foreign db");
            conn.execute_batch(
                "CREATE TABLE foreign_data(id INTEGER PRIMARY KEY, payload TEXT NOT NULL);\n\
                 INSERT INTO foreign_data VALUES(1, 'precious');",
            )
            .expect("seed foreign db");
        }
        let bytes_before = fs::read(&path_c).expect("read foreign db bytes");
        let err_c = Catalog::open(&path_c).expect_err("unrecognized db must fail");
        assert!(matches!(
            err_c,
            CatalogError::UnrecognizedCatalog {
                object_count: 1,
                ..
            }
        ));
        assert_eq!(bytes_before, fs::read(&path_c).expect("read after"));
    }

    #[test]
    fn foreign_key_rejects_orphan_rows() {
        let tmp = TempDir::new("fk_orphan");
        let db_path = tmp.path.join("library.sqlite3");
        let catalog = Catalog::open(&db_path).expect("open catalog");
        let conn = catalog.connection();

        let fav_err = conn
            .execute(
                "INSERT INTO favorites(track_id, added_ms) VALUES(99999, 1700000000000)",
                [],
            )
            .expect_err("orphan favorite must fail FK");
        assert_eq!(
            fav_err.sqlite_error_code(),
            Some(ErrorCode::ConstraintViolation)
        );

        let hist_err = conn
            .execute(
                "INSERT INTO history(play_token, track_id, started_ms, heard_ms, reason) \
                 VALUES(X'01020304', 99999, 1700000000000, 30000, 'completed')",
                [],
            )
            .expect_err("orphan history must fail FK");
        assert_eq!(
            hist_err.sqlite_error_code(),
            Some(ErrorCode::ConstraintViolation)
        );

        let loc_err = conn
            .execute(
                "INSERT INTO locations(track_id, root_id, rel, parent, size, mtime_ticks, seen_gen, state) \
                 VALUES(99999, 88888, X'6100', X'', 123, 1, 1, 'present')",
                [],
            )
            .expect_err("orphan location must fail FK");
        assert_eq!(
            loc_err.sqlite_error_code(),
            Some(ErrorCode::ConstraintViolation)
        );
    }

    #[test]
    fn exercises_both_fts_indexes_including_thai_trigram_and_triggers() {
        let tmp = TempDir::new("fts_thai");
        let db_path = tmp.path.join("library.sqlite3");
        let catalog = Catalog::open(&db_path).expect("open catalog");
        let conn = catalog.connection();

        // Insert two tracks and corresponding search_docs rows (triggers sync tokens + substrings).
        conn.execute(
            "INSERT INTO tracks(title, title_key) VALUES('เพลงกลางคืน', 'เพลงกลางคืน')",
            [],
        )
        .expect("insert thai track");
        let thai_id = conn.last_insert_rowid();

        conn.execute(
            "INSERT INTO tracks(title, title_key) VALUES('Café Midnight', 'café midnight')",
            [],
        )
        .expect("insert diacritic track");
        let cafe_id = conn.last_insert_rowid();

        conn.execute(
            "INSERT INTO search_docs(track_id, body) VALUES(?1, 'เพลงกลางคืน สินเจริญ กรุงเทพ')",
            [thai_id],
        )
        .expect("insert thai search_doc");
        conn.execute(
            "INSERT INTO search_docs(track_id, body) VALUES(?1, 'Café Midnight Nocturne')",
            [cafe_id],
        )
        .expect("insert cafe search_doc");

        // 1. Thai trigram substring lookup via `substrings` FTS5 index.
        let thai_hits: Vec<i64> = conn
            .prepare("SELECT rowid FROM substrings WHERE substrings MATCH '\"กลาง\"'")
            .expect("prepare thai trigram query")
            .query_map([], |r| r.get(0))
            .expect("query thai trigram")
            .map(|r| r.expect("thai hit"))
            .collect();
        assert_eq!(thai_hits, vec![thai_id]);

        // 2. Word/prefix lookup via `tokens` (`unicode61 remove_diacritics 0`) preserves diacritics.
        let exact_cafe: Vec<i64> = conn
            .prepare("SELECT rowid FROM tokens WHERE tokens MATCH '\"café\"'")
            .expect("prepare exact diacritic query")
            .query_map([], |r| r.get(0))
            .expect("query exact diacritic")
            .map(|r| r.expect("cafe hit"))
            .collect();
        assert_eq!(exact_cafe, vec![cafe_id]);

        let stripped_cafe: Vec<i64> = conn
            .prepare("SELECT rowid FROM tokens WHERE tokens MATCH '\"cafe\"'")
            .expect("prepare stripped query")
            .query_map([], |r| r.get(0))
            .expect("query stripped")
            .map(|r| r.expect("stripped hit"))
            .collect();
        assert!(
            stripped_cafe.is_empty(),
            "remove_diacritics 0 must keep 'café' distinct from 'cafe'"
        );

        // 3. UPDATE trigger removes old terms and indexes new terms in both FTS tables.
        conn.execute(
            "UPDATE search_docs SET body = 'เพลงรุ่งอรุณ สินเจริญ' WHERE track_id = ?1",
            [thai_id],
        )
        .expect("update thai search_doc");

        let old_thai: i64 = conn
            .query_row(
                "SELECT count(*) FROM substrings WHERE substrings MATCH '\"กลาง\"'",
                [],
                |r| r.get(0),
            )
            .expect("count old thai term");
        assert_eq!(old_thai, 0);

        let new_thai: Vec<i64> = conn
            .prepare("SELECT rowid FROM substrings WHERE substrings MATCH '\"รุ่ง\"'")
            .expect("prepare updated thai query")
            .query_map([], |r| r.get(0))
            .expect("query updated thai")
            .map(|r| r.expect("updated thai hit"))
            .collect();
        assert_eq!(new_thai, vec![thai_id]);

        // 4. DELETE trigger removes entries from both FTS tables.
        conn.execute("DELETE FROM search_docs WHERE track_id = ?1", [cafe_id])
            .expect("delete cafe search_doc");
        let deleted_cafe: i64 = conn
            .query_row(
                "SELECT count(*) FROM tokens WHERE tokens MATCH '\"nocturne\"'",
                [],
                |r| r.get(0),
            )
            .expect("count deleted cafe");
        assert_eq!(deleted_cafe, 0);

        // 5. FTS5 external-content integrity-check (rank=1) passes on both indexes.
        conn.execute(
            "INSERT INTO tokens(tokens, rank) VALUES('integrity-check', 1)",
            [],
        )
        .expect("tokens integrity-check");
        conn.execute(
            "INSERT INTO substrings(substrings, rank) VALUES('integrity-check', 1)",
            [],
        )
        .expect("substrings integrity-check");
    }

    #[test]
    fn rejects_unrecognized_db_with_sqlitex_prefix_without_modifying_file() {
        let tmp = TempDir::new("sqlitex_prefix");
        let db_path = tmp.path.join("library.sqlite3");

        {
            let conn = Connection::open(&db_path).expect("create sqlitex db");
            conn.execute_batch(
                "CREATE TABLE sqliteXnotes(note TEXT);\n\
                 INSERT INTO sqliteXnotes VALUES('sentinel-note');",
            )
            .expect("seed sqliteXnotes");
        }

        let bytes_before = fs::read(&db_path).expect("read bytes before");
        let err = Catalog::open(&db_path).expect_err("sqliteXnotes db must be rejected");
        assert!(
            matches!(
                err,
                CatalogError::UnrecognizedCatalog {
                    object_count: 1,
                    ..
                }
            ),
            "expected UnrecognizedCatalog, got: {err:?}"
        );

        assert!(!tmp.path.join("library.sqlite3-wal").exists());
        assert!(!tmp.path.join("library.sqlite3-shm").exists());
        assert_eq!(bytes_before, fs::read(&db_path).expect("read bytes after"));

        let conn = Connection::open(&db_path).expect("reopen sqlitex db");
        let note: String = conn
            .query_row("SELECT note FROM sqliteXnotes", [], |r| r.get(0))
            .expect("read sentinel note");
        assert_eq!(note, "sentinel-note");
    }

    #[test]
    fn rejects_existing_v1_catalog_with_missing_or_wrong_schema_objects() {
        let make_tampered = |label: &str, tamper_sql: &str| -> (TempDir, PathBuf, Vec<u8>) {
            let tmp = TempDir::new(label);
            let db_path = tmp.path.join("library.sqlite3");
            {
                let catalog = Catalog::open(&db_path).expect("create valid v1 catalog");
                catalog
                    .connection()
                    .execute(
                        "INSERT INTO tracks(title, title_key) VALUES('Keep', 'keep')",
                        [],
                    )
                    .expect("insert sentinel track");
            }
            {
                let conn = Connection::open(&db_path).expect("open for tamper");
                conn.execute_batch("PRAGMA foreign_keys = OFF;")
                    .expect("disable fk for tamper");
                conn.execute_batch(tamper_sql).expect("apply tamper sql");
                let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
            }
            let bytes = fs::read(&db_path).expect("read tampered bytes");
            (tmp, db_path, bytes)
        };

        // 1. Missing core table (`roots`).
        let (_tmp1, path1, bytes1) = make_tampered("missing_roots", "DROP TABLE roots;");
        let err1 = Catalog::open(&path1).expect_err("missing roots must fail");
        assert!(
            matches!(
                err1,
                CatalogError::SchemaObjectInvalid {
                    ref object_name,
                    expected_type: "table",
                    found_type: None,
                    ..
                } if object_name == "roots"
            ),
            "got {err1:?}"
        );
        assert_eq!(bytes1, fs::read(&path1).expect("bytes unchanged"));

        // 2. Wrong object type (`roots` replaced by a VIEW).
        let (_tmp2, path2, bytes2) = make_tampered(
            "wrong_type_roots",
            "DROP TABLE roots; CREATE VIEW roots AS SELECT 1 AS id;",
        );
        let err2 = Catalog::open(&path2).expect_err("roots view must fail");
        assert!(
            matches!(
                err2,
                CatalogError::SchemaObjectInvalid {
                    ref object_name,
                    expected_type: "table",
                    found_type: Some(ref actual),
                    ..
                } if object_name == "roots" && actual == "view"
            ),
            "got {err2:?}"
        );
        assert_eq!(bytes2, fs::read(&path2).expect("bytes unchanged"));

        // 3. Missing required FTS5 virtual table (`substrings`).
        let (_tmp3, path3, bytes3) = make_tampered("missing_substrings", "DROP TABLE substrings;");
        let err3 = Catalog::open(&path3).expect_err("missing substrings must fail");
        assert!(
            matches!(
                err3,
                CatalogError::SchemaObjectInvalid {
                    ref object_name,
                    expected_type: "fts5 virtual table",
                    found_type: None,
                    ..
                } if object_name == "substrings"
            ),
            "got {err3:?}"
        );
        assert_eq!(bytes3, fs::read(&path3).expect("bytes unchanged"));

        // 4. Wrong FTS5 object type (`tokens` replaced by plain table).
        let (_tmp4, path4, bytes4) = make_tampered(
            "wrong_type_tokens",
            "DROP TABLE tokens; CREATE TABLE tokens(body TEXT);",
        );
        let err4 = Catalog::open(&path4).expect_err("plain tokens table must fail");
        assert!(
            matches!(
                err4,
                CatalogError::SchemaObjectInvalid {
                    ref object_name,
                    expected_type: "fts5 virtual table",
                    found_type: Some(ref actual),
                    ..
                } if object_name == "tokens" && actual == "table"
            ),
            "got {err4:?}"
        );
        assert_eq!(bytes4, fs::read(&path4).expect("bytes unchanged"));

        // 5. Missing synchronization trigger (`search_update`).
        let (_tmp5, path5, bytes5) =
            make_tampered("missing_trigger", "DROP TRIGGER search_update;");
        let err5 = Catalog::open(&path5).expect_err("missing search_update trigger must fail");
        assert!(
            matches!(
                err5,
                CatalogError::SchemaObjectInvalid {
                    ref object_name,
                    expected_type: "trigger",
                    found_type: None,
                    ..
                } if object_name == "search_update"
            ),
            "got {err5:?}"
        );
        assert_eq!(bytes5, fs::read(&path5).expect("bytes unchanged"));

        // 6. Missing required index (`tracks_title`).
        let (_tmp6, path6, bytes6) = make_tampered("missing_index", "DROP INDEX tracks_title;");
        let err6 = Catalog::open(&path6).expect_err("missing tracks_title index must fail");
        assert!(
            matches!(
                err6,
                CatalogError::SchemaObjectInvalid {
                    ref object_name,
                    expected_type: "index",
                    found_type: None,
                    ..
                } if object_name == "tracks_title"
            ),
            "got {err6:?}"
        );
        assert_eq!(bytes6, fs::read(&path6).expect("bytes unchanged"));
    }
}
