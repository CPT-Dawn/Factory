//! The emulators something in this daemon sees through: a boot, from its grant until it has handed
//! the emulator over or failed, or a discard, until the emulator is stopped and forgotten. One the
//! store has as booting that nothing here runs for would stay so for good, its memory booked and
//! its place taken, so the keeper stops and forgets it (#370).

use std::sync::{Arc, Mutex};

use tokio::sync::Notify;

use super::keeper::on_thread;
use super::{Lab, store};
use crate::lock;
use factory_core::lab::emulator::{Settle, State, without_boot};

/// The emulators that are seen through, by index; one twice while its boot's discard begins.
#[derive(Default)]
pub struct Boots {
    running: Mutex<Vec<u32>>,
    ended: Notify,
}

/// The boot, or the discard, of some emulators; over once this is dropped.
pub struct Underway {
    of: Arc<Boots>,
    idxs: Vec<u32>,
}

impl Boots {
    /// Sees the emulators `idxs` through. A boot begins under the store's lock, in the
    /// transaction that has them booting: no look finds them there with nothing running for them.
    pub fn begin(self: &Arc<Self>, idxs: Vec<u32>) -> Underway {
        lock(&self.running).extend(&idxs);
        Underway {
            of: Arc::clone(self),
            idxs,
        }
    }

    fn runs(&self, idx: u32) -> bool {
        lock(&self.running).contains(&idx)
    }

    /// Returns once a boot or a discard has ended since the last call returned.
    pub async fn ended(&self) {
        self.ended.notified().await;
    }
}

impl Underway {
    pub fn idxs(&self) -> &[u32] {
        &self.idxs
    }
}

impl Drop for Underway {
    fn drop(&mut self) {
        let mut running = lock(&self.of.running);
        for idx in &self.idxs {
            if let Some(at) = running.iter().position(|i| i == idx) {
                running.swap_remove(at);
            }
        }
        drop(running);
        self.of.ended.notify_one();
    }
}

impl Lab {
    /// Starts stopping and forgetting each emulator the store has as booting that no boot runs
    /// for: one an earlier daemon left, or whose boot ended with its row still there.
    pub(super) fn discard_unattended(self: &Arc<Self>) {
        // A write, not a read beside them: a boot ends after the write that takes its emulator
        // out of booting, so under the store's lock a row and its boot are of one moment.
        let Ok(left) = self.write(|c, _| {
            let mut rows = store::emulators(c)?;
            rows.retain(|r| {
                without_boot(State::from_word(&r.state)) == Settle::StopAndForget
                    && !self.boots.runs(r.idx)
            });
            Ok(rows)
        }) else {
            return;
        };
        for row in left {
            // No grant boots an index the store still has, so none begins before this does.
            let underway = self.boots.begin(vec![row.idx]);
            let lab = Arc::clone(self);
            on_thread("lab-discard", move || {
                lab.discard(row.idx, &row.avd, underway);
            });
        }
    }
}
