//! factory-stats' collection, in Gantry: a pass reads Claude's session logs, the Codex and
//! agy review records, the event ledger, each repo's commits and, through gh, its CI runs and
//! PRs into the metrics store, `<state>/metrics.db`, the store and the rows the bun tool wrote.
//! `gantry stats collect` runs a pass by hand; the daemon runs one when it starts and once an
//! hour after.
//!
//! The store can always be rebuilt: delete it and run a pass (the ledger and the logs are the
//! sources). A log is read again only when its size or mtime changed since the pass that read it.

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gantry_adapters::gh::{Fetched, Meter};
use gantry_adapters::stats::{GhListings, GitHistory, Listing, PER_PAGE};
use gantry_core::name::{COMMAND, OLD_COMMAND};
use gantry_core::stats::git::{self as stats_git, HarnessCommit};
use gantry_core::stats::ledger::event_row;
use gantry_core::stats::review::{ReviewMeta, Reviewer};
use gantry_core::stats::session::{Parsed, SessionMeta, parse_session};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use serde_json::{Value, json};

use crate::clock;
use crate::config::{self, StatsSources};
use crate::ledger::Ledger;
use crate::output::{Done, Failure};
use crate::paths::{Paths, file_name, look_every};
use crate::quotas::QuotaKeeper;

pub mod defects;
pub mod digest;
pub mod jobs;
pub mod report;
mod tickets;
pub mod trials;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS sessions (
  id TEXT PRIMARY KEY, parent TEXT, file TEXT NOT NULL, size INTEGER NOT NULL, mtime INTEGER NOT NULL,
  kind TEXT NOT NULL, repo TEXT, cwd TEXT, branch TEXT, cc_version TEXT, model TEXT, effort TEXT, harness TEXT,
  started INTEGER, ended INTEGER, requests INTEGER, input INTEGER, cache_read INTEGER, cache_write INTEGER, output INTEGER,
  prompts INTEGER, interrupts INTEGER, rejections INTEGER, compactions INTEGER, tool_calls INTEGER, turn_ms INTEGER, skills TEXT, agent TEXT, ticket TEXT, reviews TEXT, usage TEXT);
