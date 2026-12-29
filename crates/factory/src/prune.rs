//! The daemon's daily prune of Factory's working state. Once a day (the start of the last pass
//! is kept in the daemon's database, so a restart doesn't run another) it removes each entry of
//! a repo's folder in notes, reviews, leads and scratch, whole, once nothing in it has changed for
//! `[prune] keep_days` (30, the least it can be), and the agents' loose logs beside the herdr
//! worktrees by the same rule. Inside a younger entry of notes or scratch it removes each big build,
//! recording or screenshot and each phone's logcat unchanged for `[prune] big_file_days`.
//!
//! In each watched repo it removes the worktrees under the herdr root whose work is merged, that are clean and free, and
//! that nobody used for a day. Then it deletes the local branches that `origin/main` has and
//! nobody used for a day, and its fetch drops the remote-tracking branches that origin no longer
//! has.
//!
//! It follows no link and removes nothing else: not a main checkout, a worktree elsewhere,
//! the wiki, the ledger, the metrics store or the databases. Each pass that removes anything says
//! so in one `prune` event (the whole entries and their bytes, the big files' count and bytes,
//! each worktree with its commit and bytes, and each branch with its commit), and the daemon's log
//! has a line for each thing removed.
//! `factory prune` runs a pass now; with `--dry-run` it only says what one would remove.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use factory_adapters::upkeep::{Branch, GitUpkeep};
use factory_core::event::{Event, Fields};
use factory_core::prune;
use rustix::fs::{
    AtFlags, CWD, Dir, FileType, Mode, OFlags, RenameFlags, Timespec, Timestamps, UTIME_OMIT,
    fstat, futimens, openat, renameat_with, statat, unlinkat,
};
use serde_json::{Value, json};

use crate::client;
use crate::clock;
use crate::config::{self, PruneDays};
use crate::doctor;
use crate::ledger::Ledger;
use crate::output::{Done, Failure};
use crate::paths::{Paths, file_name, look_every};
use crate::protocol::{LOG, LogParams, LogResult};
use crate::stats::{Metrics, Pulls};
use crate::store::Store;

use worktrees::Leftover;
pub use worktrees::files as worktree_files;

mod worktrees;

/// How often the keeper looks whether a pass is due.
const LOOK: Duration = Duration::from_secs(1);

/// One thing a pass removed, or would, and the bytes its files held.
#[derive(Debug)]
struct Removed {
    path: PathBuf,
    bytes: u64,
}

/// A local branch a pass deleted, or would.
#[derive(Debug)]
struct Deleted {
    repo: String,
    branch: String,
    commit: String,
}

/// What a pass removed, or with `dry` would remove.
#[derive(Debug, Default)]
struct Pass {
    dry: bool,
    /// Whole entries and loose logs, by the `keep_days` rule, in path order.
    entries: Vec<Removed>,
    /// Single files by the big-file rule.
    big_files: Vec<Removed>,
    /// The finished worktrees, by repo.
    worktrees: Vec<Leftover>,
    /// The branches that `origin/main` has, by repo.
    branches: Vec<Deleted>,
    /// The repos that could not be fetched, each with why: judged by the `origin/main` they have.
    unfetched: Vec<String>,
    /// What should have gone and couldn't, each with why.
    failed: Vec<String>,
}

impl Pass {
    fn removed_nothing(&self) -> bool {
        self.entries.is_empty()
            && self.big_files.is_empty()
            && self.worktrees.is_empty()
            && self.branches.is_empty()
    }

    /// The fields of the `prune` event.
    fn event_fields(&self) -> Fields {
        let names = self
            .entries
            .iter()
            .map(|r| Value::String(r.path.to_string_lossy().into_owned()))
            .collect();
        let mut fields = Fields::new();
        fields.insert("removed".to_owned(), Value::Array(names));
        fields.insert("count".to_owned(), self.entries.len().into());
        fields.insert("bytes".to_owned(), bytes(&self.entries).into());
        fields.insert("big_files".to_owned(), self.big_files.len().into());
        fields.insert("big_bytes".to_owned(), bytes(&self.big_files).into());
        let worktrees = self
            .worktrees
            .iter()
            .map(|w| {
                json!({"repo": w.repo, "path": w.path.to_string_lossy(), "branch": w.branch,
                       "commit": w.commit, "bytes": w.bytes})
            })
            .collect();
        fields.insert("worktrees".to_owned(), Value::Array(worktrees));
        let branches = self
            .branches
            .iter()
            .map(|b| json!({"repo": b.repo, "branch": b.branch, "commit": b.commit}))
            .collect();
        fields.insert("branches".to_owned(), Value::Array(branches));
        fields.insert("unfetched".to_owned(), json!(self.unfetched));
        fields
    }

