use rusqlite::{Connection, Error, params_from_iter, types::Value};

const SIZE: usize = 80;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum View {
    Artists,
    Albums(Option<i64>),
    Genres,
    Roots,
    Folder(i64, Vec<u8>),
    Tracks(Filter, bool),
    Search(super::search::Query),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Filter {
    All,
    Album(i64),
    Genre(i64),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Cursor {
    pub(super) view: View,
    pub(super) section: usize,
    pub(super) key: Vec<Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Seek {
    First,
    Last,
    After(Cursor),
    Before(Cursor),
}

#[derive(Clone, Debug)]
pub(crate) struct Pages {
    pub current: Page,
    pub previous: Option<(Seek, Page)>,
    pub next: Option<(Seek, Page)>,
}

pub(crate) fn pages(db: &mut Connection, view: &View, seek: &Seek) -> rusqlite::Result<Pages> {
    let tx = db.transaction()?;
    let ranked = match view {
        View::Search(query) if query.fuzzy_scope().is_some() => {
            Some(super::search::fuzzy::rank(&tx, query)?)
        }
        _ => None,
    };
    let fetch = |seek: &Seek| match &ranked {
        Some(rows) => ranked_page(rows, view, seek),
        None => page(&tx, view, seek),
    };
    let current = fetch(seek)?;
    let neighbor = |row: Option<&Row>, forward| -> rusqlite::Result<_> {
        row.map(|row| {
            let seek = if forward {
                Seek::After(row.cursor.clone())
            } else {
                Seek::Before(row.cursor.clone())
            };
            fetch(&seek).map(|page| (seek, page))
        })
        .transpose()
    };
    let previous = neighbor(current.rows.first().filter(|_| current.previous), false)?;
    let next = neighbor(current.rows.last().filter(|_| current.next), true)?;
    tx.commit()?;
    Ok(Pages {
        current,
        previous,
        next,
    })
}

fn ranked_page(rows: &[Row], view: &View, seek: &Seek) -> rusqlite::Result<Page> {
    let anchor = match seek {
        Seek::After(anchor) | Seek::Before(anchor) if anchor.view == *view => {
            rows.iter().position(|row| row.cursor == *anchor)
        }
        Seek::After(_) | Seek::Before(_) => return Err(Error::InvalidQuery),
        _ => None,
    };
    let (start, end) = match (seek, anchor) {
        (Seek::Last, _) => (rows.len().saturating_sub(SIZE), rows.len()),
        (Seek::After(_), Some(index)) => {
            let start = index + 1;
            (start, (start + SIZE).min(rows.len()))
        }
        (Seek::Before(_), Some(index)) => (index.saturating_sub(SIZE), index),
        _ => (0, rows.len().min(SIZE)),
    };
    Ok(Page {
        rows: rows[start..end].to_vec(),
        previous: start > 0,
        next: end < rows.len(),
    })
}

#[derive(Clone, Debug)]
pub(crate) struct Row {
    pub cursor: Cursor,
    pub label: String,
    pub drill: Option<View>,
}

impl Row {
    pub fn track_id(&self) -> Option<i64> {
        match (&self.cursor.view, self.cursor.key.last()) {
            (View::Tracks(..) | View::Search(_) | View::Folder(..), Some(Value::Integer(id)))
                if self.drill.is_none() =>
            {
                Some(*id)
            }
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Page {
    pub rows: Vec<Row>,
    pub previous: bool,
    pub next: bool,
}

#[cfg(test)]
mod tests;

// Each section has its own ordered index and cursor. Folder files never need
// to be sorted together with directories.
struct Query {
    from: &'static str,
    label: &'static str,
    key: &'static [&'static str],
    filter: &'static str,
    args: Vec<Value>,
}

pub(super) const VISIBLE: &str = "NOT EXISTS (
    SELECT 1 FROM locations l JOIN roots r ON r.id=l.root_id
    WHERE l.track_id=t.id AND (l.state='retired' OR r.state='detached'))";

impl View {
    fn query(&self, section: usize) -> Query {
        let (from, label, key, filter, args): (_, _, &[_], _, Vec<Value>) = match self {
            Self::Artists => ("artists a", "a.name", &["a.name_key", "a.id"], "1", vec![]),
            Self::Albums(artist) => (
                "albums a",
                "a.title",
                &["a.title_key", "a.id"],
                "1",
                artist.iter().map(|&id| id.into()).collect(),
            ),
            Self::Genres => ("genres g", "g.name", &["g.name_key", "g.id"], "1", vec![]),
            Self::Roots => (
                "roots",
                "label || CASE state WHEN 'offline' THEN ' (offline)' ELSE '' END",
                &["id"],
                "state<>'detached'",
                vec![],
            ),
            Self::Folder(id, parent) if section == 0 => (
                "folders f JOIN roots r ON r.id=f.root_id",
                "''",
                &["f.name_key", "f.rel"],
                "f.root_id=?1 AND f.parent=?2 AND r.state<>'detached'",
                vec![(*id).into(), parent.clone().into()],
            ),
            Self::Folder(id, parent) => (
                "locations l JOIN tracks t ON t.id=l.track_id JOIN roots r ON r.id=l.root_id",
                "t.title || CASE WHEN r.state='offline' OR l.state='missing' THEN ' (unavailable)' ELSE '' END",
                &["l.rel", "t.id"],
                "l.root_id=?1 AND l.parent=?2 AND l.state<>'retired' AND r.state<>'detached'",
                vec![(*id).into(), parent.clone().into()],
            ),
            Self::Tracks(filter, album) => {
                let (filter, args) = match filter {
                    Filter::All => ("1", vec![]),
                    Filter::Album(id) => ("t.album_id=?1", vec![(*id).into()]),
                    Filter::Genre(id) => (
                        "EXISTS(SELECT 1 FROM track_genres g WHERE g.track_id=t.id AND g.genre_id=?1)",
                        vec![(*id).into()],
                    ),
                };
                let (from, key): (_, &[_]) = if *album {
                    (
                        "tracks t LEFT JOIN albums a ON a.id=t.album_id",
                        &[
                            "a.id IS NULL",
                            "coalesce(a.title_key,'')",
                            "coalesce(a.id,0)",
                            "t.disc_no IS NULL",
                            "coalesce(t.disc_no,0)",
                            "t.track_no IS NULL",
                            "coalesce(t.track_no,0)",
                            "t.id",
                        ],
                    )
                } else {
                    ("tracks t", &["t.title_key", "t.id"])
                };
                (from, "t.title", key, filter, args)
            }
            Self::Search(_) => unreachable!("Search is dispatched before catalog browsing"),
        };
        Query {
            from,
            label,
            key,
            filter,
            args,
        }
    }
}

pub(crate) fn page(db: &Connection, view: &View, seek: &Seek) -> rusqlite::Result<Page> {
    let reverse = matches!(seek, Seek::Last | Seek::Before(_));
    let cursor = match seek {
        Seek::Before(c) | Seek::After(c) if c.view == *view => Some(c),
        Seek::Before(_) | Seek::After(_) => return Err(Error::InvalidQuery),
        _ => None,
    };
    if let View::Search(query) = view {
        return super::search::page(db, query, cursor, reverse, SIZE);
    }
    let sections = if matches!(view, View::Folder(..)) {
        2
    } else {
        1
    };
    let order = if reverse { "DESC" } else { "ASC" };
    let op = if reverse { "<" } else { ">" };
    let mut rows = Vec::with_capacity(SIZE + 1);
    for index in 0..sections {
        let section = if reverse { sections - index - 1 } else { index };
        if cursor.is_some_and(|c| {
            if reverse {
                c.section < section
            } else {
                c.section > section
            }
        }) {
            continue;
        }
        let Query {
            from,
            label,
            key,
            filter,
            mut args,
        } = view.query(section);
        let keys = key.join(",");
        let sort = key
            .iter()
            .map(|column| format!("{column} {order}"))
            .collect::<Vec<_>>()
            .join(",");
        let bound = if let Some(c) = cursor.filter(|c| c.section == section) {
            let params = key.iter().map(|_| "?").collect::<Vec<_>>().join(",");
            args.extend_from_slice(&c.key);
            format!("AND ({keys}) {op} ({params})")
        } else {
            String::new()
        };
        let visibility = match view {
            View::Artists => format!(
                "(EXISTS (SELECT 1 FROM track_artists ta JOIN tracks t ON t.id=ta.track_id
                          WHERE ta.artist_id=a.id AND {VISIBLE})
                  OR EXISTS (SELECT 1 FROM albums al JOIN tracks t ON t.album_id=al.id
                             WHERE al.album_artist_id=a.id AND {VISIBLE}))"
            ),
            View::Albums(artist) => {
                let credit = if artist.is_some() {
                    "AND (a.album_artist_id=?1 OR EXISTS (SELECT 1 FROM track_artists ta
                          WHERE ta.track_id=t.id AND ta.artist_id=?1))"
                } else {
                    ""
                };
                format!(
                    "EXISTS (SELECT 1 FROM tracks t WHERE t.album_id=a.id AND {VISIBLE} {credit})"
                )
            }
            View::Genres => format!(
                "EXISTS (SELECT 1 FROM track_genres tg JOIN tracks t ON t.id=tg.track_id
                         WHERE tg.genre_id=g.id AND {VISIBLE})"
            ),
            View::Tracks(..) => VISIBLE.into(),
            _ => "1".into(),
        };
        let sql = format!(
            "SELECT {label},{keys} FROM {from} WHERE ({filter}) AND {visibility}
                           {bound} ORDER BY {sort} LIMIT ?"
        );
        args.push(Value::Integer((SIZE + 1 - rows.len()) as i64));
        let mut stmt = db.prepare_cached(&sql)?;
        let fetched = stmt.query_map(params_from_iter(args), |row| {
            let key = (1..=key.len())
                .map(|i| row.get(i))
                .collect::<rusqlite::Result<Vec<Value>>>()?;
            let mut label: String = row.get(0)?;
            let drill = match (view, key.last()) {
                (View::Artists, Some(Value::Integer(id))) => Some(View::Albums(Some(*id))),
                (View::Albums(_), Some(Value::Integer(id))) => {
                    Some(View::Tracks(Filter::Album(*id), true))
                }
                (View::Genres, Some(Value::Integer(id))) => {
                    Some(View::Tracks(Filter::Genre(*id), false))
                }
                (View::Roots, Some(Value::Integer(id))) => Some(View::Folder(*id, vec![])),
                (View::Folder(id, _), Some(Value::Blob(path))) if section == 0 => {
                    let path_display =
                        crate::library::scan::decode(path).map_err(|_| Error::InvalidQuery)?;
                    label = format!(
                        "[Dir] {}",
                        path_display
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                    );
                    Some(View::Folder(*id, path.clone()))
                }
                _ => None,
            };
            Ok(Row {
                label,
                drill,
                cursor: Cursor {
                    view: view.clone(),
                    section,
                    key,
                },
            })
        })?;
        for row in fetched {
            rows.push(row?);
        }
        if rows.len() > SIZE {
            break;
        }
    }
    let more = rows.len() > SIZE;
    rows.truncate(SIZE);
    if reverse {
        rows.reverse();
    }
    Ok(Page {
        rows,
        previous: if reverse { more } else { cursor.is_some() },
        next: if reverse { cursor.is_some() } else { more },
    })
}
