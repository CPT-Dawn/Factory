//! The jobs of `devlab job` (ADR 0009) as the lab store keeps them: what each running one booked
//! and the most it was seen to hold, which waiters are jobs, and which of the others claim memory.
//! Written by the daemon alone, in the lab's short transactions.

use std::collections::{BTreeMap, BTreeSet};

use factory_adapters::systemd::Scope;
use factory_core::lab::memory::held_mb;
use rusqlite::{Connection, OptionalExtension, Row, params};

use super::host;
use super::wire::{JobParams, Process};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS jobs (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  repo TEXT NOT NULL,
  name TEXT NOT NULL,
  worktree TEXT NOT NULL,
  owner_pid INTEGER NOT NULL,
  owner_start TEXT NOT NULL,
  owner_label TEXT NOT NULL,
  client_pid INTEGER NOT NULL,
  client_start TEXT NOT NULL,
  need_mb INTEGER NOT NULL,
  created INTEGER NOT NULL,
  held_mb INTEGER,
  outcome TEXT
);
CREATE TABLE IF NOT EXISTS waiter_jobs (
  waiter INTEGER PRIMARY KEY,
  repo TEXT NOT NULL,
  name TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS memory_waiters (
  waiter INTEGER PRIMARY KEY
);
";

/// A running job: booked from its grant until its last process is gone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobRow {
    pub id: i64,
    pub repo: String,
    pub name: String,
    pub worktree: String,
    pub owner: Process,
    pub owner_label: String,
    /// The devlab call that runs its command.
    pub client: Process,
    pub need_mb: i64,
    /// Seconds since the epoch.
    pub created: i64,
    /// The most it was seen to hold; none before it was first read.
    pub held_mb: Option<i64>,
    /// How its command ended, once its devlab said so.
    pub outcome: Option<String>,
}

impl JobRow {
    /// Its owner, as the leases and the queue name it ([`super::wire::Owner::key`]), and worktree.
    pub fn caller(&self) -> (String, String) {
        let owner = format!("{}:{}", self.owner.pid, self.owner.start);
        (owner, self.worktree.clone())
    }

    /// The scope its command runs in. The client's pid keeps the name from one an earlier store
    /// gave, whose ids began at 1 too.
    pub fn scope(&self) -> Scope {
        Scope(format!("devlab-job-{}-{}.scope", self.id, self.client.pid))
    }

    /// What its processes hold now and can't give back, in MB; none when none runs.
    pub fn holds_mb(&self) -> Option<i64> {
        held_mb(&self.scope().memory_stat()?)
    }

    /// Whether nothing is left that its command runs for: its devlab said it ended, or that or the
    /// agent's session is gone.
    pub fn over(&self) -> bool {
        self.outcome.is_some()
            || host::gone(self.client.pid, &self.client.start)
            || host::gone(self.owner.pid, &self.owner.start)
    }
}

fn job_row(row: &Row<'_>) -> rusqlite::Result<JobRow> {
    Ok(JobRow {
        id: row.get("id")?,
        repo: row.get("repo")?,
        name: row.get("name")?,
        worktree: row.get("worktree")?,
        owner: Process {
            pid: row.get("owner_pid")?,
            start: row.get("owner_start")?,
        },
        owner_label: row.get("owner_label")?,
        client: Process {
            pid: row.get("client_pid")?,
            start: row.get("client_start")?,
        },
        need_mb: row.get("need_mb")?,
        created: row.get("created")?,
        held_mb: row.get("held_mb")?,
        outcome: row.get("outcome")?,
    })
}

/// The running jobs, by id.
pub fn all(c: &Connection) -> rusqlite::Result<Vec<JobRow>> {
    let mut q = c.prepare_cached("SELECT * FROM jobs ORDER BY id")?;
    q.query_map([], job_row)?.collect()
}

pub fn job(c: &Connection, id: i64) -> rusqlite::Result<Option<JobRow>> {
    c.query_row("SELECT * FROM jobs WHERE id = ?1", [id], job_row)
        .optional()
}

/// The job that devlab call `client` was granted.
pub fn of_client(c: &Connection, client: &Process) -> rusqlite::Result<Option<JobRow>> {
    c.query_row(
        "SELECT * FROM jobs WHERE client_pid = ?1 AND client_start = ?2",
        params![client.pid, client.start],
        job_row,
    )
    .optional()
}

/// Books `need_mb` for the job `p` asks to run.
pub fn insert(c: &Connection, p: &JobParams, need_mb: i64, now: i64) -> rusqlite::Result<JobRow> {
    c.execute(
        "INSERT INTO jobs (repo, name, worktree, owner_pid, owner_start, owner_label, client_pid,
           client_start, need_mb, created)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            p.repo,
            p.name,
            p.worktree,
            p.owner.pid,
            p.owner.start,
            p.owner.label,
            p.client.pid,
            p.client.start,
            need_mb,
            now
        ],
    )?;
    c.query_row(
        "SELECT * FROM jobs WHERE id = last_insert_rowid()",
        [],
        job_row,
    )
}

/// Job `id` was seen to hold `held_mb`, more than ever before.
pub fn held(c: &Connection, id: i64, held_mb: i64) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE jobs SET held_mb = ?2 WHERE id = ?1",
        params![id, held_mb],
    )?;
    Ok(())
}

pub fn ended(c: &Connection, id: i64, outcome: &str) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE jobs SET outcome = ?2 WHERE id = ?1",
        params![id, outcome],
    )?;
    Ok(())
}

/// Ends the booking of job `id`: the job as it was, none when another call ended it first.
pub fn take(c: &Connection, id: i64) -> rusqlite::Result<Option<JobRow>> {
    let row = job(c, id)?;
    c.execute("DELETE FROM jobs WHERE id = ?1", [id])?;
    Ok(row)
}

/// Waiter `waiter` is the job `name` of `repo`.
pub fn queue(c: &Connection, waiter: i64, repo: &str, name: &str) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO waiter_jobs (waiter, repo, name) VALUES (?1, ?2, ?3)",
        params![waiter, repo, name],
    )?;
    Ok(())
}

/// The waiters that are jobs: each one's repo and name.
pub fn queued(c: &Connection) -> rusqlite::Result<BTreeMap<i64, (String, String)>> {
    let mut q = c.prepare_cached("SELECT waiter, repo, name FROM waiter_jobs")?;
    q.query_map([], |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?))))?
        .collect()
}

/// Records whether waiter `waiter`, no job, claims memory: a stack to start or an emulator to boot.
pub fn claims(c: &Connection, waiter: i64, memory: bool) -> rusqlite::Result<()> {
    c.execute(
        if memory {
            "INSERT OR IGNORE INTO memory_waiters (waiter) VALUES (?1)"
        } else {
            "DELETE FROM memory_waiters WHERE waiter = ?1"
        },
        [waiter],
    )?;
    Ok(())
}

/// The waiters still waiting, no jobs, that claim memory.
pub fn claiming(c: &Connection) -> rusqlite::Result<BTreeSet<i64>> {
    let mut q = c.prepare_cached(
        "SELECT waiter FROM memory_waiters
         WHERE waiter IN (SELECT id FROM waiters WHERE granted IS NULL)",
    )?;
    q.query_map([], |row| row.get(0))?.collect()
}

pub fn forget_waiter(c: &Connection, waiter: i64) -> rusqlite::Result<()> {
    c.execute("DELETE FROM waiter_jobs WHERE waiter = ?1", [waiter])?;
    claims(c, waiter, false)
}
