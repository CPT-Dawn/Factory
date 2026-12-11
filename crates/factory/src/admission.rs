//! Admission on learned needs, the daemon's side (#225, ADR 0006): whether one more lead of a
//! repo may start. Its learned need comes from the peaks its repo's leads left in the ledger,
//! room from the lab and the leads admitted in the last five minutes, and the rule from the core
//! ([`factory_core::admission`]). Each lead is admitted under one lock, and promised its need
//! before the lock is let go, so two spawns can't pass on the same memory. The promises are kept
//! in the database, so a daemon that restarts still owes them.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use factory_core::admission::{NEED_WINDOW, PROMISE_FOR, admits, lead_need_mb, promised};
use factory_core::duration;
use factory_core::exit::Exit;
use factory_core::lab::memory::gb;
use factory_core::lab::room::Room;
use serde::{Deserialize, Serialize};

use crate::clock;
use crate::ledger::Ledger;
use crate::output::Failure;
use crate::store::Store;

/// How often a wait for room looks at it again.
const LOOK_EVERY: Duration = Duration::from_secs(1);

/// One look at room: `MemAvailable` less the CI booking and the stacks granted but not up,
/// before the leads just admitted are taken from it, and the host floor.
pub struct Look {
    pub room: Room,
    pub floor_mb: i64,
}

/// What takes a look at room.
type Looker = dyn Fn() -> Result<Look, Failure> + Send + Sync;

pub struct Admission {
    ledger: Arc<Ledger>,
    look: Box<Looker>,
    /// Where the leads admitted that room still owes are kept. Held from the look at room until
    /// the lead it admits is promised, so a second admission sees the first.
    promises: Mutex<Store>,
}

/// The leads still owed, from the database's rows at `now_ms`, and their needs together: a lead
/// not started yet is owed in full, a started one for [`PROMISE_FOR`] from its start.
fn owed_by(rows: &[(i64, i64, Option<i64>)], now_ms: i64) -> (u32, i64) {
    promised(
        rows.iter()
            .map(|(_, need_mb, started_ms)| (age(*started_ms, now_ms), *need_mb)),
    )
}

/// How long ago a lead started, as of `now_ms`: none yet for one not started, and none for a
/// start the clock has gone back past.
fn age(started_ms: Option<i64>, now_ms: i64) -> Duration {
    let millis = started_ms.map_or(0, |started| now_ms.saturating_sub(started).max(0));
    Duration::from_millis(u64::try_from(millis).unwrap_or(0))
}

fn unkept(e: &rusqlite::Error) -> Failure {
    Failure::precondition(format!(
        "cannot keep the leads room owes in the database: {e}; check FACTORY_STATE"
    ))
}

/// Whether one more lead of a repo is admitted, with the numbers that say why.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Verdict {
    pub repo: String,
    pub admitted: bool,
    /// Room, the leads still owed taken from it.
    pub room: Room,
    /// The lead's learned need.
    pub need_mb: i64,
    /// How many measured leads of the repo it was learned from; 0 for the default.
    pub measured: usize,
    pub floor_mb: i64,
}

impl Verdict {
    /// Room less the need, against the floor, in words.
    fn sums(&self) -> String {
        format!(
            "room {} GB less its need {} GB {} the host floor {} GB",
            gb(self.room.free_mb),
            gb(self.need_mb),
            if self.admitted {
                "stays at or above"
            } else {
                "is under"
            },
            gb(self.floor_mb)
        )
    }

    /// The line a spawn refused for room fails with: exit 75.
    pub fn refusal(&self) -> Failure {
        Failure::new(
            Exit::Busy,
            format!(
                "no room for a lead of {repo}: {}; factory wait room {repo} blocks until one fits",
                self.sums(),
                repo = self.repo
            ),
        )
    }

    /// The line a wait for room ends with once a lead fits.
    pub fn fits(&self) -> String {
        format!("a lead of {} fits: {}; spawn it", self.repo, self.sums())
    }
}

/// Admission's lock, held ([`Admission::hold`]).
pub struct Held<'a> {
    promises: MutexGuard<'a, Store>,
}

impl Held<'_> {
    /// The leads room still owes, and their needs together: none when the database can't say,
    /// which the daemon's log tells.
    pub fn owed(&self) -> (u32, i64) {
        Admission::owed(&self.promises).unwrap_or_else(|failure| {
            eprintln!("factory: {}", failure.message);
            (0, 0)
        })
    }
}

/// A lead admitted: what room promised it is given back when this drops, unless the lead
/// started ([`Ticket::started`]).
pub struct Ticket {
    admission: Arc<Admission>,
    id: i64,
    started: bool,
}

impl Ticket {
    /// The lead started: it stays promised for five minutes from now.
    pub fn started(mut self) {
        self.started = true;
        let kept = self
            .admission
            .lock()
            .promised_lead_started(self.id, clock::now().unix_millis());
        if let Err(e) = kept {
            eprintln!("factory: {}", unkept(&e).message);
        }
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if !self.started
            && let Err(e) = self.admission.lock().unpromise_lead(self.id)
        {
            eprintln!("factory: {}", unkept(&e).message);
        }
    }
}