CREATE TABLE IF NOT EXISTS tool_stats (session TEXT NOT NULL, tool TEXT NOT NULL, calls INTEGER NOT NULL, errors INTEGER NOT NULL, PRIMARY KEY (session, tool));
CREATE TABLE IF NOT EXISTS tool_errors (session TEXT NOT NULL, ts INTEGER, tool TEXT NOT NULL, cls TEXT NOT NULL, kind TEXT NOT NULL, snippet TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS tool_errors_session ON tool_errors(session);
CREATE TABLE IF NOT EXISTS events (id TEXT PRIMARY KEY, ts INTEGER NOT NULL, type TEXT NOT NULL, repo TEXT, data TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS events_type_ts ON events(type, ts);
CREATE TABLE IF NOT EXISTS commits (repo TEXT NOT NULL, sha TEXT NOT NULL, ts INTEGER NOT NULL, subject TEXT NOT NULL, type TEXT, files TEXT NOT NULL, PRIMARY KEY (repo, sha));
CREATE TABLE IF NOT EXISTS ci_runs (repo TEXT NOT NULL, id INTEGER NOT NULL, branch TEXT, sha TEXT, workflow TEXT, event TEXT, conclusion TEXT, attempt INTEGER, ts INTEGER NOT NULL, PRIMARY KEY (repo, id));
CREATE TABLE IF NOT EXISTS prs (repo TEXT NOT NULL, number INTEGER NOT NULL, branch TEXT, state TEXT, created INTEGER NOT NULL, merged INTEGER, closed INTEGER, head TEXT, PRIMARY KEY (repo, number));
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT);
";

/// Has the Claude session logs read again on the next pass: a size of -1 never matches.
const REREAD_SESSIONS: &str = "UPDATE sessions SET size = -1 WHERE kind NOT IN ('codex', 'agy')";
/// Has the pull requests read again on the next pass: GitHub can't call a page unchanged that no
/// ETag was sent for.
const REREAD_PULLS: &str = "DELETE FROM meta WHERE key LIKE 'etag:%:pulls:%'";

/// Columns added since the first schema, each with what has its rows read again. A store that
/// lacks one gains it.
const ADDED: [(&str, &str, &str); 5] = [
    ("sessions", "agent", REREAD_SESSIONS),
    ("sessions", "ticket", REREAD_SESSIONS),
    ("sessions", "reviews", REREAD_SESSIONS),
    ("sessions", "usage", REREAD_SESSIONS),
    ("prs", "head", REREAD_PULLS),
];

/// The parser's version, counted on from the bun tool's `PARSER`: a store an older parser wrote
/// has its Claude sessions read again. Bump it when the session parser or the classifier reads an
/// unchanged log differently.
const PARSER: u32 = 7;

const SESSION_COLUMNS: [&str; 31] = [
    "id",
    "parent",
    "file",
    "size",
    "mtime",
    "kind",
    "repo",
    "cwd",
    "branch",
    "cc_version",
    "model",
    "effort",
    "harness",
    "started",
    "ended",
    "requests",
    "input",
    "cache_read",
    "cache_write",
    "output",
    "prompts",
    "interrupts",
    "rejections",
    "compactions",
    "tool_calls",
    "turn_ms",
    "skills",
    "agent",
    "ticket",
    "reviews",
    "usage",
];

/// How often the daemon runs a pass.
pub const PERIOD_SECS: i64 = 3600;
/// How often the daemon looks whether a pass is due.
const LOOK: Duration = Duration::from_secs(5);
/// How long an open of the metrics store waits for another's lock.
const BUSY: Duration = Duration::from_secs(5);

/// Whether `e` is SQLite saying another connection holds the lock.
fn busy(e: &rusqlite::Error) -> bool {
    matches!(
        e.sqlite_error_code(),
        Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
    )
}

/// What a branch's pull requests came to.
#[derive(Clone, Debug, Default)]
pub struct Pulls {
    /// Whether one is open.
    pub open: bool,
    /// When the last of them was merged, in unix seconds.
    pub merged: Option<i64>,
    /// When the last of them was merged or closed, in unix seconds, and the last commit it had.
    /// A fork's is left out: its branch is another of the same name.
    pub ended: Option<(i64, String)>,
}

/// The metrics store, open.
pub struct Metrics {
    db: Connection,
}

impl Metrics {
    /// Opens the store at `path`, in WAL mode and up to date. Openers at once (scorecards written
    /// together, a pass beside a report) wait their turn: SQLite answers a lock two of them would
    /// deadlock on (each turning the store to WAL, say) with `database is locked` at once, past
    /// its busy timeout, so the whole open is tried again until [`BUSY`] is up.
    pub fn open(path: &Path) -> rusqlite::Result<Metrics> {
        let deadline = std::time::Instant::now() + BUSY;
        loop {
            match Metrics::open_once(path) {
                Err(e) if busy(&e) && std::time::Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                opened => return opened,
            }
        }
    }

    fn open_once(path: &Path) -> rusqlite::Result<Metrics> {
        let db = Connection::open(path)?;
        db.busy_timeout(BUSY)?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.execute_batch(SCHEMA)?;
        db.execute_batch(defects::SCHEMA)?;
        db.execute_batch(tickets::SCHEMA)?;
        migrate(&db)?;
        Ok(Metrics { db })
    }

    /// The store at `path` as it is: nothing is made, brought up to date or written.
    pub fn read_only(path: &Path) -> rusqlite::Result<Metrics> {
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(BUSY)?;
        Ok(Metrics { db })
    }

    /// The CI runs of pushes to a repo's main or master, each repo by its folder's name.
    pub fn main_runs(&self) -> rusqlite::Result<Vec<gantry_core::doctor::Run>> {
        self.db
            .prepare(
                "SELECT repo, workflow, sha, conclusion, ts FROM ci_runs
                 WHERE event = 'push' AND branch IN ('main', 'master')
                     AND workflow IS NOT NULL AND sha IS NOT NULL",
            )?
            .query_map([], |r| {
                Ok(gantry_core::doctor::Run {
                    repo: r.get(0)?,
                    workflow: r.get(1)?,
                    sha: r.get(2)?,
                    conclusion: r.get(3)?,
                    at: r.get::<_, i64>(4)? * 1000,
                })
            })?
            .collect()
    }

    /// What the pull requests of each branch came to, by its repo's folder name and its branch.
    pub fn branch_pulls(&self) -> rusqlite::Result<HashMap<(String, String), Pulls>> {
        let mut branches: HashMap<(String, String), Pulls> = HashMap::new();
        let mut stmt = self.db.prepare(
            "SELECT repo, branch, COALESCE(state, '') = 'OPEN', merged, COALESCE(merged, closed), head
             FROM prs WHERE branch IS NOT NULL",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let pulls = branches.entry((r.get(0)?, r.get(1)?)).or_default();
            pulls.open |= r.get::<_, bool>(2)?;
            pulls.merged = pulls.merged.max(r.get(3)?);
            let (at, head): (Option<i64>, Option<String>) = (r.get(4)?, r.get(5)?);
            pulls.ended = pulls.ended.take().max(at.zip(head));
        }
        Ok(branches)
    }

    /// The branch of each CI run the passes read, by its id, which is GitHub's alone.
    pub fn run_branches(&self) -> rusqlite::Result<HashMap<u64, String>> {
        self.db
            .prepare("SELECT id, branch FROM ci_runs WHERE branch IS NOT NULL")?
            .query_map([], |row| {
                Ok((row.get::<_, i64>(0)?.unsigned_abs(), row.get(1)?))
            })?
            .collect()
    }

    /// The Claude sessions that ended from `since` on, in unix seconds, each with its model.
    pub fn models_used(&self, since: i64) -> rusqlite::Result<Vec<gantry_core::doctor::Used>> {
        self.db
            .prepare(
                "SELECT model, ended FROM sessions WHERE model LIKE 'claude-%' AND ended >= ?1",
            )?
            .query_map([since], |r| {
                Ok(gantry_core::doctor::Used {
                    model: r.get(0)?,
                    ended: r.get::<_, i64>(1)? * 1000,
                })
            })?
            .collect()
    }

    /// When the last pass ended, in unix seconds; None before the first.
    pub fn last_collect(&self) -> rusqlite::Result<Option<i64>> {
        self.moment("last_collect")
    }

    /// When the CI runs of `checkout` were last read, in unix seconds; None before the first.
    pub fn ci_read(&self, checkout: &Path) -> rusqlite::Result<Option<i64>> {
        self.moment(&ci_read_key(checkout))
    }

    /// When the pull requests of `checkout` were last read, in unix seconds; None before the first.
    pub fn pulls_read(&self, checkout: &Path) -> rusqlite::Result<Option<i64>> {
        self.moment(&pulls_read_key(checkout))
    }

    fn moment(&self, key: &str) -> rusqlite::Result<Option<i64>> {
        let value: Option<String> = self
            .db
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()?;
        Ok(value.and_then(|v| v.parse().ok()))
    }
}

/// Brings a store an older schema or parser wrote up to date, under the write lock from the first
/// look on: of two openers at once, the second finds the work done.
fn migrate(db: &Connection) -> rusqlite::Result<()> {
    if missing_columns(db)?.is_empty() && !stale(db)? {
        return Ok(());
    }
    let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    for (table, column, reread) in missing_columns(&tx)? {
        tx.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} TEXT"))?;
        tx.execute(reread, [])?;
    }
    if stale(&tx)? {
        tx.execute(REREAD_SESSIONS, [])?;
        tx.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('parser', ?1)",
            [PARSER.to_string()],
        )?;
    }
    tx.commit()
}

