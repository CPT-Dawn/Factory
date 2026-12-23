//! A fake GitHub behind the fake `gh`: one pull request, its head, its check runs and their
//! logs, kept in files under the sandbox's `github` dir that a test rewrites as CI moves on.
//!
//! The fake answers `gh pr view <pr> --json url --jq .url`, `gh api -i` on the pull request
//! and its head's check runs (with an ETag of the body, and `304 Not Modified` when the request
//! sends it back, as GitHub does), on its commit statuses and its workflow runs, `gh api` on a job's logs, and `gh event listen`, which
//! refuses as an account without event subscriptions does unless a test scripts it. Each read
//! of the check runs is logged with its time and status in `github/polls`. An [`Api`] serves the
//! same answers over HTTP.
//!
//! For the CI watcher it also serves the repo's self-hosted runners, its queued and running
//! workflow runs, each run's jobs and its open pull requests, and can be made to fail those reads
//! as GitHub or gh does (a 403, a rate limit, a timeout). Every repo of the owner `CPT-Dawn` is
//! served the same answers.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{Value, json};

use super::Sandbox;

/// The pull request every fake GitHub serves.
pub const PR_URL: &str = "https://github.com/CPT-Dawn/shop/pull/12";
/// The head commit of that pull request until a test pushes another.
pub const HEAD: &str = "c0ffee1234567890c0ffee1234567890c0ffee12";
/// The latest head of the repo's `main`, whose checks are its own.
pub const MAIN_HEAD: &str = "42fdcd84aa0b1c2d3e4f5a6b7c8d9e0f1a2b3c4d";

/// What `gh event listen` says on an account without event subscriptions.
const NOT_ENABLED: &str = "event subscriptions are in preview and not enabled for this account: \
     HTTP 403: Event subscriptions are not enabled for this account \
     (https://api.github.com/event-subscriptions)";

/// GitHub refusing a token that can't read the runners.
pub const FORBIDDEN: &str =
    "printf 'HTTP/2.0 403 Forbidden\\n\\n{\"message\":\"Resource not accessible by integration\"}'
echo 'gh: Resource not accessible by integration (HTTP 403)' >&2
exit 1";
/// GitHub's primary rate limit, spent.
pub const RATE_LIMITED: &str = "printf 'HTTP/2.0 403 Forbidden\\nX-Ratelimit-Remaining: 0\\n\\n{\"message\":\"API rate limit exceeded\"}'
echo 'gh: API rate limit exceeded for user ID 1. (HTTP 403)' >&2
exit 1";
/// GitHub's secondary rate limit, with the seconds it wants without a call.
pub const TOO_FAST: &str = "printf 'HTTP/2.0 403 Forbidden\\nRetry-After: 600\\nX-Ratelimit-Remaining: 4000\\n\\n{\"message\":\"You have exceeded a secondary rate limit\"}'
echo 'gh: You have exceeded a secondary rate limit. (HTTP 403)' >&2
exit 1";
/// gh's own client giving up on GitHub.
pub const TIMED_OUT: &str = "echo 'Get \"https://api.github.com/repos/CPT-Dawn/shop/actions/runners?per_page=100\": net/http: request canceled (Client.Timeout exceeded while awaiting headers)' >&2
exit 1";

/// One job of a workflow run, as GitHub's jobs API lists it.
#[derive(Clone, Copy)]
pub struct Job<'a> {
    pub id: u64,
    pub name: &'a str,
    pub status: &'a str,
    pub conclusion: Option<&'a str>,
    pub created: &'a str,
    pub started: Option<&'a str>,
    pub completed: Option<&'a str>,
    pub runner: Option<&'a str>,
    /// The labels its `runs-on` asks a runner for.
    pub labels: &'a [&'a str],
}

/// A check run: `(id, name, status, conclusion, app)`.
pub type Run<'a> = (u64, &'a str, &'a str, Option<&'a str>, &'a str);

pub struct FakeGitHub {
    dir: PathBuf,
}

/// One read of the check runs: when (nanoseconds since the epoch) and the HTTP status served.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Poll {
    pub at_ns: u128,
    pub status: u16,
}

impl FakeGitHub {
    /// Scripts the sandbox's `gh` to serve [`PR_URL`] at [`HEAD`], with no check runs yet.
    pub fn install(sandbox: &Sandbox) -> FakeGitHub {
        let github = FakeGitHub {
            dir: sandbox.path("github"),
        };
        fs::create_dir_all(github.dir.join("logs")).expect("create the github dir");
        fs::write(github.dir.join("url"), format!("{PR_URL}\n")).expect("write the PR url");
        github.push(HEAD);
        github.checks(&[]);
        github.statuses(&[]);
        github.main_checks(&[(800, "ci", "completed", Some("success"))]);
        github.runners(&[]);
        github.workflow_runs("queued", &[]);
        github.workflow_runs("in_progress", &[]);
        github.latest_runs(&[]);
        github.owned_repos(&[]);
        github.put("no-list.json", &json!([]));
        github.put("no-jobs.json", &json!({"total_count": 0, "jobs": []}));
        github.put(
            "no-runs.json",
            &json!({"total_count": 0, "workflow_runs": []}),
        );
        sandbox.fake("gh", &script(&github.dir));
        github
    }

