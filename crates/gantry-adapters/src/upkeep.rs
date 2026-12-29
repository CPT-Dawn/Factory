//! What `gantry doctor` and the prune ask git of a checkout: its hooks, its leftovers and its
//! files. The prune also has git fetch, remove a worktree and delete a branch.

use std::collections::HashSet;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use gantry_core::git_env;

use crate::process;

/// How long one git call may take.
const TIMEOUT: Duration = Duration::from_secs(5);

/// How long a fetch may take.
const FETCH_TIMEOUT: Duration = Duration::from_secs(60);

/// How long removing a worktree may take: gigabytes of it on a busy disk.
const REMOVE_TIMEOUT: Duration = Duration::from_secs(600);

/// What a worktree's git dir holds while a rebase, merge, pick, revert or bisect goes on there. A
/// rebase's can hold the only copy of uncommitted changes it set aside (`--autostash`).
const UNDER_WAY: [&str; 7] = [
    "rebase-merge",
    "rebase-apply",
    "sequencer",
    "MERGE_HEAD",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "BISECT_LOG",
];

/// The default branch as the last fetch saw it.
const ORIGIN_MAIN: &str = "refs/remotes/origin/main";

/// A worktree beside the main checkout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Worktree {
    pub path: PathBuf,
    /// The branch it has checked out; none when its HEAD is detached.
    pub branch: Option<String>,
    /// The commit its HEAD is at.
    pub head: String,
    /// Whether `git worktree lock` keeps it.
    pub locked: bool,
}

/// A worktree's HEAD, held as git holds it while it moves it: until this is dropped, git makes no
/// commit there and checks nothing else out.
#[derive(Debug)]
pub struct HeldHead(PathBuf);

impl Drop for HeldHead {
    fn drop(&mut self) {
        // It is gone already when its worktree was removed.
        let _ = fs::remove_file(&self.0);
    }
}

/// A branch of a checkout, or one of its origin as the last fetch saw it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Branch {
    pub name: String,
    pub on_origin: bool,
    /// The commit it is at.
    pub head: String,
    /// Whether `origin/main` has that commit.
    pub in_main: bool,
    /// Whether a worktree, the main checkout included, has it checked out.
    pub checked_out: bool,
}

/// The state of a checkout, through the `git` on PATH; each answer says why when git can't give it.
pub struct GitUpkeep;

/// Runs `git -C repo args`: its stdout, or none when it exits with `no`, its way to say no.
fn git(repo: &Path, args: &[&str], no: Option<i32>) -> Result<Option<String>, String> {
    git_within(TIMEOUT, repo, args, no)
}

/// [`git`], given `timeout` to end.
fn git_within(
    timeout: Duration,
    repo: &Path,
    args: &[&str],
    no: Option<i32>,
) -> Result<Option<String>, String> {
    let mut cmd = Command::new("git");
    // A git hook that started this process points git at its own repository.
    for name in git_env::REPO_LOCATION {
        cmd.env_remove(name);
    }
    cmd.arg("-C")
        .arg(repo)
        .args(["-c", "core.quotePath=false"])
        // The look `worktree remove` takes before it removes follows the config too.
        .args(["-c", "status.showUntrackedFiles=all"])
        .args(args)
        // A look must not take the index lock to refresh stat info.
        .env("GIT_OPTIONAL_LOCKS", "0")
        // No one is there to type a password: a remote that asks for one fails at once.
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let shown = format!("git {} in {}", args[0], repo.display());
    let out = process::run(cmd, timeout).map_err(|e| format!("{shown}: {e}"))?;
    if out.status.success() {
        Ok(Some(String::from_utf8_lossy(&out.stdout).into_owned()))
    } else if no.is_some() && out.status.code() == no {
        Ok(None)
    } else {
        let why = String::from_utf8_lossy(&out.stderr);
        Err(format!(
            "{shown}: {}",
            why.lines().next().unwrap_or_default()
        ))
    }
}