    /// `2 entries (10 bytes), 1 big file (2000000 bytes), 1 worktree (500 bytes) and 3 branches`.
    fn summary(&self) -> String {
        let (entries, files) = (self.entries.len(), self.big_files.len());
        let (worktrees, branches) = (self.worktrees.len(), self.branches.len());
        format!(
            "{entries} {} ({} bytes), {files} big {} ({} bytes), {worktrees} {} ({} bytes) and {branches} {}",
            if entries == 1 { "entry" } else { "entries" },
            bytes(&self.entries),
            if files == 1 { "file" } else { "files" },
            bytes(&self.big_files),
            if worktrees == 1 {
                "worktree"
            } else {
                "worktrees"
            },
            self.worktrees.iter().map(|w| w.bytes).sum::<u64>(),
            if branches == 1 { "branch" } else { "branches" },
        )
    }
}

fn bytes(removed: &[Removed]) -> u64 {
    removed.iter().map(|r| r.bytes).sum()
}

/// `factory prune`: a pass now, or with `dry_run` what one would remove, listed in a file in the
/// state folder.
pub fn command(dry_run: bool) -> Result<Done, Failure> {
    let paths = Paths::from_env()?;
    let days = config::prune_days(&paths)?;
    let found = pass(&paths, clock::now().unix_millis(), &days, dry_run);
    let mut json = Value::Object(found.event_fields().into_iter().collect());
    let mut line;
    if dry_run {
        let list = paths.state.join("prune-dry-run.txt");
        let mut listed = String::new();
        for (rule, removed) in [("entry", &found.entries), ("big file", &found.big_files)] {
            for r in removed {
                let _ = writeln!(listed, "{rule}\t{}\t{}", r.bytes, r.path.display());
            }
        }
        for w in &found.worktrees {
            let _ = writeln!(listed, "worktree\t{}\t{}", w.bytes, w.path.display());
        }
        for b in &found.branches {
            let _ = writeln!(listed, "branch\t{}\t{}: {}", b.commit, b.repo, b.branch);
        }
        std::fs::create_dir_all(&paths.state)
            .and_then(|()| std::fs::write(&list, listed))
            .map_err(|e| {
                Failure::precondition(format!(
                    "cannot write {}: {e}; check the disk and FACTORY_STATE",
                    list.display()
                ))
            })?;
        line = format!("would remove {} → {}", found.summary(), list.display());
        json["list"] = json!(list.to_string_lossy());
    } else {
        line = format!("removed {}", found.summary());
        if !found.removed_nothing() {
            let params = LogParams {
                kind: "prune".to_owned(),
                fields: found.event_fields(),
                once_by: Vec::new(),
            };
            client::call::<_, LogResult>(&paths, LOG, &params)?;
        }
    }
    json["failed"] = json!(found.failed);
    if !found.failed.is_empty() {
        let _ = write!(line, ", {} could not be removed", found.failed.len());
    }
    if !found.unfetched.is_empty() {
        let repos = found.unfetched.len();
        let _ = write!(
            line,
            ", {repos} {} not fetched, so judged by the origin/main {}",
            if repos == 1 { "repo" } else { "repos" },
            if repos == 1 { "it has" } else { "they have" },
        );
    }
    let mut done = Done::new(line, json);
    done.whole = true;
    Ok(done)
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
                        forget_ci_jobs(&store, now);
                        run(&paths, &ledger, now);
                    }
                    Err(e) if !said => {
                        eprintln!("factory: prune: cannot record the pass, so none runs yet: {e}");
                        said = true;
                    }
                    Err(_) => {}
                }
            }
            std::thread::sleep(look_every(LOOK));
        }
    });
}

/// Forgets the CI jobs that completed too long ago for any reader at `now`. They are the
/// daemon's own rows, not a file someone may miss, so the ledger's event does not name them.
fn forget_ci_jobs(store: &Store, now: i64) {
    match store.prune_ci_jobs(prune::ci_job_cutoff(now)) {
        Ok(0) => {}
        Ok(gone) => eprintln!("factory: prune: forgot {gone} completed CI jobs"),
        Err(e) => eprintln!("factory: prune: cannot forget old CI jobs: {e}"),
    }
}

