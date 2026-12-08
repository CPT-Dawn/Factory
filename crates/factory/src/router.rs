//! The daemon's reviewer router: each backend's quota, kept in the database so a restart
//! loses no cooldown, and the review slots each backend's concurrency allows.
//!
//! A review asks for a backend with the configured order and limits. The router answers with
//! the first one [`quota::pick`] takes, or keeps the request until a slot frees (or a cooldown
//! ends) when it says to wait. The connection that asked holds the slot until it asks again or
//! closes, so a review that dies frees its slot. Each slot is kept in the database too, with the
//! review's process: a daemon that stops leaves it there, and the next one holds it for that
//! process until it exits (#197). So is each review's place in the queue, with when it first
//! asked and its process: the daemon tells a review that waits its place, and one that waits as
//! the daemon stops asks the next one again for that place, by its id; its step-over runs on
//! from that first ask (#189, #209).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use factory_core::exit::Exit;
use factory_core::quota::{self, Candidate, Pick, Quota, WhenBusy};
use factory_core::status::{self, ClaudeState, QuotaState};
use factory_core::timestamp::Timestamp;
use factory_core::wait;
use serde_json::Value;
use tokio::sync::Notify;

use crate::clock;
use crate::lab::host;
use crate::lab::wire::Process;
use crate::output::Failure;
use crate::protocol::{
    AcquireParams, AcquireResult, BackendSlots, CodexParams, MISMATCH, Outcome, QuotaParam,
    QuotaParams,
};
use crate::quotas::{AGY_GLANCE, QuotaKeeper};
use crate::store::{QueuedRow, ReviewSlot, Store};

/// The longest a review waits on a Codex hold before it looks at the plan again: a reading is
/// stale after 5 minutes, and a hold can last until a week's window resets.
const HOLD_LOOK: Duration = Duration::from_secs(300);

/// How often a review process that can't be watched through a pidfd is looked at in `/proc`.
const EXIT_LOOK: Duration = Duration::from_secs(5);

/// The CLI whose plan the quota keeper watches, by the name a backend gives it.
const CODEX: &str = "codex";

/// The CLI whose usage the quota keeper polls, by the name a backend gives it.
const AGY: &str = "agy";

/// The CLI whose plan the quota keeper reads from Claude's status line.
const CLAUDE: &str = "claude";

/// What holds reviews on Codex, from the plan's windows: when the hold ends and what holds.
struct Hold {
    until: Timestamp,
    by: String,
}

impl Hold {
    fn of(codex: &status::Codex) -> Option<Hold> {
        match (codex.verdict, codex.until, &codex.hold) {
            (ClaudeState::Hold, Some(until), Some(by)) => Some(Hold {
                until: Timestamp::from_unix_millis(until),
                by: by.clone(),
            }),
            _ => None,
        }
    }

    /// `quota` as it stands at `now`, cooling at least until the hold ends.
    fn over(&self, quota: Quota, now: Timestamp) -> Quota {
        match quota.at(now) {
            Quota::CoolingDown { until } if until > self.until => Quota::CoolingDown { until },
            _ => Quota::CoolingDown { until: self.until },
        }
    }
}

pub struct Router {
    store: Mutex<Store>,
    state: Mutex<State>,
    /// Woken when a slot frees or a quota changes, so waiting reviews ask the router again.
    changed: Notify,
}

#[derive(Default)]
struct State {
    quotas: HashMap<String, Quota>,
    /// When this daemon recorded each cooldown it holds: a usage reading taken after it may lift
    /// it (#279). One recorded by an earlier daemon has none.
    cooled_at: HashMap<String, Timestamp>,
    /// Why a backend's quota is unknown, as the review that could not read it said. Kept in
    /// memory only: the next review that tries the backend says again.
    unknown: HashMap<String, String>,
    /// The slots granted and not given back, by their number in the database.
    slots: HashMap<i64, Running>,
    /// The reviews waiting for a slot, by their place in the database, oldest first (#189):
    /// those an earlier daemon kept too, until they ask for their place again or exit.
    queue: Vec<Waiting>,
}

/// A review waiting for a slot at place `id` in the database, and its process, when the daemon
/// could tell it.
struct Waiting {
    id: i64,
    queued: status::QueuedReview,
    review: Option<Process>,
    /// Whether an ask to this daemon holds the place. One an earlier daemon kept is held by
    /// none until its process asks again for it by its id: that ask takes it, and any other ask
    /// the process makes at once waits at a place of its own (#208, #209).
    asked: bool,
    /// Whether the review was told the place's id. One that never was, as its daemon stopped
    /// before it could say, can't ask for it by its id: an ask of its process for the same review
    /// that names no place takes it instead (#209).
    told: bool,
}

/// A review's place in [`State::queue`], given up in memory when its acquire ends, however it
/// ends. The database keeps the place of a review whose process the daemon knows until the
/// daemon has answered it, or it hung up ([`Router::settled`]): a stop before then leaves the
/// place for the review to ask the next daemon for. A review of no known process can't ask
/// for its place again, so its place goes at once.
struct Place<'a> {
    router: &'a Router,
    id: i64,
    resumable: bool,
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        let mut state = lock(&self.router.state);
        state.queue.retain(|waiting| waiting.id != self.id);
        if !self.resumable {
            self.router.unqueue(self.id);
        }
    }
}

/// A review running on a backend: the tier it reviews at, for `factory status`, and its process,
/// when the daemon could tell it.
struct Running {
    backend: String,
    tier: Option<String>,
    review: Option<Process>,
}

