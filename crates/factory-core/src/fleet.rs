//! The CI the factory watches (spec #67, stories 25 to 29 and 42): for each configured repo, its
//! self-hosted runner fleet, its queued and running workflow jobs, and the latest check state of
//! each open `factory/*` pull request and of main's latest head.
//!
//! A repo needs watching while its last answer showed an open factory pull request, a job not
//! yet completed or an unfinished workflow run on main's head. A read that fails keeps the last
//! good answer, marked with why, so a network blip shows as old numbers rather than as no
//! runners.

use serde::{Deserialize, Serialize};

use crate::ci::{self, CheckRun, Verdict, WorkflowRun};
use crate::exit::Exit;

/// The branches whose pull requests the factory opened.
pub const BRANCH_PREFIX: &str = "factory/";

/// The runner label of a job that runs an emulator: the kvm runners take it only with their host
/// floor of memory free (#166).
pub const KVM_LABEL: &str = "kvm";

/// The label of a job that asks for a web runner (an `e2e-web` browser).
pub const WEB_LABEL: &str = "web";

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

/// A class of job on the owner's runners: each books its own learned need (ADR 0006), measured
/// from the CI slice's peaks while one of its jobs ran alone, its booking below until measured.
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

    /// The class as the ledger and `factory status` name it.
    pub fn word(self) -> &'static str {
        match self {
            JobClass::Kvm => "kvm",
            JobClass::Web => "web",
            JobClass::Small => "small",
        }
    }

    pub fn from_word(word: &str) -> Option<JobClass> {
        JobClass::ALL.into_iter().find(|class| class.word() == word)
    }
}

/// What the daemon knows of the configured repos' CI.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ci {
    /// How many runners the owner runs across these repos; 0 when unset.
    pub expected: u32,
    /// Why the watcher watches nothing: the config can't be read.
    #[serde(default)]
    pub error: Option<String>,
    /// In the config's order.
    pub repos: Vec<RepoCi>,
    /// When the watcher reads next, in milliseconds since the epoch; none while nothing needs
    /// watching, when only a `factory wait ci` on a watched repo wakes it.
    #[serde(default)]
    pub next: Option<i64>,
    /// Whether the machine config names no CI slice (`ciSlice`), as the daemon read it with this
    /// picture; false from a daemon from before it was said.
    #[serde(default)]
    pub no_slice: bool,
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
    /// The open pull requests from `factory/*` branches.
    pub pulls: Vec<Pull>,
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
    pub state: PullState,
    /// Whether a workflow run on that head is still to run or running, whatever `state` says:
    /// one queued behind its concurrency group has no job yet, so only this keeps the repo
    /// watched until it ends.
    #[serde(default)]
    pub unfinished: bool,
}

impl Main {
    /// `red`, `green` or `pending`.
    pub fn word(&self) -> &'static str {
        match self.state {
            PullState::Failing => "red",
            PullState::Passing => "green",
            PullState::Pending => "pending",
        }
    }

    /// The head's first 7 characters, as git abbreviates it.
    pub fn short(&self) -> &str {
        self.sha.get(..7).unwrap_or(&self.sha)
    }

    /// Where a person reads the head of `repo` (`owner/name`).
    pub fn url(&self, repo: &str) -> String {
        format!("https://github.com/{repo}/commit/{}", self.sha)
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

    /// The memory, in MB, the job's class books by default while it waits or runs: its class's
    /// [`JobClass::booking_mb`], nothing for a job on GitHub's own runners.
    pub fn booking_mb(&self) -> i64 {
        self.class().map_or(0, JobClass::booking_mb)
    }

    /// Waiting for a runner: neither running nor completed.
    pub fn waiting(&self) -> bool {
        !self.completed() && self.status != "in_progress"
    }
}

