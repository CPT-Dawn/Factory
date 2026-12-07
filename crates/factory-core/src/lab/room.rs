//! **Room** (ADR 0006): one number for every claim on memory, whether a lead, a stack or an
//! emulator. It is the host's `MemAvailable` less what is already promised elsewhere: the CI
//! slice's headroom, cut to the CI booking (#176), in which each CI job counts once at its class's
//! learned need; the learned need of each stack devlab has granted whose stack doesn't run yet (a
//! running stack's memory is in `MemAvailable` already); and the leads admitted in the last five
//! minutes, at their learned needs (#225); and the RAM of each emulator still booting. There is
//! no kvm floor (#226): a kvm job is in the CI
//! booking alone. Swap isn't counted.

use serde::{Deserialize, Serialize};

use super::memory::Memory;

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
    /// The stacks to start: one per slot granted whose stack isn't seen running, and, where
    /// room is shown for a lead, one per request queued for a slot.
    pub stacks: u32,
    /// The learned needs of the leads admitted in the last five minutes, whose memory may not
    /// be out of `MemAvailable` yet (ADR 0006): 0 when none was.
    #[serde(default)]
    pub leads_mb: i64,
    /// The leads admitted in the last five minutes.
    #[serde(default)]
    pub leads: u32,
    /// The RAM of the emulators still booting, whose memory isn't taken yet but will be.
    #[serde(default)]
    pub emulators_mb: i64,
    /// The emulators still booting.
    #[serde(default)]
    pub emulators: u32,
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
            leads_mb: 0,
            leads: 0,
            emulators_mb: 0,
            emulators: 0,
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

    /// The free part, from the others. Each part is 0 or more, so a sum past `i64`'s range
    /// stops at its least: the room is never wrapped round to a large one.
    fn counted(self) -> Room {
        Room {
            free_mb: self
                .available_mb
                .saturating_sub(self.ci_headroom_mb)
                .saturating_sub(self.stacks_mb)
                .saturating_sub(self.leads_mb)
                .saturating_sub(self.emulators_mb),
            ..self
        }
    }
}

/// The stacks to start, and their learned needs together in MB: one for each slot leased or
/// reserved whose stack the sweep hasn't seen running (`held`: what it saw of each, none before
/// its first look, with its project's need), and one for each slot each queued request takes
/// (`requests`: how many, with its project's need). A sum past the range stops at its most.
pub fn stacks_to_start(
    held: impl IntoIterator<Item = (Option<bool>, i64)>,
    requests: impl IntoIterator<Item = (u32, i64)>,
) -> (u32, i64) {
    held.into_iter()
        .filter(|(up, _)| *up != Some(true))
        .map(|(_, need)| (1, need))
        .chain(requests)
        .fold((0u32, 0i64), |(stacks, mb), (n, need)| {
            (
                stacks.saturating_add(n),
                mb.saturating_add(need.max(0).saturating_mul(i64::from(n))),
            )
        })
}