/// One pass at `now` (ms since the epoch), and its event when it removed anything: a pass that
/// removed nothing has nothing to name, and leaves the ledger as a quiet daemon start leaves it.
fn run(paths: &Paths, ledger: &Ledger, now: i64) {
    let days = match config::prune_days(paths) {
        Ok(days) => days,
        Err(failure) => {
            eprintln!("factory: prune: skipped: {}", failure.message);
            return;
        }
    };
    let done = pass(paths, now, &days, false);
    for r in done.entries.iter().chain(&done.big_files) {
        eprintln!(
            "factory: prune: removed {} ({} bytes)",
            r.path.display(),
            r.bytes
        );
    }
    for w in &done.worktrees {
        eprintln!(
            "factory: prune: removed {}'s worktree {} ({} bytes, {} at {})",
            w.repo,
            w.path.display(),
            w.bytes,
            w.branch.as_deref().unwrap_or("detached"),
            w.commit
        );
    }
    for b in &done.branches {
        eprintln!(
            "factory: prune: deleted {}'s branch {} (was {})",
            b.repo, b.branch, b.commit
        );
    }
    for unfetched in &done.unfetched {
        eprintln!("factory: prune: judged by the origin/main it has: {unfetched}");
    }
    for failed in &done.failed {
        eprintln!("factory: prune: cannot remove {failed}");
    }
    if done.removed_nothing() {
        return;
    }
    let written = Event::new("prune", done.event_fields())
        .map_err(|e| e.to_string())
        .and_then(|event| ledger.append(&event).map_err(|e| e.to_string()));
    if let Err(e) = written {
        eprintln!("factory: prune: cannot log the pass: {e}");
    }
}

/// Removes what has gone unchanged for its rule's days by `now`, or with `dry` only finds it.
///
/// Every folder is opened through the one above it, never through a link, and each candidate is
/// read and removed through its repo folder's handle: a link made anywhere above it meanwhile
/// can't send the prune outside its folders. A candidate's age and size come from one walk just
/// before it goes, so a file written earlier in the pass keeps its folder, and each file and folder
/// is judged again just before it goes, so one written while its folder goes keeps it too.
fn pass(paths: &Paths, now: i64, days: &PruneDays, dry: bool) -> Pass {
    let mut found = Pass {
        dry,
        ..Pass::default()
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
                let at = repo_fd.as_fd();
                if !found.whole_entry(at, &entry, &shown, now, days.keep)
                    && BIG_FILES_IN.contains(&root)
                {
                    found.big_files(at, &entry, shown, now, days.big_file);
                }
            }
        }
    }
    if let Some(worktrees) = open_path(&paths.worktrees, OFlags::NOFOLLOW) {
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
                    found.whole_entry(repo_fd.as_fd(), &entry, &shown, now, days.keep);
                }
            }
        }
    }
    found.entries.sort_by(|a, b| a.path.cmp(&b.path));
    found.finished_in_repos(paths, now);
    found
}

impl Pass {
    /// Takes each watched repo's finished worktrees, and then its local branches that its
    /// `origin/main` has, fetched first, and that last moved a day ago or more. One with an open
    /// pull request, as the daemon's stats last read them, stays.
    fn finished_in_repos(&mut self, paths: &Paths, now: i64) {
        let checkouts = match config::watched_checkouts(paths) {
            Ok(checkouts) => checkouts,
            Err(failure) => {
                self.failed
                    .push(format!("worktrees and branches: {}", failure.message));
                return;
            }
        };
        let dry = self.dry;
        let mut fetched = doctor::each(&checkouts, |(_, dir)| {
            (dir.clone(), GitUpkeep.fetch(dir, !dry))
        });
        fetched.sort_by(|(a, _), (b, _)| a.cmp(b));
        for (dir, fetch) in fetched {
            let repo = file_name(&dir);
            if let Err(e) = fetch {
                self.unfetched
                    .push(format!("{repo}: {e}; run `git fetch` in it to see why"));
            }
            let freed = self.finished_worktrees(paths, &dir, now);
            let taken = finished(&dir, &freed, now)
                .map_err(|e| format!("{e}; run `git branch -vv` in it to see why"))
                .and_then(|finished| self.branches_of(paths, &dir, &finished, now));
            if let Err(e) = taken {
                self.failed.push(format!("{repo}'s branches: {e}"));
            }
        }
    }

