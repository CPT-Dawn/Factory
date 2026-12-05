//! The context steward: the daemon's watch over every lead's and subagent's context, and the chief
//! of staff's.
//!
//! `factory monitor start` switches it on and `stop` off; the switch is kept in the database, so
//! a restarted daemon resumes it. The session that starts it, when it runs in herdr, is the chief
//! of staff's: the steward watches it beside the leads, as `chief`, by the same rules, and the
//! database keeps its pane until the steward is stopped. While on, one task follows herdr's picture of the leads and
//! inotify's word on their session logs, and nothing polls: a lead's context is the latest
//! reading its log gives, a subagent's likewise. The rules are `factory_core::steward`'s.
//!
//! The context table keeps each session's latest context, and whether its lead was asked or
//! told, so a restart asks and tells nobody twice.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use factory_adapters::herdr::{Herdr, HerdrApi, HerdrError, PromptWait};
use factory_core::exit::Exit;
use factory_core::lead::{self, AgentStatus};
use factory_core::steward::{LeadNow, Policy, Step, kilo};
use tokio::sync::{mpsc, watch};
use tokio::task::AbortHandle;

use crate::config;
use crate::leads::{Leads, Seen};
use crate::output::Failure;
use crate::paths::Paths;
use crate::protocol::{LeadCompacted, LeadContext, MonitorStatus, MonitorSwitch, SubagentContext};
use crate::sessions::{self, Change, Inotify, SubagentFile, Tail};
use crate::store::{Context, MonitorChief, Store};

/// How long the steward waits before it tries again what herdr refused or couldn't do.
const RETRY: Duration = Duration::from_secs(30);
/// How long a compaction may take, as ctx-monitor.sh allowed it.
const COMPACT_TIMEOUT: Duration = Duration::from_secs(600);
const COMPACT: &str = "/compact Keep: the task and its limits from the first prompt, the report \
     path, the integration branch and PR, each ticket's status, open review findings, decisions \
     made so far, and the next step.";
const CONTINUE: &str = "Compacted. Continue where you left off.";
/// How long a lead `factory lead compact` asked to pause may take to reach its natural break.
const PAUSE_TIMEOUT: Duration = Duration::from_secs(2 * 3600);
const PAUSE: &str = "factory lead compact: at your next natural break (after the current step \
     finishes and its result is committed or written down), stop and wait; I will compact you \
     and then tell you to continue.";

/// How a compaction by hand ends, once it has: what the steward answers every caller waiting on it.
type ByHand = watch::Receiver<Option<Result<LeadCompacted, (Exit, String)>>>;

/// Who is compacting a lead. One claim per lead, taken under one lock, so the monitor and
/// `factory lead compact` never compact the same lead at once.
enum Claim {
    Monitor,
    ByHand(ByHand),
}

type Claims = Arc<Mutex<HashMap<String, Claim>>>;

pub struct Steward<H: HerdrApi = Herdr> {
    leads: Arc<Leads<H>>,
    paths: Paths,
    store: Mutex<Store>,
    /// Held while the steward is switched, so one switch runs at a time.
    turn: tokio::sync::Mutex<()>,
    /// The running steward's task; none while it is off.
    task: Mutex<Option<(AbortHandle, Policy)>>,
    /// The context table as the task last saw it.
    table: Mutex<Vec<LeadContext>>,
    /// The compactions under way, the monitor's and `factory lead compact`'s, by lead.
    claims: Claims,
    /// Each lead's prompt gate: a subagent notice holds it from its claim check through its
    /// send, and a compaction by hand holds it while it claims the lead, so no notice reaches a
    /// lead once a pause by hand has begun (#185).
    gates: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// The leads `factory lead compact` has asked to compact, from when the steward takes the
    /// request until the compaction ends: what `factory monitor status` shows as `by_hand`.
    by_hand: Mutex<HashSet<String>>,
    /// Where the running task hears a compaction ended; none while it is off.
    compacted: Mutex<Option<mpsc::UnboundedSender<Compacted>>>,
}

impl<H: HerdrApi> Steward<H> {
    pub fn new(paths: Paths, leads: Arc<Leads<H>>, store: Store) -> Arc<Steward<H>> {
        Arc::new(Steward {
            leads,
            paths,
            store: Mutex::new(store),
            turn: tokio::sync::Mutex::new(()),
            task: Mutex::new(None),
            table: Mutex::new(Vec::new()),
            claims: Arc::new(Mutex::new(HashMap::new())),
            gates: Mutex::new(HashMap::new()),
            by_hand: Mutex::new(HashSet::new()),
            compacted: Mutex::new(None),
        })
    }

    /// At the daemon's start: resumes a steward left running, trying again while it can't.
    pub async fn resume(self: Arc<Self>) {
        loop {
            let running = lock(&self.store).monitor_running();
            match running {
                Ok(true) => {}
                Ok(false) => return,
                Err(e) => {
                    eprintln!("factory: monitor: cannot read its switch from the database: {e}");
                    return;
                }
            }
            match self.start(None, None).await {
                Ok(_) => return,
                Err(failure) => eprintln!(
                    "factory: monitor: cannot resume: {}; trying again in {}s",
                    failure.message,
                    RETRY.as_secs()
                ),
            }
            tokio::time::sleep(RETRY).await;
        }
    }

