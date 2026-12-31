//! The CI Gantry watches (spec #67, stories 25 to 29 and 42): for each configured repo, its
//! self-hosted runner fleet, its queued and running workflow jobs, and the latest check state of
//! main's latest head.
//!
//! A repo needs watching while its last answer showed a job not yet completed or an unfinished
//! workflow run on main's head. A read that fails keeps the last good answer, marked with why, so
//! a network blip shows as old numbers rather than as no runners.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::ci::{self, CheckRun, Verdict, WorkflowRun};
use crate::exit::Exit;
use crate::github::Hold;

/// The runner label of a job that runs an emulator: the kvm runners take it only with their host
/// floor of memory free (#166).
pub const KVM_LABEL: &str = "kvm";

/// The label of a job that asks for a web runner (an `e2e-web` browser).
pub const WEB_LABEL: &str = "web";

/// The labels GitHub gives a self-hosted runner on Linux by itself.
const ADDED_LABELS: [&str; 4] = ["self-hosted", "linux", "x64", "arm64"];

/// The GitHub owner whose repos, checked out in `~/Kode`, the CI watcher reads.
pub const OWNER: &str = "CPT-Dawn";

/// The starts of the labels of GitHub's own runners (`ubuntu-latest`, `windows-2022`,
/// `macos-14-xlarge`, `ubuntu-24.04-arm`): a job that asks for these alone runs off this PC.
pub const GITHUB_HOSTED_PREFIXES: [&str; 3] = ["ubuntu-", "windows-", "macos-"];

/// Whether `label` names one of GitHub's own runners, in any case.
pub fn is_github_hosted_label(label: &str) -> bool {
    GITHUB_HOSTED_PREFIXES.iter().any(|prefix| {
        label
            .get(..prefix.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
    })
}

/// What a kvm job books, in MB: ci-guard's `KVM_PEAK_MB`, about the class's measured peak.
pub const KVM_BOOKING_MB: i64 = 8192;

/// What a web job books, in MB: ci-guard's `WEB_PEAK_MB`.
pub const WEB_BOOKING_MB: i64 = 6144;

/// What any other self-hosted job books, in MB: ci-guard's `SMALL_PEAK_MB`.
pub const SMALL_BOOKING_MB: i64 = 2560;

/// A class of job on the owner's runners: it gives what a job books until one of its name in its
/// repo is measured (ADR 0006).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobClass {
    /// Asks for a `kvm` runner: it runs an emulator.
    Kvm,
    /// Asks for a `web` runner: it runs a browser.
    Web,
    /// Any other self-hosted job.
    Small,
}

impl JobClass {
    pub const ALL: [JobClass; 3] = [JobClass::Kvm, JobClass::Web, JobClass::Small];

    /// What a job of the class books, in MB, until one is measured: ci-guard's peaks.
    pub fn booking_mb(self) -> i64 {
        match self {
            JobClass::Kvm => KVM_BOOKING_MB,
            JobClass::Web => WEB_BOOKING_MB,
            JobClass::Small => SMALL_BOOKING_MB,
        }
    }

    /// The class as `gantry status` names it.
    pub fn word(self) -> &'static str {
        match self {
            JobClass::Kvm => "kvm",
            JobClass::Web => "web",
            JobClass::Small => "small",
        }
    }
}

/// What the daemon knows of the configured repos' CI.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ci {
    /// How many runners the owner runs across these repos; 0 when unset.
    pub expected: u32,
    /// The name prefixes of the runners on the VPS (`[ci] vps_runners`), for the daemon alone.
    #[serde(skip)]
    pub vps_runners: Vec<String>,
    /// This PC's runner slots (`[ci.slots]`), for the daemon alone: the name prefix of each
    /// slot's runners, and the labels they serve. Empty when unset: how many jobs may start here
    /// is not known.
    #[serde(skip)]
    pub slots: BTreeMap<String, Vec<String>>,
    /// Why the watcher watches nothing: the config can't be read.
    #[serde(default)]
    pub error: Option<String>,
    /// In the config's order.
    pub repos: Vec<RepoCi>,
    /// When the watcher reads next, in milliseconds since the epoch; none while nothing needs
    /// watching, when only a `gantry wait ci` on a watched repo wakes it.
    #[serde(default)]
    pub next: Option<i64>,
    /// Whether the machine config names no CI slice (`ciSlice`), as the daemon read it with this
    /// picture; false from a daemon from before it was said.
    #[serde(default)]
    pub no_slice: bool,
    /// While the daemon asks GitHub nothing, as its rate limit wants: the numbers stay as they
    /// were when the hold began.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold: Option<Hold>,
}

