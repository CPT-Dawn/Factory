//! The repository under review, through `git`.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gantry_core::hook::{Changes, GitAction, Patch, Push, PushRef, Sent, Staged, Tag};

use crate::process;

/// How long one git command may take.
const TIMEOUT: Duration = Duration::from_secs(60);

/// The most untracked files a staged-diff check reads, and the most bytes of them.
const UNTRACKED_LIMIT: usize = 2000;
const UNTRACKED_BYTES: u64 = 16 << 20;
/// How the error over either limit starts: `git add` in a command of its own lifts both.
pub const TOO_MUCH: &str = "too much new to read";

/// How the guard's diffs read whatever the config says: every file as text, renames as renames,
/// paths from the top of the tree, the usual prefixes and no context.
const GUARD_DIFF: [&str; 10] = [
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--text",
    "--find-renames",
    "--no-relative",
    "--unified=0",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--submodule=short",
];
/// Has git write a path such as `docs/café.md` as it is, not quoted with its bytes escaped.
const PLAIN_PATHS: [&str; 2] = ["-c", "core.quotePath=false"];
/// Has git read each commit as a push sends it, whatever `git replace` puts in its place here.
const AS_SENT: &str = "--no-replace-objects";

/// The most links followed from one file of a commit to another.
const LINKS: usize = 5;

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
    /// The commit `base...HEAD` starts from: where HEAD's history left `base`'s.
    fn fork(&self, base: &str) -> Result<String, GitError>;
    /// The text of the file at `path`, from the top of the tree, in the commit `rev` names, a
    /// link followed to the file it names in that commit; none when there is no such file.
    fn text(&self, rev: &str, path: &str) -> Result<Option<String>, GitError>;
    /// The full diff of `base...head`, with `context` lines around each change. Lockfiles are
    /// left out: they show in the diff stat only.
    fn diff(&self, base: &str, head: &str, context: u32) -> Result<String, GitError>;
    /// Whether the commit `rev` names is an ancestor of HEAD (or HEAD itself).
    fn is_ancestor(&self, rev: &str) -> Result<bool, GitError>;
    /// The patch of `base...head` as nothing that moves with its base shows it: no blob ids,
    /// no line numbers and no context, so the same changes on another base read the same; a
    /// binary change shows its contents.
    /// Empty when `base...head` changes nothing.
    fn patch(&self, base: &str, head: &str) -> Result<String, GitError>;
    /// The diff stat of `base...head`.
    fn diff_stat(&self, base: &str, head: &str) -> Result<String, GitError>;
    /// The commits of `base..head`, newest first, one line each: short sha, author email, the
    /// subject's length in characters, and the subject.
    fn commits(&self, base: &str, head: &str) -> Result<String, GitError>;
    /// `git diff --numstat` of `base...head`: each file's added and deleted lines.
    fn numstat(&self, base: &str, head: &str) -> Result<String, GitError>;
    /// The branch checked out, empty when HEAD is detached.
    fn branch(&self) -> Result<String, GitError>;
    /// The top of the working tree.
    fn toplevel(&self) -> Result<PathBuf, GitError>;
    /// The git dir of this worktree, where the implementer leaves its evidence.
    fn git_dir(&self) -> Result<PathBuf, GitError>;
    /// What the commit `action` would add if it were made now, and who would make it: the staged
    /// diff, unless it commits named paths alone; with `tracked`, every tracked change too
    /// (`commit -a`); with `added`, what `git add` of those pathspecs would stage as well, the
    /// whole tree for none, untracked files included.
    fn staged(&self, action: &GitAction) -> Result<Staged, GitError>;
    /// The git dir its worktrees share, which holds their objects and refs.
    fn common_dir(&self) -> Result<PathBuf, GitError>;
    /// What `push` would send, worked out from the refs here, with no call to the remote: the
    /// commits that none of the remote's tracking refs has, or that no remote's has when it has
    /// none here, oldest first, each with its patch (a merge's as a combined diff); and the
    /// annotated tags. A source that names no commit yet is taken for `HEAD`, as the same
    /// command makes such a branch before it pushes.
    fn sent(&self, push: &Push) -> Result<Sent, GitError>;
    /// A detached checkout of `rev` at `dir`, outside this repository, in a worktree of its
    /// own: what is done in it leaves this repository's working tree alone. Whatever an earlier
    /// checkout left at `dir` is removed first. The checkout is removed when it is dropped.
    fn checkout(&self, rev: &str, dir: &Path) -> Result<Checkout, GitError>;
    /// Forgets the worktrees whose directory is gone.
    fn prune_worktrees(&self) -> Result<(), GitError>;
    /// The URL each remote fetches from, in the order git lists the remotes; none without one.
    fn remote_urls(&self) -> Result<Vec<String>, GitError>;
    /// Whether the history of the commit `rev` names has `commit`; false when either names
    /// nothing here.
    fn holds(&self, rev: &str, commit: &str) -> Result<bool, GitError>;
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
    /// Whether the repository is found from `dir` whatever this process inherited: none of the
    /// variables that say where a repository is ([`gantry_core::git_env`]) reach git.
    from_dir: bool,
    /// Whether git runs the repository's hooks.
    hooks: bool,
}

