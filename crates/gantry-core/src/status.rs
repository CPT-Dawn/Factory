//! `gantry status`: what the daemon holds, as one record and as one screen.
//!
//! The record ([`Status`]) is what `--json` prints, every field of it. The screen ([`screen`])
//! is the same record cut to fit 24 rows of [`COLUMNS`] columns for a lab of three slots and
//! three review backends: a section that has more rows than its cap says how many
//! it left out.

use serde::{Deserialize, Serialize};

use crate::agy::Group;
use crate::lab::{ago, base_name};
use crate::timestamp::Timestamp;
use crate::usage::{GroupWindow, QuotaGroup, UsageReading, WindowKind, WindowState};

/// Everything `gantry status` shows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    /// The daemon's clock, milliseconds since the epoch.
    pub now: i64,
    pub lab: Lab,
    /// The configured review backends, in the order they are tried.
    pub review: Vec<Backend>,
    /// The reviews waiting for a slot, oldest first (#189); none from a daemon from before they
    /// were shown.
    #[serde(default)]
    pub review_queue: Vec<QueuedReview>,
    /// The Claude plan's 5-hour window, and whether a session may dispatch.
    pub claude: Claude,
    /// The Codex plan's windows, and whether a review may dispatch on it.
    #[serde(default)]
    pub codex: Codex,
    /// agy's quota groups, each with its windows.
    #[serde(default)]
    pub agy: Agy,
    pub waits: Vec<Wait>,
    /// The watched repos' runner fleets, queued jobs and main's checks.
    #[serde(default)]
    pub ci: crate::fleet::Ci,
    /// What GitHub's rate limit leaves the owner's token.
    #[serde(default)]
    pub github: crate::github::Shown,
    /// The PC's memory and CPU load; the cockpit feed shows neither (v3 on), so they stay here.
    #[serde(default)]
    pub host: Host,
    /// The last `gantry doctor` run; none before the first.
    #[serde(default)]
    pub doctor: Option<crate::doctor::Tally>,
    /// The trials' verdicts and the new models that no `gantry status` has shown yet.
    #[serde(default)]
    pub trials: Vec<String>,
}

/// The PC's memory and CPU load.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Host {
    /// `MemTotal`, in MB; 0 when it can't be read.
    pub total_mb: i64,
    /// `MemAvailable`, in MB.
    pub available_mb: i64,
    /// The 1-minute load average over the CPUs, in whole percent; none when it can't be read.
    pub cpu_percent: Option<u32>,
}

/// The lab's leases, slots and queue.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lab {
    /// By id.
    pub leases: Vec<Lease>,
    /// By project, then slot: every slot the lab has used.
    pub slots: Vec<Slot>,
    /// Slots set aside for a lead's implementers, by id.
    pub reservations: Vec<Reservation>,
    /// Oldest first.
    pub queue: Vec<Queued>,
    /// The running jobs (`devlab job`), by id; the waiting ones are in `queue`.
    #[serde(default)]
    pub jobs: Vec<Job>,
    /// What is free after the CI slice's headroom (none without a slice), in MB (#84); none from a
    /// daemon from before it was counted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mem_after_ci_mb: Option<i64>,
    /// What one more claim may use, part by part (#166); none from a daemon from before it was
    /// counted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room: Option<crate::lab::room::Room>,
    /// The host floor, and the learned need of each kind of claim (ADR 0006, #226); none from
    /// a daemon from before they were learned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs: Option<crate::admission::LearnedNeeds>,
    /// Whether the stack sweep has a change to the lab still to look at: what the bar says of
    /// the stacks may be about to change. False from a daemon from before it was said.
    #[serde(default)]
    pub stacks_checking: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lease {
    pub id: i64,
    pub project: Option<String>,
    pub slot: Option<u32>,
    pub worktree: String,
    /// `<comm>:<pid>` of the owner.
    pub owner: String,
    /// Seconds since the epoch.
    pub created: i64,
    pub touched: i64,
    /// The serials of the devices it holds.
    pub devices: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Slot {
    pub project: String,
    pub slot: u32,
    /// The lease that holds it; none when it is free.
    pub lease: Option<i64>,
    /// The reservation that holds it; none when it is free or leased.
    pub reservation: Option<i64>,
    pub last_worktree: Option<String>,
    /// devlab started its stack, so the idle timer may stop it.
    pub stack_ours: bool,
    /// A `release --stop-stack` is stopping its stack.
    pub stopping: bool,
    pub idle_since: Option<i64>,
}

/// A slot set aside for one of a lead's implementers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reservation {
    pub id: i64,
    pub project: String,
    pub slot: u32,
    /// The lead's worktree.
    pub worktree: String,
    /// `<comm>:<pid>` of the lead.
    pub owner: String,
    /// Seconds since the epoch.
    pub created: i64,
}