/// One repo's CI, as its last good answer showed it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoCi {
    /// `owner/name`.
    pub repo: String,
    /// When GitHub last answered every read, in milliseconds since the epoch; none before it
    /// ever has.
    pub seen: Option<i64>,
    /// Why the latest read failed; none when it answered.
    pub error: Option<String>,
    pub runners: Vec<Runner>,
    /// The jobs not yet completed.
    pub jobs: Vec<Job>,
    /// The latest completed jobs, newest first, with the times the database keeps.
    #[serde(default)]
    pub finished: Vec<Job>,
    /// Where [`MAIN`]'s latest head stands; none before it was ever read, and none while no
    /// check or workflow ran on that head (a repo with no CI).
    #[serde(default)]
    pub main: Option<Main>,
}

/// The branch whose latest head the watcher reads in each repo: with lean CI, its runs are the
/// only signal that what merged works together.
pub const MAIN: &str = "main";

/// A repo's [`MAIN`]: its latest head, and where that head's checks stand, by the newest run
/// of each.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Main {
    pub sha: String,
    pub state: MainState,
    /// Whether a workflow run on that head is still to run or running, whatever `state` says:
    /// one queued behind its concurrency group has no job yet, so only this keeps the repo
    /// watched until it ends.
    #[serde(default)]
    pub unfinished: bool,
    /// Since when that head is checked: when the earliest of its workflow runs still to run or
    /// running started, in milliseconds since the epoch. None once none is, or when GitHub
    /// gave no start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
    /// How the last finished check of main ended, while this one has not; none when not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<MainState>,
}

impl Main {
    /// Main at `sha` by its `checks` and `workflows`, after `before`.
    pub fn read(
        sha: String,
        checks: &[CheckRun],
        workflows: &[WorkflowRun],
        before: Option<&Main>,
    ) -> Main {
        let active = || workflows.iter().filter(|run| run.active());
        let main = Main {
            sha,
            state: MainState::of(checks, workflows),
            unfinished: active().next().is_some(),
            since: active().filter_map(|run| run.started).min(),
            last: None,
        };
        Main {
            last: (!main.settled()).then(|| before?.outcome()).flatten(),
            ..main
        }
    }

    /// Whether `state` is how the head's check ends: one failed build or test settles it, while
    /// an audit alone leaves the builds still running to say.
    fn settled(&self) -> bool {
        match self.state {
            MainState::Passing | MainState::Failing => true,
            MainState::Audit => !self.unfinished,
            MainState::Pending => false,
        }
    }

    /// How the last finished check of main ended, this one if it has.
    fn outcome(&self) -> Option<MainState> {
        if self.settled() {
            Some(self.state)
        } else {
            self.last
        }
    }

    /// The head's first 7 characters, as git abbreviates it.
    pub fn short(&self) -> &str {
        self.sha.get(..7).unwrap_or(&self.sha)
    }
}

/// One self-hosted runner.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Runner {
    pub id: u64,
    pub name: String,
    pub state: RunnerState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunnerState {
    Idle,
    Busy,
    Offline,
}

impl RunnerState {
    /// Each state with GitHub's `status` and `busy` for it.
    const GITHUB: [(RunnerState, &'static str, bool); 3] = [
        (RunnerState::Busy, "online", true),
        (RunnerState::Idle, "online", false),
        (RunnerState::Offline, "offline", false),
    ];

    /// From GitHub's `status` (`online` or `offline`) and `busy`: offline for any other.
    pub fn of(status: &str, busy: bool) -> RunnerState {
        Self::GITHUB
            .into_iter()
            .find(|&(_, s, b)| s == status && b == busy)
            .map_or(RunnerState::Offline, |(state, _, _)| state)
    }

    /// GitHub's `status` and `busy` for this state: [`RunnerState::of`] reversed.
    pub fn github(self) -> (&'static str, bool) {
        Self::GITHUB
            .into_iter()
            .find(|&(state, _, _)| state == self)
            .map_or(("offline", false), |(_, status, busy)| (status, busy))
    }
}

/// One job of a workflow run. Its times are milliseconds since the epoch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub id: u64,
    pub run_id: u64,
    pub name: String,
    /// `queued`, `in_progress`, `completed`, ...
    pub status: String,
    pub conclusion: Option<String>,
    /// The runner it runs or ran on.
    pub runner: Option<String>,
    /// When it was queued.
    pub queued: Option<i64>,
    /// When a runner took it; none while it waits, whatever GitHub's `started_at` says then.
    pub started: Option<i64>,
    /// When it completed.
    pub finished: Option<i64>,
    /// The labels its `runs-on` asks a runner for; none from a daemon from before they were read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
}