impl State {
    /// How many reviews run on `backend`.
    fn running(&self, backend: &str) -> u32 {
        let count = self
            .slots
            .values()
            .filter(|slot| slot.backend == backend)
            .count();
        u32::try_from(count).unwrap_or(u32::MAX)
    }
}

/// The review slot a connection holds, by its number in the database.
#[derive(Debug)]
pub struct Held {
    slot: i64,
}

impl Router {
    /// The router, with the quotas and the slots the database keeps. A slot whose review ended
    /// while no daemon ran is given back; one whose review still runs is held until it exits.
    pub fn open(store: Store) -> Result<Arc<Router>, Failure> {
        let unreadable = |e: rusqlite::Error| {
            Failure::precondition(format!(
                "cannot read the reviewer quotas and slots: {e}; move the database aside and restart"
            ))
        };
        let quotas = store.quotas().map_err(unreadable)?;
        let mut slots = HashMap::new();
        let mut running = Vec::new();
        for ReviewSlot {
            id,
            backend,
            tier,
            review,
        } in store.review_slots().map_err(unreadable)?
        {
            match review.filter(|review| !host::gone(review.pid, &review.start)) {
                Some(review) => {
                    slots.insert(
                        id,
                        Running {
                            backend,
                            tier,
                            review: Some(review.clone()),
                        },
                    );
                    running.push((id, review));
                }
                None => store.free_review_slot(id).map_err(unreadable)?,
            }
        }
        // A review that waited as the last daemon stopped keeps its place while it runs.
        let mut queue = Vec::new();
        let mut waiting = Vec::new();
        for QueuedRow {
            id,
            queued,
            review,
            told,
        } in store.review_queue().map_err(unreadable)?
        {
            match review.filter(|review| !host::gone(review.pid, &review.start)) {
                Some(review) => {
                    queue.push(Waiting {
                        id,
                        queued,
                        review: Some(review.clone()),
                        asked: false,
                        told,
                    });
                    waiting.push((id, review));
                }
                None => store.unqueue_review(id).map_err(unreadable)?,
            }
        }
        let router = Arc::new(Router {
            store: Mutex::new(store),
            state: Mutex::new(State {
                quotas: quotas.into_iter().collect(),
                cooled_at: HashMap::new(),
                unknown: HashMap::new(),
                slots,
                queue,
            }),
            changed: Notify::new(),
        });
        for (id, review) in running {
            router.free_on_exit(id, review);
        }
        for (id, review) in waiting {
            router.on_exit(review, move |router| router.leave_queue(id));
        }
        Ok(router)
    }

    /// Takes the review at place `id` out of the queue, in memory and in the database: its
    /// acquire is over, or its process exited without asking for it again.
    fn leave_queue(&self, id: i64) {
        lock(&self.state).queue.retain(|waiting| waiting.id != id);
        self.unqueue(id);
    }

    /// Takes place `id` out of the database.
    fn unqueue(&self, id: i64) {
        if let Err(e) = lock(&self.store).unqueue_review(id) {
            eprintln!(
                "factory: cannot take place {id} out of the review queue in the database: {e}; the next daemon drops it once its review exits; check the disk and FACTORY_STATE"
            );
        }
    }

    /// Gives slot `id` back once `review`, its process, exits: a slot an earlier daemon granted,
    /// whose connection went with that daemon, or one the database could not let go of.
    fn free_on_exit(self: &Arc<Self>, id: i64, review: Process) {
        self.on_exit(review, move |router| router.forget(id));
    }

    /// Runs `then` once `review`, a review's process, exits. While the process can't be watched
    /// (out of file descriptors, say), it is looked at in `/proc` every [`EXIT_LOOK`] instead.
    fn on_exit(self: &Arc<Self>, review: Process, then: impl FnOnce(&Router) + Send + 'static) {
        let router = Arc::clone(self);
        let (pid, start) = (review.pid, review.start.clone());
        let watching = thread::Builder::new()
            .name("review-exit".to_owned())
            .spawn(move || {
                wait::until_exit(
                    || host::wait_exit(pid, &start),
                    || {
                        thread::sleep(EXIT_LOOK);
                        host::gone(pid, &start)
                    },
                );
                then(&router);
            });
        if let Err(e) = watching {
            eprintln!(
                "factory: cannot watch review process {}: {e}; its slot or place in the queue stays until a daemon starts after it exits: restart the daemon then",
                review.pid
            );
        }
    }

