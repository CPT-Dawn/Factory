//! The room for a lead as the lab sees it (#166): the host's memory, less `stackRamMB` for each
//! stack devlab has granted or queued that doesn't run yet. The kvm runners' part is CI's, added
//! by whoever holds the watched CI ([`Room::with_kvm`]).

use std::collections::{BTreeMap, BTreeSet};

use factory_core::lab::config::MachineConfig;
use factory_core::lab::memory::Memory;
use factory_core::lab::room::{Room, stacks_to_start};
use rusqlite::Connection;

use super::{reservations, store};

/// The room for a lead with `memory` on the host: a stack to start for each slot leased or
/// reserved whose stack the sweep (`seen`: whether each slot's stack ran at its last look) hasn't
/// seen running, and for each request queued for a slot that its lease doesn't hold already.
pub(super) fn room(
    c: &Connection,
    memory: Memory,
    cfg: &MachineConfig,
    seen: &BTreeMap<(String, u32), bool>,
) -> rusqlite::Result<Room> {
    let leases = store::leases(c)?;
    let held: BTreeSet<(String, u32)> = leases
        .iter()
        .filter_map(|lease| Some((lease.project.clone()?, lease.slot?)))
        .chain(
            reservations::all(c)?
                .into_iter()
                .map(|r| (r.project, r.slot)),
        )
        .collect();
    let holds_a_slot = |id: i64| {
        leases
            .iter()
            .any(|lease| lease.id == id && lease.slot.is_some())
    };
    let requests = store::waiters(c)?
        .into_iter()
        .filter(|w| w.project.is_some() && !w.lease.is_some_and(holds_a_slot))
        .count();
    let stacks = stacks_to_start(held.iter().map(|slot| seen.get(slot).copied()), requests);
    Ok(Room::new(memory, cfg.stack_ram_mb, stacks))
}
