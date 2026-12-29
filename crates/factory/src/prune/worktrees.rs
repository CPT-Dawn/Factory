//! The finished worktrees the daily prune removes: under the herdr worktrees root, merged, clean,
//! unused for a day and free. This deletes what may be the only copy of someone's work, so a
//! worktree stays when any answer is missing, and each is judged again, whole, right before it goes.

use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use factory_adapters::git::{GitRepo, Repo as _};
use factory_adapters::procfs::ProcFs;
use factory_adapters::stats::GitHistory;
use factory_adapters::upkeep::{GitUpkeep, Worktree};
use factory_core::prune;
use rustix::fs::CWD;

use super::{Pass, Scan, hold, pulls_of, scan};
use crate::lab;
use crate::paths::{Paths, file_name, proc_dir};

/// A worktree a pass removed, or would.
#[derive(Debug)]
pub struct Leftover {
    pub repo: String,
    pub path: PathBuf,
    /// The branch it had checked out; none when its HEAD was detached.
    pub branch: Option<String>,
    pub commit: String,
    /// What its files held, ignored ones too.
    pub bytes: u64,
}

impl Pass {
    /// Takes the finished worktrees of the checkout `dir`; the branches that frees.
    pub fn finished_worktrees(&mut self, paths: &Paths, dir: &Path, now: i64) -> HashSet<String> {
        let repo = file_name(dir);
        let mut freed = HashSet::new();
        let listed = match GitUpkeep.worktrees(dir) {
            Ok(listed) => listed,
            Err(e) => {
                self.failed.push(format!(
                    "{repo}'s worktrees: {e}; run `git worktree list` in it to see why"
                ));
                return freed;
            }
        };
        for worktree in &listed {
            let taken = judge(paths, dir, worktree, &listed, now).and_then(|bytes| match bytes {
                Some(_) if !self.dry => remove(paths, dir, worktree, now),
                _ => Ok(bytes),
            });
            match taken {
                Ok(Some(bytes)) => {
                    freed.extend(worktree.branch.clone());
                    self.worktrees.push(Leftover {
                        repo: repo.clone(),
                        path: worktree.path.clone(),
                        branch: worktree.branch.clone(),
                        commit: worktree.head.clone(),
                        bytes,
                    });
                }
                Ok(None) => {}
                Err(e) => self.failed.push(format!(
                    "{repo}'s worktree {}, which stays: {e}",
                    worktree.path.display()
                )),
            }
        }
        freed
    }
}

/// Removes `worktree` of the checkout `dir` if it is still as it was judged and may still go;
/// the bytes its files held if it went. Its HEAD is held from before that look until it is gone,
/// so no commit can land in it unseen, and git itself refuses it when a file was written since.
fn remove(paths: &Paths, dir: &Path, worktree: &Worktree, now: i64) -> Result<Option<u64>, String> {
    hold();
    let _head = GitUpkeep.hold_head(&worktree.path).map_err(|e| {
        format!("{e}; run `git status` in it, and delete its HEAD.lock if no git command runs")
    })?;
    let listed = GitUpkeep.worktrees(dir).map_err(see_git)?;
    if !listed.contains(worktree) {
        return Ok(None);
    }
    let bytes = judge(paths, dir, worktree, &listed, now)?;
    if bytes.is_some() {
        hold();
        GitUpkeep
            .remove_worktree(dir, &worktree.path)
            .map_err(|e| format!("{e}; run `git status` in it and keep what it shows"))?;
    }
    Ok(bytes)
}

/// The bytes the files of `worktree`, one of those `listed` for the checkout `dir`, hold if it may
/// go at `now`; none when a rule keeps it, and an error when a rule's answer can't be read.
fn judge(
    paths: &Paths,
    dir: &Path,
    worktree: &Worktree,
    listed: &[Worktree],
    now: i64,
) -> Result<Option<u64>, String> {
    let is_stale = |ms| prune::is_stale(ms, now, prune::BRANCH_DAYS);
    let Some(path) = in_root(paths, &worktree.path)? else {
        return Ok(None);
    };
    // Git would take another worktree inside this one, such as an agent's, for ignored files.
    let holds_another = listed
        .iter()
        .any(|other| other.path != worktree.path && other.path.starts_with(&worktree.path));
    if worktree.locked || holds_another {
        return Ok(None);
    }
    let moved = GitUpkeep.head_moved(&path).map_err(see_git)?;
    if !moved.is_some_and(|secs| is_stale(secs * 1000))
        || !is_finished(paths, dir, worktree)?
        || !GitUpkeep.is_clean(&path).map_err(see_git)?
    {
        return Ok(None);
    }
    let files = files(&path)?;
    if !is_stale(files.newest_ms) || is_in_use(paths, &path)? {
        return Ok(None);
    }
    Ok(Some(files.bytes))
}