    /// Sets the workflow runs on the head `sha`, each `(id, status)`, as GitHub lists them
    /// for `actions/runs?head_sha=`. Run `id`'s check suite is `id * 10`, so run 7 owns the
    /// check runs [`FakeGitHub::runs`] sets.
    pub fn head_workflow_runs(&self, sha: &str, runs: &[(u64, &str)]) {
        let runs: Vec<Value> = runs
            .iter()
            .map(|(id, status)| {
                json!({"id": id, "status": status, "name": "check", "head_sha": sha,
                       "check_suite_id": id * 10})
            })
            .collect();
        self.put(
            &format!("head-runs-{sha}.json"),
            &json!({"total_count": runs.len(), "workflow_runs": runs}),
        );
    }

    /// Sets the one workflow run on the head `sha`: `id` in `status`, its latest attempt started
    /// at `started`.
    pub fn head_workflow_run_started(&self, sha: &str, id: u64, status: &str, started: &str) {
        self.put(
            &format!("head-runs-{sha}.json"),
            &json!({"total_count": 1, "workflow_runs": [
                {"id": id, "status": status, "name": "check", "head_sha": sha,
                 "check_suite_id": id * 10, "run_started_at": started}]}),
        );
    }

    /// Sets the repo's self-hosted runners, each `(id, name, status, busy)`.
    pub fn runners(&self, runners: &[(u64, &str, &str, bool)]) {
        let runners: Vec<Value> = runners
            .iter()
            .map(|(id, name, status, busy)| {
                json!({"id": id, "name": name, "os": "Linux", "status": status, "busy": busy})
            })
            .collect();
        self.put(
            "runners.json",
            &json!({"total_count": runners.len(), "runners": runners}),
        );
    }

    /// Sets the ids of the repo's workflow runs whose status is `status` (`queued` or
    /// `in_progress`).
    pub fn workflow_runs(&self, status: &str, ids: &[u64]) {
        let runs: Vec<Value> = ids
            .iter()
            .map(|id| json!({"id": id, "status": status, "name": "CI"}))
            .collect();
        self.put(
            &format!("runs-{status}.json"),
            &json!({"total_count": runs.len(), "workflow_runs": runs}),
        );
    }

    /// Sets the repo's latest workflow runs, whatever their status, each `(id, updated_at)`
    /// and created then too.
    pub fn latest_runs(&self, runs: &[(u64, &str)]) {
        self.latest_runs_page(1, runs);
    }

    /// Sets page `page` of the repo's latest workflow runs, as [`FakeGitHub::latest_runs`].
    pub fn latest_runs_page(&self, page: u32, runs: &[(u64, &str)]) {
        let runs: Vec<Value> = runs
            .iter()
            .map(|(id, updated)| {
                json!({"id": id, "status": "completed", "name": "CI", "updated_at": updated,
                       "created_at": updated, "head_branch": "fix/till"})
            })
            .collect();
        let file = if page == 1 {
            "runs-latest.json".to_owned()
        } else {
            format!("runs-latest-{page}.json")
        };
        self.put(
            &file,
            &json!({"total_count": runs.len(), "workflow_runs": runs}),
        );
    }

    /// Sets the jobs of the workflow run `run`.
    pub fn jobs(&self, run: u64, jobs: &[Job]) {
        let jobs: Vec<Value> = jobs
            .iter()
            .map(|job| {
                json!({
                    "id": job.id,
                    "run_id": run,
                    "name": job.name,
                    "status": job.status,
                    "conclusion": job.conclusion,
                    "created_at": job.created,
                    "started_at": job.started,
                    "completed_at": job.completed,
                    "runner_name": job.runner,
                    "labels": job.labels,
                    "html_url": format!("https://github.com/CPT-Dawn/shop/actions/runs/{run}/job/{}", job.id),
                })
            })
            .collect();
        self.put(
            &format!("jobs-{run}.json"),
            &json!({"total_count": jobs.len(), "jobs": jobs}),
        );
    }

    /// Sets the repos the owner has, each `(name, archived, fork)`, each with something open.
    pub fn owned_repos(&self, repos: &[(&str, bool, bool)]) {
        let repos: Vec<Value> = repos
            .iter()
            .map(|(name, archived, fork)| {
                json!({
                    "full_name": format!("CPT-Dawn/{name}"),
                    "archived": archived,
                    "fork": fork,
                    "open_issues_count": 1,
                })
            })
            .collect();
        self.put("repos.json", &Value::Array(repos));
    }

