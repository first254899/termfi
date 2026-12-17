use super::*;
use crate::db::browse::{Seek, pages};

fn fixture() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(include_str!("../../../../migrations/0001.sql"))
        .unwrap();
    db
}

fn ids(rows: &[Row]) -> Vec<i64> {
    rows.iter()
        .map(|row| match row.cursor.key[1] {
            rusqlite::types::Value::Integer(id) => id,
            _ => panic!("invalid track ID"),
        })
        .collect()
}

#[test]
fn fuzzy_limits_and_order_hold_across_a_100k_catalog() {
    let mut db = fixture();
    db.execute_batch(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<100000)
         INSERT INTO tracks(id,title,title_key) SELECT i,'Orbit','orbit' FROM n;
         INSERT INTO search_docs SELECT id,'orbit' FROM tracks;
         UPDATE search_docs SET body='orbits orbiting' WHERE track_id=100000;",
    )
    .unwrap();
    let candidates = candidate_ids(&db, "orbit").unwrap();
    assert_eq!(candidates, (1..=512).collect::<Vec<_>>());
    for deep in [false, true] {
        let start = std::time::Instant::now();
        let view = View::Search(Query::new("orbit", false).with_fuzzy(deep));
        let result = pages(&mut db, &view, &Seek::First).unwrap();
        eprintln!("fuzzy deep={deep} on 100000 tracks: {:?}", start.elapsed());
        assert_eq!(ids(&result.current.rows), (1..=80).collect::<Vec<_>>());
        let (next_seek, next) = result.next.unwrap();
        assert_eq!(ids(&next.rows), (81..=100).collect::<Vec<_>>());
        let result = pages(&mut db, &view, &next_seek).unwrap();
        assert_eq!(ids(&result.current.rows), (81..=100).collect::<Vec<_>>());
        assert!(result.next.is_none());
    }
}

#[test]
fn fuzzy_recovers_a_swap_and_scores_artist_and_album_separately() {
    let mut db = fixture();
    db.execute_batch(
        "INSERT INTO artists VALUES (1,'Melody','melody'),(2,'Unrelated','unrelated');
         INSERT INTO albums(id,title,title_key,release_key) VALUES (1,'Minuet','minuet','test');
         INSERT INTO tracks(id,title,title_key,album_id) VALUES
             (1,'Orbit','orbit',NULL),(2,'Song','song',1),(3,'A song','a song',NULL),
             (4,'กล้าง','กล้าง',NULL),(5,'กลาง','กลาง',NULL),(6,'Orbit Plus','orbit plus',NULL);
         INSERT INTO track_artists VALUES (3,2,0),(3,1,1);
         INSERT INTO search_docs VALUES
             (1,'orbit'),(2,'song\nminuet'),(3,'a song\nmelody'),(4,'กล้าง'),(5,'กลาง'),(6,'orbit plus');
         UPDATE tracks SET title_key=printf('%02000d',0)||'signal' WHERE id=6;",
    ).unwrap();
    assert!(candidate_ids(&db, "oribt").unwrap().is_empty());
    for (text, expected) in [
        ("oribt", 1),
        ("mld", 3),
        ("mnt", 2),
        ("กล้าง", 4),
        ("signal", 6),
    ] {
        let hits = rank(&db, &Query::new(text, false).with_fuzzy(true)).unwrap();
        assert_eq!(ids(&hits).first(), Some(&expected), "{text}");
    }
    assert!(candidate_ids(&db, "or").unwrap().contains(&1));
    let blank = View::Search(Query::new(" ", false).with_fuzzy(true));
    assert!(
        pages(&mut db, &blank, &Seek::First)
            .unwrap()
            .current
            .rows
            .is_empty()
    );
    assert_eq!(candidate_ids(&db, "orbit plus").unwrap().first(), Some(&6));
    for deep in [false, true] {
        let hits = rank(&db, &Query::new("melody", false).with_fuzzy(deep)).unwrap();
        assert_eq!(ids(&hits), [3]);
    }
}

#[test]
fn fuzzy_paging_restarts_when_the_anchor_disappears() {
    let mut db = fixture();
    db.execute_batch(
        "INSERT INTO tracks(id,title,title_key) VALUES (1,'Orbit','orbit'),(2,'Orbit','orbit'),(3,'Orbit','orbit');
         INSERT INTO search_docs SELECT id,title_key FROM tracks;",
    )
    .unwrap();
    let view = View::Search(Query::new("orbit", false).with_fuzzy(true));
    let first = pages(&mut db, &view, &Seek::First).unwrap();
    let anchor = first.current.rows[1].cursor.clone();
    db.execute_batch("DELETE FROM search_docs WHERE track_id=2; DELETE FROM tracks WHERE id=2;")
        .unwrap();
    for seek in [Seek::After(anchor.clone()), Seek::Before(anchor)] {
        let result = pages(&mut db, &view, &seek).unwrap();
        assert_eq!(ids(&result.current.rows), [1, 3]);
        assert!(result.previous.is_none() && result.next.is_none());
    }
}

#[test]
fn interrupted_deep_fuzzy_search_releases_reader_for_replacement() {
    let mut db = fixture();
    db.execute_batch(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<4000)
         INSERT INTO tracks(id,title,title_key) SELECT i,'Orbit','orbit' FROM n;
         INSERT INTO search_docs SELECT id,'orbit' FROM tracks;",
    )
    .unwrap();
    let mut callbacks = 0;
    db.progress_handler(
        200,
        Some(move || {
            callbacks += 1;
            callbacks >= 8
        }),
    )
    .unwrap();
    let fuzzy = View::Search(Query::new("orbt", false).with_fuzzy(true));
    let error = pages(&mut db, &fuzzy, &Seek::First).unwrap_err();
    assert_eq!(
        error.sqlite_error_code(),
        Some(rusqlite::ErrorCode::OperationInterrupted)
    );
    db.progress_handler(0, None::<fn() -> bool>).unwrap();
    let exact = View::Search(Query::new("orbit", false));
    assert_eq!(
        pages(&mut db, &exact, &Seek::First)
            .unwrap()
            .current
            .rows
            .len(),
        80
    );
}