impl Job {
    /// Whether its `runs-on` names `label`; GitHub matches labels in any case.
    pub fn asks_for(&self, label: &str) -> bool {
        self.labels.iter().any(|l| l.eq_ignore_ascii_case(label))
    }

    /// Whether a runner with the labels `served`, beside those GitHub adds itself
    /// ([`ADDED_LABELS`]), may take it.
    fn fits(&self, served: &[String]) -> bool {
        self.labels
            .iter()
            .filter(|label| !ADDED_LABELS.iter().any(|l| l.eq_ignore_ascii_case(label)))
            .all(|label| served.iter().any(|l| l.eq_ignore_ascii_case(label)))
    }

    pub fn completed(&self) -> bool {
        self.status == "completed"
    }

    /// Whether it runs on GitHub's own runners: every label it asks for is one of theirs
    /// ([`is_github_hosted_label`]). Any other label (`self-hosted`, `kvm`, `linux`) puts it
    /// on the owner's runners, whether or not it names `self-hosted`.
    pub fn on_github_runners(&self) -> bool {
        self.labels
            .iter()
            .all(|label| is_github_hosted_label(label))
    }

    /// The class of runner work the job is on the owner's runners (#176): kvm, then web, then
    /// small; none for a job on GitHub's own runners ([`Job::on_github_runners`]), which takes
    /// nothing from this PC.
    pub fn class(&self) -> Option<JobClass> {
        if self.on_github_runners() {
            None
        } else if self.asks_for(KVM_LABEL) {
            Some(JobClass::Kvm)
        } else if self.asks_for(WEB_LABEL) {
            Some(JobClass::Web)
        } else {
            Some(JobClass::Small)
        }
    }

    /// Waiting for a runner: neither running nor completed.
    pub fn waiting(&self) -> bool {
        !self.completed() && self.status != "in_progress"
    }
}

/// Where the checks of main's head stand.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MainState {
    /// Every check finished and none failed.
    Passing,
    /// Some check that is no security check finished and failed.
    Failing,
    /// Only security checks failed ([`ci::is_security`]).
    Audit,
    /// None failed, and some check is still going or none has reported yet.
    Pending,
}

impl MainState {
    /// Where a head's runs stand, by the newest run of each check: failing as soon as one
    /// failed, even while others run, and once all finished with one cancelled. It is not
    /// passing, nor failing on a cancelled run alone, while one of its `workflows` is still to
    /// run or running ([`ci::head_verdict`]). Where every such run is a security check
    /// ([`ci::is_security`]), it is an audit and not failing.
    pub fn of(runs: &[CheckRun], workflows: &[WorkflowRun]) -> MainState {
        let broken = |bad: &[CheckRun]| {
            if bad.iter().all(|run| ci::is_security(run, workflows)) {
                MainState::Audit
            } else {
                MainState::Failing
            }
        };
        let mut failed = ci::latest(runs);
        failed.retain(|run| run.bucket() == ci::Bucket::Failed);
        match ci::head_verdict(runs, workflows) {
            Verdict::Finished(tally) if tally.exit() == Exit::Ok => MainState::Passing,
            Verdict::Finished(tally) => broken(&[tally.failed, tally.cancelled].concat()),
            _ if failed.is_empty() => MainState::Pending,
            _ => broken(&failed),
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            MainState::Passing => "passing",
            MainState::Failing => "failing",
            MainState::Audit => "audit",
            MainState::Pending => "pending",
        }
    }

    /// The owner's word for it, as the cockpit and `gantry status` show it: `green`, `red`,
    /// `audit` or `running`.
    pub fn shown(self) -> &'static str {
        match self {
            MainState::Passing => "green",
            MainState::Failing => "red",
            MainState::Audit => "audit",
            MainState::Pending => "running",
        }
    }

    /// The state [`MainState::word`] names; pending for a word it never gives.
    pub fn parse(word: &str) -> MainState {
        [MainState::Passing, MainState::Failing, MainState::Audit]
            .into_iter()
            .find(|state| state.word() == word)
            .unwrap_or(MainState::Pending)
    }
}