    /// Sets the repos as gh lists them when it is signed in as `login`, not the owner: `login`'s.
    pub fn signed_in_as(&self, login: &str) {
        let repos = json!([{
            "full_name": format!("{login}/shop"),
            "archived": false,
            "fork": false,
            "open_issues_count": 1,
        }]);
        self.put("repos.json", &repos);
    }

    /// Sets the open issues and PRs of the owner's repo `name` in GitHub's one listing of every
    /// repo's issues: on its first page, or page `page`.
    pub fn issues_open(&self, name: &str, page: Option<u32>, items: &[Value]) {
        let file = page.map_or_else(
            || "issues-open.json".to_owned(),
            |page| format!("issues-open-{page}.json"),
        );
        self.list_issues(&file, name, items);
    }

    /// Sets the issues and PRs of the owner's repo `name` changed since midnight.
    pub fn issues_today(&self, name: &str, items: &[Value]) {
        self.list_issues("issues-today.json", name, items);
    }

    /// Puts `items` in the listing `file` as the issues of the owner's repo `name`, in place of
    /// those it had there.
    fn list_issues(&self, file: &str, name: &str, items: &[Value]) {
        let repo = json!({"full_name": format!("CPT-Dawn/{name}")});
        let mut listed: Vec<Value> = fs::read_to_string(self.dir.join(file))
            .map(|text| serde_json::from_str(&text).expect("an issues listing"))
            .unwrap_or_default();
        listed.retain(|item| item["repository"] != repo);
        listed.extend(items.iter().cloned().map(|mut item| {
            item["repository"] = repo.clone();
            item
        }));
        self.put(file, &Value::Array(listed));
    }

    /// Makes every read the Docket makes fail: `body` is shell run in its place, as
    /// [`FORBIDDEN`].
    pub fn fail_docket(&self, body: &str) {
        fs::write(self.dir.join("fail-docket.sh"), body).expect("write the failure script");
    }

    /// Lets the Docket's reads answer again.
    pub fn heal_docket(&self) {
        fs::remove_file(self.dir.join("fail-docket.sh")).expect("remove the failure script");
    }

    /// Every `gh api` call the Docket made: of the owner's repos, or of their issues.
    pub fn docket_reads(&self, sandbox: &Sandbox) -> Vec<Vec<String>> {
        sandbox
            .calls("gh")
            .into_iter()
            .filter(|call| {
                call.iter()
                    .any(|arg| arg.starts_with("user/repos?") || arg.starts_with("user/issues?"))
            })
            .collect()
    }

    /// Makes every read of the runners, workflow runs and jobs fail: `body` is shell run in their
    /// place, as [`FORBIDDEN`], [`RATE_LIMITED`] or [`TIMED_OUT`].
    pub fn fail_actions(&self, body: &str) {
        fs::write(self.dir.join("fail.sh"), body).expect("write the failure script");
    }

    /// Lets those reads answer again.
    pub fn heal_actions(&self) {
        fs::remove_file(self.dir.join("fail.sh")).expect("remove the failure script");
    }

    /// Makes every `gh api` call fail as `body` does, as [`TOO_FAST`] does.
    pub fn limit(&self, body: &str) {
        fs::write(self.dir.join("limit.sh"), body).expect("write the limit script");
    }

    /// Refuses every `gh api` call, the hour's calls used up until `reset` (seconds since the
    /// epoch).
    pub fn limit_until(&self, reset: i64) {
        self.limit(&RATE_LIMITED.replace(
            "Remaining: 0",
            &format!("Limit: 5000\\nX-Ratelimit-Remaining: 0\\nX-Ratelimit-Reset: {reset}"),
        ));
    }

    /// Lets those calls answer again.
    pub fn lift_limit(&self) {
        fs::remove_file(self.dir.join("limit.sh")).expect("remove the limit script");
    }

    /// Has every answer say that `remaining` of the hour's 5000 calls are left until `reset`
    /// (seconds since the epoch).
    pub fn budget(&self, remaining: u32, reset: i64) {
        fs::write(
            self.dir.join("budget"),
            format!(
                "\nX-Ratelimit-Limit: 5000\nX-Ratelimit-Remaining: {remaining}\nX-Ratelimit-Reset: {reset}"
            ),
        )
        .expect("write the budget");
    }

    /// Leaves `repo` without the workflow runs every other repo is served.
    pub fn idle_repo(&self, repo: &str) {
        fs::write(self.dir.join(format!("idle-{repo}")), "").expect("mark an idle repo");
    }

    /// Refuses the next `gh pr view` for a rate limit.
    pub fn limit_next_pr_view(&self) {
        fs::write(self.dir.join("limit-pr"), "").expect("limit gh pr view");
    }

