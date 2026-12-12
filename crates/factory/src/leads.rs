//! The daemon's picture of the leads, kept current by herdr's events.
//!
//! At start (and again whenever the link is down and a lead command comes in) the daemon pings
//! herdr and refuses any protocol but [`PROTOCOL`]. It then lists herdr's agents and workspaces,
//! subscribes to each lead's pane on one connection it keeps open, and lists once more, so no
//! change falls between the listing and the subscription. Status changes arrive as events; an
//! agent appearing or leaving makes the daemon list again and resubscribe, since herdr can't
//! add to a live subscription. Nothing polls.
//!
//! Each lead the daemon spawns gets one `lead-end` in the ledger: `finished` once it has written
//! its report, `dead` when its agent is gone without one. A lead whose latest start already has an
//! end in the ledger, whoever logged it, is not given a second. A finished lead whose branch is
//! merged is closed first (see [`close`]), so its end says what went. An end that says
//! `pending=branch` (gone here, `origin` out of reach) keeps its run in the database as pending,
//! apart from the lead's row, which a respawn of its name takes over: at start, and every
//! `[lead] settle_every` (ten minutes), the daemon asks `origin` again and appends a
//! `lead-settled` naming the run, with `closed=branch`, or with `kept=branch` and why when the
//! branch is back.
//!
//! A wait on a lead registers itself in the wait registry, so the lead it runs in shows as
//! waiting, and is answered when an event settles the lead it waits on.
//!
//! The registry keeps each blocking `factory wait` in the database too: a daemon that starts
//! puts back every wait the last one held, and the CLI that lost its daemon picks its wait up
//! again by id. A wait no CLI picks up within [`UNCLAIMED_GRACE`] is forgotten.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use factory_adapters::desktop::{Desktop, NotifySend, PostError};
use factory_adapters::git::{GitRepo, Repo};
use factory_adapters::herdr::{
    Agent, AgentSession, Event, Events, Herdr, HerdrApi, HerdrError, PROTOCOL, PromptWait, Watch,
};
use factory_adapters::scope::{LeadScopes, ScopeEnd, SystemdScopes};
use factory_core::close::Closed;
use factory_core::duration;
use factory_core::event;
use factory_core::exit::Exit;
use factory_core::lead::{self, AgentStatus, LeadFacts, LeadState};
use factory_core::status;
use factory_core::wait::{Wait, WaitId, WaitOn, Waits};
use tokio::sync::watch;
use tokio::task::AbortHandle;
use tokio::time::Instant;

use crate::admission::Admission;
use crate::buildinfo;
use crate::clock;
use crate::close::{self, Checkout};
use crate::config;
use crate::ledger::{Ledger, Standing};
use crate::output::Failure;
use crate::paths::Paths;
use crate::protocol::{LeadList, LeadReport, OverRoom, SpawnParams, SpawnResult, WaitLeadResult};
use crate::spawn;
use crate::store::{LeadRow, MonitorChief, PendingRow, Store, WaitRow};
use crate::worktree_setup;

/// Lets go of the scope `unit` of the lead `name`, once nothing more is read of it: its holder
/// ends, and systemd removes it once nothing else runs in it.
fn let_go(scopes: &impl LeadScopes, name: &str, unit: Option<&str>) {
    let Some(unit) = unit else {
        return;
    };
    if let Err(e) = scopes.release(unit) {
        eprintln!(
            "factory: cannot let go of the scope {unit} of {name}: {e}; remove its hold file under XDG_RUNTIME_DIR, or it stays until the session ends"
        );
    }
}

/// Tells the owner, on the desktop, that systemd-oomd killed the lead `name` of `repo` under
/// sustained memory pressure, having seen it hold `peak_mb`.
fn tell_oomd_killed(desktop: &dyn Desktop, name: &str, repo: &str, peak_mb: Option<u64>) {
    let held = peak_mb.map_or_else(String::new, |peak| format!(" after it held {peak} MB"));
    let body = format!(
        "Memory pressure stayed high, so systemd-oomd killed {name} of {repo}{held}. \
         Its lead-end in the ledger says killed=oomd."
    );
    if let Err(e) = desktop.post(
        "factory",
        "critical",
        &format!("systemd-oomd killed {name}"),
        &body,
    ) {
        let why = match e {
            PostError::Missing => "notify-send is not installed".to_owned(),
            PostError::Failed(why) => one_line(&why),
        };
        eprintln!(
            "factory: cannot tell the owner systemd-oomd killed {name}: {why}; its lead-end in the ledger says killed=oomd"
        );
    }
}

/// `text` on one line: its words, each run of whitespace one space.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Marks the lead `name` of `repo` ended in the database, and pending when its end, as the ledger
/// holds it, left its branch so.
fn mark_ended(store: &Store, name: &str, repo: &str, standing: &Standing) {
    let marked = if standing.pended {
        store.lead_ended_pending(name, repo, standing.starts)
    } else {
        store.lead_ended(name, repo)
    };
    if let Err(e) = marked {
        eprintln!(
            "factory: cannot mark {name} ended in the database: {e}; check FACTORY_STATE, the next start tries again"
        );
    }
}

/// How long a lead's scope may take to finish ending before its end is written: systemd learns
/// its last process went a moment after herdr does.
const SCOPE_END_PATIENCE: Duration = Duration::from_secs(10);
/// How often systemd is asked again meanwhile.
const SCOPE_END_EVERY: Duration = Duration::from_millis(250);
/// How long a systemd that can't be asked is asked again before the end is written without
/// knowing whether systemd-oomd killed it; a daemon that stops meanwhile leaves it for the next.
const SCOPE_ASK_PATIENCE: Duration = Duration::from_secs(120);
/// How often it is asked again meanwhile.
const SCOPE_ASK_EVERY: Duration = Duration::from_secs(2);

/// How often the running leads' peaks are read.
const PEAK_EVERY: Duration = Duration::from_secs(10);

/// How long a wait the last daemon held stays registered for its CLI to come back for it.
const UNCLAIMED_GRACE: Duration = Duration::from_secs(60);

/// How many of a pane's last lines a blocked or asking lead shows.
const SCREEN_LINES: usize = 10;
/// How many lines are read to find them: the blank rows below a prompt don't count.
const READ_LINES: u32 = 60;

pub struct Leads<H: HerdrApi = Herdr> {
    herdr: H,
    paths: Paths,
    ledger: Arc<Ledger>,
    /// What a restart must not lose: the leads spawned whose end is not in the ledger yet.
    store: Mutex<Store>,
    inner: Mutex<Inner>,
    /// Held while the picture is rebuilt from herdr, so one rebuild runs at a time.
    turn: tokio::sync::Mutex<()>,
    /// Held while a finished lead is closed: one at a time, since two in one repository would
    /// trip over each other's git locks.
    closing: tokio::sync::Mutex<()>,
    /// Bumped on every change to the picture; waits wake on it.
    changed: watch::Sender<u64>,
    /// Set once the daemon stops: the waits it holds stay in the database for the next one.
    stopping: AtomicBool,
    /// The leads' systemd scopes.
    scopes: SystemdScopes,
}

struct Inner {
    /// Why lead commands can't be answered; none while the subscription runs.
    down: Option<String>,
    /// Every lead seen since the daemon started, by agent name.
    leads: BTreeMap<String, Lead>,
    waits: Waits,
    /// The registered waits the database keeps, by their row.
    rows: BTreeMap<i64, WaitId>,
    /// The rows the last daemon held that no CLI has come back for yet.
    unclaimed: BTreeSet<i64>,
    /// The panes the live subscription watches.
    watched: BTreeSet<String>,
    /// The task reading the live subscription, and its generation.
    follower: Option<(u64, AbortHandle)>,
    generation: u64,
    /// The leads this daemon spawned that have not finished, by agent name: each gets one
    /// `lead-end` event when it does.
    unfinished: BTreeMap<String, Unfinished>,
    /// The leads the last daemon left whose standing the ledger could not yet be read for.
    unread: BTreeMap<String, Inherited>,
    /// The specs a spawn is starting a lead on, by repo and spec number: the lead and its branch.
    spawning: BTreeMap<(String, u64), (String, String)>,
    /// The chief of staff the context steward watches, if it watches one.
    chief: Option<Chief>,
}

/// The chief of staff's session: the one that started the context steward.
struct Chief {
    /// The pane and session it registered with. Another session in the pane later is not the
    /// chief of staff.
    registered: MonitorChief,
    /// None until a listing has it.
    lead: Option<Lead>,
}

impl Chief {
    /// Whether the agent in its pane now is the session that registered.
    fn registered(&self, lead: &Lead) -> bool {
        lead.session
            .as_ref()
            .is_some_and(|session| session.value == self.registered.session)
    }
}

/// The name the context steward gives the chief of staff; no lead can have it.
pub const CHIEF: &str = "chief";

/// The leads of `repo` that run or whose end is not read yet, each with the branch it works on
/// when that is known.
fn running_in(inner: &Inner, repo: &str) -> Vec<(String, Option<String>)> {
    live(inner)
        .filter(|(_, lead_repo, _)| *lead_repo == repo)
        .map(|(name, _, checkout)| {
            let on = checkout.as_ref().map(|checkout| checkout.branch.clone());
            (name.clone(), on)
        })
        .collect()
}

/// Each lead that runs or whose end is not read yet, as its name, repo and checkout.
fn live(inner: &Inner) -> impl Iterator<Item = (&String, &str, &Option<Checkout>)> {
    let unfinished = inner
        .unfinished
        .iter()
        .map(|(name, lead)| (name, lead.repo.as_str(), &lead.checkout));
    let unread = inner
        .unread
        .iter()
        .map(|(name, lead)| (name, lead.repo.as_str(), &lead.checkout));
    unfinished.chain(unread)
}

/// A spawn's hold on its spec: let go when it drops.
struct SpecClaim<H: HerdrApi> {
    leads: Arc<Leads<H>>,
    key: (String, u64),
}

impl<H: HerdrApi> Drop for SpecClaim<H> {
    fn drop(&mut self) {
        self.leads.lock().spawning.remove(&self.key);
    }
}