/// The `owner/name` a git remote's URL names on github.com, in any way git writes one
/// (`git@github.com:o/n.git`, `https://github.com/o/n`, `ssh://git@github.com/o/n.git`);
/// none for a remote elsewhere, or one that names no repo.
pub fn github_repo(url: &str) -> Option<String> {
    let url = url.trim();
    let path = if let Some(rest) = url.strip_prefix("git@github.com:") {
        rest
    } else {
        let rest = url
            .strip_prefix("https://")
            .or_else(|| url.strip_prefix("http://"))
            .or_else(|| url.strip_prefix("ssh://"))?;
        let host = rest.split('/').next()?;
        let host = host.rsplit('@').next()?;
        if !host.eq_ignore_ascii_case("github.com") {
            return None;
        }
        rest.split_once('/')?.1
    };
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    is_repo(path).then(|| path.to_owned())
}

/// Whether `repo` reads as `owner/name`.
pub fn is_repo(repo: &str) -> bool {
    let part = |part: &str| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    };
    matches!(repo.split_once('/'), Some((owner, name)) if part(owner) && part(name))
}

impl RepoCi {
    /// A job not yet completed or an unfinished workflow run on main's head, as its last answer
    /// showed.
    pub fn needs_watching(&self) -> bool {
        self.jobs.iter().any(|job| !job.completed())
            || self.main.as_ref().is_some_and(|main| main.unfinished)
    }

    /// `running 2h 5m` and `, was green` for a main still checked at `now`: how long its head has
    /// been, in whole minutes, and how the last finished check of main ended. The age is counted
    /// to the last good answer while its read fails, and left out in the first minute or when
    /// the start is not known; the second part is empty when the last end is not.
    pub fn running(&self, now: i64) -> (String, String) {
        let main = self.main.as_ref();
        let until = self.error.as_ref().and(self.seen).unwrap_or(now);
        let minutes = main
            .and_then(|main| main.since)
            .map_or(0, |since| (until - since) / 60_000);
        let mut running = MainState::Pending.shown().to_owned();
        if minutes > 0 {
            running.push_str(&format!(" {}", crate::cockpit::age(minutes * 60_000)));
        }
        let was = main
            .and_then(|main| main.last)
            .map_or_else(String::new, |last| format!(", was {}", last.shown()));
        (running, was)
    }

    /// Whether it answered with no CI run on [`MAIN`]: nothing of its CI to show. While GitHub
    /// is `unreachable`, a repo last seen with none still has none, though its read now fails.
    pub fn without_ci(&self, unreachable: bool) -> bool {
        self.seen.is_some() && (self.error.is_none() || unreachable) && self.main.is_none()
    }
}

/// The fleet across every repo, as the bar sums it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tally {
    pub busy: usize,
    pub idle: usize,
    pub offline: usize,
    /// Expected runners that no repo lists.
    pub missing: usize,
    /// The runners to count busy ones against: the expected number, or the listed ones when
    /// more are listed or none is expected.
    pub total: usize,
    /// Jobs waiting for a runner.
    pub queued: usize,
    /// When the longest-waiting of them was queued.
    pub oldest: Option<i64>,
    /// Jobs on a runner now.
    pub running: usize,
}

impl Tally {
    /// `2/7 busy, 1 offline, 2 missing`.
    pub fn runners_text(&self) -> String {
        let mut text = format!("{}/{} busy", self.busy, self.total);
        if self.offline > 0 {
            text.push_str(&format!(", {} offline", self.offline));
        }
        if self.missing > 0 {
            text.push_str(&format!(", {} missing", self.missing));
        }
        text
    }

    /// `3 queued, oldest 12m` at `now`, or `none queued`.
    pub fn queue_text(&self, now: i64) -> String {
        match (self.queued, self.oldest) {
            (0, _) => "none queued".to_owned(),
            (queued, Some(oldest)) => format!(
                "{queued} queued, oldest {}",
                crate::lab::ago(now / 1000, oldest / 1000)
            ),
            (queued, None) => format!("{queued} queued"),
        }
    }
}

/// Whether the runner `name` is on the VPS: it starts with one of `prefixes` (`[ci] vps_runners`).
/// An empty prefix names no runner.
pub fn is_vps_runner(prefixes: &[String], name: &str) -> bool {
    prefixes
        .iter()
        .any(|prefix| !prefix.is_empty() && name.starts_with(prefix.as_str()))
}

