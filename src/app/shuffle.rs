//! All changes run in the queue writer's transaction.
use rusqlite::{OptionalExtension, Result, Transaction};
use std::collections::HashSet;
use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Mode {
    #[default]
    Off,
    Random,
    Smart,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Random => "random",
            Self::Smart => "smart",
        }
    }
    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::Random,
            Self::Random => Self::Smart,
            Self::Smart => Self::Off,
        }
    }
    pub fn load(tx: &Transaction<'_>) -> Result<Self> {
        tx.query_row(
            "SELECT shuffle_mode FROM session WHERE id=1",
            [],
            |r| match r.get::<_, String>(0)?.as_str() {
                "off" => Ok(Self::Off),
                "normal" | "random" => Ok(Self::Random),
                "smart" => Ok(Self::Smart),
                _ => Err(rusqlite::Error::InvalidQuery),
            },
        )
    }
    pub fn change(self, tx: &Transaction<'_>, current: Option<i64>) -> Result<Self> {
        let mode = self.next();
        if self == Self::Off || mode == Self::Off {
            tx.execute_batch(
                "DELETE FROM shuffle_order; DELETE FROM shuffle_history;
                UPDATE session SET cycle=0,history_seq=NULL,rng=NULL WHERE id=1;",
            )?;
            if mode != Self::Off
                && let Some(id) = current
            {
                record(tx, id)?;
            }
        }
        tx.execute(
            "UPDATE session SET shuffle_mode=? WHERE id=1",
            [mode.label()],
        )?;
        Ok(mode)
    }
}

struct SplitMix64(u64);
impl SplitMix64 {
    fn below(&mut self, n: u64) -> u64 {
        loop {
            self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
            z ^= z >> 31;
            if z >= n.wrapping_neg() % n {
                return z % n;
            }
        }
    }
}