/// A lead the last daemon kept as running, before the ledger says whether it still owes its end.
struct Inherited {
    repo: String,
    report: PathBuf,
    checkout: Option<Checkout>,
    /// The parts of it an earlier daemon set out to remove.
    closing: Closed,
    /// The systemd scope it runs in; none for one that runs in none.
    scope: Option<String>,
    /// The most memory its scope was seen to hold, in MB; none before any was.
    peak_mb: Option<u64>,
}

impl Inherited {
    /// What lead `name` owes, as the ledger says: its end, or (none) nothing, and then whether
    /// its end left its branch pending.
    fn standing(
        &self,
        ledger: &Ledger,
        name: &str,
    ) -> std::io::Result<Result<Unfinished, Standing>> {
        let standing = ledger.standing(&self.repo, lead::slug(name))?;
        Ok(if standing.owes {
            Ok(self.unfinished(standing.starts))
        } else {
            Err(standing)
        })
    }

    /// The record of this lead as the run `run` that still owes its end.
    fn unfinished(&self, run: usize) -> Unfinished {
        Unfinished {
            repo: self.repo.clone(),
            report: self.report.clone(),
            run,
            checkout: self.checkout.clone(),
            closing: self.closing,
            ended: close::Ended::default(),
            scope: self.scope.clone(),
            peak_mb: self.peak_mb,
        }
    }
}

struct Unfinished {
    repo: String,
    report: PathBuf,
    /// Which run of its slug this is, by the count of `lead-start` events in the ledger when it
    /// began: an end is written only for the run it belongs to.
    run: usize,
    /// What closing it would remove, once it finishes; none once that has been tried.
    checkout: Option<Checkout>,
    /// The parts of it an earlier daemon set out to remove.
    closing: Closed,
    /// What came of closing it, for its end to say.
    ended: close::Ended,
    /// The systemd scope it runs in (#224); none for one that runs in none.
    scope: Option<String>,
    /// The most memory its scope was seen to hold, in MB: read while it runs and once more as it
    /// ends, while the scope's holder keeps its cgroup, and kept in the database, since a restart
    /// must not lose it.
    peak_mb: Option<u64>,
}

struct Lead {
    pane: String,
    report: Option<PathBuf>,
    /// None once the agent or its pane is gone.
    agent: Option<AgentStatus>,
    cwd: Option<String>,
    session: Option<AgentSession>,
    /// When its agent's status last changed, as the daemon heard it.
    since: Instant,
    /// When its agent last turned busy, as the daemon heard it; none before it has.
    busy_at: Option<Instant>,
}

/// A lead that holds work (#265): where it works, its branch and its spec.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Holder {
    pub slug: String,
    /// The checkout of its repo, or its agent's working directory.
    pub dir: Option<PathBuf>,
    pub branch: Option<String>,
    /// Its spec as its `lead-start` named it.
    pub spec: Option<String>,
}

/// A lead as the context steward sees it.
#[derive(Clone, Debug)]
pub struct Seen {
    pub name: String,
    /// What a prompt to it names: a lead's name, or the chief of staff's pane.
    pub target: String,
    /// Whether it is the chief of staff, not a lead.
    pub chief: bool,
    /// None once the agent or its pane is gone.
    pub agent: Option<AgentStatus>,
    /// Whether a wait is registered in its pane.
    pub waiting: bool,
    /// Whether its final report is written.
    pub reported: bool,
    /// Whether it turned busy after its final report was written: a finished lead sent back
    /// to work, even if it went idle again since.
    pub back: bool,
    pub cwd: Option<String>,
    pub session: Option<AgentSession>,
    /// When its agent's status last changed, as the daemon heard it.
    pub since: Instant,
}

impl<H: HerdrApi> Leads<H> {
    pub fn new(
        paths: Paths,
        herdr: H,
        ledger: Arc<Ledger>,
        store: Store,
    ) -> Result<Arc<Leads<H>>, Failure> {
        let scopes = SystemdScopes::new(paths.runtime.join("scope-holds"));
        let running = store.leads_running().map_err(|e| {
            Failure::precondition(format!(
                "cannot read the running leads from the database: {e}; check FACTORY_STATE"
            ))
        })?;
        // The ledger says which still owe their end: a daemon that stopped between keeping a
        // lead and writing its start, or between writing its end and keeping that, owes none.
        // A ledger that can't be read leaves them unread, for each settlement to try again: the
        // daemon starts without it, and the lab never needs it.
        let mut unfinished = BTreeMap::new();
        let mut unread = BTreeMap::new();
        for LeadRow {
            name,
            repo,
            report,
            checkout,
            closing,
            scope,
            peak_mb,
        } in running
        {
            let lead = Inherited {
                repo,
                report: PathBuf::from(report),
                // One that can't be read is a lead that is never closed.
                checkout: checkout.and_then(|kept| serde_json::from_str(&kept).ok()),
                closing: closing.map_or_else(Closed::default, |kept| Closed::parse(&kept)),
                scope,
                peak_mb,
            };
            match lead.standing(&ledger, &name) {
                Ok(Ok(owed)) => {
                    unfinished.insert(name, owed);
                }
                Ok(Err(standing)) => {
                    mark_ended(&store, &name, &lead.repo, &standing);
                    let_go(&scopes, &name, lead.scope.as_deref());
                }
                Err(e) => {
                    if unread.is_empty() {
                        eprintln!(
                            "factory: cannot read {}: {e}; the leads the last daemon left are settled once it can be read",
                            ledger.path.display()
                        );
                    }
                    unread.insert(name, lead);
                }
            }
        }
        // A scope held for a lead no row keeps (a daemon that stopped between holding it and
        // keeping its lead) is let go: nothing will read its peak.
        let kept: Vec<&str> = unfinished
            .values()
            .filter_map(|lead: &Unfinished| lead.scope.as_deref())
            .chain(
                unread
                    .values()
                    .filter_map(|lead: &Inherited| lead.scope.as_deref()),
            )
            .collect();
        match scopes.held() {
            Ok(held) => {
                for unit in held.iter().filter(|unit| !kept.contains(&unit.as_str())) {
                    let_go(&scopes, "no lead", Some(unit));
                }
            }
            Err(e) => eprintln!(
                "factory: cannot list the held lead scopes: {e}; check XDG_RUNTIME_DIR, those of leads no longer kept stay held"
            ),
        }
        // The blocking waits the last daemon held, until their CLIs come back for them.
        let kept = store.waits().map_err(|e| {
            Failure::precondition(format!(
                "cannot read the waits from the database: {e}; check FACTORY_STATE"
            ))
        })?;
        let mut waits = Waits::default();
        let mut rows = BTreeMap::new();
        for row in &kept {
            let id = waits.register(Wait {
                waiter: row.waiter.clone(),
                on: row.on.clone(),
            });
            rows.insert(row.id, id);
        }
        let unclaimed = rows.keys().copied().collect();
        Ok(Arc::new(Leads {
            herdr,
            paths,
            ledger,
            store: Mutex::new(store),
            inner: Mutex::new(Inner {
                down: Some("herdr not checked yet".to_owned()),
                leads: BTreeMap::new(),
                waits,
                rows,
                unclaimed,
                watched: BTreeSet::new(),
                follower: None,
                generation: 0,
                unfinished,
                unread,
                spawning: BTreeMap::new(),
                chief: None,
            }),
            turn: tokio::sync::Mutex::new(()),
            closing: tokio::sync::Mutex::new(()),
            changed: watch::channel(0).0,
            stopping: AtomicBool::new(false),
            scopes,
        }))
    }

    /// Checks herdr at the daemon's start; a failure goes to the daemon's log, and each lead
    /// command checks again.
    pub async fn start(self: Arc<Self>) {
        tokio::spawn(Arc::clone(&self).settle_loop());
        tokio::spawn(Arc::clone(&self).settle_pending_loop());
        tokio::spawn(Arc::clone(&self).peak_loop());
        tokio::spawn(Arc::clone(&self).forget_unclaimed());
        if let Err(failure) = self.check().await {
            eprintln!("factory: {}", failure.message);
        }
    }

    /// Sends `text` to the lead `name` as a prompt, through herdr.
    pub async fn prompt(
        &self,
        name: &str,
        text: &str,
        wait: Option<&PromptWait>,
    ) -> Result<(), HerdrError> {
        self.herdr.prompt(name, text, wait).await
    }

    /// Whether `target`, what [`Seen::target`] names (a lead's name, or the chief of staff's
    /// pane), has a wait registered in its pane now.
    pub fn waiting(&self, target: &str) -> bool {
        self.waiting_on(target).is_some()
    }

    /// What `target`, as [`Leads::waiting`] names it, waits on now; none without a wait.
    pub fn waiting_on(&self, target: &str) -> Option<String> {
        let inner = self.lock();
        let pane = inner
            .leads
            .get(target)
            .map_or(target, |lead| lead.pane.as_str());
        inner.waits.waiting_on(pane).map(ToString::to_string)
    }

    /// Follows `chief`, the chief of staff, beside the leads, or none: its status, its session and
    /// its waits, as [`Leads::seen`] gives them, while the session in its pane is the one it
    /// registered as. Once the link to herdr is up, it is listed again before this returns, so
    /// its pane is subscribed to.
    pub async fn set_chief(self: &Arc<Self>, chief: Option<MonitorChief>) {
        {
            let mut inner = self.lock();
            if inner.chief.as_ref().map(|chief| &chief.registered) == chief.as_ref() {
                return;
            }
            inner.chief = chief.map(|registered| Chief {
                registered,
                lead: None,
            });
        }
        self.bump();
        Arc::clone(self).refresh().await;
    }

    /// The session herdr names in `pane` now, which a chief of staff registering there is pinned
    /// to; none fails, as whoever is in the pane later could pass for it.
    pub async fn session_in(&self, pane: &str) -> Result<String, Failure> {
        let agents = self.herdr.agents().await.map_err(|e| self.fail(&e))?;
        agents
            .into_iter()
            .find(|agent| agent.pane_id == pane)
            .and_then(|agent| agent.agent_session)
            .map(|session| session.value)
            .ok_or_else(|| {
                Failure::precondition(format!(
                    "herdr names no session in pane {pane} to pin the chief of staff to; \
                     retry once herdr shows its agent, or with HERDR_PANE_ID unset to watch the leads alone"
                ))
            })
    }

