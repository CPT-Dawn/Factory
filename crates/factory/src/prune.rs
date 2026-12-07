//! The daemon's daily prune of Factory's working state. Once a day (the start of the last pass
//! is kept in the daemon's database, so a restart doesn't run another) it removes each entry of
//! a repo's folder in notes, reviews, leads and scratch, whole, once nothing in it has changed for
//! `[prune] keep_days` (30, the least it can be), and the agents' loose logs beside the herdr
//! worktrees by the same rule. It follows no link and removes nothing else: not the worktrees,
//! the wiki, the ledger, the metrics store or the databases. Each pass that removes anything
//! says what and how many bytes in one `prune` event.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use factory_core::event::{Event, Fields};
use factory_core::prune;
use rustix::fs::{AtFlags, CWD, Dir, FileType, Mode, OFlags, openat, statat, unlinkat};
use serde_json::Value;

use crate::clock;
use crate::config;
use crate::ledger::Ledger;
use crate::paths::Paths;
use crate::store::Store;

/// How often the keeper looks whether a pass is due.
const LOOK: Duration = Duration::from_secs(1);

/// One thing a pass removed and the bytes its files held.
#[derive(Debug)]
struct Removed {
    path: PathBuf,
    bytes: u64,
}

/// Starts the daemon's keeper of the prune on a thread of its own: a pass when it starts if one
/// is due, then one a day. A pass runs only once its start is recorded, so a restart can never
/// run a second one the same day; one that can't be recorded is tried again on the next look.
pub fn keep(paths: Paths, ledger: Arc<Ledger>, store: Store) {
    std::thread::spawn(move || {
        let mut last = store.last_prune().unwrap_or_else(|e| {
            eprintln!("factory: prune: cannot read when the last pass ran: {e}");
            None
        });
        let mut said = false;
        loop {
            let now = clock::now().unix_millis();
            if prune::is_due(last, now) {
                match store.pruned(now) {
                    Ok(()) => {
                        last = Some(now);
                        said = false;
                        run(&paths, &ledger, now);
                    }
                    Err(e) if !said => {
                        eprintln!("factory: prune: cannot record the pass, so none runs yet: {e}");
                        said = true;
                    }
                    Err(_) => {}
                }
            }
            std::thread::sleep(LOOK);
        }
    });
}

/// One pass at `now` (ms since the epoch), and its event when it removed anything: a pass that
/// removed nothing has nothing to name, and leaves the ledger as a quiet daemon start leaves it.
fn run(paths: &Paths, ledger: &Ledger, now: i64) {
    let keep_days = match config::prune_keep_days(paths) {
        Ok(days) => days,
        Err(failure) => {
            eprintln!("factory: prune: skipped: {}", failure.message);
            return;
        }
    };
    let removed = pass(paths, now, keep_days);
    if removed.is_empty() {
        return;
    }
    let bytes: u64 = removed.iter().map(|r| r.bytes).sum();
    let mut fields = Fields::new();
    let names = removed
        .iter()
        .map(|r| Value::String(r.path.to_string_lossy().into_owned()))
        .collect();
    fields.insert("removed".to_owned(), Value::Array(names));
    fields.insert("count".to_owned(), removed.len().into());
    fields.insert("bytes".to_owned(), bytes.into());
    let written = Event::new("prune", fields)
        .map_err(|e| e.to_string())
        .and_then(|event| ledger.append(&event).map_err(|e| e.to_string()));
    if let Err(e) = written {
        eprintln!("factory: prune: cannot log the pass: {e}");
    }
}

