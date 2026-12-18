use super::events::{AppState, Route, RouteContext};
use rusqlite::{OptionalExtension, Transaction};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Key(pub i64, pub i64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Change {
    Create(String),
    Rename(Key, String),
    Delete(Key),
    Add(Key, i64),
    Move(Key, i64, usize),
    Remove(Key, i64),
    Favorite(i64, bool),
    Enqueue(Key),
}

#[derive(Debug, Clone)]
pub(crate) struct Entry {
    pub id: i64,
    pub track: i64,
    pub title: String,
}
#[derive(Debug, Clone)]
pub(crate) struct Playlist {
    pub key: Key,
    pub name: String,
    pub entries: Vec<Entry>,
}
#[derive(Debug, Clone, Default)]
pub(crate) struct Collections {
    pub lists: Vec<Playlist>,
    pub favorites: Vec<Entry>,
}

pub(super) enum Update {
    All(Collections),
    Favorites(Vec<Entry>),
    Playlist(Playlist),
    Deleted(i64),
}

impl Collections {
    pub(super) fn merge(&mut self, update: Update) {
        match update {
            Update::All(all) => *self = all,
            Update::Favorites(entries) => self.favorites = entries,
            Update::Deleted(id) => self.lists.retain(|p| p.key.0 != id),
            Update::Playlist(list) => {
                if let Some(old) = self.lists.iter_mut().find(|p| p.key.0 == list.key.0) {
                    *old = list;
                } else {
                    self.lists.push(list);
                    self.lists.sort_by_key(|p| p.key.0);
                }
            }
        }
    }
}

impl Update {
    pub(super) fn load(
        tx: &Transaction<'_>,
        change: Option<&Change>,
    ) -> rusqlite::Result<Option<Self>> {
        use Change::*;
        let id = match change {
            Some(Favorite(..)) => return Ok(Some(Self::Favorites(favorites(tx)?))),
            Some(Delete(key)) => return Ok(Some(Self::Deleted(key.0))),
            Some(Enqueue(_)) => return Ok(None),
            Some(Create(_)) => Some(tx.last_insert_rowid()),
            Some(Rename(k, _) | Add(k, _) | Move(k, ..) | Remove(k, _)) => Some(k.0),
            None => None,
        };
        let mut lists = tx
            .prepare(
                "SELECT id,revision,name FROM playlists WHERE ?1 IS NULL OR id=?1 ORDER BY rowid",
            )?
            .query_map([id], |r| {
                Ok(Playlist {
                    key: Key(r.get(0)?, r.get(1)?),
                    name: r.get(2)?,
                    entries: vec![],
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut stmt = tx.prepare(
            "SELECT p.id,t.id,t.title FROM playlist_tracks p
             JOIN tracks t ON t.id=p.track_id WHERE playlist_id=? ORDER BY pos",
        )?;
        for list in &mut lists {
            list.entries = stmt
                .query_map([list.key.0], |r| {
                    Ok(Entry {
                        id: r.get(0)?,
                        track: r.get(1)?,
                        title: r.get(2)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
        }
        if id.is_some() {
            return Ok(Some(Self::Playlist(
                lists.pop().ok_or(rusqlite::Error::QueryReturnedNoRows)?,
            )));
        }
        Ok(Some(Self::All(Collections {
            lists,
            favorites: favorites(tx)?,
        })))
    }
}

fn favorites(tx: &Transaction<'_>) -> rusqlite::Result<Vec<Entry>> {
    tx.prepare(
        "SELECT t.id,t.title,strftime('%Y-%m-%d',f.added_ms/1000,'unixepoch','localtime')
             FROM favorites f JOIN tracks t ON t.id=f.track_id ORDER BY added_ms DESC,t.id",
    )?
    .query_map([], |r| {
        let title: String = r.get(1)?;
        let added = r.get::<_, Option<String>>(2)?.unwrap_or_default();
        Ok(Entry {
            id: r.get(0)?,
            track: r.get(0)?,
            title: format!("{title}   {added}"),
        })
    })?
    .collect()
}

impl Change {
    pub fn apply(&self, tx: &Transaction<'_>) -> rusqlite::Result<&'static str> {
        use Change::*;
        let stale = "Collection changed. Reloaded, retry the edit.";
        if let Create(name) | Rename(_, name) = self {
            if name.trim().is_empty() || name.chars().any(char::is_control) {
                return Ok("Enter a valid playlist name");
            }
            let except = if let Rename(k, _) = self {
                Some(k.0)
            } else {
                None
            };
            if tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM playlists WHERE name=?1 COLLATE NOCASE AND id IS NOT ?2)",
                (name, except), |r| r.get::<_, bool>(0),
            )? {
                return Ok("Playlist name already in use");
            }
        }
        let key = match self {
            Create(name) => {
                // SQLite may reuse a deleted rowid. Seed the revision to distinguish replacements.
                tx.execute(
                    "INSERT INTO playlists(name,revision) VALUES(?,random() & 2147483647)",
                    [name],
                )?;
                return Ok("Playlist created");
            }
            Favorite(track, add) => {
                let sql = if *add {
                    "INSERT INTO favorites(track_id,added_ms) VALUES(?,CAST(unixepoch('subsec')*1000 AS INTEGER))
                     ON CONFLICT(track_id) DO NOTHING"
                } else {
                    "DELETE FROM favorites WHERE track_id=?"
                };
                if tx.execute(sql, [track])? == 0 {
                    return Ok(stale);
                }
                return Ok(if *add {
                    "Favorite added"
                } else {
                    "Favorite removed"
                });
            }
            Rename(k, _) | Delete(k) | Add(k, _) | Remove(k, _) | Move(k, _, _) | Enqueue(k) => k,
        };
        if tx
            .query_row("SELECT revision FROM playlists WHERE id=?", [key.0], |r| {
                r.get(0)
            })
            .optional()?
            != Some(key.1)
        {
            return Ok(stale);
        }
        let id = key.0;
        match self {
            Delete(_) => {
                tx.execute("DELETE FROM playlists WHERE id=?", [id])?;
                return Ok("Playlist deleted");
            }
            Rename(_, name) => {
                tx.execute("UPDATE playlists SET name=? WHERE id=?", (name, id))?;
            }
            Add(_, track) => {
                tx.execute(
                    "INSERT INTO playlist_tracks(playlist_id,track_id,pos)
                     SELECT ?1,?2,coalesce(max(pos),-1)+1 FROM playlist_tracks WHERE playlist_id=?1",
                    (id, track),
                )?;
            }
            Enqueue(_) => {
                let n = tx.execute(
                    "INSERT INTO queue_entries(track_id,pos)
                     SELECT track_id,(SELECT coalesce(max(pos),-1) FROM queue_entries)
                         + row_number() OVER (ORDER BY pos)
                     FROM playlist_tracks WHERE playlist_id=? ORDER BY pos",
                    [id],
                )?;
                return Ok(if n == 0 {
                    "Playlist is empty"
                } else {
                    "Playlist enqueued"
                });
            }
            Move(_, entry, _) | Remove(_, entry) => {
                let mut ids = tx
                    .prepare("SELECT id FROM playlist_tracks WHERE playlist_id=? ORDER BY pos")?
                    .query_map([id], |r| r.get::<_, i64>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                let Some(index) = ids.iter().position(|x| x == entry) else {
                    return Ok(stale);
                };
                ids.remove(index);
                if let Move(_, _, to) = self {
                    if *to > ids.len() {
                        return Ok(stale);
                    }
                    ids.insert(*to, *entry);
                } else {
                    tx.execute("DELETE FROM playlist_tracks WHERE id=?", [entry])?;
                }
                tx.execute(
                    "UPDATE playlist_tracks SET pos=-1-pos WHERE playlist_id=?",
                    [id],
                )?;
                let mut update = tx.prepare("UPDATE playlist_tracks SET pos=? WHERE id=?")?;
                for (pos, row) in ids.into_iter().enumerate() {
                    update.execute((pos as i64, row))?;
                }
            }
            _ => unreachable!(),
        }
        tx.execute("UPDATE playlists SET revision=revision+1 WHERE id=?", [id])?;
        Ok("Playlist saved")
    }
}

impl AppState {
    pub(crate) fn open_playlist(&self) -> Option<&Playlist> {
        let RouteContext::PlaylistEntries { id: Some(id), .. } = &self.current_frame().context
        else {
            return None;
        };
        self.collections.lists.iter().find(|p| p.key.0 == *id)
    }
    pub(crate) fn live_track(&self) -> Option<i64> {
        let i = self.current_frame().selected;
        match self.current_route() {
            Route::Queue => Some(self.queue.get(i)?.track_id),
            Route::Favorites => Some(self.collections.favorites.get(i)?.track),
            _ if self.catalog_view().is_some() => {
                self.catalog_pages.as_ref()?.current.rows.get(i)?.track_id()
            }
            _ => Some(self.open_playlist()?.entries.get(i)?.track),
        }
    }
}
