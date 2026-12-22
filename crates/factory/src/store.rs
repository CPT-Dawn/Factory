//! The daemon's SQLite database, `<state>/factory.db`, in WAL mode: what a daemon restart must
//! not lose: each review backend's quota, the Claude and Codex plans' quotas, each blocking
//! `factory wait` the daemon holds, each review slot granted and not yet given back, each review
//! waiting for one, and the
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
use factory_core::quota::Quota;
use factory_core::status::QueuedReview;
use factory_core::timestamp::Timestamp;
use factory_core::usage::{UsageWindow, WindowKind};
use factory_core::wait::WaitOn;
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};

use crate::lab::wire::Process;
use crate::output::Failure;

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
const VERSION: i64 = 8;

/// The tables schema 8 drops: what the lead layer and its context steward kept, and the waits
/// `--notify` kept, all retired (ADR 0008).
const RETIRED_TABLES: [&str; 7] = [
    "lead",
    "lead_pending",
    "lead_promise",
    "scope_stamp",
    "monitor",
    "context",
    "notify_wait",
];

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
        // Private to its owner, as the rest of the state is; SQLite gives its WAL files the
        // database's mode.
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
             CREATE INDEX IF NOT EXISTS ci_job_finished
                 ON ci_job (repo, status, finished_ms DESC, id DESC);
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
             CREATE TABLE IF NOT EXISTS review_start (
                 repo TEXT NOT NULL,
                 label TEXT NOT NULL,
                 began_ms INTEGER NOT NULL,
                 PRIMARY KEY (repo, label)
             );
             CREATE TABLE IF NOT EXISTS prune_pass (
                 id INTEGER PRIMARY KEY CHECK (id = 1),
                 began_ms INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS doctor_run (
                 id INTEGER PRIMARY KEY CHECK (id = 1),
                 began_ms INTEGER NOT NULL,
                 failed TEXT
             );
             CREATE TABLE IF NOT EXISTS wait (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 kind TEXT NOT NULL,
                 target TEXT NOT NULL,
                 waiter TEXT,
                 deadline_ms INTEGER NOT NULL,
                 limit_secs INTEGER NOT NULL,
                 since_ms INTEGER
             );
             ",
            )
            .map_err(cannot)?;
        add_late_columns(&migration).map_err(cannot)?;
        drop_other_vendors_agy_history(&migration).map_err(cannot)?;
        if version < VERSION {
            add_columns(&migration, "claude_quota", &WEEKLY_COLUMNS).map_err(cannot)?;
            // A cooldown kept before schema 7 says nothing of how it was recorded: a reading
            // with room lifts it, as it did then.
            add_columns(&migration, "quota", &COOLED_COLUMNS).map_err(cannot)?;
            drop_lead_layer(&migration).map_err(cannot)?;
            migration
                .pragma_update(None, "user_version", VERSION)
                .map_err(cannot)?;
        }
        migration.commit().map_err(cannot)?;
        Ok(Store { db })
    }

    /// The database at `path` as it is: nothing is made, moved to a newer schema or written.
    pub fn read_only(path: &Path) -> rusqlite::Result<Store> {
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        Ok(Store { db })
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

    /// Records that the latest run of `label` in `repo` began at `at_ms`, or just after the
    /// last start of `label` in any repo when that is not earlier, so no two starts of a label
    /// are the same moment; returns the start it recorded.
    pub fn review_began(&self, repo: &str, label: &str, at_ms: i64) -> rusqlite::Result<i64> {
        self.db.query_row(
            "INSERT INTO review_start (repo, label, began_ms)
             VALUES (?1, ?2, MAX(?3, COALESCE(
                 (SELECT MAX(began_ms) + 1 FROM review_start WHERE label = ?2), ?3)))
             ON CONFLICT (repo, label) DO UPDATE SET began_ms = excluded.began_ms
             RETURNING began_ms",
            params![repo, label, at_ms],
            |row| row.get(0),
        )
    }

    /// When the latest run of `label` (in `repo`, when one is named) began, in milliseconds
    /// since the epoch; none before the first.
    pub fn review_start(&self, repo: Option<&str>, label: &str) -> rusqlite::Result<Option<i64>> {
        self.db.query_row(
            "SELECT MAX(began_ms) FROM review_start WHERE label = ?1 AND (?2 IS NULL OR repo = ?2)",
            params![label, repo],
            |row| row.get(0),
        )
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

    /// When the daemon's last daily doctor run began (in milliseconds since the epoch), and the
    /// checks that failed in the last one that ended; none before the first.
    pub fn last_doctor(&self) -> rusqlite::Result<Option<(i64, Option<Vec<String>>)>> {
        self.db
            .query_row(
                "SELECT began_ms, failed FROM doctor_run WHERE id = 1",
                [],
                |row| {
                    let failed: Option<String> = row.get(1)?;
                    let names = |f: String| f.split_whitespace().map(str::to_owned).collect();
                    Ok((row.get(0)?, failed.map(names)))
                },
            )
            .optional()
    }

    /// Records that a daily doctor run began at `began_ms`.
    pub fn doctor_began(&self, began_ms: i64) -> rusqlite::Result<()> {
        self.db.execute(
            "INSERT INTO doctor_run (id, began_ms) VALUES (1, ?1)
             ON CONFLICT (id) DO UPDATE SET began_ms = ?1",
            params![began_ms],
        )?;
        Ok(())
    }

    /// Records the checks that failed in the daily doctor run that just ended.
    pub fn doctor_failed(&self, failed: &[String]) -> rusqlite::Result<()> {
        self.db.execute(
            "UPDATE doctor_run SET failed = ?1 WHERE id = 1",
            params![failed.join(" ")],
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

    /// Drops the completed CI jobs that ended before `before` (in milliseconds since the epoch),
    /// but for the latest of each repo that [`Store::ci`] reads; how many went.
    pub fn prune_ci_jobs(&self, before: i64) -> rusqlite::Result<usize> {
        self.db.execute(
            "DELETE FROM ci_job
             WHERE status = 'completed' AND COALESCE(finished_ms, started_ms, queued_ms, 0) < ?1
                 AND id NOT IN (
                     SELECT id FROM ci_job AS kept
                     WHERE kept.repo = ci_job.repo AND kept.status = 'completed'
                     ORDER BY kept.finished_ms DESC, kept.id DESC LIMIT ?2)",
            params![before, FINISHED_KEPT],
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

/// Drops what schema 8 retires (ADR 0008): [`RETIRED_TABLES`], the kept waits on a lead or on
/// room for one, which no daemon answers now, and the wait table's columns those kept.
fn drop_lead_layer(db: &Connection) -> rusqlite::Result<()> {
    for table in RETIRED_TABLES {
        db.execute_batch(&format!("DROP TABLE IF EXISTS {table};"))?;
    }
    db.execute_batch("DELETE FROM wait WHERE kind IN ('lead', 'room');")?;
    for column in ["lead_pane", "lead_report"] {
        if has_column(db, "wait", column)? {
            db.execute_batch(&format!("ALTER TABLE wait DROP COLUMN {column};"))?;
        }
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
        ("review_queue", "told", "INTEGER NOT NULL DEFAULT 0"),
    ] {
        add_column(db, table, column, decl)?;
    }
    Ok(())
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
}

impl Store {
    /// Keeps a blocking wait; the id it returns is the database's, never reused.
    pub fn add_wait(&self, row: &WaitRow) -> rusqlite::Result<i64> {
        let (kind, target) = row.on.parts();
        self.db.execute(
            "INSERT INTO wait (kind, target, waiter, deadline_ms, limit_secs, since_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                kind,
                target,
                row.waiter,
                row.deadline_ms,
                sql_int(row.limit_secs),
                row.since.map(Timestamp::unix_millis),
            ],
        )?;
        Ok(self.db.last_insert_rowid())
    }

    /// Every blocking wait kept, oldest first; a row this daemon cannot read is left out.
    pub fn waits(&self) -> rusqlite::Result<Vec<WaitRow>> {
        let mut rows = self.db.prepare(
            "SELECT id, kind, target, waiter, deadline_ms, limit_secs, since_ms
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
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::{Duration, Instant};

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
    fn a_review_start_noted_in_the_same_millisecond_as_the_last_comes_after_it() {
        // Stands in for two runs of one label that start in the same millisecond, a race the
        // binary can't make (ADR 0004).
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("factory.db")).unwrap();

        let first = store.review_began("repo", "t1-r1", 1_000).unwrap();
        let same = store.review_began("repo", "t1-r1", 1_000).unwrap();
        let earlier = store.review_began("elsewhere", "t1-r1", 900).unwrap();
        let later = store.review_began("repo", "t1-r1", 5_000).unwrap();

        assert_eq!((first, same, earlier, later), (1_000, 1_001, 1_002, 5_000));
        assert_eq!(
            store.review_start(Some("repo"), "t1-r1").unwrap(),
            Some(5_000)
        );
        assert_eq!(store.review_start(None, "t1-r1").unwrap(), Some(5_000));
    }

    #[test]
    fn a_write_that_looks_first_lands_beside_another_connections_write() {
        // Stands in for another writer meeting the store's lock, a race the binary can't time
        // (ADR 0004). SQLite calls the other connection's busy handler when it meets the lock, so
        // the write goes on only once the race has happened.
        static MET_THE_LOCK: AtomicBool = AtomicBool::new(false);
        // Waits about ten seconds at most, so a lock that is never let go fails the other
        // write as busy instead of hanging the test on its join.
        fn met_the_lock(tries: i32) -> bool {
            MET_THE_LOCK.store(true, Ordering::SeqCst);
            thread::sleep(Duration::from_millis(1));
            tries < 10_000
        }
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("factory.db");
        let (ours, mut theirs) = (Store::open(&db).unwrap(), Store::open(&db).unwrap());
        theirs.db.busy_handler(Some(met_the_lock)).unwrap();

        let mut other = None;
        let written = ours.atomically(|store| {
            // The history write looks at the key's last row before it appends.
            store.usage_history(None)?;
            // Meanwhile another connection writes, as the daemon's prune pass does at its start.
            other = Some(thread::spawn(move || theirs.pruned(1)));
            let deadline = Instant::now() + Duration::from_secs(10);
            while !MET_THE_LOCK.load(Ordering::SeqCst) {
                assert!(
                    Instant::now() < deadline,
                    "the other write never met the lock"
                );
                thread::yield_now();
            }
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