/// An open pull request from a `factory/*` branch, and where its head's checks stand.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pull {
    pub number: u64,
    pub branch: String,
    pub url: String,
    pub state: PullState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PullState {
    /// Every check finished and none failed.
    Passing,
    /// Some check finished and failed.
    Failing,
    /// Some check is still going, or none has reported yet.
    Pending,
}

impl PullState {
    /// Where a head's runs stand, by the newest run of each check: failing as soon as one
    /// failed, even while others run, and once all finished with one cancelled.
    pub fn of(runs: &[CheckRun]) -> PullState {
        PullState::of_head(runs, &[])
    }

    /// [`PullState::of`] for a head whose workflow runs were read too: it is not passing,
    /// nor failing on a cancelled run alone, while one is still to run or running
    /// ([`ci::head_verdict`]).
    pub fn of_head(runs: &[CheckRun], workflows: &[WorkflowRun]) -> PullState {
        if ci::latest(runs)
            .iter()
            .any(|run| run.bucket() == ci::Bucket::Failed)
        {
            return PullState::Failing;
        }
        match ci::head_verdict(runs, workflows) {
            Verdict::Pending { .. } | Verdict::Between => PullState::Pending,
            Verdict::Finished(tally) if tally.exit() == Exit::Ok => PullState::Passing,
            Verdict::Finished(_) => PullState::Failing,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            PullState::Passing => "passing",
            PullState::Failing => "failing",
            PullState::Pending => "pending",
        }
    }

    /// The state [`PullState::word`] names; pending for a word it never gives.
    pub fn parse(word: &str) -> PullState {
        [PullState::Passing, PullState::Failing]
            .into_iter()
            .find(|state| state.word() == word)
            .unwrap_or(PullState::Pending)
    }
}

