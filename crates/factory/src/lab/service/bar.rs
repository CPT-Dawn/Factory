//! The lab as the bar shows it (#72): each phone's last readiness, the emulators, every stack
//! slot and the queue, from the lease store and the daemon's own checks. Like the overview it
//! runs no command: the phone watcher and the stack sweep do the asking, on their own time.

use std::collections::BTreeMap;
use std::sync::{Arc, mpsc};
use std::time::Instant;

use factory_core::bar::lab::{Emulator, Lab as BarLab, Phone, Stack};
use factory_core::lab::base_name;
use factory_core::lab::emulator::State;
use factory_core::lab::ready::Readiness;

use super::super::wire::{SlotRow, slot_inventory};
use super::super::{context, readiness, stack};
use super::{Answer, Lab, lock_ignoring_poison, now_ms, reservations, store};
use crate::needs::STACK_END;
use factory_core::event::Fields;

impl Lab {
    /// The lab for the bar: its error when the store can't be read.
    pub async fn bar(self: &Arc<Self>) -> BarLab {
        let lab = Arc::clone(self);
        let read = tokio::task::spawn_blocking(move || lab.bar_now())
            .await
            .unwrap_or_else(|e| Err(super::failed(&e)));
        read.unwrap_or_else(|failure| BarLab {
            now: now_ms(),
            error: Some(failure.message),
            ..BarLab::default()
        })
    }

    fn bar_now(&self) -> Answer<BarLab> {
        let cfg = context::machine_config().unwrap_or_default();
        let memory = self.memory(&cfg.ci_slice);
        let shown = self.attached.borrow().shown.clone();
        let stacks_seen = lock_ignoring_poison(&self.stacks).clone();
        let hidden = self.hidden_phones(shown.as_deref().unwrap_or_default());
        let (swept, usb_error) = (hidden.at, hidden.error);
        let (mut lab, claims) = self.read(|c| {
            let leases = store::leases(c)?;
            let held = reservations::all(c)?;
            let waiters = store::waiters(c)?;
            let claims = super::room::claims(&leases, &held, &waiters, &store::emulators(c)?);
            let holder = |serial: &str| {
                leases
                    .iter()
                    .find(|lease| lease.devices.iter().any(|d| d.serial == serial))
                    .map(|lease| base_name(&lease.worktree).to_owned())
            };
            let rows = readiness::all(c)?;
            // The phones adb shows, each with its last probe; the probed ones while no list
            // has come yet.
            let serials: Vec<(String, String)> = match &shown {
                Some(list) => list
                    .iter()
                    .filter(|a| a.kind == "phone")
                    .map(|a| (a.serial.clone(), a.model.clone()))
                    .collect(),
                None => rows
                    .iter()
                    .map(|r| (r.serial.clone(), r.model.clone()))
                    .collect(),
            };
            // A reserved device is no phone of the lab's, though a list or probe from before it
            // was reserved still names it (#212).
            let reserved = context::reserved_devices();
            let mut phones: Vec<Phone> = serials
                .into_iter()
                .filter(|(serial, _)| !reserved.contains(serial))
                .map(|(serial, model)| {
                    let row = rows.iter().find(|r| r.serial == serial);
                    Phone {
                        model: row
                            .map(|r| r.model.clone())
                            .filter(|m| !m.is_empty())
                            .unwrap_or(model),
                        readiness: row.map(|r| r.known.readiness),
                        probed: row.map(|r| r.probed_ms.0),
                        holder: holder(&serial),
                        serial,
                    }
                })
                .collect();
            // A phone adb doesn't list, but the USB bus shows: its USB debugging is off.
            phones.extend(hidden.phones.into_iter().map(|h| Phone {
                model: h.vendor.to_owned(),
                readiness: Some(Readiness::UsbDebuggingOff),
                probed: Some(swept),
                // A leased phone is its holder's, and says so whatever adb shows of it.
                holder: holder(&h.serial),
                serial: h.serial,
            }));
            let emulators = store::emulators(c)?
                .into_iter()
                .map(|e| Emulator {
                    ready: State::from_word(&e.state) == State::Ready,
                    holder: holder(&e.serial),
                    serial: e.serial,
                })
                .collect();
            // The slots the store knows, and those only the sweep found a stack on.
            let mut rows = slot_inventory(&store::slots(c)?, &held);
            for (project, slot) in stacks_seen.keys() {
                if !rows
                    .iter()
                    .any(|r| &r.project == project && r.slot == *slot)
                {
                    rows.push(unrecorded(project, *slot));
                }
            }
            rows.sort_by(|a, b| (&a.project, a.slot).cmp(&(&b.project, b.slot)));
            let stacks = rows
                .into_iter()
                .map(|row| {
                    let lease = leases.iter().find(|lease| {
                        lease.project.as_deref() == Some(row.project.as_str())
                            && lease.slot == Some(row.slot)
                    });
                    let reserved = held
                        .iter()
                        .find(|r| r.project == row.project && r.slot == row.slot);
                    Stack {
                        up: stacks_seen.get(&(row.project.clone(), row.slot)).copied(),
                        ours: row.stack_ours,
                        holder: lease
                            .map(|lease| base_name(&lease.worktree).to_owned())
                            .or_else(|| reserved.map(|r| format!("reserved by {}", r.owner_label))),
                        project: row.project,
                        slot: row.slot,
                    }
                })
                .collect();
            let lab = BarLab {
                now: now_ms(),
                phones,
                emulators,
                stacks,
                queue: waiters.len(),
                max_emulators: cfg.max_emulators,
                mem_available_mb: memory.available_mb,
                mem_after_ci_mb: Some(memory.free_mb()),
                room: None,
                error: None,
                usb_error,
            };
            Ok((lab, claims))
        })?;
        lab.room = Some(claims.room(memory, &cfg, &stacks_seen, &self.needs.peaks()));
        Ok(lab)
    }