/// A running `devlab job` and its booking.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub id: i64,
    pub name: String,
    pub repo: String,
    pub worktree: String,
    /// `<comm>:<pid>` of the owner.
    pub owner: String,
    /// What it booked, in MB.
    pub need_mb: i64,
    /// What it holds of that now and can't give back; none before its first process.
    pub held_mb: Option<i64>,
    /// The most it was seen to hold: what its name's need is learned from.
    pub peak_mb: Option<i64>,
    /// Seconds since the epoch.
    pub created: i64,
}

impl Job {
    /// `4.5 GB booked, 1.2 GB held`.
    pub fn booking(&self) -> String {
        use crate::lab::memory::gb;
        let held = gb(self.held_mb.unwrap_or(0));
        format!("{} GB booked, {held} GB held", gb(self.need_mb))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Queued {
    pub id: i64,
    /// `<owner label> @ <worktree name>`, and for a job `job <name>` after it.
    pub label: String,
    pub project: Option<String>,
    /// Seconds since the epoch.
    pub created: i64,
    /// When the request gives up, in milliseconds since the epoch.
    pub deadline_ms: Option<i64>,
    /// What a job books once it runs, in MB; none for any other request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub need_mb: Option<i64>,
}

/// A review waiting for a slot on a backend.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedReview {
    /// The review's label, such as `t12-r1`; none from a review that named none.
    pub label: Option<String>,
    /// The repo it reviews, as the review named it.
    pub repo: Option<String>,
    pub tier: Option<String>,
    /// When it began to wait, in milliseconds since the epoch.
    pub since: i64,
    /// The backends with quota whose slots it waits for. Empty until this daemon has looked: a
    /// place an earlier daemon kept names none before its review asks again.
    #[serde(default)]
    pub waits_for: Vec<String>,
    /// The same-vendor backend it takes when no other slot frees in time; none when that one
    /// has no room either.
    #[serde(default)]
    pub stand_in: Option<StandIn>,
}

/// The same-vendor backend a waiting review falls back to, and when.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandIn {
    pub backend: String,
    /// In milliseconds since the epoch.
    pub at: i64,
}

/// One review backend's quota and load.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Backend {
    pub name: String,
    pub quota: QuotaState,
    /// When a cooldown ends, in milliseconds since the epoch.
    pub resets: Option<i64>,
    /// Why its quota is unknown, when a review could not read it (agy's usage answer).
    #[serde(default)]
    pub reason: Option<String>,
    pub running: u32,
    /// The tier of each review running on it, sorted: `hard`, `spec` and so on.
    #[serde(default)]
    pub tiers: Vec<String>,
    pub concurrency: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QuotaState {
    /// Nothing learned yet, or a cooldown is over.
    Unknown,
    Available,
    Cooling,
}

/// The Claude plan's quota as `gantry quota claude` judges it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claude {
    pub verdict: ClaudeState,
    /// The 5-hour window's spent share, rounded; none while no reading of it stands.
    pub used_percent: Option<u32>,
    /// When the 5-hour window resets, in milliseconds since the epoch.
    pub resets: Option<i64>,
    /// When a hold ends, in milliseconds since the epoch.
    pub until: Option<i64>,
    /// What holds dispatches: `weekly 91%`, `5h 93%` or `limit hit`.
    #[serde(default)]
    pub hold: Option<String>,
    /// The last reading of each window, the 5-hour one first.
    #[serde(default)]
    pub windows: Vec<UsageReading>,
}

