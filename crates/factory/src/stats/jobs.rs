//! `factory stats jobs`: the CI jobs the daemon's watcher kept in its database, so nobody needs a
//! GitHub call per run to look back at them. A run's branch comes from the metrics store, whose
//! passes list the runs: a run no pass has read yet shows none.

use std::collections::HashSet;

use factory_core::fleet::Job;
use factory_core::prune;
use factory_core::timestamp::Timestamp;
use serde_json::{Value, json};

use super::Metrics;
use super::report::{WindowArgs, context, listing, span};
use crate::output::{Done, Failure};
use crate::paths::Paths;
use crate::store::Store;

const COLUMNS: [&str; 11] = [
    "repo",
    "run",
    "job",
    "branch",
    "name",
    "runner",
    "queued",
    "started",
    "finished",
    "status",
    "conclusion",
];

pub fn run(args: &WindowArgs, json: bool) -> Result<Done, Failure> {
    let paths = Paths::from_env()?;
    let ctx = context(&paths)?;
    let w = ctx.window(args)?;
    let database = paths.database();
    let cannot = |e: rusqlite::Error| {
        Failure::precondition(format!(
            "cannot read the CI jobs in {}: {e}; the daemon keeps them: see factory status",
            database.display()
        ))
    };
    let store = Store::read_only(&database).map_err(cannot)?;
    let watched = store.ci_repos().map_err(cannot)?;
    let repos: Vec<&(String, i64)> = watched
        .iter()
        .filter(|(repo, _)| w.repo.as_ref().is_none_or(|asked| names(repo, asked)))
        .collect();
    if let (Some(asked), true) = (&w.repo, repos.is_empty()) {
        return Err(Failure::usage(format!(
            "the daemon has read no CI of a repo {asked}; factory status --json lists the repos it watches"
        )));
    }
    let branches = Metrics::read_only(&paths.metrics())
        .and_then(|metrics| metrics.run_branches())
        .unwrap_or_default();
    let (from, to) = (w.from.saturating_mul(1000), w.to.saturating_mul(1000));
    let mut rows = Vec::new();
    let mut runs = HashSet::new();
    for (repo, _) in &repos {
        for job in store.ci_jobs_queued(repo, from, to).map_err(cannot)? {
            runs.insert(job.run_id);
            rows.push(row(repo, &job, branches.get(&job.run_id)));
        }
    }
    let runs = runs.len();
    let mut found = format!(
        "stats jobs {}: {} jobs of {runs} runs",
        span(&w),
        rows.len()
    );
    if from < prune::ci_job_cutoff(ctx.now_ms) {
        found.push_str(&format!(", kept {} days", prune::CI_JOB_DAYS));
    }
    let read: Vec<Value> = repos
        .iter()
        .map(|(repo, seen)| json!({"repo": repo, "read": moment(Some(*seen))}))
        .collect();
    // --json prints the rows themselves, and writes no file.
    if json {
        let document = json!({"window": w.json(), "repos": read, "runs": runs, "jobs": rows});
        return Ok(Done::new(found, document));
    }
    let lines: Vec<String> = std::iter::once(COLUMNS.join("\t"))
        .chain(rows.iter().map(line))
        .collect();
    let path = listing(&paths, "jobs", &w, None, &lines)?;
    let mut done = Done::new(format!("{found} → {}", path.display()), Value::Null);
    done.whole = true;
    Ok(done)
}

/// Whether `asked` names `repo` (`owner/name`), whole or by its name alone.
fn names(repo: &str, asked: &str) -> bool {
    let name = repo.rsplit('/').next().unwrap_or(repo);
    repo.eq_ignore_ascii_case(asked) || name.eq_ignore_ascii_case(asked)
}

fn row(repo: &str, job: &Job, branch: Option<&String>) -> Value {
    json!({
        "repo": repo,
        "run": job.run_id,
        "job": job.id,
        "branch": branch,
        "name": job.name,
        "runner": job.runner,
        "queued": moment(job.queued),
        "started": moment(job.started),
        "finished": moment(job.finished),
        "status": job.status,
        "conclusion": job.conclusion,
    })
}

/// A row as tab-separated text, `-` for what is not known.
fn line(row: &Value) -> String {
    COLUMNS
        .map(|column| match &row[column] {
            Value::Null => "-".to_owned(),
            Value::String(text) => text.replace(['\t', '\n'], " "),
            other => other.to_string(),
        })
        .join("\t")
}

/// A time as GitHub writes it: `2026-12-23T03:08:52Z`.
fn moment(ms: Option<i64>) -> Option<String> {
    let at = Timestamp::from_unix_millis(ms?).to_string();
    Some(at.replace(".000Z", "Z"))
}
