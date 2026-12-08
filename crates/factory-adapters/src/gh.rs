//! GitHub issues, pull requests and their checks, through `gh`.

use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use factory_core::ci::{CheckRun, PullRequest, Watched, WorkflowRun};
use factory_core::close::{BranchPull, PullState};
use factory_core::docket::{Found, FoundPull};
use factory_core::fleet::{Job, Runner, RunnerState};
use factory_core::timestamp::Timestamp;
use rustix::process::{Pid, Signal, kill_process_group};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc as mpsc_async;

use crate::process;

/// How long one gh call may take.
const TIMEOUT: Duration = Duration::from_secs(60);
/// An issue as Markdown: its number and title as the heading, then its body.
const TEMPLATE: &str = r#"# #{{.number}} {{.title}}{{"\n\n"}}{{.body}}{{"\n"}}"#;

/// Why an issue could not be fetched: what gh said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GhError(pub String);

impl fmt::Display for GhError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for GhError {}

/// GitHub's message when it answers a branch read 404 because the repo has no such branch. A
/// repo that is gone, or that the token cannot see, answers `Not Found` instead, which stays an
/// error.
const NO_BRANCH: &str = "Branch not found";

/// GitHub's answer to one read, as `gh api -i` prints it, and what gh said beside it.
struct Answer {
    status: u16,
    etag: Option<String>,
    body: String,
    stderr: Vec<u8>,
}

impl Answer {
    /// The body of a 2xx as JSON with its ETag, or [`Fetched::NotModified`] on a 304; gh's
    /// error on any other status.
    fn fetched(self, path: &str) -> Result<Fetched<Value>, GhError> {
        match self.status {
            304 => Ok(Fetched::NotModified),
            200..=299 => {
                let value = serde_json::from_str(&self.body).map_err(|e| {
                    GhError(format!("GitHub answered {path} with unreadable JSON: {e}"))
                })?;
                Ok(Fetched::Fresh {
                    etag: self.etag,
                    value,
                })
            }
            _ => Err(failed(&self.stderr)),
        }
    }

    /// Whether GitHub answered that the repo has no such branch: a 404 whose body's message
    /// says so.
    fn no_branch(&self) -> bool {
        self.status == 404
            && serde_json::from_str::<Value>(&self.body)
                .is_ok_and(|body| body["message"] == NO_BRANCH)
    }
}

/// The issue tracker of the repository in the working directory.
pub trait Issues {
    /// The issue `issue` names (a number, or an issue URL) as Markdown: `# #<number> <title>`,
    /// a blank line, then its body.
    fn issue(&self, issue: &str) -> Result<String, GhError>;
    /// The URL of the issue `issue` names: one issue under any spelling.
    fn url(&self, issue: &str) -> Result<String, GhError>;
}

/// The issues `gh` on PATH sees from the working directory.
pub struct Gh;

impl Issues for Gh {
    fn issue(&self, issue: &str) -> Result<String, GhError> {
        view(
            issue,
            &["--json", "number,title,body", "--template", TEMPLATE],
        )
    }

    fn url(&self, issue: &str) -> Result<String, GhError> {
        view(issue, &["--json", "url", "--jq", ".url"]).map(|url| url.trim().to_owned())
    }
}