impl GitRepo {
    pub fn at(dir: &Path) -> GitRepo {
        GitRepo {
            dir: dir.to_owned(),
            git_dir: None,
            work_tree: None,
            from_dir: false,
            hooks: true,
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

    /// The same repository with its hooks off: a checkout only a reviewer reads needs none of the
    /// dependencies a `post-checkout` installs.
    pub fn without_hooks(mut self) -> GitRepo {
        self.hooks = false;
        self
    }

    /// The repository at `git_dir` and the working tree at `work_tree`, as git's `--git-dir`
    /// and `--work-tree` set them, each when given.
    pub fn pointed_at(mut self, git_dir: Option<PathBuf>, work_tree: Option<PathBuf>) -> GitRepo {
        self.git_dir = git_dir;
        self.work_tree = work_tree;
        self
    }

    /// Runs git to its end, whatever its exit status.
    fn output(&self, args: &[&str]) -> Result<Output, GitError> {
        self.output_within(args, TIMEOUT)
    }

    /// git with `args`, run in this repository, its stdout and stderr piped.
    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new("git");
        if self.from_dir {
            for name in gantry_core::git_env::REPO_LOCATION {
                cmd.env_remove(name);
            }
        }
        if !self.hooks {
            cmd.args(["-c", "core.hooksPath=/dev/null"]);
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

    pub(crate) fn output_within(
        &self,
        args: &[&str],
        timeout: Duration,
    ) -> Result<Output, GitError> {
        ended(self.command(args), args, timeout)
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

/// The path, from the top of the tree, that the link at `path` to `target` names; none when it
/// leaves the tree or names its top.
fn linked(path: &str, target: &str) -> Option<String> {
    if target.starts_with('/') {
        return None;
    }
    let mut names: Vec<&str> = path.split('/').collect();
    names.pop();
    for name in target.split('/') {
        match name {
            "" | "." => {}
            ".." => {
                names.pop()?;
            }
            name => names.push(name),
        }
    }
    (!names.is_empty()).then(|| names.join("/"))
}

/// Runs `command`, git with `args`, to its end, whatever its exit status.
fn ended(command: Command, args: &[&str], timeout: Duration) -> Result<Output, GitError> {
    process::run(command, timeout).map_err(|e| GitError(format!("git {}: {e}", args.join(" "))))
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

    fn fork(&self, base: &str) -> Result<String, GitError> {
        let fork = self.git(&["merge-base", base, HEAD])?;
        Ok(fork.trim_end().to_owned())
    }

    fn text(&self, rev: &str, path: &str) -> Result<Option<String>, GitError> {
        let mut path = path.to_owned();
        for _ in 0..=LINKS {
            let entry = self.git(&["ls-tree", "--full-tree", rev, "--", &path])?;
            let is_link = entry.starts_with("120000 ");
            if !is_link && !entry.starts_with("100") {
                return Ok(None);
            }
            let text = self.git(&["cat-file", "blob", &format!("{rev}:{path}")])?;
            if !is_link {
                return Ok(Some(text));
            }
            let Some(target) = linked(&path, &text) else {
                return Ok(None);
            };
            path = target;
        }
        Ok(None)
    }

    fn diff(&self, base: &str, head: &str, context: u32) -> Result<String, GitError> {
        self.git(&[
            PLAIN_PATHS[0],
            PLAIN_PATHS[1],
            "diff",
            "--no-color",
            "--no-ext-diff",
            // Whatever the user's config makes of them: a fix round finds a file by its prefix.
            "--src-prefix=a/",
            "--dst-prefix=b/",
            &format!("-U{context}"),
            &format!("{base}...{head}"),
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

    fn diff_stat(&self, base: &str, head: &str) -> Result<String, GitError> {
        self.git(&[
            "diff",
            "--no-color",
            "--stat=160",
            &format!("{base}...{head}"),
        ])
    }

    fn numstat(&self, base: &str, head: &str) -> Result<String, GitError> {
        self.git(&[
            PLAIN_PATHS[0],
            PLAIN_PATHS[1],
            "diff",
            "--no-color",
            "--no-renames",
            "--numstat",
            &format!("{base}...{head}"),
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

    fn commits(&self, base: &str, head: &str) -> Result<String, GitError> {
        let log = self.git(&[
            "log",
            "--no-color",
            "--format=%h%x1f%ae%x1f%s",
            &format!("{base}..{head}"),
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

    fn sent(&self, push: &Push) -> Result<Sent, GitError> {
        self.sent_by(push)
    }

    fn staged(&self, action: &GitAction) -> Result<Staged, GitError> {
        // What a commit made now takes: the index, or with `tracked` every tracked file as it is
        // in the working tree. An earlier `git add` puts its paths' working tree in the index
        // too, untracked files included.
        let only = action.commit.only;
        let all = [String::from(":/")];
        let spec = action
            .added
            .as_deref()
            .map(|paths| if paths.is_empty() { &all[..] } else { paths });
        let forced = action
            .commit
            .forced
            .as_deref()
            .map(|paths| if paths.is_empty() { &all[..] } else { paths });
        // The two diffs against `base`, the index's and the working tree's.
        let diffs = |base: &str| {
            let diff = [&PLAIN_PATHS[..], &["diff"], &GUARD_DIFF].concat();
            let mut jobs = Vec::new();
            if !only && !action.tracked {
                let mut job = [&diff[..], &["--cached"]].concat();
                // Left to git, `HEAD` is the empty tree before the first commit.
                if base != HEAD {
                    job.push(base);
                }
                jobs.push(("index", owned(&job)));
            }
            if action.tracked {
                jobs.push(("tree", owned(&[&diff[..], &[base]].concat())));
            } else if let Some(spec) = spec {
                jobs.push((
                    "tree",
                    owned(&[&diff[..], &[base, "--"], &as_strs(spec)].concat()),
                ));
            }
            jobs
        };
        let mut jobs = diffs(HEAD);
        let listed = |forced: bool, spec: &[String]| {
            let mut listing = [
                &PLAIN_PATHS[..],
                &["ls-files", "--others", "-z", "--full-name"],
            ]
            .concat();
            // A forced add stages the ignored files too.
            if !forced {
                listing.push("--exclude-standard");
            }
            listing.push("--");
            listing.extend(as_strs(spec));
            owned(&listing)
        };
        if let Some(spec) = spec {
            jobs.push(("untracked", listed(false, spec)));
            if let Some(forced) = forced {
                jobs.push(("untracked", listed(true, forced)));
            }
        }
        // The top, which the listing names files from, and where a merge leaves its mark.
        let places = ["rev-parse", "--show-toplevel", "--absolute-git-dir"];
        jobs.push(("places", owned(&places)));
        let config: Vec<&str> = action
            .commit
            .config
            .iter()
            .flat_map(|given| ["-c", given])
            .collect();
        jobs.push(("who", owned(&[&config[..], &["var", "-l"]].concat())));

        // A hook runs on every tool call: the git calls run side by side.
        let mut outputs = self.all(&jobs, &action.commit.variables)?;
        let unborn = jobs
            .iter()
            .zip(&outputs)
            .any(|((kind, _), out)| *kind == "tree" && !out.status.success())
            && self.commit(HEAD)?.is_none();
        if unborn {
            // Before the first commit, what is tracked is all new.
            let empty = self.git(&["hash-object", "-t", "tree", "/dev/null"])?;
            for ((kind, args), out) in jobs.iter_mut().zip(outputs.iter_mut()) {
                if *kind == "tree" {
                    for arg in args.iter_mut().filter(|arg| *arg == HEAD) {
                        empty.trim_end().clone_into(arg);
                    }
                    *out = self.output(&as_strs(args))?;
                }
            }
        }

        let mut staged = Staged {
            changes: changes(&jobs, &outputs)?,
            ..Staged::default()
        };
        let mut listing = String::new();
        let mut top = PathBuf::new();
        let mut merging = false;
        for ((kind, args), out) in jobs.iter().zip(&outputs) {
            if matches!(*kind, "index" | "tree") {
                continue;
            }
            if !out.status.success() {
                // A commit git can name nobody for fails on its own.
                if *kind == "who" {
                    continue;
                }
                return Err(failed(&as_strs(args), out));
            }
            let stdout = text_of(&out.stdout);
            match *kind {
                "untracked" => listing.push_str(&stdout),
                "places" => {
                    let mut lines = stdout.lines();
                    top = PathBuf::from(lines.next().unwrap_or_default());
                    let git_dir = lines.next().unwrap_or_default();
                    merging = Path::new(git_dir).join("MERGE_HEAD").exists();
                }
                _ => {
                    let ident = |name: &str| {
                        stdout
                            .lines()
                            .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
                            .map(str::to_owned)
                    };
                    if !action.commit.author_set {
                        staged.author = ident("GIT_AUTHOR_IDENT");
                    }
                    staged.committer = ident("GIT_COMMITTER_IDENT");
                }
            }
        }
        // Which staged files the command stages anew matters only when something is staged, which
        // a command that stages for itself most often finds nothing of.
        if let Some(spec) = spec
            && !staged.changes.index.is_empty()
        {
            let listing = ["diff", "--name-only", "--no-relative", "--"];
            let args = [&PLAIN_PATHS[..], &listing, &as_strs(spec)].concat();
            let out = self.output(&args)?;
            if !out.status.success() {
                return Err(failed(&args, &out));
            }
            // Without `-z`, git quotes these names as it does in the diffs they are compared with.
            staged.changes.stale = text_of(&out.stdout).lines().map(str::to_owned).collect();
        }
        let mut untracked = String::new();
        untracked_diff(&top, &listing, &mut untracked)?;
        staged.changes.tree.push_str(&untracked);
        if merging {
            let jobs = diffs("MERGE_HEAD");
            let mut theirs = changes(&jobs, &self.all(&jobs, &[])?)?;
            theirs.stale.clone_from(&staged.changes.stale);
            theirs.tree.push_str(&untracked);
            staged.merged = Some(theirs);
        }
        Ok(staged)
    }
}

/// What the staged diff compares with; before the first commit, the empty tree takes its place.
const HEAD: &str = "HEAD";

/// What the diffs among `jobs` printed: the index's and the working tree's.
fn changes(jobs: &[(&str, Vec<String>)], outputs: &[Output]) -> Result<Changes, GitError> {
    let mut changes = Changes::default();
    for ((kind, args), out) in jobs.iter().zip(outputs) {
        let diff = match *kind {
            "index" => &mut changes.index,
            "tree" => &mut changes.tree,
            _ => continue,
        };
        if !out.status.success() {
            return Err(failed(&as_strs(args), out));
        }
        *diff = text_of(&out.stdout);
    }
    Ok(changes)
}

fn as_strs(strings: &[String]) -> Vec<&str> {
    strings.iter().map(String::as_str).collect()
}

fn owned(strings: &[&str]) -> Vec<String> {
    strings.iter().map(|s| (*s).to_owned()).collect()
}

/// git's output as text. In a line, or a name of a `-z` listing, that is not all UTF-8, every byte
/// that is not ASCII reads as `?`, which hides no address that is plain ASCII: a binary file has
/// many, and the replacement character for each costs several times what git took to print them.
/// Each line is read by itself, so that a merge's two diffs give the same line as the same text
/// whatever else they hold.
fn text_of(output: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(output) {
        return text.to_owned();
    }
    let mut text = String::with_capacity(output.len());
    for line in output.split_inclusive(|byte| matches!(byte, b'\n' | b'\0')) {
        match std::str::from_utf8(line) {
            Ok(line) => text.push_str(line),
            Err(_) => text.extend(
                line.iter()
                    .map(|&byte| char::from(if byte.is_ascii() { byte } else { b'?' })),
            ),
        }
    }
    text
}

/// `prefix` and the path `file` as git's diffs write them: in quotes, with escapes, when the path
/// has a control character, a quote or a backslash.
fn quoted(prefix: &str, file: &str) -> String {
    if !file.contains(|c: char| c.is_ascii_control() || matches!(c, '"' | '\\')) {
        return format!("{prefix}{file}");
    }
    let mut text = format!("\"{prefix}");
    for c in file.chars() {
        match c {
            '"' | '\\' => text.extend(['\\', c]),
            '\t' => text.push_str("\\t"),
            '\n' => text.push_str("\\n"),
            '\r' => text.push_str("\\r"),
            c if c.is_ascii_control() => text.push_str(&format!("\\{:03o}", u32::from(c))),
            c => text.push(c),
        }
    }
    text.push('"');
    text
}

/// How the log the guard reads opens each commit: a NUL, then four fields that each end with one,
/// which no message or name can hold.
const LOG_FORMAT: &str = "--format=%x00%h%x00%an <%ae>%x00%cn <%ce>%x00%B%x00";

/// The commits of a log in [`LOG_FORMAT`], each with the patch after it. A file's content can hold
/// a NUL, but no line of a patch starts with one: a line that does opens the next commit.
fn patches(log: &str) -> Result<Vec<Patch>, GitError> {
    let mut patches = Vec::new();
    let mut rest = log;
    while !rest.is_empty() {
        let fields: Vec<&str> = rest.splitn(6, '\0').collect();
        let ["", commit, author, committer, message, after] = fields[..] else {
            return Err(GitError("git log: unexpected output".to_owned()));
        };
        let (diff, next) = after
            .find("\n\0")
            .map_or((after, ""), |end| after.split_at(end + 1));
        patches.push(Patch {
            commit: commit.to_owned(),
            author: author.to_owned(),
            committer: committer.to_owned(),
            message: message.to_owned(),
            diff: diff.to_owned(),
        });
        rest = next;
    }
    Ok(patches)
}

/// The git dir that holds a checkout's config and refs, read from its files: a git process would
/// cost a hook a good part of its time budget.
pub struct GitDir {
    pub path: PathBuf,
    /// Whether the checkout is a linked worktree, so that `path` is its main repo's.
    pub linked: bool,
}

impl GitDir {
    /// The git dir of the checkout whose top folder is `top`; None when it is no checkout's.
    pub fn of(top: &Path) -> Option<GitDir> {
        let git = top.join(".git");
        let kind = fs::metadata(&git).ok()?;
        if kind.is_dir() {
            return Some(GitDir {
                path: git,
                linked: false,
            });
        }
        // A pipe would block the hook.
        if !kind.is_file() {
            return None;
        }
        // A worktree's `.git` names its git dir, whose `commondir` leads to the main repo's.
        let link = fs::read_to_string(&git).ok()?;
        let own = top.join(link.strip_prefix("gitdir:")?.trim());
        Some(match fs::read_to_string(own.join("commondir")) {
            Ok(common) => GitDir {
                path: own.join(common.trim()),
                linked: true,
            },
            // A submodule's git dir has none: it is a repo of its own.
            Err(_) => GitDir {
                path: own,
                linked: false,
            },
        })
    }
}

impl GitRepo {
    /// Runs each git command to its end, side by side, in order of `jobs`, with `variables` set.
    fn all(
        &self,
        jobs: &[(&str, Vec<String>)],
        variables: &[(String, String)],
    ) -> Result<Vec<Output>, GitError> {
        std::thread::scope(|scope| {
            let running: Vec<_> = jobs
                .iter()
                .map(|(_, args)| {
                    scope.spawn(move || {
                        let args = as_strs(args);
                        let mut command = self.command(&args);
                        command.envs(variables.iter().map(|(name, value)| (name, value)));
                        ended(command, &args, TIMEOUT)
                    })
                })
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

    fn sent_by(&self, push: &Push) -> Result<Sent, GitError> {
        let mut tips: Vec<String> = Vec::new();
        // The branch whose push remote is asked for, when the line names no remote.
        let mut branch = None;
        for pushed in &push.refs {
            let glob;
            let tip = match pushed {
                PushRef::Current if self.commit(HEAD)?.is_some() => HEAD,
                PushRef::Current => continue,
                PushRef::Ref { src, .. } => {
                    branch = branch.or(Some(src.as_str()));
                    if self.commit(src)?.is_some() {
                        src
                    } else if self.commit(HEAD)?.is_some() {
                        HEAD
                    } else {
                        continue;
                    }
                }
                PushRef::Branches => "--branches",
                PushRef::Tags => "--tags",
                PushRef::Matching(pattern) => {
                    glob = format!("--glob={pattern}");
                    &glob
                }
            };
            tips.push(tip.to_owned());
        }
        let mut sent = Sent::default();
        if tips.is_empty() {
            return Ok(sent);
        }
        let remote = match &push.remote {
            Some(remote) => remote.clone(),
            None => self.push_remote(branch)?,
        };
        let tracked = format!("refs/remotes/{remote}/");
        let known = self.git(&["for-each-ref", "--count=1", "--format=%(refname)", &tracked])?;
        let pushed = if known.is_empty() {
            "--remotes".to_owned()
        } else {
            format!("--remotes={remote}")
        };
        let mut args = [&[AS_SENT], &PLAIN_PATHS[..], &["log"], &GUARD_DIFF].concat();
        args.extend([
            "--reverse",
            "--patch",
            "--cc",
            "--root",
            "--no-show-signature",
            "--encoding=UTF-8",
            LOG_FORMAT,
        ]);
        args.extend(tips.iter().map(String::as_str));
        args.extend(["--not", &pushed, "--"]);
        let log = self.output(&args)?;
        if !log.status.success() {
            return Err(failed(&args, &log));
        }
        sent.commits = patches(&text_of(&log.stdout))?;
        sent.tags = self.tags(push, &tips)?;
        Ok(sent)
    }

    /// Whether the config has a push send the annotated tags its commits reach.
    fn follows_tags(&self) -> Result<bool, GitError> {
        let args = ["config", "--type=bool", "--get", "push.followTags"];
        let output = self.output(&args)?;
        match output.status.code() {
            Some(0) => Ok(output.stdout.starts_with(b"true")),
            // Not set.
            Some(1) => Ok(false),
            _ => Err(failed(&args, &output)),
        }
    }

    /// Where a push of `branch`, or of the current one, goes when the line names no remote.
    fn push_remote(&self, branch: Option<&str>) -> Result<String, GitError> {
        let format = "--format=%(HEAD)%00%(refname)%00%(push:remotename)";
        let branches = self.git(&["for-each-ref", format, "refs/heads"])?;
        let named = branch.map(|branch| format!("refs/heads/{branch}"));
        let of = |wanted: &dyn Fn(&str, &str) -> bool| {
            branches.lines().find_map(|line| {
                let mut fields = line.split('\0');
                let (head, name, remote) = (fields.next()?, fields.next()?, fields.next()?);
                (wanted(head, name) && !remote.is_empty()).then(|| remote.to_owned())
            })
        };
        Ok(of(&|_, name| named.as_deref() == Some(name))
            .or_else(|| of(&|head, _| head == "*"))
            .unwrap_or_else(|| "origin".to_owned()))
    }

    /// The annotated tags the push of `tips` sends: those it names, all of them with `--tags`, and
    /// with `--follow-tags` those the tips reach. Nothing here says which of these the remote has
    /// already, so they are all given.
    fn tags(&self, push: &Push, tips: &[String]) -> Result<Vec<Tag>, GitError> {
        let follow = match push.follow_tags {
            Some(follow) => follow,
            None => self.follows_tags()?,
        };
        let named = |pushed: &PushRef| !matches!(pushed, PushRef::Current | PushRef::Branches);
        if !follow && !push.refs.iter().any(named) {
            return Ok(Vec::new());
        }
        let every = push.refs.contains(&PushRef::Tags)
            || (follow && push.refs.contains(&PushRef::Branches));
        let mut reached = Vec::new();
        if follow && !every {
            let merged: Vec<String> = tips.iter().map(|tip| format!("--merged={tip}")).collect();
            let list = ["for-each-ref", "--format=%(refname)"];
            let listing = self.git(&[&list[..], &as_strs(&merged), &["refs/tags"]].concat())?;
            reached.extend(listing.lines().map(str::to_owned));
        }
        let format =
            "--format=%(refname)%00%(objecttype)%00%(taggername) %(taggeremail)%00%(contents)%00";
        let listing = self.git(&["for-each-ref", format, "refs/tags"])?;
        let fields: Vec<&str> = listing.split('\0').collect();
        let mut tags = Vec::new();
        for [name, kind, tagger, message] in fields.as_chunks::<4>().0 {
            // A newline ends each tag's record.
            let name = name.trim_start();
            let short = name.strip_prefix("refs/tags/").unwrap_or(name);
            let goes = every
                || reached.iter().any(|tag| tag == name)
                || push.refs.iter().any(|pushed| match pushed {
                    PushRef::Ref { src, .. } => {
                        [name, short].contains(&src.as_str())
                            || src.strip_prefix("tags/") == Some(short)
                    }
                    _ => false,
                });
            if *kind == "tag" && goes {
                tags.push(Tag {
                    name: short.to_owned(),
                    tagger: (*tagger).to_owned(),
                    message: (*message).to_owned(),
                });
            }
        }
        Ok(tags)
    }
}

/// Appends the untracked files `ls-files -z --full-name` listed under `top` as the diff
/// `git add` would stage: each file's lines added, a symlink's target as its content.
fn untracked_diff(top: &Path, listing: &str, text: &mut String) -> Result<(), GitError> {
    // A nested repository is listed with a trailing slash; `git add` stages no content of it.
    let mut files: Vec<&str> = listing
        .split('\0')
        .filter(|file| !file.is_empty() && !file.ends_with('/'))
        .collect();
    // Listed twice when a forced add and a plain one both take it.
    files.sort_unstable();
    files.dedup();
    if files.len() > UNTRACKED_LIMIT {
        return Err(GitError(format!(
            "{TOO_MUCH}: {} untracked files, more than {UNTRACKED_LIMIT}",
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
                    "{TOO_MUCH}: untracked files of more than {UNTRACKED_BYTES} bytes"
                )));
            }
            _ => text_of(&std::fs::read(&path).map_err(unreadable)?),
        };
        read += content.len() as u64;
        let (old, new) = (quoted("a/", file), quoted("b/", file));
        text.push_str(&format!(
            "diff --git {old} {new}\nnew file mode 100644\n--- /dev/null\n+++ {new}\n@@ -0,0 +1 @@\n"
        ));
        for line in content.lines() {
            text.push('+');
            text.push_str(line);
            text.push('\n');
        }
    }
    Ok(())
}

/// A repository held in memory, for tests of code that reads one.
#[derive(Clone, Debug, Default)]
pub struct FakeRepo {
    pub name: String,
    /// Each known rev and the commit it names.
    pub revs: Vec<(String, String)>,
    /// Each known rev and the tree of its commit.
    pub trees: Vec<(String, String)>,
    /// Each (rev, path) and the text of that file in that commit.
    pub texts: Vec<(String, String, String)>,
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
    pub toplevel: PathBuf,
    pub git_dir: PathBuf,
    pub staged: Staged,
    /// What any push sends.
    pub sent: Sent,
    pub common_dir: PathBuf,
    /// The checkouts made and not yet dropped, by directory; each is an empty directory.
    pub checkouts: Arc<Mutex<Vec<PathBuf>>>,
    /// Each (rev, commit) pair where the history of `rev` has `commit`.
    pub held: Vec<(String, String)>,
    /// The URL each remote fetches from.
    pub remotes: Vec<String>,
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

    fn holds(&self, rev: &str, commit: &str) -> Result<bool, GitError> {
        Ok(rev == commit || self.held.iter().any(|(r, c)| r == rev && c == commit))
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

    fn fork(&self, base: &str) -> Result<String, GitError> {
        Ok(base.to_owned())
    }

    fn text(&self, rev: &str, path: &str) -> Result<Option<String>, GitError> {
        Ok(self
            .texts
            .iter()
            .find(|(r, p, _)| r == rev && p == path)
            .map(|(_, _, text)| text.clone()))
    }

    fn diff(&self, _base: &str, _head: &str, _context: u32) -> Result<String, GitError> {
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

    fn diff_stat(&self, _base: &str, _head: &str) -> Result<String, GitError> {
        Ok(self.diff_stat.clone())
    }

    fn is_ancestor(&self, rev: &str) -> Result<bool, GitError> {
        Ok(self.ancestors.iter().any(|known| known == rev))
    }

    fn commits(&self, _base: &str, _head: &str) -> Result<String, GitError> {
        Ok(self.commits.clone())
    }

    fn numstat(&self, _base: &str, _head: &str) -> Result<String, GitError> {
        Ok(self.numstat.clone())
    }

    fn branch(&self) -> Result<String, GitError> {
        Ok(self.branch.clone())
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

    fn sent(&self, _push: &Push) -> Result<Sent, GitError> {
        Ok(self.sent.clone())
    }

    fn staged(&self, _action: &GitAction) -> Result<Staged, GitError> {
        Ok(self.staged.clone())
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}