    /// Every `gh api` path the fake was asked for that reads the runner fleet, workflow runs,
    /// jobs or main's head: the CI watcher's reads, and a wait's reads of
    /// the workflow runs on its head (and of main's head, for a wait on main), which run beside
    /// the watcher's in either order. The head's sha tells them apart only when the wait's head
    /// is not main's: during a wait on main, both ask for the same paths.
    pub fn watcher_reads(&self, sandbox: &Sandbox) -> Vec<String> {
        sandbox
            .calls("gh")
            .into_iter()
            .filter_map(|call| call.into_iter().find(|arg| arg.starts_with("repos/")))
            // The daily stats pass reads runs and pulls through gh's `{owner}/{repo}` in a
            // repo's checkout, once at the daemon's start: it is not the watcher's read.
            .filter(|path| !path.starts_with("repos/{owner}/{repo}/"))
            .filter(|path| path.contains("/actions/run") || path.contains("/branches/"))
            .collect()
    }

    /// Sets the check runs on main's head, [`MAIN_HEAD`], each `(id, name, status,
    /// conclusion)` from GitHub Actions; its commit statuses are none.
    pub fn main_checks(&self, runs: &[(u64, &str, &str, Option<&str>)]) {
        let runs: Vec<Value> = runs
            .iter()
            .map(|&(id, name, status, conclusion)| {
                let url = format!("https://github.com/CPT-Dawn/shop/actions/runs/8/job/{id}");
                json!({
                    "id": id,
                    "name": name,
                    "status": status,
                    "conclusion": conclusion,
                    "html_url": url,
                    "details_url": url,
                    "app": {"slug": "github-actions"},
                })
            })
            .collect();
        self.put(
            "main-checks.json",
            &json!({"total_count": runs.len(), "check_runs": runs}),
        );
        self.put(
            "main-status.json",
            &json!({"state": "pending", "total_count": 0, "statuses": []}),
        );
        self.put(
            "main.json",
            &json!({"name": "main", "commit": {"sha": MAIN_HEAD}}),
        );
    }

    /// Moves main's head to `sha`, whose checks are [`checks`].
    ///
    /// [`checks`]: FakeGitHub::checks
    pub fn push_main(&self, sha: &str) {
        self.put(
            "main.json",
            &json!({"name": "main", "commit": {"sha": sha}}),
        );
    }

    /// Moves main's head to `sha` as the next job log is read, as a push landing while a
    /// wait collects a failed head's logs; `sha`'s checks are [`checks`].
    ///
    /// [`checks`]: FakeGitHub::checks
    pub fn push_main_on_next_log_read(&self, sha: &str) {
        self.put(
            "main-on-log.json",
            &json!({"name": "main", "commit": {"sha": sha}}),
        );
    }

    /// Moves main's head to `sha` right after its next read is served, as a push landing
    /// while a wait reads the checks of the head before it; `sha`'s checks are [`checks`].
    ///
    /// [`checks`]: FakeGitHub::checks
    pub fn push_main_after_next_read(&self, sha: &str) {
        self.put(
            "main-next.json",
            &json!({"name": "main", "commit": {"sha": sha}}),
        );
    }

    /// Swaps the head's check runs for `runs` right after the next read of a head's workflow
    /// runs is served, as a workflow finishing (and failing) between the two reads.
    pub fn checks_after_next_workflow_read(&self, runs: &[(u64, &str, &str, Option<&str>)]) {
        let current = fs::read(self.dir.join("checks.json")).expect("read the check runs");
        self.checks(runs);
        fs::rename(
            self.dir.join("checks.json"),
            self.dir.join("checks-next.json"),
        )
        .expect("stage the later check runs");
        fs::write(self.dir.join("checks.json"), current).expect("restore the check runs");
    }

    /// As [`FakeGitHub::checks_after_next_workflow_read`], for the check runs of main's
    /// head, right after the next read of its workflow runs.
    pub fn main_checks_after_next_workflow_read(&self, runs: &[(u64, &str, &str, Option<&str>)]) {
        let current = fs::read(self.dir.join("main-checks.json")).expect("read main's check runs");
        self.main_checks(runs);
        fs::rename(
            self.dir.join("main-checks.json"),
            self.dir.join("main-checks-next.json"),
        )
        .expect("stage main's later check runs");
        fs::write(self.dir.join("main-checks.json"), current).expect("restore main's check runs");
    }

    /// Moves the pull request's head to `sha`.
    pub fn push(&self, sha: &str) {
        self.put(
            "pull.json",
            &json!({"number": 12, "html_url": PR_URL, "head": {"sha": sha}}),
        );
    }

    /// Sets the head's check runs, each `(id, name, status, conclusion)` from GitHub Actions.
    pub fn checks(&self, runs: &[(u64, &str, &str, Option<&str>)]) {
        let runs: Vec<Run> = runs
            .iter()
            .map(|&(id, name, status, conclusion)| (id, name, status, conclusion, "github-actions"))
            .collect();
        self.runs(&runs);
    }

