//! The daemon's SQLite database, `<state>/factory.db`, in WAL mode: what a daemon restart must
//! not lose: each review backend's quota, the Claude and Codex plans' quotas, the leads spawned whose end is not yet in the
//! ledger, whether the context steward runs and what it has done to each session, each wait
//! that outlives its CLI (`--notify`), each blocking `factory wait` the daemon holds, each
//! review slot granted and not yet given back, each review waiting for one, and the
//! watched repos' CI as GitHub last answered it, with every job's queued, started and finished
//! times.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use factory_core::agy;
use factory_core::claude::{ClaudeQuota, Limit};
use factory_core::codex::CodexQuota;
use factory_core::fleet::{Job, Main, Pull, PullState, RepoCi, Runner, RunnerState};
use factory_core::history::{self, HistoryRow};
use factory_core::lead;
use factory_core::quota::Quota;
use factory_core::status::QueuedReview;
use factory_core::timestamp::Timestamp;
use factory_core::usage::{UsageWindow, WindowKind};
use factory_core::wait::WaitOn;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::lab::wire::Process;
use crate::output::Failure;
use crate::protocol::{NotifyOn, SessionParam};

/// A review waiting for a slot, at place `id`, and its process, which may ask again for the
/// place under the next daemon.
pub struct QueuedRow {
    pub id: i64,
    pub queued: QueuedReview,
    pub review: Option<Process>,
    /// Whether the review was told the place's id, so it asks for the place by its id (#209).
    pub told: bool,
}

/// A review slot the daemon granted: its backend, the tier of the review in it, and the review's
/// process, which holds it until it exits however many daemons that outlives.
pub struct ReviewSlot {
    pub id: i64,
    pub backend: String,
    pub tier: Option<String>,
    /// None when the daemon could not tell who asked: such a slot ends with its daemon.
    pub review: Option<Process>,
}

/// The schema version this daemon writes, kept in `PRAGMA user_version`.
const VERSION: i64 = 7;

/// What schema 7 adds to the quota table an older schema made: how a cooldown was recorded
/// (#284).
const COOLED_COLUMNS: [(&str, &str); 2] = [("shown", "INTEGER"), ("cooled_ms", "INTEGER")];

/// A cooldown as a daemon recorded it, which the next daemon reads back (#284).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cooled {
    /// At this time, by a limit the harness's usage shows: a later reading with room lifts it.
    Shown(Timestamp),
    /// By a limit its usage does not show: it holds until its reset.
    Unshown,
}

/// What schema 6 adds to a table an older schema made: Claude's weekly window.
const WEEKLY_COLUMNS: [(&str, &str); 3] = [
    ("weekly_used_percent", "REAL"),
    ("weekly_resets_ms", "INTEGER"),
    ("weekly_seen_ms", "INTEGER"),
];