fn lines(text: Option<String>, end: char) -> Vec<String> {
    text.unwrap_or_default()
        .split(end)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

/// When a merge brought `commit` into `main`, in seconds since the epoch. None when none did, a
/// branch just cut from it included.
fn merged_into(repo: &Path, commit: &str, main: &str) -> Result<Option<i64>, String> {
    let range = format!("{commit}..{main}");
    let args = [
        "log",
        "--first-parent",
        "--ancestry-path",
        "--format=%ct %P",
        &range,
    ];
    let log = git(repo, &args, None)?.unwrap_or_default();
    // The oldest of them is the first to have the commit: by a merge, unless the commit is
    // its first parent, one of the default branch's own.
    Ok(log.lines().last().and_then(|line| {
        let (time, parents) = line.split_once(' ')?;
        (!parents.starts_with(commit)).then(|| time.parse().ok())?
    }))
}

/// When `reference` last moved, by its reflog in the checkout `repo`, in seconds since the epoch;
/// none when the reflog has no entry.
fn last_entry(repo: &Path, reference: &str) -> Result<Option<i64>, String> {
    let args = [
        "log",
        "--walk-reflogs",
        "--max-count=1",
        "--date=unix",
        "--format=%gd",
        reference,
        "--",
    ];
    let entry = git(repo, &args, None)?.unwrap_or_default();
    // `refs/heads/t1@{1766000000}`.
    let time = entry.trim_end().strip_suffix('}');
    Ok(time.and_then(|entry| entry.rsplit_once("@{")?.1.parse().ok()))
}

/// The git dir of the worktree at `path`, its own part of the repository.
fn git_dir(path: &Path) -> Result<PathBuf, String> {
    let dir = git(path, &["rev-parse", "--absolute-git-dir"], None)?.unwrap_or_default();
    Ok(PathBuf::from(dir.trim_end_matches('\n')))
}

impl GitUpkeep {
    /// Its `core.hooksPath`, if set.
    pub fn hooks_path(&self, repo: &Path) -> Result<Option<String>, String> {
        // `config --get` exits 1 for a key that is not set.
        let path = git(repo, &["config", "--get", "core.hooksPath"], Some(1))?;
        Ok(path.map(|path| path.trim().to_owned()))
    }

    /// The files with a change that is not committed, untracked ones too, from the repo's top.
    pub fn uncommitted(&self, repo: &Path) -> Result<Vec<String>, String> {
        let args = [
            "status",
            "--porcelain",
            "-z",
            "--no-renames",
            "--untracked-files=all",
        ];
        let changes = lines(git(repo, &args, None)?, '\0');
        // Two letters and a space come before each path.
        Ok(changes
            .iter()
            .filter_map(|c| c.get(3..))
            .map(str::to_owned)
            .collect())
    }

    /// Its worktrees, the main checkout left out.
    pub fn worktrees(&self, repo: &Path) -> Result<Vec<Worktree>, String> {
        let listed = git(repo, &["worktree", "list", "--porcelain"], None)?.unwrap_or_default();
        let worktree = |entry: &str| {
            let field = |key: &str| entry.lines().find_map(|line| line.strip_prefix(key));
            Some(Worktree {
                path: PathBuf::from(field("worktree ")?),
                branch: field("branch refs/heads/").map(str::to_owned),
                head: field("HEAD ")?.to_owned(),
                locked: field("locked").is_some(),
            })
        };
        // The main checkout comes first.
        Ok(listed.split("\n\n").skip(1).filter_map(worktree).collect())
    }

    /// When a merge brought `commit` into the default branch, in seconds since the epoch. None
    /// when none did, a branch just cut from it included.
    pub fn merged(&self, repo: &Path, commit: &str) -> Result<Option<i64>, String> {
        let verify = |rev: &str| git(repo, &["rev-parse", "-q", "--verify", rev], Some(1));
        let mut main = None;
        for rev in [
            "origin/HEAD",
            "origin/main",
            "main",
            "origin/master",
            "master",
        ] {
            if verify(rev)?.is_some() {
                main = Some(rev);
                break;
            }
        }
        match main {
            Some(main) => merged_into(repo, commit, main),
            None => Ok(None),
        }
    }

    /// When a merge brought `commit` into `origin/main` as the last fetch saw it, in seconds since
    /// the epoch. None when none did, a branch just cut from it included.
    pub fn merged_on_origin(&self, repo: &Path, commit: &str) -> Result<Option<i64>, String> {
        match self.in_origin_main(repo, commit)? {
            true => merged_into(repo, commit, ORIGIN_MAIN),
            false => Ok(None),
        }
    }

    /// Whether `origin/main`, as the last fetch saw it, has `commit`.
    pub fn in_origin_main(&self, repo: &Path, commit: &str) -> Result<bool, String> {
        if git(repo, &["rev-parse", "-q", "--verify", ORIGIN_MAIN], Some(1))?.is_none() {
            return Ok(false);
        }
        let args = ["merge-base", "--is-ancestor", commit, ORIGIN_MAIN];
        Ok(git(repo, &args, Some(1))?.is_some())
    }

    /// Its local branches and its origin's.
    pub fn branches(&self, repo: &Path) -> Result<Vec<Branch>, String> {
        let main = git(repo, &["rev-parse", "-q", "--verify", ORIGIN_MAIN], Some(1))?;
        let merged = format!("--merged={ORIGIN_MAIN}");
        let in_main = match main {
            Some(_) => git(
                repo,
                &["for-each-ref", &merged, "--format=%(refname)"],
                None,
            )?,
            None => None,
        };
        let in_main: HashSet<String> = lines(in_main, '\n').into_iter().collect();
        let format = "--format=%(refname)%00%(objectname)%00%(symref)%00%(worktreepath)";
        let args = ["for-each-ref", format, "refs/heads", "refs/remotes/origin"];
        let branch = |line: &String| {
            let mut fields = line.split('\0');
            let mut field = || fields.next();
            let (full, head) = (field()?, field()?);
            let (symref, worktree) = (field()?, field()?);
            let local = full.strip_prefix("refs/heads/");
            let name = local.or_else(|| full.strip_prefix("refs/remotes/origin/"))?;
            // `origin/HEAD` and its like are another name for a branch.
            symref.is_empty().then(|| Branch {
                name: name.to_owned(),
                on_origin: local.is_none(),
                head: head.to_owned(),
                in_main: in_main.contains(full),
                checked_out: !worktree.is_empty(),
            })
        };
        Ok(lines(git(repo, &args, None)?, '\n')
            .iter()
            .filter_map(branch)
            .collect())
    }

    /// When the local `branch` last moved, by its reflog, in seconds since the epoch; none when
    /// the reflog has no entry.
    pub fn last_moved(&self, repo: &Path, branch: &str) -> Result<Option<i64>, String> {
        last_entry(repo, &format!("refs/heads/{branch}"))
    }

    /// When the HEAD of the worktree at `path` last moved, by its reflog, in seconds since the
    /// epoch; none when the reflog has no entry.
    pub fn head_moved(&self, path: &Path) -> Result<Option<i64>, String> {
        last_entry(path, "HEAD")
    }

    /// Whether every commit the HEAD of the worktree at `path` was at, by its reflog, is on a
    /// branch, a tag or a branch of a remote. One that isn't goes with the worktree's reflog.
    pub fn left_no_commit(&self, path: &Path) -> Result<bool, String> {
        let args = ["log", "--walk-reflogs", "--format=%H", "HEAD", "--"];
        let been: HashSet<String> = lines(git(path, &args, None)?, '\n').into_iter().collect();
        let mut args = vec!["rev-list", "--max-count=1"];
        args.extend(been.iter().map(String::as_str));
        args.extend(["--not", "--branches", "--remotes", "--tags", "--"]);
        Ok(lines(git(path, &args, None)?, '\n').is_empty())
    }

    /// Whether the worktree at `path` holds nothing git doesn't have: no uncommitted change, one
    /// git was told not to look at included, no untracked file, and no rebase, merge or the like
    /// under way. Files git ignores don't count.
    pub fn is_clean(&self, path: &Path) -> Result<bool, String> {
        let git_dir = git_dir(path)?;
        if UNDER_WAY.iter().any(|state| git_dir.join(state).exists())
            || !self.uncommitted(path)?.is_empty()
        {
            return Ok(false);
        }
        // `S` is `--skip-worktree`, a small letter `--assume-unchanged`: status is blind to a
        // change in either. A sparse checkout's files have the first, and aren't there.
        let tracked = lines(git(path, &["ls-files", "-v", "-z"], None)?, '\0');
        Ok(!tracked.iter().any(|file| {
            let unwatched = file.starts_with(|tag: char| tag == 'S' || tag.is_ascii_lowercase());
            let there = |name| path.join(name).symlink_metadata().is_ok();
            unwatched && file.get(2..).is_some_and(there)
        }))
    }

    /// Holds the HEAD of the worktree at `path`; an error when git is moving it now.
    pub fn hold_head(&self, path: &Path) -> Result<HeldHead, String> {
        let lock = git_dir(path)?.join("HEAD.lock");
        File::create_new(&lock)
            .map_err(|e| format!("cannot make {}: {e}", lock.display()))
            .map(|_| HeldHead(lock))
    }

    /// Removes the worktree at `path` with what git ignores in it. Git refuses one that has a
    /// change that is not committed or an untracked file, or that is locked.
    pub fn remove_worktree(&self, repo: &Path, path: &Path) -> Result<(), String> {
        let args = ["worktree", "remove", "--", &path.to_string_lossy()];
        git_within(REMOVE_TIMEOUT, repo, &args, None).map(drop)
    }

    /// Brings what is known of origin's branches up to date, and with `forget` drops those that
    /// origin no longer has.
    pub fn fetch(&self, repo: &Path, forget: bool) -> Result<(), String> {
        // FETCH_HEAD may be an agent's, between its own fetch and its merge.
        let mut args = vec!["fetch", "--quiet", "--no-write-fetch-head"];
        if forget {
            args.push("--prune");
        }
        // Named here, so that `--prune` drops none but origin's branches whatever the config maps.
        args.extend(["origin", "+refs/heads/*:refs/remotes/origin/*"]);
        git_within(FETCH_TIMEOUT, repo, &args, None).map(drop)
    }

    /// Deletes the local `branch`, wherever its commits are; git refuses one that is checked out.
    pub fn delete_branch(&self, repo: &Path, branch: &str) -> Result<(), String> {
        git(repo, &["branch", "-D", "--", branch], None).map(drop)
    }

    /// The files git tracks.
    pub fn tracked(&self, repo: &Path) -> Result<Vec<String>, String> {
        Ok(lines(git(repo, &["ls-files", "-z"], None)?, '\0'))
    }

    /// The text files git tracks that have `word` in them.
    pub fn naming(&self, repo: &Path, word: &str) -> Result<Vec<String>, String> {
        // It exits 1 when none has.
        let args = ["grep", "-zlIwF", "-e", word];
        Ok(lines(git(repo, &args, Some(1))?, '\0'))
    }

    /// Those of `paths` that git ignores.
    pub fn ignored(&self, repo: &Path, paths: &[String]) -> Result<Vec<String>, String> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        // It takes `-z` with paths on its stdin only, so this reads lines.
        let mut args = vec!["check-ignore", "--"];
        args.extend(paths.iter().map(String::as_str));
        // It exits 1 when it ignores none of them.
        Ok(lines(git(repo, &args, Some(1))?, '\n'))
    }
}
