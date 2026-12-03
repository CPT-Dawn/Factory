//! The room for a lead as the lab sees it (#166): the host's memory, less `stackRamMB` for each
//! stack devlab has granted or queued that doesn't run yet. The kvm runners' part is CI's, added
//! by whoever holds the watched CI ([`Room::with_kvm`]).

use std::collections::BTreeMap;

use factory_core::lab::config::MachineConfig;
use factory_core::lab::memory::Memory;
use factory_core::lab::room::{Room, stacks_to_start};
use rusqlite::Connection;

use super::{reservations, store};
use crate::lab::context;

/// The stack slots the lab has granted or queued, as the store holds them.
pub(super) struct Claims {
    /// Each slot leased or reserved, by project and slot, with the worktree that holds it.
    held: BTreeMap<(String, u32), String>,
    /// Each request queued for a project's slots: the project, the worktree that asks, and the
    /// slots its grant takes beyond those its caller holds or has reserved.
    queued: Vec<(String, String, u32)>,
}

/// What the store holds of the slots granted or queued.
pub(super) fn claims(c: &Connection) -> rusqlite::Result<Claims> {
    let mut held: BTreeMap<(String, u32), String> = BTreeMap::new();
    for lease in store::leases(c)? {
        if let (Some(project), Some(slot)) = (lease.project, lease.slot) {
            held.insert((project, slot), lease.worktree);
        }
    }
    for r in reservations::all(c)? {
        held.entry((r.project, r.slot)).or_insert(r.worktree);
    }
    let queued = store::waiters(c)?
        .into_iter()
        .filter_map(|w| {
            // A request queued before the daemon kept what it takes wants one slot.
            let wanted = w.new_slots.unwrap_or(1);
            Some((w.project?, w.worktree, wanted))
        })
        .collect();
    Ok(Claims { held, queued })
}

impl Claims {
    /// The room for a lead with `memory` on the host: a stack to start for each slot held whose
    /// stack the sweep (`seen`: whether each slot's stack ran at its last look) hasn't seen
    /// running, and for each slot a queued request takes, of the projects that have a stack.
    /// Each project's `devlab.json` is read once, after the store.
    pub(super) fn room(
        &self,
        memory: Memory,
        cfg: &MachineConfig,
        seen: &BTreeMap<(String, u32), bool>,
    ) -> Room {
        let mut stacked: BTreeMap<String, bool> = BTreeMap::new();
        let mut has_stack = |project: &str, worktree: &str| -> bool {
            *stacked
                .entry(project.to_owned())
                .or_insert_with(|| project_has_stack(worktree))
        };
        let held: Vec<Option<bool>> = self
            .held
            .iter()
            .filter(|((project, _), worktree)| has_stack(project, worktree))
            .map(|(slot, _)| seen.get(slot).copied())
            .collect();
        let requests: u32 = self
            .queued
            .iter()
            .filter(|(project, worktree, _)| has_stack(project, worktree))
            .map(|(_, _, wanted)| *wanted)
            .sum();
        let requests = usize::try_from(requests).unwrap_or(usize::MAX);
        Room::new(memory, cfg.stack_ram_mb, stacks_to_start(held, requests))
    }
}

/// Whether the project of `worktree` has a local stack (`supabase` in its `devlab.json`). One
/// whose config can't be read counts as having one: its lease or request named the project, and
/// a stack set aside that never starts costs a lead less than one started on a full host.
fn project_has_stack(worktree: &str) -> bool {
    match context::project_config(worktree) {
        Ok(Some(project)) => project.supabase.is_some(),
        Ok(None) | Err(_) => true,
    }
}