/// The Codex plan's quota as `gantry quota codex` judges it, and as its `app-server` last
/// said.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Codex {
    /// The config turned Codex off: nothing asks its plan, and no review runs on it.
    #[serde(default)]
    pub off: bool,
    pub verdict: ClaudeState,
    /// When a hold ends, in milliseconds since the epoch.
    pub until: Option<i64>,
    /// What holds reviews: `weekly 91%` or `5h 93%`.
    pub hold: Option<String>,
    /// The last reading of each window, the 5-hour one first.
    pub windows: Vec<UsageReading>,
    /// The plan, as Codex names it: `plus`, `pro`.
    pub plan: Option<String>,
    /// The rate-limit reset credits still available.
    pub reset_credits: u32,
    /// Why the last ask could not be read (`codex usage unreadable: <this>`); none when it
    /// could.
    pub unreadable: Option<String>,
}

impl Codex {
    /// What the config's `[codex] enabled = false` shows.
    pub fn turned_off() -> Codex {
        Codex {
            off: true,
            ..Codex::default()
        }
    }

    /// `codex usage unreadable: <reason>`, while the last ask could not be read.
    pub fn unreadable_line(&self) -> Option<String> {
        self.unreadable
            .as_ref()
            .map(|why| format!("codex usage unreadable: {why}"))
    }
}

/// What agy's usage query said when the daemon last asked it: each quota group's windows, or
/// why the answer could not be read. Never a share it did not read.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Agy {
    /// Each quota group of the answer, with its 5-hour and weekly windows.
    #[serde(default)]
    pub groups: Vec<QuotaGroup>,
    /// Why the answer could not be read: the query failed, or said nothing it could place.
    #[serde(default)]
    pub error: Option<String>,
    /// When the answer was read, in milliseconds since the epoch; none before the first.
    #[serde(default)]
    pub seen: Option<i64>,
    /// Why every agy review is skipped: a program its write guard needs is missing. Said by the
    /// daemon, from what it found at start.
    #[serde(default)]
    pub guard: Option<String>,
}

impl Agy {
    /// What agy's usage `answer` (its JSON, or why the query gave none) says, taken at `now`
    /// (milliseconds since the epoch): its quota groups, or why it can't be read. An answer
    /// that can't be read is a reading too, with no group in it.
    pub fn read(answer: Result<String, String>, now: i64) -> Agy {
        let seen = Some(now);
        match answer.and_then(|usage| crate::quota::agy_groups(&usage)) {
            Ok(groups) => Agy {
                groups,
                error: None,
                seen,
                guard: None,
            },
            Err(why) => Agy {
                groups: Vec::new(),
                error: Some(why),
                seen,
                guard: None,
            },
        }
    }

    /// Whether the reading was taken less than `within` milliseconds before `now`, and not
    /// after it: none taken is never fresh, nor is one a clock that went back would keep.
    pub fn fresh(&self, now: i64, within: i64) -> bool {
        self.seen
            .is_some_and(|seen| (0..within).contains(&(now - seen)))
    }

    /// When the reading says agy's quota `group` is back at `now` (milliseconds since the epoch): its
    /// time, once it read a group and every window of it stands under `hold_at` percent or has
    /// reset since. None while the answer can't be read, or a window can't be placed.
    pub fn back(&self, group: Group, now: i64, hold_at: f64) -> Option<i64> {
        let mut windows = self.windows(group).peekable();
        let read = self.error.is_none() && windows.peek().is_some();
        let under = windows.all(|window| match window.state {
            WindowState::Used {
                used_percent,
                resets,
            } => resets <= now || f64::from(used_percent) < hold_at,
            WindowState::Undated { used_percent } => f64::from(used_percent) < hold_at,
            WindowState::Unused => true,
            WindowState::Unknown => false,
        });
        self.seen.filter(|_| read && under)
    }

