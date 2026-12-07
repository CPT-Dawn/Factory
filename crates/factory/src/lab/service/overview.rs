//! The lab as `factory status` shows it: leases, slots and queue from the lease store, and the
//! room for a lead from the host's memory, the stack sweep's last look and each project's
//! `devlab.json`. Unlike the lab's own status table it never asks adb, so a call runs no command.

use factory_core::admission::LearnedNeeds;
use factory_core::lab::room::Room;
use factory_core::status::{self, Queued};

use super::{Answer, Lab, store};
use crate::lab::reservations;

impl Lab {
    /// The leases, slots and queue now, after the same housekeeping every lab call does (a
    /// dead owner's lease is dropped first).
    pub async fn overview(self: &std::sync::Arc<Self>) -> Answer<status::Lab> {
        let lab = std::sync::Arc::clone(self);
        tokio::task::spawn_blocking(move || lab.overview_now())
            .await
            .unwrap_or_else(|e| Err(super::failed(&e)))
    }

    /// The room for one more claim now, before the leads just admitted are taken from it, and
    /// the host floor: the lab's part of admitting a lead (#225). Only the stacks granted and not
    /// up count; a request still queued is promised nothing yet. Blocks on the lease store.
    pub fn room_now(&self) -> Answer<(Room, i64)> {
        let cfg = crate::lab::context::machine_config().unwrap_or_default();
        let memory = self.memory(&cfg.ci_slice);
        let seen = super::lock_ignoring_poison(&self.stacks).clone();
        let peaks = self.needs.peaks();
        let room = self.write(|c, _| super::room::granted(c, memory, &cfg, &seen, &peaks))?;
        Ok((room, cfg.host_floor_mb))
    }

    fn overview_now(&self) -> Answer<status::Lab> {
        let cfg = crate::lab::context::machine_config().unwrap_or_default();
        let memory = self.memory(&cfg.ci_slice);
        let seen = super::lock_ignoring_poison(&self.stacks).clone();
        let (mut lab, claims) = self.write(|c, _| {
            let leases = store::leases(c)?;
            let held = reservations::all(c)?;
            let waiters = store::waiters(c)?;
            let claims = super::room::claims(&leases, &held, &waiters, &store::emulators(c)?);
            let slots = store::slots(c)?
                .into_iter()
                .map(|row| status::Slot {
                    lease: leases
                        .iter()
                        .find(|lease| {
                            lease.project.as_deref() == Some(row.project.as_str())
                                && lease.slot == Some(row.slot)
                        })
                        .map(|lease| lease.id),
                    reservation: held
                        .iter()
                        .find(|r| r.project == row.project && r.slot == row.slot)
                        .map(|r| r.id),
                    project: row.project,
                    slot: row.slot,
                    last_worktree: row.last_worktree,
                    stack_ours: row.stack_ours,
                    stopping: row.stopping,
                    idle_since: row.idle_since,
                })
                .collect();
            let queue = waiters
                .into_iter()
                .map(|waiter| Queued {
                    id: waiter.id,
                    label: waiter.label,
                    project: waiter.project,
                    created: waiter.created,
                    deadline_ms: waiter.deadline_ms,
                })
                .collect();
            let leases = leases
                .into_iter()
                .map(|lease| status::Lease {
                    id: lease.id,
                    project: lease.project,
                    slot: lease.slot,
                    worktree: lease.worktree,
                    owner: lease.owner_label,
                    created: lease.created,
                    touched: lease.touched,
                    devices: lease.devices.into_iter().map(|d| d.serial).collect(),
                })
                .collect();
            let reservations = held
                .into_iter()
                .map(|r| status::Reservation {
                    id: r.id,
                    project: r.project,
                    slot: r.slot,
                    worktree: r.worktree,
                    owner: r.owner_label,
                    created: r.created,
                })
                .collect();
            let lab = status::Lab {
                leases,
                slots,
                reservations,
                queue,
                mem_after_ci_mb: Some(memory.free_mb()),
                room: None,
                needs: None,
                stacks_checking: self.stacks_checking(),
            };
            Ok((lab, claims))
        })?;
        let peaks = self.needs.peaks();
        lab.room = Some(claims.room(memory, &cfg, &seen, &peaks));
        lab.needs = Some(LearnedNeeds {
            measuring: self.needs.measuring(),
            ..peaks.learned(cfg.host_floor_mb, cfg.stack_ram_mb)
        });
        Ok(lab)
    }
}