/// What `gh issue view <issue> <fields…>` prints, or the first line of its complaint.
fn view(issue: &str, fields: &[&str]) -> Result<String, GhError> {
    let mut cmd = Command::new("gh");
    cmd.args(["issue", "view", issue])
        .args(fields)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = process::run(cmd, TIMEOUT).map_err(|e| GhError(e.to_string()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(GhError(
            stderr
                .lines()
                .next()
                .unwrap_or("it failed and said nothing")
                .to_owned(),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Issues held in memory, for tests of code that fetches them.
#[derive(Clone, Debug, Default)]
pub struct FakeIssues {
    /// Each known issue, as the caller names it, and its Markdown.
    pub issues: Vec<(String, String)>,
    /// Each known issue, as the caller names it, and its URL.
    pub urls: Vec<(String, String)>,
}

impl Issues for FakeIssues {
    fn issue(&self, issue: &str) -> Result<String, GhError> {
        self.issues
            .iter()
            .find(|(known, _)| known == issue)
            .map(|(_, text)| text.clone())
            .ok_or_else(|| GhError(format!("no issue {issue}")))
    }

    fn url(&self, issue: &str) -> Result<String, GhError> {
        self.urls
            .iter()
            .find(|(known, _)| known == issue)
            .map(|(_, url)| url.clone())
            .ok_or_else(|| GhError(format!("no issue {issue}")))
    }
}

/// The most pull requests of one branch that are taken as the whole listing: one more than that
/// is asked for, so that exactly this many are known to be all of them.
const PULLS_LIMIT: usize = 100;

/// The pull requests a branch is the head of, as closing a lead asks for them.
pub trait BranchPulls {
    /// Every pull request, open or not, of the repository at `cwd` whose head branch is named
    /// `branch`; an error when there may be more than were listed.
    fn branch_pulls(&self, branch: &str, cwd: &Path) -> Result<Vec<BranchPull>, GhError>;
}

impl BranchPulls for Gh {
    fn branch_pulls(&self, branch: &str, cwd: &Path) -> Result<Vec<BranchPull>, GhError> {
        let mut cmd = Command::new("gh");
        cmd.args(["pr", "list", "--head", branch, "--state", "all"])
            .args(["--limit", &(PULLS_LIMIT + 1).to_string(), "--json"])
            .arg("state,baseRefName,headRefOid,isCrossRepository")
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let output = process::run(cmd, TIMEOUT).map_err(|e| GhError(e.to_string()))?;
        if !output.status.success() {
            return Err(failed(&output.stderr));
        }
        let unreadable = || GhError("gh pr list answered with unreadable JSON".to_owned());
        let listed =
            serde_json::from_slice::<Vec<Value>>(&output.stdout).map_err(|_| unreadable())?;
        // A full listing may have left some out, an open one among them.
        if listed.len() > PULLS_LIMIT {
            return Err(GhError(format!(
                "gh pr list filled its limit of {PULLS_LIMIT}: some may be left out"
            )));
        }
        listed
            .iter()
            .map(|pull| branch_pull(pull).ok_or_else(unreadable))
            .collect()
    }
}

/// One entry of `gh pr list`; none when a field it was asked for is missing or unknown.
fn branch_pull(pull: &Value) -> Option<BranchPull> {
    let state = match pull["state"].as_str()? {
        "OPEN" => PullState::Open,
        "MERGED" => PullState::Merged,
        "CLOSED" => PullState::Closed,
        _ => return None,
    };
    Some(BranchPull {
        state,
        base: pull["baseRefName"].as_str()?.to_owned(),
        head: pull["headRefOid"].as_str()?.to_owned(),
        fork: pull["isCrossRepository"].as_bool()?,
    })
}

/// A repository's pull requests held in memory, for tests of code that closes leads.
#[derive(Clone, Debug, Default)]
pub struct FakeBranchPulls {
    /// Each head branch and a pull request of it.
    pub pulls: Vec<(String, BranchPull)>,
}

impl BranchPulls for FakeBranchPulls {
    fn branch_pulls(&self, branch: &str, _cwd: &Path) -> Result<Vec<BranchPull>, GhError> {
        Ok(self
            .pulls
            .iter()
            .filter(|(head, _)| head == branch)
            .map(|(_, pull)| pull.clone())
            .collect())
    }
}

/// What a conditional GET found: the resource as it is now, or no change since the ETag sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fetched<T> {
    Fresh { etag: Option<String>, value: T },
    NotModified,
}

/// What `gh event listen` said about a pull request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Heard {
    /// The event stream attached (again): what happened before it is not replayed.
    Attached,
    /// A check suite completed or the head moved.
    Changed,
    /// The listener ended, and why.
    Ended(String),
}

/// The events `gh event listen` names, one listener per pull request.
pub const LISTEN_EVENTS: &str = "com.github.pull_request.check_suite.status.changed.v1,\
                                 com.github.pull_request.head.changed.v1";
/// How many entries one page of a list holds.
const PAGE: usize = 100;

/// The most pages of the latest workflow runs one read looks through: a thousand runs.
pub const RUN_PAGES: usize = 10;
/// How long one listener may run: an event subscription expires after 24 hours.
const LISTEN_TIMEOUT: Duration = Duration::from_secs(24 * 3600);

/// A running `gh event listen`; its process group is killed when this drops.
pub struct Listener {
    heard: mpsc_async::UnboundedReceiver<Heard>,
    group: Option<i32>,
}

impl Listener {
    /// A listener fed by `heard` instead of a process, for fakes.
    pub fn from_channel(heard: mpsc_async::UnboundedReceiver<Heard>) -> Listener {
        Listener { heard, group: None }
    }

    /// What the listener says next; none once it has said [`Heard::Ended`].
    pub async fn next(&mut self) -> Option<Heard> {
        self.heard.recv().await
    }

    /// What it has said already and not been asked for, without waiting.
    pub fn ready(&mut self) -> Vec<Heard> {
        std::iter::from_fn(|| self.heard.try_recv().ok()).collect()
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        if let Some(group) = self.group.and_then(Pid::from_raw) {
            let _ = kill_process_group(group, Signal::KILL);
        }
    }
}

/// The pull requests and checks of GitHub, as a wait on CI reads them.
pub trait PullRequests: Send + Sync + 'static {
    /// The URL of the pull request `pr` names (a number, a URL or a branch), seen from `cwd`.
    fn url(&self, pr: &str, cwd: &Path) -> Result<String, GhError>;
    /// The URL of the repo of the checkout at `cwd`.
    fn repo_url(&self, cwd: &Path) -> Result<String, GhError>;
    /// The head commit of the pull request, or the branch's latest, unless it has not changed
    /// since `etag`.
    fn head(&self, on: &Watched, etag: Option<&str>) -> Result<Fetched<String>, GhError>;
    /// The check runs on `head`, every page of them, unless they have not changed since `etag`.
    /// Only a single page carries an ETag: one of page 1 says nothing of page 2.
    fn check_runs(
        &self,
        on: &Watched,
        head: &str,
        etag: Option<&str>,
    ) -> Result<Fetched<Vec<CheckRun>>, GhError>;
    /// The commit statuses on `head`, the latest of each context, as runs: unless they have not
    /// changed since `etag`.
    fn statuses(
        &self,
        on: &Watched,
        head: &str,
        etag: Option<&str>,
    ) -> Result<Fetched<Vec<CheckRun>>, GhError>;
    /// The GitHub Actions workflow runs on `head`, every page of them, unless they have not
    /// changed since `etag`: a run queued behind its concurrency group has no check runs yet.
    fn workflow_runs(
        &self,
        on: &Watched,
        head: &str,
        etag: Option<&str>,
    ) -> Result<Fetched<Vec<WorkflowRun>>, GhError>;
    /// The log of a GitHub Actions job.
    fn job_log(&self, on: &Watched, job: u64) -> Result<String, GhError>;
    /// Starts listening for the pull request's check suites and head; call it inside the
    /// daemon's runtime.
    fn listen(&self, pr: &PullRequest) -> Result<Listener, GhError>;
}

impl Gh {
    /// `gh api -i` on `path` with `etag` as If-None-Match: GitHub's answer, whatever its
    /// status (gh exits 1 on a 304 too).
    fn answer(&self, host: &str, path: &str, etag: Option<&str>) -> Result<Answer, GhError> {
        let mut cmd = Command::new("gh");
        cmd.args(["api", "--hostname", host, "-i"]);
        if let Some(etag) = etag {
            cmd.arg("-H").arg(format!("If-None-Match: {etag}"));
        }
        cmd.arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let output = process::run(cmd, TIMEOUT).map_err(|e| GhError(e.to_string()))?;
        let text = String::from_utf8_lossy(&output.stdout);
        let Some((status, etag, body)) = http_response(&text) else {
            return Err(failed(&output.stderr));
        };
        Ok(Answer {
            status,
            etag,
            body: body.to_owned(),
            stderr: output.stderr,
        })
    }

    /// [`Gh::answer`] read as JSON: [`Fetched::NotModified`] on a 304, an error on any status
    /// but a 2xx.
    fn conditional(
        &self,
        host: &str,
        path: &str,
        etag: Option<&str>,
    ) -> Result<Fetched<Value>, GhError> {
        self.answer(host, path, etag)?.fetched(path)
    }

    /// Every entry of the list `list` in a paged response at `path` (which has a query
    /// already): page 1 sent with `etag`, then the pages after it that `total_count` says
    /// exist. A list on more than one page comes without an ETag, so the next read fetches it
    /// whole.
    fn paged(
        &self,
        host: &str,
        path: &str,
        list: &str,
        etag: Option<&str>,
    ) -> Result<Fetched<Vec<Value>>, GhError> {
        let (mut etag, page) = match self.conditional(host, path, etag)? {
            Fetched::NotModified => return Ok(Fetched::NotModified),
            Fetched::Fresh { etag, value } => (etag, value),
        };
        let total = page["total_count"]
            .as_u64()
            .and_then(|total| usize::try_from(total).ok())
            .unwrap_or(0);
        let mut all = entries(&page, list);
        let mut number = 1;
        while all.len() < total {
            number += 1;
            etag = None;
            let more = match self.conditional(host, &format!("{path}&page={number}"), None)? {
                Fetched::Fresh { value, .. } => entries(&value, list),
                Fetched::NotModified => Vec::new(),
            };
            if more.is_empty() {
                break;
            }
            all.extend(more);
        }
        Ok(Fetched::Fresh { etag, value: all })
    }
}

impl PullRequests for Gh {
    fn url(&self, pr: &str, cwd: &Path) -> Result<String, GhError> {
        let mut cmd = Command::new("gh");
        cmd.args(["pr", "view", pr, "--json", "url", "--jq", ".url"])
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let output = process::run(cmd, TIMEOUT).map_err(|e| GhError(e.to_string()))?;
        if !output.status.success() {
            return Err(failed(&output.stderr));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }

    fn repo_url(&self, cwd: &Path) -> Result<String, GhError> {
        let mut cmd = Command::new("gh");
        cmd.args(["repo", "view", "--json", "url", "--jq", ".url"])
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let output = process::run(cmd, TIMEOUT).map_err(|e| GhError(e.to_string()))?;
        if !output.status.success() {
            return Err(failed(&output.stderr));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }

    fn head(&self, on: &Watched, etag: Option<&str>) -> Result<Fetched<String>, GhError> {
        let (path, sha) = match on {
            Watched::Pull(pr) => (
                format!("repos/{}/{}/pulls/{}", pr.owner, pr.repo, pr.number),
                "/head/sha",
            ),
            Watched::Branch(branch) => (
                format!(
                    "repos/{}/{}/branches/{}",
                    branch.owner, branch.repo, branch.name
                ),
                "/commit/sha",
            ),
        };
        match self.conditional(on.host(), &path, etag)? {
            Fetched::NotModified => Ok(Fetched::NotModified),
            Fetched::Fresh { etag, value } => {
                let head = value
                    .pointer(sha)
                    .and_then(Value::as_str)
                    .ok_or_else(|| GhError(format!("GitHub's {path} names no head commit")))?;
                Ok(Fetched::Fresh {
                    etag,
                    value: head.to_owned(),
                })
            }
        }
    }

    fn check_runs(
        &self,
        on: &Watched,
        head: &str,
        etag: Option<&str>,
    ) -> Result<Fetched<Vec<CheckRun>>, GhError> {
        let path = format!(
            "repos/{}/{}/commits/{head}/check-runs?per_page={PAGE}",
            on.owner(),
            on.repo()
        );
        Ok(match self.paged(on.host(), &path, "check_runs", etag)? {
            Fetched::NotModified => Fetched::NotModified,
            Fetched::Fresh { etag, value } => Fetched::Fresh {
                etag,
                value: value.iter().filter_map(check_run).collect(),
            },
        })
    }

    fn statuses(
        &self,
        on: &Watched,
        head: &str,
        etag: Option<&str>,
    ) -> Result<Fetched<Vec<CheckRun>>, GhError> {
        let path = format!(
            "repos/{}/{}/commits/{head}/status?per_page={PAGE}",
            on.owner(),
            on.repo()
        );
        Ok(match self.paged(on.host(), &path, "statuses", etag)? {
            Fetched::NotModified => Fetched::NotModified,
            Fetched::Fresh { etag, value } => Fetched::Fresh {
                etag,
                value: value.iter().filter_map(status).collect(),
            },
        })
    }

    fn workflow_runs(
        &self,
        on: &Watched,
        head: &str,
        etag: Option<&str>,
    ) -> Result<Fetched<Vec<WorkflowRun>>, GhError> {
        let path = format!(
            "repos/{}/{}/actions/runs?head_sha={head}&per_page={PAGE}",
            on.owner(),
            on.repo()
        );
        Ok(match self.paged(on.host(), &path, "workflow_runs", etag)? {
            Fetched::NotModified => Fetched::NotModified,
            Fetched::Fresh { etag, value } => Fetched::Fresh {
                etag,
                value: value.iter().filter_map(workflow_run).collect(),
            },
        })
    }

    fn job_log(&self, on: &Watched, job: u64) -> Result<String, GhError> {
        let mut cmd = Command::new("gh");
        // A job's log is full of colour codes, which gh only passes through with the flag; the
        // tail strips them.
        cmd.args(["api", "--hostname", on.host(), "--allow-escape-sequences"])
            .arg(format!(
                "repos/{}/{}/actions/jobs/{job}/logs",
                on.owner(),
                on.repo()
            ))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let output = process::run(cmd, TIMEOUT).map_err(|e| GhError(e.to_string()))?;
        if !output.status.success() {
            return Err(failed(&output.stderr));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn listen(&self, pr: &PullRequest) -> Result<Listener, GhError> {
        let mut cmd = tokio::process::Command::new("gh");
        cmd.args(["event", "listen", "--resource", &pr.url()])
            .args(["--event", LISTEN_EVENTS, "--follow"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true);
        let mut child = cmd
            .spawn()
            .map_err(|e| GhError(format!("cannot start gh event listen: {e}")))?;
        let group = child.id().and_then(|pid| i32::try_from(pid).ok());
        let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
            return Err(GhError(
                "gh event listen has no stdout or stderr".to_owned(),
            ));
        };
        let (tx, heard) = mpsc_async::unbounded_channel();
        tokio::spawn(async move {
            let said = tokio::time::timeout(LISTEN_TIMEOUT, async {
                let mut stdout = BufReader::new(stdout).lines();
                let mut stderr = BufReader::new(stderr).lines();
                let (mut out_open, mut err_open) = (true, true);
                let mut last = String::new();
                while out_open || err_open {
                    tokio::select! {
                        line = stdout.next_line(), if out_open => match line {
                            Ok(Some(_)) => { let _ = tx.send(Heard::Changed); }
                            _ => out_open = false,
                        },
                        line = stderr.next_line(), if err_open => match line {
                            Ok(Some(line)) => {
                                if !line.trim().is_empty() {
                                    line.trim().clone_into(&mut last);
                                }
                                let _ = tx.send(Heard::Attached);
                            }
                            _ => err_open = false,
                        },
                    }
                }
                let status = child.wait().await;
                match status {
                    Ok(status) if last.is_empty() => format!("gh event listen ended ({status})"),
                    Ok(_) => last,
                    Err(e) => format!("lost gh event listen: {e}"),
                }
            })
            .await;
            let why = said.unwrap_or_else(|_| {
                // Killed here, not when the listener drops: its reader may be busy for a while.
                if let Some(group) = group.and_then(Pid::from_raw) {
                    let _ = kill_process_group(group, Signal::KILL);
                }
                format!(
                    "gh event listen outlived {}h and was stopped",
                    LISTEN_TIMEOUT.as_secs() / 3600
                )
            });
            let _ = tx.send(Heard::Ended(why));
        });
        Ok(Listener { heard, group })
    }
}

/// The status, ETag and body of what `gh api -i` printed: a status line, headers, a blank
/// line, then the body. None when it printed no response.
pub(crate) fn http_response(text: &str) -> Option<(u16, Option<String>, &str)> {
    let (head, body) = text
        .split_once("\r\n\r\n")
        .or_else(|| text.split_once("\n\n"))
        .unwrap_or((text, ""));
    let mut lines = head.lines();
    let status = lines
        .next()?
        .strip_prefix("HTTP/")?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()?;
    let etag = lines.find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.trim()
            .eq_ignore_ascii_case("etag")
            .then(|| value.trim().to_owned())
    });
    Some((status, etag, body))
}

/// One entry of a `check-runs` response; none when it lacks a field.
fn check_run(run: &Value) -> Option<CheckRun> {
    Some(CheckRun {
        id: run["id"].as_u64()?,
        name: run["name"].as_str()?.to_owned(),
        status: run["status"].as_str()?.to_owned(),
        conclusion: run["conclusion"].as_str().map(str::to_owned),
        url: run["html_url"]
            .as_str()
            .or_else(|| run["details_url"].as_str())
            .unwrap_or_default()
            .to_owned(),
        app: run["app"]["slug"].as_str().map(str::to_owned),
        suite: run["check_suite"]["id"].as_u64(),
    })
}

/// One entry of an `actions/runs` response; none when it lacks a field.
fn workflow_run(run: &Value) -> Option<WorkflowRun> {
    Some(WorkflowRun {
        id: run["id"].as_u64()?,
        name: run["name"].as_str().unwrap_or_default().to_owned(),
        status: run["status"].as_str()?.to_owned(),
        suite: run["check_suite_id"].as_u64(),
    })
}

/// One commit status as a run: `pending` is still running, `success`, `failure` and `error`
/// are its conclusion.
fn status(status: &Value) -> Option<CheckRun> {
    let state = status["state"].as_str()?;
    let finished = state != "pending";
    Some(CheckRun {
        id: status["id"].as_u64().unwrap_or(0),
        name: status["context"].as_str()?.to_owned(),
        status: if finished { "completed" } else { "pending" }.to_owned(),
        conclusion: finished.then(|| state.to_owned()),
        url: status["target_url"].as_str().unwrap_or_default().to_owned(),
        app: None,
        suite: None,
    })
}

/// The entries of the list `list` in one page of a response.
fn entries(page: &Value, list: &str) -> Vec<Value> {
    page[list].as_array().cloned().unwrap_or_default()
}

/// gh's first line on stderr.
pub(crate) fn failed(stderr: &[u8]) -> GhError {
    GhError(
        String::from_utf8_lossy(stderr)
            .lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("it failed and said nothing")
            .trim()
            .to_owned(),
    )
}

/// The host the CI watcher reads its repos on.
pub const HOST: &str = "github.com";

/// An open pull request: its number, branch, head commit and where a person reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenPull {
    pub number: u64,
    pub branch: String,
    pub head: String,
    pub url: String,
}

/// What the CI watcher reads of a repo (`owner/name` on [`HOST`]): its self-hosted runners,
/// its workflow runs and their jobs, its open pull requests' checks and its main's.
pub trait Actions: Send + Sync + 'static {
    fn runners(&self, repo: &str) -> Result<Vec<Runner>, GhError>;
    /// The ids of the workflow runs queued or in progress.
    fn active_runs(&self, repo: &str) -> Result<Vec<u64>, GhError>;
    /// The ids of the latest workflow runs updated at or after `since` (milliseconds since the
    /// epoch), whatever their status: a run that queued and completed between two reads, or
    /// the re-run of an earlier one. GitHub lists runs newest created first, so the pages are
    /// read until one is not full or holds a run created before `since`, at most
    /// [`RUN_PAGES`] of them: a re-run that queued and completed between two reads, of a run
    /// created before the first of them and listed past the page where that stops, is missed.
    fn runs_since(&self, repo: &str, since: i64) -> Result<Vec<u64>, GhError>;
    /// The jobs of every attempt of the workflow run `run`: a re-run's earlier jobs keep
    /// their times.
    fn jobs(&self, repo: &str, run: u64) -> Result<Vec<Job>, GhError>;
    fn open_pulls(&self, repo: &str) -> Result<Vec<OpenPull>, GhError>;
    /// The latest head commit of `branch`; none when the repo has no such branch.
    fn branch_head(&self, repo: &str, branch: &str) -> Result<Option<String>, GhError>;
    /// The check runs and commit statuses on the commit `head`: a pull request's head, or a
    /// branch's.
    fn checks(&self, repo: &str, head: &str) -> Result<Vec<CheckRun>, GhError>;
    /// The GitHub Actions workflow runs on the commit `head`: a run queued behind its
    /// concurrency group has no check runs yet.
    fn head_runs(&self, repo: &str, head: &str) -> Result<Vec<WorkflowRun>, GhError>;
    /// Called after each round of reads: forgets what that round didn't read again.
    fn sweep(&self) {}
}

/// One of the owner's repos as GitHub lists them, for the Docket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnedRepo {
    /// `owner/name`.
    pub name: String,
    pub archived: bool,
    pub fork: bool,
    /// How many issues and PRs it has open.
    pub open: u64,
}

/// What the Docket reads of GitHub (#265): the repos `owner` owns, and each one's issues and PRs.
pub trait DocketReads: Send + Sync + 'static {
    /// Every repo `owner` owns, private ones included, as gh's signed-in owner sees them.
    fn owned_repos(&self, owner: &str) -> Result<Vec<OwnedRepo>, GhError>;
    /// Every open issue and PR of `repo`, each PR with its head branch.
    fn open_issues(&self, repo: &str) -> Result<Vec<Found>, GhError>;
    /// Every issue and PR of `repo` changed at or after `since` (milliseconds since the epoch),
    /// open or closed, a PR with no head branch (`""`).
    fn issues_since(&self, repo: &str, since: i64) -> Result<Vec<Found>, GhError>;
    /// Called after each round of reads: forgets what that round didn't read again.
    fn sweep(&self) {}
}