    /// The leads that hold work, as the Docket counts it (#265): each one this daemon or the last
    /// started that runs or waits on the owner, with where it works and its spec as its
    /// `lead-start` named it. A finished or dead lead holds nothing.
    pub fn holders(&self) -> Vec<Holder> {
        let found: Vec<(String, String, Option<Checkout>, Option<String>)> = {
            let inner = self.lock();
            live(&inner)
                .filter_map(|(name, repo, checkout)| {
                    let lead = inner.leads.get(name)?;
                    let kind = state_of(&inner, lead).kind();
                    matches!(kind, "working" | "waiting" | "asking" | "blocked").then(|| {
                        (
                            name.clone(),
                            repo.to_owned(),
                            checkout.clone(),
                            lead.cwd.clone(),
                        )
                    })
                })
                .collect()
        };
        // The ledger is read unlocked, as a spawn's claim reads it.
        found
            .into_iter()
            .map(|(name, repo, checkout, cwd)| {
                let slug = lead::slug(&name).to_owned();
                let start = self.ledger.last_start(&repo, &slug).ok().flatten();
                let field = |key: &str| {
                    start
                        .as_ref()
                        .and_then(|start| start.get(key))
                        .and_then(serde_json::Value::as_str)
                        .filter(|value| !value.is_empty())
                        .map(str::to_owned)
                };
                Holder {
                    dir: checkout
                        .as_ref()
                        .map(|checkout| checkout.repo.clone())
                        .or_else(|| cwd.map(PathBuf::from)),
                    branch: checkout
                        .map(|checkout| checkout.branch)
                        .or_else(|| field("branch")),
                    spec: field("spec"),
                    slug,
                }
            })
            .collect()
    }

    /// Every lead seen since the daemon started, or none while the link to herdr is down.
    pub fn seen(&self) -> Option<Vec<Seen>> {
        let inner = self.lock();
        if inner.down.is_some() {
            return None;
        }
        let chief = inner.chief.as_ref().and_then(|chief| {
            let lead = chief.lead.as_ref().filter(|lead| chief.registered(lead))?;
            Some(Seen {
                name: CHIEF.to_owned(),
                target: chief.registered.pane.clone(),
                chief: true,
                agent: lead.agent,
                waiting: inner.waits.waiting_on(&chief.registered.pane).is_some(),
                reported: false,
                back: false,
                cwd: lead.cwd.clone(),
                session: lead.session.clone(),
                since: lead.since,
            })
        });
        let seen = inner
            .leads
            .iter()
            .map(|(name, lead)| Seen {
                name: name.clone(),
                target: name.clone(),
                chief: false,
                agent: lead.agent,
                waiting: inner.waits.waiting_on(&lead.pane).is_some(),
                reported: lead.report.as_deref().is_some_and(reported),
                back: lead
                    .report
                    .as_deref()
                    .zip(lead.busy_at)
                    .is_some_and(|(path, busy_at)| written_before(path, busy_at)),
                cwd: lead.cwd.clone(),
                session: lead.session.clone(),
                since: lead.since,
            })
            .chain(chief)
            .collect();
        Some(seen)
    }

    /// What `factory status` shows of the leads, from the picture alone: the reason the link to
    /// herdr is down, if it is, and every lead seen. Unlike [`Leads::list`] it asks herdr for
    /// nothing, not even to bring a link that is down back up.
    pub fn picture(&self) -> (Option<String>, Vec<LeadReport>) {
        let inner = self.lock();
        let leads = inner
            .leads
            .iter()
            .map(|(name, lead)| report(name, lead, &state_of(&inner, lead)))
            .collect();
        (inner.down.clone(), leads)
    }

    /// Every registered wait, oldest first, with the lead in the pane that registered it.
    pub fn registered(&self) -> Vec<status::Wait> {
        let inner = self.lock();
        inner
            .waits
            .all()
            .map(|wait| {
                let lead = wait.waiter.as_deref().and_then(|pane| {
                    inner
                        .leads
                        .iter()
                        .find(|(_, lead)| lead.pane == pane)
                        .map(|(name, _)| name.clone())
                });
                let (kind, on) = wait.on.parts();
                status::Wait {
                    pane: wait.waiter.clone(),
                    lead,
                    kind: kind.to_owned(),
                    on,
                }
            })
            .collect()
    }

    /// Ticks on every change to the picture.
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    /// Lists herdr's agents again in the background, as when one may have started a new session.
    pub fn relist(self: &Arc<Self>) {
        tokio::spawn(Arc::clone(self).refresh());
    }

    /// Starts a lead in a new herdr workspace, writes its `lead-start` event and keeps watch
    /// for its end. Nothing is asked of herdr until it is known to be there, nor until
    /// `admission` lets the lead in: refused with exit 75 when room less its learned need would
    /// fall below the host floor (#225).
    pub async fn spawn(
        self: &Arc<Self>,
        params: SpawnParams,
        admission: &Arc<Admission>,
    ) -> Result<SpawnResult, Failure> {
        let name = lead::lead_name(&params.lead).map_err(|e| Failure::usage(e.to_string()))?;
        self.check().await?;
        let slug = lead::slug(&name);
        let spec = params.spec_lead.as_ref();
        let branch = spec.map_or_else(|| lead::branch(slug).to_owned(), |spec| spec.branch.clone());
        let worktree = spec.and_then(|spec| spec.worktree.as_deref());
        // Held until the spawn ends, so a second spawn on the spec meanwhile is refused too.
        let _claim = match spec {
            Some(spec) => Some(self.claim_spec(&params.repo_name, spec.number, &name, &branch)?),
            None => None,
        };
        if let Some(refused) = spec.and_then(|spec| spec.refused.as_ref()) {
            let exit = Exit::from_code(refused.exit).unwrap_or(Exit::Precondition);
            return Err(Failure::new(exit, refused.message.clone()));
        }
        // Promised its need from here: a spawn that fails gives it back as the ticket drops.
        let (admitted, verdict) = {
            let (admission, repo, force) = (
                Arc::clone(admission),
                params.repo_name.clone(),
                params.force,
            );
            tokio::task::spawn_blocking(move || admission.admit(&repo, force))
                .await
                .map_err(|e| {
                    Failure::precondition(format!(
                        "admitting {name} failed in the daemon: {e}; retry"
                    ))
                })??
        };
        // What a lead let in over room by --force overrode (#298); none for one that fit.
        let over_room = (!verdict.admitted).then_some(OverRoom {
            room_mb: verdict.room.free_mb,
            need_mb: verdict.need_mb,
            floor_mb: verdict.floor_mb,
        });
        if let Some(worktree) = worktree {
            self.make_way(Path::new(worktree), &branch).await?;
        }
        let report = self.paths.lead_report(&params.repo_name, slug);
        // A report left by an earlier lead of this name would read as this one finished.
        prepare(&report)?;
        let brief = lead::brief(slug, &branch, &report.to_string_lossy(), params.attended);
        let brief = match over_room {
            Some(_) => format!("{brief} {}", lead::OVER_ROOM_NOTE),
            None => brief,
        };
        let brief_path = PathBuf::from(lead::brief_of(&report.to_string_lossy()));
        write_brief(&brief_path, &brief)?;
        let prompt = lead::prompt(&params.skill, &params.spec, &brief_path.to_string_lossy());
        let plan = spawn::Plan {
            name: &name,
            repo: Path::new(&params.repo_path),
            branch: &branch,
            base: &params.base,
            worktree,
            label: slug,
            claude_args: &params.claude_args,
            prompt: &prompt,
            pause: Duration::from_millis(params.retry_pause_ms),
            busy_for: lead::BUSY_TIMEOUT,
        };
        // Where the branch will be cut, read before anyone can commit to it: where it is now,
        // for a spec branch that is already there.
        let cut = {
            let repo = PathBuf::from(&params.repo_path);
            let base = params.base.clone();
            let own = format!("refs/heads/{branch}");
            tokio::task::spawn_blocking(move || {
                let git = GitRepo::at(&repo);
                match git.commit(&own) {
                    Ok(Some(start)) => Ok(Some(start)),
                    _ => git.commit(&base),
                }
            })
            .await
            .ok()
            .and_then(|commit| commit.ok().flatten())
        };
        // Named and held before anything is opened: a name that can't be kept unique, or a scope
        // that can't be held until its peak is read, fails the spawn.
        let unit = self.scope_unit(&params.repo_name, slug)?;
        self.scopes.hold(&unit).map_err(|e| {
            Failure::precondition(format!(
                "cannot hold the scope {unit} of {name} for its peak: {e}; check XDG_RUNTIME_DIR, then retry"
            ))
        })?;
        let mut setup = None;
        let mut scope = None;
        let started = match spawn::open(&self.herdr, &plan).await {
            Err(failed) => Err(failed),
            Ok(made) => {
                // Only a worktree cut for this lead is readied: one opened is someone's already.
                if worktree.is_none() {
                    setup = worktree_setup::run(
                        PathBuf::from(&made.path),
                        params.setup.clone(),
                        report.with_extension("setup.log"),
                    )
                    .await;
                }
                // The brief written before the setup ran gets its note; should that write fail,
                // the lead still starts on the brief it has, and the daemon's log says why.
                if let Some(failed) = setup.as_ref().filter(|setup| setup.failed()) {
                    let noted =
                        format!("{brief} {}", lead::setup_note(&failed.command, &failed.log));
                    if let Err(failure) = write_brief(&brief_path, &noted) {
                        eprintln!("factory: {}", failure.message);
                    }
                }
                match spawn::scope(&self.herdr, &self.scopes, &name, &made, &unit).await {
                    Err(failed) => Err(failed),
                    Ok(()) => {
                        scope = Some(unit.clone());
                        spawn::launch(&self.herdr, &plan, made).await
                    }
                }
            }
        };
        if started.is_err() {
            // A failed start began no lead: nothing more is read of the scope it held.
            let_go(&self.scopes, &name, Some(&unit));
        }
        let setup_outcome = setup
            .as_ref()
            .map_or("none", |setup| setup.outcome.as_str());
        let (outcome, reason, stalls, busy_retries) = match &started {
            Ok(started) => ("ok", "", started.stalls, started.busy_retries),
            Err(failed) => (
                "error",
                failed.message.as_str(),
                failed.stalls,
                failed.busy_retries,
            ),
        };
        let pairs = [
            ("repo", params.repo_name.as_str()),
            ("slug", slug),
            ("spec", params.spec.as_str()),
            ("skill", params.skill.as_str()),
            ("base", params.base.as_str()),
            ("branch", branch.as_str()),
            ("outcome", outcome),
            ("reason", reason),
            ("stalls", &stalls.to_string()),
            ("busy_retries", &busy_retries.to_string()),
            ("model", params.model.as_str()),
            ("effort", params.effort.as_str()),
            ("attended", &params.attended.to_string()),
            ("forced", &over_room.is_some().to_string()),
            ("setup", setup_outcome),
            ("scope", scope.as_deref().unwrap_or_default()),
            ("build", buildinfo::BUILD),
        ]
        .map(|(key, value)| format!("{key}={value}"));
        let overrode = over_room.as_ref().map_or_else(Vec::new, |over| {
            vec![
                format!("room_mb={}", over.room_mb),
                format!("need_mb={}", over.need_mb),
                format!("floor_mb={}", over.floor_mb),
            ]
        });
        let pairs: Vec<String> = pairs.into_iter().chain(overrode).collect();
        let event = event::Event::from_args("lead-start", &pairs, params.session.as_deref())
            .map_err(|e| Failure::usage(e.to_string()))?;
        let unwritten = |e: std::io::Error| {
            Failure::precondition(format!(
                "cannot append to {}: {e}; check the disk and FACTORY_STATE",
                self.ledger.path.display()
            ))
        };
        let started = match started {
            Ok(started) => started,
            Err(failed) => {
                // A failed start began no lead: it is logged, but no run owes an end for it.
                self.ledger.append(&event).map_err(unwritten)?;
                return Err(Failure::precondition(failed.message));
            }
        };
        // The lead runs, whatever becomes of its bookkeeping: its need stays promised.
        admitted.started();
        let checkout = cut.map(|start| Checkout {
            repo: PathBuf::from(&params.repo_path),
            base: params.base.clone(),
            branch: branch.clone(),
            worktree: PathBuf::from(&started.worktree),
            workspace: started.workspace.clone(),
            start,
        });
        // Kept before the event is written: a daemon that stops after it still owes the end,
        // and one that stops before it owes none, which the ledger shows on restart. Kept under
        // the ledger's lock, so an earlier run's settlement cannot mark this one's row ended.
        let run = self
            .ledger
            .append_start(&params.repo_name, slug, &event, || {
                self.keep(
                    &name,
                    &params.repo_name,
                    &report,
                    checkout.as_ref(),
                    scope.as_deref(),
                );
            })
            .map_err(unwritten)?;
        {
            // The workspace is new: list herdr again so its pane is watched.
            let _turn = self.turn.lock().await;
            if let Err(failure) = self.rebuild().await {
                eprintln!("factory: {}", failure.message);
            }
        }
        // Settled only once the picture has the lead: before, it would read as gone.
        self.lock().unfinished.insert(
            name.clone(),
            Unfinished {
                repo: params.repo_name.clone(),
                report: report.clone(),
                run,
                checkout,
                closing: Closed::default(),
                ended: close::Ended::default(),
                scope,
                peak_mb: None,
            },
        );
        self.bump();
        Ok(SpawnResult {
            lead: name,
            workspace: started.workspace,
            branch,
            worktree: started.worktree,
            report: report.to_string_lossy().into_owned(),
            setup,
            forced: over_room.is_some(),
            over_room,
        })
    }

