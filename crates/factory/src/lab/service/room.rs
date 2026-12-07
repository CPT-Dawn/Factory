//! The room for a lead as the lab sees it (#166): the host's memory, less `stackRamMB` for each
//! stack devlab has granted or queued that doesn't run yet. The kvm runners' part is CI's, added
//! by whoever holds the watched CI ([`Room::with_kvm`]).

use std::collections::BTreeMap;

use super::store;
use crate::lab::context;
use crate::lab::wire::{Lease, Reservation, Waiter};
use factory_core::lab::config::MachineConfig;
use factory_core::lab::memory::Memory;
use factory_core::lab::queue::held_by;
use factory_core::lab::room::{Room, stacks_to_start};

/// The stack slots the lab has granted or queued, as the store holds them now.
pub(super) struct Claims {
    /// Each slot leased or reserved, by project and slot, with the worktree that holds it.
    held: BTreeMap<(String, u32), String>,
    /// Each request queued for a project's slots: the worktree that asks, and the slots its grant
    /// takes beyond those its caller holds or has reserved, as far as its owner's cap leaves room.
    queued: Vec<(String, u32)>,
}

/// The slots granted or queued, from the store's `leases`, its reservations (`reserved`) and its
/// `waiters`, oldest first, as one read of it holds them.
pub(super) fn claims(leases: &[Lease], reserved: &[Reservation], waiters: &[Waiter]) -> Claims {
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
            Some((w.worktree.clone(), slots))
        })
        .collect();
    Claims { held, queued }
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

    /// The room for a lead with `memory` on the host: a stack to start for each slot held whose
    /// stack the sweep (`seen`: whether each slot's stack ran at its last look) hasn't seen
    /// running, and for each slot a queued request takes, where the worktree that holds or asks
    /// has a stack. Each worktree's `devlab.json` is read once, after the store.
    pub(super) fn room(
        &self,
        memory: Memory,
        cfg: &MachineConfig,
        seen: &BTreeMap<(String, u32), bool>,
    ) -> Room {
        let mut stacked: BTreeMap<String, bool> = BTreeMap::new();
        let mut has_stack = |worktree: &str| -> bool {
            *stacked
                .entry(worktree.to_owned())
                .or_insert_with(|| worktree_has_stack(worktree))
        };
        let held: Vec<Option<bool>> = self
            .held
            .iter()
            .filter(|(_, worktree)| has_stack(worktree))
            .map(|(slot, _)| seen.get(slot).copied())
            .collect();
        let requests: Vec<u32> = self
            .queued
            .iter()
            .filter(|(worktree, _)| has_stack(worktree))
            .map(|(_, slots)| *slots)
            .collect();
        Room::new(memory, cfg.stack_ram_mb, stacks_to_start(held, requests))
    }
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
