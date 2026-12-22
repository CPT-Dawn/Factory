//! The devices an ended lease's marks are being taken off: its reverses, and the battery and doze a
//! run of it may have faked. Nobody holds such a device, so a waiter may be granted it at once, but
//! the first look at it waits until the clean-up is over. Else the look would find the faked
//! battery, and the clean-up would take off the reverses of the lease the device goes to next.

use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use super::{Lease, lock_ignoring_poison};

/// How long a look waits for a clean-up: one on a phone that answers takes about 0.1 s.
const PATIENCE: Duration = Duration::from_secs(5);

/// How many clean-ups run on each device, by serial.
#[derive(Default)]
pub struct Cleanups {
    running: Mutex<BTreeMap<String, usize>>,
    ended: Condvar,
}

/// The clean-up of some devices, over once this is dropped.
pub struct Cleanup {
    of: Arc<Cleanups>,
    serials: Vec<String>,
}

impl Cleanups {
    /// The clean-up of the devices of `leases`, which just ended. Begun while the store that ended
    /// them is still locked, so no look at one comes before it.
    pub fn begin<'a>(self: &Arc<Self>, leases: impl IntoIterator<Item = &'a Lease>) -> Cleanup {
        self.begin_for(
            leases
                .into_iter()
                .flat_map(|l| l.devices.iter().map(|d| d.serial.clone()))
                .collect(),
        )
    }

    /// Work on the devices `serials` that a look at one waits for as for a clean-up.
    pub fn begin_for(self: &Arc<Self>, serials: Vec<String>) -> Cleanup {
        let mut running = lock_ignoring_poison(&self.running);
        for serial in &serials {
            *running.entry(serial.clone()).or_default() += 1;
        }
        Cleanup {
            of: Arc::clone(self),
            serials,
        }
    }

    /// Waits until no clean-up of `serial` runs, or for [`PATIENCE`].
    pub fn wait_for(&self, serial: &str) {
        let running = lock_ignoring_poison(&self.running);
        let _ = self
            .ended
            .wait_timeout_while(running, PATIENCE, |r| r.contains_key(serial));
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        let mut running = lock_ignoring_poison(&self.of.running);
        for serial in &self.serials {
            if let Some(n) = running.get_mut(serial) {
                *n -= 1;
                if *n == 0 {
                    running.remove(serial);
                }
            }
        }
        self.of.ended.notify_all();
    }
}