    /// Takes the `finished` branches of the checkout `dir` that have no open pull request.
    fn branches_of(
        &mut self,
        paths: &Paths,
        dir: &Path,
        finished: &[Branch],
        now: i64,
    ) -> Result<(), String> {
        if finished.is_empty() {
            return Ok(());
        }
        let repo = file_name(dir);
        let pulls = pulls_of(paths, dir)?;
        for branch in finished {
            let name = &branch.name;
            if pulls
                .get(&(repo.clone(), name.clone()))
                .is_some_and(|pulls| pulls.open)
            {
                continue;
            }
            let gone = if self.dry {
                Ok(true)
            } else {
                delete(dir, branch, now)
            };
            match gone {
                Ok(true) => self.branches.push(Deleted {
                    repo: repo.clone(),
                    branch: name.clone(),
                    commit: branch.head.clone(),
                }),
                Ok(false) => {}
                Err(e) => self.failed.push(format!(
                    "{repo}'s branch {name}: {e}; run `git branch -vv` in it to see why"
                )),
            }
        }
        Ok(())
    }

    /// Takes `name` in the folder `at`, whole, when nothing in it has changed for `keep_days`;
    /// whether it was that old.
    fn whole_entry(
        &mut self,
        at: BorrowedFd<'_>,
        name: &OsStr,
        shown: &Path,
        now: i64,
        keep_days: u32,
    ) -> bool {
        let Some(found) = scan(at, name, None) else {
            return false;
        };
        if !prune::is_stale(found.newest_ms, now, keep_days) {
            return false;
        }
        let gone = if self.dry {
            Ok(())
        } else {
            remove(at, name, now, keep_days)
        };
        match gone {
            Ok(()) => self.entries.push(Removed {
                path: shown.to_owned(),
                bytes: found.bytes,
            }),
            Err(e) => self.failed.push(format!("{}: {e}", shown.display())),
        }
        true
    }

    /// Takes each big file at or under `name` in the folder `at` that is unchanged for `days`,
    /// links not followed; whether it tried to remove a file of `at` itself, which changed
    /// `at`'s mtime.
    fn big_files(
        &mut self,
        at: BorrowedFd<'_>,
        name: &OsStr,
        shown: PathBuf,
        now: i64,
        days: u32,
    ) -> bool {
        let Ok(stat) = statat(at, name, AtFlags::SYMLINK_NOFOLLOW) else {
            return false;
        };
        match FileType::from_raw_mode(stat.st_mode) {
            FileType::Directory => {
                if let Some(dir) = open_dir(at, name) {
                    keeping_mtime(&dir, || {
                        let mut tried = false;
                        for inner in names(&dir).unwrap_or_default() {
                            let shown = shown.join(&inner);
                            tried |= self.big_files(dir.as_fd(), &inner, shown, now, days);
                        }
                        tried
                    });
                }
                false
            }
            FileType::RegularFile => {
                let bytes = u64::try_from(stat.st_size).unwrap_or(0);
                let is_big = name
                    .to_str()
                    .is_some_and(|name| prune::is_big_file(name, bytes));
                if !is_big || !prune::is_stale(changed_ms(&stat), now, days) {
                    return false;
                }
                let gone = if self.dry {
                    Ok(())
                } else {
                    remove_file(at, name, now, days)
                };
                match gone {
                    Ok(()) => self.big_files.push(Removed { path: shown, bytes }),
                    Err(e) => self.failed.push(format!("{}: {e}", shown.display())),
                }
                !self.dry
            }
            _ => false,
        }
    }
}

/// What the pull requests of each branch came to, by its repo and its name; an error when those of
/// the checkout `dir` were never read.
fn pulls_of(paths: &Paths, dir: &Path) -> Result<HashMap<(String, String), Pulls>, String> {
    let metrics = Metrics::read_only(&paths.metrics());
    let pulls = metrics.and_then(|m| Ok((m.pulls_read(dir)?, m.branch_pulls()?)));
    let (read, pulls) =
        pulls.map_err(|e| {
            format!(
                "the metrics store {}: {e}; run `factory stats collect`, and if that fails, check FACTORY_STATE and XDG_STATE_HOME",
                paths.metrics().display()
            )
        })?;
    if read.is_none() {
        return Err(
            "which have an open pull request was never read; run `factory stats collect`"
                .to_owned(),
        );
    }
    Ok(pulls)
}