    /// Sets the head's check runs, each `(id, name, status, conclusion, app)`, in pages of 100
    /// as GitHub serves them.
    pub fn runs(&self, runs: &[Run]) {
        let runs: Vec<Value> = runs
            .iter()
            .map(|(id, name, status, conclusion, app)| {
                let url = format!("https://github.com/CPT-Dawn/shop/actions/runs/7/job/{id}");
                json!({
                    "id": id,
                    "name": name,
                    "status": status,
                    "conclusion": conclusion,
                    "html_url": url,
                    "details_url": url,
                    "app": {"slug": app},
                    "check_suite": {"id": 70},
                })
            })
            .collect();
        for page in 2..=9 {
            let _ = fs::remove_file(self.dir.join(format!("checks-{page}.json")));
        }
        let pages: Vec<&[Value]> = runs.chunks(100).collect();
        for (number, page) in pages.iter().enumerate().skip(1) {
            self.put(
                &format!("checks-{}.json", number + 1),
                &json!({"total_count": runs.len(), "check_runs": page}),
            );
        }
        self.put(
            "checks.json",
            &json!({"total_count": runs.len(), "check_runs": pages.first().copied().unwrap_or(&[])}),
        );
    }

    /// Sets the head's commit statuses, each `(context, state)`.
    pub fn statuses(&self, statuses: &[(&str, &str)]) {
        let statuses: Vec<Value> = statuses
            .iter()
            .enumerate()
            .map(|(id, (context, state))| {
                json!({
                    "id": 900 + id,
                    "context": context,
                    "state": state,
                    "target_url": format!("https://ci.example.com/CPT-Dawn/shop/{context}"),
                })
            })
            .collect();
        self.put(
            "status.json",
            &json!({"state": "pending", "total_count": statuses.len(), "statuses": statuses}),
        );
    }

    /// Makes `gh pr view` hang until [`FakeGitHub::answer_pr_view`].
    pub fn hold_pr_view(&self) {
        fs::write(self.dir.join("hold"), "").expect("hold gh pr view");
    }

    pub fn answer_pr_view(&self) {
        fs::remove_file(self.dir.join("hold")).expect("let gh pr view answer");
    }

    /// Stages the check runs a listen script moves in place with `mv "$G/next.json" "$G/checks.json"`.
    pub fn stage_checks(&self, runs: &[(u64, &str, &str, Option<&str>)]) {
        self.checks(runs);
        fs::rename(self.dir.join("checks.json"), self.dir.join("next.json"))
            .expect("stage the check runs");
        self.checks(&[]);
    }

    /// Sets the log of the job `id`.
    pub fn log(&self, id: u64, text: &str) {
        fs::write(self.dir.join("logs").join(id.to_string()), text).expect("write a job log");
    }

    /// The jobs whose logs were read so far, oldest first.
    pub fn log_reads(&self) -> Vec<u64> {
        fs::read_to_string(self.dir.join("log-reads"))
            .unwrap_or_default()
            .lines()
            .map(|id| id.parse().expect("a job id"))
            .collect()
    }

    /// Scripts `gh event listen`: `body` is shell run in place of the refusal, with the fake's
    /// dir in `$G`.
    pub fn listen(&self, body: &str) {
        fs::write(self.dir.join("listen.sh"), body).expect("write the listen script");
    }

    /// Makes reads of the runners hang until [`FakeGitHub::answer_runners`].
    pub fn hold_runners(&self) {
        fs::write(self.dir.join("hold-runners"), "").expect("hold the runners");
    }

    pub fn answer_runners(&self) {
        fs::remove_file(self.dir.join("hold-runners")).expect("let the runners answer");
    }

    /// Makes reads of pull request 12, a wait's read of its head, hang until
    /// [`FakeGitHub::answer_pull`].
    pub fn hold_pull(&self) {
        fs::write(self.dir.join("hold-pull"), "").expect("hold the pull request");
    }

    pub fn answer_pull(&self) {
        fs::remove_file(self.dir.join("hold-pull")).expect("let the pull request answer");
    }

    /// Makes the repo a repo without a `main` branch: GitHub answers its branch 404.
    pub fn no_main(&self) {
        fs::write(self.dir.join("no-main"), "Branch not found").expect("remove main");
    }

    /// Makes GitHub answer the repo's `main` 404 as it does a repo that is gone or that the
    /// token cannot see.
    pub fn repo_gone_at_main(&self) {
        fs::write(self.dir.join("no-main"), "Not Found").expect("remove the repo");
    }

    /// Makes `gh pr view` find no pull request.
    pub fn forget_pr(&self) {
        fs::remove_file(self.dir.join("url")).expect("remove the PR url");
    }

