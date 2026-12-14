mod art;
pub(crate) mod identity;
pub(crate) mod scan;
pub(crate) mod tags;

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

use crate::app::events::{AppState, Effect, Event, MockRoot, reduce};
use crate::db::Catalog;
use crate::db::writer::{CatalogWriter, WritePriority};
use rusqlite::{Connection, Transaction};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

// Keep the result private until execute_sync acknowledges the commit.
fn write<T: Send + 'static>(
    writer: &CatalogWriter,
    task: impl FnOnce(&Transaction) -> rusqlite::Result<T> + Send + 'static,
) -> Result<T> {
    let (send, receive) = mpsc::sync_channel(1);
    writer.execute_sync(WritePriority::Background, move |tx| {
        let _ = send.send(task(tx)?);
        Ok(())
    })?;
    Ok(receive.recv()?)
}

fn list(db: &Connection) -> Result<Vec<MockRoot>> {
    let mut stmt = db.prepare(
        "SELECT label,state='online',
        (SELECT count(*) FROM locations WHERE root_id=roots.id AND state='present')
        FROM roots WHERE state!='detached' ORDER BY id",
    )?;
    Ok(stmt
        .query_map([], |r| {
            Ok(MockRoot {
                path: r.get(0)?,
                online: r.get(1)?,
                tracks: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

fn reconcile(scanner: &scan::Scanner, db: &Connection, add: Option<PathBuf>) -> Result<String> {
    let roots = match add {
        Some(path) => vec![scan::add(scanner.writer, db, path)?],
        None => scan::roots(db)?,
    };
    let mut status = String::new();
    let mut problems = 0;
    // Keep every destination visible until all roots have made their matching decisions.
    write(scanner.writer, crate::db::writer::clear_identity_stage_all)?;
    let mut pending = Vec::new();
    for root in &roots {
        if scanner.cancel.load(Ordering::Acquire) {
            break;
        }
        let result = scanner.enumerate(root, |entry| entry.metadata().map_err(Into::into));
        pending.push((root, result));
    }
    for (root, result) in pending {
        match result.and_then(|pass| scanner.finish(root, pass)) {
            Ok((true, message)) => status = message,
            Ok((false, message)) => {
                problems += 1;
                status = message;
            }
            Err(e) => {
                problems += 1;
                status = e.to_string();
            }
        }
    }
    write(scanner.writer, crate::db::writer::clear_identity_stage_all)?;
    if scanner.cancel.load(Ordering::Acquire) {
        return Ok("Scan cancelled".into());
    }
    if problems > 0 {
        status = format!("{problems} incomplete | {status}");
    }
    Ok(status)
}

pub(crate) fn relink(writer: &CatalogWriter, path: &Path) -> Result<()> {
    use crate::db::writer::{pending_relinks, relink_tracks};

    let mut pairs = write(writer, pending_relinks)?;
    if pairs.is_empty() {
        println!("No matching missing and present tracks on online roots.");
        return Ok(());
    }
    if pairs.len() > 100 {
        println!("Showing the first 100 pairs.");
        pairs.truncate(100);
    }
    for pair in &pairs {
        println!(
            "Missing #{} {:?} {:?}  <-  Present #{} {:?} {:?}",
            pair.historical_track,
            pair.historical_title,
            pair.historical_path,
            pair.provisional_track,
            pair.provisional_title,
            pair.provisional_path
        );
    }
    println!(
        "To merge references and keep the missing track ID, type 'relink <missing ID> <present ID>'. Anything else cancels."
    );
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    let Some(selected) = pairs
        .into_iter()
        .find(|p| line.trim() == format!("relink {} {}", p.historical_track, p.provisional_track))
    else {
        println!("Relink cancelled.");
        return Ok(());
    };
    let db = Catalog::open_reader(path)?;
    scan::verify_relink(&db, selected.historical_track, selected.provisional_track)?;
    write(writer, move |tx| {
        if !pending_relinks(tx)?.contains(&selected) {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        relink_tracks(tx, selected.historical_track, selected.provisional_track)
    })?;
    println!("Relink complete.");
    Ok(())
}

pub struct Library {
    requests: mpsc::SyncSender<Option<PathBuf>>,
    replies: mpsc::Receiver<Event>,
    cancel: Arc<AtomicBool>,
    progress: Arc<Mutex<Option<String>>>,
}

impl Drop for Library {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

impl Library {
    pub fn poll(&self, state: &mut AppState, effects: &mut Vec<Effect>) {
        for effect in effects.drain(..) {
            match effect {
                Effect::StartScan(path) => {
                    self.cancel.store(false, Ordering::Release);
                    if self.requests.try_send(path.map(PathBuf::from)).is_err() {
                        state.status_notice = Some("Scan worker unavailable".into());
                        state.scan_active = false;
                    }
                }
                Effect::CancelScan => self.cancel.store(true, Ordering::Release),
                _ => {}
            }
        }
        if state.scan_active
            && let Ok(mut latest) = self.progress.try_lock()
            && let Some(message) = latest.take()
        {
            reduce(state, Event::ScanProgress(message), effects);
        }
        match self.replies.try_recv() {
            Ok(event) => {
                self.progress.lock().unwrap().take();
                reduce(state, event, effects);
            }
            Err(mpsc::TryRecvError::Disconnected) => state.should_quit = true,
            _ => {}
        }
    }
}

pub fn run(
    writer: &mut CatalogWriter,
    path: &Path,
    interactive: bool,
    display: String,
) -> io::Result<()> {
    let (requests, commands) = mpsc::sync_channel(1);
    let (responses, replies) = mpsc::sync_channel(1);
    let cancel = Arc::new(AtomicBool::new(false));
    let progress = Arc::new(Mutex::new(None));
    let library = Library {
        requests,
        replies,
        cancel: cancel.clone(),
        progress: progress.clone(),
    };
    // This coordinator uses synchronous acknowledgements for every write.
    drop(writer.take_notifications());
    thread::scope(|scope| {
        let worker = scope.spawn(move || -> io::Result<()> {
            let db = Catalog::open_reader(path).map_err(io::Error::other)?;
            write(writer, |tx| {
                tx.execute("UPDATE scans SET state='partial' WHERE state='running'", [])?;
                Ok(())
            })
            .map_err(|e| io::Error::other(e.to_string()))?;
            let scanner = scan::Scanner {
                art_dir: path.with_file_name("art"),
                writer,
                db: &db,
                cancel,
                progress: &|message| {
                    *progress.lock().unwrap() = Some(message);
                },
            };
            for add in std::iter::once(None).chain(commands) {
                let result = reconcile(&scanner, &db, add);
                let _ = art::prune(&db, &scanner.art_dir, art::CAPACITY);
                let mut message = result.unwrap_or_else(|e| e.to_string());
                if !interactive {
                    if !message.is_empty() {
                        println!("{message}");
                    }
                    break;
                }
                if message.is_empty() {
                    message = "Press a to add a root".into();
                }
                let event = match list(&db) {
                    Ok(roots) => Event::ScanFinished(Some(roots), message),
                    Err(e) => Event::ScanFinished(None, e.to_string()),
                };
                if responses.send(event).is_err() {
                    break;
                }
            }
            Ok(())
        });
        let result = if interactive {
            crate::ui::run_interactive_shell(display, false, &library)
        } else {
            Ok(())
        };
        if interactive {
            drop(library);
        }
        worker
            .join()
            .map_err(|_| io::Error::other("Scanner stopped"))??;
        result
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::events::{Action, Route};

    #[test]
    fn add_progress_cancel_and_navigation_do_not_wait_for_worker() {
        let (requests, commands) = mpsc::sync_channel(1);
        let (responses, replies) = mpsc::sync_channel(1);
        let library = Library {
            requests,
            replies,
            cancel: Arc::default(),
            progress: Arc::default(),
        };
        let mut state = AppState::new_mock(String::new(), false);
        state.roots.clear();
        let mut effects = vec![];
        for action in [
            Action::OpenContextMenu,
            Action::Paste(r"C:\เพลง".into()),
            Action::Enter,
        ] {
            reduce(&mut state, Event::Input(action), &mut effects);
        }
        library.poll(&mut state, &mut effects);
        assert!(state.roots.is_empty());
        assert!(state.scan_active);
        *library.progress.lock().unwrap() = Some("32 found".into());
        library.poll(&mut state, &mut effects);
        assert_eq!(state.status_notice.as_deref(), Some("32 found"));
        for action in [Action::CancelScan, Action::MoveDown] {
            reduce(&mut state, Event::Input(action), &mut effects);
            library.poll(&mut state, &mut effects);
        }
        assert!(library.cancel.load(Ordering::Acquire));
        assert_eq!(state.current_route(), Route::Tracks);
        assert_eq!(
            commands.try_recv().unwrap(),
            Some(PathBuf::from(r"C:\เพลง"))
        );
        responses
            .send(Event::ScanFinished(Some(vec![]), "cancelled".into()))
            .unwrap();
        library.poll(&mut state, &mut effects);
        assert!(!state.scan_active);
        assert_eq!(state.current_route(), Route::Tracks);
    }
}
