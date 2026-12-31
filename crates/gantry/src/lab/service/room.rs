//! Room as the lab sees it (#166, #226): the host's memory less the CI booking, less the learned
//! need of each stack devlab has granted that doesn't run yet, and less what each running job has
//! yet to take of its own (ADR 0009). A request still queued is promised nothing (#225). One function, [`granted`], counts it for admission, `gantry status`
//! and the cockpit alike, so the three show one number.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::Connection;

use super::store::EmulatorRow;
use super::{reservations, store};
use crate::lab::context;
use crate::lab::jobs::{self, JobRow};
use crate::lab::wire::{Lease, Reservation};
use gantry_core::admission::Peaks;
use gantry_core::lab::config::MachineConfig;
use gantry_core::lab::emulator::State;
use gantry_core::lab::memory::Memory;
use gantry_core::lab::room::{Room, RunningJob, jobs_to_grow, stacks_to_start};

/// What the lab has granted, as the store holds it now.
struct Claims {
    /// Each slot leased or reserved, by project and slot, with the worktree that holds it.
    held: BTreeMap<(String, u32), String>,
    /// The emulators still booting.
    booting: u32,
    /// The running jobs.
    jobs: Vec<JobRow>,
}

/// The slots granted, from the store's `leases`, but for the `stackless` ones, and its reservations
/// (`reserved`), the emulators still booting of its `emulators`, and its `jobs`, as one read of it
/// holds them.
fn claims(
    leases: &[Lease],
    stackless: &BTreeSet<i64>,
    reserved: &[Reservation],
    emulators: &[EmulatorRow],
    jobs: Vec<JobRow>,
) -> Claims {
    let mut held: BTreeMap<(String, u32), String> = BTreeMap::new();
    for lease in leases.iter().filter(|l| !stackless.contains(&l.id)) {
        if let (Some(project), Some(slot)) = (&lease.project, lease.slot) {
            held.insert((project.clone(), slot), lease.worktree.clone());
        }
    }
    for r in reserved {
        held.entry((r.project.clone(), r.slot))
            .or_insert_with(|| r.worktree.clone());
    }
    let booting = emulators
        .iter()
        .filter(|e| State::from_word(&e.state) == State::Booting)
        .count();
    Claims {
        held,
        booting: u32::try_from(booting).unwrap_or(u32::MAX),
        jobs,
    }
}

impl Claims {
    /// The room for one more claim with `memory` on the host: a stack to start for each slot
    /// held whose stack the sweep (`seen`: whether each slot's stack ran at its last look) hasn't
    /// seen running, where the worktree that holds it names a local stack, each at its project's
    /// learned need from `peaks` (#226). Each worktree's `devlab.json` is read once a call. The
    /// emulators still booting are taken at `emulatorRamMB` each, and the running jobs at what
    /// they book at `now` less what each held (`jobs_held`, by id).
    fn room(
        &self,
        memory: Memory,
        cfg: &MachineConfig,
        seen: &BTreeMap<(String, u32), bool>,
        jobs_held: &BTreeMap<i64, i64>,
        peaks: &Peaks,
        now: i64,
    ) -> Room {
        let mut stacked: BTreeMap<String, bool> = BTreeMap::new();
        let mut has_stack = |worktree: &str| -> bool {
            *stacked
                .entry(worktree.to_owned())
                .or_insert_with(|| worktree_has_stack(worktree))
        };
        let need = |project: &str| peaks.stack_need_mb(project, cfg.stack_ram_mb);
        let held: Vec<(Option<bool>, i64)> = self
            .held
            .iter()
            .filter(|(_, worktree)| has_stack(worktree))
            .map(|(slot, _)| (seen.get(slot).copied(), need(&slot.0)))
            .collect();
        let (stacks, stacks_mb) = stacks_to_start(held);
        let emulators_mb = i64::from(self.booting).saturating_mul(cfg.emulator_ram_mb.max(0));
        let (jobs, jobs_mb) = jobs_to_grow(self.jobs.iter().map(|job| RunningJob {
            need_mb: job.need_mb,
            ran_sec: now.saturating_sub(job.created),
            held_mb: jobs_held.get(&job.id).copied(),
            most_mb: job.held_mb,
        }));
        Room::new(memory, stacks, stacks_mb)
            .with_emulators(self.booting, emulators_mb)
            .with_jobs(jobs, jobs_mb)
    }
}

/// Room for one more claim as the store `c` holds it at `now` (#226): the stacks granted and not
/// seen up, a request still queued being promised nothing yet, nor a lease that asked for no stack
/// or took its own down ([`store::set_stackless`]). A grant reads it in its own transaction; `gantry status` and
/// the cockpit read it the same way, so each shows the room admission counts. `jobs_held`
/// ([`super::Lab::jobs_held`]) is read before `memory`: what a job takes in between then counts
/// twice for a moment, not never.
pub(super) fn granted(
    c: &Connection,
    memory: Memory,
    cfg: &MachineConfig,
    seen: &BTreeMap<(String, u32), bool>,
    jobs_held: &BTreeMap<i64, i64>,
    peaks: &Peaks,
    now: i64,
) -> rusqlite::Result<Room> {
    let leases = store::leases(c)?;
    let stackless = store::stackless(c)?;
    let held = reservations::all(c)?;
    let emulators = store::emulators(c)?;
    let jobs = jobs::all(c)?;
    Ok(claims(&leases, &stackless, &held, &emulators, jobs)
        .room(memory, cfg, seen, jobs_held, peaks, now))
}

/// Whether the project config of `worktree` names a local stack (`supabase` in its
/// `devlab.json`). One that can't be read counts as naming one: its lease or request named the
/// project, and a stack set aside that never starts costs less than one started on a full host.
fn worktree_has_stack(worktree: &str) -> bool {
    match context::project_config(worktree) {
        Ok(Some(project)) => project.supabase.is_some(),
        Ok(None) | Err(_) => true,
    }
}
