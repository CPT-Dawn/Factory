//! GitHub issues, pull requests and their checks, through `gh`, and the daemon's repeated reads over
//! HTTPS ([`Https`]).

use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use factory_core::ci::{CheckRun, PullRequest, Watched, WorkflowRun, in_url};
use factory_core::docket::{Found, FoundPull};
use factory_core::fleet::{Job, Runner, RunnerState};
use factory_core::github::{Budget, Hold, SLOWER, Said};
use factory_core::timestamp::Timestamp;
use rustix::process::{Pid, Signal, kill_process_group};
use serde_json::Value;
use serde_json::value::RawValue;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc as mpsc_async;

use crate::https::Https;
use crate::process;

/// How long one gh call, or one of the daemon's repeated reads, may take.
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

/// GitHub's answer to one read, and gh's error beside it when its status is one.
pub(crate) struct Answer {
    head: Head,
    body: String,
    stderr: Vec<u8>,
}

impl Answer {
    /// An answer that came without gh, with the error gh gives for its status.
    pub(crate) fn over_https<'a>(
        status: u16,
        headers: impl Iterator<Item = (&'a str, &'a str)>,
        body: String,
    ) -> Answer {
        let message = || {
            let body: Value = serde_json::from_str(&body).ok()?;
            Some(body["message"].as_str()?.to_owned()).filter(|message| !message.is_empty())
        };
        let error = match status {
            ..300 => String::new(),
            _ => message().map_or_else(
                || format!("gh: HTTP {status}"),
                |message| format!("gh: {message} (HTTP {status})"),
            ),
        };
        Answer {
            head: Head::new(status, headers),
            body,
            stderr: error.into_bytes(),
        }
    }

    pub(crate) fn status(&self) -> u16 {
        self.head.status
    }

    /// The body of a 2xx as `parse` reads it, with its ETag, or [`Fetched::NotModified`] on a
    /// 304; gh's error on any other status.
    pub(crate) fn parsed<T>(
        self,
        path: &str,
        parse: impl FnOnce(&str) -> serde_json::Result<T>,
    ) -> Result<Fetched<T>, GhError> {
        match self.head.status {
            304 => Ok(Fetched::NotModified),
            200..=299 => {
                let value = parse(&self.body).map_err(|e| {
                    GhError(format!("GitHub answered {path} with unreadable JSON: {e}"))
                })?;
                Ok(Fetched::Fresh {
                    etag: self.head.etag,
                    value,
                })
            }
            _ => Err(failed(&self.stderr)),
        }
    }

    /// The commit the JSON pointer `sha` finds in the body.
    fn head(self, path: &str, sha: &str) -> Result<Fetched<Option<String>>, GhError> {
        Ok(
            match self.parsed(path, |body| serde_json::from_str::<Value>(body))? {
                Fetched::NotModified => Fetched::NotModified,
                Fetched::Fresh { etag, value } => {
                    let head = value
                        .pointer(sha)
                        .and_then(Value::as_str)
                        .ok_or_else(|| GhError(format!("GitHub's {path} names no head commit")))?;
                    Fetched::Fresh {
                        etag,
                        value: Some(head.to_owned()),
                    }
                }
            },
        )
    }

    /// Whether GitHub answered that the repo has no such branch: a 404 whose body's message
    /// says so.
    fn no_branch(&self) -> bool {
        self.head.status == 404
            && serde_json::from_str::<Value>(&self.body)
                .is_ok_and(|body| body["message"] == NO_BRANCH)
    }
}

/// The issues, pull requests and checks `gh` on PATH sees: an issue from the working directory.
pub struct Gh;

impl Gh {
    /// The issue `issue` names (a number, or an issue URL) as Markdown: `# #<number> <title>`,
    /// a blank line, then its body.
    pub fn issue(&self, issue: &str) -> Result<String, GhError> {
        view(
            issue,
            &["--json", "number,title,body", "--template", TEMPLATE],
        )
    }

    /// The URL of the issue `issue` names: one issue under any spelling.
    pub fn issue_url(&self, issue: &str) -> Result<String, GhError> {
        view(issue, &["--json", "url", "--jq", ".url"]).map(|url| url.trim().to_owned())
    }
}

/// What `gh issue view <issue> <fields…>` prints.
fn view(issue: &str, fields: &[&str]) -> Result<String, GhError> {
    let mut cmd = Command::new("gh");
    cmd.args(["issue", "view", issue]).args(fields);
    printed(cmd, TIMEOUT)
}

