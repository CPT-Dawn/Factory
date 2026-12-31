//! **Room** (ADR 0006): one number for every claim on memory: a stack, an emulator or a job.
//! It is the host's `MemAvailable` less what is already promised elsewhere: the CI slice's
//! headroom, cut to the CI booking (#176), in which each CI job counts once at the learned need of
//! its name in its repo; the learned need of each stack devlab has granted whose stack doesn't run yet (a running
//! stack's memory is in `MemAvailable` already); the RAM of each emulator still booting; and what
//! each running `devlab job` has yet to take of its booking (ADR 0009).
//! There is no kvm floor (#226): a kvm job is in the CI booking alone. Swap isn't counted.

use serde::{Deserialize, Serialize};

use super::memory::{Memory, gb};

/// Room, part by part, in MB.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Room {
    /// `MemAvailable`.
    pub available_mb: i64,
    /// What the CI slice may still grow by, cut to what the watched CI's jobs queued or running
    /// book (#176): 0 without a slice, and while CI is idle.
    pub ci_headroom_mb: i64,
    /// The learned needs of the stacks to start together.
    pub stacks_mb: i64,
    /// The stacks to start: one per slot granted whose stack isn't seen running, but for a lease
    /// that asked for no stack or took its own down (#391).
    pub stacks: u32,
    /// The RAM of the emulators still booting, whose memory isn't taken yet but will be.
    #[serde(default)]
    pub emulators_mb: i64,
    /// The emulators still booting.
    #[serde(default)]
    pub emulators: u32,
    /// What the running jobs (`devlab job`) have yet to take of their bookings.
    #[serde(default)]
    pub jobs_mb: i64,
    /// The running jobs.
    #[serde(default)]
    pub jobs: u32,
    /// What one more claim may use: the available memory less the other parts. Below 0 when
    /// they are promised more than there is.
    pub free_mb: i64,
}

impl Room {
    /// The room with `memory` on the host and `stacks` to start, their learned needs together
    /// `stacks_mb` ([`stacks_to_start`]).
    pub fn new(memory: Memory, stacks: u32, stacks_mb: i64) -> Room {
        Room {
            available_mb: memory.available_mb,
            ci_headroom_mb: memory.headroom_mb(),
            stacks_mb: stacks_mb.max(0),
            stacks,
            emulators_mb: 0,
            emulators: 0,
            jobs_mb: 0,
            jobs: 0,
            free_mb: 0,
        }
        .counted()
    }

    /// The room with `emulators` emulators still booting, at `emulators_mb` of RAM together.
    #[must_use]
    pub fn with_emulators(self, emulators: u32, emulators_mb: i64) -> Room {
        Room {
            emulators_mb: emulators_mb.max(0),
            emulators,
            ..self
        }
        .counted()
    }

    /// The room with `jobs` jobs running, which have yet to take `jobs_mb` of their bookings
    /// together.
    #[must_use]
    pub fn with_jobs(self, jobs: u32, jobs_mb: i64) -> Room {
        Room {
            jobs_mb: jobs_mb.max(0),
            jobs,
            ..self
        }
        .counted()
    }

    /// What is set aside for claims let in that have yet to take it, part by part; none when
    /// nothing is: `3.5 GB set aside for 2 stacks, 1.3 GB for 1 job`.
    pub fn set_aside(&self) -> Option<String> {
        let parts: Vec<String> = [
            (self.stacks_mb, self.stacks, "stack"),
            (self.emulators_mb, self.emulators, "emulator"),
            (self.jobs_mb, self.jobs, "job"),
        ]
        .into_iter()
        .filter(|(mb, ..)| *mb > 0)
        .enumerate()
        .map(|(i, (mb, n, what))| {
            let aside = if i == 0 { " set aside" } else { "" };
            let s = if n == 1 { "" } else { "s" };
            format!("{} GB{aside} for {n} {what}{s}", gb(mb))
        })
        .collect();
        (!parts.is_empty()).then(|| parts.join(", "))
    }

    /// The free part, from the others. Each part is 0 or more, so a sum past `i64`'s range
    /// stops at its least: the room is never wrapped round to a large one.
    fn counted(self) -> Room {
        Room {
            free_mb: self
                .available_mb
                .saturating_sub(self.ci_headroom_mb)
                .saturating_sub(self.stacks_mb)
                .saturating_sub(self.emulators_mb)
                .saturating_sub(self.jobs_mb),
            ..self
        }
    }
}

/// The stacks to start, and their learned needs together in MB: one for each slot leased or
/// reserved whose stack the sweep hasn't seen running (`held`: what it saw of each, none before
/// its first look, with its project's need). A request still queued is promised no stack yet, so
/// it has none here (#225). A sum past the range stops at its most.
pub fn stacks_to_start(held: impl IntoIterator<Item = (Option<bool>, i64)>) -> (u32, i64) {
    held.into_iter()
        .filter(|(up, _)| *up != Some(true))
        .fold((0u32, 0i64), |(stacks, mb), (_, need)| {
            (stacks.saturating_add(1), mb.saturating_add(need.max(0)))
        })
}

/// How long a job has its whole need booked, whatever it holds, in seconds (#391).
const JOB_SETTLES_SEC: i64 = 600;

/// A running job, as room counts it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunningJob {
    /// What it booked when it was let in.
    pub need_mb: i64,
    /// Seconds since then.
    pub ran_sec: i64,
    /// What it holds now; none before it was first read.
    pub held_mb: Option<i64>,
    /// The most it was seen to hold; none before it was first read.
    pub most_mb: Option<i64>,
}

impl RunningJob {
    /// What it books now: its need, and once it has run for [`JOB_SETTLES_SEC`] no more than twice
    /// the most it held, but at least a quarter of its need (ADR 0009). One that grows after all
    /// books more again at once.
    fn booked_mb(self) -> i64 {
        if self.ran_sec < JOB_SETTLES_SEC {
            return self.need_mb;
        }
        let most = self.most_mb.max(self.held_mb).unwrap_or(0).max(0);
        self.need_mb
            .min(most.saturating_mul(2))
            .max(self.need_mb / 4)
    }
}

/// The running jobs, and what they have yet to take of their bookings together in MB: what each
/// books now less what it holds. One past its booking has nothing left to take. A sum past the
/// range stops at its most.
pub fn jobs_to_grow(running: impl IntoIterator<Item = RunningJob>) -> (u32, i64) {
    running.into_iter().fold((0u32, 0i64), |(jobs, mb), job| {
        let held = job.held_mb.unwrap_or(0).max(0);
        let left = job.booked_mb().saturating_sub(held).max(0);
        (jobs.saturating_add(1), mb.saturating_add(left))
    })
}