/// Whether `branch` is one the factory works on.
pub fn is_factory_branch(branch: &str) -> bool {
    branch.starts_with(BRANCH_PREFIX)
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
    /// An open factory pull request, a job not yet completed or an unfinished workflow run on
    /// main's head, as its last answer showed.
    pub fn needs_watching(&self) -> bool {
        !self.pulls.is_empty()
            || self.jobs.iter().any(|job| !job.completed())
            || self.main.as_ref().is_some_and(|main| main.unfinished)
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
    pub failing: usize,
    pub pending: usize,
    /// Repos whose main's latest head failed.
    pub main_failing: usize,
    /// Repos whose main's latest head is still checked.
    pub main_pending: usize,
}

/// Where the watched CI stands, as the bar's chip shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// No repo has answered yet.
    Unknown,
    /// A repo's main failed on its latest head: louder than a pull request, as everything
    /// merged after it lands on red.
    MainFailing,
    /// An open factory pull request has a failed check.
    Failing,
    /// A pull request's or main's checks or a job are still going.
    Busy,
    /// Nothing failing and nothing going.
    Passing,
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

impl Ci {
    /// The jobs waiting or running, across the repos, that ask for a self-hosted kvm runner
    /// ([`KVM_LABEL`]), as the last answers showed them.
    pub fn kvm_jobs(&self) -> u32 {
        let jobs = self
            .repos
            .iter()
            .flat_map(|repo| &repo.jobs)
            .filter(|job| !job.completed() && !job.on_github_runners() && job.asks_for(KVM_LABEL))
            .count();
        u32::try_from(jobs).unwrap_or(u32::MAX)
    }

    /// What CI books, in MB (#176): the class booking of each job waiting or running across
    /// the repos, so idle CI books nothing and holds no memory against stacks and leads.
    /// None while what runs isn't known: no repo is watched, the config can't be read, or a repo
    /// has never answered or its latest read failed. Then the CI slice keeps its whole headroom.
    pub fn ci_booked_mb(&self) -> Option<i64> {
        self.ci_booked_mb_by(|_, class| class.booking_mb())
    }

    /// What CI books, in MB, as [`Ci::ci_booked_mb`] counts it, with each job waiting or running
    /// at `need` of its repo and class: its learned need (ADR 0006). A kvm job is counted here
    /// once, at its need, with no floor beside it.
    pub fn ci_booked_mb_by(&self, need: impl Fn(&str, JobClass) -> i64) -> Option<i64> {
        let unknown = self.error.is_some()
            || self.repos.is_empty()
            || self
                .repos
                .iter()
                .any(|repo| repo.seen.is_none() || repo.error.is_some());
        if unknown {
            return None;
        }
        Some(
            self.repos
                .iter()
                .flat_map(|repo| repo.jobs.iter().map(move |job| (repo, job)))
                .filter(|(_, job)| !job.completed())
                .filter_map(|(repo, job)| Some(need(&repo.repo, job.class()?).max(0)))
                .fold(0, i64::saturating_add),
        )
    }

    /// Whether self-hosted runners are watched: the config expects some (`[ci] expected`), or a
    /// job of the watched repos, waiting, running or finished, asked for one.
    pub fn self_hosted_watched(&self) -> bool {
        self.expected > 0
            || self
                .repos
                .iter()
                .flat_map(|repo| repo.jobs.iter().chain(&repo.finished))
                .any(|job| !job.on_github_runners())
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

    pub fn mark(&self) -> Mark {
        if !self.answered() {
            return Mark::Unknown;
        }
        let tally = self.tally();
        if tally.main_failing > 0 {
            Mark::MainFailing
        } else if tally.failing > 0 {
            Mark::Failing
        } else if tally.pending + tally.main_pending + tally.queued + tally.running > 0 {
            Mark::Busy
        } else {
            Mark::Passing
        }
    }

    /// Since when the numbers are old: the last good answer of the oldest repo whose latest
    /// read failed; none while every repo that answered answers still.
    pub fn stale_since(&self) -> Option<i64> {
        self.repos
            .iter()
            .filter(|repo| repo.error.is_some())
            .filter_map(|repo| repo.seen)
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

    /// `stale 4m · main red shop@42fdcd8 · PRs 1 failing, 1 pending · main green web@0b1c2d3 ·
    /// 2/7 busy, 1 offline · 3 queued, oldest 12m`: how old the numbers are while a read
    /// fails, each red main, the open factory pull requests, each other main, the runners and
    /// the queue, the least needed last where a screen cuts it.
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
        let mains = |red: bool| {
            self.repos.iter().filter_map(move |repo| {
                let main = repo.main.as_ref()?;
                let name = repo.repo.rsplit('/').next().unwrap_or(&repo.repo);
                ((main.state == PullState::Failing) == red)
                    .then(|| format!("main {} {name}@{}", main.word(), main.short()))
            })
        };
        parts.extend(mains(true));
        let pulls: usize = self.repos.iter().map(|repo| repo.pulls.len()).sum();
        let passing = pulls - tally.failing - tally.pending;
        let states: Vec<String> = [
            (tally.failing, PullState::Failing),
            (tally.pending, PullState::Pending),
            (passing, PullState::Passing),
        ]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, state)| format!("{count} {}", state.word()))
        .collect();
        parts.push(if states.is_empty() {
            "no open PRs".to_owned()
        } else {
            format!("PRs {}", states.join(", "))
        });
        parts.extend(mains(false));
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
            for pull in &repo.pulls {
                match pull.state {
                    PullState::Failing => tally.failing += 1,
                    PullState::Pending => tally.pending += 1,
                    PullState::Passing => {}
                }
            }
            match repo.main.as_ref().map(|main| main.state) {
                Some(PullState::Failing) => tally.main_failing += 1,
                Some(PullState::Pending) => tally.main_pending += 1,
                Some(PullState::Passing) | None => {}
            }
        }
        let listed = tally.busy + tally.idle + tally.offline;
        let expected = usize::try_from(self.expected).unwrap_or(usize::MAX);
        tally.missing = expected.saturating_sub(listed);
        tally.total = expected.max(listed);
        tally
    }
}