/// What git said it can't do in a worktree, and what to do next.
fn see_git(e: String) -> String {
    format!("{e}; run `git status` in it to see why")
}

/// The worktree's `path` with its links followed, if that lies under the herdr worktrees root;
/// none also when either is gone.
fn in_root(paths: &Paths, path: &Path) -> Result<Option<PathBuf>, String> {
    let real = |path: &Path| match path.canonicalize() {
        Ok(real) => Ok(Some(real)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!(
            "cannot read {}: {e}; check the permissions of the folders above it",
            path.display()
        )),
    };
    let (Some(root), Some(path)) = (real(&paths.worktrees)?, real(path)?) else {
        return Ok(None);
    };
    Ok((path != root && path.starts_with(&root)).then_some(path))
}

/// Whether the work in `worktree` of the checkout `dir` is done and all of it is on origin.
///
/// With a branch, that branch was merged and has no open pull request; one just cut from main was
/// not. Detached, `origin/main` has its HEAD, and it left no commit behind that only its own
/// reflog names.
fn is_finished(paths: &Paths, dir: &Path, worktree: &Worktree) -> Result<bool, String> {
    let head = &worktree.head;
    let Some(branch) = &worktree.branch else {
        return Ok(GitUpkeep.in_origin_main(dir, head).map_err(see_git)?
            && GitUpkeep.left_no_commit(&worktree.path).map_err(see_git)?);
    };
    let pulls = pulls_of(paths, dir)?;
    let pulls = pulls.get(&(file_name(dir), branch.clone()));
    if pulls.is_some_and(|pulls| pulls.open) {
        return Ok(false);
    }
    if GitUpkeep
        .merged_on_origin(dir, head)
        .map_err(see_git)?
        .is_some()
    {
        return Ok(true);
    }
    // A squash leaves no trace in git but the pull request's last commit. One that ended after
    // the last merge was closed unmerged, and says nothing of what main has.
    let Some((merged, last)) = pulls.and_then(|pulls| {
        let (ended, last) = pulls.ended.as_ref()?;
        (pulls.merged == Some(*ended)).then_some((*ended, last))
    }) else {
        return Ok(false);
    };
    let made = GitHistory.commit_time(dir, head);
    if made.is_none_or(|made| merged < made) {
        return Ok(false);
    }
    // A commit the pull request never had was not pushed, and one of main's own is a branch cut
    // again under the same name.
    let git = GitRepo::at(dir).found_from_dir();
    Ok(head == last
        || git.holds(last, head).map_err(|e| see_git(e.0))?
            && !GitUpkeep.in_origin_main(dir, head).map_err(see_git)?)
}

/// When a file of the worktree at `path` outside `node_modules` last changed, and the bytes all
/// of its files hold.
pub fn files(path: &Path) -> Result<Scan, String> {
    scan(CWD, path.as_os_str(), Some("node_modules")).ok_or_else(|| {
        format!(
            "not every file in the worktree can be read; run `ls -lR {}` to find it",
            path.display()
        )
    })
}

/// Whether a process works in the worktree at `path`, or a devlab lease is held from it.
fn is_in_use(paths: &Paths, path: &Path) -> Result<bool, String> {
    let procs = proc_dir();
    let works = ProcFs::at(&procs).works_in(path).map_err(|e| {
        format!(
            "cannot read {}: {e}; run `factory prune` where `ps` shows every process",
            procs.display()
        )
    })?;
    if works {
        return Ok(true);
    }
    let leased = lab::leased_worktrees(&paths.lab_db()).map_err(|e| {
        format!(
            "cannot read the leases in {}: {e}; run `devlab status`",
            paths.lab_db().display()
        )
    })?;
    Ok(leased.iter().any(|from| {
        let from = Path::new(from);
        let real = from.canonicalize();
        real.as_deref().unwrap_or(from).starts_with(path)
    }))
}
