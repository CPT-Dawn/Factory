//! The lab as the cockpit feed counts it: slots active out of total, phones ready out of
//! plugged in, what the stacks use, and the queue. The daemon fills it from its stored checks;
//! nothing here asks adb or docker. It names no holder, slot owner or waiter.

use serde::{Deserialize, Serialize};

use crate::lab::ready::Readiness;

/// The lab as the daemon last checked it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lab {
    /// When it was read, in milliseconds since the epoch.
    pub now: i64,
    /// Each phone plugged in, with its last readiness: none before its first check.
    pub phones: Vec<Option<Readiness>>,
    /// Every stack slot the lab knows.
    pub stacks: Vec<Stack>,
    /// The requests queued for a device or a slot.
    pub queue: usize,
    /// When the oldest of them was queued, in milliseconds since the epoch.
    #[serde(default)]
    pub oldest_wait: Option<i64>,
    /// `MemAvailable`, in MB.
    pub mem_available_mb: i64,
    /// Room, part by part, once the daemon has counted it.
    #[serde(default)]
    pub room: Option<crate::lab::room::Room>,
    /// The memory the running stacks use now, in MB; none before the sweep has read it, and
    /// while a running stack's can't be read.
    #[serde(default)]
    pub stacks_mb: Option<i64>,
    /// Whether docker answered the stack sweep's last look; unknown before its first.
    #[serde(default)]
    pub docker: Option<bool>,
    /// Whether adb's device stream follows the phones: down once a stream ended with none
    /// following; unknown before its first list.
    #[serde(default)]
    pub adb: Option<bool>,
    /// While the USB bus can't be read, when it was last read: the phones counted with their USB
    /// debugging off are the ones found then.
    #[serde(default)]
    pub usb_unread_since: Option<i64>,
    /// Why the store could not be read.
    #[serde(default)]
    pub error: Option<String>,
}

/// One stack slot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stack {
    pub project: String,
    pub slot: u32,
    /// Whether its stack runs; none before the sweep looked.
    pub up: Option<bool>,
    /// Whether a lease holds the slot.
    pub held: bool,
}

impl Lab {
    /// The phones whose last check found them ready.
    pub fn phones_ready(&self) -> usize {
        self.phones
            .iter()
            .filter(|r| **r == Some(Readiness::Ready))
            .count()
    }

    /// The slots a lease holds.
    pub fn slots_active(&self) -> usize {
        self.stacks.iter().filter(|s| s.held).count()
    }

    /// The slots whose stack runs.
    pub fn stacks_up(&self) -> usize {
        self.stacks.iter().filter(|s| s.up == Some(true)).count()
    }
}