    /// Takes a slot for the connection that `held` belongs to, first freeing the one it holds.
    ///
    /// A backend that runs on Codex is held off while the plan's windows say so: its quota
    /// cools down until the hold ends, so the review goes to the next backend of its chain, or
    /// is refused with exit 75 when none is left.
    pub async fn acquire(
        self: &Arc<Self>,
        keeper: &Arc<QuotaKeeper>,
        params: Value,
        review: Option<&Process>,
        held: &mut Option<Held>,
        waits_at: &mut Option<i64>,
        on_queued: &(dyn Fn(i64) + Send + Sync),
    ) -> Outcome {
        self.release(held);
        let params: AcquireParams = match serde_json::from_value(params) {
            Ok(params) => params,
            Err(e) => return refuse(Exit::Usage, format!("bad acquire params: {e}; {MISMATCH}")),
        };
        // A process that asks for a slot holds none: one it was granted under an earlier
        // daemon, which went before it could answer, is given back first.
        if let Some(review) = review {
            self.give_back_held_by(review);
        }
        // A review that waited under an earlier daemon asks again for the place it was told:
        // kept for its process and held by no ask, it has the review wait on from when it first
        // asked (#209). A place gone since, or another's, is no place: the review asks afresh.
        // One that was never told its place names none, and takes back the untold place of its
        // process and the review it names.
        let label = params.review.as_ref().map(|review| &review.label);
        let repo = params.review.as_ref().map(|review| &review.repo);
        let resumed = review.and_then(|review| {
            lock(&self.state)
                .queue
                .iter_mut()
                .find(|waiting| {
                    !waiting.asked
                        && waiting.review.as_ref() == Some(review)
                        && match params.resume {
                            Some(resume) => waiting.id == resume,
                            None => {
                                !waiting.told
                                    && waiting.queued.label.as_ref() == label
                                    && waiting.queued.repo.as_ref() == repo
                            }
                        }
                })
                .map(|waiting| {
                    waiting.asked = true;
                    (waiting.id, waiting.queued.since)
                })
        });
        *waits_at = resumed.map(|(id, _)| id);
        if let Some((id, _)) = resumed {
            on_queued(id);
        }
        // An agy pool that queues holds the review only for its step-over, from its first ask:
        // then a later pool with room takes it.
        let asked =
            resumed.map_or_else(clock::now, |(_, since)| Timestamp::from_unix_millis(since));
        let wanted: Vec<Wanted> = params
            .backends
            .iter()
            .map(|backend| Wanted {
                name: backend.name.as_str(),
                concurrency: backend.concurrency,
                when_busy: match (WhenBusy::from(backend.when_busy), backend.step_over_ms) {
                    (WhenBusy::Queue, Some(ms)) => {
                        WhenBusy::QueueUntil(Timestamp::from_unix_millis(
                            asked
                                .unix_millis()
                                .saturating_add(i64::try_from(ms).unwrap_or(i64::MAX)),
                        ))
                    }
                    (when_busy, _) => when_busy,
                },
                codex: backend.cli.as_deref() == Some(CODEX),
            })
            .collect();
        let has_codex = wanted.iter().any(|backend| backend.codex);
        // What the review will spend of Codex's windows counts toward the hold (#202).
        let bundle_bytes = params.bundle_bytes.unwrap_or(0);
        // Taken the first time the review has to wait, so `factory status` shows it waiting; a
        // resumed review has it already.
        let mut place: Option<Place<'_>> = resumed.map(|(id, _)| Place {
            router: self,
            id,
            resumable: true,
        });
        loop {
            self.lift_agy(keeper, &params.backends, params.agy_hold_at)
                .await;
            self.see_plans(
                keeper,
                &params.backends,
                &params.codex,
                params.claude_hold_at,
            );
            let mut changed = std::pin::pin!(self.changed.notified());
            changed.as_mut().enable();
            // A first look, from the quotas as they stand now: only a review that is about to take
            // Codex asks about its plan, and it waits for the answer, so none starts on a plan
            // that a reading on its way would have held.
            // The hold the stored reading names is laid over it, so a held Codex is stepped over
            // even when its slots are full, and the ask starts under the same lock as the pick.
            // A review that a hold keeps off Codex, to wait or to be refused, asks too: a stale
            // hold is looked at again before it turns a review away, and every 5 minutes while
            // one waits on it.
            let (takes_codex, asking) = {
                let state = lock(&self.state);
                let standing = Hold::of(&keeper.codex_standing(&params.codex, bundle_bytes));
                let now = clock::now();
                let candidates = candidates(&state, &wanted, standing.as_ref(), now);
                let pick = quota::pick(&candidates, now);
                let takes_codex = matches!(pick, Pick::Take(index) if wanted[index].codex);
                let held_off = has_codex && standing.is_some() && !matches!(pick, Pick::Take(_));
                (
                    takes_codex,
                    (takes_codex || held_off) && keeper.ask_codex_for_dispatch(&params.codex),
                )
            };
            if asking {
                keeper.codex_asked().await;
            }
            let now = clock::now();
            let (next_reset, hold) = {
                let mut state = lock(&self.state);
                // The hold as it stands under the lock the grant is made in: a reading that
                // landed since the first look, whoever asked for it, is the one this pick obeys.
                let hold = Hold::of(&keeper.codex_standing(&params.codex, bundle_bytes));
                let candidates = candidates(&state, &wanted, hold.as_ref(), now);
                let next_reset = match quota::pick(&candidates, now) {
                    Pick::Take(index) => {
                        if wanted[index].codex && !takes_codex {
                            // The slot the first look counted on went to another review, so the
                            // pick fell to Codex, whose plan nobody has settled: look again. The
                            // next look settles it only if Codex is still the one it would take.
                            continue;
                        }
                        let name = wanted[index].name.to_owned();
                        // Granted under the same lock it leaves the queue in: status never shows
                        // it running and waiting at once.
                        if let Some(place) = &place {
                            state.queue.retain(|waiting| waiting.id != place.id);
                        }
                        let tier = params.tier.as_deref();
                        let slot = match lock(&self.store).take_review_slot(&name, tier, review) {
                            Ok(slot) => slot,
                            Err(e) => {
                                return refuse(
                                    Exit::Precondition,
                                    format!(
                                        "cannot record the review slot on {name}: {e}; check the disk and FACTORY_STATE"
                                    ),
                                );
                            }
                        };
                        // The one the database let go of in the same transaction.
                        if let Some(review) = review {
                            state
                                .slots
                                .retain(|_, slot| slot.review.as_ref() != Some(review));
                        }
                        state.slots.insert(
                            slot,
                            Running {
                                backend: name.clone(),
                                tier: params.tier.clone(),
                                review: review.cloned(),
                            },
                        );
                        *held = Some(Held { slot });
                        let result = AcquireResult { backend: name };
                        return Outcome::Result(
                            serde_json::to_value(result).unwrap_or(Value::Null),
                        );
                    }
                    Pick::OutOfQuota { until } => {
                        return out_of_quota(&wanted, &candidates, until, hold.as_ref());
                    }
                    Pick::Wait => quota::next_look(&candidates, now),
                };
                (next_reset, hold)
            };
            if place.is_none() {
                let queued = status::QueuedReview {
                    label: params.review.as_ref().map(|review| review.label.clone()),
                    repo: params.review.as_ref().map(|review| review.repo.clone()),
                    tier: params.tier.clone(),
                    since: asked.unix_millis(),
                };
                let mut state = lock(&self.state);
                let id = match lock(&self.store).queue_review(&queued, review) {
                    Ok(id) => id,
                    Err(e) => {
                        return refuse(
                            Exit::Precondition,
                            format!(
                                "cannot record the review's place in the queue: {e}; check the disk and FACTORY_STATE"
                            ),
                        );
                    }
                };
                state.queue.push(Waiting {
                    id,
                    queued,
                    review: review.cloned(),
                    asked: true,
                    told: false,
                });
                drop(state);
                if review.is_some() {
                    *waits_at = Some(id);
                }
                on_queued(id);
                place = Some(Place {
                    router: self,
                    id,
                    resumable: review.is_some(),
                });
            }
            match next_reset {
                Some(reset) => {
                    let mut wait = until(reset, now);
                    if hold.is_some() {
                        wait = wait.min(HOLD_LOOK);
                    }
                    let _ = tokio::time::timeout(wait, changed).await;
                }
                None => changed.await,
            }
        }
    }

    /// Each of `backends` with its quota as it stands at `now` and the reviews running on it,
    /// and the reviews waiting for a slot, oldest first,
    /// from memory alone.
    /// A backend that runs on Codex shows as cooling, with why, while `codex` holds it.
    pub fn snapshot(
        &self,
        backends: &[BackendSlots],
        now: Timestamp,
        codex: &status::Codex,
    ) -> (Vec<status::Backend>, Vec<status::QueuedReview>) {
        let hold = Hold::of(codex);
        let state = lock(&self.state);
        let review = backends
            .iter()
            .map(|backend| {
                let stored = state
                    .quotas
                    .get(&backend.name)
                    .copied()
                    .unwrap_or(Quota::Unknown);
                let held = hold
                    .as_ref()
                    .filter(|_| backend.cli.as_deref() == Some(CODEX));
                let quota = match held {
                    Some(hold) => hold.over(stored, now),
                    None => stored.at(now),
                };
                let (quota, resets, reason) = match quota {
                    Quota::Unknown => (
                        QuotaState::Unknown,
                        None,
                        state.unknown.get(&backend.name).cloned(),
                    ),
                    Quota::Available => (QuotaState::Available, None, None),
                    Quota::CoolingDown { until } => (
                        QuotaState::Cooling,
                        Some(until.unix_millis()),
                        held.map(|hold| format!("held at {}", hold.by)),
                    ),
                };
                status::Backend {
                    name: backend.name.clone(),
                    quota,
                    resets,
                    reason,
                    running: state.running(&backend.name),
                    tiers: {
                        let mut tiers: Vec<String> = state
                            .slots
                            .values()
                            .filter(|slot| slot.backend == backend.name)
                            .filter_map(|slot| slot.tier.clone())
                            .collect();
                        tiers.sort();
                        tiers
                    },
                    concurrency: backend.concurrency,
                    when_busy: match WhenBusy::from(backend.when_busy) {
                        WhenBusy::Queue | WhenBusy::QueueUntil(_) => "queue",
                        WhenBusy::Next => "next",
                    }
                    .to_owned(),
                }
            })
            .collect();
        // Under the same lock as the running counts: a review shows running or waiting, never
        // both.
        let queue = state
            .queue
            .iter()
            .map(|waiting| waiting.queued.clone())
            .collect();
        (review, queue)
    }

    /// Frees the slot `held` names, if any, and wakes the reviews waiting for one. A slot the
    /// database can't let go of stays held, in memory as on disk, until its review exits.
    pub fn release(self: &Arc<Self>, held: &mut Option<Held>) {
        if let Some(Held { slot }) = held.take() {
            self.give_back(slot);
        }
    }

    /// The acquire that waited at place `waits_at`, if it waited, is over: answered, or the
    /// review hung up. The place is given up in the database too, and no other: another ask
    /// of the same process keeps its own (#208).
    pub fn settled(&self, waits_at: Option<i64>) {
        if let Some(id) = waits_at {
            self.leave_queue(id);
        }
    }

    /// The review waiting at place `id` was told the place's id: it asks for the place by
    /// that id from now on, and no ask that names none takes it (#209).
    pub fn told(&self, id: i64) {
        let mut state = lock(&self.state);
        let Some(waiting) = state.queue.iter_mut().find(|waiting| waiting.id == id) else {
            return;
        };
        waiting.told = true;
        if let Err(e) = lock(&self.store).told_review(id) {
            eprintln!(
                "factory: cannot record that the review at place {id} was told its place: {e}; after a restart, another ask of its process for the same review may take it; check the disk and FACTORY_STATE"
            );
        }
    }

    /// Gives back every slot `review`, a review's process, holds.
    fn give_back_held_by(self: &Arc<Self>, review: &Process) {
        let held: Vec<i64> = lock(&self.state)
            .slots
            .iter()
            .filter(|(_, slot)| slot.review.as_ref() == Some(review))
            .map(|(id, _)| *id)
            .collect();
        for id in held {
            self.give_back(id);
        }
    }

    /// Gives slot `id` back, and wakes the reviews waiting for one. A slot the database can't
    /// let go of stays held, in memory as on disk, until its review exits.
    fn give_back(self: &Arc<Self>, id: i64) {
        let mut state = lock(&self.state);
        let Some(slot) = state.slots.get(&id) else {
            return;
        };
        let review = slot.review.clone();
        if let Err(e) = lock(&self.store).free_review_slot(id) {
            drop(state);
            eprintln!(
                "factory: cannot give back review slot {id} in the database: {e}; it stays held until its review exits; check the disk and FACTORY_STATE"
            );
            match review {
                Some(review) => self.free_on_exit(id, review),
                // A slot with no process dies with this daemon: the next one drops its row.
                None => self.forget(id),
            }
            return;
        }
        state.slots.remove(&id);
        drop(state);
        self.changed.notify_waiters();
    }

    /// Lets go of the slot `held` names, if any, as the daemon stops: the database keeps it for
    /// its review, whose process holds it under the next daemon until it exits.
    pub fn leave(&self, held: &mut Option<Held>) {
        held.take();
    }

    /// Gives slot `id` back, unless it is already, once its review has exited (or the daemon
    /// can't tell its review), and wakes the reviews waiting for one. Freed in memory whatever
    /// the database says: the next daemon drops a row whose review is gone.
    fn forget(&self, id: i64) {
        let mut state = lock(&self.state);
        if state.slots.remove(&id).is_none() {
            return;
        }
        if let Err(e) = lock(&self.store).free_review_slot(id) {
            eprintln!(
                "factory: cannot give back review slot {id} in the database: {e}; the next daemon gives it back; check the disk and FACTORY_STATE"
            );
        }
        drop(state);
        self.changed.notify_waiters();
    }

    /// Records what a review learned of a backend's quota, in the database, then in the
    /// router. A finished review, or one that could not read the quota, leaves a cooldown
    /// another review hit meanwhile in place.
    pub fn record(&self, params: Value) -> Outcome {
        let params: QuotaParams = match serde_json::from_value(params) {
            Ok(params) => params,
            Err(e) => return refuse(Exit::Usage, format!("bad quota params: {e}; {MISMATCH}")),
        };
        let mut state = lock(&self.state);
        let known = state
            .quotas
            .get(&params.backend)
            .copied()
            .unwrap_or(Quota::Unknown);
        let now = clock::now();
        let quota = known.learn((&params.quota).into(), now);
        if let Err(e) = lock(&self.store).set_quota(&params.backend, quota) {
            return refuse(
                Exit::Precondition,
                format!(
                    "cannot record {}'s quota: {e}; check the disk and FACTORY_STATE",
                    params.backend
                ),
            );
        }
        state.quotas.insert(params.backend.clone(), quota);
        match quota {
            Quota::CoolingDown { .. } if quota != known => {
                state.cooled_at.insert(params.backend.clone(), now);
            }
            Quota::CoolingDown { .. } => {}
            _ => {
                state.cooled_at.remove(&params.backend);
            }
        }
        match (&params.quota, quota) {
            (QuotaParam::Unknown { reason }, Quota::Unknown) => {
                state.unknown.insert(params.backend.clone(), reason.clone());
            }
            _ => {
                state.unknown.remove(&params.backend);
            }
        }
        drop(state);
        self.changed.notify_waiters();
        Outcome::Result(serde_json::to_value(params).unwrap_or(Value::Null))
    }

    /// Lifts a cooled agy pool among `backends` once agy's usage says its quota is back under
    /// `hold_at`. Only while one of them is cooling: a stale reading is asked again first, and
    /// waited for a glance at most.
    async fn lift_agy(
        self: &Arc<Self>,
        keeper: &Arc<QuotaKeeper>,
        backends: &[BackendSlots],
        hold_at: f64,
    ) {
        let now = clock::now();
        let cooling = {
            let state = lock(&self.state);
            backends.iter().any(|backend| {
                backend.cli.as_deref() == Some(AGY)
                    && matches!(
                        state.quotas.get(&backend.name).map(|quota| quota.at(now)),
                        Some(Quota::CoolingDown { .. })
                    )
            })
        };
        if cooling {
            self.see_agy(backends, &keeper.agy(AGY_GLANCE).await, hold_at);
        }
    }

    /// Lifts the cooldown of each agy pool among `backends` once `agy`, the keeper's reading,
    /// says its quota is back under `hold_at`.
    pub fn see_agy(&self, backends: &[BackendSlots], agy: &status::Agy, hold_at: f64) {
        if let Some(seen) = agy.back(clock::lab_now_ms(), hold_at) {
            self.lift(backends, AGY, Timestamp::from_unix_millis(seen));
        }
    }

    /// Lifts the cooldown of each Codex and Claude pool among `backends` once the keeper's
    /// reading of that plan says its quota is back under the config's mark.
    pub fn see_plans(
        &self,
        keeper: &QuotaKeeper,
        backends: &[BackendSlots],
        codex: &CodexParams,
        claude_hold_at: f64,
    ) {
        if let Some(back_at) = keeper.codex_back(codex) {
            self.lift(backends, CODEX, back_at);
        }
        if let Some(back_at) = keeper.claude_back(claude_hold_at) {
            self.lift(backends, CLAUDE, back_at);
        }
    }

    /// Lifts the cooldown of each of `backends` that runs on `cli` once a reading of that
    /// harness's usage, taken at `back_at`, says its quota is back (#279): a quota reset early
    /// ends the cooldown a review recorded before the reading.
    fn lift(&self, backends: &[BackendSlots], cli: &str, back_at: Timestamp) {
        let now = clock::now();
        let mut state = lock(&self.state);
        let mut lifted = false;
        for backend in backends.iter().filter(|b| b.cli.as_deref() == Some(cli)) {
            let Some(&known) = state.quotas.get(&backend.name) else {
                continue;
            };
            let quota = known.lift(back_at, state.cooled_at.get(&backend.name).copied(), now);
            if quota == known.at(now) {
                continue;
            }
            if let Err(e) = lock(&self.store).set_quota(&backend.name, quota) {
                eprintln!(
                    "factory: cannot lift {}'s cooldown in the database: {e}; check the disk and FACTORY_STATE",
                    backend.name
                );
                continue;
            }
            state.quotas.insert(backend.name.clone(), quota);
            state.cooled_at.remove(&backend.name);
            lifted = true;
        }
        drop(state);
        if lifted {
            self.changed.notify_waiters();
        }
    }

    /// Forgets the quota of every backend `backends`, the configured ones, leaves out: a pool
    /// removed from the config keeps no row in the database. None configured forgets nothing.
    pub fn forget_unconfigured(&self, backends: &[BackendSlots]) {
        if backends.is_empty() {
            return;
        }
        let mut state = lock(&self.state);
        let gone: Vec<String> = state
            .quotas
            .keys()
            .filter(|name| !backends.iter().any(|backend| &backend.name == *name))
            .cloned()
            .collect();
        for name in gone {
            if let Err(e) = lock(&self.store).set_quota(&name, Quota::Unknown) {
                eprintln!(
                    "factory: cannot forget {name}'s quota in the database: {e}; check the disk and FACTORY_STATE"
                );
                continue;
            }
            state.quotas.remove(&name);
            state.cooled_at.remove(&name);
            state.unknown.remove(&name);
        }
    }
}

