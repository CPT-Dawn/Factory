//! Admission on learned needs, the daemon's side (#225, ADR 0006): whether one more lead of a
//! repo may start. Its learned need comes from the peaks its repo's leads left in the ledger,
//! room from the lab, the watched CI and the leads admitted in the last five minutes, and the
//! rule from the core ([`factory_core::admission`]). Each lead is admitted under one lock, and
//! promised its need before the lock is let go, so two spawns can't pass on the same memory.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use factory_core::admission::{admits, lead_need_mb, promised};
use factory_core::duration;
use factory_core::exit::Exit;
use factory_core::lab::memory::gb;
use factory_core::lab::room::Room;
use serde::{Deserialize, Serialize};

use crate::ledger::Ledger;
use crate::output::Failure;

/// How often a wait for room looks at it again.
const LOOK_EVERY: Duration = Duration::from_secs(1);

/// One look at room: what one more claim may use before the leads just admitted are taken
/// from it, and the host floor.
pub struct Look {
    pub room: Room,
    pub floor_mb: i64,
}

/// What takes a look at room, given the `[ci] kvm_floor_mb` the caller's config names.
type Looker = dyn Fn(Option<i64>) -> Result<Look, Failure> + Send + Sync;

pub struct Admission {
    ledger: Arc<Ledger>,
    look: Box<Looker>,
    /// The leads admitted that room still owes. Held from the look at room until the lead it
    /// admits is promised, so a second admission sees the first.
    promises: Mutex<Promises>,
}

#[derive(Default)]
struct Promises {
    next: u64,
    leads: Vec<Promise>,
}

/// A lead admitted: owed its need while it is being spawned, and for five minutes once it has
/// started ([`factory_core::admission::PROMISE_FOR`]).
struct Promise {
    id: u64,
    /// When it started; none while its spawn runs.
    started: Option<Instant>,
    need_mb: i64,
}

impl Promises {
    /// Forgets the leads that started five minutes ago or more: their memory is in use by now.
    fn prune(&mut self) {
        self.leads.retain(|lead| {
            lead.started
                .is_none_or(|started| started.elapsed() < factory_core::admission::PROMISE_FOR)
        });
    }

    /// The leads still owed, and their needs together.
    fn owed(&self) -> (u32, i64) {
        promised(self.leads.iter().map(|lead| {
            (
                lead.started
                    .map_or(Duration::ZERO, |started| started.elapsed()),
                lead.need_mb,
            )
        }))
    }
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

/// A lead admitted: what room promised it is given back when this drops, unless the lead
/// started ([`Ticket::started`]).
pub struct Ticket {
    admission: Arc<Admission>,
    id: u64,
    started: bool,
}

impl Ticket {
    /// The lead started: it stays promised for five minutes from now.
    pub fn started(mut self) {
        self.started = true;
        let mut promises = self.admission.lock();
        if let Some(lead) = promises.leads.iter_mut().find(|lead| lead.id == self.id) {
            lead.started = Some(Instant::now());
        }
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if !self.started {
            self.admission
                .lock()
                .leads
                .retain(|lead| lead.id != self.id);
        }
    }
}

impl Admission {
    pub fn new(
        ledger: Arc<Ledger>,
        look: impl Fn(Option<i64>) -> Result<Look, Failure> + Send + Sync + 'static,
    ) -> Arc<Admission> {
        Arc::new(Admission {
            ledger,
            look: Box::new(look),
            promises: Mutex::new(Promises::default()),
        })
    }

    /// The leads room still owes, and their needs together, in MB.
    pub fn owed(&self) -> (u32, i64) {
        let mut promises = self.lock();
        promises.prune();
        promises.owed()
    }

    /// `room` with the leads it still owes taken from it, as room for one more claim reads.
    pub fn owing(&self, room: Room) -> Room {
        let (leads, leads_mb) = self.owed();
        room.with_leads(leads, leads_mb)
    }

    /// Whether a lead of `repo` would be admitted now. Blocks: it reads the ledger and the lab.
    pub fn verdict(&self, repo: &str, kvm_floor_mb: Option<i64>) -> Result<Verdict, Failure> {
        let (need_mb, measured) = self.need(repo)?;
        let promises = self.lock();
        self.judge(&promises, repo, need_mb, measured, kvm_floor_mb)
    }

    /// Admits a lead of `repo`, promised its learned need until the ticket drops or, once it
    /// started, for five minutes; refused with exit 75 when it would not fit. Blocks: it reads
    /// the ledger and the lab.
    pub fn admit(
        self: &Arc<Self>,
        repo: &str,
        kvm_floor_mb: Option<i64>,
    ) -> Result<Ticket, Failure> {
        let (need_mb, measured) = self.need(repo)?;
        let mut promises = self.lock();
        promises.prune();
        let verdict = self.judge(&promises, repo, need_mb, measured, kvm_floor_mb)?;
        if !verdict.admitted {
            return Err(verdict.refusal());
        }
        let id = promises.next;
        promises.next += 1;
        promises.leads.push(Promise {
            id,
            started: None,
            need_mb,
        });
        Ok(Ticket {
            admission: Arc::clone(self),
            id,
            started: false,
        })
    }

    /// Waits, looking every second, until a lead of `repo` would be admitted: its verdict
    /// then, or a timeout (exit 124) at `deadline`, `limit` after the wait began.
    pub async fn wait(
        self: &Arc<Self>,
        repo: &str,
        kvm_floor_mb: Option<i64>,
        deadline: tokio::time::Instant,
        limit: Duration,
    ) -> Result<Verdict, Failure> {
        loop {
            let admission = Arc::clone(self);
            let asked = repo.to_owned();
            let verdict =
                tokio::task::spawn_blocking(move || admission.verdict(&asked, kvm_floor_mb))
                    .await
                    .map_err(|e| {
                        Failure::precondition(format!(
                            "looking at room failed in the daemon: {e}; retry"
                        ))
                    })??;
            if verdict.admitted {
                return Ok(verdict);
            }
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
        let measured = peaks.len().min(factory_core::admission::NEED_WINDOW);
        Ok((lead_need_mb(&peaks), measured))
    }

    /// The verdict on a lead of `repo` needing `need_mb`, with `promises` held.
    fn judge(
        &self,
        promises: &Promises,
        repo: &str,
        need_mb: i64,
        measured: usize,
        kvm_floor_mb: Option<i64>,
    ) -> Result<Verdict, Failure> {
        let Look { room, floor_mb } = (self.look)(kvm_floor_mb)?;
        let (leads, leads_mb) = promises.owed();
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

    fn lock(&self) -> MutexGuard<'_, Promises> {
        self.promises
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}