    /// The windows the reading has of agy's quota `group`; none when it lists none.
    fn windows(&self, group: Group) -> impl Iterator<Item = &GroupWindow> {
        self.groups
            .iter()
            .filter(move |read| Group::of(&read.name) == Some(group))
            .flat_map(|read| &read.windows)
    }

    /// Whether the reading says less than `reserve`, a share from 0 to 1, is left of the 5-hour
    /// window of agy's quota `group` at `now` (milliseconds since the epoch).
    pub fn under_reserve(&self, group: Group, now: i64, reserve: f64) -> bool {
        self.windows(group)
            .filter(|window| window.window == WindowKind::FiveHour)
            .filter_map(|window| window.used_percent(now))
            .any(|used| f64::from(used) > (1.0 - reserve) * 100.0)
    }

    /// Whether the reading says agy's quota `group` is out at `now` (milliseconds since the
    /// epoch): a window that has not reset since stands at `hold_at` percent or more.
    pub fn spent(&self, group: Group, now: i64, hold_at: f64) -> bool {
        self.windows(group).any(|window| match window.state {
            WindowState::Used {
                used_percent,
                resets,
            } => resets > now && f64::from(used_percent) >= hold_at,
            WindowState::Undated { used_percent } => f64::from(used_percent) >= hold_at,
            WindowState::Unused | WindowState::Unknown => false,
        })
    }

    /// `agy usage unreadable: <why>` while the answer can't be read.
    pub fn problem(&self) -> Option<String> {
        self.error
            .as_ref()
            .map(|error| format!("agy usage unreadable: {error}"))
    }

    /// The largest share any quota group has spent of its `window` at `now`, among those
    /// that stand; none when none does.
    pub fn worst_of(&self, window: WindowKind, now: i64) -> Option<u32> {
        self.groups
            .iter()
            .flat_map(|group| &group.windows)
            .filter(|reading| reading.window == window)
            .filter_map(|reading| reading.used_percent(now))
            .max()
    }

    /// The largest share of any window of any group that stands at `now`.
    pub fn worst(&self, now: i64) -> Option<u32> {
        [WindowKind::FiveHour, WindowKind::Weekly]
            .into_iter()
            .filter_map(|window| self.worst_of(window, now))
            .max()
    }
}

/// Whether a session may dispatch on a harness's plan: the Claude plan's, and the Codex plan's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClaudeState {
    /// No window seen, or the last one has reset.
    #[default]
    Unknown,
    Go,
    Hold,
}

/// A registered wait.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wait {
    /// The herdr pane it was registered from; none outside herdr.
    pub pane: Option<String>,
    /// `ci`, `review`, `lease` or `claude`.
    pub kind: String,
    /// The pull request as `<owner>/<repo>#<number>`, the review's label, the lease's id or
    /// `quota`.
    pub on: String,
}

/// The columns a row may take.
pub const COLUMNS: usize = 80;

/// The most rows each section lists before it says how many it left out. The lab the ticket
/// names (three slots, three backends) takes at most 24 rows with every section at
/// its cap, the Claude plan's row and the CI row included, and agy's quota is one row more at
/// most: the screen holds each group's worst window, and `gantry quota agy` and the bar hold the
/// rest.
const LAB_ROWS: usize = 5;
const QUEUE_ROWS: usize = 2;
const WAIT_ROWS: usize = 3;

/// The record as rows of at most [`COLUMNS`] characters, but for a trial's verdict, which is shown
/// once and so whole.
pub fn screen(status: &Status) -> Vec<String> {
    let mut rows = vec![format!("gantry status {}", minute(status.now))];
    lab(status, &mut rows);
    review(status, &mut rows);
    claude(status, &mut rows);
    codex(status, &mut rows);
    ci(status, &mut rows);
    rows.extend(status.github.row());
    agy(status, &mut rows);
    waits(status, &mut rows);
    if let Some(doctor) = &status.doctor {
        let ago = ago(status.now / 1000, doctor.at / 1000);
        rows.push(format!("{}, {ago} ago", doctor.counts()));
    }
    let mut rows: Vec<String> = rows.iter().map(|row| fit(row)).collect();
    rows.extend(status.trials.iter().map(|says| format!("trial: {says}")));
    rows
}

