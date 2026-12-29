//! What a stats pass reads of git and GitHub (`gantry stats collect`, the daemon's passes):
//! the harness versions, each repo's commits and who wrote the lines a fix replaced through git,
//! and each repo's workflow runs and pull requests through `gh api`, every page a conditional read.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use gantry_core::stats::defects::LANDED_FORMAT;
use gantry_core::stats::git::{
    COMMIT_FORMAT, HARNESS_FORMAT, HARNESS_PATHS, HARNESS_TAG_FORMAT, HARNESS_TAGS,
};
use serde_json::Value;

use crate::gh::{Fetched, GhError, answer};
use crate::git::GitRepo;

/// How long one git or gh call of a pass may take.
const TIMEOUT: Duration = Duration::from_secs(60);
/// How long `git rev-parse` may take to name a session's repo.
const REPO_TIMEOUT: Duration = Duration::from_secs(5);

/// The git a stats pass reads.
pub struct GitHistory;

/// Runs git on the repository found from `dir`, whatever this process inherited: its stdout when
/// it exits 0.
fn git(dir: &Path, args: &[&str], timeout: Duration) -> Option<String> {
    let repo = GitRepo::at(dir).found_from_dir();
    let out = repo.output_within(args, timeout).ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// `git show` in the one form the defects are read in, whatever the user's config says.
const SHOW: [&str; 7] = [
    "-c",
    "core.quotePath=false",
    "show",
    "--no-color",
    "--no-ext-diff",
    "--src-prefix=a/",
    "--dst-prefix=b/",
];

/// The repo's main: main, else master, else origin's HEAD, else HEAD.
fn main_of(repo: &Path) -> &'static str {
    ["main", "master", "origin/HEAD"]
        .into_iter()
        .find(|candidate| git(repo, &["rev-parse", "-q", "--verify", candidate], TIMEOUT).is_some())
        .unwrap_or("HEAD")
}

impl GitHistory {
    /// The DotFiles commits touching the harness paths, newest first, as `HARNESS_FORMAT`
    /// prints them; None when git can't read them.
    pub fn harness_log(&self, dotfiles: &Path) -> Option<String> {
        let mut args = vec!["log", HARNESS_FORMAT, "--"];
        args.extend(HARNESS_PATHS);
        git(dotfiles, &args, TIMEOUT)
    }

    /// The DotFiles tags that name a harness release, oldest first, as `HARNESS_TAG_FORMAT`
    /// prints them; None when git can't read them.
    pub fn harness_tags(&self, dotfiles: &Path) -> Option<String> {
        // The last key sorts first: by date, and tags of one moment by version.
        let args = [
            "for-each-ref",
            "--sort=version:refname",
            "--sort=creatordate",
            HARNESS_TAG_FORMAT,
            HARNESS_TAGS,
        ];
        git(dotfiles, &args, TIMEOUT)
    }

    /// The repo's commits on its main (main, else master, else origin's HEAD, else HEAD) of the
    /// last `days` days, merges left out, as `COMMIT_FORMAT` and `--name-only` print them;
    /// None when git can't read them.
    pub fn commit_log(&self, repo: &Path, days: u32) -> Option<String> {
        let main = main_of(repo);
        let since = format!("--since={days}.days");
        git(
            repo,
            &[
                "log",
                main,
                "--no-merges",
                &since,
                COMMIT_FORMAT,
                "--name-only",
            ],
            TIMEOUT,
        )
    }

    /// Every commit on the repo's main, merges too, as `LANDED_FORMAT` prints them.
    pub fn landed(&self, repo: &Path) -> Option<String> {
        git(repo, &["log", main_of(repo), LANDED_FORMAT], TIMEOUT)
    }

    /// The commits in `to` and not in `from`, merges left out, one hash a line; None when either is
    /// gone.
    pub fn between(&self, repo: &Path, from: &str, to: &str) -> Option<String> {
        let args = ["rev-list", "--no-merges", "--end-of-options", to];
        git(repo, &[&args[..], &[&format!("^{from}")]].concat(), TIMEOUT)
    }