    /// Claims spec `number` of `repo` for the lead `name` on `branch` until the claim drops:
    /// refused, with exit 75, while another lead runs on it or is being spawned on it. A running
    /// lead is on the spec when its branch is the spec's, or, when its branch is no spec branch
    /// (one spawned before spec branches) or is not known, when its `lead-start` named the spec.
    fn claim_spec(
        self: &Arc<Self>,
        repo: &str,
        number: u64,
        name: &str,
        branch: &str,
    ) -> Result<SpecClaim<H>, Failure> {
        let prefix = lead::spec_prefix(number);
        let key = (repo.to_owned(), number);
        let busy = |other: &str, on: &str| {
            Failure::new(
                Exit::Busy,
                format!(
                    "{other} already works spec #{number} on {on} in {repo}; wait for it with factory wait lead {}, then spawn again",
                    lead::slug(other)
                ),
            )
        };
        let mut running = {
            let inner = self.lock();
            if let Some((other, on)) = inner.spawning.get(&key) {
                return Err(busy(other, on));
            }
            running_in(&inner, repo)
        };
        loop {
            // The ledger is read unlocked: a lead that registers meanwhile is checked next round.
            for (other, on) in &running {
                let on_spec = match on {
                    Some(on) if lead::is_spec_branch(on) => on.starts_with(&prefix),
                    _ => self.started_on_spec(repo, other, number),
                };
                if on_spec {
                    return Err(busy(other, on.as_deref().unwrap_or("its branch")));
                }
            }
            let mut inner = self.lock();
            if let Some((other, on)) = inner.spawning.get(&key) {
                return Err(busy(other, on));
            }
            let now = running_in(&inner, repo);
            if now != running {
                running = now;
                continue;
            }
            inner
                .spawning
                .insert(key.clone(), (name.to_owned(), branch.to_owned()));
            return Ok(SpecClaim {
                leads: Arc::clone(self),
                key,
            });
        }
    }

    /// Whether the latest start of the lead `name` of `repo` ran implement-spec on spec `number`;
    /// one the ledger can't say of counts as not.
    fn started_on_spec(&self, repo: &str, name: &str, number: u64) -> bool {
        let start = match self.ledger.last_start(repo, lead::slug(name)) {
            Ok(start) => start,
            Err(e) => {
                eprintln!("factory: cannot read the ledger for {name}'s spec: {e}");
                None
            }
        };
        start.is_some_and(|start| {
            let field = |key: &str| start.get(key).and_then(serde_json::Value::as_str);
            field("skill") == Some(lead::SPEC_SKILL)
                && field("spec").and_then(lead::spec_number) == Some(number)
        })
    }

    /// Closes each herdr workspace open on the worktree at `path`, which has `branch` checked
    /// out, so that a new lead's can open there: only a finished lead's, one with a lead in it and
    /// whose agents are all leads that neither run nor are busy. Any other, a person's among them,
    /// is refused, and every one left open.
    async fn make_way(&self, path: &Path, branch: &str) -> Result<(), Failure> {
        let said =
            |e: HerdrError| Failure::precondition(format!("herdr: {e}; check herdr, then retry"));
        let here = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let on_it = |checkout: &str| {
            let checkout = Path::new(checkout);
            checkout == path || std::fs::canonicalize(checkout).is_ok_and(|real| real == here)
        };
        let open: Vec<String> = self
            .herdr
            .workspaces()
            .await
            .map_err(said)?
            .into_iter()
            .filter(|workspace| {
                workspace
                    .worktree
                    .as_ref()
                    .is_some_and(|worktree| on_it(&worktree.checkout_path))
            })
            .map(|workspace| workspace.workspace_id)
            .collect();
        if open.is_empty() {
            return Ok(());
        }
        let agents = self.herdr.agents().await.map_err(said)?;
        for workspace in &open {
            let inside: Vec<&Agent> = agents
                .iter()
                .filter(|agent| agent.workspace_id == *workspace && agent.agent.is_some())
                .collect();
            if inside.is_empty() {
                return Err(Failure::precondition(format!(
                    "{branch} is open in herdr workspace {workspace}, where no lead is; close that workspace, then spawn again"
                )));
            }
            let holder = inside.into_iter().find(|agent| {
                let name = agent.name.as_deref().unwrap_or_default();
                let settled = matches!(
                    AgentStatus::parse(&agent.agent_status),
                    AgentStatus::Idle | AgentStatus::Done
                );
                !is_lead(name) || !settled || self.lock().unfinished.contains_key(name)
            });
            if let Some(holder) = holder {
                let who = holder
                    .name
                    .clone()
                    .unwrap_or_else(|| format!("the agent in pane {}", holder.pane_id));
                return Err(Failure::precondition(format!(
                    "{branch} is open in herdr workspace {workspace}, where {who} works; close that workspace, then spawn again"
                )));
            }
        }
        for workspace in open {
            self.herdr.close_workspace(&workspace).await.map_err(said)?;
        }
        Ok(())
    }

    /// A name for a new lead scope of `slug` in `repo` that no scope has had: its stamp, kept in
    /// the database before it is handed out, is never handed out again, even by a later daemon
    /// whose clock went back, and one up now (of a database moved aside, say) is passed over.
    fn scope_unit(&self, repo: &str, slug: &str) -> Result<String, Failure> {
        loop {
            let now = u64::try_from(clock::lab_now_ms()).unwrap_or_default();
            let stamp = self.store().next_scope_stamp(now).map_err(|e| {
                Failure::precondition(format!(
                    "cannot keep the stamp of a new lead scope in the database: {e}; check FACTORY_STATE, then retry"
                ))
            })?;
            let unit = lead::scope_unit(repo, slug, stamp);
            if !self.scopes.is_up(&unit) {
                return Ok(unit);
            }
        }
    }

    /// Reads, every [`PEAK_EVERY`], the peak of each running lead's scope.
    async fn peak_loop(self: Arc<Self>) {
        loop {
            tokio::time::sleep(PEAK_EVERY).await;
            self.measure();
        }
    }

    /// Reads the peak of each running lead's scope, and keeps each that grew, here and in the
    /// database: once the lead's last process ends its cgroup is gone, and a restart must not
    /// lose what was read.
    fn measure(&self) {
        let scoped: Vec<(String, String, String, Option<u64>)> = self
            .lock()
            .unfinished
            .iter()
            .filter_map(|(name, lead)| {
                let scope = lead.scope.clone()?;
                Some((name.clone(), lead.repo.clone(), scope, lead.peak_mb))
            })
            .collect();
        for (name, repo, scope, known) in scoped {
            let Some(peak) = self.scopes.peak_mb(&scope) else {
                continue;
            };
            if known.is_some_and(|known| known >= peak) {
                continue;
            }
            // Kept in the database first: one that can't be is read again at the next look.
            if let Err(e) = self.store().lead_peak(&name, &repo, &scope, peak) {
                eprintln!(
                    "factory: cannot keep the peak of {name} in the database: {e}; check FACTORY_STATE, it is kept at the next look"
                );
                continue;
            }
            if let Some(lead) = self
                .lock()
                .unfinished
                .get_mut(&name)
                .filter(|lead| lead.scope.as_deref() == Some(scope.as_str()))
            {
                lead.peak_mb = Some(lead.peak_mb.map_or(peak, |was| was.max(peak)));
            }
        }
    }

