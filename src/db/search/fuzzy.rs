use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::{BTreeSet, BinaryHeap};

use nucleo_matcher::{Config, Matcher, Utf32Str};
use rusqlite::{Connection, params_from_iter};

use super::{Cursor, Query, Row, VISIBLE, View, quote};

const CANDIDATES: usize = 512;
const RESULTS: usize = 100;

fn retain_best<T: Ord>(heap: &mut BinaryHeap<T>, capacity: usize, item: T) {
    if heap.len() < capacity {
        heap.push(item);
    } else if let Some(mut worst) = heap.peek_mut()
        && item < *worst
    {
        *worst = item;
    }
}

fn candidate_ids(db: &Connection, text: &str) -> rusqlite::Result<Vec<i64>> {
    let chars: Vec<char> = text.chars().collect();
    let grams: BTreeSet<String> = chars.windows(3).map(|w| w.iter().collect()).collect();
    let phrase = grams
        .iter()
        .map(|gram| quote(gram))
        .collect::<Vec<_>>()
        .join(" OR ");
    let words = text
        .split_whitespace()
        .filter(|term| term.chars().any(char::is_alphanumeric))
        .map(|term| format!("{}*", quote(term)))
        .collect::<Vec<_>>()
        .join(" OR ");
    let hits = match (words.is_empty(), phrase.is_empty()) {
        (false, false) => {
            "SELECT rowid FROM tokens WHERE tokens MATCH ?1
            UNION SELECT rowid FROM substrings WHERE substrings MATCH ?2"
        }
        (false, true) => "SELECT rowid FROM tokens WHERE tokens MATCH ?1 AND ?2=''",
        (true, false) => "SELECT rowid FROM substrings WHERE substrings MATCH ?2 AND ?1=''",
        (true, true) => return Ok(Vec::new()),
    };
    let mut stmt = db.prepare_cached(&format!(
        "WITH hits(id) AS ({hits})
         SELECT t.id,d.body FROM hits JOIN search_docs d ON d.track_id=hits.id
         JOIN tracks t ON t.id=d.track_id WHERE {VISIBLE} ORDER BY hits.id"
    ))?;
    let mut ids = stmt.query((words, phrase))?;
    let mut best = BinaryHeap::with_capacity(CANDIDATES);
    while let Some(row) = ids.next()? {
        let id: i64 = row.get(0)?;
        let body = row.get_ref(1)?.as_str()?;
        let count = grams
            .iter()
            .filter(|gram| body.contains(gram.as_str()))
            .count();
        retain_best(&mut best, CANDIDATES, (Reverse(count), id));
        // IDs increase, so later hits cannot displace a full heap of perfect gram matches.
        if best.len() == CANDIDATES
            && best
                .peek()
                .is_some_and(|(Reverse(count), _)| *count == grams.len())
        {
            break;
        }
    }
    Ok(best
        .into_sorted_vec()
        .into_iter()
        .map(|(_, id)| id)
        .collect())
}

struct Scorer {
    matcher: Matcher,
    field: Vec<char>,
}

thread_local! {
    static SCORER: RefCell<Scorer> = RefCell::new({
        let mut config = Config::DEFAULT;
        config.normalize = false;
        config.ignore_case = false;
        Scorer { matcher: Matcher::new(config), field: Vec::new() }
    });
}

impl Scorer {
    fn score(&mut self, field: &str, needle: Utf32Str<'_>, query: &[char]) -> Option<u16> {
        let field = if field.is_ascii() {
            Utf32Str::Ascii(field.as_bytes())
        } else {
            // Keep combining marks as separate scalars.
            self.field.clear();
            self.field.extend(field.chars());
            Utf32Str::Unicode(&self.field)
        };
        self.matcher
            .fuzzy_match(field, needle)
            .or_else(|| has_transposition(field, query).then_some(1))
    }
}

fn has_transposition(field: Utf32Str<'_>, query: &[char]) -> bool {
    let mut matched = 0;
    let mut swapped: Option<usize> = None;
    let mut previous = None;
    for ch in field.chars() {
        if let Some(index) = swapped.as_mut()
            && query.get(*index) == Some(&ch)
        {
            *index += 1;
        }
        if let Some((before, last)) = previous
            && query.get(before) == Some(&ch)
            && query.get(before + 1) == Some(&last)
        {
            swapped = Some(swapped.unwrap_or(0).max(before + 2));
        }
        if swapped == Some(query.len()) {
            return true;
        }
        previous = Some((matched, ch));
        if query.get(matched) == Some(&ch) {
            matched += 1;
        }
    }
    false
}

pub(in crate::db) fn rank(db: &Connection, query: &Query) -> rusqlite::Result<Vec<Row>> {
    let Some(deep) = query.fuzzy_scope() else {
        return Ok(Vec::new());
    };
    let chars: Vec<char> = query.text.chars().collect();
    let needle = if query.text.is_ascii() {
        Utf32Str::Ascii(query.text.as_bytes())
    } else {
        Utf32Str::Unicode(&chars)
    };
    let mut candidates = Vec::new();
    let filter = if deep {
        String::new()
    } else {
        candidates = candidate_ids(db, &query.text)?;
        if candidates.is_empty() {
            return Ok(Vec::new());
        }
        format!("AND t.id IN ({})", vec!["?"; candidates.len()].join(","))
    };
    let mut stmt = db.prepare_cached(&format!(
        "SELECT t.id,t.title,t.title_key,a.title_key,c.name_key,credit.name_key
         FROM tracks t LEFT JOIN albums a ON a.id=t.album_id
         LEFT JOIN artists c ON c.id=a.album_artist_id
         LEFT JOIN track_artists ta ON ta.track_id=t.id
         LEFT JOIN artists credit ON credit.id=ta.artist_id
         WHERE {VISIBLE} {filter} ORDER BY t.id"
    ))?;
    let mut rows = stmt.query(params_from_iter(candidates))?;
    let mut top = BinaryHeap::with_capacity(RESULTS);
    SCORER.with_borrow_mut(|scorer| -> rusqlite::Result<()> {
        let mut row = rows.next()?;
        while let Some(track) = row {
            let id: i64 = track.get(0)?;
            let label = track.get::<_, String>(1)?;
            let mut score = None;
            for col in 2..=4 {
                if let Ok(field) = track.get_ref(col)?.as_str() {
                    score = score.max(scorer.score(field, needle, &chars));
                }
            }
            while let Some(credit) = row {
                if credit.get::<_, i64>(0)? != id {
                    break;
                }
                if let Some(name) = credit.get_ref(5)?.as_str_or_null()? {
                    score = score.max(scorer.score(name, needle, &chars));
                }
                row = rows.next()?;
            }
            if let Some(score) = score {
                retain_best(&mut top, RESULTS, ((Reverse(score), id), label));
            }
        }
        Ok(())
    })?;
    let view = View::Search(query.clone());
    Ok(top
        .into_sorted_vec()
        .into_iter()
        .map(|((Reverse(score), id), label)| Row {
            cursor: Cursor {
                view: view.clone(),
                section: 0,
                key: vec![i64::from(score).into(), id.into()],
            },
            label,
            drill: None,
        })
        .collect())
}

#[cfg(test)]
mod tests;