/// The Actions API through gh, each read conditional: every page sends back the ETag of the
/// last answer to the same path, and GitHub answers an unchanged one with a `304 Not Modified`
/// that costs no rate limit.
#[derive(Default)]
pub struct GhActions {
    pages: Cache<Value>,
    /// Each branch's head commit; none when the repo has no such branch.
    heads: Cache<Option<String>>,
}

/// The last answer to each path, with its ETag.
struct Cache<T> {
    entries: Mutex<HashMap<String, Cached<T>>>,
}

struct Cached<T> {
    etag: String,
    value: T,
    /// Read since the last sweep.
    used: bool,
}

impl<T> Default for Cache<T> {
    fn default() -> Self {
        Cache {
            entries: Mutex::new(HashMap::new()),
        }
    }
}

impl<T: Clone> Cache<T> {
    fn entries(&self) -> std::sync::MutexGuard<'_, HashMap<String, Cached<T>>> {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// `fetch` called with the ETag of the last answer at `path`; a 304 answers that again.
    fn read(
        &self,
        path: &str,
        fetch: impl FnOnce(Option<&str>) -> Result<Fetched<T>, GhError>,
    ) -> Result<T, GhError> {
        let etag = self.entries().get(path).map(|cached| cached.etag.clone());
        match fetch(etag.as_deref())? {
            Fetched::Fresh {
                etag: Some(etag),
                value,
            } => {
                let cached = Cached {
                    etag,
                    value: value.clone(),
                    used: true,
                };
                self.entries().insert(path.to_owned(), cached);
                Ok(value)
            }
            Fetched::Fresh { etag: None, value } => {
                self.entries().remove(path);
                Ok(value)
            }
            Fetched::NotModified => self
                .entries()
                .get_mut(path)
                .map(|cached| {
                    cached.used = true;
                    cached.value.clone()
                })
                .ok_or_else(|| {
                    GhError(format!(
                        "GitHub answered {path} 304 Not Modified to a read without an ETag; retry"
                    ))
                }),
        }
    }