    /// What `commit` changed, with no context, changes of whitespace alone left out.
    pub fn change(&self, repo: &Path, commit: &str) -> Option<String> {
        git(
            repo,
            &[&SHOW[..], &["--format=", "-U0", "-w", "-M", commit]].concat(),
            TIMEOUT,
        )
    }

    /// `commit` with its message and its changes to `files`, or to every file when none is named.
    pub fn shown(&self, repo: &Path, commit: &str, files: &[&str]) -> Option<String> {
        let args = [&SHOW[..], &["--format=%B", commit, "--"], files].concat();
        git(repo, &args, TIMEOUT)
    }

    /// The text of `file` in `commit`.
    pub fn text(&self, repo: &Path, commit: &str, file: &str) -> Option<String> {
        git(repo, &["show", &format!("{commit}:{file}")], TIMEOUT)
    }

    /// Who wrote the `runs` of lines of `file` in `commit`, as `git blame --porcelain` prints it: a line
    /// that was only moved or indented since is its first writer's.
    pub fn blame(
        &self,
        repo: &Path,
        commit: &str,
        file: &str,
        runs: &[(u32, u32)],
    ) -> Option<String> {
        let runs: Vec<String> = runs.iter().map(|(a, b)| format!("-L{a},{b}")).collect();
        let mut args = vec!["blame", "--porcelain", "-w", "-M", "-C"];
        args.extend(runs.iter().map(String::as_str));
        args.extend([commit, "--", file]);
        git(repo, &args, TIMEOUT)
    }

    /// The git common dir of the checkout `dir` is in: a worktree's is its main repo's.
    pub fn common_dir(&self, dir: &Path) -> Option<PathBuf> {
        git(
            dir,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            REPO_TIMEOUT,
        )
        .map(|out| PathBuf::from(out.trim()))
    }

    /// When the commit `rev` of the checkout `repo` was made, in unix seconds; None when git
    /// names no such commit.
    pub fn commit_time(&self, repo: &Path, rev: &str) -> Option<i64> {
        git(
            repo,
            &["show", "-s", "--format=%ct", "--end-of-options", rev],
            REPO_TIMEOUT,
        )
        .and_then(|out| out.trim().parse().ok())
    }
}

/// How many entries one page of a listing holds.
pub const PER_PAGE: usize = 100;

/// Which listing of a repo a page belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Listing {
    /// Its workflow runs, newest first: `{"total_count", "workflow_runs": [...]}`.
    Runs,
    /// Its pull requests in every state, newest first: a list.
    Pulls,
}

impl Listing {
    pub fn name(self) -> &'static str {
        match self {
            Listing::Runs => "runs",
            Listing::Pulls => "pulls",
        }
    }

    fn path(self, page: usize) -> String {
        match self {
            Listing::Runs => {
                format!("repos/{{owner}}/{{repo}}/actions/runs?per_page={PER_PAGE}&page={page}")
            }
            Listing::Pulls => {
                format!("repos/{{owner}}/{{repo}}/pulls?state=all&per_page={PER_PAGE}&page={page}")
            }
        }
    }
}

/// The GitHub a stats pass reads through `gh api -i`, run in the checkout so gh finds the repo from
/// its remote: one page of a repo's listing at a time, each read conditional on the ETag of the
/// last answer to it, which GitHub answers with a `304 Not Modified` that costs no rate limit when
/// nothing changed.
pub struct GhListings;

impl GhListings {
    /// Page `page` (from 1) of the listing of the repo whose checkout is `dir`, unless it has
    /// not changed since `etag`.
    pub fn page(
        &self,
        dir: &Path,
        listing: Listing,
        page: usize,
        etag: Option<&str>,
    ) -> Result<Fetched<Value>, GhError> {
        let path = listing.path(page);
        let mut cmd = Command::new("gh");
        cmd.args(["api", "-i"]).current_dir(dir);
        answer(cmd, &path, etag, TIMEOUT)?.parsed(&path, |body| serde_json::from_str(body))
    }
}
