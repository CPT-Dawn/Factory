//! The **room for a lead** (#166): what `factory status` and the bar report as free for one more
//! lead. It is the host's `MemAvailable` less what is already promised elsewhere: the CI slice's
//! headroom (cut to the CI booking, #176), the host floor the kvm runners need before they take a job while one waits or runs,
//! the stacks devlab has granted or queued that don't run yet (a running stack's memory is in
//! `MemAvailable` already), and the leads admitted in the last five minutes, at their learned
//! needs (#225).

use serde::{Deserialize, Serialize};

use super::memory::Memory;

/// The host memory, in MB, a kvm runner needs free before it takes a job when the config names
/// none: what the owner's emulator runners ask (9.5 GB, the 2026-12-02 night's "under 9728 MB").
pub const DEFAULT_KVM_FLOOR_MB: i64 = 9728;

/// The room for a lead, part by part, in MB.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Room {
    /// `MemAvailable`.
    pub available_mb: i64,
    /// What the CI slice may still grow by, cut to what the watched CI's jobs queued or running
    /// book (#176): 0 without a slice, and while CI is idle.
    pub ci_headroom_mb: i64,
    /// The host memory a kvm runner needs free before it takes a job (`[ci] kvm_floor_mb`),
    /// kept while a kvm job waits or runs: 0 while none does.
    pub kvm_floor_mb: i64,
    /// The watched repos' kvm jobs waiting or running.
    pub kvm_jobs: u32,
    /// `stackRamMB` for each stack to start.
    pub stacks_mb: i64,
    /// The stacks to start: one per slot leased or reserved whose stack isn't seen running, and
    /// one per request queued for a slot.
    pub stacks: u32,
    /// The learned needs of the leads admitted in the last five minutes, whose memory may not
    /// be out of `MemAvailable` yet (ADR 0006): 0 when none was.
    #[serde(default)]
    pub leads_mb: i64,
    /// The leads admitted in the last five minutes.
    #[serde(default)]
    pub leads: u32,
    /// What a lead may use: the available memory less the other parts. Below 0 when they are
    /// promised more than there is.
    pub free_mb: i64,
}

impl Room {
    /// The room as the lab sees it, with `stacks` to start at `stack_ram_mb` each, and no
    /// kvm job known ([`Room::with_kvm`] adds them).
    pub fn new(memory: Memory, stack_ram_mb: i64, stacks: u32) -> Room {
        Room {
            available_mb: memory.available_mb,
            ci_headroom_mb: memory.headroom_mb(),
            kvm_floor_mb: 0,
            kvm_jobs: 0,
            stacks_mb: stack_ram_mb.max(0).saturating_mul(i64::from(stacks)),
            stacks,
            leads_mb: 0,
            leads: 0,
            free_mb: 0,
        }
        .counted()
    }

    /// The room with `leads` leads admitted in the last five minutes still promised, at
    /// `leads_mb` together ([`crate::admission::promised`]).
    #[must_use]
    pub fn with_leads(self, leads: u32, leads_mb: i64) -> Room {
        Room {
            leads_mb: leads_mb.max(0),
            leads,
            ..self
        }
        .counted()
    }

    /// The room with `jobs` kvm jobs waiting or running: the kvm runners' `floor_mb` is kept
    /// while there is one, [`DEFAULT_KVM_FLOOR_MB`] when none is named (no config key, or a
    /// daemon client that sends none).
    #[must_use]
    pub fn with_kvm(self, floor_mb: Option<i64>, jobs: u32) -> Room {
        let floor_mb = floor_mb.unwrap_or(DEFAULT_KVM_FLOOR_MB);
        Room {
            kvm_floor_mb: if jobs > 0 { floor_mb.max(0) } else { 0 },
            kvm_jobs: jobs,
            ..self
        }
        .counted()
    }

    /// The free part, from the others. Each part is 0 or more, so a sum past `i64`'s range
    /// stops at its least: the room is never wrapped round to a large one.
    fn counted(self) -> Room {
        Room {
            free_mb: self
                .available_mb
                .saturating_sub(self.ci_headroom_mb)
                .saturating_sub(self.kvm_floor_mb)
                .saturating_sub(self.stacks_mb)
                .saturating_sub(self.leads_mb),
            ..self
        }
    }
}

/// The stacks to start: one for each slot leased or reserved whose stack the sweep hasn't seen
/// running (`held`: what it saw of each, none before its first look), and one for each slot each
/// queued request takes (`requests`). A count past `u32` stops at its most.
pub fn stacks_to_start(
    held: impl IntoIterator<Item = Option<bool>>,
    requests: impl IntoIterator<Item = u32>,
) -> u32 {
    let held = held.into_iter().filter(|up| *up != Some(true)).count();
    requests
        .into_iter()
        .fold(u32::try_from(held).unwrap_or(u32::MAX), u32::saturating_add)
}