    /// Starts the steward unless it runs. A caller in herdr `pane` is registered as the chief of
    /// staff from now on, pinned to `session`, its Claude Code session, or else to the session
    /// herdr names in the pane; a caller herdr can name no session for is refused, as another
    /// session in its pane later could pass for it. No pane keeps the one registered. Nothing is
    /// registered unless the steward runs once this returns.
    pub async fn start(
        self: &Arc<Self>,
        pane: Option<String>,
        session: Option<String>,
    ) -> Result<MonitorSwitch, Failure> {
        let _turn = self.turn.lock().await;
        if self.running() {
            if let Some(chief) = self.name_chief(pane, session).await? {
                lock(&self.store).set_monitor_chief(&chief).map_err(|e| {
                    Failure::precondition(format!(
                        "cannot record the chief of staff's pane in the database: {e}; check the disk, then retry"
                    ))
                })?;
                self.leads.set_chief(Some(chief)).await;
            }
            return Ok(switched(true, false));
        }
        let policy = config::monitor_policy(&self.paths)?;
        let kept = lock(&self.store).monitor_chief().map_err(|e| {
            Failure::precondition(format!(
                "cannot read the chief of staff's pane from the database: {e}; check the disk, then retry"
            ))
        })?;
        self.leads.check().await?;
        let chief = self.name_chief(pane, session).await?;
        let inotify = Inotify::new().map_err(|e| {
            Failure::precondition(format!(
                "cannot watch session logs: {e}; raise fs.inotify.max_user_instances, then retry"
            ))
        })?;
        lock(&self.store)
            .start_monitor(chief.as_ref())
            .map_err(|e| {
                Failure::precondition(format!(
                    "cannot record the monitor's switch in the database: {e}; check the disk, then retry"
                ))
            })?;
        self.leads.set_chief(chief.or(kept)).await;
        let task = tokio::spawn(Arc::clone(self).run(policy, inotify));
        *lock(&self.task) = Some((task.abort_handle(), policy));
        Ok(switched(true, true))
    }

    /// The chief of staff a caller in `pane` registers as: pinned to `session`, or else to the
    /// session herdr names in the pane.
    async fn name_chief(
        &self,
        pane: Option<String>,
        session: Option<String>,
    ) -> Result<Option<MonitorChief>, Failure> {
        let Some(pane) = pane else {
            return Ok(None);
        };
        let session = match session {
            Some(session) => session,
            None => self.leads.session_in(&pane).await?,
        };
        Ok(Some(MonitorChief { pane, session }))
    }

    /// Stops the steward, forgetting the chief of staff; a compaction under way still finishes.
    pub async fn stop(&self) -> Result<MonitorSwitch, Failure> {
        let _turn = self.turn.lock().await;
        let task = lock(&self.task).take().map(|(task, _)| task);
        let was = task.as_ref().is_some_and(|task| !task.is_finished());
        if let Some(task) = task {
            task.abort();
            lock(&self.table).clear();
            *lock(&self.compacted) = None;
        }
        // A task that ended on its own, or a resume still retrying, left the switch on; it goes
        // off here too.
        lock(&self.store).stop_monitor().map_err(|e| {
            Failure::precondition(format!(
                "cannot record the monitor's switch in the database: {e}; check the disk, then retry"
            ))
        })?;
        self.leads.set_chief(None).await;
        Ok(switched(false, was))
    }

    /// `factory lead compact`: compacts the lead `name` as the steward does, whether the steward
    /// runs or not, and answers once it is told to continue, or after `limit` with exit 124 while
    /// it runs on. A working lead is asked to pause at its next natural break first; herdr's idle
    /// and done both count as paused. A compaction by hand already under way is waited on, not
    /// started again.
    pub async fn compact_lead(
        self: &Arc<Self>,
        name: &str,
        limit: Duration,
    ) -> Result<LeadCompacted, Failure> {
        let running = match lock(&self.claims).get(name) {
            Some(Claim::ByHand(ended)) => Some(ended.clone()),
            Some(Claim::Monitor) => return Err(monitor_compacting(name)),
            None => None,
        };
        let mut ended = match running {
            Some(ended) => ended,
            None => self.begin_by_hand(name).await?,
        };
        let outcome = tokio::time::timeout(limit, async {
            ended
                .wait_for(Option::is_some)
                .await
                .map(|outcome| outcome.clone())
        })
        .await;
        match outcome {
            Ok(Ok(Some(result))) => result.map_err(|(exit, message)| Failure::new(exit, message)),
            Ok(_) => Err(Failure::precondition(format!(
                "the compaction of {name} ended unheard; see factory lead status {}",
                lead::slug(name)
            ))),
            Err(_) => Err(Failure::new(
                Exit::Timeout,
                format!(
                    "{name} is still pausing or compacting; run factory lead compact {} again to wait on it",
                    lead::slug(name)
                ),
            )),
        }
    }