/// The `jobs` that find a slot of `free` (each slot's labels), one job a slot, an earlier job
/// before a later one. An earlier job moves to another slot it may take where that leaves room for
/// a later one, so no slot that a job could take stays empty.
fn seated<'a>(jobs: Vec<(&'a Job, i64)>, free: &[&[String]]) -> Vec<(&'a Job, i64)> {
    let mut held = vec![None; free.len()];
    jobs.into_iter()
        .filter(|&(job, _)| seat(job, free, &mut held, &mut vec![false; free.len()]))
        .collect()
}

/// Gives `job` a slot of `free`, moving the jobs that hold them (`held`) where it must; whether
/// it got one. `tried` marks the slots already looked at for it.
fn seat<'a>(
    job: &'a Job,
    free: &[&[String]],
    held: &mut Vec<Option<&'a Job>>,
    tried: &mut Vec<bool>,
) -> bool {
    for slot in 0..free.len() {
        if tried[slot] || !job.fits(free[slot]) {
            continue;
        }
        tried[slot] = true;
        if held[slot].is_none_or(|holder| seat(holder, free, held, tried)) {
            held[slot] = Some(job);
            return true;
        }
    }
    false
}

impl Ci {
    /// What CI books, in MB (#176): the class booking of each job running across the repos, and of
    /// each one waiting that a runner here may take, so idle CI books nothing and holds no memory
    /// against stacks.
    /// None while what runs isn't known: no repo is watched, the config can't be read, or a repo
    /// has never answered, its latest read failed, or it has work going on while GitHub may not be
    /// asked. Then the CI slice keeps its whole headroom.
    pub fn ci_booked_mb(&self) -> Option<i64> {
        self.ci_booked_mb_by(|_, _, class| class.booking_mb())
    }

    /// What CI books, in MB, as [`Ci::ci_booked_mb`] counts it, with each job at `need` of its
    /// repo, name and class: its learned need (ADR 0006). A kvm job is counted here once, at its
    /// need, with no floor beside it. A job running on the VPS takes nothing here.
    ///
    /// With [`Ci::slots`] set, a waiting job books only a slot no running job holds, one job a
    /// slot and the largest needs first (#410): the rest can't start here yet, so they hold no
    /// memory. A running job books whether or not its runner is one of the slots'.
    pub fn ci_booked_mb_by(&self, need: impl Fn(&str, &str, JobClass) -> i64) -> Option<i64> {
        let unknown = self.error.is_some()
            || self.repos.is_empty()
            || self.repos.iter().any(|repo| {
                repo.seen.is_none()
                    || repo.error.is_some()
                    || (self.hold.is_some() && repo.needs_watching())
            });
        if unknown {
            return None;
        }
        let (mut waiting, running): (Vec<_>, Vec<_>) = self
            .repos
            .iter()
            .flat_map(|repo| repo.jobs.iter().map(move |job| (repo, job)))
            .filter(|(_, job)| !job.completed() && !self.on_vps(job))
            .filter_map(|(repo, job)| Some((job, need(&repo.repo, &job.name, job.class()?).max(0))))
            .partition(|(job, _)| job.waiting());
        if !self.slots.is_empty() {
            let mut free = self.slots.clone();
            for held in running.iter().filter_map(|(job, _)| self.slot_of(job)) {
                free.remove(held);
            }
            let free: Vec<&[String]> = free.values().map(Vec::as_slice).collect();
            waiting.sort_by_key(|&(_, mb)| Reverse(mb));
            waiting = seated(waiting, &free);
        }
        Some(
            running
                .iter()
                .chain(&waiting)
                .map(|&(_, mb)| mb)
                .fold(0, i64::saturating_add),
        )
    }

    /// The prefix of the slot whose runner `job` runs on, the longest that fits its name.
    fn slot_of(&self, job: &Job) -> Option<&String> {
        let runner = job.runner.as_ref()?;
        self.slots
            .keys()
            .filter(|prefix| runner.starts_with(prefix.as_str()))
            .max_by_key(|prefix| prefix.len())
    }

    /// Whether `job` runs or ran on the VPS. One still queued has no runner yet, and may land here.
    pub fn on_vps(&self, job: &Job) -> bool {
        let runner = job.runner.as_ref();
        runner.is_some_and(|runner| is_vps_runner(&self.vps_runners, runner))
    }