/// The local branches of the checkout `dir` that are finished by `now`. No worktree has those
/// `freed` checked out any more, or would after a pass that isn't dry.
fn finished(dir: &Path, freed: &HashSet<String>, now: i64) -> Result<Vec<Branch>, String> {
    let mut finished = Vec::new();
    for mut branch in GitUpkeep.branches(dir)? {
        branch.checked_out &= !freed.contains(&branch.name);
        if is_finished(dir, &branch, now)? {
            finished.push(branch);
        }
    }
    Ok(finished)
}

/// Whether `branch` is a local one that `origin/main` has, that no worktree has checked out and
/// that last moved long enough ago. One whose reflog has no entry can't show that, and stays.
fn is_finished(dir: &Path, branch: &Branch, now: i64) -> Result<bool, String> {
    if branch.on_origin || !branch.in_main || branch.checked_out || branch.name == "main" {
        return Ok(false);
    }
    let moved = GitUpkeep.last_moved(dir, &branch.name)?;
    Ok(moved.is_some_and(|secs| prune::is_stale(secs * 1000, now, prune::BRANCH_DAYS)))
}

/// Deletes `branch` if it is still as it was judged, which an agent that took it up meanwhile
/// changed; whether it did.
fn delete(dir: &Path, branch: &Branch, now: i64) -> Result<bool, String> {
    let same = GitUpkeep.branches(dir)?.contains(branch);
    if !same || !is_finished(dir, branch, now)? {
        return Ok(false);
    }
    GitUpkeep.delete_branch(dir, &branch.name)?;
    Ok(true)
}

/// Runs `take` on what is in the folder `dir`, and when it says it removed there, sets the
/// folder's mtime back: the prune's own removals must not make a folder look changed, or its
/// entry would be kept another `keep_days`.
fn keeping_mtime(dir: &OwnedFd, take: impl FnOnce() -> bool) {
    let before = fstat(dir);
    if !take() {
        return;
    }
    let restored = before.and_then(|stat| {
        let omit = Timespec {
            tv_sec: 0,
            tv_nsec: UTIME_OMIT,
        };
        let changed = Timespec {
            tv_sec: stat.st_mtime,
            tv_nsec: stat.st_mtime_nsec.try_into().unwrap_or(0),
        };
        futimens(
            dir,
            &Timestamps {
                last_access: omit,
                last_modification: changed,
            },
        )
    });
    if let Err(e) = restored {
        eprintln!("factory: prune: cannot keep a folder's age: {e}");
    }
}

/// The folders of working state in the state dir: agents' notes, review rounds, the reports the
/// retired lead layer left (ADR 0008) and the scratch folder agents send their push, wait and
/// check logs to.
const WORKING: [&str; 4] = ["notes", "reviews", "leads", "scratch"];

/// The working folders the big-file rule reads; reviews and leads keep every file for
/// `keep_days`.
const BIG_FILES_IN: [&str; 2] = ["notes", "scratch"];

/// When anything in an entry last changed, in ms since the epoch, and the bytes its files hold.
pub struct Scan {
    pub newest_ms: i64,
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
/// followed; none when any of it can't be read, so what can't be judged stays. What is under a
/// folder named `ageless` counts for its bytes alone.
fn scan(at: BorrowedFd<'_>, name: &OsStr, ageless: Option<&str>) -> Option<Scan> {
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
            let found = scan(dir.as_fd(), inner, ageless)?;
            let newest_ms = match ageless.is_some_and(|name| inner == name) {
                true => sum.newest_ms,
                false => sum.newest_ms.max(found.newest_ms),
            };
            Some(Scan {
                newest_ms,
                bytes: sum.bytes.saturating_add(found.bytes),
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

/// The test build's pause just before a file is unlinked, and before and after a worktree is
/// judged for the second time: with `$FACTORY_PRUNE_HOLD` naming a
/// FIFO, it waits there until a test has opened and closed it. Every other build goes on at once.
fn hold() {
    if let Some(fifo) = crate::paths::prune_hold() {
        let waited = std::fs::File::open(fifo).and_then(|mut f| io::copy(&mut f, &mut io::sink()));
        if let Err(e) = waited {
            eprintln!("factory: prune: cannot wait at the test hold: {e}");
        }
    }
}
