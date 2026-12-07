//! The repository under review, through `git`.

use std::fmt;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use factory_core::hook::{Patch, Push, PushRef};

use crate::process;

/// How long one git command may take.
const TIMEOUT: Duration = Duration::from_secs(60);
/// How long removing a worktree may take: a built one holds gigabytes.
const REMOVE_TIMEOUT: Duration = Duration::from_secs(300);
/// How long a push may take, its repository's pre-push hook included.
const PUSH_TIMEOUT: Duration = Duration::from_secs(600);
/// How long a ref transaction may hold its locks, what it waits on to commit included.
const TRANSACTION_TIMEOUT: Duration = Duration::from_secs(120);

/// The most untracked files a staged-diff check reads, and the most bytes of them.
const UNTRACKED_LIMIT: usize = 200;
const UNTRACKED_BYTES: u64 = 16 << 20;

/// What naming a build asks of the checkout it is built from (`factory --version`).
pub trait Build {
    /// Where the directory sits in its work tree, as `git rev-parse --show-prefix` says.
    fn prefix(&self) -> Result<String, GitError>;
    /// HEAD's short id, at least 7 characters.
    fn short_head(&self) -> Result<String, GitError>;
    /// Whether anything tracked or new under `paths` differs from HEAD.
    fn edited(&self, paths: &[&str]) -> Result<bool, GitError>;
}

/// A [`Build`] that says what it is given.
#[derive(Clone, Debug, Default)]
pub struct FakeBuild {
    pub prefix: String,
    pub short_head: String,
    pub edited: bool,
}

impl Build for FakeBuild {
    fn prefix(&self) -> Result<String, GitError> {
        Ok(self.prefix.clone())
    }

    fn short_head(&self) -> Result<String, GitError> {
        Ok(self.short_head.clone())
    }

    fn edited(&self, _paths: &[&str]) -> Result<bool, GitError> {
        Ok(self.edited)
    }
}

/// A git command that failed: which one, and what it said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitError(pub String);

impl fmt::Display for GitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for GitError {}

/// What a review needs to know about the repository it runs in.
pub trait Repo {
    /// The main repository's name, the same from any of its worktrees.
    fn name(&self) -> Result<String, GitError>;
    /// The commit `rev` names; none when it names no commit.
    fn commit(&self, rev: &str) -> Result<Option<String>, GitError>;
    /// The tree of the commit `rev` names: what it holds, whatever its history; none when
    /// it names no commit.
    fn tree(&self, rev: &str) -> Result<Option<String>, GitError>;
    /// The full diff of `base...HEAD`, with `context` lines around each change. Lockfiles are
    /// left out: they show in the diff stat only.
    fn diff(&self, base: &str, context: u32) -> Result<String, GitError>;
    /// Whether the commit `rev` names is an ancestor of HEAD (or HEAD itself).
    fn is_ancestor(&self, rev: &str) -> Result<bool, GitError>;
    /// The patch of `base...head` as nothing that moves with its base shows it: no blob ids,
    /// no line numbers and no context, so the same changes on another base read the same; a
    /// binary change shows its contents.
    /// Empty when `base...head` changes nothing.
    fn patch(&self, base: &str, head: &str) -> Result<String, GitError>;
    /// The diff stat of `base...HEAD`.
    fn diff_stat(&self, base: &str) -> Result<String, GitError>;
    /// The commits of `base..HEAD`, newest first, one line each: short sha, author email, the
    /// subject's length in characters, and the subject.
    fn commits(&self, base: &str) -> Result<String, GitError>;
    /// `git diff --numstat` of `base...HEAD`: each file's added and deleted lines.
    fn numstat(&self, base: &str) -> Result<String, GitError>;
    /// The branch checked out, empty when HEAD is detached.
    fn branch(&self) -> Result<String, GitError>;
    /// Whether a local branch called `branch` exists.
    fn branch_exists(&self, branch: &str) -> Result<bool, GitError>;
    /// The top of the working tree.
    fn toplevel(&self) -> Result<PathBuf, GitError>;
    /// The git dir of this worktree, where the implementer leaves its evidence.
    fn git_dir(&self) -> Result<PathBuf, GitError>;
    /// What a commit made now would add: the staged diff; with `tracked`, every tracked change
    /// too (`commit -a`); with `added`, what `git add` of those pathspecs would stage as well,
    /// the whole tree for none, untracked files included.
    fn staged_diff(&self, tracked: bool, added: Option<&[String]>) -> Result<String, GitError>;
    /// The git dir its worktrees share, which holds their objects and refs.
    fn common_dir(&self) -> Result<PathBuf, GitError>;
    /// The commits `push` would send, oldest first, each with its patch (a merge's as a
    /// combined diff), worked out from the refs here, with no call to the remote. A branch the
    /// remote has, as its remote-tracking ref says, sends the commits that ref lacks; a new
    /// branch, and a tag, every commit that no remote-tracking ref has. A ref that names no
    /// commit sends nothing, as git refuses to push it.
    fn sent(&self, push: &Push) -> Result<Vec<Patch>, GitError>;
    /// A detached checkout of `rev` at `dir`, outside this repository, in a worktree of its
    /// own: what is done in it leaves this repository's working tree alone. Whatever an earlier
    /// checkout left at `dir` is removed first. The checkout is removed when it is dropped.
    fn checkout(&self, rev: &str, dir: &Path) -> Result<Checkout, GitError>;
    /// Forgets the worktrees whose directory is gone.
    fn prune_worktrees(&self) -> Result<(), GitError>;
    /// The URL each remote fetches from, in the order git lists the remotes; none without one.
    fn remote_urls(&self) -> Result<Vec<String>, GitError>;
}

/// A worktree of a repository, as `git worktree list` names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Worktree {
    pub path: PathBuf,
    /// The branch it has checked out; none when its HEAD is detached.
    pub branch: Option<String>,
}

