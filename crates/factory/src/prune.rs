//! The daemon's daily prune of Factory's working state. Once a day (the start of the last pass
//! is kept in the daemon's database, so a restart doesn't run another) it removes each entry of
//! a repo's folder in notes, reviews, leads and scratch, whole, once nothing in it has changed for
//! `[prune] keep_days` (30, the least it can be), and the agents' loose logs beside the herdr
//! worktrees by the same rule. A lead's notes folder (`notes/<repo>/<slug>`) follows its lead in
//! the ledger instead when it can: it stays while the lead is open, and goes 14 days after the
//! lead closed, however recently it changed. It follows no link and removes nothing else: not the worktrees,
//! the wiki, the ledger, the metrics store or the databases. Each pass that removes anything
//! says what and how many bytes in one `prune` event, and the daemon's log has a line for each
//! thing removed, with its size.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use factory_core::event::{Event, Fields};
use factory_core::prune::{self, NotesRule};
use rustix::fs::{
    AtFlags, CWD, Dir, FileType, Mode, OFlags, RenameFlags, openat, renameat_with, statat, unlinkat,
};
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
    let leads = ledger.leads().unwrap_or_else(|e| {
        eprintln!(
            "factory: prune: cannot read the leads from the ledger, so notes go by age alone: {e}"
        );
        HashMap::new()
    });
    let removed = pass(paths, now, keep_days, &leads);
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
fn pass(
    paths: &Paths,
    now: i64,
    keep_days: u32,
    leads: &HashMap<(String, String), prune::Lead>,
) -> Vec<Removed> {
    let mut removed = Vec::new();
    let mut consider = |repo: BorrowedFd<'_>, name: &OsStr, shown: PathBuf, keep_days: u32| {
        let Some(found) = scan(repo, name) else {
            return;
        };
        if !prune::is_stale(found.newest_ms, now, keep_days) {
            return;
        }
        match remove(repo, name, now, keep_days) {
            Ok(()) => {
                eprintln!(
                    "factory: prune: removed {} ({} bytes)",
                    shown.display(),
                    found.bytes
                );
                removed.push(Removed {
                    path: shown,
                    bytes: found.bytes,
                });
            }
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
                // A lead's notes that go with its close go once unchanged since the pass began.
                let days = match root {
                    "notes" => match notes_rule(leads, &repo, &entry, now) {
                        NotesRule::Keep => continue,
                        NotesRule::Go => 0,
                        NotesRule::ByAge => keep_days,
                    },
                    _ => keep_days,
                };
                let shown = paths.state.join(root).join(&repo).join(&entry);
                consider(repo_fd.as_fd(), &entry, shown, days);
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
                consider(repo_fd.as_fd(), &entry, shown, keep_days);
            }
        }
    }
    removed.sort_by(|a, b| a.path.cmp(&b.path));
    removed
}

/// What becomes at `now` of the notes folder `entry` of `repo`, by the lead it is named for.
fn notes_rule(
    leads: &HashMap<(String, String), prune::Lead>,
    repo: &OsStr,
    entry: &OsStr,
    now: i64,
) -> NotesRule {
    let lead = match (repo.to_str(), entry.to_str()) {
        (Some(repo), Some(slug)) => leads.get(&(repo.to_owned(), slug.to_owned())).copied(),
        _ => None,
    };
    prune::notes_rule(lead, now)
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
/// in it goes as a link, and nothing it points to is touched. Each folder is judged against
/// `keep_days` at `now` again before its insides go, and each file as [`remove_file`] says: one
/// changed since the pass looked stays, and so does every folder above it, which can't be
/// emptied.
fn remove(at: BorrowedFd<'_>, name: &OsStr, now: i64, keep_days: u32) -> io::Result<()> {
    let stat = statat(at, name, AtFlags::SYMLINK_NOFOLLOW)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
        return remove_file(at, name, now, keep_days);
    }
    if !prune::is_stale(changed_ms(&stat), now, keep_days) {
        return Err(changed(name));
    }
    let dir = open_dir(at, name)
        .ok_or_else(|| io::Error::other("it is no folder any more, or can't be opened"))?;
    let inner = names(&dir).ok_or_else(|| io::Error::other("it can't be read"))?;
    for entry in inner {
        remove(dir.as_fd(), &entry, now, keep_days)?;
    }
    Ok(unlinkat(at, name, AtFlags::REMOVEDIR)?)
}

/// Removes the file (or link) `name` from the folder `at` if it is still unchanged for
/// `keep_days` at `now`. It is first moved aside within its folder and judged there, so no write
/// by its name can land between the judging and the unlink: such a write makes a new file, which
/// stays and keeps the folder. One changed before the move goes back to its name and stays.
fn remove_file(at: BorrowedFd<'_>, name: &OsStr, now: i64, keep_days: u32) -> io::Result<()> {
    let mut aside = OsString::from(".");
    aside.push(name);
    aside.push(".pruning");
    renameat_with(at, name, at, &aside, RenameFlags::NOREPLACE)?;
    let stat = statat(at, &aside, AtFlags::SYMLINK_NOFOLLOW)?;
    let is_file = FileType::from_raw_mode(stat.st_mode) != FileType::Directory;
    if !is_file || !prune::is_stale(changed_ms(&stat), now, keep_days) {
        renameat_with(at, &aside, at, name, RenameFlags::NOREPLACE).map_err(|e| {
            io::Error::other(format!(
                "{} changed and can't go back to its name, so it stays as {}: {e}",
                name.to_string_lossy(),
                aside.to_string_lossy()
            ))
        })?;
        return Err(changed(name));
    }
    hold();
    Ok(unlinkat(at, &aside, AtFlags::empty())?)
}

/// Why `name` stays: it changed since the pass looked.
fn changed(name: &OsStr) -> io::Error {
    io::Error::other(format!(
        "{} changed since the pass looked, so it stays",
        name.to_string_lossy()
    ))
}

/// The test build's pause just before a file is unlinked: with `$FACTORY_PRUNE_HOLD` naming a
/// FIFO, it waits there until a test has opened and closed it. Every other build goes on at once.
fn hold() {
    if let Some(fifo) = crate::paths::prune_hold() {
        let waited = std::fs::File::open(fifo).and_then(|mut f| io::copy(&mut f, &mut io::sink()));
        if let Err(e) = waited {
            eprintln!("factory: prune: cannot wait at the test hold: {e}");
        }
    }
}