/// The columns of [`ADDED`] the store lacks.
fn missing_columns(
    db: &Connection,
) -> rusqlite::Result<Vec<(&'static str, &'static str, &'static str)>> {
    let mut missing = Vec::new();
    for (table, column, reread) in ADDED {
        let mut stmt = db.prepare(&format!("PRAGMA table_info({table})"))?;
        let has = stmt
            .query_map([], |r| r.get::<_, String>(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .iter()
            .any(|c| c == column);
        if !has {
            missing.push((table, column, reread));
        }
    }
    Ok(missing)
}

/// Whether an older parser wrote the store's Claude sessions.
fn stale(db: &Connection) -> rusqlite::Result<bool> {
    let parser: Option<String> = db
        .query_row("SELECT value FROM meta WHERE key = 'parser'", [], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(parser.and_then(|p| p.parse::<f64>().ok()).unwrap_or(1.0) < f64::from(PARSER))
}

/// What one repo gave a pass: its commits, and its CI runs and PRs when gh read them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoPass {
    pub name: String,
    pub commits: usize,
    pub github: Option<(usize, usize)>,
}

/// What a pass read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pass {
    pub sessions: usize,
    pub codex: usize,
    pub agy: usize,
    pub events: usize,
    pub repos: Vec<RepoPass>,
}

impl Pass {
    fn done(&self) -> Done {
        let commits: usize = self.repos.iter().map(|r| r.commits).sum();
        let runs: usize = self
            .repos
            .iter()
            .filter_map(|r| r.github)
            .map(|(runs, _)| runs)
            .sum();
        let prs: usize = self
            .repos
            .iter()
            .filter_map(|r| r.github)
            .map(|(_, prs)| prs)
            .sum();
        let line = format!(
            "stats collected: {} session logs, {} Codex reviews, {} agy reviews, {} new events; {} repos: {commits} commits, {runs} CI runs, {prs} PRs",
            self.sessions,
            self.codex,
            self.agy,
            self.events,
            self.repos.len(),
        );
        let repos: Vec<Value> = self
            .repos
            .iter()
            .map(|r| json!({"name": r.name, "commits": r.commits, "runs": r.github.map(|g| g.0), "prs": r.github.map(|g| g.1)}))
            .collect();
        Done::new(
            line,
            json!({"sessions": self.sessions, "codex": self.codex, "agy": self.agy, "events": self.events, "repos": repos}),
        )
    }
}

/// `gantry stats collect`: one pass, here and now.
pub fn run(github: bool) -> Result<Done, Failure> {
    let paths = Paths::from_env()?;
    collect(&paths, github).map(|pass| pass.done())
}

fn cannot(paths: &Paths) -> impl Fn(rusqlite::Error) -> Failure + '_ {
    move |e| {
        Failure::precondition(format!(
            "cannot write the metrics store {}: {e}; check GANTRY_STATE and XDG_STATE_HOME",
            paths.metrics().display()
        ))
    }
}