fn build(tx: &Transaction<'_>, current: Option<i64>, failed: &HashSet<i64>) -> Result<()> {
    let seed: Option<[u8; 8]> =
        tx.query_row("SELECT rng FROM session WHERE id=1", [], |r| r.get(0))?;
    let mut bytes = seed.unwrap_or_default();
    if seed.is_none() {
        // The system provider writes exactly the supplied slice.
        unsafe { BCryptGenRandom(None, &mut bytes, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }
            .ok()
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    }
    let mut rng = SplitMix64(u64::from_le_bytes(bytes));
    tx.execute("DELETE FROM shuffle_order", [])?;
    let cycle: i64 = tx.query_row(
        "UPDATE session SET cycle=cycle+1 WHERE id=1 RETURNING cycle",
        [],
        |r| r.get(0),
    )?;
    // SQLite pages the permutation. Slot -1 is free during each Fisher-Yates swap.
    let count = tx.execute(
        "INSERT INTO shuffle_order(entry_id,cycle,slot,used)
        SELECT id,?1,row_number() OVER (ORDER BY pos,id)-1,id IS ?2 FROM shuffle_eligible",
        (cycle, current),
    )?;
    let mut swap = tx.prepare("UPDATE shuffle_order SET slot=?3 WHERE cycle=?1 AND slot=?2")?;
    for i in (1..count as i64).rev() {
        let j = rng.below(i as u64 + 1) as i64;
        if i != j {
            for (a, b) in [(i, -1), (j, i), (-1, j)] {
                swap.execute((cycle, a, b))?;
            }
        }
    }
    for id in failed {
        tx.execute("UPDATE shuffle_order SET used=1 WHERE entry_id=?", [id])?;
    }
    tx.execute("UPDATE session SET rng=? WHERE id=1", [rng.0.to_le_bytes()])?;
    Ok(())
}

pub fn record(tx: &Transaction<'_>, id: i64) -> Result<()> {
    tx.execute("UPDATE shuffle_order SET used=1 WHERE entry_id=?", [id])?;
    tx.execute(
        "DELETE FROM shuffle_history WHERE seq>(SELECT history_seq FROM session WHERE id=1)",
        [],
    )?;
    let seq: i64 = tx.query_row(
        "INSERT INTO shuffle_history(entry_id,track_id)
        SELECT id,track_id FROM queue_entries WHERE id=? RETURNING seq",
        [id],
        |r| r.get(0),
    )?;
    tx.execute("UPDATE session SET history_seq=? WHERE id=1", [seq])?;
    tx.execute("DELETE FROM shuffle_history WHERE seq<=?", [seq - 256])?;
    Ok(())
}

fn winner(tx: &Transaction<'_>, mode: Mode) -> Result<Option<i64>> {
    let candidates = "SELECT s.entry_id,s.slot,q.track_id,q.album_id
        FROM shuffle_order s JOIN shuffle_eligible q ON q.id=s.entry_id
        WHERE s.cycle=(SELECT cycle FROM session WHERE id=1) AND s.used=0
        ORDER BY s.slot LIMIT 32";
    let sql = if mode == Mode::Smart {
        format!("WITH candidates AS MATERIALIZED ({candidates}),
          drawn AS MATERIALIZED (
            SELECT track_id,seq FROM shuffle_history ORDER BY seq DESC LIMIT 20
          ), recent AS MATERIALIZED (
            SELECT track_id, row_number() OVER (ORDER BY seq DESC) AS age FROM drawn
            UNION ALL
            SELECT track_id, (SELECT count(*) FROM drawn) + row_number() OVER (ORDER BY started_ms DESC,id DESC)
            FROM (SELECT track_id,started_ms,id FROM history ORDER BY started_ms DESC,id DESC LIMIT 20)
            WHERE track_id NOT IN (SELECT track_id FROM drawn)
          )
          SELECT c.entry_id FROM candidates c LEFT JOIN stats st ON st.track_id=c.track_id
          ORDER BY c.track_id IN (SELECT track_id FROM recent WHERE age<=20),
            EXISTS(SELECT 1 FROM track_artists a JOIN track_artists b USING(artist_id)
                   WHERE a.track_id=c.track_id AND b.track_id IN (SELECT track_id FROM recent WHERE age<=3)),
            EXISTS(SELECT 1 FROM tracks t WHERE t.album_id=c.album_id
                   AND t.id IN (SELECT track_id FROM recent WHERE age<=2)),
            coalesce(st.plays,0),c.slot LIMIT 1")
    } else {
        candidates.into()
    };
    tx.prepare_cached(&sql)?
        .query_row([], |r| r.get(0))
        .optional()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Previous,
    Next,
    Auto,
    Restart,
}

pub fn step(
    tx: &Transaction<'_>,
    mode: Mode,
    current: Option<i64>,
    step: Step,
    wrap: bool,
    failed: &HashSet<i64>,
) -> Result<Option<i64>> {
    if step == Step::Restart {
        return Ok(current);
    }
    tx.execute_batch(
        "CREATE TEMP VIEW IF NOT EXISTS shuffle_eligible AS
        SELECT q.id,q.pos,q.track_id,t.album_id FROM queue_entries q
        JOIN tracks t ON t.id=q.track_id JOIN locations l ON l.track_id=t.id
        JOIN roots r ON r.id=l.root_id
        WHERE l.state='present' AND r.state='online' AND t.play_issue IS NULL;",
    )?;
    let previous = step == Step::Previous;
    let direction = if previous { "<" } else { ">" };
    let order = if previous { "DESC" } else { "ASC" };
    let mut history = tx.prepare_cached(&format!(
        "SELECT h.seq,h.entry_id FROM shuffle_history h
        JOIN shuffle_eligible q ON q.id=h.entry_id
        WHERE h.seq {direction} (SELECT history_seq FROM session WHERE id=1) ORDER BY h.seq {order}"
    ))?;
    let mut rows = history.query([])?;
    while let Some(row) = rows.next()? {
        let id = row.get(1)?;
        if !failed.contains(&id) {
            tx.execute(
                "UPDATE session SET history_seq=? WHERE id=1",
                [row.get::<_, i64>(0)?],
            )?;
            return Ok(Some(id));
        }
    }
    if previous {
        return Ok(current);
    }
    let cycle: i64 = tx.query_row("SELECT cycle FROM session WHERE id=1", [], |r| r.get(0))?;
    if cycle == 0 {
        build(tx, current, failed)?;
    }
    let mut next = winner(tx, mode)?;
    if next.is_none() && wrap && (cycle != 0 || current.is_some()) {
        build(tx, None, failed)?;
        next = winner(tx, mode)?;
    }
    if let Some(id) = next {
        record(tx, id)?;
    } else {
        tx.execute("UPDATE session SET cycle=0 WHERE id=1", [])?;
    }
    Ok(next)
}