    /// Keeps `name` in the database as running, so a restarted daemon still owes its end.
    fn keep(
        &self,
        name: &str,
        repo: &str,
        report: &Path,
        checkout: Option<&Checkout>,
        scope: Option<&str>,
    ) {
        let checkout = checkout.and_then(|checkout| serde_json::to_string(checkout).ok());
        let kept = self.store().lead_started(
            name,
            repo,
            &report.to_string_lossy(),
            checkout.as_deref(),
            scope,
        );
        if let Err(e) = kept {
            eprintln!(
                "factory: cannot keep {name} in the database: {e}; its end is lost on a restart"
            );
        }
    }

    /// Writes the `lead-end` of every spawned lead that has finished or died, once each, whenever the
    /// picture changes.
    async fn settle_loop(self: Arc<Self>) {
        let mut changes = self.changed.subscribe();
        loop {
            self.settle();
            if changes.changed().await.is_err() {
                return;
            }
        }
    }

    /// Asks origin again, at start and every `[lead] settle_every`, after the branch of each lead
    /// whose end said `pending=branch`: each look starts that long after the last one started,
    /// and is given up by then, so one that hangs does not hold up the next. The daemon's log
    /// says what the first look found, and what each later one settled.
    async fn settle_pending_loop(self: Arc<Self>) {
        let mut first = true;
        loop {
            let every = config::settle_every(&self.paths).unwrap_or_else(|failure| {
                let every = config::DEFAULT_SETTLE_EVERY;
                eprintln!(
                    "factory: {}; the pending branches are asked after every {}",
                    failure.message,
                    duration::show(every)
                );
                every
            });
            let started = Instant::now();
            let (settled, still) = self.settle_pending(started + every, every).await;
            if first || settled > 0 {
                eprintln!(
                    "factory: asked after the pending branches: {settled} settled, {still} still pending, asked again in {}",
                    duration::show(every)
                );
            }
            first = false;
            tokio::time::sleep_until(started + every).await;
        }
    }

    /// Writes the `lead-settled` of each lead whose branch its end left pending that `origin` can
    /// now say of, once each: the row stays pending until it is written. The leads are asked
    /// after side by side, each git call given at most `patience`, and an answer not in by
    /// `deadline` counts as none. How many were settled, and how many are still pending.
    async fn settle_pending(
        self: &Arc<Self>,
        deadline: Instant,
        patience: Duration,
    ) -> (usize, usize) {
        let pending = match self.store().leads_pending() {
            Ok(pending) => pending,
            Err(e) => {
                eprintln!(
                    "factory: cannot read the pending branches from the database: {e}; check FACTORY_STATE, they are asked after again at the next start"
                );
                return (0, 0);
            }
        };
        let mut asked = tokio::task::JoinSet::new();
        let mut still = 0;
        for row in pending {
            let Ok(checkout) = serde_json::from_str::<Checkout>(&row.checkout) else {
                eprintln!(
                    "factory: cannot read the checkout of {} in the database; its branch stays pending, so check it by hand with git branch --list and git ls-remote origin",
                    row.name
                );
                still += 1;
                continue;
            };
            asked.spawn(async move {
                let answer = tokio::time::timeout_at(deadline, close::settle(checkout, patience));
                (answer.await.unwrap_or(close::Settled::Still), row)
            });
        }
        let mut settled = 0;
        while let Some(answer) = asked.join_next().await {
            let Ok((answer, row)) = answer else {
                still += 1;
                continue;
            };
            let kept = match answer {
                close::Settled::Still => {
                    still += 1;
                    continue;
                }
                close::Settled::Closed => None,
                close::Settled::Here => Some(self.back_here(&row)),
                close::Settled::Kept(kept) => Some(kept),
            };
            self.write_settled(&row, kept);
            settled += 1;
        }
        (settled, still)
    }

    /// Why the branch of `row`'s run, here again, is kept: a later run of its lead, which has the
    /// same branch, is the one to close it, and otherwise it is to be deleted by hand.
    fn back_here(&self, row: &PendingRow) -> close::Kept {
        let respawned = self
            .ledger
            .standing(&row.repo, lead::slug(&row.name))
            .is_ok_and(|standing| standing.starts > row.run);
        if respawned {
            close::Kept {
                part: "branch",
                why: "a later run of the lead has it, and closes it as its own".to_owned(),
            }
        } else {
            close::kept_back("it is back here")
        }
    }

    /// Writes the `lead-settled` of the lead of `row`: its branch closed, or kept and why.
    fn write_settled(&self, row: &PendingRow, kept: Option<close::Kept>) {
        let PendingRow {
            name, repo, run, ..
        } = row;
        let mut pairs = vec![
            format!("repo={repo}"),
            format!("slug={}", lead::slug(name)),
            format!("run={run}"),
        ];
        match kept {
            None => pairs.push("closed=branch".to_owned()),
            Some(kept) => {
                pairs.push(format!("kept={}", kept.part));
                pairs.push(format!("why={}", kept.why));
            }
        }
        let mark = || {
            if let Err(e) = self.store().lead_settled(name, repo, *run) {
                eprintln!(
                    "factory: cannot mark {name} settled in the database: {e}; check FACTORY_STATE, it is marked at the next look"
                );
            }
        };
        let landed = event::Event::from_args("lead-settled", &pairs, None)
            .map_err(|e| e.to_string())
            .and_then(|event| {
                self.ledger
                    .append_settled(repo, lead::slug(name), *run, &event, mark)
                    .map_err(|e| e.to_string())
            });
        if let Err(e) = landed {
            eprintln!(
                "factory: cannot write the lead-settled of {name}: {e}; check the ledger's folder, it is written at the next look"
            );
        }
    }

    /// Reads the ledger again for the leads the last daemon left that it could not be read for.
    fn reread(&self) {
        let unread = std::mem::take(&mut self.lock().unread);
        let mut still = BTreeMap::new();
        for (name, lead) in unread {
            // A lead that owes nothing is marked ended under the ledger's lock, as a settlement
            // is: a respawn of its name keeps its own row under that lock too.
            let read = self
                .ledger
                .with_standing(&lead.repo, lead::slug(&name), |standing| {
                    if standing.owes {
                        return Some(lead.unfinished(standing.starts));
                    }
                    let store = self
                        .store
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    mark_ended(&store, &name, &lead.repo, &standing);
                    let_go(&self.scopes, &name, lead.scope.as_deref());
                    None
                });
            match read {
                // A respawn of the name since has its own record, and settles this one's row.
                Ok(Some(owed)) => {
                    self.lock().unfinished.entry(name).or_insert(owed);
                }
                Ok(None) => {}
                Err(_) => {
                    still.insert(name, lead);
                }
            }
        }
        self.lock().unread.extend(still);
    }