/// One pass over every source into the metrics store.
pub fn collect(paths: &Paths, github: bool) -> Result<Pass, Failure> {
    let sources = config::stats_sources(paths)?;
    fs::create_dir_all(&paths.state).map_err(|e| {
        Failure::precondition(format!(
            "cannot create the state dir {}: {e}; check GANTRY_STATE and XDG_STATE_HOME",
            paths.state.display()
        ))
    })?;
    let mut metrics = Metrics::open(&paths.metrics()).map_err(cannot(paths))?;
    let harness = GitHistory
        .harness_log(&sources.dotfiles)
        .map(|log| stats_git::harness_commits(&log))
        .unwrap_or_default();
    follow_move(&metrics, &paths.reviews()).map_err(cannot(paths))?;
    let mut pass = Pass {
        sessions: ingest_sessions(&mut metrics, &paths.claude_projects(), &harness)
            .map_err(cannot(paths))?,
        codex: ingest_reviews(&mut metrics, Reviewer::Codex, &paths.reviews(), &harness)
            .map_err(cannot(paths))?,
        agy: ingest_reviews(&mut metrics, Reviewer::Agy, &paths.reviews(), &harness)
            .map_err(cannot(paths))?,
        events: ingest_events(&mut metrics, &paths.ledger()).map_err(cannot(paths))?,
        repos: Vec::new(),
    };
    let now = clock::now().unix_millis().div_euclid(1000);
    let repos = repos(&sources);
    for (name, path) in &repos {
        let commits =
            ingest_commits(&mut metrics, name, path, sources.git_days).map_err(cannot(paths))?;
        let github = if github {
            ingest_github(&mut metrics, name, path, now).map_err(cannot(paths))?
        } else {
            None
        };
        pass.repos.push(RepoPass {
            name: name.clone(),
            commits,
            github,
        });
    }
    tickets::refresh(&mut metrics, now).map_err(cannot(paths))?;
    defects::blame(&mut metrics, &repos, sources.git_days, now).map_err(cannot(paths))?;
    metrics
        .db
        .execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('last_collect', ?1)",
            [now.to_string()],
        )
        .map_err(cannot(paths))?;
    // A config that is wrong costs the trials their news, not the pass its end.
    if let Err(failure) = trials::keep(paths, &metrics, now) {
        eprintln!("gantry: stats: {}", failure.message);
    }
    Ok(pass)
}

/// The daemon's passes: one when it starts, then one each [`PERIOD_SECS`] after the last
/// pass ended, whoever ran it. After each, the last finished week's scorecard is written, once, and
/// the defects that wait are asked about. The daemon's log hears of a failing pass once, not at
/// every look until it is mended. None starts while a rate limit of GitHub's holds.
pub async fn keep(
    paths: Arc<Paths>,
    github: Arc<Meter>,
    ledger: Arc<Ledger>,
    quotas: Arc<QuotaKeeper>,
) {
    let mut failing = false;
    loop {
        let due = {
            let paths = Arc::clone(&paths);
            tokio::task::spawn_blocking(move || due(&paths))
                .await
                .unwrap_or(false)
        };
        if due && github.held().is_none() {
            let run = Arc::clone(&paths);
            let (ledger, quotas) = (Arc::clone(&ledger), Arc::clone(&quotas));
            let passed = tokio::task::spawn_blocking(move || {
                collect(&run, true)
                    .and_then(|_| report::weekly(&run))
                    .and_then(|_| defects::confirm(&run, &ledger, &quotas))
            })
            .await
            .unwrap_or_else(|e| Err(Failure::precondition(format!("a stats pass stopped: {e}"))));
            if let (Err(failure), false) = (&passed, failing) {
                eprintln!("gantry: stats: {}", failure.message);
            }
            failing = passed.is_err();
        }
        tokio::time::sleep(look_every(LOOK)).await;
    }
}