/// One line, only when the owner watches repos' CI, and one more while self-hosted runners are
/// watched with no CI slice in the machine config.
fn ci(status: &Status, rows: &mut Vec<String>) {
    if status.ci.shown() {
        rows.push(format!("ci: {}", status.ci.summary(status.now)));
    }
    if status.ci.slice_missing() {
        rows.push("ci: no ciSlice in the machine config: self-hosted jobs unguarded".to_owned());
    }
}

fn lab(status: &Status, rows: &mut Vec<String>) {
    let lab = &status.lab;
    let after_ci = match (lab.room, lab.mem_after_ci_mb) {
        (Some(room), _) => format!(", {} GB room", crate::lab::memory::gb(room.free_mb)),
        (None, Some(mb)) => format!(", {} GB free after CI", crate::lab::memory::gb(mb)),
        (None, None) => String::new(),
    };
    if lab.leases.is_empty()
        && lab.slots.is_empty()
        && lab.reservations.is_empty()
        && lab.queue.is_empty()
        && lab.jobs.is_empty()
    {
        rows.push(format!("lab: idle{after_ci}"));
        return;
    }
    let free = lab
        .slots
        .iter()
        .filter(|slot| slot.lease.is_none() && slot.reservation.is_none() && !slot.stopping)
        .count();
    let reserved = match lab.reservations.len() {
        0 => String::new(),
        n => format!(", {n} reserved"),
    };
    let jobs = match lab.jobs.len() {
        0 => String::new(),
        1 => ", 1 job".to_owned(),
        n => format!(", {n} jobs"),
    };
    rows.push(format!(
        "lab: {} leased{reserved}{jobs}, {free} free, {} queued{after_ci}",
        lab.leases.len(),
        lab.queue.len()
    ));
    let now = status.now / 1000;
    let mut held: Vec<String> = lab
        .leases
        .iter()
        .map(|lease| {
            let place = match (&lease.project, lease.slot) {
                (Some(project), Some(slot)) => format!("{project}/{slot} "),
                _ => String::new(),
            };
            let devices = match lease.devices.len() {
                0 => String::new(),
                1 => ", 1 device".to_owned(),
                n => format!(", {n} devices"),
            };
            format!(
                "  lease {} {place}{} {} {}{devices}",
                lease.id,
                base_name(&lease.worktree),
                lease.owner,
                ago(now, lease.created)
            )
        })
        .collect();
    held.extend(lab.jobs.iter().map(|job| {
        format!(
            "  job {} {} {} {} {}, {}",
            job.id,
            job.name,
            base_name(&job.worktree),
            job.owner,
            ago(now, job.created),
            job.booking()
        )
    }));
    held.extend(lab.reservations.iter().map(|reservation| {
        format!(
            "  reserved {}/{} {} {} {}",
            reservation.project,
            reservation.slot,
            base_name(&reservation.worktree),
            reservation.owner,
            ago(now, reservation.created)
        )
    }));
    held.extend(
        lab.slots
            .iter()
            .filter(|slot| slot.lease.is_none() && slot.reservation.is_none())
            .map(|slot| {
                let state = if slot.stopping { "stopping" } else { "free" };
                let last = slot
                    .last_worktree
                    .as_deref()
                    .map_or_else(String::new, |wt| format!(", last {}", base_name(wt)));
                // A stack devlab owns is one its idle timer stops (#84).
                let ours = if slot.stack_ours {
                    ", stack devlab's"
                } else {
                    ""
                };
                format!("  {}/{} {state}{last}{ours}", slot.project, slot.slot)
            }),
    );
    listed(rows, held, LAB_ROWS, "in the lab");
    let queued = lab
        .queue
        .iter()
        .map(|waiter| {
            let books = waiter.need_mb.map_or_else(String::new, |mb| {
                format!(", books {} GB", crate::lab::memory::gb(mb))
            });
            format!(
                "  queued {} {}{books}",
                waiter.label,
                ago(now, waiter.created)
            )
        })
        .collect();
    listed(rows, queued, QUEUE_ROWS, "queued");
}