/// One backend of a review's chain, as a pick weighs it.
struct Wanted<'a> {
    name: &'a str,
    concurrency: u32,
    when_busy: WhenBusy,
    /// It runs on Codex, so a Codex hold is laid over its quota.
    codex: bool,
}

/// The candidates for a pick at `now`: each backend's quota, with a Codex hold laid over those
/// that run on Codex, and its load.
fn candidates(
    state: &State,
    wanted: &[Wanted],
    hold: Option<&Hold>,
    now: Timestamp,
) -> Vec<Candidate> {
    wanted
        .iter()
        .map(|backend| {
            let stored = state
                .quotas
                .get(backend.name)
                .copied()
                .unwrap_or(Quota::Unknown);
            Candidate {
                quota: match hold {
                    Some(hold) if backend.codex => hold.over(stored, now),
                    _ => stored,
                },
                running: state.running(backend.name),
                concurrency: backend.concurrency,
                when_busy: backend.when_busy,
            }
        })
        .collect()
}

/// Every backend is cooling down: exit 75, naming when each resets and the first reset.
fn out_of_quota(
    wanted: &[Wanted],
    candidates: &[Candidate],
    first: Option<Timestamp>,
    hold: Option<&Hold>,
) -> Outcome {
    let Some(first) = first else {
        return refuse(
            Exit::Precondition,
            "no review backend is configured; add a [[review.backend]] to the config".to_owned(),
        );
    };
    let each: Vec<String> = wanted
        .iter()
        .zip(candidates)
        .filter_map(|(backend, candidate)| match candidate.quota {
            Quota::CoolingDown { until } => Some(match hold.filter(|_| backend.codex) {
                Some(hold) => format!("{} until {until}, held at {}", backend.name, hold.by),
                None => format!("{} until {until}", backend.name),
            }),
            _ => None,
        })
        .collect();
    refuse(
        Exit::Busy,
        format!(
            "every review backend is out of quota ({}); retry after {first}",
            each.join(", ")
        ),
    )
}