    fn sweep(&self) {
        self.entries()
            .retain(|_, cached| std::mem::take(&mut cached.used));
    }
}

impl Actions for GhActions {
    fn runners(&self, repo: &str) -> Result<Vec<Runner>, GhError> {
        let path = format!("repos/{repo}/actions/runners?per_page={PAGE}");
        Ok(self
            .list(&path, "runners")?
            .iter()
            .filter_map(runner)
            .collect())
    }

    fn active_runs(&self, repo: &str) -> Result<Vec<u64>, GhError> {
        let mut ids = Vec::new();
        for status in ["queued", "in_progress"] {
            let path = format!("repos/{repo}/actions/runs?status={status}&per_page={PAGE}");
            ids.extend(
                self.list(&path, "workflow_runs")?
                    .iter()
                    .filter_map(|run| run["id"].as_u64()),
            );
        }
        ids.sort_unstable();
        ids.dedup();
        Ok(ids)
    }

    fn runs_since(&self, repo: &str, since: i64) -> Result<Vec<u64>, GhError> {
        let at = |run: &Value, key: &str| {
            run[key]
                .as_str()
                .and_then(Timestamp::parse)
                .map(Timestamp::unix_millis)
        };
        let path = format!("repos/{repo}/actions/runs?per_page={PAGE}");
        let mut ids = Vec::new();
        for number in 1..=RUN_PAGES {
            let page = if number == 1 {
                self.page(&path)?
            } else {
                self.page(&format!("{path}&page={number}"))?
            };
            let runs = entries(&page, "workflow_runs");
            ids.extend(
                runs.iter()
                    .filter(|run| at(run, "updated_at").is_some_and(|updated| updated >= since))
                    .filter_map(|run| run["id"].as_u64()),
            );
            // Newest created first: a page that reaches past `since` is the last that can
            // hold a run created after it.
            let older = runs
                .last()
                .and_then(|run| at(run, "created_at"))
                .is_none_or(|created| created < since);
            if runs.len() < PAGE || older {
                break;
            }
        }
        Ok(ids)
    }