fn review(status: &Status, rows: &mut Vec<String>) {
    if status.review.is_empty() {
        rows.push("review: no backends configured".to_owned());
        return;
    }
    rows.push(match status.review_queue.len() {
        0 => "review quota".to_owned(),
        queued => format!("review quota, {queued} queued for a slot"),
    });
    let width = status
        .review
        .iter()
        .map(|backend| backend.name.chars().count())
        .max()
        .unwrap_or(0);
    for backend in &status.review {
        let quota = match (backend.quota, backend.resets) {
            (QuotaState::Cooling, Some(resets)) => format!(
                "cooling, resets {} (in {})",
                moment(resets, status.now),
                ago(resets / 1000, status.now / 1000)
            ),
            (QuotaState::Cooling, None) => "cooling".to_owned(),
            (QuotaState::Available, _) => "available".to_owned(),
            (QuotaState::Unknown, _) => "unknown".to_owned(),
        };
        let tiers = match backend.tiers.is_empty() {
            true => String::new(),
            false => format!(" ({})", backend.tiers.join(", ")),
        };
        rows.push(format!(
            "  {:<width$}  {quota}, {}/{} running{tiers}",
            backend.name, backend.running, backend.concurrency
        ));
        // Why it is unknown, or held (Codex's plan), under it: a row of its own keeps the reason
        // within the columns.
        if let (QuotaState::Unknown | QuotaState::Cooling, Some(why)) =
            (backend.quota, &backend.reason)
        {
            rows.push(format!("    {why}"));
        }
    }
    let now = status.now;
    let queued = status
        .review_queue
        .iter()
        .map(|review| {
            let waits_for = match (review.waits_for.is_empty(), &review.stand_in) {
                (true, _) => String::new(),
                (false, None) => format!(", for {}", review.waits_for.join(", ")),
                (false, Some(stand_in)) => format!(
                    ", for {} until {}, then {}",
                    review.waits_for.join(", "),
                    moment(stand_in.at, now),
                    stand_in.backend
                ),
            };
            format!(
                "  queued {} {}{waits_for}",
                review.label.as_deref().unwrap_or("a review"),
                ago(now / 1000, review.since / 1000)
            )
        })
        .collect();
    listed(rows, queued, QUEUE_ROWS, "queued for a slot");
}

fn claude(status: &Status, rows: &mut Vec<String>) {
    let claude = &status.claude;
    let now = status.now;
    let row = match (claude.verdict, claude.until, &claude.hold) {
        (ClaudeState::Hold, Some(until), hold) => {
            let mut row = format!(
                "claude: hold: {} until {}",
                hold.as_deref().unwrap_or("limit hit"),
                moment(until, now)
            );
            if !claude.windows.is_empty() {
                let windows: Vec<String> = claude
                    .windows
                    .iter()
                    .map(|window| window.describe(now))
                    .collect();
                row.push_str("; ");
                row.push_str(&windows.join(", "));
            }
            row
        }
        _ if claude.windows.is_empty() => "claude: no plan window seen".to_owned(),
        _ => {
            let windows: Vec<String> = claude
                .windows
                .iter()
                .map(|window| window.describe_with_reset(now, |resets| moment(resets, now)))
                .collect();
            format!("claude: {}", windows.join(", "))
        }
    };
    rows.push(row);
}