/// Whether a pass is due: none ran yet, or the last ended [`PERIOD_SECS`] ago or more. A store
/// that can't be read is due, so the pass says why.
fn due(paths: &Paths) -> bool {
    let now = clock::now().unix_millis().div_euclid(1000);
    // Asked every few seconds, so nothing is made or brought up to date: the pass does that.
    let Ok(metrics) = Metrics::read_only(&paths.metrics()) else {
        return true;
    };
    metrics
        .last_collect()
        .ok()
        .flatten()
        .is_none_or(|last| now - last >= PERIOD_SECS)
}

/// `[stats] repos`, else every git repo directly under `kode_dir`.
fn repos(sources: &StatsSources) -> Vec<(String, PathBuf)> {
    if !sources.repos.is_empty() {
        return sources
            .repos
            .iter()
            .map(|p| (file_name(p), p.clone()))
            .collect();
    }
    let Ok(entries) = fs::read_dir(&sources.kode_dir) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.join(".git").exists())
        .map(|p| (file_name(&p), p))
        .collect()
}

/// A file's size and mtime in whole seconds.
fn stat(path: &Path) -> Option<(i64, i64)> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?;
    let secs = match mtime.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_secs()).ok()?,
        Err(e) => -i64::try_from(e.duration().as_secs_f64().ceil() as u64).ok()?,
    };
    Some((i64::try_from(meta.len()).ok()?, secs))
}

