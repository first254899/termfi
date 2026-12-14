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
