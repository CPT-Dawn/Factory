//! What `factory doctor` and the prune ask git of a checkout: its hooks, its leftovers and its
//! files. The prune also has git fetch, and delete a branch.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use factory_core::git_env;

use crate::process;

/// How long one git call may take.
const TIMEOUT: Duration = Duration::from_secs(5);

/// How long a fetch may take.
const FETCH_TIMEOUT: Duration = Duration::from_secs(60);

/// The default branch as the last fetch saw it.
const ORIGIN_MAIN: &str = "refs/remotes/origin/main";

/// A worktree beside the main checkout, with a branch checked out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Worktree {
    pub path: PathBuf,
    pub branch: String,
    /// The commit its branch is at.
    pub head: String,
}

/// A branch of a checkout, or one of its origin as the last fetch saw it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Branch {
    pub name: String,
    pub on_origin: bool,
    /// The commit it is at.
    pub head: String,
    /// When that commit was made, in seconds since the epoch.
    pub made: i64,
    /// Whether `origin/main` has that commit.
    pub in_main: bool,
    /// Whether a worktree, the main checkout included, has it checked out.
    pub checked_out: bool,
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
    /// Its local branches and its origin's.
    fn branches(&self, repo: &Path) -> Result<Vec<Branch>, String>;
    /// When the local `branch` last moved, by its reflog, in seconds since the epoch; none when
    /// the reflog has no entry.
    fn last_moved(&self, repo: &Path, branch: &str) -> Result<Option<i64>, String>;
    /// Brings what is known of origin's branches up to date, and with `forget` drops those that
    /// origin no longer has.
    fn fetch(&self, repo: &Path, forget: bool) -> Result<(), String>;
    /// Deletes the local `branch`, wherever its commits are; git refuses one that is checked out.
    fn delete_branch(&self, repo: &Path, branch: &str) -> Result<(), String>;
    /// The files git tracks.
    fn tracked(&self, repo: &Path) -> Result<Vec<String>, String>;
    /// Those of `paths` that git ignores.
    fn ignored(&self, repo: &Path, paths: &[String]) -> Result<Vec<String>, String>;
}

/// [`Upkeep`] through the `git` on PATH.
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

    fn branches(&self, repo: &Path) -> Result<Vec<Branch>, String> {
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
        let format = "--format=%(refname)%00%(objectname)%00%(committerdate:unix)%00%(symref)%00%(worktreepath)";
        let args = ["for-each-ref", format, "refs/heads", "refs/remotes/origin"];
        let branch = |line: &String| {
            let mut fields = line.split('\0');
            let mut field = || fields.next();
            let (full, head, made) = (field()?, field()?, field()?.parse().ok()?);
            let (symref, worktree) = (field()?, field()?);
            let local = full.strip_prefix("refs/heads/");
            let name = local.or_else(|| full.strip_prefix("refs/remotes/origin/"))?;
            // `origin/HEAD` and its like are another name for a branch.
            symref.is_empty().then(|| Branch {
                name: name.to_owned(),
                on_origin: local.is_none(),
                head: head.to_owned(),
                made,
                in_main: in_main.contains(full),
                checked_out: !worktree.is_empty(),
            })
        };
        Ok(lines(git(repo, &args, None)?, '\n')
            .iter()
            .filter_map(branch)
            .collect())
    }

    fn last_moved(&self, repo: &Path, branch: &str) -> Result<Option<i64>, String> {
        let name = format!("refs/heads/{branch}");
        let args = [
            "log",
            "--walk-reflogs",
            "--max-count=1",
            "--date=unix",
            "--format=%gd",
            &name,
            "--",
        ];
        let entry = git(repo, &args, None)?.unwrap_or_default();
        // `refs/heads/t1@{1766000000}`.
        let time = entry.trim_end().strip_suffix('}');
        Ok(time.and_then(|entry| entry.rsplit_once("@{")?.1.parse().ok()))
    }

    fn fetch(&self, repo: &Path, forget: bool) -> Result<(), String> {
        // FETCH_HEAD may be an agent's, between its own fetch and its merge.
        let mut args = vec!["fetch", "--quiet", "--no-write-fetch-head"];
        if forget {
            args.push("--prune");
        }
        // Named here, so that `--prune` drops none but origin's branches whatever the config maps.
        args.extend(["origin", "+refs/heads/*:refs/remotes/origin/*"]);
        git_within(FETCH_TIMEOUT, repo, &args, None).map(drop)
    }

    fn delete_branch(&self, repo: &Path, branch: &str) -> Result<(), String> {
        git(repo, &["branch", "-D", "--", branch], None).map(drop)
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
    pub branches: Vec<Branch>,
    pub last_moved: Option<i64>,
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

    fn branches(&self, _: &Path) -> Result<Vec<Branch>, String> {
        Ok(self.branches.clone())
    }

    fn last_moved(&self, _: &Path, _: &str) -> Result<Option<i64>, String> {
        Ok(self.last_moved)
    }

    fn fetch(&self, _: &Path, _: bool) -> Result<(), String> {
        Ok(())
    }

    fn delete_branch(&self, _: &Path, _: &str) -> Result<(), String> {
        Ok(())
    }

    fn tracked(&self, _: &Path) -> Result<Vec<String>, String> {
        Ok(self.tracked.clone())
    }

    fn ignored(&self, _: &Path, paths: &[String]) -> Result<Vec<String>, String> {
        let ignored = |path: &&String| self.ignored.contains(path);
        Ok(paths.iter().filter(ignored).cloned().collect())
    }
}
