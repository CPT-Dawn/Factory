//! What `factory doctor` asks git of a checkout: its hooks, its leftovers and its files.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::process;

/// How long one git call may take.
const TIMEOUT: Duration = Duration::from_secs(5);

/// A worktree beside the main checkout, with a branch checked out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Worktree {
    pub path: PathBuf,
    pub branch: String,
    /// The commit its branch is at.
    pub head: String,
}

/// The state of a checkout; each answer says why when git can't give it.
pub trait Upkeep: Sync {
    /// Its `core.hooksPath`, if set.
    fn hooks_path(&self, repo: &Path) -> Result<Option<String>, String>;
    /// The files with a change that is not committed, untracked ones too, from the repo's top.
    fn uncommitted(&self, repo: &Path) -> Result<Vec<String>, String>;
    /// Its worktrees that have a branch checked out, the main checkout left out.
    fn worktrees(&self, repo: &Path) -> Result<Vec<Worktree>, String>;
    /// When a merge brought `commit` into the default branch, in seconds since the epoch. None
    /// when none did, a branch just cut from it included.
    fn merged(&self, repo: &Path, commit: &str) -> Result<Option<i64>, String>;
    /// The files git tracks.
    fn tracked(&self, repo: &Path) -> Result<Vec<String>, String>;
    /// Those of `paths` that git ignores.
    fn ignored(&self, repo: &Path, paths: &[String]) -> Result<Vec<String>, String>;
}

/// [`Upkeep`] through the `git` on PATH.
pub struct GitUpkeep;

/// Runs `git -C repo args`: its stdout, or none when it exits with `no`, its way to say no.
fn git(repo: &Path, args: &[&str], no: Option<i32>) -> Result<Option<String>, String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(repo)
        .args(["-c", "core.quotePath=false"])
        .args(args)
        // A look must not take the index lock to refresh stat info.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let shown = format!("git {} in {}", args[0], repo.display());
    let out = process::run(cmd, TIMEOUT).map_err(|e| format!("{shown}: {e}"))?;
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

impl Upkeep for GitUpkeep {
    fn hooks_path(&self, repo: &Path) -> Result<Option<String>, String> {
        // `config --get` exits 1 for a key that is not set.
        let path = git(repo, &["config", "--get", "core.hooksPath"], Some(1))?;
        Ok(path.map(|path| path.trim().to_owned()))
    }

    fn uncommitted(&self, repo: &Path) -> Result<Vec<String>, String> {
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

    fn worktrees(&self, repo: &Path) -> Result<Vec<Worktree>, String> {
        let listed = git(repo, &["worktree", "list", "--porcelain"], None)?.unwrap_or_default();
        let worktree = |entry: &str| {
            let field = |key: &str| entry.lines().find_map(|line| line.strip_prefix(key));
            Some(Worktree {
                path: PathBuf::from(field("worktree ")?),
                branch: field("branch refs/heads/")?.to_owned(),
                head: field("HEAD ")?.to_owned(),
            })
        };
        // The main checkout comes first.
        Ok(listed.split("\n\n").skip(1).filter_map(worktree).collect())
    }

    fn merged(&self, repo: &Path, commit: &str) -> Result<Option<i64>, String> {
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
        let Some(main) = main else {
            return Ok(None);
        };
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

    fn tracked(&self, repo: &Path) -> Result<Vec<String>, String> {
        Ok(lines(git(repo, &["ls-files", "-z"], None)?, '\0'))
    }

    fn ignored(&self, repo: &Path, paths: &[String]) -> Result<Vec<String>, String> {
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

/// An [`Upkeep`] that answers the same for every checkout, from what a test gave it.
#[derive(Default)]
pub struct FakeUpkeep {
    pub hooks_path: Option<String>,
    pub uncommitted: Vec<String>,
    pub worktrees: Vec<Worktree>,
    pub merged: Option<i64>,
    pub tracked: Vec<String>,
    pub ignored: Vec<String>,
}

impl Upkeep for FakeUpkeep {
    fn hooks_path(&self, _: &Path) -> Result<Option<String>, String> {
        Ok(self.hooks_path.clone())
    }

    fn uncommitted(&self, _: &Path) -> Result<Vec<String>, String> {
        Ok(self.uncommitted.clone())
    }

    fn worktrees(&self, _: &Path) -> Result<Vec<Worktree>, String> {
        Ok(self.worktrees.clone())
    }

    fn merged(&self, _: &Path, _: &str) -> Result<Option<i64>, String> {
        Ok(self.merged)
    }

    fn tracked(&self, _: &Path) -> Result<Vec<String>, String> {
        Ok(self.tracked.clone())
    }

    fn ignored(&self, _: &Path, paths: &[String]) -> Result<Vec<String>, String> {
        let ignored = |path: &&String| self.ignored.contains(path);
        Ok(paths.iter().filter(ignored).cloned().collect())
    }
}