/// What clearing away a merged branch asks of its repository.
pub trait Cleanup: Repo {
    /// Whether the history of the commit `rev` names has `commit`; false when either names
    /// nothing here.
    fn holds(&self, rev: &str, commit: &str) -> Result<bool, GitError>;
    /// Whether there is a remote `origin`.
    fn has_origin(&self) -> Result<bool, GitError>;
    /// Brings the remote-tracking ref of `origin`'s `branch` up to date.
    fn fetch(&self, branch: &str) -> Result<(), GitError>;
    /// The commit `branch` is at on `origin`, asked of it now; none when it has no such branch.
    fn remote_commit(&self, branch: &str) -> Result<Option<String>, GitError>;
    /// The local branches whose names start with `prefix`.
    fn branches_starting(&self, prefix: &str) -> Result<Vec<String>, GitError>;
    /// `origin`'s branches whose names start with `prefix`, asked of it now.
    fn remote_branches_starting(&self, prefix: &str) -> Result<Vec<String>, GitError>;
    /// Makes the local `branch` from `origin`'s, fetched now, with `origin`'s as its upstream.
    fn track(&self, branch: &str) -> Result<(), GitError>;
    /// Deletes `origin`'s `branch`, only while it is still at `commit`. The repository's
    /// pre-push hook runs, as on any push.
    fn delete_remote_branch(&self, branch: &str, commit: &str) -> Result<(), GitError>;
    /// Deletes the local `branch`, merged or not, only while it is still at `commit` and
    /// `checked_out`, asked while git holds the branch's lock for the deletion, says no worktree
    /// has it checked out (git would delete it all the same): whether it was deleted. One the
    /// caller stops before telling git is not. With it goes in, at once, the tip
    /// [`Cleanup::kept_tip`] says, until [`Cleanup::restore_branch`] or
    /// [`Cleanup::forget_tip`]; its config stays for [`Cleanup::forget_branch`].
    fn delete_branch(
        &self,
        branch: &str,
        commit: &str,
        checked_out: &mut dyn FnMut() -> Result<bool, GitError>,
    ) -> Result<bool, GitError>;
    /// The commit the local `branch` was at when [`Cleanup::delete_branch`] deleted it, while
    /// that is kept; none once it is not.
    fn kept_tip(&self, branch: &str) -> Result<Option<String>, GitError>;
    /// Makes the local `branch` again at `tip`, the one kept of it, only while there is no such
    /// branch; the tip is no longer kept with it.
    fn restore_branch(&self, branch: &str, tip: &str) -> Result<(), GitError>;
    /// Stops keeping the tip of the deleted `branch`, while it is `tip`.
    fn forget_tip(&self, branch: &str, tip: &str) -> Result<(), GitError>;
    /// Drops the config of the local `branch` (its upstream and such), as `git branch -d` does.
    fn forget_branch(&self, branch: &str);
    /// Every worktree of the repository, the main one first.
    fn worktrees(&self) -> Result<Vec<Worktree>, GitError>;
    /// Whether this working tree has changes to tracked files, staged or not.
    fn tracked_changes(&self) -> Result<bool, GitError>;
    /// The repositories nested in this working tree that git ignores, by their path in it:
    /// what removing the worktree would take with its ignored files.
    fn ignored_repositories(&self) -> Result<Vec<PathBuf>, GitError>;
    /// Removes the worktree at `dir`, its ignored files with it (a repository nested in an
    /// ignored folder too: the caller asks after those first), and nothing else: no `--force`, so
    /// git refuses a locked one, one with uncommitted changes, untracked files, a submodule or a
    /// nested repository not ignored.
    fn remove_checkout(&self, dir: &Path) -> Result<(), GitError>;
    /// The names this working tree's HEAD moved from and to on each checkout its reflog keeps,
    /// newest first: branches mostly, a commit's id where it was detached.
    fn visited_branches(&self) -> Result<Vec<String>, GitError>;
    /// Notes, for as long as it is to be deleted, that `ticket` at `commit` is a branch of the
    /// tickets of the lead on `lead`.
    fn note_ticket(&self, lead: &str, ticket: &str, commit: &str) -> Result<(), GitError>;
    /// The branches noted as the tickets of the lead on `lead`.
    fn noted_tickets(&self, lead: &str) -> Result<Vec<String>, GitError>;
    /// Drops the note of `ticket` as a branch of the lead on `lead`'s tickets, the ref
    /// [`ticket_note`] names.
    fn forget_ticket(&self, lead: &str, ticket: &str) -> Result<(), GitError>;
}

/// Opens the repository at a directory: how an adapter handed only a directory reaches it.
pub trait Repos: fmt::Debug + Send + Sync {
    fn at(&self, dir: &Path) -> Box<dyn Repo>;
}

/// The repositories the `git` on PATH finds.
#[derive(Clone, Copy, Debug, Default)]
pub struct Git;

impl Repos for Git {
    fn at(&self, dir: &Path) -> Box<dyn Repo> {
        Box::new(GitRepo::at(dir))
    }
}

/// The repository at a directory, through the `git` on PATH.
#[derive(Clone, Debug)]
pub struct GitRepo {
    dir: PathBuf,
    /// `GIT_DIR` and `GIT_WORK_TREE` for every call, when the repository is not found from `dir`.
    git_dir: Option<PathBuf>,
    work_tree: Option<PathBuf>,
    /// The most any call that has no longer timeout of its own is given, when under the usual.
    patience: Option<Duration>,
    /// Whether the repository is found from `dir` whatever this process inherited: none of the
    /// variables that say where a repository is ([`factory_core::git_env`]) reach git.
    from_dir: bool,
}

impl GitRepo {
    pub fn at(dir: &Path) -> GitRepo {
        GitRepo {
            dir: dir.to_owned(),
            git_dir: None,
            work_tree: None,
            patience: None,
            from_dir: false,
        }
    }

    /// The same repository, found from its directory alone: a process a git hook started (the
    /// pre-push verify, and the build it runs) inherits `GIT_DIR` and its kin, which would make
    /// git take the directory for the top of the work tree. Configuration given on git's command
    /// line (`GIT_CONFIG_COUNT`) still reaches it.
    pub fn found_from_dir(mut self) -> GitRepo {
        self.from_dir = true;
        self
    }

    /// The same repository, each call it makes with the usual timeout given at most `patience`.
    pub fn within(mut self, patience: Duration) -> GitRepo {
        self.patience = Some(patience);
        self
    }

    /// The repository at `git_dir` and the working tree at `work_tree`, as git's `--git-dir`
    /// and `--work-tree` set them, each when given.
    pub fn pointed_at(mut self, git_dir: Option<PathBuf>, work_tree: Option<PathBuf>) -> GitRepo {
        self.git_dir = git_dir;
        self.work_tree = work_tree;
        self
    }

    /// The URL of the remote `origin`; none when there is no such remote.
    pub fn origin_url(&self) -> Option<String> {
        self.git(&["remote", "get-url", "origin"])
            .ok()
            .map(|url| url.trim().to_owned())
            .filter(|url| !url.is_empty())
    }

    /// The branch each worktree of the repository has checked out (none for a detached one),
    /// this one among them.
    pub fn worktree_branches(&self) -> Result<Vec<String>, GitError> {
        Ok(self
            .worktrees()?
            .into_iter()
            .filter_map(|worktree| worktree.branch)
            .collect())
    }