fn read_lossy(path: &Path) -> Option<String> {
    fs::read(path)
        .ok()
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

/// The lines of `log`, one in memory at a time: session logs run to tens of megabytes, and the
/// allocator would keep that much in each thread's arena that ever read one whole.
pub(crate) fn lossy_lines(log: fs::File) -> impl Iterator<Item = std::io::Result<String>> {
    BufReader::new(log)
        .split(b'\n')
        .map(|line| line.map(|bytes| String::from_utf8_lossy(&bytes).into_owned()))
}

fn names(dir: &Path) -> Option<Vec<String>> {
    Some(
        fs::read_dir(dir)
            .ok()?
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect(),
    )
}

/// The session logs under Claude's projects dir: each top-level log, and each subagent's under
/// `<session>/subagents/`.
pub(crate) fn log_files(dir: &Path) -> Vec<(PathBuf, String, Option<String>)> {
    let mut found = Vec::new();
    for slug in names(dir).unwrap_or_default() {
        let project = dir.join(&slug);
        let Some(entries) = names(&project) else {
            continue;
        };
        for n in entries {
            if let Some(id) = n.strip_suffix(".jsonl") {
                found.push((project.join(&n), id.to_owned(), None));
                continue;
            }
            let subs = project.join(&n).join("subagents");
            for s in names(&subs).unwrap_or_default() {
                if let Some(sub) = s.strip_suffix(".jsonl") {
                    found.push((subs.join(&s), format!("{n}/{sub}"), Some(n.clone())));
                }
            }
        }
    }
    found
}

/// A subagent's type, from the `<agent>.meta.json` Claude Code writes beside its log.
fn agent_type(file: &Path) -> Option<String> {
    let meta = file.with_extension("meta.json");
    let value: Value = serde_json::from_str(&read_lossy(&meta)?).ok()?;
    value
        .get("agentType")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// The repo a directory belongs to (a worktree names its main repo); None when git can't say,
/// as once the directory is gone.
fn repo_of(cwd: &str, cache: &mut HashMap<String, Option<String>>) -> Option<String> {
    cache
        .entry(cwd.to_owned())
        .or_insert_with(|| {
            let common = GitHistory.common_dir(Path::new(cwd))?;
            Some(common.parent().map_or_else(String::new, file_name))
        })
        .clone()
}

/// The repo a worktree's path names: `<repo>` in `.herdr/worktrees/<repo>/<branch>` and in
/// `<repo>/.claude/worktrees/<name>`.
fn worktree_of(cwd: &str) -> Option<&str> {
    let herdr = cwd
        .split_once("/.herdr/worktrees/")
        .and_then(|(_, after)| after.split('/').next());
    let claude = || {
        let (before, _) = cwd.split_once("/.claude/worktrees/")?;
        before.rsplit('/').next()
    };
    herdr.or_else(claude).filter(|name| !name.is_empty())
}

/// The repo of a session whose directory git can't read: what a worktree's path names, else what
/// an earlier pass stored (so a path wins over a name an earlier pass got wrong), else the
/// directory's name.
fn gone_repo(db: &Connection, id: &str, cwd: &str) -> rusqlite::Result<String> {
    if let Some(repo) = worktree_of(cwd) {
        return Ok(repo.to_owned());
    }
    let stored: Option<Option<String>> = db
        .query_row("SELECT repo FROM sessions WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(stored
        .flatten()
        .unwrap_or_else(|| file_name(Path::new(cwd))))
}

/// Reads every session log whose size or mtime changed since the pass that read it.
fn ingest_sessions(
    metrics: &mut Metrics,
    dir: &Path,
    harness: &[HarnessCommit],
) -> rusqlite::Result<usize> {
    let known = known(&metrics.db, "SELECT id, size, mtime FROM sessions", [])?;
    let mut repos = HashMap::new();
    let mut n = 0;
    for (file, id, parent) in log_files(dir) {
        let Some((size, mtime)) = stat(&file) else {
            continue;
        };
        if known.get(&id) == Some(&(size, mtime)) {
            continue;
        }
        let Ok(log) = fs::File::open(&file) else {
            continue;
        };
        let meta = SessionMeta {
            id,
            parent,
            file: file.to_string_lossy().into_owned(),
            size,
            mtime,
        };
        let mut broken = false;
        let lines = lossy_lines(log).map_while(|line| line.map_err(|_| broken = true).ok());
        let mut parsed = parse_session(lines, &meta);
        if broken {
            continue;
        }
        if meta.parent.is_some() {
            parsed.row.agent = agent_type(&file);
        }
        parsed.row.repo = match parsed.row.cwd.as_deref() {
            None => None,
            Some(cwd) => Some(match repo_of(cwd, &mut repos) {
                Some(repo) => repo,
                None => gone_repo(&metrics.db, &parsed.row.id, cwd)?,
            }),
        };
        parsed.row.harness = parsed
            .row
            .started
            .and_then(|s| stats_git::harness_at(harness, s));
        save(&mut metrics.db, &parsed, &[])?;
        n += 1;
    }
    Ok(n)
}

/// Names each review's record in `reviews` that was read in the state folder of before #387 by the
/// path it has now, so no pass takes it for a new one.
fn follow_move(metrics: &Metrics, reviews: &Path) -> rusqlite::Result<()> {
    let old = reviews.parent().and_then(|state| {
        (state.file_name()? == COMMAND).then(|| state.with_file_name(OLD_COMMAND).join("reviews"))
    });
    if let Some(old) = old {
        metrics.db.execute(
            "UPDATE sessions SET file = ?1 || substr(file, length(?2) + 1)
             WHERE kind IN ('codex', 'agy') AND substr(file, 1, length(?2)) = ?2",
            [reviews, &old].map(|dir| format!("{}/", dir.display())),
        )?;
    }
    Ok(())
}

/// Reads every `<label><suffix>` record under `dir/<repo>/` that is new or changed.
fn ingest_reviews(
    metrics: &mut Metrics,
    reviewer: Reviewer,
    dir: &Path,
    harness: &[HarnessCommit],
) -> rusqlite::Result<usize> {
    let Some(repos) = names(dir) else {
        return Ok(0);
    };
    let known = known(
        &metrics.db,
        "SELECT file, size, mtime FROM sessions WHERE kind = ?1",
        [reviewer.kind()],
    )?;
    let mut n = 0;
    for repo in repos {
        let Some(files) = names(&dir.join(&repo)) else {
            continue;
        };
        for name in files {
            let Some(label) = name.strip_suffix(reviewer.suffix()) else {
                continue;
            };
            let file = dir.join(&repo).join(&name);
            let Some((size, mtime)) = stat(&file) else {
                continue;
            };
            let shown = file.to_string_lossy().into_owned();
            if known.get(&shown) == Some(&(size, mtime)) {
                continue;
            }
            let Some(text) = read_lossy(&file) else {
                continue;
            };
            let started =
                stat(&dir.join(&repo).join(format!("{label}.prompt"))).map_or(mtime, |(_, m)| m);
            let meta = ReviewMeta {
                id: format!("{}/{repo}/{label}@{started}", reviewer.kind()),
                file: shown.clone(),
                size,
                mtime,
                repo: repo.clone(),
                started: Some(started),
            };
            let mut parsed = reviewer.parse(&text, &meta);
            parsed.row.harness = stats_git::harness_at(harness, started);
            let old: Vec<String> = {
                let mut stmt = metrics
                    .db
                    .prepare("SELECT id FROM sessions WHERE file = ?1")?;
                stmt.query_map([&shown], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?
            };
            save(&mut metrics.db, &parsed, &old)?;
            n += 1;
        }
    }
    Ok(n)
}

/// The size and mtime of each row the query names by its first column.
fn known<P: rusqlite::Params>(
    db: &Connection,
    sql: &str,
    params: P,
) -> rusqlite::Result<HashMap<String, (i64, i64)>> {
    let mut stmt = db.prepare(sql)?;
    let rows = stmt.query_map(params, |r| {
        Ok((
            r.get::<_, String>(0)?,
            (r.get::<_, i64>(1)?, r.get::<_, i64>(2)?),
        ))
    })?;
    rows.collect()
}

/// Replaces a session's rows, and any rows under the old ids given, with a fresh parse.
fn save(db: &mut Connection, p: &Parsed, old: &[String]) -> rusqlite::Result<()> {
    let tx = db.transaction()?;
    let mut ids: Vec<&str> = old.iter().map(String::as_str).collect();
    if !ids.contains(&p.row.id.as_str()) {
        ids.push(&p.row.id);
    }
    for id in ids {
        tx.execute("DELETE FROM sessions WHERE id = ?1", [id])?;
        tx.execute("DELETE FROM tool_stats WHERE session = ?1", [id])?;
        tx.execute("DELETE FROM tool_errors WHERE session = ?1", [id])?;
    }
    let r = &p.row;
    let marks: Vec<String> = (1..=SESSION_COLUMNS.len())
        .map(|i| format!("?{i}"))
        .collect();
    tx.execute(
        &format!(
            "INSERT INTO sessions ({}) VALUES ({})",
            SESSION_COLUMNS.join(","),
            marks.join(",")
        ),
        params![
            r.id,
            r.parent,
            r.file,
            r.size,
            r.mtime,
            r.kind,
            r.repo,
            r.cwd,
            r.branch,
            r.cc_version,
            r.model,
            r.effort,
            r.harness,
            r.started,
            r.ended,
            r.requests,
            r.input,
            r.cache_read,
            r.cache_write,
            r.output,
            r.prompts,
            r.interrupts,
            r.rejections,
            r.compactions,
            r.tool_calls,
            r.turn_ms,
            r.skills,
            r.agent,
            r.ticket,
            r.reviews,
            r.usage
        ],
    )?;
    for (name, t) in &p.tools {
        tx.execute(
            "INSERT INTO tool_stats (session, tool, calls, errors) VALUES (?1, ?2, ?3, ?4)",
            params![r.id, name, t.calls, t.errors],
        )?;
    }
    for e in &p.errors {
        tx.execute(
            "INSERT INTO tool_errors (session, ts, tool, cls, kind, snippet) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![r.id, e.ts, e.tool, e.cls, e.kind, e.snippet],
        )?;
    }
    tx.commit()
}

/// Copies new ledger lines (a line's hash is its id, so reading one again adds nothing).
fn ingest_events(metrics: &mut Metrics, ledger: &Path) -> rusqlite::Result<usize> {
    let Ok(log) = fs::File::open(ledger) else {
        return Ok(0);
    };
    let tx = metrics.db.transaction()?;
    let mut n = 0;
    let lines = lossy_lines(log).map_while(Result::ok);
    for row in lines.filter_map(|line| event_row(&line)) {
        n += tx.execute(
            "INSERT OR IGNORE INTO events (id, ts, type, repo, data) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![row.id, row.ts, row.kind, row.repo, row.data],
        )?;
    }
    tx.commit()?;
    Ok(n)
}

fn ingest_commits(
    metrics: &mut Metrics,
    repo: &str,
    path: &Path,
    days: u32,
) -> rusqlite::Result<usize> {
    let Some(out) = GitHistory.commit_log(path, days) else {
        return Ok(0);
    };
    let commits = stats_git::commits(&out);
    let tx = metrics.db.transaction()?;
    for c in &commits {
        tx.execute(
            "INSERT OR REPLACE INTO commits (repo, sha, ts, subject, type, files) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![repo, c.sha, c.ts, c.subject, c.kind, c.files],
        )?;
    }
    tx.commit()?;
    Ok(commits.len())
}

/// A JSON number or text as SQLite keeps it.
fn sql(value: &Value) -> rusqlite::types::Value {
    use rusqlite::types::Value as Sql;
    match value {
        Value::Number(n) => n
            .as_i64()
            .map_or_else(|| n.as_f64().map_or(Sql::Null, Sql::Real), Sql::Integer),
        Value::String(s) => Sql::Text(s.clone()),
        Value::Bool(b) => Sql::Integer(i64::from(*b)),
        _ => Sql::Null,
    }
}

/// The meta key that keeps the ETag of the last answer to one page of a repo's listing. It
/// names the checkout, not the repo's name the rows are kept under: two checkouts of one name
/// can be two GitHub repos, each with its own ETags.
fn etag_key(checkout: &Path, listing: Listing, page: usize) -> String {
    format!("etag:{}:{}:{page}", checkout.display(), listing.name())
}

/// A page of a listing that changed: its number, the ETag GitHub gave it, and what it holds.
type Page = (usize, Option<String>, Value);

/// The pages of a listing that changed, and whether every page asked for was answered.
struct Changed {
    pages: Vec<Page>,
    whole: bool,
}

/// The pages of a listing that changed since the last pass read them, each with its ETag:
/// page 1 always asked, each page after it while the one before was full, or unchanged with a
/// next page on record. None when page 1 can't be read (no GitHub remote, gh failing). When a
/// later page can't, the one before it goes without its ETag, so the next pass reads both again.
fn changed_pages(
    db: &Connection,
    path: &Path,
    listing: Listing,
    pages: usize,
) -> rusqlite::Result<Option<Changed>> {
    let etag = |page: usize| -> rusqlite::Result<Option<String>> {
        db.query_row(
            "SELECT value FROM meta WHERE key = ?1",
            [etag_key(path, listing, page)],
            |r| r.get(0),
        )
        .optional()
    };
    let mut changed: Vec<Page> = Vec::new();
    let mut whole = true;
    for page in 1..=pages {
        let sent = etag(page)?;
        match GhListings.page(path, listing, page, sent.as_deref()) {
            Err(_) if page == 1 => return Ok(None),
            Err(_) => {
                whole = false;
                if let Some((_, etag, _)) = changed.last_mut() {
                    *etag = None;
                }
                break;
            }
            Ok(Fetched::NotModified) => {
                if etag(page + 1)?.is_none() {
                    break;
                }
            }
            Ok(Fetched::Fresh { etag, value }) => {
                let entries = match listing {
                    Listing::Runs => value["workflow_runs"].as_array().map_or(0, Vec::len),
                    Listing::Pulls => value.as_array().map_or(0, Vec::len),
                };
                changed.push((page, etag, value));
                if entries < PER_PAGE {
                    break;
                }
            }
        }
    }
    Ok(Some(Changed {
        pages: changed,
        whole,
    }))
}

/// The meta key that keeps when a checkout's CI runs were last read, changed or not.
fn ci_read_key(checkout: &Path) -> String {
    format!("ci_read:{}", checkout.display())
}

/// The meta key that keeps when a checkout's pull requests were last read whole, changed or not.
fn pulls_read_key(checkout: &Path) -> String {
    format!("pulls_read:{}", checkout.display())
}

/// CI runs and PRs from GitHub, each page read only when it changed since the last pass read
/// it: its ETag is kept in the store's meta, and GitHub answers an unchanged page with a 304
/// that costs no rate limit. The counts are of the rows the changed pages held; None when the
/// repo has no GitHub remote or gh fails.
fn ingest_github(
    metrics: &mut Metrics,
    repo: &str,
    path: &Path,
    now: i64,
) -> rusqlite::Result<Option<(usize, usize)>> {
    let Some(runs) = changed_pages(&metrics.db, path, Listing::Runs, stats_git::RUN_PAGES)? else {
        return Ok(None);
    };
    let pulls = changed_pages(&metrics.db, path, Listing::Pulls, stats_git::PR_PAGES)?;
    let pulls_whole = pulls.as_ref().is_some_and(|pulls| pulls.whole);
    let (runs, pulls) = (runs.pages, pulls.map_or_else(Vec::new, |pulls| pulls.pages));
    let tx = metrics.db.transaction()?;
    let (mut run_count, mut pr_count) = (0, 0);
    tx.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
        params![ci_read_key(path), now.to_string()],
    )?;
    if pulls_whole {
        tx.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            params![pulls_read_key(path), now.to_string()],
        )?;
    }
    for (_, _, value) in &runs {
        let (rows, _) = stats_git::run_rows(value, now);
        for r in &rows {
            tx.execute(
                "INSERT OR REPLACE INTO ci_runs (repo, id, branch, sha, workflow, event, conclusion, attempt, ts) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![repo, sql(&r.id), r.branch, r.sha, r.workflow, r.event, r.conclusion, sql(&r.attempt), r.ts],
            )?;
        }
        run_count += rows.len();
    }
    for (_, _, value) in &pulls {
        let rows = stats_git::pr_rows(value, now);
        for p in &rows {
            tx.execute(
                "INSERT OR REPLACE INTO prs (repo, number, branch, state, created, merged, closed, head) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![repo, sql(&p.number), p.branch, p.state, p.created, p.merged, p.closed, p.head],
            )?;
        }
        pr_count += rows.len();
    }
    for (listing, pages) in [(Listing::Runs, &runs), (Listing::Pulls, &pulls)] {
        for (page, etag, _) in pages {
            let key = etag_key(path, listing, *page);
            match etag {
                Some(etag) => tx.execute(
                    "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                    params![key, etag],
                )?,
                None => tx.execute("DELETE FROM meta WHERE key = ?1", [key])?,
            };
        }
    }
    tx.commit()?;
    Ok(Some((run_count, pr_count)))
}