    /// Starts the stack sweep: whether each slot's stack runs, kept for the bar, looked at again
    /// every `readinessCheckSec` and on each change to a slot or a lease ([`Lab::notify`]; not
    /// a phone's or a queued request's), so a slot just leased is known at once. It asks docker
    /// on its own thread, so no bar call waits on it.
    pub fn sweep_stacks(self: &Arc<Self>) {
        let (wake, woken) = mpsc::channel();
        if self.sweep.set(wake).is_err() {
            return;
        }
        let lab = Arc::clone(self);
        let _ = std::thread::Builder::new()
            .name("lab-stacks".to_owned())
            .spawn(move || {
                loop {
                    let cfg = context::machine_config().unwrap_or_default();
                    // Every change asked for by now is in the store this look reads.
                    let seen = lock_ignoring_poison(&lab.sweeps).begin();
                    let looked = lab.read(every_slot).is_ok_and(|slots| {
                        let looks: Vec<((String, u32), String, bool)> = slots
                            .into_iter()
                            .map(|row| {
                                let id = stack::slot_stack_id(&row);
                                let up = stack::running(&id);
                                ((row.project, row.slot), id, up)
                            })
                            .collect();
                        lab.measure_stacks(&looks);
                        *lock_ignoring_poison(&lab.stacks) =
                            looks.into_iter().map(|(slot, _, up)| (slot, up)).collect();
                        true
                    });
                    let every =
                        lock_ignoring_poison(&lab.sweeps).over(seen, looked, cfg.readiness_every());
                    let next = Instant::now() + every;
                    loop {
                        match woken.recv_timeout(next.saturating_duration_since(Instant::now())) {
                            // One look answers every change queued before it, and a wake for a
                            // change the last look saw asks for none.
                            Ok(()) => {
                                while woken.try_recv().is_ok() {}
                                if lock_ignoring_poison(&lab.sweeps).checking() {
                                    break;
                                }
                            }
                            Err(mpsc::RecvTimeoutError::Timeout) => break,
                            Err(mpsc::RecvTimeoutError::Disconnected) => return,
                        }
                    }
                }
            });
    }
}

impl Lab {
    /// Keeps the most memory each running stack of `looks` (each slot, its stack's project id,
    /// and whether it runs) has held, and writes a `stack-end` with it for each stack seen to
    /// stop since: a measured stack its project's learned need is read from (#226).
    fn measure_stacks(&self, looks: &[((String, u32), String, bool)]) {
        let ended: Vec<((String, u32), u64)> = {
            let mut peaks = lock_ignoring_poison(&self.stack_peaks);
            for (slot, id, up) in looks {
                if *up && let Some(peak) = stack::peak_mb(id) {
                    let most = peaks.entry(slot.clone()).or_insert(0);
                    *most = (*most).max(peak);
                }
            }
            let stopped: Vec<(String, u32)> = peaks
                .keys()
                .filter(|slot| !looks.iter().any(|(s, _, up)| s == *slot && *up))
                .cloned()
                .collect();
            stopped
                .into_iter()
                .filter_map(|slot| peaks.remove(&slot).map(|peak| (slot, peak)))
                .collect()
        };
        for ((project, slot), peak) in ended {
            let mut fields = Fields::new();
            fields.insert("project".to_owned(), project.into());
            fields.insert("slot".to_owned(), slot.into());
            fields.insert("peak_mb".to_owned(), peak.into());
            self.log(STACK_END, fields);
        }
    }
}

/// Every slot the sweep looks at: each one the store knows or a reservation holds, and every
/// other slot of each project the lab has seen, by the `devlab.json` of a worktree that held or
/// reserved one of its slots: a stack the owner started on a slot no lease took is theirs.
/// Read while the store is: the configs are read after.
fn every_slot(c: &rusqlite::Connection) -> rusqlite::Result<Vec<SlotRow>> {
    let held = reservations::all(c)?;
    let mut rows = slot_inventory(&store::slots(c)?, &held);
    let mut worktrees: BTreeMap<String, String> = BTreeMap::new();
    let seen = rows
        .iter()
        .filter_map(|r| Some((r.project.clone(), r.last_worktree.clone()?)))
        .chain(
            store::leases(c)?
                .into_iter()
                .filter_map(|l| Some((l.project?, l.worktree))),
        )
        .chain(held.into_iter().map(|r| (r.project, r.worktree)));
    for (project, worktree) in seen {
        worktrees.entry(project).or_insert(worktree);
    }
    for (project, worktree) in worktrees {
        let Some(p) = context::project_config(&worktree).ok().flatten() else {
            continue;
        };
        for slot in 0..p.max_slots {
            if !rows.iter().any(|r| r.project == project && r.slot == slot) {
                rows.push(unrecorded(&project, slot));
            }
        }
    }
    rows.sort_by(|a, b| (&a.project, a.slot).cmp(&(&b.project, b.slot)));
    Ok(rows)
}

/// Slot `slot` of `project`, which no lease has held.
fn unrecorded(project: &str, slot: u32) -> SlotRow {
    SlotRow {
        project: project.to_owned(),
        slot,
        last_worktree: None,
        stack_ours: false,
        stack_id: None,
        idle_since: None,
        stopping: false,
    }
}
