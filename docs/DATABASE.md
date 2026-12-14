# SQLite catalog

The catalog owns user collections and listening state. A track represents one indexed file lineage. Its integer ID survives changes to its location. A file location may be retired if a different file takes its name. Multiple artists and genres use junction rows. Artist and album credits are catalog groupings; matching names alone cannot identify a person or a particular pressing.

## Initial migration

Execute this block atomically on a fresh connection. All timestamps ending in _ms use UTC Unix milliseconds except playback durations and offsets. Path blobs use little-endian Windows UTF-16 code units. Relative paths are separator-normalized, with original spelling retained. Match by file identity before deciding that a case change creates a new file.

```sql
PRAGMA foreign_keys=ON;
BEGIN IMMEDIATE;
CREATE TABLE migrations(version INTEGER PRIMARY KEY, applied_s INTEGER NOT NULL);
CREATE TABLE roots(
 id INTEGER PRIMARY KEY, path BLOB NOT NULL UNIQUE, volume BLOB,
 label TEXT NOT NULL, state TEXT NOT NULL CHECK(state IN ('online','offline','detached')));
CREATE TABLE scans(
 root_id INTEGER PRIMARY KEY REFERENCES roots, generation INTEGER NOT NULL,
 state TEXT NOT NULL CHECK(state IN ('running','complete','partial','cancelled')),
 processed INTEGER NOT NULL DEFAULT 0, errors INTEGER NOT NULL DEFAULT 0, started_ms INTEGER NOT NULL);
CREATE TABLE artists(id INTEGER PRIMARY KEY, name TEXT NOT NULL, name_key TEXT NOT NULL UNIQUE);
CREATE TABLE albums(id INTEGER PRIMARY KEY, title TEXT NOT NULL, title_key TEXT NOT NULL,
 release_key TEXT NOT NULL UNIQUE, album_artist_id INTEGER REFERENCES artists);
CREATE INDEX albums_browse ON albums(title_key,id);
CREATE INDEX albums_artist ON albums(album_artist_id,title_key,id);
CREATE TABLE genres(id INTEGER PRIMARY KEY, name TEXT NOT NULL, name_key TEXT NOT NULL UNIQUE);
CREATE TABLE tracks(
 id INTEGER PRIMARY KEY AUTOINCREMENT, title TEXT NOT NULL, title_key TEXT NOT NULL,
 album_id INTEGER REFERENCES albums, year INTEGER, track_no INTEGER, disc_no INTEGER,
 duration_ms INTEGER CHECK(duration_ms>=0), codec TEXT, container TEXT, bitrate_bps INTEGER,
 rate_hz INTEGER, valid_bits INTEGER, channels INTEGER, bitrate_kind TEXT,
 art_key TEXT, track_gain_db REAL, album_gain_db REAL, track_peak REAL, album_peak REAL,
 play_issue TEXT);
CREATE INDEX tracks_title ON tracks(title_key,id);
CREATE INDEX tracks_album ON tracks(album_id,disc_no,track_no,id);
CREATE TABLE locations(
 id INTEGER PRIMARY KEY, track_id INTEGER NOT NULL UNIQUE REFERENCES tracks,
 root_id INTEGER NOT NULL REFERENCES roots, rel BLOB NOT NULL, parent BLOB NOT NULL,
 volume BLOB, file_id BLOB, birth_ticks INTEGER, size INTEGER NOT NULL CHECK(size>=0),
 mtime_ticks INTEGER NOT NULL, digest BLOB, seen_gen INTEGER NOT NULL,
 state TEXT NOT NULL CHECK(state IN ('present','missing','retired')));
CREATE UNIQUE INDEX current_path ON locations(root_id,rel) WHERE state<>'retired';
CREATE INDEX folder_children ON locations(root_id,parent,rel);
CREATE INDEX file_identity ON locations(volume,file_id);
CREATE INDEX file_digest ON locations(size,digest);
CREATE INDEX missing_sweep ON locations(root_id,seen_gen);
CREATE TABLE folders(root_id INTEGER REFERENCES roots, rel BLOB NOT NULL,
 parent BLOB NOT NULL, name_key TEXT NOT NULL, PRIMARY KEY(root_id,rel)) WITHOUT ROWID;
CREATE INDEX folders_page ON folders(root_id,parent,name_key,rel);
CREATE TABLE track_artists(track_id INTEGER REFERENCES tracks, artist_id INTEGER REFERENCES artists,
 pos INTEGER NOT NULL, PRIMARY KEY(track_id,pos), UNIQUE(track_id,artist_id)) WITHOUT ROWID;
CREATE INDEX artist_tracks ON track_artists(artist_id,track_id);
CREATE TABLE track_genres(track_id INTEGER REFERENCES tracks, genre_id INTEGER REFERENCES genres,
 PRIMARY KEY(track_id,genre_id)) WITHOUT ROWID;
CREATE INDEX genre_tracks ON track_genres(genre_id,track_id);
CREATE TABLE playlists(id INTEGER PRIMARY KEY, name TEXT NOT NULL, revision INTEGER NOT NULL DEFAULT 0);
CREATE TABLE playlist_tracks(id INTEGER PRIMARY KEY, playlist_id INTEGER NOT NULL REFERENCES playlists ON DELETE CASCADE,
 track_id INTEGER NOT NULL REFERENCES tracks, pos INTEGER NOT NULL, UNIQUE(playlist_id,pos));
CREATE TABLE favorites(track_id INTEGER PRIMARY KEY REFERENCES tracks, added_ms INTEGER NOT NULL);
CREATE TABLE history(id INTEGER PRIMARY KEY, play_token BLOB NOT NULL UNIQUE, track_id INTEGER NOT NULL REFERENCES tracks,
 started_ms INTEGER NOT NULL, heard_ms INTEGER NOT NULL, reason TEXT NOT NULL);
CREATE INDEX history_recent ON history(started_ms DESC,id DESC);
CREATE INDEX history_track ON history(track_id,started_ms);
CREATE TABLE stats(track_id INTEGER PRIMARY KEY REFERENCES tracks, plays INTEGER NOT NULL DEFAULT 0,
 skips INTEGER NOT NULL DEFAULT 0, last_play_ms INTEGER);
CREATE TABLE queue_entries(id INTEGER PRIMARY KEY AUTOINCREMENT, track_id INTEGER NOT NULL REFERENCES tracks,
 pos INTEGER NOT NULL UNIQUE);
CREATE TABLE session(id INTEGER PRIMARY KEY CHECK(id=1), entry_id INTEGER REFERENCES queue_entries ON DELETE SET NULL,
 position_ms INTEGER NOT NULL DEFAULT 0, repeat_mode TEXT NOT NULL DEFAULT 'off',
 shuffle_mode TEXT NOT NULL DEFAULT 'off', revision INTEGER NOT NULL DEFAULT 0,
 rng BLOB CHECK(rng IS NULL OR length(rng)=8), cycle INTEGER NOT NULL DEFAULT 0,
 history_seq INTEGER REFERENCES shuffle_history(seq) ON DELETE SET NULL);
CREATE TABLE shuffle_order(entry_id INTEGER PRIMARY KEY REFERENCES queue_entries ON DELETE CASCADE,
 cycle INTEGER NOT NULL, slot INTEGER NOT NULL, used INTEGER NOT NULL DEFAULT 0, UNIQUE(cycle,slot));
CREATE INDEX remaining_slots ON shuffle_order(cycle,used,slot);
CREATE TABLE shuffle_history(seq INTEGER PRIMARY KEY, entry_id INTEGER REFERENCES queue_entries ON DELETE SET NULL,
 track_id INTEGER NOT NULL REFERENCES tracks);
INSERT INTO session(id) VALUES(1);
CREATE TABLE search_docs(track_id INTEGER PRIMARY KEY REFERENCES tracks, body TEXT NOT NULL);
CREATE VIRTUAL TABLE tokens USING fts5(body,content='search_docs',content_rowid='track_id',tokenize='unicode61 remove_diacritics 0');
CREATE VIRTUAL TABLE substrings USING fts5(body,content='search_docs',content_rowid='track_id',tokenize='trigram');
CREATE TRIGGER search_insert AFTER INSERT ON search_docs BEGIN
 INSERT INTO tokens(rowid,body) VALUES(new.track_id,new.body);
 INSERT INTO substrings(rowid,body) VALUES(new.track_id,new.body);
END;
CREATE TRIGGER search_delete AFTER DELETE ON search_docs BEGIN
 INSERT INTO tokens(tokens,rowid,body) VALUES('delete',old.track_id,old.body);
 INSERT INTO substrings(substrings,rowid,body) VALUES('delete',old.track_id,old.body);
END;
CREATE TRIGGER search_update AFTER UPDATE ON search_docs BEGIN
 INSERT INTO tokens(tokens,rowid,body) VALUES('delete',old.track_id,old.body);
 INSERT INTO substrings(substrings,rowid,body) VALUES('delete',old.track_id,old.body);
 INSERT INTO tokens(rowid,body) VALUES(new.track_id,new.body);
 INSERT INTO substrings(rowid,body) VALUES(new.track_id,new.body);
END;
INSERT INTO migrations VALUES(1,unixepoch());
PRAGMA user_version=1;
COMMIT;
```

