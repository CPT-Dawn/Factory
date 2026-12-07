//! Room as the lab sees it (#166, #226): the host's memory less the CI booking, and less the
//! learned need of each stack devlab has granted (or, where room for a lead is shown, queued)
//! that doesn't run yet.

use std::collections::BTreeMap;

use rusqlite::Connection;

use super::store::EmulatorRow;
use super::{reservations, store};
use crate::lab::context;
use crate::lab::wire::{Lease, Reservation, Waiter};
use factory_core::admission::Peaks;
use factory_core::lab::config::MachineConfig;
use factory_core::lab::emulator::State;
use factory_core::lab::memory::Memory;
use factory_core::lab::queue::held_by;
use factory_core::lab::room::{Room, stacks_to_start};

/// The stack slots the lab has granted or queued, as the store holds them now.
pub(super) struct Claims {
    /// Each slot leased or reserved, by project and slot, with the worktree that holds it.
    held: BTreeMap<(String, u32), String>,
    /// Each request queued for a project's slots: the worktree that asks, its project, and the
    /// slots its grant takes beyond those its caller holds or has reserved, as far as its owner's
    /// cap leaves room.
    queued: Vec<(String, String, u32)>,
    /// The emulators still booting.
    booting: u32,
}

/// The slots granted or queued, from the store's `leases`, its reservations (`reserved`) and its
/// `waiters`, oldest first, and the emulators still booting of its `emulators`, as one read of
/// it holds them.
pub(super) fn claims(
    leases: &[Lease],
    reserved: &[Reservation],
    waiters: &[Waiter],
    emulators: &[EmulatorRow],
) -> Claims {
    let mut held: BTreeMap<(String, u32), String> = BTreeMap::new();
    for lease in leases {
        if let (Some(project), Some(slot)) = (&lease.project, lease.slot) {
            held.insert((project.clone(), slot), lease.worktree.clone());
        }
    }
    for r in reserved {
        held.entry((r.project.clone(), r.slot))
            .or_insert_with(|| r.worktree.clone());
    }
    let holdings: Vec<_> = leases
        .iter()
        .map(Lease::holding)
        .chain(reserved.iter().map(Reservation::holding))
        .collect();
    let held_by = held_by(&holdings);
    // The slots each owner holds in each project, and then those its requests take, oldest first:
    // the planner grants an owner no more than its cap leaves it (`reserve::plan`), whichever of
    // its requests it serves.
    let mut taken: BTreeMap<(String, String), u32> = BTreeMap::new();
    let queued = waiters
        .iter()
        .filter_map(|w| {
            let project = w.project.clone()?;
            let mut slots = new_slots(w, leases, reserved);
            if let Some(cap) = w.slot_cap {
                let had = taken
                    .entry((w.owner.clone(), project.clone()))
                    .or_insert_with(|| held_by(&w.owner, &project));
                slots = slots.min(cap.saturating_sub(*had));
                *had = had.saturating_add(slots);
            }
            Some((w.worktree.clone(), project, slots))
        })
        .collect();
    let booting = emulators
        .iter()
        .filter(|e| State::from_word(&e.state) == State::Booting)
        .count();
    Claims {
        held,
        queued,
        booting: u32::try_from(booting).unwrap_or(u32::MAX),
    }
}

/// The slots waiter `w` takes when granted, by what the store holds now: a reserve the slots it
/// asks for; an acquire none when it adds to a lease (the one `DEVLAB_LEASE` names, else its
/// owner's in its worktree), which keeps the slot it has or its lack of one, or when it turns a
/// reservation of its project into its lease, else one.
fn new_slots(w: &Waiter, leases: &[Lease], reserved: &[Reservation]) -> u32 {
    if let Some(slots) = w.reserve_slots {
        return slots;
    }
    let holds = leases
        .iter()
        .any(|lease| store::finds(lease, &w.worktree, &w.owner, w.lease));
    let turns = w.reservation.is_some_and(|id| {
        reserved
            .iter()
            .any(|r| r.id == id && w.project.as_deref() == Some(r.project.as_str()))
    });
    u32::from(!holds && !turns)
}

impl Claims {
    /// The slots granted alone: a request still queued has no stack promised yet, so admission
    /// (#225) leaves it out of room.
    pub(super) fn granted(self) -> Claims {
        Claims {
            queued: Vec::new(),
            ..self
        }
    }

    /// The room for one more claim with `memory` on the host: a stack to start for each slot
    /// held whose stack the sweep (`seen`: whether each slot's stack ran at its last look) hasn't
    /// seen running, and for each slot a queued request takes, where the worktree that holds or
    /// asks for it names a local stack, each at its project's learned need from `peaks` (#226).
    /// Each worktree's `devlab.json` is read once a call, where the caller reads the store: a
    /// grant reads them in its transaction. The emulators still booting are taken at
    /// `emulatorRamMB` each.
    pub(super) fn room(
        &self,
        memory: Memory,
        cfg: &MachineConfig,
        seen: &BTreeMap<(String, u32), bool>,
        peaks: &Peaks,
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
        let requests: Vec<(u32, i64)> = self
            .queued
            .iter()
            .filter(|(worktree, _, _)| has_stack(worktree))
            .map(|(_, project, slots)| (*slots, need(project)))
            .collect();
        let (stacks, stacks_mb) = stacks_to_start(held, requests);
        let emulators_mb = i64::from(self.booting).saturating_mul(cfg.emulator_ram_mb.max(0));
        Room::new(memory, stacks, stacks_mb).with_emulators(self.booting, emulators_mb)
    }
}

/// Room for one more claim as a grant sees it in its transaction `c` (#226): the stacks granted
/// and not seen up, a request still queued being promised nothing yet.
pub(super) fn granted(
    c: &Connection,
    memory: Memory,
    cfg: &MachineConfig,
    seen: &BTreeMap<(String, u32), bool>,
    peaks: &Peaks,
) -> rusqlite::Result<Room> {
    let leases = store::leases(c)?;
    let held = reservations::all(c)?;
    let waiters = store::waiters(c)?;
    let emulators = store::emulators(c)?;
    Ok(claims(&leases, &held, &waiters, &emulators)
        .granted()
        .room(memory, cfg, seen, peaks))
}

/// Whether the project config of `worktree` names a local stack (`supabase` in its
/// `devlab.json`). One that can't be read counts as naming one: its lease or request named the
/// project, and a stack set aside that never starts costs a lead less than one started on a full
/// host.
fn worktree_has_stack(worktree: &str) -> bool {
    match context::project_config(worktree) {
        Ok(Some(project)) => project.supabase.is_some(),
        Ok(None) | Err(_) => true,
    }
}
