use super::*;

fn catalog() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(include_str!("../../../migrations/0001.sql"))
        .unwrap();
    db
}

#[test]
fn large_title_pages_use_index_and_round_trip_equal_titles() {
    let db = catalog();
    db.execute_batch(
        "
        WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<100000)
        INSERT INTO tracks(id,title,title_key) SELECT i, 'เพลง', 'เพลง' FROM n;
    ",
    )
    .unwrap();
    let plan: Vec<String> = db
        .prepare(
            "EXPLAIN QUERY PLAN SELECT t.title,t.title_key,t.id
        FROM tracks t WHERE (t.title_key,t.id)>(?1,?2) ORDER BY t.title_key,t.id LIMIT 81",
        )
        .unwrap()
        .query_map(("เพลง", 50000), |r| r.get(3))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert!(
        plan.iter()
            .any(|step| step.contains("SEARCH") && step.contains("tracks_title")),
        "{plan:?}"
    );
    let view = View::Tracks(Filter::All, false);
    let last = page(&db, &view, &Seek::Last).unwrap();
    assert_eq!(
        last.rows.last().unwrap().cursor.key.last(),
        Some(&100000i64.into())
    );
    let previous = page(&db, &view, &Seek::Before(last.rows[0].cursor.clone())).unwrap();
    let again = page(
        &db,
        &view,
        &Seek::After(previous.rows.last().unwrap().cursor.clone()),
    )
    .unwrap();
    assert_eq!(
        last.rows.iter().map(|r| &r.cursor).collect::<Vec<_>>(),
        again.rows.iter().map(|r| &r.cursor).collect::<Vec<_>>()
    );
    assert!(
        page(
            &db,
            &View::Artists,
            &Seek::After(last.rows[0].cursor.clone())
        )
        .is_err()
    );
}

#[test]
fn folders_round_trip_across_section_boundary_and_keep_offline_tracks() {
    let db = catalog();
    db.execute_batch("
        INSERT INTO roots(id,path,label,state) VALUES(1,x'4100','Disk','offline');
        INSERT INTO tracks(id,title,title_key) VALUES (1,'One','one'), (2,'Two','two'), (3,'Old','old');
        INSERT INTO locations(track_id,root_id,rel,parent,size,mtime_ticks,seen_gen,state)
        VALUES(1,1,x'3100',x'',1,0,1,'missing'),(2,1,x'3200',x'',1,0,1,'present'),
              (3,1,x'3300',x'',1,0,1,'retired');
    ").unwrap();
    for index in 1..80 {
        let name = format!("โฟลเดอร์ {index:03}");
        let path = crate::library::scan::blob(std::path::Path::new(&name));
        db.execute("INSERT INTO folders VALUES(1,?1,x'',?2)", (&path, &name))
            .unwrap();
    }
    let view = View::Folder(1, vec![]);
    let first = page(&db, &view, &Seek::First).unwrap();
    assert_eq!(first.rows.len(), 80);
    assert!(first.rows[0].drill.is_some());
    assert_eq!(first.rows[0].label, "[Dir] โฟลเดอร์ 001");
    assert_eq!(first.rows[79].label, "One (unavailable)");
    assert_eq!(first.rows[0].track_id(), None);
    assert_eq!(first.rows[79].track_id(), Some(1));
    let next = page(&db, &view, &Seek::After(first.rows[79].cursor.clone())).unwrap();
    assert_eq!(
        next.rows
            .iter()
            .map(|r| r.label.as_str())
            .collect::<Vec<_>>(),
        ["Two (unavailable)"]
    );
    let back = page(&db, &view, &Seek::Before(next.rows[0].cursor.clone())).unwrap();
    assert_eq!(back.rows[0].cursor, first.rows[0].cursor);
}

#[test]
fn collections_require_visible_tracks_and_artist_credits() {
    let db = catalog();
    db.execute_batch(
        "INSERT INTO roots(id,path,label,state)
         VALUES (1,x'4100','Offline','offline'),(2,x'4200','Detached','detached');
         INSERT INTO artists VALUES (1,'Visible','visible'),(2,'Detached','detached'),
             (3,'Retired','retired'),(4,'Featured','featured');
         INSERT INTO albums(id,title,title_key,release_key,album_artist_id)
         VALUES (1,'Visible','visible','visible',1),(2,'Detached','detached','detached',2),
                (3,'Retired','retired','retired',3);
         INSERT INTO tracks(id,title,title_key,album_id)
         VALUES (1,'Visible','visible',1),(2,'Detached','detached',2),
                (3,'Retired','retired',3),(4,'Retired Feature','retired feature',1);
         INSERT INTO track_artists VALUES (1,4,0),(2,2,0),(3,3,0),(4,3,0);
         INSERT INTO genres VALUES (1,'Visible','visible'),(2,'Detached','detached'),(3,'Retired','retired');
         INSERT INTO track_genres VALUES (1,1),(2,2),(3,3),(4,3);
         INSERT INTO locations(track_id,root_id,rel,parent,size,mtime_ticks,seen_gen,state)
         VALUES (1,1,x'3100',x'',1,0,1,'missing'),(2,2,x'3200',x'',1,0,1,'present'),
                (3,1,x'3300',x'',1,0,1,'retired'),(4,1,x'3400',x'',1,0,1,'retired');",
    )
    .unwrap();
    for (view, expected) in [
        (View::Artists, &["Featured", "Visible"][..]),
        (View::Albums(None), &["Visible"]),
        (View::Albums(Some(1)), &["Visible"]),
        (View::Albums(Some(2)), &[]),
        (View::Albums(Some(3)), &[]),
        (View::Albums(Some(4)), &["Visible"]),
        (View::Genres, &["Visible"]),
    ] {
        let result = page(&db, &view, &Seek::First).unwrap();
        let labels: Vec<_> = result.rows.iter().map(|row| row.label.as_str()).collect();
        assert_eq!(labels, expected, "{view:?}");
    }
}

#[test]
fn album_order_keeps_nulls_last_and_album_credit_does_not_duplicate_rows() {
    let db = catalog();
    db.execute_batch("
        INSERT INTO artists VALUES(1,'Credit','credit');
        INSERT INTO albums(id,title,title_key,release_key,album_artist_id) VALUES(1,'Same','same','rel',1);
        INSERT INTO tracks(id,title,title_key,album_id,disc_no,track_no)
        VALUES(1,'Unknown','unknown',1,NULL,NULL),(2,'First','first',1,1,2),(3,'Second','second',1,1,NULL);
        INSERT INTO track_artists VALUES(1,1,0),(2,1,0);
        INSERT INTO genres VALUES(1,'Rock','rock');
        INSERT INTO track_genres VALUES(2,1);
    ").unwrap();
    let albums = page(&db, &View::Albums(Some(1)), &Seek::First).unwrap();
    assert_eq!(albums.rows.len(), 1);
    let view = albums.rows[0].drill.as_ref().unwrap();
    let last = page(&db, view, &Seek::Last).unwrap();
    assert_eq!(
        last.rows
            .iter()
            .map(|r| r.label.as_str())
            .collect::<Vec<_>>(),
        ["First", "Second", "Unknown"]
    );
    assert_eq!(
        page(&db, view, &Seek::After(last.rows[0].cursor.clone()))
            .unwrap()
            .rows
            .len(),
        2
    );
    assert_eq!(
        page(&db, &View::Tracks(Filter::Genre(1), false), &Seek::First)
            .unwrap()
            .rows
            .len(),
        1
    );
}