fn codex(status: &Status, rows: &mut Vec<String>) {
    let codex = &status.codex;
    if codex.off {
        rows.push("codex: off in the config".to_owned());
        return;
    }
    let now = status.now;
    let windows: Vec<String> = codex
        .windows
        .iter()
        .map(|window| window.describe_with_reset(now, |resets| moment(resets, now)))
        .collect();
    let row = match (
        &codex.unreadable_line(),
        codex.verdict,
        codex.until,
        &codex.hold,
    ) {
        // A hold that still stands is kept in the row, though the last ask could not be read.
        (Some(line), ClaudeState::Hold, Some(until), hold) => format!(
            "{line}; held: {} until {}",
            hold.as_deref().unwrap_or("limit hit"),
            moment(until, now)
        ),
        (Some(line), ..) => line.clone(),
        (None, ClaudeState::Hold, Some(until), hold) => {
            let mut row = format!(
                "codex: hold: {} until {}",
                hold.as_deref().unwrap_or("limit hit"),
                moment(until, now)
            );
            if !codex.windows.is_empty() {
                let windows: Vec<String> = codex
                    .windows
                    .iter()
                    .map(|window| window.describe(now))
                    .collect();
                row.push_str("; ");
                row.push_str(&windows.join(", "));
            }
            row
        }
        (None, ..) if windows.is_empty() => "codex: no plan window seen".to_owned(),
        (None, ..) => format!("codex: {}", windows.join(", ")),
    };
    rows.push(row);
}

fn agy(status: &Status, rows: &mut Vec<String>) {
    let agy = &status.agy;
    // The agy row, whichever it is: a skipped review is worse news than the usage, which
    // `gantry quota agy` and the bar still show.
    if let Some(guard) = &agy.guard {
        rows.push(guard.clone());
        return;
    }
    if let Some(problem) = agy.problem() {
        rows.push(problem);
    } else if agy.groups.is_empty() {
        rows.push("agy: no reading yet".to_owned());
    }
    // One row, whatever the groups: the screen is full at 24 rows, and `gantry quota agy` and
    // the bar's card hold each window.
    if !agy.groups.is_empty() {
        let groups: Vec<String> = agy
            .groups
            .iter()
            .map(|group| match group.worst(status.now) {
                Some(used) => format!("{} {used}%", group.name),
                None => format!("{} unknown", group.name),
            })
            .collect();
        rows.push(format!("agy: {}", groups.join("; ")));
    }
}

fn waits(status: &Status, rows: &mut Vec<String>) {
    if status.waits.is_empty() {
        rows.push("waits: none".to_owned());
        return;
    }
    rows.push(format!("waits: {}", status.waits.len()));
    let each = status
        .waits
        .iter()
        .map(|wait| {
            let waiter = match &wait.pane {
                Some(pane) => format!("pane {pane}"),
                None => "outside herdr".to_owned(),
            };
            format!("  {waiter} -> {} {}", wait.kind, wait.on)
        })
        .collect();
    listed(rows, each, WAIT_ROWS, "waits");
}

/// Adds the first `cap` of `each`, then a row that says how many it left out.
fn listed(rows: &mut Vec<String>, each: Vec<String>, cap: usize, what: &str) {
    let left = each.len().saturating_sub(cap);
    rows.extend(each.into_iter().take(cap));
    if left > 0 {
        rows.push(format!("  +{left} more {what}"));
    }
}

/// `2026-11-23 04:13Z`.
fn minute(millis: i64) -> String {
    let stamp = Timestamp::from_unix_millis(millis).to_string();
    format!("{} {}Z", &stamp[..10], &stamp[11..16])
}

/// `04:13Z` on the day of `now`, else `11-24 01:00Z`.
pub(crate) fn moment(millis: i64, now: i64) -> String {
    let (day, now_day) = (
        Timestamp::from_unix_millis(millis).to_string(),
        Timestamp::from_unix_millis(now).to_string(),
    );
    if day[..10] == now_day[..10] {
        format!("{}Z", &day[11..16])
    } else {
        format!("{} {}Z", &day[5..10], &day[11..16])
    }
}

/// The row, cut to [`COLUMNS`] characters with an ellipsis when it is longer.
fn fit(row: &str) -> String {
    if row.chars().count() <= COLUMNS {
        return row.to_owned();
    }
    let mut cut: String = row.chars().take(COLUMNS - 1).collect();
    cut.push('…');
    cut
}