    fn jobs(&self, repo: &str, run: u64) -> Result<Vec<Job>, GhError> {
        let path = format!("repos/{repo}/actions/runs/{run}/jobs?filter=all&per_page={PAGE}");
        Ok(self
            .list(&path, "jobs")?
            .iter()
            .filter_map(|value| job(value, run))
            .collect())
    }

    fn open_pulls(&self, repo: &str) -> Result<Vec<OpenPull>, GhError> {
        let path = format!("repos/{repo}/pulls?state=open&per_page={PAGE}");
        Ok(self.list(&path, "")?.iter().filter_map(open_pull).collect())
    }

    fn branch_head(&self, repo: &str, branch: &str) -> Result<Option<String>, GhError> {
        let path = format!("repos/{repo}/branches/{branch}");
        self.heads.read(&path, |etag| {
            let answer = Gh.answer(HOST, &path, etag)?;
            if answer.no_branch() {
                return Ok(Fetched::Fresh {
                    etag: None,
                    value: None,
                });
            }
            Ok(match answer.fetched(&path)? {
                Fetched::NotModified => Fetched::NotModified,
                Fetched::Fresh { etag, value } => Fetched::Fresh {
                    etag,
                    value: Some(
                        value["commit"]["sha"]
                            .as_str()
                            .ok_or_else(|| {
                                GhError(format!("GitHub's {path} names no head commit"))
                            })?
                            .to_owned(),
                    ),
                },
            })
        })
    }