    /// Every read of the check runs so far, oldest first.
    pub fn polls(&self) -> Vec<Poll> {
        fs::read_to_string(self.dir.join("polls"))
            .unwrap_or_default()
            .lines()
            .map(|line| {
                let (at, status) = line.split_once(' ').expect("a poll line has two words");
                Poll {
                    at_ns: at.parse().expect("a poll time"),
                    status: status.parse().expect("a poll status"),
                }
            })
            .collect()
    }

    /// Replaces `file` whole, so the fake never reads half of it.
    fn put(&self, file: &str, body: &Value) {
        let tmp = self.dir.join(format!("{file}.tmp"));
        fs::write(&tmp, body.to_string()).expect("write a github file");
        fs::rename(tmp, self.dir.join(file)).expect("replace a github file");
    }
}

/// One request the [`Api`] got, and the status it answered: 0 for none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub path: String,
    pub etag: Option<String>,
    pub token: String,
    pub status: u16,
    /// Which connection it came on, from 1.
    pub connection: usize,
}

/// How the [`Api`] treats a request.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Manner {
    Answers,
    /// It answers, and closes the connection after the commit statuses, the last read of a look,
    /// as GitHub closes one left idle.
    ClosesIdle,
    /// It closes the connection.
    HangsUp,
    /// It says nothing and keeps the connection open.
    Silent,
}

/// GitHub's API on a port of 127.0.0.1: it answers what the sandbox's fake `gh` would, to the one
/// token it takes.
pub struct Api {
    dir: PathBuf,
    state: Arc<Mutex<Served>>,
}

struct Served {
    manner: Manner,
    token: String,
    requests: Vec<Request>,
}

impl Api {
    /// Has the daemon of `sandbox` read GitHub here, with `token` as gh's token and the one taken.
    pub fn serve(sandbox: Sandbox, token: &str) -> (Sandbox, FakeGitHub, Api) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind a port of loopback");
        let port = listener.local_addr().expect("the port").port();
        let sandbox = sandbox.env("FACTORY_GITHUB_PORT", port.to_string());
        let github = FakeGitHub::install(&sandbox);
        let api = Api {
            dir: github.dir.clone(),
            state: Arc::new(Mutex::new(Served {
                manner: Manner::Answers,
                token: token.to_owned(),
                requests: Vec::new(),
            })),
        };
        api.gh_token(token);
        let (script, state) = (sandbox.path("scripts/gh"), Arc::clone(&api.state));
        thread::spawn(move || {
            for (nth, stream) in listener.incoming().enumerate() {
                let (script, state) = (script.clone(), Arc::clone(&state));
                let stream = stream.expect("a connection");
                thread::spawn(move || talk(stream, nth + 1, &script, &state));
            }
        });
        (sandbox, github, api)
    }

    /// Has gh hold `token`.
    pub fn gh_token(&self, token: &str) {
        fs::write(self.dir.join("token"), format!("{token}\n")).expect("write gh's token");
    }

    /// Makes `gh auth token` hang until [`Api::lose_token`].
    pub fn hold_token(&self) {
        fs::write(self.dir.join("hold-token"), "").expect("hold gh's token");
    }

    /// Has gh hold no token, and say so to whoever asks or asked.
    pub fn lose_token(&self) {
        fs::remove_file(self.dir.join("token")).expect("remove gh's token");
        let _ = fs::remove_file(self.dir.join("hold-token"));
    }

    /// Takes `token` alone from now on.
    pub fn takes(&self, token: &str) {
        token.clone_into(&mut self.state.lock().expect("the api").token);
    }

    pub fn manner(&self, manner: Manner) {
        self.state.lock().expect("the api").manner = manner;
    }

    /// Every request so far, oldest first.
    pub fn requests(&self) -> Vec<Request> {
        self.state.lock().expect("the api").requests.clone()
    }
}

/// Answers the requests that come on `stream`, one after another, until either side closes it.
fn talk(mut stream: TcpStream, connection: usize, script: &Path, state: &Mutex<Served>) {
    let mut lines = BufReader::new(stream.try_clone().expect("a second handle")).lines();
    loop {
        let head: Vec<String> = lines
            .by_ref()
            .map_while(Result::ok)
            .take_while(|line| !line.is_empty())
            .collect();
        let Some(path) = head.first().and_then(|line| line.split(' ').nth(1)) else {
            return;
        };
        let header = |name: &str| {
            head.iter()
                .filter_map(|line| line.split_once(": "))
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.to_owned())
        };
        let mut request = Request {
            path: path.trim_start_matches('/').to_owned(),
            etag: header("if-none-match"),
            token: header("authorization")
                .and_then(|value| value.strip_prefix("Bearer ").map(str::to_owned))
                .unwrap_or_default(),
            status: 0,
            connection,
        };
        let (manner, taken) = {
            let state = state.lock().expect("the api");
            (state.manner, state.token == request.token)
        };
        let answer = match manner {
            Manner::Answers | Manner::ClosesIdle if taken => answered(script, &request),
            Manner::Answers | Manner::ClosesIdle => {
                "HTTP/2.0 401 Unauthorized\n\n{\"message\":\"Bad credentials\"}".to_owned()
            }
            Manner::HangsUp | Manner::Silent => String::new(),
        };
        let (head, body) = answer.split_once("\n\n").unwrap_or_default();
        request.status = head
            .split(' ')
            .nth(1)
            .and_then(|status| status.parse().ok())
            .unwrap_or(0);
        let status = request.status;
        let last = manner == Manner::ClosesIdle && request.path.contains("/status?");
        state.lock().expect("the api").requests.push(request);
        if manner == Manner::HangsUp {
            return;
        }
        if manner == Manner::Silent {
            continue;
        }
        let head = head
            .replacen("HTTP/2.0", "HTTP/1.1", 1)
            .replace('\n', "\r\n");
        let length = match status {
            304 => String::new(),
            _ => format!("Content-Length: {}\r\n", body.len()),
        };
        if write!(stream, "{head}\r\n{length}\r\n{body}").is_err() || last {
            return;
        }
    }
}