/// What `cmd` prints when it exits 0 within `timeout`, else the first line of its complaint.
pub(crate) fn printed(mut cmd: Command, timeout: Duration) -> Result<String, GhError> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = process::run(cmd, timeout).map_err(|e| GhError(e.to_string()))?;
    if !output.status.success() {
        return Err(failed(&output.stderr));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// `cmd`, a `gh api -i`, run on `path` with `etag` as If-None-Match: GitHub's answer within
/// `timeout`, whatever its status (gh exits 1 on a 304 too).
pub(crate) fn answer(
    mut cmd: Command,
    path: &str,
    etag: Option<&str>,
    timeout: Duration,
) -> Result<Answer, GhError> {
    if let Some(etag) = etag {
        cmd.arg("-H").arg(format!("If-None-Match: {etag}"));
    }
    cmd.arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = process::run(cmd, timeout).map_err(|e| GhError(e.to_string()))?;
    let text = String::from_utf8_lossy(&output.stdout);
    let Some((head, body)) = http_response(&text) else {
        return Err(failed(&output.stderr));
    };
    Ok(Answer {
        head,
        body: body.to_owned(),
        stderr: output.stderr,
    })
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

/// What the daemon's reads of one GitHub host share: the budget as its answers told it, and the
/// connections. A read asked for while a rate limit holds fails at once and asks nothing.
pub struct Meter {
    budget: Mutex<Budget>,
    /// The time, in milliseconds since the epoch.
    now: fn() -> i64,
    /// Told the budget each time a hold begins, moves or ends.
    keep: Box<dyn Fn(&Budget) + Send + Sync>,
    /// None when every read goes through `gh api`.
    https: Option<Https>,
}

impl Meter {
    pub fn new(
        budget: Budget,
        now: fn() -> i64,
        keep: impl Fn(&Budget) + Send + Sync + 'static,
        https: Option<Https>,
    ) -> Meter {
        Meter {
            budget: Mutex::new(budget),
            now,
            keep: Box::new(keep),
            https,
        }
    }

    fn locked(&self) -> MutexGuard<'_, Budget> {
        self.budget.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn budget(&self) -> Budget {
        *self.locked()
    }

    /// The hold that stands now.
    pub fn held(&self) -> Option<Hold> {
        self.locked().held((self.now)())
    }

    /// How long to leave between two reads that no wait on CI needs, and that usually have `usual`
    /// between them.
    pub fn pace(&self, usual: i64) -> i64 {
        if self.locked().low((self.now)()) {
            usual.saturating_mul(SLOWER)
        } else {
            usual
        }
    }

    fn may_ask(&self) -> Result<(), GhError> {
        match self.held() {
            Some(_) => Err(GhError("not asked: GitHub's rate limit holds".to_owned())),
            None => Ok(()),
        }
    }

    fn heard(&self, said: &Said) {
        let mut budget = self.locked();
        let before = budget.hold;
        budget.heard(said, (self.now)());
        if budget.hold != before {
            (self.keep)(&budget);
        }
    }

    /// Takes in the error of a call that printed no answer.
    fn failed(&self, why: &str) {
        self.heard(&Said {
            message: why,
            ..Said::default()
        });
    }
}

/// The GitHub at one host, asked within the budget of its [`Meter`].
struct Asker {
    host: String,
    meter: Arc<Meter>,
}

impl Asker {
    /// GitHub's answer to a read of `path`: over HTTPS, or else [`answer`]'s in what is left of
    /// [`TIMEOUT`].
    fn answer(&self, path: &str, etag: Option<&str>) -> Result<Answer, GhError> {
        self.meter.may_ask()?;
        let started = Instant::now();
        let direct = self.meter.https.as_ref();
        let answer = match direct.and_then(|https| https.answer(path, etag)) {
            Some(answer) => Ok(answer),
            None => {
                let mut cmd = Command::new("gh");
                cmd.args(["api", "--hostname", &self.host, "-i"]);
                // In whole seconds, so a gh that hangs is said to have outlived 60 s.
                let spent = Duration::from_secs(started.elapsed().as_secs());
                answer(cmd, path, etag, TIMEOUT.saturating_sub(spent))
            }
        };
        match &answer {
            Ok(answer) => self
                .meter
                .heard(&answer.head.said(&String::from_utf8_lossy(&answer.stderr))),
            Err(GhError(why)) => self.meter.failed(why),
        }
        answer
    }
}

impl Gh {
    /// The URL of the pull request `pr` names (a number, a URL or a branch), seen from `cwd`.
    pub fn url(&self, pr: &str, cwd: &Path) -> Result<String, GhError> {
        let mut cmd = Command::new("gh");
        cmd.args(["pr", "view", pr, "--json", "url", "--jq", ".url"])
            .current_dir(cwd);
        Ok(printed(cmd, TIMEOUT)?.trim().to_owned())
    }

    /// The URL of the repo of the checkout at `cwd`.
    pub fn repo_url(&self, cwd: &Path) -> Result<String, GhError> {
        let mut cmd = Command::new("gh");
        cmd.args(["repo", "view", "--json", "url", "--jq", ".url"])
            .current_dir(cwd);
        Ok(printed(cmd, TIMEOUT)?.trim().to_owned())
    }

    /// Starts listening for the pull request's check suites and head; call it inside the
    /// daemon's runtime.
    pub fn listen(&self, pr: &PullRequest) -> Result<Listener, GhError> {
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

/// What is read of the status line and headers of an answer.
struct Head {
    status: u16,
    etag: Option<String>,
    /// `x-ratelimit-limit`, `-remaining` and `-reset`.
    limit: Option<u32>,
    remaining: Option<u32>,
    reset: Option<i64>,
    retry_after: Option<i64>,
}

impl Head {
    fn new<'a>(status: u16, headers: impl Iterator<Item = (&'a str, &'a str)>) -> Head {
        let mut head = Head {
            status,
            etag: None,
            limit: None,
            remaining: None,
            reset: None,
            retry_after: None,
        };
        for (name, value) in headers {
            let value = value.trim();
            match name.trim().to_ascii_lowercase().as_str() {
                "etag" => head.etag = Some(value.to_owned()),
                "x-ratelimit-limit" => head.limit = value.parse().ok(),
                "x-ratelimit-remaining" => head.remaining = value.parse().ok(),
                "x-ratelimit-reset" => head.reset = value.parse().ok(),
                "retry-after" => head.retry_after = value.parse().ok(),
                _ => {}
            }
        }
        head
    }

    /// What it says of GitHub's limits, with gh's `error` beside it.
    fn said<'a>(&self, error: &'a str) -> Said<'a> {
        Said {
            status: Some(self.status),
            limit: self.limit,
            remaining: self.remaining,
            reset: self.reset,
            retry_after: self.retry_after,
            message: error,
        }
    }
}

/// The head and body of what `gh api -i` printed: a status line, headers, a blank line, then
/// the body. None when it printed no response.
fn http_response(text: &str) -> Option<(Head, &str)> {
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
    let headers = lines.filter_map(|line| line.split_once(':'));
    Some((Head::new(status, headers), body))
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
        started: run["run_started_at"]
            .as_str()
            .and_then(Timestamp::parse)
            .map(Timestamp::unix_millis),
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

/// One of the owner's repos as GitHub lists them, for the Docket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnedRepo {
    /// `owner/name`.
    pub name: String,
    pub archived: bool,
    pub fork: bool,
}

/// What the daemon reads again and again of one GitHub host: for the CI watcher, a repo's
/// (`owner/name`) runners, workflow runs, jobs and checks; for a wait on CI, a head and its checks.
/// Each read is conditional ([`Cache`]): every page sends back the ETag of the last answer to the
/// same path, and GitHub answers an unchanged one with a `304 Not Modified` that costs no rate
/// limit.
///
/// Of each page only the fields read are kept: a page of 100 workflow runs is over a megabyte,
/// and several times that once parsed.
pub struct CiReads {
    asker: Asker,
    runners: Cache<Page<Runner>>,
    runs: Cache<Page<RunTimes>>,
    head_runs: Cache<Page<WorkflowRun>>,
    jobs: Cache<Page<Job>>,
    checks: Cache<Page<CheckRun>>,
    /// Each branch's head commit; none when the repo has no such branch.
    heads: Cache<Option<String>>,
}

/// What the Docket reads (#265): the owner's repos on [`HOST`] with their issues and PRs,
/// conditionally as [`CiReads`] does.
pub struct DocketReads {
    asker: Asker,
    repos: Cache<Page<OwnedRepo>>,
    issues: Cache<Page<Found>>,
}

/// One page of a list, as the reader keeps it.
#[derive(Clone)]
struct Page<T> {
    entries: Vec<T>,
    /// Whether GitHub filled it, so another page may follow.
    full: bool,
}

/// When a workflow run was created and last updated, in milliseconds since the epoch.
#[derive(Clone, Copy)]
struct RunTimes {
    id: u64,
    created: Option<i64>,
    updated: Option<i64>,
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

    /// Forgets the answers to the paths under `within` not read since the last sweep.
    fn sweep(&self, within: &str) {
        self.entries()
            .retain(|path, cached| !path.starts_with(within) || std::mem::take(&mut cached.used));
    }
}

impl CiReads {
    /// The reads of `host`, none answered yet, within the budget of `meter`.
    pub fn on(host: &str, meter: Arc<Meter>) -> CiReads {
        CiReads {
            asker: Asker {
                host: host.to_owned(),
                meter,
            },
            runners: Cache::default(),
            runs: Cache::default(),
            head_runs: Cache::default(),
            jobs: Cache::default(),
            checks: Cache::default(),
            heads: Cache::default(),
        }
    }

    /// Called after each round of reads of `repo` that worked: forgets what that round didn't
    /// read again. Another repo's answers stay, and so do those a failed round never reached, or
    /// the next read of them would send no ETag and be charged in full.
    pub fn sweep(&self, repo: &str) {
        let within = format!("repos/{repo}/");
        self.runners.sweep(&within);
        self.runs.sweep(&within);
        self.head_runs.sweep(&within);
        self.jobs.sweep(&within);
        self.checks.sweep(&within);
        self.heads.sweep(&within);
    }

    /// The log of a GitHub Actions job.
    pub fn job_log(&self, repo: &str, job: u64) -> Result<String, GhError> {
        let Asker { host, meter } = &self.asker;
        meter.may_ask()?;
        let mut cmd = Command::new("gh");
        // A job's log is full of colour codes, which gh only passes through with the flag; the
        // tail strips them.
        cmd.args(["api", "--hostname", host, "--allow-escape-sequences"])
            .arg(format!("repos/{repo}/actions/jobs/{job}/logs"));
        let log = printed(cmd, TIMEOUT);
        if let Err(GhError(why)) = &log {
            meter.failed(why);
        }
        log
    }

    pub fn runners(&self, repo: &str) -> Result<Vec<Runner>, GhError> {
        let path = format!("repos/{repo}/actions/runners?per_page={PAGE}");
        list(&self.asker, &self.runners, &path, "runners", runner)
    }

    /// The ids of the workflow runs queued or in progress.
    pub fn active_runs(&self, repo: &str) -> Result<Vec<u64>, GhError> {
        let mut ids = Vec::new();
        for status in ["queued", "in_progress"] {
            let path = format!("repos/{repo}/actions/runs?status={status}&per_page={PAGE}");
            let runs = list(&self.asker, &self.runs, &path, "workflow_runs", run_times)?;
            ids.extend(runs.iter().map(|run| run.id));
        }
        ids.sort_unstable();
        ids.dedup();
        Ok(ids)
    }

    /// The ids of the latest workflow runs updated at or after `since` (milliseconds since the
    /// epoch), whatever their status: a run that queued and completed between two reads, or
    /// the re-run of an earlier one. GitHub lists runs newest created first, so the pages are
    /// read until one is not full or holds a run created before `since`, at most
    /// [`RUN_PAGES`] of them: a re-run that queued and completed between two reads, of a run
    /// created before the first of them and listed past the page where that stops, is missed.
    pub fn runs_since(&self, repo: &str, since: i64) -> Result<Vec<u64>, GhError> {
        let path = format!("repos/{repo}/actions/runs?per_page={PAGE}");
        let mut ids = Vec::new();
        for number in 1..=RUN_PAGES {
            let runs = page(
                &self.asker,
                &self.runs,
                &path,
                number,
                "workflow_runs",
                run_times,
            )?;
            ids.extend(
                runs.entries
                    .iter()
                    .filter(|run| run.updated.is_some_and(|updated| updated >= since))
                    .map(|run| run.id),
            );
            // Newest created first: a page that reaches past `since` is the last that can
            // hold a run created after it.
            let older = runs
                .entries
                .last()
                .and_then(|run| run.created)
                .is_none_or(|created| created < since);
            if !runs.full || older {
                break;
            }
        }
        Ok(ids)
    }

    /// The jobs of every attempt of the workflow run `run`: a re-run's earlier jobs keep
    /// their times.
    pub fn jobs(&self, repo: &str, run: u64) -> Result<Vec<Job>, GhError> {
        let path = format!("repos/{repo}/actions/runs/{run}/jobs?filter=all&per_page={PAGE}");
        list(&self.asker, &self.jobs, &path, "jobs", |value| {
            job(value, run)
        })
    }

    /// The latest head commit of `branch`; none when the repo has no such branch.
    pub fn branch_head(&self, repo: &str, branch: &str) -> Result<Option<String>, GhError> {
        let path = branch_path(repo, branch);
        self.heads.read(&path, |etag| {
            let answer = self.asker.answer(&path, etag)?;
            if answer.no_branch() {
                return Ok(Fetched::Fresh {
                    etag: None,
                    value: None,
                });
            }
            answer.head(&path, BRANCH_SHA)
        })
    }

    /// The head commit of the pull request, or the branch's latest; a branch the repo doesn't
    /// have is an error.
    pub fn head(&self, on: &Watched) -> Result<String, GhError> {
        let repo = format!("{}/{}", on.owner(), on.repo());
        let (path, sha) = match on {
            Watched::Pull(pr) => (format!("repos/{repo}/pulls/{}", pr.number), "/head/sha"),
            Watched::Branch(branch) => (branch_path(&repo, &branch.name), BRANCH_SHA),
        };
        self.heads
            .read(&path, |etag| {
                self.asker.answer(&path, etag)?.head(&path, sha)
            })?
            .ok_or_else(|| GhError(format!("GitHub's {path} names no head commit")))
    }

    /// The check runs and commit statuses on the commit `head`: a pull request's head, or a
    /// branch's.
    pub fn checks(&self, repo: &str, head: &str) -> Result<Vec<CheckRun>, GhError> {
        named(repo)?;
        let runs = format!("repos/{repo}/commits/{head}/check-runs?per_page={PAGE}");
        let statuses = format!("repos/{repo}/commits/{head}/status?per_page={PAGE}");
        let mut checks = list(&self.asker, &self.checks, &runs, "check_runs", check_run)?;
        checks.extend(list(
            &self.asker,
            &self.checks,
            &statuses,
            "statuses",
            status,
        )?);
        Ok(checks)
    }

    /// The GitHub Actions workflow runs on the commit `head`: a run queued behind its
    /// concurrency group has no check runs yet.
    pub fn head_runs(&self, repo: &str, head: &str) -> Result<Vec<WorkflowRun>, GhError> {
        named(repo)?;
        let path = format!("repos/{repo}/actions/runs?head_sha={head}&per_page={PAGE}");
        list(
            &self.asker,
            &self.head_runs,
            &path,
            "workflow_runs",
            workflow_run,
        )
    }
}

impl DocketReads {
    /// None answered yet, within the budget of `meter`.
    pub fn new(meter: Arc<Meter>) -> DocketReads {
        DocketReads {
            asker: Asker {
                host: HOST.to_owned(),
                meter,
            },
            repos: Cache::default(),
            issues: Cache::default(),
        }
    }

    /// Called after each round of reads: forgets what that round didn't read again.
    pub fn sweep(&self) {
        self.repos.sweep("");
        self.issues.sweep("");
    }

    /// Every repo `owner` owns, private ones included, as gh's signed-in owner sees them.
    pub fn owned_repos(&self, owner: &str) -> Result<Vec<OwnedRepo>, GhError> {
        // The signed-in owner's own repos, private ones too: `users/{owner}/repos` lists only
        // the public ones.
        let path = format!("user/repos?affiliation=owner&per_page={PAGE}");
        let mut repos = list(&self.asker, &self.repos, &path, "", owned_repo)?;
        repos.retain(|repo| {
            repo.name
                .split_once('/')
                .is_some_and(|(of, _)| of.eq_ignore_ascii_case(owner))
        });
        Ok(repos)
    }

    /// Every open issue and PR of the repos gh's signed-in user owns or is a member of, in one
    /// list, so a round costs one read however many repos there are.
    pub fn open_issues(&self) -> Result<Vec<Found>, GhError> {
        let path = format!("user/issues?filter=all&state=open&per_page={PAGE}");
        list(&self.asker, &self.issues, &path, "", found_issue)
    }

    /// Every issue and PR of those repos changed at or after `since` (milliseconds since the
    /// epoch), open or closed.
    pub fn issues_since(&self, since: i64) -> Result<Vec<Found>, GhError> {
        let since = Timestamp::from_unix_millis(since.div_euclid(1000) * 1000).to_string();
        let since = since.replace(".000Z", "Z");
        let path = format!("user/issues?filter=all&state=all&since={since}&per_page={PAGE}");
        list(&self.asker, &self.issues, &path, "", found_issue)
    }
}

/// Where a branch's answer names its latest commit.
const BRANCH_SHA: &str = "/commit/sha";

/// The API path of `branch` of `repo`: with a raw `#` in it, gh would drop the rest of the name
/// and answer for another branch.
fn branch_path(repo: &str, branch: &str) -> String {
    format!("repos/{repo}/branches/{}", in_url(branch))
}

/// One repo of a repos listing; none when it lacks a field.
fn owned_repo(value: &Value) -> Option<OwnedRepo> {
    Some(OwnedRepo {
        name: value["full_name"].as_str()?.to_owned(),
        archived: value["archived"].as_bool()?,
        fork: value["fork"].as_bool()?,
    })
}

/// One issue or PR of an issues listing as the Docket counts it: no title or author is kept.
/// None when it lacks a field.
fn found_issue(value: &Value) -> Option<Found> {
    let moment = |key: &str| Timestamp::parse(value[key].as_str()?).map(Timestamp::unix_millis);
    Some(Found {
        repo: value["repository"]["full_name"].as_str()?.to_owned(),
        number: value["number"].as_u64()?,
        pull: value["pull_request"].is_object().then(|| FoundPull {
            draft: value["draft"] == true,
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

/// Every entry `keep` reads of the list `list` in the pages at `path` (`?` and a query, without
/// `page`), each page read on its own ETag; `""` for a page that is the list.
fn list<T: Clone>(
    asker: &Asker,
    cache: &Cache<Page<T>>,
    path: &str,
    list: &str,
    keep: impl Fn(&Value) -> Option<T>,
) -> Result<Vec<T>, GhError> {
    let mut all = Vec::new();
    for number in 1.. {
        let page = page(asker, cache, path, number, list, &keep)?;
        all.extend(page.entries);
        if !page.full {
            break;
        }
    }
    Ok(all)
}

/// Page `number` of the list at `path`, or the last answer while GitHub says it has not changed.
fn page<T: Clone>(
    asker: &Asker,
    cache: &Cache<Page<T>>,
    path: &str,
    number: usize,
    list: &str,
    keep: impl Fn(&Value) -> Option<T>,
) -> Result<Page<T>, GhError> {
    let path = if number == 1 {
        path.to_owned()
    } else {
        format!("{path}&page={number}")
    };
    cache.read(&path, |etag| {
        asker
            .answer(&path, etag)?
            .parsed(&path, |body| kept(body, list, &keep))
    })
}

/// The entries `keep` reads of the list `list` in the page `body`. Each entry is parsed and
/// dropped before the next: a page parsed whole takes several times its megabyte, and the
/// allocator holds on to that much in every arena a read ever ran in.
fn kept<T>(
    body: &str,
    list: &str,
    keep: impl Fn(&Value) -> Option<T>,
) -> serde_json::Result<Page<T>> {
    let raw: Vec<&RawValue> = if list.is_empty() {
        serde_json::from_str(body)?
    } else {
        let page: HashMap<String, &RawValue> = serde_json::from_str(body)?;
        match page.get(list) {
            Some(entries) => serde_json::from_str(entries.get())?,
            None => Vec::new(),
        }
    };
    let mut entries = Vec::new();
    for entry in &raw {
        entries.extend(keep(&serde_json::from_str(entry.get())?));
    }
    Ok(Page {
        entries,
        full: raw.len() >= PAGE,
    })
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

/// One entry of an `actions/runs` response as its times; none when it has no id.
fn run_times(value: &Value) -> Option<RunTimes> {
    let at = |key: &str| Timestamp::parse(value[key].as_str()?).map(Timestamp::unix_millis);
    Some(RunTimes {
        id: value["id"].as_u64()?,
        created: at("created_at"),
        updated: at("updated_at"),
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