    fn checks(&self, repo: &str, head: &str) -> Result<Vec<CheckRun>, GhError> {
        named(repo)?;
        let runs = format!("repos/{repo}/commits/{head}/check-runs?per_page={PAGE}");
        let statuses = format!("repos/{repo}/commits/{head}/status?per_page={PAGE}");
        let mut checks: Vec<CheckRun> = self
            .list(&runs, "check_runs")?
            .iter()
            .filter_map(check_run)
            .collect();
        checks.extend(self.list(&statuses, "statuses")?.iter().filter_map(status));
        Ok(checks)
    }

    fn head_runs(&self, repo: &str, head: &str) -> Result<Vec<WorkflowRun>, GhError> {
        named(repo)?;
        let path = format!("repos/{repo}/actions/runs?head_sha={head}&per_page={PAGE}");
        Ok(self
            .list(&path, "workflow_runs")?
            .iter()
            .filter_map(workflow_run)
            .collect())
    }

    fn sweep(&self) {
        self.pages.sweep();
        self.heads.sweep();
    }
}

/// The Docket's reads through the same conditional pages as the CI watcher's: an unchanged
/// list costs a `304 Not Modified` and no rate limit.
impl DocketReads for GhActions {
    fn owned_repos(&self, owner: &str) -> Result<Vec<OwnedRepo>, GhError> {
        // The signed-in owner's own repos, private ones too: `users/{owner}/repos` lists only
        // the public ones.
        let path = format!("user/repos?affiliation=owner&per_page={PAGE}");
        Ok(self
            .list(&path, "")?
            .iter()
            .filter_map(owned_repo)
            .filter(|repo| {
                repo.name
                    .split_once('/')
                    .is_some_and(|(of, _)| of.eq_ignore_ascii_case(owner))
            })
            .collect())
    }

    fn open_issues(&self, repo: &str) -> Result<Vec<Found>, GhError> {
        named(repo)?;
        let path = format!("repos/{repo}/issues?state=open&per_page={PAGE}");
        let mut found: Vec<Found> = self
            .list(&path, "")?
            .iter()
            .filter_map(|item| found_issue(repo, item))
            .collect();
        if found.iter().any(|found| found.pull.is_some()) {
            let pulls = self.open_pulls(repo)?;
            for found in &mut found {
                let number = found.number;
                if let Some(pull) = found.pull.as_mut()
                    && let Some(open) = pulls.iter().find(|open| open.number == number)
                {
                    pull.head.clone_from(&open.branch);
                }
            }
        }
        Ok(found)
    }

    fn issues_since(&self, repo: &str, since: i64) -> Result<Vec<Found>, GhError> {
        named(repo)?;
        let since = Timestamp::from_unix_millis(since.div_euclid(1000) * 1000).to_string();
        let since = since.replace(".000Z", "Z");
        let path = format!("repos/{repo}/issues?state=all&since={since}&per_page={PAGE}");
        Ok(self
            .list(&path, "")?
            .iter()
            .filter_map(|item| found_issue(repo, item))
            .collect())
    }

    fn sweep(&self) {
        self.pages.sweep();
        self.heads.sweep();
    }
}

/// One repo of a repos listing; none when it lacks a field.
fn owned_repo(value: &Value) -> Option<OwnedRepo> {
    Some(OwnedRepo {
        name: value["full_name"].as_str()?.to_owned(),
        archived: value["archived"].as_bool()?,
        fork: value["fork"].as_bool()?,
        open: value["open_issues_count"].as_u64().unwrap_or(0),
    })
}

/// One issue or PR of `repo`'s issues listing as the Docket counts it: no title or author is
/// kept. None when it lacks a field.
fn found_issue(repo: &str, value: &Value) -> Option<Found> {
    let moment = |key: &str| Timestamp::parse(value[key].as_str()?).map(Timestamp::unix_millis);
    Some(Found {
        repo: repo.to_owned(),
        number: value["number"].as_u64()?,
        archived: false,
        fork: false,
        pull: value["pull_request"].is_object().then(|| FoundPull {
            draft: value["draft"] == true,
            head: String::new(),
        }),
        labels: value["labels"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|label| label["name"].as_str().map(str::to_owned))
            .collect(),
        created: moment("created_at")?,
        closed: moment("closed_at"),
    })
}