    /// Starts compacting `name` by hand, unless it waits, is blocked or is compacted already.
    async fn begin_by_hand(self: &Arc<Self>, name: &str) -> Result<ByHand, Failure> {
        lock(&self.by_hand).insert(name.to_owned());
        let begun = self.claim_by_hand(name).await;
        if begun.is_err() {
            lock(&self.by_hand).remove(name);
        }
        begun
    }

    /// [`Steward::begin_by_hand`], once the request is shown as asked.
    async fn claim_by_hand(self: &Arc<Self>, name: &str) -> Result<ByHand, Failure> {
        // A notice on its way to the lead is answered before the lead is looked at and claimed:
        // none goes out after, and the look sees what it left (#185).
        let gate = self.gate(name);
        let _turn = gate.lock().await;
        self.leads.find(name).await?;
        if let Some(on) = self.leads.waiting_on(name) {
            return Err(Failure::precondition(format!(
                "{name} waits on {on}; compact it once its wait ends"
            )));
        }
        let agent = self
            .leads
            .seen()
            .and_then(|seen| seen.into_iter().find(|lead| lead.name == name))
            .and_then(|lead| lead.agent);
        let pause = match agent {
            Some(AgentStatus::Idle | AgentStatus::Done) => false,
            Some(AgentStatus::Working | AgentStatus::Unknown) => true,
            Some(AgentStatus::Blocked) => {
                return Err(Failure::precondition(format!(
                    "{name} is blocked on a question; answer it (factory lead status {}), then retry",
                    lead::slug(name)
                )));
            }
            None => {
                return Err(Failure::precondition(format!(
                    "herdr shows no agent running for {name}; see factory lead status {}",
                    lead::slug(name)
                )));
            }
        };
        let (tell, ended) = watch::channel(None);
        {
            let mut claims = lock(&self.claims);
            match claims.get(name) {
                Some(Claim::ByHand(running)) => return Ok(running.clone()),
                Some(Claim::Monitor) => return Err(monitor_compacting(name)),
                None => {}
            }
            claims.insert(name.to_owned(), Claim::ByHand(ended.clone()));
        }
        let steward = Arc::clone(self);
        let name = name.to_owned();
        tokio::spawn(async move {
            let result = steward.by_hand(&name, pause).await;
            if result.is_ok() {
                steward.heard_compacted(&name);
            }
            lock(&steward.claims).remove(&name);
            lock(&steward.by_hand).remove(&name);
            let _ = tell.send(Some(result));
        });
        Ok(ended)
    }

    /// Pauses `name` first when `pause`, then compacts it and tells it to continue.
    async fn by_hand(&self, name: &str, pause: bool) -> Result<LeadCompacted, (Exit, String)> {
        let failed = |step: &str, e: HerdrError| {
            (
                Exit::Precondition,
                format!(
                    "cannot {step} {name}: {e}; see factory lead status {}, then retry",
                    lead::slug(name)
                ),
            )
        };
        let until = vec![AgentStatus::Idle, AgentStatus::Done];
        if pause {
            let wait = PromptWait {
                until: until.clone(),
                timeout: PAUSE_TIMEOUT,
            };
            self.leads
                .prompt(name, PAUSE, Some(&wait))
                .await
                .map_err(|e| failed("pause", e))?;
            // A lead may register a wait at its break: it is idle on purpose, as the steward
            // leaves such a lead.
            if let Some(on) = self.leads.waiting_on(name) {
                return Err((
                    Exit::Precondition,
                    format!("{name} paused but waits on {on}; compact it once its wait ends"),
                ));
            }
        }
        let wait = PromptWait {
            until,
            timeout: COMPACT_TIMEOUT,
        };
        self.leads
            .prompt(name, COMPACT, Some(&wait))
            .await
            .map_err(|e| failed("compact", e))?;
        self.leads
            .prompt(name, CONTINUE, None)
            .await
            .map_err(|e| failed("tell to continue", e))?;
        Ok(LeadCompacted {
            lead: name.to_owned(),
            paused: pause,
        })
    }

    /// The prompt gate of the lead `name`.
    fn gate(&self, name: &str) -> Arc<tokio::sync::Mutex<()>> {
        Arc::clone(lock(&self.gates).entry(name.to_owned()).or_default())
    }

    /// Tells the running task `name` was compacted by hand, so it forgets its context and any
    /// ask, as after its own compaction.
    fn heard_compacted(&self, name: &str) {
        let log = lock(&self.table)
            .iter()
            .find(|lead| lead.lead == name)
            .and_then(|lead| lead.log.clone());
        let Some(log) = log else { return };
        if let Some(done) = lock(&self.compacted).as_ref() {
            let _ = done.send(Compacted {
                lead: name.to_owned(),
                target: name.to_owned(),
                log: Some(PathBuf::from(log)),
                outcome: Outcome::Done,
                by_hand: true,
            });
        }
    }

