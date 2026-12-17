use super::*;
use rusqlite::Connection;

fn fixture(db: &Connection) {
    db.execute_batch(include_str!("../../../migrations/0001.sql"))
        .unwrap();
    db.execute_batch(
        "PRAGMA foreign_keys=ON;
        INSERT INTO roots VALUES(1,x'01',NULL,'Music','online');
        INSERT INTO artists VALUES(1,'Solo','solo');
        WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<8)
        INSERT INTO tracks(id,title,title_key) SELECT n,'Same','same' FROM ids;
        INSERT INTO locations(track_id,root_id,rel,parent,size,mtime_ticks,seen_gen,state)
            SELECT id,1,CAST(id AS BLOB),x'',1,0,1,'present' FROM tracks;
        INSERT INTO track_artists SELECT id,1,0 FROM tracks;
        INSERT INTO queue_entries SELECT id,id,id FROM tracks;
        UPDATE session SET shuffle_mode='random',rng=zeroblob(8);",
    )
    .unwrap();
}

fn edit(db: &mut Connection, edit: Edit) -> Option<i64> {
    let tx = db.transaction().unwrap();
    let revision = tx
        .query_row("SELECT revision FROM session", [], |r| r.get(0))
        .unwrap();
    let result = apply(&tx, revision, edit).unwrap();
    tx.commit().unwrap();
    result.current
}
fn draw(db: &mut Connection) -> Option<i64> {
    edit(db, Edit::Draw(Step::Auto, HashSet::new()))
}
fn scalar(db: &Connection, sql: &str) -> i64 {
    db.query_row(sql, [], |r| r.get(0)).unwrap()
}

#[test]
fn golden_order_reopens_at_exact_history_occurrence() {
    let path = std::env::temp_dir().join(format!(
        "termfi-shuffle-{}.db",
        windows::core::GUID::new().unwrap().to_u128()
    ));
    let mut db = Connection::open(&path).unwrap();
    fixture(&db);
    assert_eq!(draw(&mut db), Some(3));
    assert_eq!(draw(&mut db), Some(6));
    assert_eq!(
        edit(&mut db, Edit::Draw(Step::Previous, HashSet::new())),
        Some(3)
    );
    drop(db);
    let mut db = Connection::open(&path).unwrap();
    assert_eq!(edit(&mut db, Edit::Restore), Some(3));
    assert_eq!(draw(&mut db), Some(6));
    assert_eq!(scalar(&db, "SELECT sum(used) FROM shuffle_order"), 2);
    for id in [1, 4, 5, 7, 2, 8] {
        assert_eq!(draw(&mut db), Some(id));
    }
    assert_eq!(draw(&mut db), None);
    assert_eq!(
        scalar(&db, "SELECT rng=x'9364097B12548453' FROM session"),
        1
    );
    drop(db);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn both_modes_cover_each_duplicate_once_for_100_seeds() {
    let mut db = Connection::open_in_memory().unwrap();
    fixture(&db);
    db.execute("UPDATE queue_entries SET track_id=1", [])
        .unwrap();
    for mode in ["random", "smart"] {
        for seed in 0u64..100 {
            db.execute(
                "UPDATE session SET shuffle_mode=?,rng=?",
                (mode, seed.to_le_bytes()),
            )
            .unwrap();
            let mut seen = HashSet::new();
            for _ in 0..8 {
                assert!(seen.insert(draw(&mut db).unwrap()), "{mode} seed {seed}");
            }
            assert_eq!(draw(&mut db), None);
        }
    }
    assert_eq!(scalar(&db, "SELECT count(*) FROM shuffle_history"), 256);
}

#[test]
fn edits_offline_entries_and_deleted_cursor_preserve_cycle() {
    let mut db = Connection::open_in_memory().unwrap();
    fixture(&db);
    assert_eq!(draw(&mut db), Some(3));
    assert_eq!(draw(&mut db), Some(6));
    edit(&mut db, Edit::Remove(6));
    edit(&mut db, Edit::Append(1));
    edit(&mut db, Edit::Swap(1, 7));
    db.execute("UPDATE locations SET state='missing' WHERE track_id=1", [])
        .unwrap();
    assert_eq!(
        edit(&mut db, Edit::Draw(Step::Previous, HashSet::new())),
        Some(3)
    );
    assert_eq!(draw(&mut db), Some(4));
    db.execute("UPDATE locations SET state='present'", [])
        .unwrap();
    edit(&mut db, Edit::Remove(5));
    for id in [1, 7, 2, 8] {
        assert_eq!(draw(&mut db), Some(id));
    }
    assert_eq!(draw(&mut db), None);
    let ids: HashSet<_> = (0..7).map(|_| draw(&mut db).unwrap()).collect();
    assert!(ids.contains(&9));
    assert_eq!(ids.len(), 7);
}

#[test]
fn smart_prefers_fresh_credits_then_album_then_plays() {
    let mut db = Connection::open_in_memory().unwrap();
    fixture(&db);
    db.execute_batch(
        "UPDATE session SET shuffle_mode='smart';
        INSERT INTO albums(id,title,title_key,release_key) VALUES(1,'A','a','a');
        UPDATE tracks SET album_id=1 WHERE id IN (1,3);
        DELETE FROM track_artists WHERE track_id NOT IN (3,6);
        INSERT INTO stats(track_id,plays) VALUES(4,99);
        UPDATE queue_entries SET track_id=3 WHERE id=5;",
    )
    .unwrap();
    for id in [3, 7, 2, 1, 6, 8, 4, 5] {
        assert_eq!(draw(&mut db), Some(id));
    }
}

#[test]
fn smart_limits_lookahead_and_uses_prior_listening() {
    let mut db = Connection::open_in_memory().unwrap();
    fixture(&db);
    db.execute_batch(
        "UPDATE session SET shuffle_mode='smart',cycle=1;
         INSERT INTO history VALUES(1,randomblob(16),1,1,1000,'ended');
         DELETE FROM queue_entries;
         WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<33)
         INSERT INTO queue_entries SELECT n,CASE n WHEN 32 THEN 3 WHEN 33 THEN 2 ELSE 1 END,n FROM ids;
         INSERT INTO stats(track_id,plays) VALUES(3,99);
         INSERT INTO shuffle_order SELECT id,1,pos,0 FROM queue_entries;",
    )
    .unwrap();
    assert_eq!(draw(&mut db), Some(32));
    assert_eq!(draw(&mut db), Some(33));
}

#[test]
fn empty_repeat_failure_and_atomic_rollback() {
    let mut db = Connection::open_in_memory().unwrap();
    fixture(&db);
    db.execute_batch(
        "CREATE TEMP TRIGGER reject BEFORE UPDATE OF entry_id ON session
        BEGIN SELECT RAISE(ABORT,'injected'); END;",
    )
    .unwrap();
    {
        let tx = db.transaction().unwrap();
        assert!(apply(&tx, 0, Edit::Draw(Step::Auto, HashSet::new())).is_err());
    }
    assert_eq!(scalar(&db, "SELECT count(*) FROM shuffle_order"), 0);
    assert_eq!(scalar(&db, "SELECT count(*) FROM shuffle_history"), 0);
    db.execute_batch(
        "DROP TRIGGER reject; DELETE FROM queue_entries; UPDATE session SET repeat_mode='all';",
    )
    .unwrap();
    assert_eq!(draw(&mut db), None);
    edit(&mut db, Edit::Append(1));
    let id = draw(&mut db).unwrap();
    assert_eq!(draw(&mut db), Some(id));
    assert_eq!(
        edit(&mut db, Edit::Draw(Step::Auto, HashSet::from([id]))),
        None
    );
}
