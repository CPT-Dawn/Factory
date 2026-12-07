//! The daemon's daily prune of Factory's working state. Once a day (the start of the last pass
//! is kept in the daemon's database, so a restart doesn't run another) it removes each entry of
//! a repo's folder in notes, reviews, leads and scratch, whole, once nothing in it has changed for
//! `[prune] keep_days` (30, the least it can be), and the agents' loose logs beside the herdr
//! worktrees by the same rule. It follows no link and removes nothing else: not the worktrees,
//! the wiki, the ledger, the metrics store or the databases. Each pass that removes anything
//! says what and how many bytes in one `prune` event.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use factory_core::event::{Event, Fields};
use factory_core::prune;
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

/// Removes what has gone unchanged for `keep_days` by `now`; what went, in path order. Each
/// candidate's age is read just before it goes, so a file written meanwhile keeps its folder.
fn pass(paths: &Paths, now: i64, keep_days: u32) -> Vec<Removed> {
    let stale = |path: &Path| newest(path).is_some_and(|at| prune::is_stale(at, now, keep_days));
    let mut candidates: Vec<PathBuf> = paths
        .working()
        .iter()
        .flat_map(|root| real_dirs(root))
        .flat_map(|repo| entries(&repo))
        .collect();
    candidates.extend(
        real_dirs(&paths.worktrees)
            .into_iter()
            .flat_map(|repo| entries(&repo))
            .filter(|path| {
                let is_log = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(prune::is_loose_log);
                is_log && fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
            }),
    );
    candidates.sort();
    candidates
        .into_iter()
        .filter(|path| stale(path))
        .filter_map(|path| {
            let bytes = size(&path);
            let gone = if fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
                fs::remove_dir_all(&path)
            } else {
                fs::remove_file(&path)
            };
            match gone {
                Ok(()) => Some(Removed { path, bytes }),
                Err(e) => {
                    eprintln!("factory: prune: cannot remove {}: {e}", path.display());
                    None
                }
            }
        })
        .collect()
}

/// Whether `path` is a folder itself, not a link to one: the only kind the prune looks into,
/// so a link can't lead it into the wiki or anywhere else outside its folders.
fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

/// The folders (not links to them) directly in the folder `dir`.
fn real_dirs(dir: &Path) -> Vec<PathBuf> {
    entries(dir)
        .into_iter()
        .filter(|path| is_real_dir(path))
        .collect()
}

/// Everything directly in `dir`; nothing when it is a link, no folder, or can't be read.
fn entries(dir: &Path) -> Vec<PathBuf> {
    if !is_real_dir(dir) {
        return Vec::new();
    }
    fs::read_dir(dir).map_or_else(
        |_| Vec::new(),
        |read| read.filter_map(Result::ok).map(|e| e.path()).collect(),
    )
}

/// When anything at or under `path` last changed, in ms since the epoch, links not followed;
/// none when any of it can't be read, so what can't be judged stays.
fn newest(path: &Path) -> Option<i64> {
    let meta = fs::symlink_metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let own = modified
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
    if !meta.is_dir() {
        return Some(own);
    }
    let read = fs::read_dir(path).ok()?;
    read.map(|entry| newest(&entry.ok()?.path()))
        .try_fold(own, |at, inner| Some(at.max(inner?)))
}

/// The bytes the files at or under `path` hold, links not followed.
fn size(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if !meta.is_dir() {
        return meta.len();
    }
    entries(path).iter().map(|inner| size(inner)).sum()
}
