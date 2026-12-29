//! Outcomes outside the agent, as factory-stats' `git.ts` and `harness.ts` read them: commits
//! (rework, reverts) from `git log`, CI runs and PRs from GitHub's REST pages, and the harness version in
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
/// The `git for-each-ref` format the harness releases are read from.
pub const HARNESS_TAG_FORMAT: &str = "--format=%(creatordate:unix)%09%(refname:strip=2)";
/// The DotFiles tags that name a harness release.
pub const HARNESS_TAGS: &str = "refs/tags/harness-v*";
/// How many pages of 100 workflow runs a pass reads at most: the bun tool's `--limit 300`.
pub const RUN_PAGES: usize = 3;
/// How many pages of 100 pull requests a pass reads at most: the bun tool's `--limit 200`.
pub const PR_PAGES: usize = 2;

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
        let ts = fields.next().map_or(0, timestamp);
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

/// `Number(text)` of a commit time, as the store keeps it; 0 for one that is no number.
fn timestamp(text: &str) -> i64 {
    let n = js::string_number(text);
    if n.is_finite() { n as i64 } else { 0 }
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
            let ts = fields.next().map_or(0, timestamp);
            HarnessCommit {
                sha,
                ts,
                subject: fields.collect::<Vec<_>>().join("\t"),
            }
        })
        .collect()
}

/// A harness release: a DotFiles tag, and when it was made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HarnessTag {
    pub ts: i64,
    pub name: String,
}

/// The harness releases of `git for-each-ref HARNESS_TAG_FORMAT HARNESS_TAGS`, in its order.
pub fn harness_tags(refs: &str) -> Vec<HarnessTag> {
    refs.lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(ts, name)| HarnessTag {
            ts: timestamp(ts),
            name: name.to_owned(),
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
    /// The last commit of its branch; None for a fork's, whose branch only shares the name of one here.
    pub head: Option<String>,
}

/// An ISO moment in seconds; None for an empty or missing one.
fn iso(value: Option<&Value>) -> Option<i64> {
    let text = value.and_then(Value::as_str).filter(|s| !s.is_empty())?;
    js::date_ms(text).map(js::seconds)
}

fn string(value: &Value, key: &str) -> Option<String> {
    js::text(value, key).map(str::to_owned)
}

/// The completed runs on one page of `repos/{owner}/{repo}/actions/runs`, as `gh run list
/// --json` named their fields for the bun tool: `now` stands in for a run with no readable
/// creation time. Also how many runs the page held, completed or not.
pub fn run_rows(page: &Value, now: i64) -> (Vec<RunRow>, usize) {
    let runs = page
        .get("workflow_runs")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let rows = runs
        .iter()
        .filter(|r| js::text(r, "status") == Some("completed"))
        .map(|r| RunRow {
            id: r.get("id").cloned().unwrap_or(Value::Null),
            branch: string(r, "head_branch"),
            sha: string(r, "head_sha"),
            workflow: string(r, "name"),
            event: string(r, "event"),
            conclusion: string(r, "conclusion"),
            attempt: r.get("run_attempt").cloned().unwrap_or(Value::Null),
            ts: iso(r.get("created_at")).unwrap_or(now),
        })
        .collect();
    (rows, runs.len())
}

/// The pull requests on one page of `repos/{owner}/{repo}/pulls?state=all`, as `gh pr list
/// --json` gave them to the bun tool: a merged one's state is MERGED, the others' OPEN or
/// CLOSED.
pub fn pr_rows(page: &Value, now: i64) -> Vec<PrRow> {
    let pulls = page.as_array().map_or(&[][..], Vec::as_slice);
    pulls
        .iter()
        .map(|p| {
            let merged = iso(p.get("merged_at"));
            let state = match (merged, js::text(p, "state")) {
                (Some(_), _) => Some("MERGED".to_owned()),
                (None, state) => state.map(str::to_uppercase),
            };
            PrRow {
                number: p.get("number").cloned().unwrap_or(Value::Null),
                branch: p
                    .get("head")
                    .and_then(|h| js::text(h, "ref"))
                    .map(str::to_owned),
                state,
                created: iso(p.get("created_at")).unwrap_or(now),
                merged,
                closed: iso(p.get("closed_at")),
                head: p
                    .pointer("/head/repo/full_name")
                    .filter(|repo| p.pointer("/base/repo/full_name") == Some(repo))
                    .and_then(|_| p.pointer("/head/sha")?.as_str())
                    .map(str::to_owned),
            }
        })
        .collect()
}
