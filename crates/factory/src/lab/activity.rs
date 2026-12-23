//! What each lease does, for the idle reclaim (#57): the device asks of the waiters short of
//! devices, the `devlab exec` calls running on a lease, when each lease last used each of its
//! devices through adb (#180), and the devices waiters took from leases that left them idle. And
//! what each waiter asks of devices, from when it queues and then as its last look found it, for
//! the queue (#58). Written by the daemon alone, in the lab's short transactions.

use std::collections::{BTreeMap, BTreeSet};

use factory_core::lab::devices::Mode;
use factory_core::lab::queue::DeviceNeed;
use rusqlite::{Connection, OptionalExtension, params};

use super::events;
use super::wire::{Process, ReclaimedDevice};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS waiter_devices (
  waiter INTEGER PRIMARY KEY,
  mode TEXT NOT NULL,
  want INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS waiter_asks (
  waiter INTEGER PRIMARY KEY,
  mode TEXT NOT NULL,
  want INTEGER NOT NULL,
  lacks INTEGER NOT NULL,
  cap INTEGER NOT NULL,
  short INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS waiter_named (
  waiter INTEGER NOT NULL,
  serial TEXT NOT NULL,
  PRIMARY KEY (waiter, serial)
);
CREATE TABLE IF NOT EXISTS execs (
  pid INTEGER NOT NULL,
  start TEXT NOT NULL,
  lease INTEGER NOT NULL,
  command TEXT NOT NULL,
  PRIMARY KEY (pid, start)
);
CREATE TABLE IF NOT EXISTS adb_used (
  lease INTEGER NOT NULL,
  serial TEXT NOT NULL,
  at INTEGER NOT NULL,
  PRIMARY KEY (lease, serial)
);
CREATE TABLE IF NOT EXISTS adb_sessions (
  pid INTEGER NOT NULL,
  start TEXT NOT NULL,
  lease INTEGER NOT NULL,
  serial TEXT NOT NULL,
  PRIMARY KEY (pid, start)
);
CREATE TABLE IF NOT EXISTS reclaimed (
  lease INTEGER NOT NULL,
  serial TEXT NOT NULL,
  kind TEXT NOT NULL,
  model TEXT NOT NULL DEFAULT '',
  idle_min INTEGER NOT NULL,
  PRIMARY KEY (lease, serial)
);
";

/// Records what waiter `waiter` is short of, `(mode, want)`, or that it is short of no device;
/// true when it wasn't short of any before.
pub fn set_need(c: &Connection, waiter: i64, need: Option<(&str, u32)>) -> rusqlite::Result<bool> {
    let had: bool = c.query_row(
        "SELECT EXISTS (SELECT 1 FROM waiter_devices WHERE waiter = ?1)",
        [waiter],
        |row| row.get(0),
    )?;
    match need {
        Some((mode, want)) => {
            c.execute(
                "INSERT OR REPLACE INTO waiter_devices (waiter, mode, want) VALUES (?1, ?2, ?3)",
                params![waiter, mode, want],
            )?;
            Ok(!had)
        }
        None => {
            c.execute("DELETE FROM waiter_devices WHERE waiter = ?1", [waiter])?;
            Ok(false)
        }
    }
}

/// What the waiters still waiting are short of, as `(waiter, mode, want)`. The asks of waiters
/// that are gone or were granted are forgotten.
pub fn needs(c: &Connection) -> rusqlite::Result<Vec<(i64, String, u32)>> {
    c.execute(
        "DELETE FROM waiter_devices
         WHERE waiter NOT IN (SELECT id FROM waiters WHERE granted IS NULL)",
        [],
    )?;
    let mut q = c.prepare("SELECT waiter, mode, want FROM waiter_devices ORDER BY waiter")?;
    q.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect()
}

/// Whether a waiter may be short of a device ([`needs`]): only then does a device that idles matter.
pub fn wanted(c: &Connection) -> rusqlite::Result<bool> {
    c.query_row("SELECT EXISTS (SELECT 1 FROM waiter_devices)", [], |row| {
        row.get(0)
    })
}

/// Forgets all that was recorded of waiter `waiter`: a new waiter may get the id of one gone.
pub fn forget_waiter(c: &Connection, waiter: i64) -> rusqlite::Result<()> {
    c.execute("DELETE FROM waiter_devices WHERE waiter = ?1", [waiter])?;
    c.execute("DELETE FROM waiter_asks WHERE waiter = ?1", [waiter])?;
    c.execute("DELETE FROM waiter_named WHERE waiter = ?1", [waiter])?;
    Ok(())
}

/// Keeps the serials that fit the phone waiter `waiter` names, as its look found them; true when
/// they changed, so the waiters behind it should look again.
pub fn set_named(
    c: &Connection,
    waiter: i64,
    serials: &BTreeSet<String>,
) -> rusqlite::Result<bool> {
    // No row stands for no serials: a look that finds none again changed nothing.
    if named(c)?.remove(&waiter).unwrap_or_default() == *serials {
        return Ok(false);
    }
    c.execute("DELETE FROM waiter_named WHERE waiter = ?1", [waiter])?;
    for serial in serials {
        c.execute(
            "INSERT INTO waiter_named (waiter, serial) VALUES (?1, ?2)",
            params![waiter, serial],
        )?;
    }
    Ok(true)
}

/// The serials that fit the phone each waiter still waiting names, by waiter; none for one that
/// names none. Those of waiters that are gone or were granted are forgotten.
pub fn named(c: &Connection) -> rusqlite::Result<BTreeMap<i64, BTreeSet<String>>> {
    c.execute(
        "DELETE FROM waiter_named
         WHERE waiter NOT IN (SELECT id FROM waiters WHERE granted IS NULL)",
        [],
    )?;
    let mut q = c.prepare("SELECT waiter, serial FROM waiter_named")?;
    let mut out: BTreeMap<i64, BTreeSet<String>> = BTreeMap::new();
    for row in q.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))? {
        let (waiter, serial) = row?;
        out.entry(waiter).or_default().insert(serial);
    }
    Ok(out)
}