    /// Whether self-hosted runners are watched: the config expects some (`[ci] expected`), or a
    /// job of the watched repos, waiting, running or finished, asked for one and isn't on the VPS.
    pub fn self_hosted_watched(&self) -> bool {
        self.expected > 0
            || self
                .repos
                .iter()
                .flat_map(|repo| repo.jobs.iter().chain(&repo.finished))
                .any(|job| !job.on_github_runners() && !self.on_vps(job))
    }

    /// Whether self-hosted runners are watched while the machine config names no CI slice: their
    /// jobs are booked, but nothing guards their processes or bounds their memory.
    pub fn slice_missing(&self) -> bool {
        self.no_slice && self.self_hosted_watched()
    }

    /// Whether any repo has answered.
    pub fn answered(&self) -> bool {
        self.repos.iter().any(|repo| repo.seen.is_some())
    }

    /// Since when the numbers are old: the last good answer of the oldest repo whose latest
    /// read failed, or the start of the hold; none while every repo that answered answers still.
    pub fn stale_since(&self) -> Option<i64> {
        let held = self.hold.filter(|_| self.answered()).map(|hold| hold.since);
        self.repos
            .iter()
            .filter(|repo| repo.error.is_some())
            .filter_map(|repo| repo.seen)
            .chain(held)
            .min()
    }

    /// Why nothing can be shown: the config can't be read, or a repo never answered.
    pub fn error(&self) -> Option<String> {
        let mut why: Vec<String> = self.error.iter().cloned().collect();
        why.extend(
            self.repos
                .iter()
                .filter(|repo| repo.seen.is_none())
                .filter_map(|repo| Some(format!("{}: {}", repo.repo, repo.error.as_ref()?))),
        );
        (!why.is_empty()).then(|| why.join("; "))
    }

    /// Whether the owner watches repos, or tried to: the bar's CI chip and card and the status
    /// screen's CI row show then.
    pub fn shown(&self) -> bool {
        !self.repos.is_empty() || self.error.is_some()
    }

    /// `stale 4m · main red shop@42fdcd8 · main running 12m web@0b1c2d3, was green · 2/7 busy,
    /// 1 offline · 3 queued, oldest 12m`: how old the numbers are while a read fails, each red
    /// main, each with only an audit failing, each other main, the runners and the queue, the
    /// least needed last where a screen cuts it.
    pub fn summary(&self, now: i64) -> String {
        if !self.answered() {
            return match self.error() {
                Some(why) => format!("unread: {why}"),
                None => "not read yet".to_owned(),
            };
        }
        let tally = self.tally();
        let mut parts = Vec::new();
        if let Some(since) = self.stale_since() {
            parts.push(format!(
                "stale {}",
                crate::lab::ago(now / 1000, since / 1000)
            ));
        }
        let mut mains: Vec<(&RepoCi, &Main)> = self
            .repos
            .iter()
            .filter_map(|repo| Some((repo, repo.main.as_ref()?)))
            .collect();
        mains.sort_by_key(|(_, main)| match main.state {
            MainState::Failing => 0,
            MainState::Audit => 1,
            MainState::Passing | MainState::Pending => 2,
        });
        parts.extend(mains.into_iter().map(|(repo, main)| {
            let name = repo.repo.rsplit('/').next().unwrap_or(&repo.repo);
            let at = format!("{name}@{}", main.short());
            if main.state == MainState::Pending {
                let (running, was) = repo.running(now);
                format!("main {running} {at}{was}")
            } else {
                format!("main {} {at}", main.state.shown())
            }
        }));
        parts.push(tally.runners_text());
        parts.push(tally.queue_text(now));
        parts.join(" · ")
    }

    pub fn tally(&self) -> Tally {
        let mut tally = Tally::default();
        for repo in &self.repos {
            for runner in &repo.runners {
                match runner.state {
                    RunnerState::Busy => tally.busy += 1,
                    RunnerState::Idle => tally.idle += 1,
                    RunnerState::Offline => tally.offline += 1,
                }
            }
            for job in repo.jobs.iter().filter(|job| !job.completed()) {
                if job.waiting() {
                    tally.queued += 1;
                    tally.oldest = match (tally.oldest, job.queued) {
                        (Some(a), Some(b)) => Some(a.min(b)),
                        (a, b) => a.or(b),
                    };
                } else {
                    tally.running += 1;
                }
            }
        }
        let listed = tally.busy + tally.idle + tally.offline;
        let expected = usize::try_from(self.expected).unwrap_or(usize::MAX);
        tally.missing = expected.saturating_sub(listed);
        tally.total = expected.max(listed);
        tally
    }
}