/// The Docket's reads held in memory, for tests of code that reads them.
#[derive(Default)]
pub struct FakeDocketReads {
    pub repos: Vec<OwnedRepo>,
    /// Each repo's open issues and PRs.
    pub open: Vec<(String, Vec<Found>)>,
    /// Each repo's issues and PRs changed since the day began.
    pub today: Vec<(String, Vec<Found>)>,
    /// What every read fails with, while set.
    pub failing: Option<String>,
}

impl DocketReads for FakeDocketReads {
    fn owned_repos(&self, _owner: &str) -> Result<Vec<OwnedRepo>, GhError> {
        self.failing
            .clone()
            .map_or_else(|| Ok(self.repos.clone()), |why| Err(GhError(why)))
    }

    fn open_issues(&self, repo: &str) -> Result<Vec<Found>, GhError> {
        Self::of(&self.open, repo, self.failing.as_deref())
    }

    fn issues_since(&self, repo: &str, _since: i64) -> Result<Vec<Found>, GhError> {
        Self::of(&self.today, repo, self.failing.as_deref())
    }
}

impl FakeDocketReads {
    fn of(
        lists: &[(String, Vec<Found>)],
        repo: &str,
        failing: Option<&str>,
    ) -> Result<Vec<Found>, GhError> {
        if let Some(why) = failing {
            return Err(GhError(why.to_owned()));
        }
        Ok(lists
            .iter()
            .find(|(name, _)| name == repo)
            .map(|(_, found)| found.clone())
            .unwrap_or_default())
    }
}

impl GhActions {
    /// Every entry of the list `list` in the pages at `path` (`?` and a query, without
    /// `page`), each page read on its own ETag; `""` for a page that is the list.
    fn list(&self, path: &str, list: &str) -> Result<Vec<Value>, GhError> {
        let mut all = Vec::new();
        for number in 1.. {
            let page = if number == 1 {
                self.page(path)?
            } else {
                self.page(&format!("{path}&page={number}"))?
            };
            let page = if list.is_empty() {
                page.as_array().cloned().unwrap_or_default()
            } else {
                entries(&page, list)
            };
            let more = page.len() >= PAGE;
            all.extend(page);
            if !more {
                break;
            }
        }
        Ok(all)
    }

    /// The answer at `path`, or the last one while GitHub says it has not changed.
    fn page(&self, path: &str) -> Result<Value, GhError> {
        self.pages
            .read(path, |etag| Gh.conditional(HOST, path, etag))
    }
}

/// Refuses a `[ci] repos` entry that would build a path GitHub reads as another.
fn named(repo: &str) -> Result<(), GhError> {
    if factory_core::fleet::is_repo(repo) {
        Ok(())
    } else {
        Err(GhError(format!(
            "{repo:?} is not owner/name; fix [ci] repos in the config"
        )))
    }
}

/// One entry of a `runners` response; none when it lacks a field.
fn runner(value: &Value) -> Option<Runner> {
    Some(Runner {
        id: value["id"].as_u64()?,
        name: value["name"].as_str()?.to_owned(),
        state: RunnerState::of(value["status"].as_str()?, value["busy"].as_bool()?),
    })
}

/// One entry of a run's `jobs` response; none when it lacks a field. GitHub sets
/// `started_at` on a job still queued, so it counts only once the job left the queue.
fn job(value: &Value, run: u64) -> Option<Job> {
    let time = |key: &str| {
        value[key]
            .as_str()
            .and_then(Timestamp::parse)
            .map(Timestamp::unix_millis)
    };
    let status = value["status"].as_str()?.to_owned();
    let mut job = Job {
        id: value["id"].as_u64()?,
        run_id: value["run_id"].as_u64().unwrap_or(run),
        name: value["name"].as_str()?.to_owned(),
        status,
        conclusion: value["conclusion"].as_str().map(str::to_owned),
        runner: value["runner_name"]
            .as_str()
            .filter(|name| !name.is_empty())
            .map(str::to_owned),
        queued: time("created_at"),
        started: time("started_at"),
        finished: time("completed_at"),
        labels: value["labels"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|label| label.as_str().map(str::to_owned))
            .collect(),
    };
    if job.waiting() {
        job.started = None;
    }
    if !job.completed() {
        job.finished = None;
    }
    Some(job)
}

/// One entry of a `pulls` response; none when it lacks a field.
fn open_pull(value: &Value) -> Option<OpenPull> {
    Some(OpenPull {
        number: value["number"].as_u64()?,
        branch: value["head"]["ref"].as_str()?.to_owned(),
        head: value["head"]["sha"].as_str()?.to_owned(),
        url: value["html_url"].as_str()?.to_owned(),
    })
}

/// A repo's CI held in memory, for tests of code that watches it.
#[derive(Default)]
pub struct FakeActions {
    pub state: Mutex<FakeFleet>,
}

#[derive(Default)]
pub struct FakeFleet {
    pub runners: Vec<Runner>,
    /// Each workflow run's id and jobs; a run counts as active while a job of it is not
    /// completed.
    pub runs: Vec<(u64, Vec<Job>)>,
    /// Each open pull request and the runs on its head.
    pub pulls: Vec<(OpenPull, Vec<CheckRun>)>,
    /// Each branch's latest head and the runs on it.
    pub branches: Vec<(String, String, Vec<CheckRun>)>,
    /// Each head commit and the workflow runs on it.
    pub workflows: Vec<(String, Vec<WorkflowRun>)>,
    /// What every read fails with, while set.
    pub failing: Option<String>,
    /// How many reads were made.
    pub reads: u64,
}

