//! The store's row per ticket and role (spec #378, [`gantry_core::stats::tickets`]), made anew from
//! the store's own tables by every pass.

use std::collections::HashMap;
use std::path::Path;

use gantry_core::stats::prices::Usage;
use gantry_core::stats::review::Reviewer;
use gantry_core::stats::tickets::{Branch, Builder, Logged, ReviewRun, Store, rows};
use rusqlite::{Row, params};
use serde_json::json;

use super::Metrics;
use crate::paths::file_name;

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS tickets (
  ticket TEXT NOT NULL, repo TEXT NOT NULL, role TEXT NOT NULL, labels TEXT NOT NULL, tier TEXT,
  trial TEXT, drawn TEXT, probability REAL, ran TEXT NOT NULL, usage TEXT, minutes REAL,
  size INTEGER, blocking INTEGER, fixed INTEGER NOT NULL, disputed INTEGER, rounds INTEGER NOT NULL, escalated INTEGER NOT NULL,
  ci_failures INTEGER, builders INTEGER NOT NULL, state TEXT NOT NULL, started INTEGER NOT NULL, ended INTEGER NOT NULL, landed INTEGER,
  PRIMARY KEY (ticket, role));
";

/// Makes the rows of every ticket anew, as they stand at `now`.
pub(super) fn refresh(metrics: &mut Metrics, now: i64) -> rusqlite::Result<()> {
    let rows = rows(&metrics.tickets_store()?, now);
    let tx = metrics.db.transaction()?;
    tx.execute("DELETE FROM tickets", [])?;
    for row in rows {
        let draw = row.draw.as_ref();
        tx.execute(
            "INSERT INTO tickets (ticket, repo, role, labels, tier, trial, drawn, probability, ran, usage, minutes, size, blocking, fixed, disputed, rounds, escalated, ci_failures, builders, state, started, ended, landed) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23)",
            params![
                row.ticket,
                row.repo,
                row.role.as_str(),
                json!(row.labels).to_string(),
                row.tier,
                draw.map(|draw| &draw.trial),
                draw.map(|draw| draw.setting.to_string()),
                draw.map(|draw| draw.probability),
                json!(row.ran).to_string(),
                row.usage.map(|usage| json!(usage).to_string()),
                row.minutes,
                row.size,
                row.blocking,
                row.fixed,
                row.disputed,
                row.rounds,
                row.escalated,
                row.ci_failures,
                i64::try_from(row.builders).unwrap_or(i64::MAX),
                row.state.as_str(),
                row.started,
                row.ended,
                row.landed,
            ],
        )?;
    }
    tx.commit()
}

/// A session's tokens: by model, or for a review outside Claude Code its totals, whose record names
/// no model.
fn usage(r: &Row<'_>) -> rusqlite::Result<Vec<Usage>> {
    if let Some(usage) = r.get::<_, Option<String>>("usage")? {
        return Ok(serde_json::from_str(&usage).unwrap_or_default());
    }
    Ok(vec![Usage {
        model: r.get::<_, Option<String>>("model")?.unwrap_or_default(),
        input: r.get("input")?,
        cache_read: r.get("cache_read")?,
        cache_write_5m: r.get("cache_write")?,
        output: r.get("output")?,
        ..Usage::default()
    }])
}

impl Metrics {
    fn tickets_store(&self) -> rusqlite::Result<Store> {
        let mut branches: HashMap<(String, String), Branch> = self
            .branch_pulls()?
            .into_iter()
            .map(|(branch, pulls)| {
                let of = Branch {
                    open: pulls.open,
                    merged: pulls.merged,
                    ci_failures: 0,
                };
                (branch, of)
            })
            .collect();
        let mut failures = self.db.prepare(
            "SELECT repo, branch, COUNT(*) FROM ci_runs
             WHERE conclusion = 'failure' AND branch IS NOT NULL GROUP BY repo, branch",
        )?;
        let mut failed = failures.query([])?;
        while let Some(r) = failed.next()? {
            branches
                .entry((r.get(0)?, r.get(1)?))
                .or_default()
                .ci_failures = r.get(2)?;
        }
        Ok(Store {
            draws: self.logged("trial-draw")?,
            reviews: self.logged("review")?,
            escalations: self.logged("escalation")?,
            builders: self.builders()?,
            runs: self.review_runs()?,
            branches,
        })
    }

    fn logged(&self, kind: &str) -> rusqlite::Result<Vec<Logged>> {
        self.db
            .prepare("SELECT ts, data FROM events WHERE type = ?1 ORDER BY ts, id")?
            .query_map([kind], |r| {
                Ok(Logged {
                    ts: r.get(0)?,
                    data: serde_json::from_str(&r.get::<_, String>(1)?).unwrap_or_default(),
                })
            })?
            .collect()
    }

    fn builders(&self) -> rusqlite::Result<Vec<Builder>> {
        self.db
            .prepare(
                "SELECT * FROM sessions WHERE ticket IS NOT NULL AND started IS NOT NULL
                 ORDER BY started, id",
            )?
            .query_map([], |r| {
                let text = |key: &str| -> rusqlite::Result<String> {
                    Ok(r.get::<_, Option<String>>(key)?.unwrap_or_default())
                };
                Ok(Builder {
                    ticket: text("ticket")?,
                    lead: text("parent")?,
                    setting: format!("claude:{}:{}", text("model")?, text("effort")?),
                    started: r.get("started")?,
                    ended: r.get("ended")?,
                    usage: usage(r)?,
                    reviews: serde_json::from_str(&text("reviews")?).unwrap_or_default(),
                })
            })?
            .collect()
    }

    /// The records of reviewers' runs: Codex's and agy's by their file, Claude's headless sessions
    /// by their branch.
    fn review_runs(&self) -> rusqlite::Result<Vec<ReviewRun>> {
        self.db
            .prepare(
                "SELECT * FROM sessions WHERE kind IN ('codex', 'agy', 'headless')
                     AND repo IS NOT NULL AND started IS NOT NULL ORDER BY started, id",
            )?
            .query_map([], |r| {
                let file = file_name(Path::new(&r.get::<_, String>("file")?));
                let kind: String = r.get("kind")?;
                let label = [Reviewer::Codex, Reviewer::Agy]
                    .into_iter()
                    .find(|reviewer| reviewer.kind() == kind)
                    .and_then(|reviewer| file.strip_suffix(reviewer.suffix()));
                Ok(ReviewRun {
                    repo: r.get("repo")?,
                    label: label.map(str::to_owned),
                    branch: r.get("branch")?,
                    started: r.get("started")?,
                    usage: usage(r)?,
                })
            })?
            .collect()
    }
}
