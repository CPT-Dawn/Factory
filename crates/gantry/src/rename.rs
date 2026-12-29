//! What `gantry install` moves on a machine that has the setup under its name of before #387: the
//! runtime, state, config and data folders, each from `factory` to `gantry` beside it.
//!
//! Each move is one step, an exchange of the folder with a link that waits at its new name, so
//! there is no moment without a folder at both names and a stopped install leaves each folder
//! either where it was or whole at its new name. The link that ends up at the old name keeps
//! what still uses that path working.

use std::fs;
use std::io;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use gantry_core::exit::Exit;
use gantry_core::name::{COMMAND, OLD_COMMAND};
use rusqlite::{Connection, OpenFlags};
use rustix::fs::{CWD, RenameFlags, renameat_with};

use crate::output::Failure;
use crate::paths::{self, Paths};

/// A folder still at its old name.
pub struct Move {
    from: PathBuf,
    to: PathBuf,
}

/// The folders still at their old name. Refuses one that is there under both names: which of the
/// two holds what counts is the owner's to say.
pub fn left() -> Result<Vec<Move>, Failure> {
    let mut left = Vec::new();
    for base in paths::base_dirs() {
        let (from, to) = (base.join(OLD_COMMAND), base.join(COMMAND));
        if fs::symlink_metadata(&from).is_err() || is_link(&from) {
            continue;
        }
        let free = fs::symlink_metadata(&to).is_err() || is_link(&to) || is_empty(&to);
        if !free {
            return Err(Failure::precondition(format!(
                "{} and {} are both there; move what counts into the first, move the second aside, then run gantry install again",
                to.display(),
                from.display()
            )));
        }
        left.push(Move { from, to });
    }
    Ok(left)
}

/// Whether `path` is a link this module made: at the old name once its folder has moved, and at
/// the new one, where it leads to itself, when an install stopped just before the move.
fn is_link(path: &Path) -> bool {
    fs::read_link(path).is_ok_and(|to| to == Path::new(COMMAND))
}

fn is_empty(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_none())
}

impl Move {
    pub fn run(&self) -> Result<(), Failure> {
        let moved = self.make_way().and_then(|()| {
            hold();
            renameat_with(CWD, &self.from, CWD, &self.to, RenameFlags::EXCHANGE)
                .map_err(io::Error::from)
        });
        moved.map_err(|e| {
            if is_link(&self.to) {
                let _ = fs::remove_file(&self.to);
            }
            Failure::precondition(format!(
                "cannot move {} to {} in one step: {e}; nothing of it moved: mend that, then run gantry install again",
                self.from.display(),
                self.to.display()
            ))
        })
    }

    /// Puts the link at the new name.
    fn make_way(&self) -> io::Result<()> {
        if is_link(&self.to) {
            return Ok(());
        }
        match fs::remove_dir(&self.to) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        symlink(COMMAND, &self.to)
    }
}

/// Where the test build waits just before a folder moves ([`paths::install_hold`]). Every other
/// build goes on at once.
fn hold() {
    if let Some(fifo) = paths::install_hold() {
        let waited = fs::File::open(fifo).and_then(|mut f| io::copy(&mut f, &mut io::sink()));
        if let Err(e) = waited {
            eprintln!("gantry: install: cannot wait at the test hold: {e}");
        }
    }
}

/// What runs, and the rows the daemon keeps of it: the store, the table and which rows count.
const RUNNING: [(&str, Store, &str, &str); 6] = [
    ("lease", Store::Lab, "leases", "TRUE"),
    ("job", Store::Lab, "jobs", "TRUE"),
    ("review", Store::Daemon, "review_slot", "TRUE"),
    ("review", Store::Daemon, "review_queue", "TRUE"),
    ("wait", Store::Daemon, "wait", "TRUE"),
    // A devlab call in the queue; once granted, its lease or job counts.
    ("wait", Store::Lab, "waiters", "granted IS NULL"),
];

#[derive(Clone, Copy)]
enum Store {
    Lab,
    Daemon,
}

/// Refuses while a lease, a job, a review or a wait runs, or waits its turn.
pub fn refuse_running(paths: &Paths) -> Result<(), Failure> {
    let mut counts: Vec<(&str, i64)> = Vec::new();
    for (what, store, table, counted) in RUNNING {
        let store = match store {
            Store::Lab => paths.lab_db(),
            Store::Daemon => paths.database(),
        };
        let count = rows(&store, table, counted).map_err(|e| {
            Failure::precondition(format!(
                "cannot tell whether a {what} runs from {}: {e}; mend it, then run gantry install again",
                store.display()
            ))
        })?;
        match counts.last_mut() {
            Some((last, sum)) if *last == what => *sum += count,
            _ => counts.push((what, count)),
        }
    }
    let running: Vec<String> = counts
        .into_iter()
        .filter(|(_, count)| *count > 0)
        .map(|(what, count)| format!("{count} {what}{}", if count == 1 { "" } else { "s" }))
        .collect();
    if running.is_empty() {
        return Ok(());
    }
    Err(Failure::new(
        Exit::Busy,
        format!(
            "{} running, and install moves the folders they use; run it again once they have ended (gantry status and devlab status list them)",
            running.join(", ")
        ),
    ))
}

/// How many rows of `table` in the database at `path` are `counted`; none where there is no
/// database or no such table yet.
fn rows(path: &Path, table: &str, counted: &str) -> rusqlite::Result<i64> {
    if !path.exists() {
        return Ok(0);
    }
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(paths::busy_timeout())?;
    if !db.table_exists(None::<&str>, table)? {
        return Ok(0);
    }
    db.query_row(
        &format!("SELECT count(*) FROM {table} WHERE {counted}"),
        [],
        |row| row.get(0),
    )
}