impl FakeActions {
    fn read(&self) -> Result<std::sync::MutexGuard<'_, FakeFleet>, GhError> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.reads += 1;
        match &state.failing {
            Some(why) => Err(GhError(why.clone())),
            None => Ok(state),
        }
    }
}

impl Actions for FakeActions {
    fn runners(&self, _repo: &str) -> Result<Vec<Runner>, GhError> {
        Ok(self.read()?.runners.clone())
    }

    fn active_runs(&self, _repo: &str) -> Result<Vec<u64>, GhError> {
        Ok(self
            .read()?
            .runs
            .iter()
            .filter(|(_, jobs)| jobs.iter().any(|job| !job.completed()))
            .map(|(id, _)| *id)
            .collect())
    }

    fn runs_since(&self, _repo: &str, since: i64) -> Result<Vec<u64>, GhError> {
        Ok(self
            .read()?
            .runs
            .iter()
            .filter(|(_, jobs)| jobs.iter().any(|job| job.queued >= Some(since)))
            .map(|(id, _)| *id)
            .collect())
    }

    fn jobs(&self, _repo: &str, run: u64) -> Result<Vec<Job>, GhError> {
        Ok(self
            .read()?
            .runs
            .iter()
            .find(|(id, _)| *id == run)
            .map(|(_, jobs)| jobs.clone())
            .unwrap_or_default())
    }

    fn open_pulls(&self, _repo: &str) -> Result<Vec<OpenPull>, GhError> {
        Ok(self
            .read()?
            .pulls
            .iter()
            .map(|(pull, _)| pull.clone())
            .collect())
    }

    fn branch_head(&self, _repo: &str, branch: &str) -> Result<Option<String>, GhError> {
        Ok(self
            .read()?
            .branches
            .iter()
            .find(|(name, _, _)| name == branch)
            .map(|(_, head, _)| head.clone()))
    }

    fn checks(&self, _repo: &str, head: &str) -> Result<Vec<CheckRun>, GhError> {
        let state = self.read()?;
        let pulls = state
            .pulls
            .iter()
            .filter(|(open, _)| open.head == head)
            .map(|(_, runs)| runs);
        let branches = state
            .branches
            .iter()
            .filter(|(_, at, _)| at == head)
            .map(|(_, _, runs)| runs);
        Ok(pulls.chain(branches).next().cloned().unwrap_or_default())
    }

    fn head_runs(&self, _repo: &str, head: &str) -> Result<Vec<WorkflowRun>, GhError> {
        Ok(self
            .read()?
            .workflows
            .iter()
            .find(|(at, _)| at == head)
            .map(|(_, runs)| runs.clone())
            .unwrap_or_default())
    }
}

/// A GitHub held in memory, for tests of code that waits on CI.
#[derive(Default)]
pub struct FakePullRequests {
    pub state: Mutex<FakeChecks>,
}

#[derive(Default)]
pub struct FakeChecks {
    /// The URL every pull request resolves to; none when no pull request is found.
    pub url: Option<String>,
    pub head: String,
    pub runs: Vec<CheckRun>,
    pub statuses: Vec<CheckRun>,
    /// The workflow runs on the head.
    pub workflows: Vec<WorkflowRun>,
    /// Each job's log.
    pub logs: Vec<(u64, String)>,
    /// Bumped on every change, and served as the ETag.
    pub version: u64,
    /// The listener the next `listen` returns; none makes `listen` fail.
    pub listener: Option<Listener>,
    /// How many times the check runs were read.
    pub reads: u64,
}

impl FakePullRequests {
    fn state(&self) -> std::sync::MutexGuard<'_, FakeChecks> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl PullRequests for FakePullRequests {
    fn url(&self, pr: &str, _cwd: &Path) -> Result<String, GhError> {
        self.state()
            .url
            .clone()
            .ok_or_else(|| GhError(format!("no pull request {pr}")))
    }

    fn repo_url(&self, _cwd: &Path) -> Result<String, GhError> {
        let url = self.state().url.clone().unwrap_or_default();
        Ok(url.split("/pull/").next().unwrap_or_default().to_owned())
    }

    fn head(&self, _on: &Watched, etag: Option<&str>) -> Result<Fetched<String>, GhError> {
        let state = self.state();
        Ok(fresh(&state, etag, state.head.clone()))
    }

    fn check_runs(
        &self,
        _on: &Watched,
        _head: &str,
        etag: Option<&str>,
    ) -> Result<Fetched<Vec<CheckRun>>, GhError> {
        let mut state = self.state();
        state.reads += 1;
        Ok(fresh(&state, etag, state.runs.clone()))
    }

    fn statuses(
        &self,
        _on: &Watched,
        _head: &str,
        etag: Option<&str>,
    ) -> Result<Fetched<Vec<CheckRun>>, GhError> {
        let state = self.state();
        Ok(fresh(&state, etag, state.statuses.clone()))
    }

    fn workflow_runs(
        &self,
        _on: &Watched,
        _head: &str,
        etag: Option<&str>,
    ) -> Result<Fetched<Vec<WorkflowRun>>, GhError> {
        let state = self.state();
        Ok(fresh(&state, etag, state.workflows.clone()))
    }

    fn job_log(&self, _on: &Watched, job: u64) -> Result<String, GhError> {
        self.state()
            .logs
            .iter()
            .find(|(id, _)| *id == job)
            .map(|(_, log)| log.clone())
            .ok_or_else(|| GhError(format!("no log for job {job}")))
    }

    fn listen(&self, _pr: &PullRequest) -> Result<Listener, GhError> {
        self.state()
            .listener
            .take()
            .ok_or_else(|| GhError("event subscriptions are not enabled".to_owned()))
    }
}

fn fresh<T>(state: &FakeChecks, etag: Option<&str>, value: T) -> Fetched<T> {
    let current = format!("\"{}\"", state.version);
    if etag == Some(current.as_str()) {
        Fetched::NotModified
    } else {
        Fetched::Fresh {
            etag: Some(current),
            value,
        }
    }
}