    /// Whether the steward's task runs: one that ended on its own, or panicked, does not.
    fn running(&self) -> bool {
        self.policy().is_some()
    }

    /// The thresholds of the running steward; none when it doesn't run. They sit in one slot
    /// with its task, so a stop and a start can't pair one run with another's thresholds.
    fn policy(&self) -> Option<Policy> {
        lock(&self.task)
            .as_ref()
            .filter(|(task, _)| !task.is_finished())
            .map(|(_, policy)| *policy)
    }

    pub fn status(&self) -> MonitorStatus {
        let policy = self.policy();
        let running = policy.is_some();
        MonitorStatus {
            running,
            leads: if running {
                let by_hand = lock(&self.by_hand);
                let mut table = lock(&self.table).clone();
                for lead in &mut table {
                    lead.by_hand = by_hand.contains(&lead.lead);
                }
                table
            } else {
                Vec::new()
            },
            subagent_at: policy.and_then(|policy| policy.subagent_at),
        }
    }

    /// The steward's task: looks at every lead after each change, until it is stopped.
    async fn run(self: Arc<Self>, policy: Policy, mut inotify: Inotify) {
        let (done, mut compacted) = mpsc::unbounded_channel();
        *lock(&self.compacted) = Some(done.clone());
        let mut changes = self.leads.changes();
        let mut state = State {
            policy,
            projects: self.paths.claude_projects(),
            leads: BTreeMap::new(),
            dirs: HashMap::new(),
            down: false,
        };
        loop {
            changes.borrow_and_update();
            let now = Instant::now();
            let wake = match self.leads.seen() {
                Some(seen) => {
                    state.down = false;
                    self.follow(&mut state, &inotify, &seen, now);
                    self.act(&mut state, &done, now).await
                }
                None => match self.leads.check().await {
                    Ok(()) => continue,
                    Err(failure) => {
                        if !state.down {
                            eprintln!("factory: monitor: {}", failure.message);
                        }
                        state.down = true;
                        Some(now + RETRY)
                    }
                },
            };
            self.publish(&state);
            let woke = tokio::select! {
                changed = changes.changed() => if changed.is_ok() { Woke::Leads } else { Woke::Stop },
                files = inotify.next() => Woke::Files(files),
                Some(compaction) = compacted.recv() => Woke::Compacted(compaction),
                () = sleep_until(wake) => Woke::Timer,
            };
            match woke {
                Woke::Leads | Woke::Timer => {}
                Woke::Stop => return,
                Woke::Files(Ok(files)) => self.changed(&mut state, &inotify, files),
                Woke::Files(Err(e)) => {
                    eprintln!(
                        "factory: monitor: lost inotify: {e}; stopped, run factory monitor start to start it again"
                    );
                    return;
                }
                Woke::Compacted(compaction) => self.compacted(&mut state, compaction),
            }
        }
    }

    /// Brings the watched leads in line with herdr's picture: a lead that started a session
    /// starts afresh, one that went is dropped. A finished lead is dropped too, unless it was
    /// sent back to work after its report: then it is watched while it works, and once idle
    /// again only as long as its context still calls for an ask or a compaction. Past that it
    /// rests: kept with its log read so far, so a return to work reads on from there, but
    /// neither shown nor acted on.
    fn follow(&self, state: &mut State, inotify: &Inotify, seen: &[Seen], now: Instant) {
        let live: Vec<&Seen> = seen
            .iter()
            .filter(|lead| lead.agent.is_some() && (!lead.reported || lead.back))
            .collect();
        state
            .leads
            .retain(|name, _| live.iter().any(|lead| lead.name == *name));
        for lead in live {
            let log = lead.session.as_ref().and_then(|session| {
                sessions::lead_log(&state.projects, lead.cwd.as_deref(), session)
            });
            let watched = state
                .leads
                .entry(lead.name.clone())
                .or_insert_with(|| Watched::new(None));
            if watched.log != log {
                *watched = Watched::new(log);
            }
            watched.session = lead.session.as_ref().map(|session| session.value.clone());
            watched.target.clone_from(&lead.target);
            watched.chief = lead.chief;
            let idle = matches!(lead.agent, Some(AgentStatus::Idle | AgentStatus::Done));
            watched.waiting = lead.waiting;
            // A lead that worked since it went idle, even unseen between two looks, is idle anew.
            let moved = lead.since.into_std();
            watched.idle_since = if idle && !lead.waiting {
                Some(watched.idle_since.map_or(now, |since| since.max(moved)))
            } else {
                None
            };
            if watched.tail.is_none() {
                self.open_lead(&lead.name, watched, now);
            }
            watched.finished_idle = lead.reported && idle;
            if watched.finished_idle {
                // Decided on the log as it is now, not on what inotify has yet to tell.
                self.read_lead(&lead.name, watched);
            }
        }
        self.watch_dirs(state, inotify);
    }