/// What the fake `gh api -i` prints for `request`; the call is not among [`Sandbox::calls`].
fn answered(script: &Path, request: &Request) -> String {
    let mut cmd = Command::new("/bin/sh");
    cmd.arg(script).args(["api", "-i"]);
    if let Some(etag) = &request.etag {
        cmd.args(["-H", &format!("If-None-Match: {etag}")]);
    }
    let output = cmd.arg(&request.path).output().expect("run the fake gh");
    String::from_utf8(output.stdout).expect("an answer in UTF-8")
}

fn script(dir: &Path) -> String {
    format!(
        r#"G='{dir}'
case "$1" in
pr)
    while [ -f "$G/hold" ]; do sleep 0.05; done
    if [ -f "$G/limit-pr" ]; then
        rm "$G/limit-pr"
        echo 'GraphQL: API rate limit already exceeded for user ID 1.' >&2; exit 1
    fi
    if [ -f "$G/url" ]; then cat "$G/url"; else echo 'no pull requests found for branch "work"' >&2; exit 1; fi ;;
repo)
    echo 'https://github.com/CPT-Dawn/shop' ;;
auth)
    while [ -f "$G/hold-token" ]; do sleep 0.05; done
    if [ -f "$G/token" ]; then cat "$G/token"; else echo 'no oauth token found for github.com' >&2; exit 1; fi ;;