/// Removes what has gone unchanged for `keep_days` by `now`; what went, in path order.
///
/// Every folder is opened through the one above it, never through a link, and each candidate is
/// read and removed through its repo folder's handle: a link made anywhere above it meanwhile
/// can't send the prune outside its folders. A candidate's age and size come from one walk just
/// before it goes, so a file written earlier in the pass keeps its folder, and each file and folder
/// is judged again just before it goes, so one written while its folder goes keeps it too.
fn pass(paths: &Paths, now: i64, keep_days: u32) -> Vec<Removed> {
    let mut removed = Vec::new();
    let mut consider = |repo: BorrowedFd<'_>, name: &OsStr, shown: PathBuf| {
        let Some(found) = scan(repo, name) else {
            return;
        };
        if !prune::is_stale(found.newest_ms, now, keep_days) {
            return;
        }
        match remove(repo, name, now, keep_days) {
            Ok(()) => removed.push(Removed {
                path: shown,
                bytes: found.bytes,
            }),
            Err(e) => eprintln!("factory: prune: cannot remove {}: {e}", shown.display()),
        }
    };
    // The state dir may itself be a link the owner made; nothing under it is followed.
    let state = open_path(&paths.state, OFlags::empty());
    for root in WORKING {
        let Some(root_fd) = state
            .as_ref()
            .and_then(|s| open_dir(s.as_fd(), OsStr::new(root)))
        else {
            continue;
        };
        for repo in names(&root_fd).unwrap_or_default() {
            let Some(repo_fd) = open_dir(root_fd.as_fd(), &repo) else {
                continue;
            };
            for entry in names(&repo_fd).unwrap_or_default() {
                let shown = paths.state.join(root).join(&repo).join(&entry);
                consider(repo_fd.as_fd(), &entry, shown);
            }
        }
    }
    let Some(worktrees) = open_path(&paths.worktrees, OFlags::NOFOLLOW) else {
        removed.sort_by(|a, b| a.path.cmp(&b.path));
        return removed;
    };
    for repo in names(&worktrees).unwrap_or_default() {
        let Some(repo_fd) = open_dir(worktrees.as_fd(), &repo) else {
            continue;
        };
        for entry in names(&repo_fd).unwrap_or_default() {
            let is_log = entry.to_str().is_some_and(prune::is_loose_log);
            let is_file = statat(repo_fd.as_fd(), &entry, AtFlags::SYMLINK_NOFOLLOW)
                .is_ok_and(|s| FileType::from_raw_mode(s.st_mode) == FileType::RegularFile);
            if is_log && is_file {
                let shown = paths.worktrees.join(&repo).join(&entry);
                consider(repo_fd.as_fd(), &entry, shown);
            }
        }
    }
    removed.sort_by(|a, b| a.path.cmp(&b.path));
    removed
}

/// The folders of working state in the state dir: agents' notes, review rounds, lead reports and
/// the scratch folder agents send their push, wait and check logs to.
const WORKING: [&str; 4] = ["notes", "reviews", "leads", "scratch"];

/// When anything in an entry last changed, in ms since the epoch, and the bytes its files hold.
struct Scan {
    newest_ms: i64,
    bytes: u64,
}

/// Opens the folder at `path`; with `OFlags::NOFOLLOW`, not when its last step is a link.
fn open_path(path: &Path, flags: OFlags) -> Option<OwnedFd> {
    let flags = flags | OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    openat(CWD, path, flags, Mode::empty()).ok()
}

/// Opens the folder `name` in the folder `at`; none when it is a link, no folder, or can't be
/// opened.
fn open_dir(at: BorrowedFd<'_>, name: &OsStr) -> Option<OwnedFd> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    openat(at, name, flags, Mode::empty()).ok()
}

/// The names in the folder `dir`, in order; none when it can't be read whole.
fn names(dir: &OwnedFd) -> Option<Vec<OsString>> {
    let mut read = Dir::read_from(dir).ok()?;
    let mut names = Vec::new();
    while let Some(entry) = read.read() {
        let entry = entry.ok()?;
        let name = entry.file_name().to_bytes();
        if name != b"." && name != b".." {
            names.push(OsStr::from_bytes(name).to_owned());
        }
    }
    names.sort();
    Some(names)
}