## Write protocol

Open local database with WAL and verify returned mode. Set foreign_keys=ON and busy_timeout=1500 on each connection, synchronous=FULL on the writer, cache_size=-2048 initially. Reader threads use query_only=ON and release statements before delivering pages. Busy reads retry once on worker, then return a recoverable error. Use passive checkpoints between batches at roughly 4 MiB WAL, report long-lived readers. Local writable storage must support WAL sidecars. Reject network data directories. Network music roots are outside MVP.

Writer batches at most 128 files or 50 ms of accumulated results. Execute short immediate transactions with prepared statements. Upsert entities and relationships, then regenerate each affected search_docs row in the same transaction. Prefer immutable shared artist/album groupings and re-link a retagged track. An explicit shared entity rename refreshes all dependent documents transactionally. Publish revision only after commit. Two-phase reorder uses temporary negative positions then installs contiguous nonnegative positions in one transaction. Playlist entry IDs permit duplicate tracks.

Use a length-prefixed tuple encoding (hex text) for release_key. Prefer a tagged release UUID, else group by normalized album artist and title with a folder discriminator for unknown album artist. Missing album stays NULL. Keep original display strings and apply the same search-key function to name and title indexes. Full rebuild re-reads media into existing IDs and rebuilds derived documents and FTS with SQLite's rebuild command; it never truncates tracks or user tables.

## Migration, backup and recovery

Before advancing a supported version, use the online backup API to create a separate verified snapshot of committed state including WAL. Acquire exclusive application instance ownership before migrations, compare migrations and user_version, and transactionally upgrade in ascending order. Refuse writes to a newer schema. Interrupted migration rolls back. Failed backups block the migration. Run quick_check and foreign_key_check on unclean exit off the interactive path before enabling writes; schedule integrity_check on demand. Verify both external FTS indexes against content with the FTS5 integrity-check command and rank=1. Rebuild derived indexes if only FTS fails. For catalog corruption close all handles, preserve database and sidecars together, offer read-only recovery or restore the last verified backup under a new name. Request confirmation before replacing the damaged catalog. Never auto-create an empty library over user data.

## Acceptance

Run the migration on bundled SQLite, then check referential rejection, duplicate playlist entries, rollback, rename, retag, partial scan, WAL snapshot isolation and both FTS indexes across insert/update/delete. Simulate disk-full before commit and compare original user data byte-for-byte at the logical row level. [SQLite WAL](https://sqlite.org/wal.html) · [FTS5 external content](https://sqlite.org/fts5.html#external_content_tables)