/// How long from `now` to `reset`.
fn until(reset: Timestamp, now: Timestamp) -> Duration {
    let millis = reset.unix_millis().saturating_sub(now.unix_millis());
    Duration::from_millis(u64::try_from(millis).unwrap_or(0))
}

fn refuse(exit: Exit, message: String) -> Outcome {
    Outcome::refused(exit, message)
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

// Two asks of one process at once is a race no command can make: the review CLI makes one at a
// time, and the daemon tells a caller by its socket's process. So these drive the one type that
// races, as CODING_STANDARDS.md's "Seams" has it, and observe as `factory status` does.
#[cfg(test)]
mod tests {
    use std::path::Path;

    use factory_adapters::codex::FakeCodex;
    use factory_adapters::reviewer::FakeAgyUsage;
    use serde_json::json;
    use tokio::sync::{mpsc, oneshot};
    use tokio::task::JoinHandle;

    use super::*;

    /// The router and quota keeper a daemon opens on the database at `db`.
    fn open(db: &Path) -> (Arc<Router>, Arc<QuotaKeeper>) {
        let router = Router::open(Store::open(db).unwrap()).unwrap();
        let usage = FakeAgyUsage {
            answer: Err("no agy here".to_owned()),
            asked: 0.into(),
        };
        let keeper = QuotaKeeper::open(
            Store::open(db).unwrap(),
            Arc::new(FakeCodex::new([])),
            Arc::new(usage),
        )
        .unwrap();
        (router, Arc::new(keeper))
    }

    /// An ask for the one slot of a pool that queues, by review `label`, again at place
    /// `resume` when it names one.
    fn ask(label: &str, resume: Option<i64>) -> Value {
        json!({
            "backends": [{"name": "pool", "concurrency": 1, "when_busy": "queue"}],
            "review": {"repo": "repo", "label": label},
            "resume": resume,
        })
    }

    /// This test's own process, as the daemon tells a review's.
    fn me() -> Process {
        let proc = host::proc(i64::from(std::process::id())).unwrap();
        Process {
            pid: proc.pid,
            start: proc.start,
        }
    }

    /// The reviews waiting, as `factory status` shows them.
    fn queued(router: &Router) -> Vec<status::QueuedReview> {
        let backends: Vec<BackendSlots> =
            serde_json::from_value(ask("any", None)["backends"].clone()).unwrap();
        router
            .snapshot(&backends, clock::now(), &status::Codex::default())
            .1
    }

    /// Waits until `router` shows `count` reviews waiting, and returns them.
    async fn until_queued(router: &Router, count: usize) -> Vec<status::QueuedReview> {
        for _ in 0..500 {
            let shown = queued(router);
            if shown.len() == count {
                return shown;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{count} never waited: {:?}", queued(router));
    }

    /// An ask's task, the sender that hangs it up, and the places the router tells it.
    type Asking = (
        JoinHandle<Option<Held>>,
        oneshot::Sender<()>,
        mpsc::UnboundedReceiver<i64>,
    );

    /// Review `label`, of `review`'s process, asking for a slot as the daemon serves it, again
    /// at place `resume` when it names one: its acquire settles once answered, or once the
    /// sender it returns hangs up. The places the router tells it come on the receiver, and
    /// reach the review as the daemon's `queued` line does.
    fn asking(
        router: &Arc<Router>,
        keeper: &Arc<QuotaKeeper>,
        review: Option<Process>,
        label: &str,
        resume: Option<i64>,
    ) -> Asking {
        asking_as(router, keeper, review, label, resume, true)
    }

    /// [`asking`], where the review hears of its place only when `heard`: a daemon that stops
    /// before its `queued` line is out tells it nothing.
    fn asking_as(
        router: &Arc<Router>,
        keeper: &Arc<QuotaKeeper>,
        review: Option<Process>,
        label: &str,
        resume: Option<i64>,
        heard: bool,
    ) -> Asking {
        let (hang_up, hung_up) = oneshot::channel();
        let (tell, told) = mpsc::unbounded_channel();
        let (router, keeper, params) = (Arc::clone(router), Arc::clone(keeper), ask(label, resume));
        let task = tokio::spawn(async move {
            let (mut held, mut waits_at) = (None, None);
            let teller = Arc::clone(&router);
            let on_queued = move |id| {
                let _ = tell.send(id);
                if heard {
                    teller.told(id);
                }
            };
            tokio::select! {
                _ = router.acquire(&keeper, params, review.as_ref(), &mut held, &mut waits_at, &on_queued) => {}
                _ = hung_up => {}
            }
            router.settled(waits_at);
            held
        });
        (task, hang_up, told)
    }

    /// Another review's process, which holds a slot for as long as it runs: this test's parent,
    /// the test runner, which outlives the test.
    fn other() -> Process {
        let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
        // After the command's name, in parentheses, come the state and the parent's pid.
        let after = &stat[stat.rfind(')').unwrap() + 1..];
        let parent: i64 = after.split_whitespace().nth(1).unwrap().parse().unwrap();
        let proc = host::proc(parent).unwrap();
        Process {
            pid: proc.pid,
            start: proc.start,
        }
    }

    /// Waits until the clock is past `since`, in milliseconds since the epoch, so an ask made
    /// next has a first-ask time of its own; fails the test after 5 seconds.
    async fn past(since: i64) {
        for _ in 0..500 {
            if clock::now().unix_millis() > since {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the clock never passed {since}");
    }

    /// The place the router tells an ask on `told`, failing the test when it tells none
    /// within 5 seconds.
    async fn told(told: &mut mpsc::UnboundedReceiver<i64>) -> i64 {
        tokio::time::timeout(Duration::from_secs(5), told.recv())
            .await
            .unwrap()
            .unwrap()
    }

    /// What `task` returns, failing the test when it has not ended within 5 seconds.
    async fn ended<T>(task: JoinHandle<T>) -> T {
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap()
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    #[test]
    fn one_process_settling_one_of_its_two_queued_asks_leaves_the_other_its_place() {
        let dir = tempfile::tempdir().unwrap();
        runtime().block_on(async {
            let (router, keeper) = open(&dir.path().join("factory.db"));
            let (holder, _keep, _) = asking(&router, &keeper, None, "t1", None);
            assert!(ended(holder).await.is_some(), "t1 holds no slot");
            // Two asks of one process at once: the review CLI never makes them, so no command
            // can (#208).
            let (_t2, settle_t2, _) = asking(&router, &keeper, Some(me()), "t2", None);
            until_queued(&router, 1).await;
            let (_t3, _keep_t3, _) = asking(&router, &keeper, Some(me()), "t3", None);
            let waiting = until_queued(&router, 2).await;

            drop(settle_t2);

            let left = until_queued(&router, 1).await;
            assert_eq!(left, waiting[1..], "t3 lost its place or its first ask");
        });
    }

    #[test]
    fn a_process_asking_again_after_a_restart_takes_back_its_own_reviews_place() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("factory.db");
        let (waiting, t3_at) = runtime().block_on(async {
            let (router, keeper) = open(&db);
            let (holder, _keep, _) = asking(&router, &keeper, None, "t1", None);
            assert!(ended(holder).await.is_some(), "t1 holds no slot");
            let (t2, _keep_t2, _) = asking(&router, &keeper, Some(me()), "t2", None);
            until_queued(&router, 1).await;
            let (t3, _keep_t3, mut told_t3) = asking(&router, &keeper, Some(me()), "t3", None);
            let t3_at = told(&mut told_t3).await;
            let waiting = until_queued(&router, 2).await;
            // The daemon stops: its asks go unanswered and unsettled.
            t2.abort();
            t3.abort();
            for task in [t2, t3] {
                let stopped = tokio::time::timeout(Duration::from_secs(5), task).await;
                assert!(stopped.is_ok(), "an ask outlived the stop");
            }
            (waiting, t3_at)
        });

        runtime().block_on(async {
            let (router, keeper) = open(&db);
            assert_eq!(queued(&router), waiting, "the restart lost a place");
            // t3 asks the next daemon first, for its place: the slot t1 held went with it, so
            // t3 is granted.
            let (t3, _keep_t3, _) = asking(&router, &keeper, Some(me()), "t3", Some(t3_at));
            assert!(ended(t3).await.is_some(), "t3 holds no slot");

            assert_eq!(queued(&router), waiting[..1], "t3 settled t2's place");
        });
    }

    #[test]
    fn two_asks_for_one_review_resumed_in_reverse_order_each_take_back_their_own_place() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("factory.db");
        // Another review's process holds the one slot, across the restart too.
        let (waiting, places) = runtime().block_on(async {
            let (router, keeper) = open(&db);
            let (holder, _keep, _) = asking(&router, &keeper, Some(other()), "t1", None);
            assert!(ended(holder).await.is_some(), "t1 holds no slot");
            // Two asks of one process for one review: the review CLI never makes them (#209).
            let (first, _keep_first, mut told_first) =
                asking(&router, &keeper, Some(me()), "t2", None);
            let first_at = told(&mut told_first).await;
            past(until_queued(&router, 1).await[0].since).await;
            let (second, _keep_second, mut told_second) =
                asking(&router, &keeper, Some(me()), "t2", None);
            let second_at = told(&mut told_second).await;
            let waiting = until_queued(&router, 2).await;
            assert_ne!(waiting[0], waiting[1], "both asks wait from one moment");
            // The daemon stops: its asks go unanswered and unsettled.
            first.abort();
            second.abort();
            for task in [first, second] {
                let stopped = tokio::time::timeout(Duration::from_secs(5), task).await;
                assert!(stopped.is_ok(), "an ask outlived the stop");
            }
            (waiting, [first_at, second_at])
        });

        runtime().block_on(async {
            let (router, keeper) = open(&db);
            // The second asks the next daemon first, then the first, each for the place it was told.
            let (_second, settle_second, mut told_second) =
                asking(&router, &keeper, Some(me()), "t2", Some(places[1]));
            assert_eq!(
                told(&mut told_second).await,
                places[1],
                "the second lost its place"
            );
            let (_first, _keep_first, mut told_first) =
                asking(&router, &keeper, Some(me()), "t2", Some(places[0]));
            assert_eq!(
                told(&mut told_first).await,
                places[0],
                "the first lost its place"
            );
            assert_eq!(until_queued(&router, 2).await, waiting, "a first ask moved");

            drop(settle_second);

            let left = until_queued(&router, 1).await;
            assert_eq!(
                left,
                waiting[..1],
                "settling the second took the first's place"
            );
        });
    }

    #[test]
    fn an_ask_never_told_its_place_takes_it_back_without_its_id_and_leaves_a_told_one_be() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("factory.db");
        let (waiting, told_at, untold_at) = runtime().block_on(async {
            let (router, keeper) = open(&db);
            let (holder, _keep, _) = asking(&router, &keeper, Some(other()), "t1", None);
            assert!(ended(holder).await.is_some(), "t1 holds no slot");
            let (heard, _keep_heard, mut told_heard) =
                asking(&router, &keeper, Some(me()), "t2", None);
            let told_at = told(&mut told_heard).await;
            past(until_queued(&router, 1).await[0].since).await;
            // The daemon stops before this ask hears of its place.
            let (deaf, _keep_deaf, mut told_deaf) =
                asking_as(&router, &keeper, Some(me()), "t2", None, false);
            let untold_at = told(&mut told_deaf).await;
            let waiting = until_queued(&router, 2).await;
            heard.abort();
            deaf.abort();
            for task in [heard, deaf] {
                let stopped = tokio::time::timeout(Duration::from_secs(5), task).await;
                assert!(stopped.is_ok(), "an ask outlived the stop");
            }
            (waiting, told_at, untold_at)
        });

        runtime().block_on(async {
            let (router, keeper) = open(&db);
            // The ask that heard nothing names no place: it takes back the one it was never told.
            let (_deaf, settle_deaf, mut told_deaf) =
                asking(&router, &keeper, Some(me()), "t2", None);
            assert_eq!(
                told(&mut told_deaf).await,
                untold_at,
                "it took another place"
            );
            let (_heard, _keep_heard, mut told_heard) =
                asking(&router, &keeper, Some(me()), "t2", Some(told_at));
            assert_eq!(
                told(&mut told_heard).await,
                told_at,
                "the told ask lost its place"
            );
            assert_eq!(until_queued(&router, 2).await, waiting, "a first ask moved");

            drop(settle_deaf);

            assert_eq!(
                until_queued(&router, 1).await,
                waiting[..1],
                "the told place went"
            );
        });
    }
}