/// The age and size of `name` in the folder `at` and of everything under it, links not
/// followed; none when any of it can't be read, so what can't be judged stays.
fn scan(at: BorrowedFd<'_>, name: &OsStr) -> Option<Scan> {
    let stat = statat(at, name, AtFlags::SYMLINK_NOFOLLOW).ok()?;
    let own = Scan {
        newest_ms: changed_ms(&stat),
        bytes: u64::try_from(stat.st_size).unwrap_or(0),
    };
    if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
        return Some(own);
    }
    let dir = open_dir(at, name)?;
    names(&dir)?.iter().try_fold(
        Scan {
            newest_ms: own.newest_ms,
            bytes: 0,
        },
        |sum, inner| {
            let inner = scan(dir.as_fd(), inner)?;
            Some(Scan {
                newest_ms: sum.newest_ms.max(inner.newest_ms),
                bytes: sum.bytes.saturating_add(inner.bytes),
            })
        },
    )
}

/// When `stat`'s thing last changed, in ms since the epoch.
fn changed_ms(stat: &rustix::fs::Stat) -> i64 {
    stat.st_mtime
        .saturating_mul(1000)
        .saturating_add(i64::try_from(stat.st_mtime_nsec / 1_000_000).unwrap_or(0))
}

/// Removes `name` from the folder `at`, and everything under it, through handles only: a link
/// in it goes as a link, and nothing it points to is touched. Each file is judged against
/// `keep_days` at `now` again just before it goes, and each folder before its insides do: one
/// changed since the pass looked stays, and so does every folder above it, which can't be
/// emptied.
fn remove(at: BorrowedFd<'_>, name: &OsStr, now: i64, keep_days: u32) -> io::Result<()> {
    let stat = statat(at, name, AtFlags::SYMLINK_NOFOLLOW)?;
    if !prune::is_stale(changed_ms(&stat), now, keep_days) {
        return Err(io::Error::other(format!(
            "{} changed since the pass looked, so it stays",
            name.to_string_lossy()
        )));
    }
    if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
        return Ok(unlinkat(at, name, AtFlags::empty())?);
    }
    let dir = open_dir(at, name)
        .ok_or_else(|| io::Error::other("it is no folder any more, or can't be opened"))?;
    let inner = names(&dir).ok_or_else(|| io::Error::other("it can't be read"))?;
    for entry in inner {
        remove(dir.as_fd(), &entry, now, keep_days)?;
    }
    Ok(unlinkat(at, name, AtFlags::REMOVEDIR)?)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{Duration, SystemTime};

    use super::*;

    const DAY: u64 = 86_400;

    fn age(path: &Path, days: u64) {
        let at = SystemTime::now() - Duration::from_secs(days * DAY);
        fs::File::open(path).unwrap().set_modified(at).unwrap();
    }

    fn now() -> i64 {
        let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        i64::try_from(since.unwrap().as_millis()).unwrap()
    }

    // Stands in for a race the binary can't make on purpose: an agent writes into a folder, or
    // rewrites a file, after the pass judged it stale and before the pass reaches it.
    #[test]
    fn what_changed_after_the_pass_judged_it_stays_and_keeps_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let sweep = dir.path().join("sweep");
        fs::create_dir_all(sweep.join("deep")).unwrap();
        for file in ["a.log", "deep/b.log", "deep/c.log"] {
            fs::write(sweep.join(file), "1").unwrap();
            age(&sweep.join(file), 31);
        }
        age(&sweep.join("deep"), 31);
        age(&sweep, 31);
        let review = dir.path().join("t1-r1.md");
        fs::write(&review, "1").unwrap();
        age(&review, 31);
        let at = open_path(dir.path(), OFlags::empty()).unwrap();
        for name in ["sweep", "t1-r1.md"] {
            let found = scan(at.as_fd(), OsStr::new(name)).unwrap();
            assert!(prune::is_stale(found.newest_ms, now(), 30), "{name}");
        }

        fs::write(sweep.join("deep/b.log"), "2").unwrap();
        fs::write(&review, "2").unwrap();

        assert!(remove(at.as_fd(), OsStr::new("sweep"), now(), 30).is_err());
        assert!(remove(at.as_fd(), OsStr::new("t1-r1.md"), now(), 30).is_err());
        assert_eq!(fs::read_to_string(sweep.join("deep/b.log")).unwrap(), "2");
        assert_eq!(fs::read_to_string(&review).unwrap(), "2");
    }
}
