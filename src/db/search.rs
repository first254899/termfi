use rusqlite::{Connection, Error, params, params_from_iter, types::Value};

use super::browse::{Cursor, Page, Row, VISIBLE, View};
use crate::library::tags::key;

pub(super) mod fuzzy;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Query {
    text: String,
    contains: bool,
    fuzzy: Option<bool>,
}

impl Query {
    pub(crate) fn new(raw: &str, contains: bool) -> Self {
        let text = key(&raw
            .chars()
            .take(256)
            .filter(|&ch| ch != '\0')
            .collect::<String>());
        let contains = contains
            || text.chars().any(|c| ('\u{0e00}'..='\u{0e7f}').contains(&c))
            || text
                .split_whitespace()
                .any(|word| !word.chars().any(char::is_alphanumeric));
        Self {
            text,
            contains,
            fuzzy: None,
        }
    }

    pub(crate) fn with_fuzzy(mut self, deep: bool) -> Self {
        self.fuzzy = Some(deep);
        self
    }

    pub(crate) fn fuzzy_scope(&self) -> Option<bool> {
        if self.text.is_empty() {
            None
        } else {
            self.fuzzy
        }
    }
}

fn quote(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

fn words(text: &str) -> String {
    text.split_whitespace()
        .map(|word| format!("{}*", quote(word)))
        .collect::<Vec<_>>()
        .join(" AND ")
}

type Hit = (Value, i64, String);

pub(super) fn page(
    db: &Connection,
    query: &Query,
    cursor: Option<&Cursor>,
    reverse: bool,
    size: usize,
) -> rusqlite::Result<Page> {
    let anchor = cursor
        .map(|c| match c.key.as_slice() {
            [score, Value::Integer(id)] => Ok((score.clone(), *id)),
            _ => Err(Error::InvalidQuery),
        })
        .transpose()?;
    let mut hits = if query.text.is_empty() {
        recent(db, reverse, anchor, size + 1)?
    } else if query.contains && query.text.chars().count() < 3 {
        short(db, &query.text, reverse, anchor.map(|(_, id)| id), size + 1)?
    } else {
        ranked(db, query, reverse, anchor, size + 1)?
    };
    let more = hits.len() > size;
    hits.truncate(size);
    if reverse {
        hits.reverse();
    }
    let view = View::Search(query.clone());
    Ok(Page {
        rows: hits
            .into_iter()
            .map(|(score, id, label)| Row {
                label,
                drill: None,
                cursor: Cursor {
                    view: view.clone(),
                    section: 0,
                    key: vec![score, id.into()],
                },
            })
            .collect(),
        previous: if reverse { more } else { cursor.is_some() },
        next: if reverse { cursor.is_some() } else { more },
    })
}

fn ranked(
    db: &Connection,
    query: &Query,
    reverse: bool,
    anchor: Option<(Value, i64)>,
    limit: usize,
) -> rusqlite::Result<Vec<Hit>> {
    let (table, expression) = if query.contains {
        ("substrings", quote(&query.text))
    } else {
        ("tokens", words(&query.text))
    };
    let verify = if query.contains {
        "AND instr(d.body,?2)>0"
    } else {
        "AND ?2 IS NULL"
    };
    let (cmp, order) = direction(reverse);
    let (score, id) = anchor.unwrap_or((Value::Null, 0));
    // FTS5's rank column exposes the default bm25 score in an ordinary WHERE predicate.
    let sql = format!(
        "SELECT {table}.rank,t.id,t.title FROM {table}
        JOIN tracks t ON t.id={table}.rowid JOIN search_docs d ON d.track_id=t.id
        WHERE {table} MATCH ?1 {verify} AND {VISIBLE}
        AND (?3 IS NULL OR ({table}.rank,t.id) {cmp} (?3,?4))
        ORDER BY {table}.rank {order},t.id {order} LIMIT ?5"
    );
    let mut stmt = db.prepare_cached(&sql)?;
    stmt.query_map(
        params![
            expression,
            query.contains.then_some(&query.text),
            score,
            id,
            limit as i64
        ],
        hit,
    )?
    .collect()
}

fn direction(reverse: bool) -> (&'static str, &'static str) {
    if reverse { ("<", "DESC") } else { (">", "ASC") }
}

fn hit(row: &rusqlite::Row<'_>) -> rusqlite::Result<Hit> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
}

fn short(
    db: &Connection,
    text: &str,
    reverse: bool,
    mut after: Option<i64>,
    limit: usize,
) -> rusqlite::Result<Vec<Hit>> {
    let (cmp, order) = direction(reverse);
    let mut hits = Vec::with_capacity(limit);
    loop {
        let boundary = if after.is_some() {
            format!("track_id {cmp} ?1")
        } else {
            "?1 IS NULL".into()
        };
        let sql = format!(
            "WITH candidates AS MATERIALIZED (
            SELECT track_id, instr(body,?2)>0 AS matches FROM search_docs
            WHERE {boundary} ORDER BY track_id {order} LIMIT 512
        ) SELECT c.track_id, CASE WHEN c.matches AND {VISIBLE} THEN t.title END
        FROM candidates c JOIN tracks t ON t.id=c.track_id ORDER BY c.track_id {order}"
        );
        let mut stmt = db.prepare_cached(&sql)?;
        let mut rows = stmt.query(params![after, text])?;
        let mut scanned = 0;
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            after = Some(id);
            scanned += 1;
            if let Some(title) = row.get::<_, Option<String>>(1)? {
                hits.push((Value::Integer(0), id, title));
                if hits.len() == limit {
                    return Ok(hits);
                }
            }
        }
        if scanned < 512 {
            return Ok(hits);
        }
    }
}

fn recent(
    db: &Connection,
    reverse: bool,
    anchor: Option<(Value, i64)>,
    limit: usize,
) -> rusqlite::Result<Vec<Hit>> {
    let (cmp, order) = direction(!reverse);
    let (score, id) = anchor.unwrap_or((Value::Null, 0));
    let sql = format!(
        "SELECT max(h.started_ms),t.id,t.title
        FROM history h JOIN tracks t ON t.id=h.track_id WHERE {VISIBLE}
        GROUP BY t.id HAVING (?1 IS NULL OR (max(h.started_ms),t.id) {cmp} (?1,?2))
        ORDER BY max(h.started_ms) {order},t.id {order} LIMIT ?3"
    );
    let mut stmt = db.prepare_cached(&sql)?;
    stmt.query_map(
        params_from_iter([score, id.into(), Value::Integer(limit as i64)]),
        hit,
    )?
    .collect()
}

#[cfg(test)]
mod tests;
