//! What a stats pass reads of git and GitHub (`factory stats collect`, the daemon's passes):
//! the harness versions and each repo's commits through git, and each repo's workflow runs and
//! pull requests through `gh api`, every page a conditional read.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use factory_core::stats::git::{
    COMMIT_FORMAT, HARNESS_FORMAT, HARNESS_PATHS, HARNESS_TAG_FORMAT, HARNESS_TAGS,
};
use serde_json::Value;

use crate::gh::{Fetched, GhError, failed, http_response};
use crate::process;

/// How long one git or gh call of a pass may take.
const TIMEOUT: Duration = Duration::from_secs(60);
/// How long `git rev-parse` may take to name a session's repo.
const REPO_TIMEOUT: Duration = Duration::from_secs(5);

/// The git a stats pass reads.
pub trait History: Send + Sync {
    /// The DotFiles commits touching the harness paths, newest first, as `HARNESS_FORMAT`
    /// prints them; None when git can't read them.
    fn harness_log(&self, dotfiles: &Path) -> Option<String>;
    /// The DotFiles tags that name a harness release, oldest first, as `HARNESS_TAG_FORMAT`
    /// prints them; None when git can't read them.
    fn harness_tags(&self, dotfiles: &Path) -> Option<String>;
    /// The repo's commits on its main (main, else master, else origin's HEAD, else HEAD) of the
    /// last `days` days, merges left out, as `COMMIT_FORMAT` and `--name-only` print them;
    /// None when git can't read them.
    fn commit_log(&self, repo: &Path, days: u32) -> Option<String>;
    /// The git common dir of the checkout `dir` is in: a worktree's is its main repo's.
    fn common_dir(&self, dir: &Path) -> Option<PathBuf>;
    /// When the commit `rev` of the checkout `repo` was made, in unix seconds; None when git
    /// names no such commit.
    fn commit_time(&self, repo: &Path, rev: &str) -> Option<i64>;
}

/// [`History`] through git.
pub struct GitHistory;

/// Runs `git -C dir args`: its stdout when it exits 0.
fn git(dir: &Path, args: &[&str], timeout: Duration) -> Option<String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let out = process::run(cmd, timeout).ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

impl History for GitHistory {
    fn harness_log(&self, dotfiles: &Path) -> Option<String> {
        let mut args = vec!["log", HARNESS_FORMAT, "--"];
        args.extend(HARNESS_PATHS);
        git(dotfiles, &args, TIMEOUT)
    }

    fn harness_tags(&self, dotfiles: &Path) -> Option<String> {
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

    fn commit_log(&self, repo: &Path, days: u32) -> Option<String> {
        let main = ["main", "master", "origin/HEAD"]
            .into_iter()
            .find(|candidate| {
                git(repo, &["rev-parse", "-q", "--verify", candidate], TIMEOUT).is_some()
            })
            .unwrap_or("HEAD");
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

    fn common_dir(&self, dir: &Path) -> Option<PathBuf> {
        git(
            dir,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            REPO_TIMEOUT,
        )
        .map(|out| PathBuf::from(out.trim()))
    }

    fn commit_time(&self, repo: &Path, rev: &str) -> Option<i64> {
        git(
            repo,
            &["show", "-s", "--format=%ct", "--end-of-options", rev],
            REPO_TIMEOUT,
        )
        .and_then(|out| out.trim().parse().ok())
    }
}

/// A [`History`] that answers from what a test gave it.
#[derive(Default)]
pub struct FakeHistory {
    pub harness: Option<String>,
    pub tags: Option<String>,
    pub commits: HashMap<PathBuf, String>,
    pub common: HashMap<PathBuf, PathBuf>,
    pub times: HashMap<String, i64>,
}

impl History for FakeHistory {
    fn harness_log(&self, _dotfiles: &Path) -> Option<String> {
        self.harness.clone()
    }

    fn harness_tags(&self, _dotfiles: &Path) -> Option<String> {
        self.tags.clone()
    }

    fn commit_log(&self, repo: &Path, _days: u32) -> Option<String> {
        self.commits.get(repo).cloned()
    }

    fn common_dir(&self, dir: &Path) -> Option<PathBuf> {
        self.common.get(dir).cloned()
    }

    fn commit_time(&self, _repo: &Path, rev: &str) -> Option<i64> {
        self.times.get(rev).copied()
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

/// The GitHub a stats pass reads: one page of a repo's listing at a time, each read conditional
/// on the ETag of the last answer to it, which GitHub answers with a `304 Not Modified` that
/// costs no rate limit when nothing changed.
pub trait Listings: Send + Sync {
    /// Page `page` (from 1) of the listing of the repo whose checkout is `dir`, unless it has
    /// not changed since `etag`.
    fn page(
        &self,
        dir: &Path,
        listing: Listing,
        page: usize,
        etag: Option<&str>,
    ) -> Result<Fetched<Value>, GhError>;
}

/// [`Listings`] through `gh api -i`, run in the checkout so gh finds the repo from its remote.
pub struct GhListings;

impl Listings for GhListings {
    fn page(
        &self,
        dir: &Path,
        listing: Listing,
        page: usize,
        etag: Option<&str>,
    ) -> Result<Fetched<Value>, GhError> {
        let path = listing.path(page);
        let mut cmd = Command::new("gh");
        cmd.args(["api", "-i"]);
        if let Some(etag) = etag {
            cmd.arg("-H").arg(format!("If-None-Match: {etag}"));
        }
        cmd.arg(&path)
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let output = process::run(cmd, TIMEOUT).map_err(|e| GhError(e.to_string()))?;
        let text = String::from_utf8_lossy(&output.stdout);
        let Some((status, etag, body)) = http_response(&text) else {
            return Err(failed(&output.stderr));
        };
        match status {
            304 => Ok(Fetched::NotModified),
            200..=299 => {
                let value = serde_json::from_str(body).map_err(|e| {
                    GhError(format!("GitHub answered {path} with unreadable JSON: {e}"))
                })?;
                Ok(Fetched::Fresh { etag, value })
            }
            _ => Err(failed(&output.stderr)),
        }
    }
}

/// One read a [`FakeListings`] was asked for: the checkout, the listing, the page and the ETag
/// sent.
pub type Asked = (PathBuf, Listing, usize, Option<String>);

/// [`Listings`] from the pages a test gave it, each with its ETag; every read it was asked
/// for is kept, with the ETag sent.
#[derive(Default)]
pub struct FakeListings {
    pub pages: HashMap<(PathBuf, Listing, usize), (String, Value)>,
    pub asked: Mutex<Vec<Asked>>,
}

impl Listings for FakeListings {
    fn page(
        &self,
        dir: &Path,
        listing: Listing,
        page: usize,
        etag: Option<&str>,
    ) -> Result<Fetched<Value>, GhError> {
        if let Ok(mut asked) = self.asked.lock() {
            asked.push((dir.to_path_buf(), listing, page, etag.map(str::to_owned)));
        }
        match self.pages.get(&(dir.to_path_buf(), listing, page)) {
            Some((tag, _)) if Some(tag.as_str()) == etag => Ok(Fetched::NotModified),
            Some((tag, value)) => Ok(Fetched::Fresh {
                etag: Some(tag.clone()),
                value: value.clone(),
            }),
            None => Err(GhError("no GitHub remote".to_owned())),
        }
    }
}