pub struct Store {
    db: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Store, Failure> {
        let cannot = |e: rusqlite::Error| {
            Failure::precondition(format!(
                "cannot open the database {}: {e}; check FACTORY_STATE, or move the file aside",
                path.display()
            ))
        };
        let mut db = Connection::open(path).map_err(cannot)?;
        // It holds the inbox tokens of the sessions that wait with --notify; SQLite gives its WAL
        // files the database's mode.
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(|e| {
            Failure::precondition(format!(
                "cannot make the database {} private: {e}; check its owner",
                path.display()
            ))
        })?;
        db.pragma_update(None, "journal_mode", "wal")
            .map_err(cannot)?;
        let version: i64 = db
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(cannot)?;
        if version > VERSION {
            return Err(Failure::precondition(format!(
                "the database {} is from a newer factory (schema {version}); upgrade factory",
                path.display()
            )));
        }
        // One transaction: a store is at one schema or the next, never halfway. It takes the write
        // lock first, as `atomically` does: the migration looks before it writes.
        let migration = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(cannot)?;
        migration
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS quota (
                 backend TEXT PRIMARY KEY,
                 state TEXT NOT NULL CHECK (state IN ('available', 'cooling')),
                 until_ms INTEGER,
                 shown INTEGER,
                 cooled_ms INTEGER
             );
             CREATE TABLE IF NOT EXISTS lead (
                 name TEXT PRIMARY KEY,
                 repo TEXT NOT NULL,
                 report TEXT NOT NULL,
                 ended INTEGER NOT NULL DEFAULT 0,
                 checkout TEXT,
                 closing TEXT
             );
             CREATE TABLE IF NOT EXISTS lead_pending (
                 name TEXT NOT NULL,
                 repo TEXT NOT NULL,
                 run INTEGER NOT NULL,
                 checkout TEXT NOT NULL,
                 PRIMARY KEY (name, repo, run)
             );
             CREATE TABLE IF NOT EXISTS monitor (
                 id INTEGER PRIMARY KEY CHECK (id = 1),
                 running INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS context (
                 log TEXT PRIMARY KEY,
                 lead TEXT NOT NULL,
                 agent TEXT,
                 tokens INTEGER,
                 asked INTEGER NOT NULL DEFAULT 0,
                 told INTEGER NOT NULL DEFAULT 0
             );
             CREATE TABLE IF NOT EXISTS notify_wait (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 kind TEXT NOT NULL CHECK (kind IN ('ci', 'lead')),
                 target TEXT NOT NULL,
                 cwd TEXT,
                 poll_secs INTEGER,
                 waiter TEXT,
                 socket TEXT NOT NULL,
                 token TEXT NOT NULL,
                 pid INTEGER,
                 start TEXT,
                 deadline_ms INTEGER NOT NULL,
                 limit_secs INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS claude_quota (
                 id INTEGER PRIMARY KEY CHECK (id = 1),
                 used_percent REAL,
                 resets_ms INTEGER,
                 seen_ms INTEGER,
                 limit_until_ms INTEGER,
                 limit_at_ms INTEGER,
                 weekly_used_percent REAL,
                 weekly_resets_ms INTEGER,
                 weekly_seen_ms INTEGER
             );
             CREATE TABLE IF NOT EXISTS codex_quota (
                 id INTEGER PRIMARY KEY CHECK (id = 1),
                 used_percent REAL,
                 resets_ms INTEGER,
                 seen_ms INTEGER,
                 weekly_used_percent REAL,
                 weekly_resets_ms INTEGER,
                 weekly_seen_ms INTEGER,
                 plan TEXT,
                 reset_credits INTEGER NOT NULL DEFAULT 0,
                 asked_ms INTEGER
             );
             CREATE TABLE IF NOT EXISTS usage_history (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 harness TEXT NOT NULL,
                 quota_group TEXT,
                 window TEXT NOT NULL,
                 used_percent REAL,
                 resets_ms INTEGER,
                 seen_ms INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS usage_history_seen ON usage_history (seen_ms);
             CREATE INDEX IF NOT EXISTS usage_history_key
                 ON usage_history (harness, quota_group, window, id);
             CREATE TABLE IF NOT EXISTS ci_runner (
                 repo TEXT NOT NULL,
                 id INTEGER NOT NULL,
                 name TEXT NOT NULL,
                 status TEXT NOT NULL,
                 busy INTEGER NOT NULL DEFAULT 0,
                 seen_ms INTEGER NOT NULL,
                 PRIMARY KEY (repo, id)
             );
             CREATE TABLE IF NOT EXISTS ci_job (
                 repo TEXT NOT NULL,
                 id INTEGER NOT NULL,
                 run_id INTEGER NOT NULL,
                 name TEXT NOT NULL,
                 status TEXT NOT NULL,
                 conclusion TEXT,
                 runner TEXT,
                 queued_ms INTEGER,
                 started_ms INTEGER,
                 finished_ms INTEGER,
                 labels TEXT,
                 PRIMARY KEY (repo, id)
             );
             CREATE TABLE IF NOT EXISTS ci_pull (
                 repo TEXT NOT NULL,
                 number INTEGER NOT NULL,
                 branch TEXT NOT NULL,
                 url TEXT NOT NULL,
                 state TEXT NOT NULL,
                 seen_ms INTEGER NOT NULL,
                 PRIMARY KEY (repo, number)
             );
             CREATE TABLE IF NOT EXISTS ci_main (
                 repo TEXT PRIMARY KEY,
                 sha TEXT NOT NULL,
                 state TEXT NOT NULL,
                 seen_ms INTEGER NOT NULL,
                 unfinished INTEGER NOT NULL DEFAULT 0
             );
             CREATE TABLE IF NOT EXISTS ci_seen (
                 repo TEXT PRIMARY KEY,
                 seen_ms INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS review_slot (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 backend TEXT NOT NULL,
                 tier TEXT,
                 pid INTEGER,
                 start TEXT
             );
             CREATE TABLE IF NOT EXISTS review_queue (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 label TEXT,
                 repo TEXT,
                 tier TEXT,
                 since_ms INTEGER NOT NULL,
                 pid INTEGER,
                 start TEXT,
                 told INTEGER NOT NULL DEFAULT 0
             );
             CREATE TABLE IF NOT EXISTS scope_stamp (
                 id INTEGER PRIMARY KEY CHECK (id = 1),
                 last INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS prune_pass (
                 id INTEGER PRIMARY KEY CHECK (id = 1),
                 began_ms INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS lead_promise (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 need_mb INTEGER NOT NULL,
                 started_ms INTEGER
             );
             CREATE TABLE IF NOT EXISTS wait (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 kind TEXT NOT NULL,
                 target TEXT NOT NULL,
                 waiter TEXT,
                 deadline_ms INTEGER NOT NULL,
                 limit_secs INTEGER NOT NULL,
                 since_ms INTEGER,
                 lead_pane TEXT,
                 lead_report TEXT
             );
             ",
            )
            .map_err(cannot)?;
        add_late_columns(&migration).map_err(cannot)?;
        move_pending_runs(&migration).map_err(cannot)?;
        drop_other_vendors_agy_history(&migration).map_err(cannot)?;
        if version < VERSION {
            add_columns(&migration, "claude_quota", &WEEKLY_COLUMNS).map_err(cannot)?;
            // A cooldown kept before schema 7 says nothing of how it was recorded: a reading
            // with room lifts it, as it did then.
            add_columns(&migration, "quota", &COOLED_COLUMNS).map_err(cannot)?;
            migration
                .pragma_update(None, "user_version", VERSION)
                .map_err(cannot)?;
        }
        migration.commit().map_err(cannot)?;
        Ok(Store { db })
    }

    /// Records that the lead `name` was spawned in `repo` and will leave its final report at
    /// `report`; its end is not in the ledger yet. `checkout` is the JSON of what the spawn made,
    /// which closing the lead once it finishes needs.
    pub fn lead_started(
        &self,
        name: &str,
        repo: &str,
        report: &str,
        checkout: Option<&str>,
        scope: Option<&str>,
    ) -> rusqlite::Result<()> {
        self.db.execute(
            "INSERT INTO lead (name, repo, report, ended, checkout, scope)
             VALUES (?1, ?2, ?3, 0, ?4, ?5)
             ON CONFLICT (name) DO UPDATE
             SET repo = ?2, report = ?3, ended = 0, checkout = ?4, closing = NULL, scope = ?5,
                 peak_mb = NULL",
            params![name, repo, report, checkout, scope],
        )?;
        Ok(())
    }

    /// The stamp of the next lead scope with the clock at `now_ms` (see [`lead::next_stamp`]), kept
    /// as the last one handed out before it is: no daemon hands it out again, whatever the clock
    /// does after. The last is the kept one, or a later one a lead's row names, as a build that
    /// kept none left them. An error once no stamp is left that the database can keep.
    pub fn next_scope_stamp(&self, now_ms: u64) -> rusqlite::Result<u64> {
        self.atomically(|store| {
            let kept: Option<i64> = store
                .db
                .query_row("SELECT last FROM scope_stamp WHERE id = 1", [], |row| {
                    row.get(0)
                })
                .optional()?;
            let mut last = kept.and_then(|last| u64::try_from(last).ok()).unwrap_or(0);
            let mut scopes = store
                .db
                .prepare("SELECT scope FROM lead WHERE scope IS NOT NULL")?;
            for scope in scopes.query_map([], |row| row.get::<_, String>(0))? {
                last = last.max(lead::scope_stamp(&scope?).unwrap_or(0));
            }
            let spent = || {
                rusqlite::Error::ToSqlConversionFailure(
                    "the lead scopes' stamps are spent: no later one fits the database".into(),
                )
            };
            let next = lead::next_stamp(last, now_ms).ok_or_else(spent)?;
            let kept = i64::try_from(next).map_err(|_| spent())?;
            store.db.execute(
                "INSERT INTO scope_stamp (id, last) VALUES (1, ?1)
                 ON CONFLICT (id) DO UPDATE SET last = ?1",
                params![kept],
            )?;
            Ok(next)
        })
    }

    /// Keeps `peak_mb` as the peak of the lead `name` of `repo` running in the scope `scope`,
    /// unless it has a higher one already; a respawn of the name, in another scope, keeps its own.
    pub fn lead_peak(
        &self,
        name: &str,
        repo: &str,
        scope: &str,
        peak_mb: u64,
    ) -> rusqlite::Result<()> {
        let peak = i64::try_from(peak_mb).unwrap_or(i64::MAX);
        self.db.execute(
            "UPDATE lead SET peak_mb = MAX(COALESCE(peak_mb, 0), ?4)
             WHERE name = ?1 AND repo = ?2 AND scope = ?3",
            params![name, repo, scope, peak],
        )?;
        Ok(())
    }

    /// Records that the end of the lead `name` of `repo` is in the ledger; a lead of that name
    /// spawned since in another repo keeps its record.
    pub fn lead_ended(&self, name: &str, repo: &str) -> rusqlite::Result<()> {
        self.db.execute(
            "UPDATE lead SET ended = 1 WHERE name = ?1 AND repo = ?2",
            params![name, repo],
        )?;
        Ok(())
    }

    /// As [`Store::lead_ended`], and keeps that the end of the `run`th run said `pending=branch`,
    /// with the checkout it is to be settled by: kept apart from the lead's row, which a respawn
    /// of its name takes over, until [`Store::lead_settled`] says it is settled.
    pub fn lead_ended_pending(&self, name: &str, repo: &str, run: usize) -> rusqlite::Result<()> {
        self.atomically(|store| {
            store.lead_ended(name, repo)?;
            store.db.execute(
                "INSERT OR IGNORE INTO lead_pending (name, repo, run, checkout)
                 SELECT name, repo, ?3, checkout FROM lead
                 WHERE name = ?1 AND repo = ?2 AND checkout IS NOT NULL",
                params![name, repo, i64::try_from(run).unwrap_or(i64::MAX)],
            )?;
            Ok(())
        })
    }

    /// Records that the branch the `run`th run of the lead `name` of `repo` left pending is
    /// settled in the ledger.
    pub fn lead_settled(&self, name: &str, repo: &str, run: usize) -> rusqlite::Result<()> {
        self.db.execute(
            "DELETE FROM lead_pending WHERE name = ?1 AND repo = ?2 AND run = ?3",
            params![name, repo, i64::try_from(run).unwrap_or(i64::MAX)],
        )?;
        Ok(())
    }

    /// The runs of ended leads whose branch the end left pending, with the JSON of what their
    /// spawn made: a respawn of the name since leaves them be.
    pub fn leads_pending(&self) -> rusqlite::Result<Vec<PendingRow>> {
        let mut rows = self
            .db
            .prepare("SELECT name, repo, checkout, run FROM lead_pending ORDER BY name, run")?;
        rows.query_map([], |row| {
            Ok(PendingRow {
                name: row.get(0)?,
                repo: row.get(1)?,
                checkout: row.get(2)?,
                run: usize::try_from(row.get::<_, i64>(3)?).unwrap_or(usize::MAX),
            })
        })?
        .collect()
    }

    /// Keeps the parts of the lead `name` of `repo` the daemon is about to have removed, as a
    /// `lead-end` lists parts.
    pub fn lead_closing(&self, name: &str, repo: &str, closing: &str) -> rusqlite::Result<()> {
        self.db.execute(
            "UPDATE lead SET closing = ?3 WHERE name = ?1 AND repo = ?2",
            params![name, repo, closing],
        )?;
        Ok(())
    }

    /// The leads spawned whose end is not in the ledger yet.
    pub fn leads_running(&self) -> rusqlite::Result<Vec<LeadRow>> {
        let mut rows = self.db.prepare(
            "SELECT name, repo, report, checkout, closing, scope, peak_mb FROM lead
             WHERE ended = 0 ORDER BY name",
        )?;
        rows.query_map([], |row| {
            Ok(LeadRow {
                name: row.get(0)?,
                repo: row.get(1)?,
                report: row.get(2)?,
                checkout: row.get(3)?,
                closing: row.get(4)?,
                scope: row.get(5)?,
                peak_mb: row
                    .get::<_, Option<i64>>(6)?
                    .and_then(|peak| u64::try_from(peak).ok()),
            })
        })?
        .collect()
    }

    /// Keeps that a lead was admitted needing `need_mb`, not started yet; its row's id.
    pub fn promise_lead(&self, need_mb: i64) -> rusqlite::Result<i64> {
        self.db.execute(
            "INSERT INTO lead_promise (need_mb, started_ms) VALUES (?1, NULL)",
            params![need_mb],
        )?;
        Ok(self.db.last_insert_rowid())
    }

    /// Keeps that the lead promised in row `id` started at `started_ms`.
    pub fn promised_lead_started(&self, id: i64, started_ms: i64) -> rusqlite::Result<()> {
        self.db.execute(
            "UPDATE lead_promise SET started_ms = ?2 WHERE id = ?1",
            params![id, started_ms],
        )?;
        Ok(())
    }

    /// Forgets the lead promised in row `id`.
    pub fn unpromise_lead(&self, id: i64) -> rusqlite::Result<()> {
        self.db
            .execute("DELETE FROM lead_promise WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// The leads promised: each row's id, need in MB and start, none for one not started.
    pub fn lead_promises(&self) -> rusqlite::Result<Vec<(i64, i64, Option<i64>)>> {
        let mut rows = self
            .db
            .prepare("SELECT id, need_mb, started_ms FROM lead_promise ORDER BY id")?;
        rows.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect()
    }

    /// The review slots granted and not given back, oldest first.
    pub fn review_slots(&self) -> rusqlite::Result<Vec<ReviewSlot>> {
        let mut rows = self
            .db
            .prepare("SELECT id, backend, tier, pid, start FROM review_slot ORDER BY id")?;
        rows.query_map([], |row| {
            let pid: Option<i64> = row.get(3)?;
            let start: Option<String> = row.get(4)?;
            Ok(ReviewSlot {
                id: row.get(0)?,
                backend: row.get(1)?,
                tier: row.get(2)?,
                review: pid.zip(start).map(|(pid, start)| Process { pid, start }),
            })
        })?
        .collect()
    }

    /// Records a slot on `backend` granted to a `tier` review run by `review`, and returns its
    /// number. A review holds one slot: any other its process holds, such as one it could not
    /// give back, goes in the same transaction.
    pub fn take_review_slot(
        &self,
        backend: &str,
        tier: Option<&str>,
        review: Option<&Process>,
    ) -> rusqlite::Result<i64> {
        self.atomically(|store| {
            if let Some(review) = review {
                store.db.execute(
                    "DELETE FROM review_slot WHERE pid = ?1 AND start = ?2",
                    params![review.pid, review.start],
                )?;
            }
            store.db.execute(
                "INSERT INTO review_slot (backend, tier, pid, start) VALUES (?1, ?2, ?3, ?4)",
                params![
                    backend,
                    tier,
                    review.map(|review| review.pid),
                    review.map(|review| review.start.as_str())
                ],
            )?;
            Ok(store.db.last_insert_rowid())
        })
    }

    /// Records that review slot `id` was given back.
    pub fn free_review_slot(&self, id: i64) -> rusqlite::Result<()> {
        self.db
            .execute("DELETE FROM review_slot WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// The reviews waiting for a slot, oldest first.
    pub fn review_queue(&self) -> rusqlite::Result<Vec<QueuedRow>> {
        let mut rows = self.db.prepare(
            "SELECT id, label, repo, tier, since_ms, pid, start, told FROM review_queue ORDER BY id",
        )?;
        rows.query_map([], |row| {
            let pid: Option<i64> = row.get(5)?;
            let start: Option<String> = row.get(6)?;
            Ok(QueuedRow {
                id: row.get(0)?,
                queued: QueuedReview {
                    label: row.get(1)?,
                    repo: row.get(2)?,
                    tier: row.get(3)?,
                    since: row.get(4)?,
                },
                review: pid.zip(start).map(|(pid, start)| Process { pid, start }),
                told: row.get(7)?,
            })
        })?
        .collect()
    }

    /// Records that the review at place `id` was told the place's id.
    pub fn told_review(&self, id: i64) -> rusqlite::Result<()> {
        self.db.execute(
            "UPDATE review_queue SET told = 1 WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    /// Records that `queued`, run by `review`, waits for a slot, and returns its place.
    pub fn queue_review(
        &self,
        queued: &QueuedReview,
        review: Option<&Process>,
    ) -> rusqlite::Result<i64> {
        self.db.execute(
            "INSERT INTO review_queue (label, repo, tier, since_ms, pid, start)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                queued.label,
                queued.repo,
                queued.tier,
                queued.since,
                review.map(|review| review.pid),
                review.map(|review| review.start.as_str())
            ],
        )?;
        Ok(self.db.last_insert_rowid())
    }

    /// Records that the review at place `id` no longer waits.
    pub fn unqueue_review(&self, id: i64) -> rusqlite::Result<()> {
        self.db
            .execute("DELETE FROM review_queue WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Every backend's recorded quota, and how its cooldown was recorded when that is known; one
    /// never recorded is unknown.
    pub fn quotas(&self) -> rusqlite::Result<Vec<(String, Quota, Option<Cooled>)>> {
        let mut rows = self.db.prepare(
            "SELECT backend, state, until_ms, shown, cooled_ms FROM quota ORDER BY backend",
        )?;
        rows.query_map([], |row| {
            let state: String = row.get(1)?;
            let until: Option<i64> = row.get(2)?;
            let cooled = match (
                row.get::<_, Option<bool>>(3)?,
                row.get::<_, Option<i64>>(4)?,
            ) {
                (Some(false), _) => Some(Cooled::Unshown),
                (Some(true), Some(at)) => Some(Cooled::Shown(Timestamp::from_unix_millis(at))),
                _ => None,
            };
            Ok((row.get(0)?, quota_of(&state, until), cooled))
        })?
        .collect()
    }

    /// Records `backend`'s quota, and how its cooldown was recorded when that is known.
    pub fn set_quota(
        &self,
        backend: &str,
        quota: Quota,
        cooled: Option<Cooled>,
    ) -> rusqlite::Result<()> {
        let (state, until) = match quota {
            Quota::Unknown => {
                self.db
                    .execute("DELETE FROM quota WHERE backend = ?1", params![backend])?;
                return Ok(());
            }
            Quota::Available => ("available", None),
            Quota::CoolingDown { until } => ("cooling", Some(until.unix_millis())),
        };
        let (shown, cooled_ms) = match cooled {
            Some(Cooled::Shown(at)) => (Some(true), Some(at.unix_millis())),
            Some(Cooled::Unshown) => (Some(false), None),
            None => (None, None),
        };
        self.db.execute(
            "INSERT INTO quota (backend, state, until_ms, shown, cooled_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (backend) DO UPDATE
             SET state = ?2, until_ms = ?3, shown = ?4, cooled_ms = ?5",
            params![backend, state, until, shown, cooled_ms],
        )?;
        Ok(())
    }
}

impl Store {
    /// The Claude plan's quota as last recorded; nothing recorded is nothing known.
    pub fn claude_quota(&self) -> rusqlite::Result<ClaudeQuota> {
        type Reading = (Option<f64>, Option<i64>, Option<i64>);
        let row = self
            .db
            .query_row(
                "SELECT used_percent, resets_ms, seen_ms, limit_until_ms, limit_at_ms,
                     weekly_used_percent, weekly_resets_ms, weekly_seen_ms
                 FROM claude_quota WHERE id = 1",
                [],
                |row| {
                    let five: Reading = (row.get(0)?, row.get(1)?, row.get(2)?);
                    let weekly: Reading = (row.get(5)?, row.get(6)?, row.get(7)?);
                    let limit = (row.get::<_, Option<i64>>(3)?, row.get::<_, Option<i64>>(4)?);
                    Ok((five, weekly, limit))
                },
            )
            .optional()?;
        let Some((five, weekly, (until, at))) = row else {
            return Ok(ClaudeQuota::default());
        };
        let stamp = Timestamp::from_unix_millis;
        let window = |kind, (used, resets, seen): Reading| match (used, resets, seen) {
            (Some(used_percent), Some(resets), Some(seen)) => Some(UsageWindow {
                kind,
                used_percent,
                resets: stamp(resets),
                seen: stamp(seen),
            }),
            _ => None,
        };
        Ok(ClaudeQuota {
            five_hour: window(WindowKind::FiveHour, five),
            weekly: window(WindowKind::Weekly, weekly),
            limit: until.zip(at).map(|(until, at)| Limit {
                until: stamp(until),
                at: stamp(at),
            }),
        })
    }

    /// Records the Claude plan's quota.
    pub fn set_claude_quota(&self, quota: &ClaudeQuota) -> rusqlite::Result<()> {
        let (five, weekly) = (quota.five_hour, quota.weekly);
        self.db.execute(
            "INSERT INTO claude_quota (id, used_percent, resets_ms, seen_ms, limit_until_ms,
                 limit_at_ms, weekly_used_percent, weekly_resets_ms, weekly_seen_ms)
             VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (id) DO UPDATE SET used_percent = ?1, resets_ms = ?2, seen_ms = ?3,
                 limit_until_ms = ?4, limit_at_ms = ?5, weekly_used_percent = ?6,
                 weekly_resets_ms = ?7, weekly_seen_ms = ?8",
            params![
                five.map(|window| window.used_percent),
                five.map(|window| window.resets.unix_millis()),
                five.map(|window| window.seen.unix_millis()),
                quota.limit.map(|limit| limit.until.unix_millis()),
                quota.limit.map(|limit| limit.at.unix_millis()),
                weekly.map(|window| window.used_percent),
                weekly.map(|window| window.resets.unix_millis()),
                weekly.map(|window| window.seen.unix_millis()),
            ],
        )?;
        Ok(())
    }
}

impl Store {
    /// The Codex plan's windows, plan and reset credits as last read; nothing recorded is
    /// nothing known.
    pub fn codex_quota(&self) -> rusqlite::Result<CodexQuota> {
        type Reading = (Option<f64>, Option<i64>, Option<i64>);
        let row = self
            .db
            .query_row(
                "SELECT used_percent, resets_ms, seen_ms, weekly_used_percent, weekly_resets_ms,
                     weekly_seen_ms, plan, reset_credits, asked_ms
                 FROM codex_quota WHERE id = 1",
                [],
                |row| {
                    let five: Reading = (row.get(0)?, row.get(1)?, row.get(2)?);
                    let weekly: Reading = (row.get(3)?, row.get(4)?, row.get(5)?);
                    let credits: i64 = row.get(7)?;
                    let asked: Option<i64> = row.get(8)?;
                    Ok((
                        five,
                        weekly,
                        row.get::<_, Option<String>>(6)?,
                        credits,
                        asked,
                    ))
                },
            )
            .optional()?;
        let Some((five, weekly, plan, credits, asked)) = row else {
            return Ok(CodexQuota::default());
        };
        let stamp = Timestamp::from_unix_millis;
        let window = |kind, (used, resets, seen): Reading| match (used, resets, seen) {
            (Some(used_percent), Some(resets), Some(seen)) => Some(UsageWindow {
                kind,
                used_percent,
                resets: stamp(resets),
                seen: stamp(seen),
            }),
            _ => None,
        };
        let (five_hour, weekly) = (
            window(WindowKind::FiveHour, five),
            window(WindowKind::Weekly, weekly),
        );
        Ok(CodexQuota {
            // A restart within 5 minutes of an ask, read or not, does not ask again.
            asked: asked.map(stamp),
            five_hour,
            weekly,
            plan,
            reset_credits: u32::try_from(credits).unwrap_or(0),
            ..CodexQuota::default()
        })
    }

    /// Records the Codex plan's windows, plan, reset credits and when it was last asked. Whether
    /// the last ask could be read is not kept: a daemon that starts within 5 minutes of the ask
    /// does not press a Codex that was down.
    pub fn set_codex_quota(&self, quota: &CodexQuota) -> rusqlite::Result<()> {
        let (five, weekly) = (quota.five_hour, quota.weekly);
        self.db.execute(
            "INSERT INTO codex_quota (id, used_percent, resets_ms, seen_ms, weekly_used_percent,
                 weekly_resets_ms, weekly_seen_ms, plan, reset_credits, asked_ms)
             VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT (id) DO UPDATE SET used_percent = ?1, resets_ms = ?2, seen_ms = ?3,
                 weekly_used_percent = ?4, weekly_resets_ms = ?5, weekly_seen_ms = ?6,
                 plan = ?7, reset_credits = ?8, asked_ms = ?9",
            params![
                five.map(|window| window.used_percent),
                five.map(|window| window.resets.unix_millis()),
                five.map(|window| window.seen.unix_millis()),
                weekly.map(|window| window.used_percent),
                weekly.map(|window| window.resets.unix_millis()),
                weekly.map(|window| window.seen.unix_millis()),
                quota.plan,
                i64::from(quota.reset_credits),
                quota.asked.map(Timestamp::unix_millis),
            ],
        )?;
        Ok(())
    }

    /// Runs `write` in one transaction: all of what it writes lands, or none of it does. It takes
    /// the write lock first: the daemon's other connections write this file too, and a
    /// transaction that looked before it wrote would fail outright, not wait, on any write that
    /// landed after its look.
    pub fn atomically<T>(
        &self,
        write: impl FnOnce(&Store) -> rusqlite::Result<T>,
    ) -> rusqlite::Result<T> {
        let transaction = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        let done = write(self)?;
        transaction.commit()?;
        Ok(done)
    }

    /// Appends `row` to the usage history unless it is the reading its harness, group and
    /// window last had: the latest row of that key stands for it. Whether it appended.
    pub fn append_history(&self, row: &HistoryRow) -> rusqlite::Result<bool> {
        let last = self
            .db
            .query_row(
                "SELECT used_percent, resets_ms, seen_ms FROM usage_history
                 WHERE harness = ?1 AND quota_group IS ?2 AND window = ?3
                 ORDER BY id DESC LIMIT 1",
                params![row.harness, row.group, history::window_key(row.window)],
                |last| {
                    Ok(HistoryRow {
                        used_percent: last.get::<_, Option<f64>>(0)?.unwrap_or(f64::NAN),
                        resets: last.get::<_, Option<i64>>(1)?.unwrap_or(i64::MIN),
                        seen: last.get(2)?,
                        ..row.clone()
                    })
                },
            )
            .optional()?;
        if !row.adds_to(last.as_ref()) {
            return Ok(false);
        }
        self.db.execute(
            "INSERT INTO usage_history (harness, quota_group, window, used_percent, resets_ms, seen_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                row.harness,
                row.group,
                history::window_key(row.window),
                row.used_percent,
                row.resets,
                row.seen
            ],
        )?;
        Ok(true)
    }

    /// The usage history from `since` (in milliseconds since the epoch) on, oldest first.
    pub fn usage_history(&self, since: Option<i64>) -> rusqlite::Result<Vec<HistoryRow>> {
        let mut rows = self.db.prepare(
            "SELECT harness, quota_group, window, used_percent, resets_ms, seen_ms
             FROM usage_history WHERE seen_ms >= ?1 ORDER BY seen_ms, id",
        )?;
        let rows = rows.query_map(params![since.unwrap_or(i64::MIN)], |row| {
            let window: String = row.get(2)?;
            Ok((
                window,
                HistoryRow {
                    harness: row.get(0)?,
                    group: row.get(1)?,
                    window: WindowKind::FiveHour,
                    used_percent: row.get::<_, Option<f64>>(3)?.unwrap_or(f64::NAN),
                    resets: row.get::<_, Option<i64>>(4)?.unwrap_or(0),
                    seen: row.get(5)?,
                },
            ))
        })?;
        // A row of a window this factory doesn't know (a newer one wrote it) is left out.
        Ok(rows
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .filter_map(|(window, row)| {
                history::window_of(&window).map(|window| HistoryRow { window, ..row })
            })
            .collect())
    }

    /// When the last prune pass began (in milliseconds since the epoch); none before the first.
    pub fn last_prune(&self) -> rusqlite::Result<Option<i64>> {
        self.db
            .query_row("SELECT began_ms FROM prune_pass WHERE id = 1", [], |row| {
                row.get(0)
            })
            .optional()
    }

    /// Records that a prune pass began at `began_ms`.
    pub fn pruned(&self, began_ms: i64) -> rusqlite::Result<()> {
        self.db.execute(
            "INSERT INTO prune_pass (id, began_ms) VALUES (1, ?1)
             ON CONFLICT (id) DO UPDATE SET began_ms = ?1",
            params![began_ms],
        )?;
        Ok(())
    }

    /// Drops the usage history seen before `before` (in milliseconds since the epoch); how many
    /// rows went.
    pub fn prune_history(&self, before: i64) -> rusqlite::Result<usize> {
        self.db.execute(
            "DELETE FROM usage_history WHERE seen_ms < ?1",
            params![before],
        )
    }
    /// Records a repo's CI as GitHub just answered it: its runners and open factory pull
    /// requests replace the last ones, and every job read keeps the times it had.
    pub fn record_ci(&mut self, ci: &RepoCi, read: &[Job]) -> rusqlite::Result<()> {
        let seen = ci.seen.unwrap_or_default();
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM ci_runner WHERE repo = ?1", params![ci.repo])?;
        for runner in &ci.runners {
            let (status, busy) = runner.state.github();
            tx.execute(
                "INSERT INTO ci_runner (repo, id, name, status, busy, seen_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![ci.repo, sql(runner.id), runner.name, status, busy, seen],
            )?;
        }
        for job in read {
            tx.execute(
                "INSERT INTO ci_job (repo, id, run_id, name, status, conclusion, runner,
                     queued_ms, started_ms, finished_ms, labels)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                 ON CONFLICT (repo, id) DO UPDATE SET run_id = ?3, name = ?4, status = ?5,
                     conclusion = ?6, runner = COALESCE(?7, runner),
                     queued_ms = COALESCE(?8, queued_ms), started_ms = COALESCE(?9, started_ms),
                     finished_ms = COALESCE(?10, finished_ms), labels = ?11",
                params![
                    ci.repo,
                    sql(job.id),
                    sql(job.run_id),
                    job.name,
                    job.status,
                    job.conclusion,
                    job.runner,
                    job.queued,
                    job.started,
                    job.finished,
                    serde_json::to_string(&job.labels).ok(),
                ],
            )?;
        }
        tx.execute("DELETE FROM ci_pull WHERE repo = ?1", params![ci.repo])?;
        for pull in &ci.pulls {
            tx.execute(
                "INSERT INTO ci_pull (repo, number, branch, url, state, seen_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    ci.repo,
                    sql(pull.number),
                    pull.branch,
                    pull.url,
                    pull.state.word(),
                    seen
                ],
            )?;
        }
        tx.execute("DELETE FROM ci_main WHERE repo = ?1", params![ci.repo])?;
        if let Some(main) = &ci.main {
            tx.execute(
                "INSERT INTO ci_main (repo, sha, state, seen_ms, unfinished)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![ci.repo, main.sha, main.state.word(), seen, main.unfinished],
            )?;
        }
        tx.execute(
            "INSERT INTO ci_seen (repo, seen_ms) VALUES (?1, ?2)
             ON CONFLICT (repo) DO UPDATE SET seen_ms = ?2",
            params![ci.repo, seen],
        )?;
        tx.commit()
    }

    /// A repo's CI as last recorded: its runners, its jobs not yet completed, its open factory
    /// pull requests, its main's latest head and its latest completed jobs; nothing, and never seen, before the first
    /// answer.
    pub fn ci(&self, repo: &str) -> rusqlite::Result<RepoCi> {
        let seen = self
            .db
            .query_row(
                "SELECT seen_ms FROM ci_seen WHERE repo = ?1",
                params![repo],
                |row| row.get(0),
            )
            .optional()?;
        let mut runners = self
            .db
            .prepare("SELECT id, name, status, busy FROM ci_runner WHERE repo = ?1 ORDER BY id")?;
        let runners = runners
            .query_map(params![repo], |row| {
                let status: String = row.get(2)?;
                Ok(Runner {
                    id: unsql(row.get(0)?),
                    name: row.get(1)?,
                    state: RunnerState::of(&status, row.get(3)?),
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        let jobs = self.ci_jobs(repo, "status != 'completed' ORDER BY id", u32::MAX)?;
        let finished = self.ci_jobs(
            repo,
            "status = 'completed' ORDER BY finished_ms DESC, id DESC",
            FINISHED_KEPT,
        )?;
        let mut pulls = self.db.prepare(
            "SELECT number, branch, url, state FROM ci_pull WHERE repo = ?1 ORDER BY number",
        )?;
        let pulls = pulls
            .query_map(params![repo], |row| {
                let state: String = row.get(3)?;
                Ok(Pull {
                    number: unsql(row.get(0)?),
                    branch: row.get(1)?,
                    url: row.get(2)?,
                    state: PullState::parse(&state),
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        let main = self
            .db
            .query_row(
                "SELECT sha, state, unfinished FROM ci_main WHERE repo = ?1",
                params![repo],
                |row| {
                    let state: String = row.get(1)?;
                    Ok(Main {
                        sha: row.get(0)?,
                        state: PullState::parse(&state),
                        unfinished: row.get(2)?,
                    })
                },
            )
            .optional()?;
        Ok(RepoCi {
            repo: repo.to_owned(),
            seen,
            error: None,
            runners,
            jobs,
            pulls,
            finished,
            main,
        })
    }

    /// At most `limit` of `repo`'s jobs, those `filter` (a SQL condition and order) picks.
    fn ci_jobs(&self, repo: &str, filter: &str, limit: u32) -> rusqlite::Result<Vec<Job>> {
        let mut jobs = self.db.prepare(&format!(
            "SELECT id, run_id, name, status, conclusion, runner, queued_ms, started_ms,
                 finished_ms, labels
             FROM ci_job WHERE repo = ?1 AND {filter} LIMIT ?2"
        ))?;
        jobs.query_map(params![repo, limit], |row| {
            Ok(Job {
                id: unsql(row.get(0)?),
                run_id: unsql(row.get(1)?),
                name: row.get(2)?,
                status: row.get(3)?,
                conclusion: row.get(4)?,
                runner: row.get(5)?,
                queued: row.get(6)?,
                started: row.get(7)?,
                finished: row.get(8)?,
                labels: row
                    .get::<_, Option<String>>(9)?
                    .and_then(|labels| serde_json::from_str(&labels).ok())
                    .unwrap_or_default(),
            })
        })?
        .collect()
    }
}

/// How many of a repo's latest completed jobs `factory status --json` shows.
const FINISHED_KEPT: u32 = 10;

/// A GitHub id as SQLite keeps it.
fn sql(id: u64) -> i64 {
    i64::try_from(id).unwrap_or(i64::MAX)
}

/// A GitHub id SQLite kept.
fn unsql(id: i64) -> u64 {
    u64::try_from(id).unwrap_or_default()
}

/// The columns a later schema adds, on a `table` an older schema made without them.
fn add_columns(db: &Connection, table: &str, columns: &[(&str, &str)]) -> rusqlite::Result<()> {
    for (name, kind) in columns {
        add_column(db, table, name, kind)?;
    }
    Ok(())
}

/// Moves the pending runs an earlier build kept in `lead.pending_run` (at this same schema) to
/// `lead_pending`, where a respawn of the name leaves them be; that column is then left empty.
fn move_pending_runs(db: &Connection) -> rusqlite::Result<()> {
    if has_column(db, "lead", "pending_run")? {
        db.execute_batch(
            "INSERT OR IGNORE INTO lead_pending (name, repo, run, checkout)
                 SELECT name, repo, pending_run, checkout FROM lead
                 WHERE ended = 1 AND pending_run IS NOT NULL AND checkout IS NOT NULL;
             UPDATE lead SET pending_run = NULL WHERE pending_run IS NOT NULL;",
        )?;
    }
    Ok(())
}

/// Drops the usage history an earlier build kept of agy's groups other than Gemini, such as
/// `Claude and GPT models`: agy runs Gemini only (ADR 0007), and those rows are no longer kept.
fn drop_other_vendors_agy_history(db: &Connection) -> rusqlite::Result<()> {
    let groups = db
        .prepare(
            "SELECT DISTINCT quota_group FROM usage_history
             WHERE harness = 'agy' AND quota_group IS NOT NULL",
        )?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for group in groups.iter().filter(|group| !agy::gemini(group)) {
        db.execute(
            "DELETE FROM usage_history WHERE harness = 'agy' AND quota_group = ?1",
            [group],
        )?;
    }
    Ok(())
}

/// Whether `table` has the column `column`.
fn has_column(db: &Connection, table: &str, column: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT COUNT(*) > 0 FROM pragma_table_info(?1) WHERE name = ?2",
        [table, column],
        |row| row.get(0),
    )
}

/// Column `column` of `table`, declared `decl` (its type and any default), on a table an earlier
/// build made without it; whether it was added.
fn add_column(db: &Connection, table: &str, column: &str, decl: &str) -> rusqlite::Result<bool> {
    if has_column(db, table, column)? {
        return Ok(false);
    }
    db.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl};"))?;
    Ok(true)
}

/// The columns an earlier build made its tables without, at this same schema:
/// - `codex_quota.asked_ms`: the last ask is taken to be the last window it saw, so a restart soon
///   after it asks nothing.
/// - `ci_main.unfinished`: 0 until the next read of main says otherwise.
/// - `ci_job.labels`: a job kept without them asks for no label until the next read of it (#166).
/// - `lead.checkout`, which a lead spawned before then lacks and is never closed for, and
///   `lead.closing`, which nothing was being closed before.
/// - `lead.scope` and `lead.peak_mb`: a lead spawned before then ran in no scope, and ends with
///   no peak (#224).
/// - `monitor.chief` and `monitor.chief_session`: no chief of staff watched until a
///   `monitor start` names one.
/// - `review_queue.told`: a review queued before then was never told its place's id, so it
///   asks for the place by its process and the review it names (#209).
fn add_late_columns(db: &Connection) -> rusqlite::Result<()> {
    if add_column(db, "codex_quota", "asked_ms", "INTEGER")? {
        db.execute_batch(
            "UPDATE codex_quota
                 SET asked_ms = NULLIF(MAX(COALESCE(seen_ms, 0), COALESCE(weekly_seen_ms, 0)), 0);",
        )?;
    }
    for (table, column, decl) in [
        ("ci_main", "unfinished", "INTEGER NOT NULL DEFAULT 0"),
        ("ci_job", "labels", "TEXT"),
        ("lead", "checkout", "TEXT"),
        ("lead", "closing", "TEXT"),
        ("lead", "scope", "TEXT"),
        ("lead", "peak_mb", "INTEGER"),
        ("monitor", "chief", "TEXT"),
        ("monitor", "chief_session", "TEXT"),
        ("review_queue", "told", "INTEGER NOT NULL DEFAULT 0"),
    ] {
        add_column(db, table, column, decl)?;
    }
    Ok(())
}

/// A spawned lead whose end is not in the ledger yet, as the database keeps it.
pub struct LeadRow {
    pub name: String,
    pub repo: String,
    pub report: String,
    /// The JSON of what its spawn made; none for one kept without it.
    pub checkout: Option<String>,
    /// The parts of it a daemon was about to have removed, as a `lead-end` lists parts; none
    /// before any.
    pub closing: Option<String>,
    /// The systemd scope it runs in; none for one that runs in none.
    pub scope: Option<String>,
    /// The most memory its scope was seen to hold, in MB; none before any was.
    pub peak_mb: Option<u64>,
}

/// An ended lead whose branch is not settled yet, as the database keeps it.
pub struct PendingRow {
    pub name: String,
    pub repo: String,
    /// The JSON of what its spawn made.
    pub checkout: String,
    /// Which run of its slug the end was, by the count of `lead-start` events in the ledger.
    pub run: usize,
}

/// A wait that outlives its CLI, as the database keeps it.
#[derive(Clone, Debug)]
pub struct NotifyRow {
    pub id: i64,
    pub on: NotifyOn,
    pub waiter: Option<String>,
    pub session: SessionParam,
    /// When it gives up, in milliseconds since the epoch.
    pub deadline_ms: i64,
    /// How long it was given, for the line that says it ran out.
    pub limit_secs: u64,
}

impl Store {
    /// Keeps a wait that outlives its CLI; its `id` is the database's, never reused.
    pub fn add_notify(&self, row: &NotifyRow) -> rusqlite::Result<i64> {
        let (kind, target, cwd, poll) = match &row.on {
            NotifyOn::Ci { pr, cwd, poll_secs } => ("ci", pr, Some(cwd), Some(*poll_secs)),
            NotifyOn::Lead { lead } => ("lead", lead, None, None),
        };
        self.db.execute(
            "INSERT INTO notify_wait (kind, target, cwd, poll_secs, waiter, socket, token, pid,
                                      start, deadline_ms, limit_secs)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                kind,
                target,
                cwd,
                poll.map(sql_int),
                row.waiter,
                row.session.socket,
                row.session.token,
                row.session.pid,
                row.session.start,
                row.deadline_ms,
                sql_int(row.limit_secs),
            ],
        )?;
        Ok(self.db.last_insert_rowid())
    }

    /// Every wait that outlives its CLI, oldest first.
    pub fn notifies(&self) -> rusqlite::Result<Vec<NotifyRow>> {
        let mut rows = self.db.prepare(
            "SELECT id, kind, target, cwd, poll_secs, waiter, socket, token, pid, start,
                    deadline_ms, limit_secs
             FROM notify_wait ORDER BY id",
        )?;
        rows.query_map([], |row| {
            let kind: String = row.get(1)?;
            let target: String = row.get(2)?;
            let on = if kind == "ci" {
                NotifyOn::Ci {
                    pr: target,
                    cwd: row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    poll_secs: row.get::<_, Option<i64>>(4)?.map_or(0, unsigned),
                }
            } else {
                NotifyOn::Lead { lead: target }
            };
            Ok(NotifyRow {
                id: row.get(0)?,
                on,
                waiter: row.get(5)?,
                session: SessionParam {
                    socket: row.get(6)?,
                    token: row.get(7)?,
                    pid: row.get(8)?,
                    start: row.get(9)?,
                },
                deadline_ms: row.get(10)?,
                limit_secs: unsigned(row.get(11)?),
            })
        })?
        .collect()
    }

    /// Forgets a wait that outlives its CLI: it ended, or its session went away.
    pub fn remove_notify(&self, id: i64) -> rusqlite::Result<()> {
        self.db
            .execute("DELETE FROM notify_wait WHERE id = ?1", params![id])?;
        Ok(())
    }
}

impl Store {
    /// Whether the context steward was left running.
    pub fn monitor_running(&self) -> rusqlite::Result<bool> {
        let running: Option<bool> = self
            .db
            .query_row("SELECT running FROM monitor WHERE id = 1", [], |row| {
                row.get(0)
            })
            .optional()?;
        Ok(running.unwrap_or(false))
    }

    /// Turns the steward on, registering `chief` as the chief of staff in the same write; none
    /// keeps the one registered.
    pub fn start_monitor(&self, chief: Option<&MonitorChief>) -> rusqlite::Result<()> {
        match chief {
            Some(chief) => self.db.execute(
                "INSERT INTO monitor (id, running, chief, chief_session) VALUES (1, 1, ?1, ?2)
                 ON CONFLICT (id) DO UPDATE SET running = 1, chief = ?1, chief_session = ?2",
                params![chief.pane, chief.session],
            )?,
            None => self.db.execute(
                "INSERT INTO monitor (id, running) VALUES (1, 1)
                 ON CONFLICT (id) DO UPDATE SET running = 1",
                [],
            )?,
        };
        Ok(())
    }

    /// Turns the steward off and forgets the chief of staff, in one write.
    pub fn stop_monitor(&self) -> rusqlite::Result<()> {
        self.db.execute(
            "INSERT INTO monitor (id, running) VALUES (1, 0)
             ON CONFLICT (id) DO UPDATE SET running = 0, chief = NULL, chief_session = NULL",
            [],
        )?;
        Ok(())
    }

    /// The chief of staff the context steward watches, if it watches one. A pane registered
    /// without a session, which an earlier build kept, is none: whoever is in it now may not be
    /// the session that registered.
    pub fn monitor_chief(&self) -> rusqlite::Result<Option<MonitorChief>> {
        let chief: Option<(Option<String>, Option<String>)> = self
            .db
            .query_row(
                "SELECT chief, chief_session FROM monitor WHERE id = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        Ok(chief.and_then(|(pane, session)| {
            Some(MonitorChief {
                pane: pane?,
                session: session?,
            })
        }))
    }

    /// Registers `chief` as the chief of staff the running steward watches.
    pub fn set_monitor_chief(&self, chief: &MonitorChief) -> rusqlite::Result<()> {
        self.db.execute(
            "INSERT INTO monitor (id, running, chief, chief_session) VALUES (1, 0, ?1, ?2)
             ON CONFLICT (id) DO UPDATE SET chief = ?1, chief_session = ?2",
            params![chief.pane, chief.session],
        )?;
        Ok(())
    }

    /// The context table's row for the session logged at `log`, if it has one.
    pub fn context(&self, log: &str) -> rusqlite::Result<Option<Context>> {
        self.db
            .query_row(
                "SELECT lead, agent, tokens, asked, told FROM context WHERE log = ?1",
                params![log],
                |row| {
                    Ok(Context {
                        log: log.to_owned(),
                        lead: row.get(0)?,
                        agent: row.get(1)?,
                        tokens: row
                            .get::<_, Option<i64>>(2)?
                            .and_then(|tokens| u64::try_from(tokens).ok()),
                        asked: row.get(3)?,
                        told: row.get(4)?,
                    })
                },
            )
            .optional()
    }

    pub fn set_context(&self, context: &Context) -> rusqlite::Result<()> {
        self.db.execute(
            "INSERT INTO context (log, lead, agent, tokens, asked, told)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (log) DO UPDATE
             SET lead = ?2, agent = ?3, tokens = ?4, asked = ?5, told = ?6",
            params![
                context.log,
                context.lead,
                context.agent,
                context.tokens.and_then(|tokens| i64::try_from(tokens).ok()),
                context.asked,
                context.told
            ],
        )?;
        Ok(())
    }
}

/// The chief of staff the context steward watches: its herdr pane, and the session in it that
/// registered. Another session in the pane later is not the chief of staff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MonitorChief {
    pub pane: String,
    pub session: String,
}

/// One session in the context table: a lead's own (no agent) or one of its subagents'.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Context {
    /// The session's log, which names it.
    pub log: String,
    pub lead: String,
    /// The subagent's `agent-<id>`; none for the lead's own session.
    pub agent: Option<String>,
    pub tokens: Option<u64>,
    /// Whether the lead has been asked to stop and not compacted since.
    pub asked: bool,
    /// Whether the subagent's lead has been told it passed the threshold.
    pub told: bool,
}

/// A blocking `factory wait` the daemon holds, as the database keeps it, so a CLI that lost
/// its daemon to a restart picks it up again from the next one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaitRow {
    pub id: i64,
    pub on: WaitOn,
    pub waiter: Option<String>,
    /// When it gives up, in milliseconds since the epoch.
    pub deadline_ms: i64,
    /// How long it was given, for the line that says it ran out.
    pub limit_secs: u64,
    /// For a review: when the run it waits for began, so an older run's end does not answer it.
    pub since: Option<Timestamp>,
    /// For a lead: its pane and report, so a lead gone while no daemon ran still answers.
    pub lead_pane: Option<String>,
    pub lead_report: Option<String>,
}

impl Store {
    /// Keeps a blocking wait; the id it returns is the database's, never reused.
    pub fn add_wait(&self, row: &WaitRow) -> rusqlite::Result<i64> {
        let (kind, target) = row.on.parts();
        self.db.execute(
            "INSERT INTO wait (kind, target, waiter, deadline_ms, limit_secs, since_ms,
                               lead_pane, lead_report)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                kind,
                target,
                row.waiter,
                row.deadline_ms,
                sql_int(row.limit_secs),
                row.since.map(Timestamp::unix_millis),
                row.lead_pane,
                row.lead_report,
            ],
        )?;
        Ok(self.db.last_insert_rowid())
    }

    /// Every blocking wait kept, oldest first; a row this daemon cannot read is left out.
    pub fn waits(&self) -> rusqlite::Result<Vec<WaitRow>> {
        let mut rows = self.db.prepare(
            "SELECT id, kind, target, waiter, deadline_ms, limit_secs, since_ms,
                    lead_pane, lead_report
             FROM wait ORDER BY id",
        )?;
        let read = rows.query_map([], |row| {
            let kind: String = row.get(1)?;
            let target: String = row.get(2)?;
            Ok(
                WaitOn::from_parts(&kind, &target).map(|on| -> rusqlite::Result<WaitRow> {
                    Ok(WaitRow {
                        id: row.get(0)?,
                        on,
                        waiter: row.get(3)?,
                        deadline_ms: row.get(4)?,
                        limit_secs: unsigned(row.get(5)?),
                        since: row
                            .get::<_, Option<i64>>(6)?
                            .map(Timestamp::from_unix_millis),
                        lead_pane: row.get(7)?,
                        lead_report: row.get(8)?,
                    })
                }),
            )
        })?;
        let mut waits = Vec::new();
        for row in read {
            if let Some(row) = row? {
                waits.push(row?);
            }
        }
        Ok(waits)
    }

    /// Points a kept wait at `on` instead.
    pub fn retarget_wait(&self, id: i64, on: &WaitOn) -> rusqlite::Result<()> {
        let (kind, target) = on.parts();
        self.db.execute(
            "UPDATE wait SET kind = ?2, target = ?3 WHERE id = ?1",
            params![id, kind, target],
        )?;
        Ok(())
    }

    /// Forgets a kept wait: it was answered, its CLI went away, or no CLI came back for it.
    pub fn remove_wait(&self, id: i64) -> rusqlite::Result<()> {
        self.db
            .execute("DELETE FROM wait WHERE id = ?1", params![id])?;
        Ok(())
    }
}

fn sql_int(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

fn unsigned(n: i64) -> u64 {
    u64::try_from(n).unwrap_or(0)
}

fn quota_of(state: &str, until: Option<i64>) -> Quota {
    match (state, until) {
        ("cooling", Some(until)) => Quota::CoolingDown {
            until: Timestamp::from_unix_millis(until),
        },
        ("available", _) => Quota::Available,
        _ => Quota::Unknown,
    }
}

// Several connections of one daemon write this file at once, each from its own thread, so these
// drive the store itself where a race no command can time is the behaviour.
#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::Duration;

    use super::*;

    fn row(harness: &str) -> HistoryRow {
        HistoryRow {
            harness: harness.to_owned(),
            group: None,
            window: WindowKind::FiveHour,
            used_percent: 30.0,
            resets: 4_000_000_000_000,
            seen: 1_000,
        }
    }

    #[test]
    fn a_write_that_looks_first_lands_beside_another_connections_write() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("factory.db");
        let (ours, theirs) = (Store::open(&db).unwrap(), Store::open(&db).unwrap());

        let mut other = None;
        let written = ours.atomically(|store| {
            // The history write looks at the key's last row before it appends.
            store.usage_history(None)?;
            // Meanwhile another connection writes, as the daemon's prune pass does at its start.
            other = Some(thread::spawn(move || theirs.pruned(1)));
            thread::sleep(Duration::from_millis(300));
            store.append_history(&row("agy"))
        });

        assert_eq!(written, Ok(true), "the reading's row is written");
        let other = other.unwrap().join().unwrap();
        assert_eq!(other, Ok(()), "the other write waits its turn, and lands");
        let rows = ours.usage_history(None).unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(ours.last_prune().unwrap(), Some(1));
    }
}