    /// Opens a lead's log once it exists, taking its latest context and what the table says
    /// the steward did.
    fn open_lead(&self, name: &str, watched: &mut Watched, now: Instant) {
        let Some(log) = watched.log.clone().filter(|log| log.is_file()) else {
            return;
        };
        match Tail::open(&log, false) {
            Ok((tail, reading)) => {
                watched.tail = Some(tail);
                let row = self.row(&log);
                if row.as_ref().is_some_and(|row| row.asked) {
                    watched.asked_at = Some(now);
                }
                watched.tokens = reading.map(|r| r.tokens);
                self.save_lead(name, watched);
            }
            Err(e) => unreadable(&log, &e),
        }
    }

    /// Watches the directories the leads' logs and their subagents' logs are in, and no others;
    /// a directory watched anew is read for the subagents already in it.
    fn watch_dirs(&self, state: &mut State, inotify: &Inotify) {
        let mut wanted: BTreeSet<PathBuf> = BTreeSet::new();
        let names: Vec<String> = state.leads.keys().cloned().collect();
        for name in names {
            let Some(log) = state.leads.get(&name).and_then(|lead| lead.log.clone()) else {
                continue;
            };
            let session = sessions::session_dir(&log);
            let subagents = session.join("subagents");
            let dirs = [
                (log.parent().map(Path::to_path_buf), Role::Project),
                (Some(session), Role::Session),
                (Some(subagents.clone()), Role::Subagents(name.clone())),
            ];
            // Parent first: a directory made after its parent is watched is heard of.
            for (dir, role) in dirs {
                let Some(dir) = dir else { continue };
                wanted.insert(dir.clone());
                if state.dirs.values().any(|watch| watch.path == dir) || !dir.is_dir() {
                    continue;
                }
                match inotify.watch(&dir) {
                    Ok(wd) => {
                        state.dirs.insert(
                            wd,
                            Dir {
                                path: dir.clone(),
                                role,
                            },
                        );
                    }
                    Err(e) => {
                        eprintln!(
                            "factory: monitor: cannot watch {}: {e}; raise \
                             fs.inotify.max_user_watches if it is out of watches, then run \
                             factory monitor stop and start",
                            dir.display()
                        );
                        continue;
                    }
                }
                if dir == subagents {
                    self.scan(state, &name, &subagents);
                }
            }
        }
        state.dirs.retain(|wd, dir| {
            let keep = wanted.contains(&dir.path);
            if !keep {
                inotify.unwatch(*wd);
            }
            keep
        });
    }

