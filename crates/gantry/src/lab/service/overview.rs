//! The lab as `gantry status` shows it: leases, slots and queue from the lease store, and the
//! room for one more claim from the host's memory, the stack sweep's last look and each project's
//! `devlab.json`. Unlike the lab's own status table it never asks adb, so a call runs no command.

use gantry_core::status::{self, Queued};

use super::{Answer, Lab, store};
use crate::lab::reservations;
use crate::lock;

impl Lab {
    /// The leases, slots and queue now, after the same housekeeping every lab call does (a
    /// dead owner's lease is dropped first).
    pub async fn overview(self: &std::sync::Arc<Self>) -> Answer<status::Lab> {
        let lab = std::sync::Arc::clone(self);
        super::blocking(move || lab.overview_now()).await
    }

    fn overview_now(&self) -> Answer<status::Lab> {
        let cfg = crate::lab::context::machine_config().unwrap_or_default();
        let jobs_held = self.jobs_held();
        let memory = self.memory(&cfg.ci_slice);
        let seen = lock(&self.stacks).clone();
        let peaks = self.needs.peaks();
        self.write(|c, now| {
            let leases = store::leases(c)?;
            let held = reservations::all(c)?;
            let waiters = store::waiters(c)?;
            let room = super::room::granted(c, memory, &cfg, &seen, &jobs_held, &peaks, now)?;
            let job_needs = super::job::needs(c, &peaks, cfg.job_ram_mb)?;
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
                    need_mb: job_needs.get(&waiter.id).copied(),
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
                jobs: super::job::shown(c, &jobs_held)?,
                mem_after_ci_mb: Some(memory.free_mb()),
                room: Some(room),
                needs: Some(peaks.learned(cfg.host_floor_mb, cfg.stack_ram_mb, cfg.job_ram_mb)),
                stacks_checking: self.stacks_checking(),
            };
            Ok(lab)
        })
    }
}