    /// Runs git to its end, whatever its exit status.
    fn output(&self, args: &[&str]) -> Result<Output, GitError> {
        let timeout = self
            .patience
            .map_or(TIMEOUT, |patience| patience.min(TIMEOUT));
        self.output_within(args, timeout)
    }

    /// git with `args`, run in this repository, its stdout and stderr piped.
    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new("git");
        if self.from_dir {
            for name in factory_core::git_env::REPO_LOCATION {
                cmd.env_remove(name);
            }
        }
        cmd.args(args)
            .current_dir(&self.dir)
            // A hook runs on every tool call; it must not take the index lock to refresh stat info.
            .env("GIT_OPTIONAL_LOCKS", "0")
            // No one is there to type a password: a remote that asks for one fails at once.
            .env("GIT_TERMINAL_PROMPT", "0")
            .envs(self.git_dir.iter().map(|dir| ("GIT_DIR", dir)))
            .envs(self.work_tree.iter().map(|dir| ("GIT_WORK_TREE", dir)))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }

    fn output_within(&self, args: &[&str], timeout: Duration) -> Result<Output, GitError> {
        process::run(self.command(args), timeout)
            .map_err(|e| GitError(format!("git {}: {e}", args.join(" "))))
    }

    /// Makes `updates` (`git update-ref --stdin` commands) as one transaction, committed only
    /// when `go`, asked while git holds the locks of their refs, says so: whether it was. git
    /// aborts one it is not told to commit, as when the caller stops first.
    fn ref_transaction(
        &self,
        updates: &str,
        go: &mut dyn FnMut() -> Result<bool, GitError>,
    ) -> Result<bool, GitError> {
        let args = ["update-ref", "--stdin"];
        let mut cmd = self.command(&args);
        cmd.stdin(Stdio::piped());
        let (talked, output) =
            process::run_talking(cmd, TRANSACTION_TIMEOUT, |child| talk(child, updates, go))
                .map_err(|e| GitError(format!("git {}: {e}", args.join(" "))))?;
        match talked {
            Ok(committed) => Ok(committed),
            Err(Some(refused)) => Err(refused),
            Err(None) => Err(failed(&args, &output)),
        }
    }

    /// Runs git, allowing it `timeout`, and fails when it exits non-zero.
    fn done_within(&self, args: &[&str], timeout: Duration) -> Result<(), GitError> {
        let output = self.output_within(args, timeout)?;
        if !output.status.success() {
            return Err(failed(args, &output));
        }
        Ok(())
    }

    /// The object `rev` names, full; none when it names none.
    fn object(&self, rev: &str) -> Result<Option<String>, GitError> {
        let args = ["rev-parse", "-q", "--verify", rev];
        let output = self.output(&args)?;
        match output.status.code() {
            Some(0) => Ok(Some(
                String::from_utf8_lossy(&output.stdout)
                    .trim_end()
                    .to_owned(),
            )),
            // `--verify -q` exits 1, silently, for a rev that names no object.
            Some(1) => Ok(None),
            _ => Err(failed(&args, &output)),
        }
    }

    /// Runs git and returns its stdout, failing when it exits non-zero.
    fn git(&self, args: &[&str]) -> Result<String, GitError> {
        let output = self.output(args)?;
        if !output.status.success() {
            return Err(failed(args, &output));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

impl GitRepo {
    /// Removes the worktree at `dir` and whatever is left of the directory, and forgets it.
    /// Nothing to remove is not a failure.
    fn remove_worktree(&self, dir: &Path) {
        if let Some(path) = dir.to_str() {
            let _ = self.output(&["worktree", "remove", "--force", "--force", path]);
        }
        let _ = fs::remove_dir_all(dir);
        let _ = self.prune_worktrees();
    }
}

/// A throwaway checkout, from [`Repo::checkout`]: removed, worktree and directory, when
/// dropped, however the work in it ended.
pub struct Checkout {
    dir: PathBuf,
    remove: Box<dyn Fn(&Path) + Send + Sync>,
}

impl Checkout {
    /// The checkout at `dir`, which `remove` removes when it is dropped.
    pub fn new(dir: PathBuf, remove: Box<dyn Fn(&Path) + Send + Sync>) -> Checkout {
        Checkout { dir, remove }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

impl fmt::Debug for Checkout {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Checkout").field("dir", &self.dir).finish()
    }
}

impl Drop for Checkout {
    fn drop(&mut self) {
        (self.remove)(&self.dir);
    }
}

/// The branches `refs`, one full ref name a line, names under `refs/heads/` that start with
/// `prefix`.
fn named_starting(refs: &str, prefix: &str) -> Vec<String> {
    refs.lines()
        .filter_map(|name| name.strip_prefix("refs/heads/"))
        .filter(|name| name.starts_with(prefix))
        .map(str::to_owned)
        .collect()
}

/// Where [`Cleanup::delete_branch`] keeps the tip of the local `branch` it deleted.
pub fn kept_tip_ref(branch: &str) -> String {
    format!("refs/factory/deleted/{branch}")
}

/// Whether `dir` is a repository's git folder, as git itself tells one: a `HEAD` git takes, and
/// `objects` and `refs` folders.
fn is_git_dir(dir: &Path) -> bool {
    dir.join("objects").is_dir() && dir.join("refs").is_dir() && is_head(&dir.join("HEAD"))
}

/// Whether `head` is a HEAD as git takes one: a link into `refs/`, or a file that names a ref
/// there (`ref: refs/…`) or an object id.
fn is_head(head: &Path) -> bool {
    if let Ok(to) = fs::read_link(head) {
        // A link to a ref, not to the `refs` folder itself.
        return to
            .to_str()
            .and_then(|to| to.strip_prefix("refs/"))
            .is_some_and(|name| !name.is_empty());
    }
    if !head.is_file() {
        return false;
    }
    let Ok(said) = fs::read(head) else {
        return false;
    };
    let said = String::from_utf8_lossy(&said);
    let said = said.trim_end();
    said.strip_prefix("ref:")
        .is_some_and(|to| to.trim_start().starts_with("refs/"))
        || (matches!(said.len(), 40 | 64) && said.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Leads a `git update-ref --stdin` transaction of `updates` through to its commit, when `go`
/// says so once git has locked its refs, or its abort: whether it was committed. An error of
/// `go` is handed back; none for git stopping, or saying what it should not, on the way.
fn talk(
    child: &mut Child,
    updates: &str,
    go: &mut dyn FnMut() -> Result<bool, GitError>,
) -> Result<bool, Option<GitError>> {
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return Err(None);
    };
    let mut said = BufReader::new(stdout).lines();
    let mut hear = |want: &str| match said.next() {
        Some(Ok(line)) if line == want => Ok(()),
        _ => Err(None),
    };
    let mut tell = |what: &str| {
        stdin
            .write_all(what.as_bytes())
            .and_then(|()| stdin.flush())
            .map_err(|_| None)
    };
    tell(&format!("start\n{updates}prepare\n"))?;
    hear("start: ok")?;
    hear("prepare: ok")?;
    let commit = go().map_err(Some)?;
    let verb = if commit { "commit" } else { "abort" };
    tell(&format!("{verb}\n"))?;
    hear(&format!("{verb}: ok"))?;
    Ok(commit)
}

/// The error a git command that exited non-zero is: its first stderr line.
fn failed(args: &[&str], output: &Output) -> GitError {
    let stderr = String::from_utf8_lossy(&output.stderr);
    GitError(format!(
        "git {} failed: {}",
        args.join(" "),
        stderr.lines().next().unwrap_or_default()
    ))
}

impl Build for GitRepo {
    fn prefix(&self) -> Result<String, GitError> {
        Ok(self.git(&["rev-parse", "--show-prefix"])?.trim().to_owned())
    }

    fn short_head(&self) -> Result<String, GitError> {
        Ok(self
            .git(&["rev-parse", "--short=7", "HEAD"])?
            .trim()
            .to_owned())
    }

    fn edited(&self, paths: &[&str]) -> Result<bool, GitError> {
        let mut args = vec!["status", "--porcelain", "--"];
        args.extend(paths);
        Ok(!self.git(&args)?.trim().is_empty())
    }
}

impl Repo for GitRepo {
    fn checkout(&self, rev: &str, dir: &Path) -> Result<Checkout, GitError> {
        let path = dir
            .to_str()
            .ok_or_else(|| GitError(format!("{} is not UTF-8", dir.display())))?;
        self.remove_worktree(dir);
        if let Some(parent) = dir.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| GitError(format!("cannot create {}: {e}", parent.display())))?;
        }
        let repo = self.clone();
        let checkout = Checkout::new(
            dir.to_owned(),
            Box::new(move |dir| repo.remove_worktree(dir)),
        );
        self.git(&["worktree", "add", "--detach", "--quiet", path, rev])?;
        Ok(checkout)
    }

    fn prune_worktrees(&self) -> Result<(), GitError> {
        self.git(&["worktree", "prune"]).map(drop)
    }

    fn remote_urls(&self) -> Result<Vec<String>, GitError> {
        Ok(self
            .git(&["remote", "-v"])?
            .lines()
            .filter_map(|line| line.split_once('\t')?.1.strip_suffix(" (fetch)"))
            .map(str::to_owned)
            .collect())
    }

    fn name(&self) -> Result<String, GitError> {
        let common = self.common_dir()?;
        common
            .parent()
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy().into_owned())
            .ok_or_else(|| GitError(format!("no repository name in {}", common.display())))
    }

    fn commit(&self, rev: &str) -> Result<Option<String>, GitError> {
        self.object(&format!("{rev}^{{commit}}"))
    }

    fn tree(&self, rev: &str) -> Result<Option<String>, GitError> {
        self.object(&format!("{rev}^{{commit}}^{{tree}}"))
    }

    fn diff(&self, base: &str, context: u32) -> Result<String, GitError> {
        self.git(&[
            "diff",
            "--no-color",
            "--no-ext-diff",
            &format!("-U{context}"),
            &format!("{base}...HEAD"),
            "--",
            ":/",
            ":(exclude,glob)**/bun.lock",
            ":(exclude,glob)**/bun.lockb",
            ":(exclude,glob)**/package-lock.json",
            ":(exclude,glob)**/pnpm-lock.yaml",
            ":(exclude,glob)**/yarn.lock",
            ":(exclude,glob)**/Cargo.lock",
        ])
    }

    fn patch(&self, base: &str, head: &str) -> Result<String, GitError> {
        let diff = self.git(&[
            "diff",
            "--no-color",
            "--no-ext-diff",
            "-U0",
            // A binary change shows its contents, not only that the file differs.
            "--binary",
            &format!("{base}...{head}"),
            "--",
        ])?;
        Ok(diff
            .lines()
            .filter(|line| !line.starts_with("index "))
            .map(|line| if line.starts_with("@@ ") { "@@" } else { line })
            .collect::<Vec<_>>()
            .join("\n"))
    }

    fn diff_stat(&self, base: &str) -> Result<String, GitError> {
        self.git(&[
            "diff",
            "--no-color",
            "--stat=160",
            &format!("{base}...HEAD"),
        ])
    }

    fn numstat(&self, base: &str) -> Result<String, GitError> {
        self.git(&[
            "diff",
            "--no-color",
            "--no-renames",
            "--numstat",
            &format!("{base}...HEAD"),
        ])
    }

    fn branch(&self) -> Result<String, GitError> {
        Ok(self
            .git(&["branch", "--show-current"])?
            .trim_end()
            .to_owned())
    }

    fn is_ancestor(&self, rev: &str) -> Result<bool, GitError> {
        let args = ["merge-base", "--is-ancestor", rev, HEAD];
        let output = self.output(&args)?;
        match output.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(failed(&args, &output)),
        }
    }

    fn commits(&self, base: &str) -> Result<String, GitError> {
        let log = self.git(&[
            "log",
            "--no-color",
            "--format=%h%x1f%ae%x1f%s",
            &format!("{base}..HEAD"),
        ])?;
        Ok(log
            .lines()
            .filter_map(|line| {
                let mut fields = line.splitn(3, '\x1f');
                let (sha, email, subject) = (fields.next()?, fields.next()?, fields.next()?);
                Some(format!(
                    "{sha} {email} {} {subject}\n",
                    subject.chars().count()
                ))
            })
            .collect())
    }

    fn branch_exists(&self, branch: &str) -> Result<bool, GitError> {
        let args = [
            "rev-parse",
            "-q",
            "--verify",
            &format!("refs/heads/{branch}"),
        ];
        let output = self.output(&args)?;
        match output.status.code() {
            Some(0) => Ok(true),
            // `--verify -q` exits 1, silently, for a ref that doesn't exist.
            Some(1) => Ok(false),
            _ => Err(failed(&args, &output)),
        }
    }

    fn toplevel(&self) -> Result<PathBuf, GitError> {
        let top = self.git(&["rev-parse", "--show-toplevel"])?;
        Ok(PathBuf::from(top.trim_end()))
    }

    fn git_dir(&self) -> Result<PathBuf, GitError> {
        let dir = self.git(&["rev-parse", "--absolute-git-dir"])?;
        Ok(PathBuf::from(dir.trim_end()))
    }

    fn common_dir(&self) -> Result<PathBuf, GitError> {
        let dir = self.git(&["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
        Ok(PathBuf::from(dir.trim_end()))
    }

    fn sent(&self, push: &Push) -> Result<Vec<Patch>, GitError> {
        self.sent_commits(push)
    }

    fn staged_diff(&self, tracked: bool, added: Option<&[String]>) -> Result<String, GitError> {
        // What a commit made now takes: the index, or with `tracked` every tracked file as it is
        // in the working tree. An earlier `git add` puts its paths' working tree in the index
        // too, untracked files included.
        let all = [String::from(":/")];
        // Declared before the jobs that may borrow it.
        let empty_tree: String;
        let spec = added.map(|paths| if paths.is_empty() { &all[..] } else { paths });
        let mut jobs: Vec<Vec<&str>> = vec![if tracked {
            vec![HEAD]
        } else {
            vec!["--cached"]
        }];
        if let (Some(spec), false) = (spec, tracked) {
            jobs.push([&[HEAD, "--"][..], &as_strs(spec)].concat());
        }
        let mut jobs: Vec<Vec<&str>> = jobs
            .into_iter()
            .map(|job| [&["diff", "--no-color", "--no-ext-diff"][..], &job].concat())
            .collect();
        if let Some(spec) = spec {
            let listing = [
                "ls-files",
                "--others",
                "--exclude-standard",
                "-z",
                "--full-name",
                "--",
            ];
            jobs.push([&listing[..], &as_strs(spec)].concat());
            // The listing names files from the top of the working tree.
            jobs.push(vec!["rev-parse", "--show-toplevel"]);
        }
        // A hook runs on every tool call: the git calls run side by side.
        let mut outputs = self.all(&jobs)?;
        // Where a diff job names what it compares with, after its three options.
        const AGAINST: usize = 3;
        let against_head = |job: &Vec<&str>| job.get(AGAINST) == Some(&HEAD);
        if jobs
            .iter()
            .zip(&outputs)
            .any(|(job, out)| against_head(job) && !out.status.success())
            && self.commit(HEAD)?.is_none()
        {
            // Before the first commit, what is tracked is all new.
            empty_tree = self.git(&["hash-object", "-t", "tree", "/dev/null"])?;
            let empty = empty_tree.trim_end();
            for (job, out) in jobs.iter_mut().zip(outputs.iter_mut()) {
                if against_head(job) {
                    job[AGAINST] = empty;
                    *out = self.output(job)?;
                }
            }
        }
        let mut text = String::new();
        let mut untracked = None;
        let mut top = None;
        for (job, out) in jobs.iter().zip(&outputs) {
            if !out.status.success() {
                return Err(failed(job, out));
            }
            let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
            match job[0] {
                "ls-files" => untracked = Some(stdout),
                "rev-parse" => top = Some(PathBuf::from(stdout.trim_end())),
                _ => text.push_str(&stdout),
            }
        }
        if let (Some(listing), Some(top)) = (untracked, top) {
            untracked_diff(&top, &listing, &mut text)?;
        }
        Ok(text)
    }
}

/// What the staged diff compares with; before the first commit, the empty tree takes its place.
const HEAD: &str = "HEAD";

fn as_strs(strings: &[String]) -> Vec<&str> {
    strings.iter().map(String::as_str).collect()
}

impl GitRepo {
    /// Runs each git command to its end, side by side, in order of `jobs`.
    fn all(&self, jobs: &[Vec<&str>]) -> Result<Vec<Output>, GitError> {
        std::thread::scope(|scope| {
            let running: Vec<_> = jobs
                .iter()
                .map(|job| scope.spawn(move || self.output(job)))
                .collect();
            running
                .into_iter()
                .map(|run| {
                    run.join()
                        .unwrap_or_else(|_| Err(GitError("a git call panicked".to_owned())))
                })
                .collect()
        })
    }
}

impl GitRepo {
    fn sent_commits(&self, push: &Push) -> Result<Vec<Patch>, GitError> {
        let mut sent: Vec<Patch> = Vec::new();
        for (src, dst) in self.updates(push)? {
            // Git refuses to push a ref that names no commit, so it sends nothing. A commit made
            // earlier in the same line is checked as a commit.
            let Some(local) = self.commit(&src)? else {
                continue;
            };
            let remote = match self.remote_branch(push.remote.as_deref(), &src, dst.as_deref())? {
                Some(remote) => vec![local, format!("^{remote}")],
                None => vec![local, "--not".to_owned(), "--remotes".to_owned()],
            };
            let mut args = vec![
                "log",
                "--reverse",
                "-p",
                "--cc",
                "--no-color",
                "--no-ext-diff",
                "--format=%x00%h",
            ];
            args.extend(as_strs(&remote));
            for chunk in self.git(&args)?.split('\0').skip(1) {
                let (commit, diff) = chunk.split_once('\n').unwrap_or((chunk, ""));
                // Two updates can send the same commit.
                if !sent.iter().any(|patch| patch.commit == commit) {
                    sent.push(Patch {
                        commit: commit.to_owned(),
                        diff: diff.to_owned(),
                    });
                }
            }
        }
        Ok(sent)
    }

    /// Each ref the push updates: what it sends, and the remote ref it goes to when the line
    /// names one.
    fn updates(&self, push: &Push) -> Result<Vec<(String, Option<String>)>, GitError> {
        let mut updates = Vec::new();
        for pushed in &push.refs {
            match pushed {
                PushRef::Current => updates.push((HEAD.to_owned(), None)),
                PushRef::Ref { src, dst } => updates.push((src.clone(), dst.clone())),
                PushRef::Branches | PushRef::Tags => {
                    let under = if *pushed == PushRef::Branches {
                        "refs/heads"
                    } else {
                        "refs/tags"
                    };
                    // A tag goes to the remote under its own name, which no remote-tracking ref
                    // follows.
                    let format = "--format=%(refname)%00%(*objecttype)%(objecttype)";
                    for line in self.git(&["for-each-ref", format, under])?.lines() {
                        let (name, kind) = line.split_once('\0').unwrap_or((line, ""));
                        // A tag of a tree or blob sends no commit.
                        if kind.starts_with("commit") {
                            let dst = (*pushed == PushRef::Tags).then(|| name.to_owned());
                            updates.push((name.to_owned(), dst));
                        }
                    }
                }
            }
        }
        Ok(updates)
    }

    /// The remote-tracking commit of the branch an update of `src` (to `dst` when named)
    /// goes to on `remote`: none for a branch the remote does not have, or a ref that is no
    /// branch.
    fn remote_branch(
        &self,
        remote: Option<&str>,
        src: &str,
        dst: Option<&str>,
    ) -> Result<Option<String>, GitError> {
        let branch = match dst {
            Some(dst) if dst.starts_with("refs/") && !dst.starts_with("refs/heads/") => {
                return Ok(None);
            }
            Some(dst) => dst.trim_start_matches("refs/heads/").to_owned(),
            None => {
                let full = self.output(&["rev-parse", "--symbolic-full-name", src])?;
                let full = String::from_utf8_lossy(&full.stdout);
                match full.trim().strip_prefix("refs/heads/") {
                    Some(branch) => branch.to_owned(),
                    None => return Ok(None),
                }
            }
        };
        // With no remote named, the branch's push ref says where it goes, else origin.
        let remote = match remote {
            Some(remote) => remote,
            None => {
                if dst.is_none() {
                    // A branch with nowhere to push to fails here; origin is where git push goes then.
                    let pushes_to = format!("{branch}@{{push}}");
                    if let Ok(Some(commit)) = self.commit(&pushes_to) {
                        return Ok(Some(commit));
                    }
                }
                "origin"
            }
        };
        self.commit(&format!("refs/remotes/{remote}/{branch}"))
    }
}

/// Appends the untracked files `ls-files -z --full-name` listed under `top` as the diff
/// `git add` would stage: each file's lines added, a symlink's target as its content.
fn untracked_diff(top: &Path, listing: &str, text: &mut String) -> Result<(), GitError> {
    // A nested repository is listed with a trailing slash; `git add` stages no content of it.
    let files: Vec<&str> = listing
        .split('\0')
        .filter(|file| !file.is_empty() && !file.ends_with('/'))
        .collect();
    if files.len() > UNTRACKED_LIMIT {
        return Err(GitError(format!(
            "{} untracked files are to be added, more than the {UNTRACKED_LIMIT} it checks",
            files.len()
        )));
    }
    let mut read = 0;
    for file in files {
        let path = top.join(file);
        let unreadable = |e: std::io::Error| GitError(format!("cannot read {file}: {e}"));
        let content = match std::fs::symlink_metadata(&path).map_err(unreadable)? {
            meta if meta.file_type().is_symlink() => std::fs::read_link(&path)
                .map_err(unreadable)?
                .to_string_lossy()
                .into_owned(),
            meta if meta.len() + read > UNTRACKED_BYTES => {
                return Err(GitError(format!(
                    "the untracked files to be added hold more than the {UNTRACKED_BYTES} bytes it checks"
                )));
            }
            _ => String::from_utf8_lossy(&std::fs::read(&path).map_err(unreadable)?).into_owned(),
        };
        read += content.len() as u64;
        text.push_str(&format!(
            "diff --git a/{file} b/{file}\nnew file mode 100644\n--- /dev/null\n+++ b/{file}\n@@ -0,0 +1 @@\n"
        ));
        for line in content.lines() {
            text.push('+');
            text.push_str(line);
            text.push('\n');
        }
    }
    Ok(())
}

impl Cleanup for GitRepo {
    fn holds(&self, rev: &str, commit: &str) -> Result<bool, GitError> {
        let args = ["merge-base", "--is-ancestor", commit, rev];
        // A name that is nothing here exits 128, as any other failure does: asked first.
        if self.commit(rev)?.is_none() || self.commit(commit)?.is_none() {
            return Ok(false);
        }
        let output = self.output(&args)?;
        match output.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(failed(&args, &output)),
        }
    }

    fn has_origin(&self) -> Result<bool, GitError> {
        Ok(self.git(&["remote"])?.lines().any(|name| name == "origin"))
    }

    fn fetch(&self, branch: &str) -> Result<(), GitError> {
        let refspec = format!("+refs/heads/{branch}:refs/remotes/origin/{branch}");
        self.git(&["fetch", "--quiet", "--no-tags", "origin", &refspec])
            .map(drop)
    }

    fn remote_commit(&self, branch: &str) -> Result<Option<String>, GitError> {
        let name = format!("refs/heads/{branch}");
        let listed = self.git(&["ls-remote", "origin", &name])?;
        Ok(listed.lines().find_map(|line| {
            let (commit, listed) = line.split_once('\t')?;
            (listed == name).then(|| commit.to_owned())
        }))
    }

    fn branches_starting(&self, prefix: &str) -> Result<Vec<String>, GitError> {
        let pattern = format!("refs/heads/{prefix}*");
        let listed = self.git(&["for-each-ref", "--format=%(refname)", &pattern])?;
        Ok(named_starting(&listed, prefix))
    }

    fn remote_branches_starting(&self, prefix: &str) -> Result<Vec<String>, GitError> {
        let pattern = format!("refs/heads/{prefix}*");
        let listed = self.git(&["ls-remote", "--heads", "origin", &pattern])?;
        let refs: String = listed
            .lines()
            .filter_map(|line| line.split_once('\t').map(|(_, name)| format!("{name}\n")))
            .collect();
        Ok(named_starting(&refs, prefix))
    }

    fn track(&self, branch: &str) -> Result<(), GitError> {
        self.fetch(branch)?;
        let upstream = format!("refs/remotes/origin/{branch}");
        self.git(&["branch", "--quiet", "--track", branch, &upstream])
            .map(drop)
    }

    fn delete_remote_branch(&self, branch: &str, commit: &str) -> Result<(), GitError> {
        let name = format!("refs/heads/{branch}");
        let lease = format!("--force-with-lease={name}:{commit}");
        let refspec = format!(":{name}");
        self.done_within(
            &["push", "--quiet", &lease, "origin", &refspec],
            PUSH_TIMEOUT,
        )
    }

    fn delete_branch(
        &self,
        branch: &str,
        commit: &str,
        checked_out: &mut dyn FnMut() -> Result<bool, GitError>,
    ) -> Result<bool, GitError> {
        let delete = format!(
            "update {tip} {commit}\ndelete refs/heads/{branch} {commit}\n",
            tip = kept_tip_ref(branch)
        );
        self.ref_transaction(&delete, &mut || checked_out().map(|taken| !taken))
    }

    fn kept_tip(&self, branch: &str) -> Result<Option<String>, GitError> {
        self.commit(&kept_tip_ref(branch))
    }

    fn restore_branch(&self, branch: &str, tip: &str) -> Result<(), GitError> {
        // `create`: made only where there is no such ref.
        let restore = format!(
            "create refs/heads/{branch} {tip}\ndelete {kept} {tip}\n",
            kept = kept_tip_ref(branch)
        );
        match self.ref_transaction(&restore, &mut || Ok(true))? {
            true => Ok(()),
            false => Err(GitError("git update-ref --stdin: not committed".to_owned())),
        }
    }

    fn forget_tip(&self, branch: &str, tip: &str) -> Result<(), GitError> {
        self.git(&["update-ref", "-d", &kept_tip_ref(branch), tip])
            .map(drop)
    }

    fn forget_branch(&self, branch: &str) {
        // A branch with none has no section to remove, and a section left behind harms nothing.
        let _ = self.git(&["config", "--remove-section", &format!("branch.{branch}")]);
    }

    fn worktrees(&self) -> Result<Vec<Worktree>, GitError> {
        let listed = self.git(&["worktree", "list", "--porcelain"])?;
        let mut worktrees: Vec<Worktree> = Vec::new();
        for line in listed.lines() {
            if let Some(path) = line.strip_prefix("worktree ") {
                worktrees.push(Worktree {
                    path: PathBuf::from(path),
                    branch: None,
                });
            } else if let Some(branch) = line.strip_prefix("branch refs/heads/")
                && let Some(worktree) = worktrees.last_mut()
            {
                worktree.branch = Some(branch.to_owned());
            }
        }
        Ok(worktrees)
    }

    fn tracked_changes(&self) -> Result<bool, GitError> {
        let status = self.git(&[
            "status",
            "--porcelain",
            "--untracked-files=no",
            "--ignore-submodules=none",
        ])?;
        Ok(!status.trim().is_empty())
    }

    fn ignored_repositories(&self) -> Result<Vec<PathBuf>, GitError> {
        // Without `--directory` git lists each ignored file, and stops at a repository with a
        // working tree, which it lists as a folder: the one kind of entry that ends in a slash.
        // A bare one it lists file by file: a folder of them that is a repository is one.
        let listed = self.git(&[
            "ls-files",
            "-z",
            "--others",
            "--ignored",
            "--exclude-standard",
        ])?;
        let mut found = Vec::new();
        let mut looked = std::collections::BTreeSet::new();
        for entry in listed.split('\0').filter(|entry| !entry.is_empty()) {
            if let Some(nested) = entry.strip_suffix('/') {
                found.push(PathBuf::from(nested));
                continue;
            }
            for folder in Path::new(entry).ancestors().skip(1) {
                if folder.as_os_str().is_empty() || !looked.insert(folder.to_owned()) {
                    break;
                }
                if is_git_dir(&self.dir.join(folder)) {
                    found.push(folder.to_owned());
                }
            }
        }
        found.sort();
        found.dedup();
        Ok(found)
    }

    fn remove_checkout(&self, dir: &Path) -> Result<(), GitError> {
        let path = dir
            .to_str()
            .ok_or_else(|| GitError(format!("{} is not UTF-8", dir.display())))?;
        self.done_within(&["worktree", "remove", path], REMOVE_TIMEOUT)
    }

    fn visited_branches(&self) -> Result<Vec<String>, GitError> {
        let logged = self.git(&["reflog", "show", "--format=%gs", "HEAD", "--"])?;
        Ok(checkouts_in(&logged))
    }

    fn note_ticket(&self, lead: &str, ticket: &str, commit: &str) -> Result<(), GitError> {
        self.git(&["update-ref", &ticket_note(lead, ticket), commit])
            .map(drop)
    }

    fn noted_tickets(&self, lead: &str) -> Result<Vec<String>, GitError> {
        let notes = ticket_notes(lead);
        let listed = self.git(&["for-each-ref", "--format=%(refname)", &notes])?;
        Ok(listed
            .lines()
            .filter_map(|name| name.strip_prefix(&notes))
            .map(str::to_owned)
            .collect())
    }

    fn forget_ticket(&self, lead: &str, ticket: &str) -> Result<(), GitError> {
        self.git(&["update-ref", "-d", &ticket_note(lead, ticket)])
            .map(drop)
    }
}

/// Where the notes of the branches of the tickets of the lead on `lead` are kept.
fn ticket_notes(lead: &str) -> String {
    format!("refs/factory/tickets/{lead}/")
}

/// The ref that notes `ticket` as a branch of the tickets of the lead on `lead`.
pub fn ticket_note(lead: &str, ticket: &str) -> String {
    format!("{}{ticket}", ticket_notes(lead))
}

/// The names a reflog's `checkout: moving from <from> to <to>` lines name, in order.
fn checkouts_in(reflog: &str) -> Vec<String> {
    reflog
        .lines()
        .filter_map(|line| line.strip_prefix("checkout: moving from "))
        .filter_map(|moved| moved.split_once(" to "))
        .flat_map(|(from, to)| [from.to_owned(), to.to_owned()])
        .collect()
}

/// A repository held in memory, for tests of code that reads one.
#[derive(Clone, Debug, Default)]
pub struct FakeRepo {
    pub name: String,
    /// Each known rev and the commit it names.
    pub revs: Vec<(String, String)>,
    /// Each known rev and the tree of its commit.
    pub trees: Vec<(String, String)>,
    pub diff: String,
    /// Each (base, head) pair and the patch of `base...head`; empty for any other.
    pub patches: Vec<(String, String, String)>,
    pub diff_stat: String,
    /// The revs that are ancestors of HEAD.
    pub ancestors: Vec<String>,
    pub commits: String,
    pub numstat: String,
    /// The branch checked out.
    pub branch: String,
    /// The local branches that exist.
    pub branches: Vec<String>,
    pub toplevel: PathBuf,
    pub git_dir: PathBuf,
    pub staged_diff: String,
    /// What any push sends.
    pub sent: Vec<Patch>,
    pub common_dir: PathBuf,
    /// The checkouts made and not yet dropped, by directory; each is an empty directory.
    pub checkouts: Arc<Mutex<Vec<PathBuf>>>,
    /// Each (rev, commit) pair where the history of `rev` has `commit`.
    pub held: Vec<(String, String)>,
    /// The branches `origin` has and the commit each is at; none for no `origin`.
    pub origin: Option<Vec<(String, String)>>,
    /// The URL each remote fetches from.
    pub remotes: Vec<String>,
    pub worktrees: Vec<Worktree>,
    /// What [`Cleanup::visited_branches`] answers.
    pub visited: Vec<String>,
    /// The tickets noted, as (lead, ticket).
    pub noted: Arc<Mutex<Vec<(String, String)>>>,
    /// Whether the working tree has changes to tracked files.
    pub dirty: bool,
    /// The repositories nested in the working tree's ignored folders.
    pub ignored_repositories: Vec<PathBuf>,
    /// What was deleted or removed, oldest first.
    pub removed: Arc<Mutex<Vec<String>>>,
}

impl Cleanup for FakeRepo {
    fn holds(&self, rev: &str, commit: &str) -> Result<bool, GitError> {
        Ok(rev == commit || self.held.iter().any(|(r, c)| r == rev && c == commit))
    }

    fn has_origin(&self) -> Result<bool, GitError> {
        Ok(self.origin.is_some())
    }

    fn fetch(&self, _branch: &str) -> Result<(), GitError> {
        Ok(())
    }

    fn remote_commit(&self, branch: &str) -> Result<Option<String>, GitError> {
        Ok(self
            .origin
            .iter()
            .flatten()
            .find(|(known, _)| known == branch)
            .map(|(_, commit)| commit.clone()))
    }

    fn branches_starting(&self, prefix: &str) -> Result<Vec<String>, GitError> {
        Ok(self
            .branches
            .iter()
            .filter(|branch| branch.starts_with(prefix))
            .cloned()
            .collect())
    }

    fn remote_branches_starting(&self, prefix: &str) -> Result<Vec<String>, GitError> {
        Ok(self
            .origin
            .iter()
            .flatten()
            .filter(|(branch, _)| branch.starts_with(prefix))
            .map(|(branch, _)| branch.clone())
            .collect())
    }

    fn track(&self, branch: &str) -> Result<(), GitError> {
        lock(&self.removed).push(format!("tracked {branch}"));
        Ok(())
    }

    fn delete_remote_branch(&self, branch: &str, _commit: &str) -> Result<(), GitError> {
        lock(&self.removed).push(format!("origin/{branch}"));
        Ok(())
    }

    fn delete_branch(
        &self,
        branch: &str,
        _commit: &str,
        checked_out: &mut dyn FnMut() -> Result<bool, GitError>,
    ) -> Result<bool, GitError> {
        if checked_out()? {
            return Ok(false);
        }
        lock(&self.removed).push(branch.to_owned());
        Ok(true)
    }

    fn kept_tip(&self, _branch: &str) -> Result<Option<String>, GitError> {
        Ok(None)
    }

    fn restore_branch(&self, branch: &str, _tip: &str) -> Result<(), GitError> {
        lock(&self.removed).retain(|removed| removed != branch);
        Ok(())
    }

    fn forget_tip(&self, _branch: &str, _tip: &str) -> Result<(), GitError> {
        Ok(())
    }

    fn forget_branch(&self, _branch: &str) {}

    fn worktrees(&self) -> Result<Vec<Worktree>, GitError> {
        Ok(self.worktrees.clone())
    }

    fn tracked_changes(&self) -> Result<bool, GitError> {
        Ok(self.dirty)
    }

    fn ignored_repositories(&self) -> Result<Vec<PathBuf>, GitError> {
        Ok(self.ignored_repositories.clone())
    }

    fn remove_checkout(&self, dir: &Path) -> Result<(), GitError> {
        lock(&self.removed).push(dir.display().to_string());
        Ok(())
    }

    fn visited_branches(&self) -> Result<Vec<String>, GitError> {
        Ok(self.visited.clone())
    }

    fn note_ticket(&self, lead: &str, ticket: &str, _commit: &str) -> Result<(), GitError> {
        lock(&self.noted).push((lead.to_owned(), ticket.to_owned()));
        Ok(())
    }

    fn noted_tickets(&self, lead: &str) -> Result<Vec<String>, GitError> {
        Ok(lock(&self.noted)
            .iter()
            .filter(|(of, _)| of == lead)
            .map(|(_, ticket)| ticket.clone())
            .collect())
    }

    fn forget_ticket(&self, lead: &str, ticket: &str) -> Result<(), GitError> {
        lock(&self.noted).retain(|(of, noted)| !(of == lead && noted == ticket));
        Ok(())
    }
}

impl Repos for FakeRepo {
    fn at(&self, _dir: &Path) -> Box<dyn Repo> {
        Box::new(self.clone())
    }
}

impl Repo for FakeRepo {
    fn checkout(&self, _rev: &str, dir: &Path) -> Result<Checkout, GitError> {
        fs::create_dir_all(dir)
            .map_err(|e| GitError(format!("cannot create {}: {e}", dir.display())))?;
        let held = Arc::clone(&self.checkouts);
        lock(&held).push(dir.to_owned());
        Ok(Checkout::new(
            dir.to_owned(),
            Box::new(move |dir| {
                lock(&held).retain(|made| made != dir);
                let _ = fs::remove_dir_all(dir);
            }),
        ))
    }

    fn prune_worktrees(&self) -> Result<(), GitError> {
        Ok(())
    }

    fn remote_urls(&self) -> Result<Vec<String>, GitError> {
        Ok(self.remotes.clone())
    }

    fn name(&self) -> Result<String, GitError> {
        Ok(self.name.clone())
    }

    fn commit(&self, rev: &str) -> Result<Option<String>, GitError> {
        Ok(self
            .revs
            .iter()
            .find(|(known, _)| known == rev)
            .map(|(_, sha)| sha.clone()))
    }

    fn tree(&self, rev: &str) -> Result<Option<String>, GitError> {
        Ok(self
            .trees
            .iter()
            .find(|(known, _)| known == rev)
            .map(|(_, tree)| tree.clone()))
    }

    fn diff(&self, _base: &str, _context: u32) -> Result<String, GitError> {
        Ok(self.diff.clone())
    }

    fn patch(&self, base: &str, head: &str) -> Result<String, GitError> {
        Ok(self
            .patches
            .iter()
            .find(|(b, h, _)| b == base && h == head)
            .map(|(_, _, patch)| patch.clone())
            .unwrap_or_default())
    }

    fn diff_stat(&self, _base: &str) -> Result<String, GitError> {
        Ok(self.diff_stat.clone())
    }

    fn is_ancestor(&self, rev: &str) -> Result<bool, GitError> {
        Ok(self.ancestors.iter().any(|known| known == rev))
    }

    fn commits(&self, _base: &str) -> Result<String, GitError> {
        Ok(self.commits.clone())
    }

    fn numstat(&self, _base: &str) -> Result<String, GitError> {
        Ok(self.numstat.clone())
    }

    fn branch(&self) -> Result<String, GitError> {
        Ok(self.branch.clone())
    }

    fn branch_exists(&self, branch: &str) -> Result<bool, GitError> {
        Ok(self.branches.iter().any(|known| known == branch))
    }

    fn toplevel(&self) -> Result<PathBuf, GitError> {
        Ok(self.toplevel.clone())
    }

    fn git_dir(&self) -> Result<PathBuf, GitError> {
        Ok(self.git_dir.clone())
    }

    fn common_dir(&self) -> Result<PathBuf, GitError> {
        Ok(self.common_dir.clone())
    }

    fn sent(&self, _push: &Push) -> Result<Vec<Patch>, GitError> {
        Ok(self.sent.clone())
    }

    fn staged_diff(&self, _tracked: bool, _added: Option<&[String]>) -> Result<String, GitError> {
        Ok(self.staged_diff.clone())
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}