    fn settle(self: &Arc<Self>) {
        self.reread();
        // Before any ends: closing one ends its scope, and its cgroup goes with the peak.
        self.measure();
        let done: Vec<(String, Unfinished, &'static str)> = {
            let mut inner = self.lock();
            if inner.down.is_some() {
                return;
            }
            let names: Vec<(String, &'static str)> = inner
                .unfinished
                .iter()
                .filter_map(|(name, lead)| {
                    ending(&inner, name, lead).map(|how| (name.clone(), how))
                })
                .collect();
            names
                .into_iter()
                .filter_map(|(name, how)| {
                    inner.unfinished.remove(&name).map(|lead| (name, lead, how))
                })
                .collect()
        };
        for (name, mut lead, how) in done {
            // One an earlier daemon had begun to close is asked after however it ends.
            let to_close = how == "finished" || lead.closing != Closed::default();
            match lead.checkout.take() {
                // Closing takes git, gh and herdr a while: the other leads don't wait for it.
                Some(checkout) if to_close => {
                    tokio::spawn(Arc::clone(self).close_then_end(name, lead, checkout, how));
                }
                // Any lead may have been killed for memory: systemd says so once its scope has
                // ended, which takes it a moment.
                _ if lead.scope.is_some() => {
                    tokio::spawn(Arc::clone(self).judge_then_end(name, lead, how));
                }
                _ => {
                    self.end(name, lead, how, false);
                }
            }
        }
    }

    /// Closes a finished lead, as far as is safe and unless `[lead] close_merged` is off, then
    /// writes its `lead-end`, which says what went. A daemon that stops in between still owes the
    /// end, and the next one closes what is left and says all that went. Of a lead an earlier
    /// daemon had begun to close that ends otherwise, nothing more is removed.
    async fn close_then_end(
        self: Arc<Self>,
        name: String,
        mut lead: Unfinished,
        checkout: Checkout,
        how: &'static str,
    ) {
        {
            let _turn = self.closing.lock().await;
            // One whose end is logged already, or that was spawned again, is left as it is.
            let owes = self
                .ledger
                .standing(&lead.repo, lead::slug(&name))
                .is_ok_and(|standing| standing.owes && standing.starts == lead.run);
            if owes {
                let remove = how == "finished"
                    && config::close_merged(&self.paths).unwrap_or_else(|failure| {
                        eprintln!("factory: kept {name} open: {}", failure.message);
                        false
                    });
                let keep = self.keeper(&name, &lead);
                lead.ended =
                    close::close(&self.herdr, &name, &checkout, remove, lead.closing, keep).await;
            }
        }
        self.judge_then_end(name, lead, how).await;
    }

    /// Asks systemd how the scope of the lead `name` ended, giving it [`SCOPE_END_PATIENCE`] to
    /// finish ending, and a systemd that can't be asked [`SCOPE_ASK_PATIENCE`], then writes its
    /// `lead-end`: one systemd-oomd killed says so (#227), and the owner is told once, when that
    /// end is the one written. A failed scope is forgotten once its end is in.
    async fn judge_then_end(self: Arc<Self>, name: String, lead: Unfinished, how: &'static str) {
        let Some(unit) = lead.scope.clone() else {
            self.end(name, lead, how, false);
            return;
        };
        let began = Instant::now();
        let ended = loop {
            let leads = Arc::clone(&self);
            let asked = unit.clone();
            let ended = tokio::task::spawn_blocking(move || leads.scopes.ended(&asked))
                .await
                .unwrap_or(ScopeEnd::Unknown);
            let (patience, every) = match ended {
                ScopeEnd::Ending => (SCOPE_END_PATIENCE, SCOPE_END_EVERY),
                ScopeEnd::Unknown => (SCOPE_ASK_PATIENCE, SCOPE_ASK_EVERY),
                ScopeEnd::Ended { .. } => break ended,
            };
            if began.elapsed() >= patience {
                if ended == ScopeEnd::Unknown {
                    eprintln!(
                        "factory: systemd never said how the scope {unit} of {name} ended; its lead-end says nothing of systemd-oomd: check `systemctl --user show {unit}`"
                    );
                }
                break ended;
            }
            tokio::time::sleep(every).await;
        };
        let repo = lead.repo.clone();
        let peak = lead.peak_mb;
        let Some(written) = self.end(name.clone(), lead, how, ended.oomd_killed()) else {
            return;
        };
        let leads = Arc::clone(&self);
        let told = tokio::task::spawn_blocking(move || {
            if written && ended.oomd_killed() {
                tell_oomd_killed(&NotifySend, &name, &repo, peak);
            }
            if ended.failed()
                && let Err(e) = leads.scopes.forget(&unit)
            {
                eprintln!(
                    "factory: cannot forget the failed scope {unit} of {name}: {}; run `systemctl --user reset-failed {unit}`",
                    one_line(&e.to_string())
                );
            }
        });
        let _ = told.await;
    }

    /// Keeps the parts of this run of `name` about to have been removed in its row, for as long as
    /// it owes its end. Written under the ledger's lock, so a respawn's row is left alone.
    fn keeper(self: &Arc<Self>, name: &str, lead: &Unfinished) -> close::Keep {
        let leads = Arc::clone(self);
        let (name, repo, run) = (name.to_owned(), lead.repo.clone(), lead.run);
        Arc::new(move |closing: Closed| {
            let Some(list) = closing.keep_list() else {
                return Ok(());
            };
            leads
                .ledger
                .with_standing(&repo, lead::slug(&name), |standing| {
                    if standing.owes && standing.starts == run {
                        leads.store().lead_closing(&name, &repo, &list)
                    } else {
                        Ok(())
                    }
                })
                .map_err(|e| e.to_string())?
                .map_err(|e| e.to_string())
        })
    }

    /// Writes the `lead-end` of the lead `name`: with `killed=oomd` when systemd-oomd killed its
    /// scope. Says, once the run has its end, whether this call wrote it; none when it could not
    /// be written and is tried again later.
    fn end(
        &self,
        name: String,
        mut lead: Unfinished,
        how: &str,
        oomd_killed: bool,
    ) -> Option<bool> {
        // The last read: its scope is held until its end is written, so the peak is all it ran.
        if let Some(peak) = lead
            .scope
            .as_deref()
            .and_then(|unit| self.scopes.peak_mb(unit))
        {
            lead.peak_mb = Some(lead.peak_mb.map_or(peak, |was| was.max(peak)));
        }
        let mut pairs = vec![
            format!("repo={}", lead.repo),
            format!("slug={}", lead::slug(&name)),
            format!("outcome={how}"),
        ];
        pairs.extend(
            lead.ended
                .closed
                .list()
                .map(|closed| format!("closed={closed}")),
        );
        pairs.extend(lead.ended.pending.then(|| "pending=branch".to_owned()));
        if let Some(kept) = &lead.ended.kept {
            pairs.push(format!("kept={}", kept.part));
            pairs.push(format!("why={}", kept.why));
        }
        if !lead.ended.tickets.is_empty() {
            pairs.push(format!("tickets={}", lead.ended.tickets.join(",")));
        }
        pairs.extend(lead.peak_mb.map(|peak| format!("peak_mb={peak}")));
        pairs.extend(oomd_killed.then(|| "killed=oomd".to_owned()));
        // A lead-end the ledger already holds, whoever logged it, is not written again. The row
        // is marked under the ledger's lock: a respawn keeps its own row under it too.
        let mark = |standing: Standing| mark_ended(&self.store(), &name, &lead.repo, &standing);
        let landed = event::Event::from_args("lead-end", &pairs, None)
            .map_err(|e| e.to_string())
            .and_then(|event| {
                self.ledger
                    .append_end(&lead.repo, lead::slug(&name), lead.run, &event, mark)
                    .map_err(|e| e.to_string())
            });
        // A newer run of this name has its own record to close: nothing is written for this one.
        match landed {
            // Its peak is in its end: the scope is let go.
            Ok(written) => {
                let_go(&self.scopes, &name, lead.scope.as_deref());
                Some(written)
            }
            Err(e) => {
                eprintln!("factory: cannot write the lead-end of {name}: {e}");
                // Tried again later, unless a respawn of this name has taken its place since.
                self.lock().unfinished.entry(name).or_insert(lead);
                None
            }
        }
    }

    pub async fn list(self: &Arc<Self>) -> Result<LeadList, Failure> {
        self.check().await?;
        let inner = self.lock();
        let leads = inner
            .leads
            .iter()
            .map(|(name, lead)| report(name, lead, &state_of(&inner, lead)))
            .collect();
        Ok(LeadList { leads })
    }

    pub async fn status(self: &Arc<Self>, name: &str) -> Result<LeadReport, Failure> {
        self.check().await?;
        self.known(name).await?;
        let (report, state) = self.look(name)?;
        Ok(self.with_screen(report, &state).await)
    }

    /// Fails unless herdr is reachable and has a lead named `name`.
    pub async fn find(self: &Arc<Self>, name: &str) -> Result<(), Failure> {
        self.check().await?;
        self.known(name).await
    }

    /// Where the lead `name` is: its pane and, when its repo is known, its report.
    pub fn whereabouts(&self, name: &str) -> Option<(String, Option<String>)> {
        self.lock().leads.get(name).map(|lead| {
            (
                lead.pane.clone(),
                lead.report
                    .as_ref()
                    .map(|path| path.to_string_lossy().into_owned()),
            )
        })
    }

    /// [`Leads::settled`] for a wait an earlier daemon may have held on the lead that was at
    /// `pane`, reporting to `report`: one herdr no longer has went while no daemon watched it,
    /// and answers as it ended, finished with its report written and dead without.
    pub async fn resettled(
        self: &Arc<Self>,
        name: &str,
        pane: Option<String>,
        report: Option<String>,
        deadline: Instant,
        limit: Duration,
    ) -> Result<WaitLeadResult, Failure> {
        self.check().await?;
        match self.known(name).await {
            Ok(()) => self.settled(name, deadline, limit).await,
            Err(failure) => match pane.filter(|_| self.gone(name)) {
                Some(pane) => Ok(left(name, pane, report)),
                None => Err(failure),
            },
        }
    }

    /// Whether herdr is reachable and the picture has no lead `name`.
    fn gone(&self, name: &str) -> bool {
        let inner = self.lock();
        inner.down.is_none() && !inner.leads.contains_key(name)
    }

    /// Answers once the lead settles, or fails at `deadline`, `limit` after the wait began.
    /// The caller registers the wait.
    pub async fn settled(
        self: &Arc<Self>,
        name: &str,
        deadline: Instant,
        limit: Duration,
    ) -> Result<WaitLeadResult, Failure> {
        let mut changes = self.changed.subscribe();
        let mut seen: Option<LeadReport> = None;
        loop {
            changes.borrow_and_update();
            let (report, state) = match self.look(name) {
                Ok(look) => look,
                // Its pane closed and the listing after dropped it before this look.
                Err(failure) => {
                    return match seen.filter(|_| self.gone(name)) {
                        Some(last) => Ok(left(name, last.pane, last.report)),
                        None => Err(failure),
                    };
                }
            };
            if let Some(exit) = state.wait_exit() {
                return Ok(WaitLeadResult {
                    lead: self.with_screen(report, &state).await,
                    exit: exit.code(),
                });
            }
            seen = Some(report);
            tokio::select! {
                _ = changes.changed() => {}
                () = tokio::time::sleep_until(deadline) => {
                    return Err(Failure::new(
                        Exit::Timeout,
                        format!(
                            "{name} is still {} after {}; wait again, or see factory lead status {}",
                            state.kind(),
                            duration::show(limit),
                            lead::slug(name),
                        ),
                    ));
                }
            }
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn bump(&self) {
        self.changed.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// Brings the link up unless it is: checks herdr's protocol, then rebuilds the picture.
    /// Brings the link to herdr up, or says why it can't.
    pub async fn check(self: &Arc<Self>) -> Result<(), Failure> {
        if self.lock().down.is_none() {
            return Ok(());
        }
        let _turn = self.turn.lock().await;
        if self.lock().down.is_none() {
            return Ok(());
        }
        let pong = self.herdr.ping().await.map_err(|e| self.fail(&e))?;
        if pong.protocol != PROTOCOL {
            let failure = Failure::precondition(format!(
                "herdr at {} speaks protocol {}, this factory speaks {PROTOCOL}; \
                 install the factory release that matches herdr",
                self.herdr.socket().display(),
                pong.protocol
            ));
            self.lock().down = Some(failure.message.clone());
            return Err(failure);
        }
        self.rebuild().await
    }

    /// Rebuilds the picture when an agent appeared or left. Boxed, because the task it runs in
    /// is spawned from the subscription that [`Leads::rebuild`] spawns.
    fn refresh(self: Arc<Self>) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(async move {
            let _turn = self.turn.lock().await;
            if self.lock().down.is_some() {
                return;
            }
            if let Err(failure) = self.rebuild().await {
                eprintln!("factory: {}", failure.message);
            }
        })
    }

    /// Makes sure herdr has a lead named `name`, listing herdr's agents again once if the
    /// picture has none: an agent may have appeared without an event the daemon heard.
    async fn known(self: &Arc<Self>, name: &str) -> Result<(), Failure> {
        if self.lock().leads.contains_key(name) {
            return Ok(());
        }
        {
            let _turn = self.turn.lock().await;
            self.rebuild().await?;
        }
        if self.lock().leads.contains_key(name) {
            Ok(())
        } else {
            Err(no_lead(name))
        }
    }

    /// Lists herdr's agents and workspaces into the picture and subscribes to the lead panes,
    /// replacing the subscription when they changed. The caller holds the turn.
    ///
    /// A listing is older than any event after it, so it never overrides one. A new
    /// subscription is followed by a second listing, and its events are read only once that
    /// listing is in: a change before the listing is in the listing, a change after it is an
    /// event applied after it. While the subscription stands, its events speak for the panes it
    /// watches, and a listing only adds and removes leads.
    async fn rebuild(self: &Arc<Self>) -> Result<(), Failure> {
        let (agents, repos) = self.listing().await?;
        let chief = self
            .lock()
            .chief
            .as_ref()
            .map(|chief| chief.registered.pane.clone());
        let panes = lead_panes(&agents, chief.as_deref());
        {
            let mut inner = self.lock();
            let unchanged = inner.follower.is_some() && inner.watched == panes;
            self.take_in(&mut inner, agents, &repos);
            if unchanged {
                inner.down = None;
                drop(inner);
                self.bump();
                return Ok(());
            }
        }
        let mut watches: Vec<Watch> = panes.iter().cloned().map(Watch::AgentStatus).collect();
        watches.extend([Watch::PaneGone, Watch::AgentDetected]);
        let events = self
            .herdr
            .subscribe(&watches)
            .await
            .map_err(|e| self.fail(&e))?;
        let (agents, repos) = self.listing().await?;
        {
            let mut inner = self.lock();
            if let Some((_, old)) = inner.follower.take() {
                old.abort();
            }
            // The old subscription is gone, so this listing is the newest word on every pane.
            inner.watched = BTreeSet::new();
            self.take_in(&mut inner, agents, &repos);
            inner.generation += 1;
            let generation = inner.generation;
            let task = tokio::spawn(Arc::clone(self).follow(events, generation));
            inner.follower = Some((generation, task.abort_handle()));
            inner.watched = panes;
            inner.down = None;
        }
        self.bump();
        Ok(())
    }

    /// herdr's agents, and the repo of each workspace on a worktree.
    async fn listing(&self) -> Result<(Vec<Agent>, HashMap<String, String>), Failure> {
        let listed = async {
            Ok::<_, HerdrError>((self.herdr.agents().await?, self.herdr.workspaces().await?))
        };
        let (agents, workspaces) = listed.await.map_err(|e| self.fail(&e))?;
        let repos = workspaces
            .into_iter()
            .filter_map(|ws| Some((ws.workspace_id, ws.worktree?.repo_name)))
            .collect();
        Ok((agents, repos))
    }

    /// Takes a listing into the picture. A lead whose pane the live subscription watches keeps
    /// the status its events gave it; a lead the listing lacks is gone.
    fn take_in(&self, inner: &mut Inner, agents: Vec<Agent>, repos: &HashMap<String, String>) {
        let mut seen = BTreeSet::new();
        let mut chief_listed = false;
        for mut agent in agents {
            if is_chief(inner.chief.as_ref(), &agent) {
                chief_listed = true;
                take_in_chief(inner, agent);
                continue;
            }
            let Some(name) = agent.name.take().filter(|name| is_lead(name)) else {
                continue;
            };
            let report = repos
                .get(&agent.workspace_id)
                .map(|repo| self.paths.lead_report(repo, lead::slug(&name)));
            let (status, since, busy_at) =
                reconcile(inner.leads.get(&name), &agent, &inner.watched);
            seen.insert(name.clone());
            inner.leads.insert(
                name,
                Lead {
                    pane: agent.pane_id,
                    report,
                    agent: status,
                    cwd: agent.cwd,
                    session: agent.agent_session,
                    since,
                    busy_at,
                },
            );
        }
        let unlisted = inner
            .leads
            .iter_mut()
            .filter(|(name, _)| !seen.contains(*name))
            .map(|(_, lead)| lead);
        let chief = inner
            .chief
            .as_mut()
            .and_then(|chief| chief.lead.as_mut())
            .filter(|_| !chief_listed);
        for lead in unlisted.chain(chief) {
            if lead.agent.is_some() {
                lead.agent = None;
                lead.since = Instant::now();
            }
        }
    }

    /// Reads one subscription until herdr hangs up or a newer one replaces it.
    async fn follow(self: Arc<Self>, mut events: Events, generation: u64) {
        while let Some(event) = events.next().await {
            match event {
                Event::AgentStatus {
                    pane_id,
                    agent_status,
                    agent,
                } => self.update(&pane_id, agent.map(|_| AgentStatus::parse(&agent_status))),
                Event::PaneGone { pane_id } => self.pane_gone(&pane_id),
                Event::AgentDetected { .. } => {
                    tokio::spawn(Arc::clone(&self).refresh());
                }
                Event::Other(_) => {}
            }
        }
        {
            let mut inner = self.lock();
            if inner.follower.as_ref().map(|(g, _)| *g) != Some(generation) {
                return;
            }
            inner.follower = None;
            inner.down = Some(format!(
                "lost herdr's events at {}; retry once herdr runs",
                self.herdr.socket().display()
            ));
        }
        self.bump();
    }

    /// Drops the lead in a pane herdr closed, so a finished one no longer counts as idle. Its
    /// spawn's `lead-end` reads a lead missing from the picture as one whose agent is gone. The
    /// chief of staff stays, without an agent.
    fn pane_gone(&self, pane: &str) {
        self.lock().leads.retain(|_, lead| lead.pane != pane);
        self.update(pane, None);
    }

    fn update(&self, pane: &str, agent: Option<AgentStatus>) {
        {
            let mut inner = self.lock();
            let inner = &mut *inner;
            let chief = inner.chief.as_mut().and_then(|chief| chief.lead.as_mut());
            let leads = inner.leads.values_mut().chain(chief);
            for lead in leads.filter(|lead| lead.pane == pane) {
                if lead.agent != agent {
                    let now = Instant::now();
                    lead.busy_at = turned_busy(lead.agent, agent, now, lead.busy_at);
                    lead.agent = agent;
                    lead.since = now;
                }
            }
        }
        self.bump();
    }

    /// The lead's report and state now, or why the picture can't say.
    fn look(&self, name: &str) -> Result<(LeadReport, LeadState), Failure> {
        let inner = self.lock();
        if let Some(down) = &inner.down {
            return Err(Failure::precondition(down.clone()));
        }
        let lead = inner.leads.get(name).ok_or_else(|| no_lead(name))?;
        let state = state_of(&inner, lead);
        Ok((report(name, lead, &state), state))
    }

    /// Adds the pane's last lines to the report of a lead that is blocked or asking.
    async fn with_screen(&self, mut report: LeadReport, state: &LeadState) -> LeadReport {
        if !state.shows_screen() {
            return report;
        }
        report.lines = match self.herdr.read_pane(&report.pane, READ_LINES).await {
            Ok(text) => last_lines(&text),
            Err(e) => vec![format!("(cannot read pane {}: {e})", report.pane)],
        };
        report
    }

    /// Registers a wait, so the lead in the waiter's pane shows as waiting until the returned
    /// guard drops.
    pub fn register(self: &Arc<Self>, wait: Wait) -> Registered<H> {
        let id = self.lock().waits.register(wait);
        self.bump();
        Registered {
            leads: Arc::clone(self),
            id,
            row: None,
            answered: false,
        }
    }

    /// Registers a blocking wait and keeps it in the database, so a CLI that loses this daemon
    /// picks it up from the next by the row id [`Registered::row`] gives. `row`'s id is ignored.
    pub fn hold(self: &Arc<Self>, row: &WaitRow) -> Result<Registered<H>, Failure> {
        let kept = self.store().add_wait(row).map_err(|e| {
            Failure::precondition(format!(
                "cannot keep the wait in the database: {e}; check FACTORY_STATE, then retry"
            ))
        })?;
        let mut inner = self.lock();
        let id = inner.waits.register(Wait {
            waiter: row.waiter.clone(),
            on: row.on.clone(),
        });
        inner.rows.insert(kept, id);
        drop(inner);
        self.bump();
        Ok(Registered {
            leads: Arc::clone(self),
            id,
            row: Some(kept),
            answered: false,
        })
    }

    /// Picks up the wait the last daemon held as `row`, for the CLI that comes back for it; none
    /// when no daemon holds it for anyone: answered, forgotten, or picked up already.
    pub fn resume(self: &Arc<Self>, row: i64) -> Option<(Registered<H>, WaitRow)> {
        let id = {
            let mut inner = self.lock();
            if !inner.unclaimed.remove(&row) {
                return None;
            }
            *inner.rows.get(&row)?
        };
        let registered = Registered {
            leads: Arc::clone(self),
            id,
            row: Some(row),
            answered: false,
        };
        let kept = match self.store().waits() {
            Ok(waits) => waits.into_iter().find(|kept| kept.id == row),
            Err(e) => {
                eprintln!("factory: cannot read wait #{row} from the database: {e}");
                None
            }
        };
        // Dropping the guard forgets a row the database no longer has.
        kept.map(|kept| (registered, kept))
    }

    /// Forgets the waits the last daemon held that no CLI came back for in [`UNCLAIMED_GRACE`].
    pub async fn forget_unclaimed(self: Arc<Self>) {
        tokio::time::sleep(UNCLAIMED_GRACE).await;
        let rows: Vec<i64> = std::mem::take(&mut self.lock().unclaimed)
            .into_iter()
            .collect();
        for row in rows {
            let id = self.lock().rows.get(&row).copied();
            if let Some(id) = id {
                drop(Registered {
                    leads: Arc::clone(&self),
                    id,
                    row: Some(row),
                    answered: false,
                });
            }
        }
    }

    /// The daemon is stopping: the waits it holds stay in the database for the next one.
    pub fn stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
    }

    fn store(&self) -> MutexGuard<'_, Store> {
        self.store
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// A failure talking to herdr: the link goes down, and the next lead command retries.
    fn fail(&self, e: &HerdrError) -> Failure {
        let socket = self.herdr.socket().display();
        let message = match e {
            HerdrError::Unreachable(e) => format!(
                "herdr unreachable at {socket}: {e}; start herdr, or set HERDR_SOCKET_PATH to its socket"
            ),
            other => format!("herdr at {socket} failed: {other}; retry"),
        };
        let mut inner = self.lock();
        if let Some((_, follower)) = inner.follower.take() {
            follower.abort();
        }
        inner.down = Some(message.clone());
        Failure::precondition(message)
    }
}

/// A registered wait, cleared when it is dropped: answered, timed out or abandoned. One the
/// database keeps is forgotten there too, unless the daemon is stopping.
pub struct Registered<H: HerdrApi> {
    leads: Arc<Leads<H>>,
    id: WaitId,
    row: Option<i64>,
    /// Its CLI has the answer, so the next daemon has nothing to resume, stopping or not.
    answered: bool,
}

impl<H: HerdrApi> Registered<H> {
    /// The database's id of a blocking wait, by which its CLI resumes it.
    pub fn row(&self) -> Option<i64> {
        self.row
    }

    /// Its CLI has the answer: the database forgets it even as the daemon stops.
    pub fn answered(&mut self) {
        self.answered = true;
    }

    /// Points the wait at `on` instead, as when the pull request it named is found.
    pub fn retarget(&self, on: WaitOn) {
        if let Some(row) = self.row
            && let Err(e) = self.leads.store().retarget_wait(row, &on)
        {
            eprintln!("factory: cannot update wait #{row} in the database: {e}");
        }
        self.leads.lock().waits.retarget(self.id, on);
        self.leads.bump();
    }
}

impl<H: HerdrApi> Drop for Registered<H> {
    fn drop(&mut self) {
        {
            let mut inner = self.leads.lock();
            inner.waits.clear(self.id);
            if let Some(row) = self.row {
                inner.rows.remove(&row);
                inner.unclaimed.remove(&row);
            }
        }
        if let Some(row) = self.row
            && (self.answered || !self.leads.stopping.load(Ordering::SeqCst))
            && let Err(e) = self.leads.store().remove_wait(row)
        {
            eprintln!("factory: cannot forget wait #{row} in the database: {e}");
        }
        self.leads.bump();
    }
}

/// The panes of the leads in a listing that have an agent, and the chief of staff's in `chief`:
/// the ones a subscription watches.
fn lead_panes(agents: &[Agent], chief: Option<&str>) -> BTreeSet<String> {
    agents
        .iter()
        .filter(|agent| {
            agent.agent.is_some()
                && (agent.name.as_deref().is_some_and(is_lead)
                    || chief == Some(agent.pane_id.as_str()))
        })
        .map(|agent| agent.pane_id.clone())
        .collect()
}

/// Whether `agent` is the chief of staff: in its pane, and no lead, which is watched as one.
fn is_chief(chief: Option<&Chief>, agent: &Agent) -> bool {
    chief.is_some_and(|chief| chief.registered.pane == agent.pane_id)
        && !agent.name.as_deref().is_some_and(is_lead)
}

/// Takes the chief of staff's agent from a listing into the picture, as a lead's is taken in.
fn take_in_chief(inner: &mut Inner, agent: Agent) {
    let Some(chief) = inner.chief.as_mut() else {
        return;
    };
    let (status, since, busy_at) = reconcile(chief.lead.as_ref(), &agent, &inner.watched);
    chief.lead = Some(Lead {
        pane: agent.pane_id,
        report: None,
        agent: status,
        cwd: agent.cwd,
        session: agent.agent_session,
        since,
        busy_at,
    });
}

/// The status, its start and when the agent last turned busy for a listed agent that was
/// `old`: a pane the live subscription watches keeps the status its events gave it, and a
/// status unchanged keeps its start.
fn reconcile(
    old: Option<&Lead>,
    agent: &Agent,
    watched: &BTreeSet<String>,
) -> (Option<AgentStatus>, Instant, Option<Instant>) {
    let listed = agent
        .agent
        .as_ref()
        .map(|_| AgentStatus::parse(&agent.agent_status));
    let status = match old {
        Some(known) if known.pane == agent.pane_id && watched.contains(&known.pane) => known.agent,
        _ => listed,
    };
    let since = old
        .filter(|old| old.agent == status)
        .map_or_else(Instant::now, |old| old.since);
    let busy_at = turned_busy(
        old.and_then(|old| old.agent),
        status,
        since,
        old.and_then(|old| old.busy_at),
    );
    (status, since, busy_at)
}

/// When an agent whose status went from `from` to `to` at `at` last turned busy, given it
/// last did at `was`: a gone, idle or done agent is not busy.
fn turned_busy(
    from: Option<AgentStatus>,
    to: Option<AgentStatus>,
    at: Instant,
    was: Option<Instant>,
) -> Option<Instant> {
    let busy = |status: Option<AgentStatus>| {
        status.is_some_and(|status| !matches!(status, AgentStatus::Idle | AgentStatus::Done))
    };
    if busy(to) && !busy(from) {
        Some(at)
    } else {
        was
    }
}

/// The last [`SCREEN_LINES`] lines of a pane's text, after dropping the blank rows at its end.
fn last_lines(text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    let end = lines
        .iter()
        .rposition(|line| !line.trim().is_empty())
        .map_or(0, |i| i + 1);
    let start = end.saturating_sub(SCREEN_LINES);
    lines[start..end]
        .iter()
        .map(|line| (*line).to_owned())
        .collect()
}

/// Whether an agent's name is one a lead can have, so every lead listed can be named.
fn is_lead(name: &str) -> bool {
    lead::lead_name(name).is_ok_and(|named| named == name)
}

fn no_lead(name: &str) -> Failure {
    Failure::precondition(format!(
        "herdr has no lead named {name}; see factory lead list"
    ))
}

/// Whether the file at `path` was last written before `since`; false when it can't be read.
fn written_before(path: &Path, since: Instant) -> bool {
    let Ok(modified) = std::fs::metadata(path).and_then(|meta| meta.modified()) else {
        return false;
    };
    let age = std::time::SystemTime::now()
        .duration_since(modified)
        .unwrap_or_default();
    Instant::now()
        .checked_sub(age)
        .is_some_and(|written| written < since)
}

/// The answer to a wait on the lead `name` that herdr no longer has, last seen in `pane`:
/// finished with its report written and dead without.
fn left(name: &str, pane: String, report: Option<String>) -> WaitLeadResult {
    let state = LeadState::of(LeadFacts {
        agent: None,
        reported: report
            .as_ref()
            .is_some_and(|path| reported(Path::new(path))),
        waiting_on: None,
    });
    let exit = state.wait_exit().unwrap_or(Exit::NeedsAttention).code();
    WaitLeadResult {
        lead: LeadReport {
            lead: name.to_owned(),
            state: state.kind().to_owned(),
            status: state.to_string(),
            pane,
            report,
            lines: Vec::new(),
        },
        exit,
    }
}

fn state_of(inner: &Inner, lead: &Lead) -> LeadState {
    let waiting_on = inner.waits.waiting_on(&lead.pane).map(ToString::to_string);
    LeadState::of(LeadFacts {
        agent: lead.agent,
        reported: lead.report.as_deref().is_some_and(reported),
        waiting_on: waiting_on.as_deref(),
    })
}

fn report(name: &str, lead: &Lead, state: &LeadState) -> LeadReport {
    LeadReport {
        lead: name.to_owned(),
        state: state.kind().to_owned(),
        status: state.to_string(),
        pane: lead.pane.clone(),
        report: lead
            .report
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned()),
        lines: Vec::new(),
    }
}

/// Whether a lead's final report is at `path`: a file there whose first line doesn't mark it a
/// draft (#267).
fn reported(path: &Path) -> bool {
    use std::io::Read;
    if !path.is_file() {
        return false;
    }
    // A report there that can't be read can't say it is a draft: it counts as final, as every
    // report did before drafts (#272).
    let Ok(file) = std::fs::File::open(path) else {
        return true;
    };
    // The first line is enough, and a report can be long.
    let mut head = Vec::new();
    if file.take(4096).read_to_end(&mut head).is_err() {
        return true;
    }
    lead::is_final_report(&String::from_utf8_lossy(&head))
}

/// Writes a lead's brief to `path`, beside its report, before its prompt points at it.
fn write_brief(path: &Path, brief: &str) -> Result<(), Failure> {
    std::fs::write(path, format!("{brief}\n")).map_err(|e| {
        Failure::precondition(format!(
            "cannot write the brief {}: {e}; check FACTORY_STATE",
            path.display()
        ))
    })
}

/// Clears what an earlier lead of the same name left, its report and its draft, and makes the
/// directory its report goes in.
fn prepare(report: &Path) -> Result<(), Failure> {
    let cannot = |e: std::io::Error| {
        Failure::precondition(format!(
            "cannot prepare the report {}: {e}; check FACTORY_STATE",
            report.display()
        ))
    };
    let draft = PathBuf::from(lead::draft_of(&report.to_string_lossy()));
    let clear = |stale: &Path| match std::fs::remove_file(stale) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    };
    clear(report).map_err(cannot)?;
    clear(&draft).map_err(|e| {
        Failure::precondition(format!(
            "cannot clear the draft {}: {e}; check FACTORY_STATE",
            draft.display()
        ))
    })?;
    if let Some(dir) = report.parent() {
        std::fs::create_dir_all(dir).map_err(cannot)?;
    }
    Ok(())
}

/// How a spawned lead ended, as its `lead-end` outcome: `finished` with its report written and
/// its agent not working, `dead` with its agent gone and no report; none while it runs.
fn ending(inner: &Inner, name: &str, lead: &Unfinished) -> Option<&'static str> {
    let agent = inner.leads.get(name).and_then(|seen| seen.agent);
    let state = LeadState::of(LeadFacts {
        agent,
        reported: reported(&lead.report),
        waiting_on: None,
    });
    match state {
        LeadState::Finished => Some("finished"),
        LeadState::Dead => Some("dead"),
        _ => None,
    }
}