api)
    shift
    etag_in=''; path=''; escapes=''
    while [ $# -gt 0 ]; do
        case "$1" in
        -H) shift; case "$1" in "If-None-Match: "*) etag_in="${{1#If-None-Match: }}" ;; esac ;;
        --hostname) shift ;;
        -i) ;;
        --allow-escape-sequences) escapes=1 ;;
        *) path="$1" ;;
        esac
        shift
    done
    if [ -f "$G/limit.sh" ]; then . "$G/limit.sh"; exit $?; fi
    case "$path" in
    repos/CPT-Dawn/*/actions/runs\?head_sha=*) ;;
    repos/CPT-Dawn/*/actions/*)
        if [ -f "$G/fail.sh" ]; then . "$G/fail.sh"; exit $?; fi ;;
    user/repos\?*|user/issues\?*)
        if [ -f "$G/fail-docket.sh" ]; then . "$G/fail-docket.sh"; exit $?; fi ;;
    esac
    case "$path" in
    repos/CPT-Dawn/*/pulls/12)
        while [ -f "$G/hold-pull" ]; do sleep 0.05; done
        file="$G/pull.json" ;;
    repos/CPT-Dawn/*/actions/runs\?head_sha=*)
        sha="${{path#*head_sha=}}"; sha="${{sha%%&*}}"
        file="$G/head-runs-$sha.json"; [ -f "$file" ] || file="$G/no-runs.json"
        # A workflow finishing after this read is served.
        if [ -f "$G/checks-next.json" ]; then mv "$G/checks-next.json" "$G/checks.json"; fi
        if [ "$sha" = {main} ] && [ -f "$G/main-checks-next.json" ]; then
            mv "$G/main-checks-next.json" "$G/main-checks.json"
        fi ;;
    repos/CPT-Dawn/*/actions/runners\?*)
        while [ -f "$G/hold-runners" ]; do sleep 0.05; done
        file="$G/runners.json" ;;
    # The stats pass names its repo through gh's own placeholders.
    'repos/{{owner}}/{{repo}}/actions/runs?'*page=1) file="$G/runs-latest.json" ;;
    'repos/{{owner}}/{{repo}}/actions/runs?'*) file="$G/no-runs.json" ;;
    'repos/{{owner}}/{{repo}}/pulls?'*) file="$G/no-list.json" ;;
    repos/CPT-Dawn/*/actions/runs\?status=queued*) file="$G/runs-queued.json" ;;
    repos/CPT-Dawn/*/actions/runs\?status=in_progress*) file="$G/runs-in_progress.json" ;;
    repos/CPT-Dawn/*/actions/runs\?per_page=*'&page='*)
        file="$G/runs-latest-${{path##*&page=}}.json"; [ -f "$file" ] || file="$G/no-runs.json" ;;
    repos/CPT-Dawn/*/actions/runs\?per_page=*) file="$G/runs-latest.json" ;;
    repos/CPT-Dawn/*/actions/runs/*/jobs*)
        id="${{path#repos/CPT-Dawn/*/actions/runs/}}"; id="${{id%%/*}}"
        file="$G/jobs-$id.json"; [ -f "$file" ] || file="$G/no-jobs.json" ;;
    repos/CPT-Dawn/*/branches/fix%2312) file="$G/main.json" ;;
    repos/CPT-Dawn/*/branches/main)
        if [ -f "$G/no-main" ]; then
            why="$(cat "$G/no-main")"
            printf 'HTTP/2.0 404 Not Found\n\n{{"message":"%s"}}' "$why"
            echo "gh: $why (HTTP 404)" >&2; exit 1
        fi
        file="$G/main.json"
        # A push to main lands right after this read is served.
        if [ -f "$G/main-next.json" ]; then
            cp "$G/main.json" "$G/main-served.json"; mv "$G/main-next.json" "$G/main.json"
            file="$G/main-served.json"
        fi ;;
    repos/CPT-Dawn/*/commits/{main}/check-runs*) file="$G/main-checks.json" ;;
    repos/CPT-Dawn/*/commits/{main}/status\?*) file="$G/main-status.json" ;;
    repos/CPT-Dawn/*/commits/*/check-runs*'&page='*) file="$G/checks-${{path##*&page=}}.json" ;;
    repos/CPT-Dawn/*/commits/*/check-runs*) file="$G/checks.json" ;;
    repos/CPT-Dawn/*/commits/*/status\?*) file="$G/status.json" ;;
    repos/CPT-Dawn/*/actions/jobs/*/logs)
        id="${{path%/logs}}"; id="${{id##*/}}"
        echo "$id" >> "$G/log-reads"
        if [ -f "$G/main-on-log.json" ]; then mv "$G/main-on-log.json" "$G/main.json"; fi
        if [ -z "$escapes" ] && [ -f "$G/logs/$id" ] && grep -q "$(printf '\033')" "$G/logs/$id"; then
            echo 'fake gh: this log has escape sequences and no --allow-escape-sequences' >&2; exit 1
        fi
        if [ -f "$G/logs/$id" ]; then cat "$G/logs/$id"; exit 0; fi
        echo 'gh: Not Found (HTTP 404)' >&2; exit 1 ;;
    user/repos\?*'&page='*)
        file="$G/repos-${{path##*&page=}}.json"; [ -f "$file" ] || file="$G/no-list.json" ;;
    user/repos\?*) file="$G/repos.json" ;;
    user/issues\?*)
        case "$path" in *state=open*) kind=open ;; *) kind=today ;; esac
        case "$path" in
        *'&page='*) file="$G/issues-$kind-${{path##*&page=}}.json" ;;
        *) file="$G/issues-$kind.json" ;;
        esac
        [ -f "$file" ] || file="$G/no-list.json" ;;
    *) echo "fake gh: no route for $path" >&2; exit 1 ;;
    esac
    repo="${{path#repos/CPT-Dawn/}}"; repo="${{repo%%/*}}"
    case "$file" in
    */runs-queued.json|*/runs-in_progress.json|*/runs-latest*.json)
        if [ -f "$G/idle-$repo" ]; then file="$G/no-runs.json"; fi ;;
    esac
    budget="$(cat "$G/budget" 2>/dev/null)"
    etag="\"$(cksum < "$file" | cut -d' ' -f1)\""
    if [ "${{etag_in#W/}}" = "$etag" ]; then code=304; else code=200; fi
    # A read is logged once it is served, so a test that saw it can change the checks.
    served() {{ case "$path" in *check-runs*) echo "$at $code" >> "$G/polls" ;; esac; }}
    at="$(date +%s%N)"
    if [ "$code" = 304 ]; then
        printf 'HTTP/2.0 304 Not Modified
Etag: %s%s

' "$etag" "$budget"
        echo 'gh: HTTP 304' >&2
        served
        exit 1
    fi
    printf 'HTTP/2.0 200 OK
Content-Type: application/json; charset=utf-8
Etag: W/%s%s

' "$etag" "$budget"
    cat "$file"
    served ;;
event)
    if [ -f "$G/listen.sh" ]; then . "$G/listen.sh"; exit $?; fi
    echo '{NOT_ENABLED}' >&2
    exit 1 ;;
*)
    echo "fake gh: no script for: $*" >&2
    exit 127 ;;
esac"#,
        dir = dir.display(),
        main = MAIN_HEAD,
    )
}