/// Records what waiter `waiter` asks of devices as its look found it (none: no device); true
/// when that changed, so the waiters behind it should look again.
pub fn set_ask(c: &Connection, waiter: i64, ask: Option<DeviceNeed>) -> rusqlite::Result<bool> {
    let had = c
        .query_row(
            "SELECT * FROM waiter_asks WHERE waiter = ?1",
            [waiter],
            ask_row,
        )
        .optional()?;
    if had == ask {
        return Ok(false);
    }
    match ask {
        Some(d) => c.execute(
            "INSERT OR REPLACE INTO waiter_asks (waiter, mode, want, lacks, cap, short)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![waiter, d.mode.as_str(), d.want, d.lacks, d.cap, d.short],
        )?,
        None => c.execute("DELETE FROM waiter_asks WHERE waiter = ?1", [waiter])?,
    };
    Ok(true)
}

/// What each waiter still waiting asks of devices, by waiter. The asks of waiters that are gone
/// or were granted are forgotten.
pub fn asks(c: &Connection) -> rusqlite::Result<BTreeMap<i64, DeviceNeed>> {
    c.execute(
        "DELETE FROM waiter_asks
         WHERE waiter NOT IN (SELECT id FROM waiters WHERE granted IS NULL)",
        [],
    )?;
    let mut q = c.prepare("SELECT * FROM waiter_asks")?;
    q.query_map([], |row| Ok((row.get("waiter")?, ask_row(row)?)))?
        .collect()
}

fn ask_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<DeviceNeed> {
    let mode: String = row.get("mode")?;
    Ok(DeviceNeed {
        mode: Mode::from_word(&mode),
        want: row.get("want")?,
        lacks: row.get("lacks")?,
        cap: row.get("cap")?,
        short: row.get("short")?,
    })
}

/// One `devlab exec` running on a lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exec {
    pub client: Process,
    pub lease: i64,
    pub command: String,
}

pub fn begin_exec(c: &Connection, e: &Exec) -> rusqlite::Result<()> {
    c.execute(
        "INSERT OR REPLACE INTO execs (pid, start, lease, command) VALUES (?1, ?2, ?3, ?4)",
        params![e.client.pid, e.client.start, e.lease, e.command],
    )?;
    events::commands_changed(c, e.lease)
}