impl Admission {
    /// Admission with the promises `store` keeps. A lead an earlier daemon admitted and left
    /// starting may run by now: it is owed for five minutes from here.
    pub fn new(
        ledger: Arc<Ledger>,
        store: Store,
        look: impl Fn() -> Result<Look, Failure> + Send + Sync + 'static,
    ) -> Result<Arc<Admission>, Failure> {
        let now = clock::now().unix_millis();
        for (id, _, started) in store.lead_promises().map_err(|e| unkept(&e))? {
            if started.is_none() {
                store
                    .promised_lead_started(id, now)
                    .map_err(|e| unkept(&e))?;
            }
        }
        Ok(Arc::new(Admission {
            ledger,
            look: Box::new(look),
            promises: Mutex::new(store),
        }))
    }

    /// `room` with the leads it still owes taken from it, as room for one more claim reads.
    pub fn owing(&self, room: Room) -> Room {
        let (leads, leads_mb) = self.hold().owed();
        room.with_leads(leads, leads_mb)
    }

    /// Whether a lead of `repo` would be admitted now. Blocks: it reads the ledger and the lab.
    pub fn verdict(&self, repo: &str) -> Result<Verdict, Failure> {
        let (need_mb, measured) = self.need(repo)?;
        let promises = self.lock();
        self.judge(&promises, repo, need_mb, measured)
    }

    /// Admits a lead of `repo`, promised its learned need until the ticket drops or, once it
    /// started, for five minutes; refused with exit 75 when it would not fit, unless `force`
    /// (#298) lets it in over room all the same. The verdict says whether it fit. Blocks: it
    /// reads the ledger and the lab.
    pub fn admit(self: &Arc<Self>, repo: &str, force: bool) -> Result<(Ticket, Verdict), Failure> {
        let (need_mb, measured) = self.need(repo)?;
        let promises = self.lock();
        let verdict = self.judge(&promises, repo, need_mb, measured)?;
        if !verdict.admitted && !force {
            return Err(verdict.refusal());
        }
        // A forced lead is owed its need like any other, so the next one counts it.
        let id = promises.promise_lead(need_mb).map_err(|e| unkept(&e))?;
        let ticket = Ticket {
            admission: Arc::clone(self),
            id,
            started: false,
        };
        Ok((ticket, verdict))
    }

    /// Waits, looking every second, until a lead of `repo` would be admitted: its verdict
    /// then, or a timeout (exit 124) once `deadline`, `limit` after the wait began, has come,
    /// whatever room there is by then.
    pub async fn wait(
        self: &Arc<Self>,
        repo: &str,
        deadline: tokio::time::Instant,
        limit: Duration,
    ) -> Result<Verdict, Failure> {
        loop {
            let admission = Arc::clone(self);
            let asked = repo.to_owned();
            let verdict = tokio::task::spawn_blocking(move || admission.verdict(&asked))
                .await
                .map_err(|e| {
                    Failure::precondition(format!(
                        "looking at room failed in the daemon: {e}; retry"
                    ))
                })??;
            // Read once the look is done: room it found after the deadline is no answer in time.
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Err(Failure::new(
                    Exit::Timeout,
                    format!(
                        "still no room for a lead of {repo} after {}: {}; wait again",
                        duration::show(limit),
                        verdict.sums()
                    ),
                ));
            }
            if verdict.admitted {
                return Ok(verdict);
            }
            tokio::time::sleep_until((now + LOOK_EVERY).min(deadline)).await;
        }
    }

    /// The learned need of a lead of `repo`, and how many measured leads it was learned from.
    fn need(&self, repo: &str) -> Result<(i64, usize), Failure> {
        let peaks = self.ledger.lead_peaks(repo).map_err(|e| {
            Failure::precondition(format!(
                "cannot read the measured leads of {repo} from {}: {e}; check FACTORY_STATE",
                self.ledger.path.display()
            ))
        })?;
        Ok((lead_need_mb(&peaks), peaks.len().min(NEED_WINDOW)))
    }

    /// The leads `promises` still owes, and their needs together, after forgetting those
    /// whose five minutes are over: their memory is in use by now.
    fn owed(promises: &Store) -> Result<(u32, i64), Failure> {
        let now = clock::now().unix_millis();
        let rows = promises.lead_promises().map_err(|e| unkept(&e))?;
        for (id, _, started) in &rows {
            if started.is_some() && age(*started, now) >= PROMISE_FOR {
                promises.unpromise_lead(*id).map_err(|e| unkept(&e))?;
            }
        }
        Ok(owed_by(&rows, now))
    }

    /// The verdict on a lead of `repo` needing `need_mb`, with `promises` held.
    fn judge(
        &self,
        promises: &Store,
        repo: &str,
        need_mb: i64,
        measured: usize,
    ) -> Result<Verdict, Failure> {
        let Look { room, floor_mb } = (self.look)()?;
        let (leads, leads_mb) = Self::owed(promises)?;
        let room = room.with_leads(leads, leads_mb);
        Ok(Verdict {
            repo: repo.to_owned(),
            admitted: admits(room.free_mb, need_mb, floor_mb),
            room,
            need_mb,
            measured,
            floor_mb,
        })
    }

    /// Admission's lock, held: no lead is admitted, started or given back until it drops. A
    /// stack grant or an emulator start takes it before the lab's own lock, as admitting a lead
    /// does, and keeps it until its grant has committed (#226).
    pub fn hold(&self) -> Held<'_> {
        Held {
            promises: self.lock(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Store> {
        self.promises
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}