    /// Takes in every subagent whose log is in `dir`.
    fn scan(&self, state: &mut State, lead: &str, dir: &Path) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            if let Some(SubagentFile::Log(agent)) = sessions::subagent_file(&entry.file_name()) {
                self.subagent(state, lead, &agent, &entry.path());
            }
        }
    }

    /// Reads a subagent's new lines, taking it in first if it is new.
    fn subagent(&self, state: &mut State, lead: &str, agent: &str, log: &Path) {
        let Some(watched) = state.leads.get_mut(lead) else {
            return;
        };
        if watched.finished.contains(agent) {
            return;
        }
        if let Some(sub) = watched.subagents.get_mut(agent) {
            match sub.tail.read() {
                Ok(Some(reading)) => {
                    sub.tokens = Some(reading.tokens);
                    self.save_subagent(lead, agent, sub);
                }
                Ok(None) => {}
                Err(e) => unreadable(log, &e),
            }
            return;
        }
        let meta = sessions::meta(log);
        if meta.finished {
            watched.finished.insert(agent.to_owned());
            return;
        }
        match Tail::open(log, true) {
            Ok((tail, reading)) => {
                let told = self.row(log).is_some_and(|row| row.told);
                let sub = Sub {
                    tail,
                    description: meta.description,
                    tokens: reading.map(|r| r.tokens),
                    told,
                    retry_at: None,
                };
                self.save_subagent(lead, agent, &sub);
                watched.subagents.insert(agent.to_owned(), sub);
            }
            Err(e) => unreadable(log, &e),
        }
    }

    /// Takes in what inotify reported.
    fn changed(&self, state: &mut State, inotify: &Inotify, changes: Vec<Change>) {
        let mut relist = false;
        for change in changes {
            if change.overflow {
                self.reread(state, inotify);
                continue;
            }
            if change.gone {
                state.dirs.remove(&change.watch);
                continue;
            }
            let (Some(dir), Some(name)) = (state.dirs.get(&change.watch), change.name) else {
                continue;
            };
            let path = dir.path.join(&name);
            match dir.role.clone() {
                Role::Project => {
                    let mut known = false;
                    for (lead, watched) in &mut state.leads {
                        if watched.log.as_ref() != Some(&path) {
                            continue;
                        }
                        known = true;
                        self.read_lead(lead, watched);
                    }
                    let log = path.extension().is_some_and(|ext| ext == "jsonl");
                    // A lead may have started a session herdr hasn't said yet.
                    relist |= change.appeared && log && !known;
                    if path.is_dir() {
                        self.watch_dirs(state, inotify);
                    }
                }
                Role::Session => {
                    if name == "subagents" {
                        self.watch_dirs(state, inotify);
                    }
                }
                Role::Subagents(lead) => match sessions::subagent_file(&name) {
                    Some(SubagentFile::Log(agent)) => self.subagent(state, &lead, &agent, &path),
                    Some(SubagentFile::Meta(agent)) => {
                        self.meta_changed(state, &lead, &agent, &path);
                    }
                    None => {}
                },
            }
        }
        if relist {
            self.leads.relist();
        }
    }

    /// A subagent's meta file changed: it may say what the subagent is for, or that it finished.
    fn meta_changed(&self, state: &mut State, lead: &str, agent: &str, meta_file: &Path) {
        let Some(watched) = state.leads.get_mut(lead) else {
            return;
        };
        let log = meta_file.with_file_name(format!("{agent}.jsonl"));
        let meta = sessions::meta(&log);
        if meta.finished {
            watched.subagents.remove(agent);
            watched.finished.insert(agent.to_owned());
        } else if let Some(sub) = watched.subagents.get_mut(agent) {
            sub.description = meta.description.or(sub.description.take());
        }
    }

    /// Reads every log again after inotify lost events.
    fn reread(&self, state: &mut State, inotify: &Inotify) {
        for (lead, watched) in &mut state.leads {
            self.read_lead(lead, watched);
        }
        let dirs: Vec<(String, PathBuf)> = state
            .dirs
            .values()
            .filter_map(|dir| match &dir.role {
                Role::Subagents(lead) => Some((lead.clone(), dir.path.clone())),
                _ => None,
            })
            .collect();
        for (lead, dir) in dirs {
            self.scan(state, &lead, &dir);
        }
        self.watch_dirs(state, inotify);
    }

    /// Reads a lead's new lines, opening its log first if it isn't yet.
    fn read_lead(&self, name: &str, watched: &mut Watched) {
        let Some(tail) = watched.tail.as_mut() else {
            self.open_lead(name, watched, Instant::now());
            return;
        };
        match tail.read() {
            Ok(Some(reading)) => {
                watched.tokens = Some(reading.tokens);
                self.save_lead(name, watched);
            }
            Ok(None) => {}
            Err(e) => unreadable(tail.path(), &e),
        }
    }

    /// Takes each lead's and subagent's next step; returns when to look again, if a step waits.
    async fn act(
        &self,
        state: &mut State,
        done: &mpsc::UnboundedSender<Compacted>,
        now: Instant,
    ) -> Option<Instant> {
        let mut wake: Option<Instant> = None;
        let mut at = |instant: Instant| wake = Some(wake.map_or(instant, |w| w.min(instant)));
        let policy = state.policy;
        for (name, lead) in &mut state.leads {
            // A lead compacted by hand hears nothing else from the monitor until it continues.
            if lead.resting(&policy)
                || matches!(lock(&self.claims).get(name), Some(Claim::ByHand(_)))
            {
                continue;
            }
            let gate = self.gate(name);
            for (agent, sub) in &mut lead.subagents {
                // The check and the send are one step for a compaction by hand: it claims the
                // lead before this notice or after it has gone out, never between (#185).
                let _turn = gate.lock().await;
                if matches!(lock(&self.claims).get(name), Some(Claim::ByHand(_))) {
                    break;
                }
                let Some(tokens) = sub.tokens else { continue };
                if !policy.tells(tokens, sub.told) {
                    continue;
                }
                let Some(threshold) = policy.subagent_at else {
                    continue;
                };
                if let Some(retry) = sub.retry_at.filter(|retry| now < *retry) {
                    at(retry);
                    continue;
                }
                let text = tell(agent, sub.description.as_deref(), tokens, threshold);
                match self.leads.prompt(&lead.target, &text, None).await {
                    Ok(()) => {
                        sub.told = true;
                        sub.retry_at = None;
                        self.save_subagent(name, agent, sub);
                    }
                    Err(e) => {
                        eprintln!(
                            "factory: monitor: cannot tell {name} about {agent}: {e}; trying again in {}s",
                            RETRY.as_secs()
                        );
                        sub.retry_at = Some(now + RETRY);
                        at(now + RETRY);
                    }
                }
            }
            if lead.compacting {
                continue;
            }
            if let Some(retry) = lead.retry_at.filter(|retry| now < *retry) {
                at(retry);
                continue;
            }
            let facts = LeadNow {
                tokens: lead.tokens,
                idle_since: lead.idle_since,
                waiting: lead.waiting,
                asked_at: lead.asked_at,
            };
            match policy.step(&facts, now) {
                Step::Nothing => {}
                Step::At(instant) => at(instant),
                Step::Unask => {
                    lead.asked_at = None;
                    self.save_lead(name, lead);
                }
                // Prompts to the leads before took time: a wait registered meanwhile still holds.
                Step::Ask | Step::Compact if self.leads.waiting(&lead.target) => {
                    lead.waiting = true;
                    lead.idle_since = None;
                }
                Step::Ask => {
                    let text = ask(lead.tokens.unwrap_or_default());
                    match self.leads.prompt(&lead.target, &text, None).await {
                        Ok(()) => {
                            lead.asked_at = Some(now);
                            lead.retry_at = None;
                            self.save_lead(name, lead);
                            if let Some(idle) = lead.idle_since {
                                at(idle.max(now) + policy.grace);
                            }
                        }
                        Err(e) => {
                            eprintln!(
                                "factory: monitor: cannot ask {name} to stop: {e}; trying again in {}s",
                                RETRY.as_secs()
                            );
                            lead.retry_at = Some(now + RETRY);
                            at(now + RETRY);
                        }
                    }
                }
                Step::Compact => {
                    {
                        let mut claims = lock(&self.claims);
                        if claims.contains_key(name) {
                            continue;
                        }
                        claims.insert(name.clone(), Claim::Monitor);
                    }
                    lead.compacting = true;
                    let leads = Arc::clone(&self.leads);
                    let compaction = Compacted {
                        lead: name.clone(),
                        target: lead.target.clone(),
                        log: lead.log.clone(),
                        outcome: Outcome::Failed,
                        by_hand: false,
                    };
                    let claims = Arc::clone(&self.claims);
                    let done = done.clone();
                    let name = name.clone();
                    tokio::spawn(async move {
                        compact(leads, compaction, done).await;
                        lock(&claims).remove(&name);
                    });
                }
            }
        }
        wake
    }

    /// A compaction ended: the lead's context is unknown until its log says again.
    fn compacted(&self, state: &mut State, compaction: Compacted) {
        let Some(lead) = state.leads.get_mut(&compaction.lead) else {
            return;
        };
        if lead.log != compaction.log {
            return;
        }
        // A compaction by hand leaves alone the one the monitor may have begun since.
        if !compaction.by_hand {
            lead.compacting = false;
        }
        match compaction.outcome {
            Outcome::Done => {
                lead.tokens = None;
                lead.asked_at = None;
                self.save_lead(&compaction.lead, lead);
            }
            Outcome::Failed => lead.retry_at = Some(Instant::now() + RETRY),
            Outcome::Waiting => {}
        }
    }

    fn publish(&self, state: &State) {
        let table = state
            .leads
            .iter()
            .filter(|(_, lead)| !lead.resting(&state.policy))
            .map(|(name, lead)| LeadContext {
                lead: name.clone(),
                chief: lead.chief,
                session: lead.session.clone(),
                log: lead
                    .log
                    .as_ref()
                    .map(|log| log.to_string_lossy().into_owned()),
                tokens: lead.tokens,
                asked: lead.asked_at.is_some(),
                compacting: lead.compacting,
                // Read from `by_hand` when the status is asked for.
                by_hand: false,
                subagents: lead
                    .subagents
                    .iter()
                    .map(|(agent, sub)| SubagentContext {
                        agent: agent.clone(),
                        description: sub.description.clone(),
                        tokens: sub.tokens,
                        told: sub.told,
                    })
                    .collect(),
            })
            .collect();
        *lock(&self.table) = table;
    }

    fn row(&self, log: &Path) -> Option<Context> {
        lock(&self.store)
            .context(&log.to_string_lossy())
            .unwrap_or_else(|e| {
                eprintln!("factory: monitor: cannot read the context table: {e}; check the disk, then run factory monitor stop and start");
                None
            })
    }

    fn save(&self, context: &Context) {
        if let Err(e) = lock(&self.store).set_context(context) {
            eprintln!(
                "factory: monitor: cannot write the context table: {e}; check the disk, else a restart may ask or tell again"
            );
        }
    }

    fn save_lead(&self, name: &str, lead: &Watched) {
        let Some(log) = &lead.log else { return };
        self.save(&Context {
            log: log.to_string_lossy().into_owned(),
            lead: name.to_owned(),
            agent: None,
            tokens: lead.tokens,
            asked: lead.asked_at.is_some(),
            told: false,
        });
    }

    fn save_subagent(&self, lead: &str, agent: &str, sub: &Sub) {
        self.save(&Context {
            log: sub.tail.path().to_string_lossy().into_owned(),
            lead: lead.to_owned(),
            agent: Some(agent.to_owned()),
            tokens: sub.tokens,
            asked: false,
            told: sub.told,
        });
    }
}

