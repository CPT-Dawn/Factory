//! Outcomes outside the agent, as factory-stats' `git.ts` and `harness.ts` read them: commits
//! (rework, reverts) from `git log`, CI runs and PRs from gh's JSON, and the harness version in
//! force at a moment from the DotFiles log.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::classify::js_regex;
use super::js;

/// The `git log` format a commit pass reads: a record separator, then sha, time and subject.
pub const COMMIT_FORMAT: &str = "--format=%x1e%H%x09%ct%x09%s";
/// The `git log` format the harness versions are read from.
pub const HARNESS_FORMAT: &str = "--format=%h%x09%ct%x09%s";
/// DotFiles paths whose commits count as a harness change.
pub const HARNESS_PATHS: [&str; 5] = ["agent-skills", "claude", "codex", "devlab", "factory-stats"];
/// What `gh run list --json` is asked for.
pub const RUN_FIELDS: &str =
    "databaseId,headBranch,headSha,workflowName,event,conclusion,attempt,createdAt,status";
/// What `gh pr list --json` is asked for.
pub const PR_FIELDS: &str = "number,headRefName,state,createdAt,mergedAt,closedAt";

static REVERT: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^Revert\b", ""));
static CONVENTIONAL: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^(\w+)(\([^)]*\))?!?:", ""));

/// "feat(x): y" → feat; "Revert \"…\"" → revert.
pub fn commit_type(subject: &str) -> Option<String> {
    if REVERT.is_match(subject) {
        return Some("revert".to_owned());
    }
    CONVENTIONAL
        .captures(subject)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_lowercase())
}

/// One row of the `commits` table, its repo left to the caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitRow {
    pub sha: String,
    pub ts: i64,
    pub subject: String,
    pub kind: Option<String>,
    /// A JSON array of the files the commit touched.
    pub files: String,
}

/// The commits of `git log <ref> --no-merges COMMIT_FORMAT --name-only`.
pub fn commits(log: &str) -> Vec<CommitRow> {
    let mut rows = Vec::new();
    for block in log.split('\u{1e}') {
        let mut lines = js::trim(block).split('\n');
        let Some(head) = lines.next().filter(|h| !h.is_empty()) else {
            continue;
        };
        let mut fields = head.split('\t');
        let sha = fields.next().unwrap_or("").to_owned();
        let ts = fields.next().map_or(0, |t| t.trim().parse().unwrap_or(0));
        let subject = fields.collect::<Vec<_>>().join("\t");
        let files: Vec<&str> = lines.filter(|f| !f.is_empty()).collect();
        rows.push(CommitRow {
            sha,
            ts,
            kind: commit_type(&subject),
            subject,
            files: serde_json::to_string(&files).unwrap_or_else(|_| "[]".to_owned()),
        });
    }
    rows
}

/// A harness version: a DotFiles commit touching the harness paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HarnessCommit {
    pub sha: String,
    pub ts: i64,
    pub subject: String,
}

/// The harness versions of `git log HARNESS_FORMAT -- HARNESS_PATHS`, newest first.
pub fn harness_commits(log: &str) -> Vec<HarnessCommit> {
    js::trim(log)
        .split('\n')
        .filter(|l| !l.is_empty())
        .map(|line| {
            let mut fields = line.split('\t');
            let sha = fields.next().unwrap_or("").to_owned();
            let ts = fields.next().map_or(0, |t| t.trim().parse().unwrap_or(0));
            HarnessCommit {
                sha,
                ts,
                subject: fields.collect::<Vec<_>>().join("\t"),
            }
        })
        .collect()
}

/// The version in force at `ts` (unix seconds); None before the first harness commit.
pub fn harness_at(commits: &[HarnessCommit], ts: i64) -> Option<String> {
    commits.iter().find(|c| c.ts <= ts).map(|c| c.sha.clone())
}

/// One row of the `ci_runs` table, its repo left to the caller.
#[derive(Clone, Debug, PartialEq)]
pub struct RunRow {
    pub id: Value,
    pub branch: Option<String>,
    pub sha: Option<String>,
    pub workflow: Option<String>,
    pub event: Option<String>,
    pub conclusion: Option<String>,
    pub attempt: Value,
    pub ts: i64,
}

/// One row of the `prs` table, its repo left to the caller.
#[derive(Clone, Debug, PartialEq)]
pub struct PrRow {
    pub number: Value,
    pub branch: Option<String>,
    pub state: Option<String>,
    pub created: i64,
    pub merged: Option<i64>,
    pub closed: Option<i64>,
}

/// An ISO moment in seconds; None for an empty or missing one.
fn iso(value: Option<&Value>) -> Option<i64> {
    let text = value.and_then(Value::as_str).filter(|s| !s.is_empty())?;
    js::date_ms(text).map(js::seconds)
}

fn string(value: &Value, key: &str) -> Option<String> {
    js::text(value, key).map(str::to_owned)
}

/// The completed runs of `gh run list --json RUN_FIELDS`; None for output that is no JSON
/// list. `now` stands in for a run with no readable creation time.
pub fn ci_runs(json: &str, now: i64) -> Option<Vec<RunRow>> {
    let json = if json.is_empty() { "[]" } else { json };
    let runs: Vec<Value> = serde_json::from_str(json).ok()?;
    Some(
        runs.iter()
            .filter(|r| js::text(r, "status") == Some("completed"))
            .map(|r| RunRow {
                id: r.get("databaseId").cloned().unwrap_or(Value::Null),
                branch: string(r, "headBranch"),
                sha: string(r, "headSha"),
                workflow: string(r, "workflowName"),
                event: string(r, "event"),
                conclusion: string(r, "conclusion"),
                attempt: r.get("attempt").cloned().unwrap_or(Value::Null),
                ts: iso(r.get("createdAt")).unwrap_or(now),
            })
            .collect(),
    )
}

/// The PRs of `gh pr list --json PR_FIELDS`; none for output that is no JSON list.
pub fn prs(json: &str, now: i64) -> Vec<PrRow> {
    let json = if json.is_empty() { "[]" } else { json };
    let prs: Vec<Value> = serde_json::from_str(json).unwrap_or_default();
    prs.iter()
        .map(|p| PrRow {
            number: p.get("number").cloned().unwrap_or(Value::Null),
            branch: string(p, "headRefName"),
            state: string(p, "state"),
            created: iso(p.get("createdAt")).unwrap_or(now),
            merged: iso(p.get("mergedAt")),
            closed: iso(p.get("closedAt")),
        })
        .collect()
}
