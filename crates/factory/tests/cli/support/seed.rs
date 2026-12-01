//! The one fixture that writes persisted state directly: the daemon's SQLite stores and the
//! ledger. CODING_STANDARDS.md, "Seams"; ADR 0004.
//!
//! A test reaches for it only to stand in for state another build wrote (an earlier factory,
//! devlab before the cutover, a newer factory a downgrade meets) or a race the binary can't make
//! deterministic (two callers at once, another writer's lock, a crash between two writes). The
//! test then drives the binary, or for a race the one type that races, and observes through a
//! command as any other test does. Each call says, in a comment, which build or race it stands
//! in for.
//!
//! The binary's own unit tests include this file as well (`src/main.rs`), so it uses std,
//! rusqlite and nothing of either crate.

// Each of its two users takes only part of it.
#![allow(dead_code)]

use std::fs;
use std::path::Path;
use std::sync::{Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rusqlite::{Connection, Params};

/// The SQLite database at `db`, made with its directory when it isn't there.
fn open(db: &Path) -> Connection {
    if let Some(dir) = db.parent() {
        fs::create_dir_all(dir).unwrap_or_else(|e| panic!("make {}: {e}", dir.display()));
    }
    Connection::open(db).unwrap_or_else(|e| panic!("open {}: {e}", db.display()))
}

/// Runs the statements `sql` on the database at `db`, as an earlier build left it.
pub fn write(db: &Path, sql: &str) {
    open(db)
        .execute_batch(sql)
        .unwrap_or_else(|e| panic!("seed {}: {e}", db.display()));
}

/// Runs the one statement `sql` with `params` on the database at `db`, as an earlier build
/// left it; the number of rows it changed.
pub fn write_with(db: &Path, sql: &str, params: impl Params) -> usize {
    open(db)
        .execute(sql, params)
        .unwrap_or_else(|e| panic!("seed {}: {e}", db.display()))
}

/// Puts the database file `made`, which an earlier build made, at `db`.
pub fn copy(db: &Path, made: &Path) {
    if let Some(dir) = db.parent() {
        fs::create_dir_all(dir).unwrap_or_else(|e| panic!("make {}: {e}", dir.display()));
    }
    fs::copy(made, db)
        .unwrap_or_else(|e| panic!("copy {} to {}: {e}", made.display(), db.display()));
}

/// The write lock of a database, held as another writer holds it until this drops.
pub struct WriteLock(Connection);

/// Takes the write lock of the database at `db` (`BEGIN IMMEDIATE`).
pub fn hold_write_lock(db: &Path) -> WriteLock {
    let db = Connection::open(db).unwrap_or_else(|e| panic!("open {}: {e}", db.display()));
    db.execute_batch("BEGIN IMMEDIATE")
        .unwrap_or_else(|e| panic!("take the write lock: {e}"));
    WriteLock(db)
}

impl Drop for WriteLock {
    fn drop(&mut self) {
        let _ = self.0.execute_batch("ROLLBACK");
    }
}

/// Rewrites the ledger at `path` to what `edit` makes of the text it holds (none when it isn't
/// there), as an earlier build or a crash left it.
pub fn rewrite_ledger(path: &Path, edit: impl FnOnce(&str) -> String) {
    let text = fs::read_to_string(path).unwrap_or_default();
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).unwrap_or_else(|e| panic!("make {}: {e}", dir.display()));
    }
    fs::write(path, edit(&text)).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
}

/// Runs `racer` on `count` threads let go together, for a race the binary can't make
/// deterministic; what each returned, in the order of its index. A racer whose fellows never all
/// start (a thread the system refused) runs anyway after ten seconds, so the race always ends.
pub fn race<T: Send>(count: usize, racer: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let ready = (Mutex::new(0), Condvar::new());
    let deadline = Instant::now() + Duration::from_secs(10);
    thread::scope(|scope| {
        let racers: Vec<_> = (0..count)
            .map(|at| {
                let (ready, racer) = (&ready, &racer);
                scope.spawn(move || {
                    let (started, all) = ready;
                    let mut started = started.lock().unwrap_or_else(|e| e.into_inner());
                    *started += 1;
                    all.notify_all();
                    while *started < count {
                        let left = deadline.saturating_duration_since(Instant::now());
                        if left.is_zero() {
                            break;
                        }
                        started = all
                            .wait_timeout(started, left)
                            .unwrap_or_else(|e| e.into_inner())
                            .0;
                    }
                    drop(started);
                    racer(at)
                })
            })
            .collect();
        racers
            .into_iter()
            .map(|racer| {
                racer
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect()
    })
}