/// Compacts a lead through herdr, then tells it to continue, and says how it went.
async fn compact<H: HerdrApi>(
    leads: Arc<Leads<H>>,
    mut compaction: Compacted,
    done: mpsc::UnboundedSender<Compacted>,
) {
    let name = compaction.lead.clone();
    let wait = PromptWait {
        until: vec![AgentStatus::Idle, AgentStatus::Done],
        timeout: COMPACT_TIMEOUT,
    };
    compaction.outcome = if leads.waiting(&compaction.target) {
        Outcome::Waiting
    } else {
        let target = &compaction.target;
        let result = match leads.prompt(target, COMPACT, Some(&wait)).await {
            Ok(()) => leads.prompt(target, CONTINUE, None).await,
            Err(e) => Err(e),
        };
        match result {
            Ok(()) => Outcome::Done,
            Err(e) => {
                eprintln!(
                    "factory: monitor: cannot compact {name}: {e}; trying again in {}s",
                    RETRY.as_secs()
                );
                Outcome::Failed
            }
        }
    };
    // A stopped steward hears nothing; the compaction still happened.
    let _ = done.send(compaction);
}

/// Why `factory lead compact` leaves a lead the monitor is compacting.
fn monitor_compacting(name: &str) -> Failure {
    Failure::precondition(format!(
        "the monitor is compacting {name} already; see factory monitor status"
    ))
}