/// Ends the exec of `client`; the lease it ran on, if it was counted.
pub fn end_exec(c: &Connection, client: &Process) -> rusqlite::Result<Option<i64>> {
    let mut q = c.prepare("DELETE FROM execs WHERE pid = ?1 AND start = ?2 RETURNING lease")?;
    let lease: Option<i64> = q
        .query_map(params![client.pid, client.start], |row| row.get(0))?
        .next()
        .transpose()?;
    if let Some(lease) = lease {
        events::commands_changed(c, lease)?;
    }
    Ok(lease)
}

/// The execs still running, oldest first; those whose process exited are forgotten.
pub fn execs(c: &Connection, alive: &dyn Fn(i64, &str) -> bool) -> rusqlite::Result<Vec<Exec>> {
    let mut q = c.prepare("SELECT pid, start, lease, command FROM execs ORDER BY rowid")?;
    let all: Vec<Exec> = q
        .query_map([], |row| {
            Ok(Exec {
                client: Process {
                    pid: row.get(0)?,
                    start: row.get(1)?,
                },
                lease: row.get(2)?,
                command: row.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let (live, dead): (Vec<Exec>, Vec<Exec>) = all
        .into_iter()
        .partition(|e| alive(e.client.pid, &e.client.start));
    for e in &dead {
        end_exec(c, &e.client)?;
    }
    Ok(live)
}

/// The command each lease runs: its open `devlab run` once the command started (not while the
/// run waits on its stack), else its oldest exec.
pub fn running(
    c: &Connection,
    alive: &dyn Fn(i64, &str) -> bool,
) -> rusqlite::Result<Vec<(i64, String)>> {
    let mut q = c.prepare(
        "SELECT lease, command FROM runs
         WHERE lease IS NOT NULL AND started_ms IS NOT NULL ORDER BY id",
    )?;
    let mut running: Vec<(i64, String)> = q
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for e in execs(c, alive)? {
        if !running.iter().any(|(lease, _)| *lease == e.lease) {
            running.push((e.lease, e.command));
        }
    }
    running.sort_by_key(|(lease, _)| *lease);
    running.dedup_by_key(|(lease, _)| *lease);
    Ok(running)
}

/// The processes each lease's running commands descend from, as `(lease, pid)`: its open
/// `devlab run`'s and its execs' callers, whose children the commands are.
pub fn running_callers(
    c: &Connection,
    alive: &dyn Fn(i64, &str) -> bool,
) -> rusqlite::Result<Vec<(i64, i64)>> {
    let mut q = c.prepare("SELECT lease, client_pid FROM runs WHERE lease IS NOT NULL")?;
    let mut callers: Vec<(i64, i64)> = q
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    callers.extend(execs(c, alive)?.iter().map(|e| (e.lease, e.client.pid)));
    Ok(callers)
}

/// Lease `lease` used its device `serial` through adb at `now` (#180): a call through the
/// adb on a run's PATH, or a connection to the adb server the keeper saw its command hold.
pub fn adb_used(c: &Connection, lease: i64, serial: &str, now: i64) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO adb_used (lease, serial, at) VALUES (?1, ?2, ?3)
         ON CONFLICT (lease, serial) DO UPDATE SET at = max(at, excluded.at)",
        params![lease, serial, now],
    )?;
    Ok(())
}

/// An adb call of lease `lease` for its device `serial` began in process `client`: the lease uses
/// the device until it ends ([`end_adb_session`]).
pub fn begin_adb_session(
    c: &Connection,
    client: &Process,
    lease: i64,
    serial: &str,
    now: i64,
) -> rusqlite::Result<()> {
    c.execute(
        "INSERT OR REPLACE INTO adb_sessions (pid, start, lease, serial) VALUES (?1, ?2, ?3, ?4)",
        params![client.pid, client.start, lease, serial],
    )?;
    adb_used(c, lease, serial, now)
}

/// The adb call in process `client` ended at `now`: its lease used its device until then.
pub fn end_adb_session(c: &Connection, client: &Process, now: i64) -> rusqlite::Result<()> {
    let mut q = c.prepare(
        "DELETE FROM adb_sessions WHERE pid = ?1 AND start = ?2 RETURNING lease, serial",
    )?;
    let ended: Vec<(i64, String)> = q
        .query_map(params![client.pid, client.start], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    for (lease, serial) in ended {
        adb_used(c, lease, &serial, now)?;
    }
    Ok(())
}

/// The devices an adb call uses now, as `(lease, serial)`; a call whose process is gone, missed
/// by a daemon that wasn't running as it ended, ends at `now`.
pub fn adb_sessions(
    c: &Connection,
    alive: &dyn Fn(i64, &str) -> bool,
    now: i64,
) -> rusqlite::Result<Vec<(i64, String)>> {
    let mut q = c.prepare("SELECT pid, start, lease, serial FROM adb_sessions")?;
    let all: Vec<(Process, i64, String)> = q
        .query_map([], |row| {
            Ok((
                Process {
                    pid: row.get(0)?,
                    start: row.get(1)?,
                },
                row.get(2)?,
                row.get(3)?,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut live = Vec::new();
    for (client, lease, serial) in all {
        if alive(client.pid, &client.start) {
            live.push((lease, serial));
        } else {
            end_adb_session(c, &client, now)?;
        }
    }
    Ok(live)
}

/// When each lease last used each of its devices through adb, as `(lease, serial) -> at`.
pub fn adb_uses(c: &Connection) -> rusqlite::Result<BTreeMap<(i64, String), i64>> {
    let mut q = c.prepare("SELECT lease, serial, at FROM adb_used")?;
    q.query_map([], |row| Ok(((row.get(0)?, row.get(1)?), row.get(2)?)))?
        .collect()
}

/// Takes `serial` from lease `lease`, which ran nothing for `idle_min` minutes, and keeps why;
/// the device's kind, or none when the lease no longer held it.
pub fn reclaim(
    c: &Connection,
    lease: i64,
    serial: &str,
    idle_min: i64,
) -> rusqlite::Result<Option<String>> {
    let taken = c.execute(
        "INSERT OR REPLACE INTO reclaimed (lease, serial, kind, model, idle_min)
         SELECT lease_id, serial, kind, model, ?3 FROM lease_devices
         WHERE lease_id = ?1 AND serial = ?2",
        params![lease, serial, idle_min],
    )?;
    if taken == 0 {
        return Ok(None);
    }
    let kind: String = c.query_row(
        "SELECT kind FROM reclaimed WHERE lease = ?1 AND serial = ?2",
        params![lease, serial],
        |row| row.get(0),
    )?;
    c.execute(
        "DELETE FROM lease_devices WHERE lease_id = ?1 AND serial = ?2",
        params![lease, serial],
    )?;
    for table in ["adb_used", "adb_sessions"] {
        c.execute(
            &format!("DELETE FROM {table} WHERE lease = ?1 AND serial = ?2"),
            params![lease, serial],
        )?;
    }
    Ok(Some(kind))
}

/// The devices waiters took from lease `lease`, in the order they were taken.
pub fn reclaimed(c: &Connection, lease: i64) -> rusqlite::Result<Vec<ReclaimedDevice>> {
    let mut q = c.prepare_cached(
        "SELECT serial, kind, model, idle_min FROM reclaimed WHERE lease = ?1 ORDER BY rowid",
    )?;
    q.query_map([lease], |row| {
        Ok(ReclaimedDevice {
            serial: row.get(0)?,
            kind: row.get(1)?,
            model: row.get(2)?,
            idle_min: row.get(3)?,
        })
    })?
    .collect()
}

/// Lease `lease` was granted devices again: what was taken from it is no longer why it fails.
pub fn clear_reclaimed(c: &Connection, lease: i64) -> rusqlite::Result<()> {
    c.execute("DELETE FROM reclaimed WHERE lease = ?1", [lease])?;
    Ok(())
}

/// Lease `lease` ended: its execs and what was taken from it go with it.
pub fn forget_lease(c: &Connection, lease: i64) -> rusqlite::Result<()> {
    c.execute("DELETE FROM execs WHERE lease = ?1", [lease])?;
    c.execute("DELETE FROM adb_used WHERE lease = ?1", [lease])?;
    c.execute("DELETE FROM adb_sessions WHERE lease = ?1", [lease])?;
    clear_reclaimed(c, lease)
}
