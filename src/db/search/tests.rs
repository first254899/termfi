use super::*;
use crate::db::browse::{Seek, page, pages};

fn fixture() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(include_str!("../../../migrations/0001.sql"))
        .unwrap();
    db
}

fn add(db: &Connection, id: i64, title: &str, body: &str) {
    db.execute(
        "INSERT INTO tracks(id,title,title_key) VALUES(?1,?2,?3)",
        params![id, title, key(title)],
    )
    .unwrap();
    db.execute("INSERT INTO search_docs VALUES(?1,?2)", (id, body))
        .unwrap();
}

#[test]
fn literal_words_and_thai_substrings_match_index_oracles() {
    let db = fixture();
    for (id, title, body) in [
        (1, "อยู่กลางใจ", "อยู่กลางใจ\nศิลปิน"),
        (2, "อยู่กล้างใจ", "อยู่กล้างใจ"),
        (3, "Café OR song", "café or song"),
        (4, "Café AND song", "café and song"),
        (5, "A %_ B", "a %_ b"),
        (6, "split", "two\nwords"),
        (7, "joined", "two words"),
        (8, "retired กลาง", "กลาง"),
    ] {
        add(&db, id, title, body);
    }
    db.execute_batch(
        "INSERT INTO roots VALUES(1,x'4100',NULL,'root','online');
        INSERT INTO locations(track_id,root_id,rel,parent,size,mtime_ticks,seen_gen,state)
        VALUES(8,1,x'4100',x'',1,0,1,'retired');",
    )
    .unwrap();
    for (text, contains, expected) in [
        ("กลาง", false, vec!["อยู่กลางใจ"]),
        ("กล้าง", false, vec!["อยู่กล้างใจ"]),
        ("CAFE\u{301} \"OR\" so", false, vec!["Café OR song"]),
        ("%_", false, vec!["A %_ B"]),
        ("two words", true, vec!["joined"]),
        ("ศิล", false, vec!["อยู่กลางใจ"]),
    ] {
        let view = View::Search(Query::new(text, contains));
        let result = page(&db, &view, &Seek::First).unwrap();
        assert_eq!(
            result
                .rows
                .iter()
                .map(|row| row.label.as_str())
                .collect::<Vec<_>>(),
            expected,
            "{text}"
        );
    }
    db.execute("UPDATE search_docs SET body='shifted' WHERE track_id=1", [])
        .unwrap();
    assert!(
        page(&db, &View::Search(Query::new("กลาง", false)), &Seek::First)
            .unwrap()
            .rows
            .is_empty()
    );
}

#[test]
fn rank_and_short_scan_reach_all_pages_in_both_directions() {
    let mut db = fixture();
    db.execute_batch(
        "
        WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<100000)
        INSERT INTO tracks(id,title,title_key) SELECT i,'เพลง '||i,'เพลง' FROM n;
        INSERT INTO search_docs SELECT id,
        CASE WHEN id%666=0 THEN 'อยู่กลางใจ orbit' ELSE 'distant' END FROM tracks;
    ",
    )
    .unwrap();
    for text in ["ก", "กล", "กลาง", "orb"] {
        let view = View::Search(Query::new(text, false));
        let started = std::time::Instant::now();
        let first = pages(&mut db, &view, &Seek::First).unwrap();
        eprintln!(
            "{text:?}: {:?} for current and adjacent SQL pages on 100000 rows",
            started.elapsed()
        );
        let (second_seek, second) = first.next.unwrap();
        assert_eq!(first.current.rows.len(), 80);
        assert_eq!(second.rows.len(), 70);
        assert!(!second.next);
        let mut ids: Vec<_> = first
            .current
            .rows
            .iter()
            .chain(&second.rows)
            .map(|row| match row.cursor.key[1] {
                Value::Integer(id) => id,
                _ => panic!("invalid track cursor"),
            })
            .collect();
        ids.sort_unstable();
        assert_eq!(ids, (1..=150).map(|i| i * 666).collect::<Vec<_>>());
        let back = page(&db, &view, &Seek::Before(second.rows[0].cursor.clone())).unwrap();
        assert_eq!(
            back.rows.iter().map(|r| &r.cursor).collect::<Vec<_>>(),
            first
                .current
                .rows
                .iter()
                .map(|r| &r.cursor)
                .collect::<Vec<_>>()
        );
        let last = page(&db, &view, &Seek::Last).unwrap();
        assert_eq!(
            last.rows.last().unwrap().cursor,
            second.rows.last().unwrap().cursor
        );
        assert_eq!(page(&db, &view, &second_seek).unwrap().rows.len(), 70);
    }
}

#[test]
fn blank_query_lists_unique_recent_tracks_newest_first() {
    let db = fixture();
    add(&db, 1, "First", "first");
    add(&db, 2, "Second", "second");
    db.execute_batch(
        "INSERT INTO history(play_token,track_id,started_ms,heard_ms,reason)
        VALUES (x'01',1,10,1,'end'),(x'02',2,20,1,'end'),(x'03',1,30,1,'end');",
    )
    .unwrap();
    let view = View::Search(Query::new("   ", false));
    let result = page(&db, &view, &Seek::First).unwrap();
    assert_eq!(
        result
            .rows
            .iter()
            .map(|row| row.label.as_str())
            .collect::<Vec<_>>(),
        ["First", "Second"]
    );
}

#[test]
fn sqlite_interrupt_aborts_scan_and_connection_can_handle_replacement() {
    let mut db = fixture();
    add(&db, 1, "กลาง", "กลาง");
    let interrupted = View::Search(Query::new("ก", false));
    db.progress_handler(1, Some(|| true)).unwrap();
    let error = page(&db, &interrupted, &Seek::First).unwrap_err();
    assert_eq!(
        error.sqlite_error_code(),
        Some(rusqlite::ErrorCode::OperationInterrupted)
    );
    db.progress_handler(0, None::<fn() -> bool>).unwrap();
    assert_eq!(
        page(&db, &View::Search(Query::new("กลาง", false)), &Seek::First)
            .unwrap()
            .rows
            .len(),
        1
    );
}