/// The message asking a lead to stop at its next natural break.
fn ask(tokens: u64) -> String {
    format!(
        "factory monitor: your context is at {}. At your next natural break (after the current \
         step finishes and its result is committed or written down), stop and wait; I will \
         compact you and then tell you to continue.",
        kilo(tokens)
    )
}

/// The message telling a lead one of its subagents passed the threshold.
fn tell(agent: &str, description: Option<&str>, tokens: u64, threshold: u64) -> String {
    let what = description.map(|d| format!(" ({d})")).unwrap_or_default();
    format!(
        "factory monitor: your subagent {agent}{what} is at {} context, past {}; hand its \
         ticket to a fresh agent at its next natural break.",
        kilo(tokens),
        kilo(threshold)
    )
}

async fn sleep_until(wake: Option<Instant>) {
    match wake {
        Some(at) => tokio::time::sleep_until(tokio::time::Instant::from_std(at)).await,
        None => std::future::pending().await,
    }
}

fn switched(running: bool, changed: bool) -> MonitorSwitch {
    MonitorSwitch { running, changed }
}

enum Woke {
    Leads,
    Files(std::io::Result<Vec<Change>>),
    Compacted(Compacted),
    Timer,
    Stop,
}

/// What the steward's task holds.
struct State {
    policy: Policy,
    projects: PathBuf,
    leads: BTreeMap<String, Watched>,
    /// Every watched directory, by its watch.
    dirs: HashMap<i32, Dir>,
    /// Whether the link to herdr is down, so it is logged once.
    down: bool,
}

struct Dir {
    path: PathBuf,
    role: Role,
}

/// What a watched directory holds.
#[derive(Clone)]
enum Role {
    /// Session logs, the leads' among them.
    Project,
    /// The lead's session directory, where `subagents` appears.
    Session,
    /// The lead's subagents' logs.
    Subagents(String),
}

/// One lead the steward watches, or the chief of staff.
struct Watched {
    /// What a prompt to it names: a lead's name, or the chief of staff's pane.
    target: String,
    chief: bool,
    /// The session herdr reports.
    session: Option<String>,
    log: Option<PathBuf>,
    /// None until the log exists.
    tail: Option<Tail>,
    tokens: Option<u64>,
    waiting: bool,
    idle_since: Option<Instant>,
    asked_at: Option<Instant>,
    compacting: bool,
    /// Not before this, after herdr failed a prompt.
    retry_at: Option<Instant>,
    subagents: BTreeMap<String, Sub>,
    /// Subagents that finished, which the steward no longer reads.
    finished: std::collections::BTreeSet<String>,
    /// Whether it has written its report and is idle, as herdr last said.
    finished_idle: bool,
}

impl Watched {
    fn new(log: Option<PathBuf>) -> Watched {
        Watched {
            target: String::new(),
            chief: false,
            session: None,
            log,
            tail: None,
            tokens: None,
            waiting: false,
            idle_since: None,
            asked_at: None,
            compacting: false,
            retry_at: None,
            subagents: BTreeMap::new(),
            finished: BTreeSet::new(),
            finished_idle: false,
        }
    }

    /// Whether its context still calls for an ask or a compaction, or one is under way.
    fn pending(&self, policy: &Policy) -> bool {
        self.compacting || self.tokens.is_some_and(|tokens| tokens >= policy.ask_at)
    }

    /// Whether it is a finished lead, sent back to work once, idle again with nothing pending.
    fn resting(&self, policy: &Policy) -> bool {
        self.finished_idle && !self.pending(policy)
    }
}

struct Sub {
    tail: Tail,
    description: Option<String>,
    tokens: Option<u64>,
    told: bool,
    retry_at: Option<Instant>,
}

/// A compaction the steward started, and whether it went through.
struct Compacted {
    lead: String,
    /// What the prompts name.
    target: String,
    log: Option<PathBuf>,
    outcome: Outcome,
    /// Sent by `factory lead compact`, not by the monitor's own compaction.
    by_hand: bool,
}

/// How a compaction went.
enum Outcome {
    Done,
    /// herdr refused or failed it: it is tried again after [`RETRY`].
    Failed,
    /// The lead registered a wait first: nothing was sent.
    Waiting,
}

/// Says in the daemon's log that a session log can't be read.
fn unreadable(log: &Path, e: &std::io::Error) {
    eprintln!(
        "factory: monitor: cannot read {}: {e}; its context stays as last read until it can be, \
         check its permissions",
        log.display()
    );
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
