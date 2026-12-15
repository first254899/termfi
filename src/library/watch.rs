use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use super::scan::Root;

const DEBOUNCE: Duration = Duration::from_millis(500);
const RECHECK: Duration = Duration::from_secs(15 * 60);
const STORM: Duration = Duration::from_secs(2);
const DIRTY: u8 = 1;
const LOST: u8 = 2;

// Cross-root identity reconciliation needs a single pass over all roots.
// Coalesce before enqueueing so even an overflow retains no paths.
pub(super) struct Monitor {
    flags: Arc<AtomicU8>,
    watcher: Option<RecommendedWatcher>,
    watching: BTreeSet<PathBuf>,
    burst: Option<(Instant, Instant)>,
    next_recheck: Instant,
}

impl Monitor {
    pub(super) fn new() -> Self {
        Self {
            flags: Arc::new(AtomicU8::new(0)),
            watcher: None,
            watching: BTreeSet::new(),
            burst: None,
            next_recheck: Instant::now() + RECHECK,
        }
    }

    pub(super) fn sync(&mut self, roots: &[Root], data: &Path) -> bool {
        // Catalog WAL and cache writes must never trigger their own next scan.
        let art = data.join("art");
        let mut complete = true;
        let want: BTreeSet<_> = roots
            .iter()
            .filter(|r| r.valid())
            .filter(|r| {
                let safe = !r.covers(data) && !r.is_within(&art);
                complete &= safe;
                safe
            })
            .map(|r| r.path.clone())
            .collect();
        if want == self.watching && self.watcher.is_some() {
            return complete;
        }
        self.watching.clear();
        self.watcher = None;
        if want.is_empty() {
            return complete;
        }
        let flags = self.flags.clone();
        let Ok(mut watcher) =
            notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
                let hint = match res {
                    Ok(event) if event.need_rescan() => LOST,
                    Ok(event) if matches!(event.kind, EventKind::Access(_)) => return,
                    Ok(_) => DIRTY,
                    Err(_) => LOST,
                };
                flags.fetch_or(hint, Ordering::Release);
            })
        else {
            return false;
        };
        for path in &want {
            if watcher.watch(path, RecursiveMode::Recursive).is_ok() {
                self.watching.insert(path.clone());
            }
        }
        self.watcher = Some(watcher);
        complete && self.watching == want
    }

    pub(super) fn due(&mut self, now: Instant) -> bool {
        let bits = self.flags.swap(0, Ordering::AcqRel);
        if bits & DIRTY != 0 {
            self.burst.get_or_insert((now, now)).1 = now;
        }
        if bits & LOST != 0 || now >= self.next_recheck {
            self.watcher = None;
            self.next_recheck = now + RECHECK;
        } else if !self.burst.is_some_and(|(first, last)| {
            now.duration_since(last) >= DEBOUNCE || now.duration_since(first) >= STORM
        }) {
            return false;
        }
        self.burst = None;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debounce_tracks_last_hint_and_retains_hints_during_scan() {
        let mut m = Monitor::new();
        let now = Instant::now();
        for ms in [0, 400] {
            m.flags.fetch_or(DIRTY, Ordering::Release);
            assert!(!m.due(now + Duration::from_millis(ms)));
        }
        assert!(!m.due(now + DEBOUNCE));
        assert!(m.due(now + Duration::from_millis(900)));
        m.flags.fetch_or(DIRTY, Ordering::Release);
        m.sync(&[], Path::new("."));
        assert!(!m.due(now + STORM));
        assert!(m.due(now + STORM + DEBOUNCE));
    }

    #[test]
    fn storm_is_bounded_and_loss_or_periodic_check_forces_reconciliation() {
        let mut m = Monitor::new();
        let now = Instant::now();
        for ms in 0..2000 {
            m.flags.fetch_or(DIRTY, Ordering::Release);
            assert!(!m.due(now + Duration::from_millis(ms)));
        }
        assert!(m.due(now + STORM));
        assert!(!m.due(now + STORM));
        m.flags.fetch_or(LOST, Ordering::Release);
        assert!(m.due(now + STORM));
        assert!(m.due(now + STORM + RECHECK));
    }
}
