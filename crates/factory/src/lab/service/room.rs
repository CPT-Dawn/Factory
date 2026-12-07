//! Room as the lab sees it (#166, #226): the host's memory less the CI booking, and less the
//! learned need of each stack devlab has granted that doesn't run yet. A request still queued is
//! promised nothing (#225). One function, [`granted`], counts it for admission, `factory status`
//! and the cockpit alike, so the three show one number.

use std::collections::BTreeMap;

use rusqlite::Connection;

use super::store::EmulatorRow;
use super::{reservations, store};
use crate::lab::context;
use crate::lab::wire::{Lease, Reservation};
use factory_core::admission::Peaks;
use factory_core::lab::config::MachineConfig;
use factory_core::lab::emulator::State;
use factory_core::lab::memory::Memory;
use factory_core::lab::room::{Room, stacks_to_start};

/// The stack slots the lab has granted, as the store holds them now.
struct Claims {
    /// Each slot leased or reserved, by project and slot, with the worktree that holds it.
    held: BTreeMap<(String, u32), String>,
    /// The emulators still booting.
    booting: u32,
}

/// The slots granted, from the store's `leases` and its reservations (`reserved`), and the
/// emulators still booting of its `emulators`, as one read of it holds them.
fn claims(leases: &[Lease], reserved: &[Reservation], emulators: &[EmulatorRow]) -> Claims {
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
    let booting = emulators
        .iter()
        .filter(|e| State::from_word(&e.state) == State::Booting)
        .count();
    Claims {
        held,
        booting: u32::try_from(booting).unwrap_or(u32::MAX),
    }
}

impl Claims {
    /// The room for one more claim with `memory` on the host: a stack to start for each slot
    /// held whose stack the sweep (`seen`: whether each slot's stack ran at its last look) hasn't
    /// seen running, where the worktree that holds it names a local stack, each at its project's
    /// learned need from `peaks` (#226). Each worktree's `devlab.json` is read once a call. The
    /// emulators still booting are taken at `emulatorRamMB` each.
    fn room(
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
        let (stacks, stacks_mb) = stacks_to_start(held);
        let emulators_mb = i64::from(self.booting).saturating_mul(cfg.emulator_ram_mb.max(0));
        Room::new(memory, stacks, stacks_mb).with_emulators(self.booting, emulators_mb)
    }
}

/// Room for one more claim as the store `c` holds it now (#226): the stacks granted and not
/// seen up, a request still queued being promised nothing yet. A grant reads it in its own
/// transaction; `factory status` and the cockpit read it the same way, so each shows the room
/// admission counts.
pub(super) fn granted(
    c: &Connection,
    memory: Memory,
    cfg: &MachineConfig,
    seen: &BTreeMap<(String, u32), bool>,
    peaks: &Peaks,
) -> rusqlite::Result<Room> {
    let leases = store::leases(c)?;
    let held = reservations::all(c)?;
    let emulators = store::emulators(c)?;
    Ok(claims(&leases, &held, &emulators).room(memory, cfg, seen, peaks))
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
