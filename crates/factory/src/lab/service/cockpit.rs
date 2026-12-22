//! The lab as the cockpit feed counts it: slots held out of known, phones ready out of plugged
//! in, the queue and its oldest request, what the stacks hold, and whether docker and adb answer,
//! from the lease store and the daemon's own checks. It names no holder. Like the overview it
//! runs no command: the phone watcher and the stack sweep do the asking, on their own time.

use std::collections::BTreeMap;
use std::sync::{Arc, mpsc};
use std::time::Instant;

use factory_core::cockpit::lab::{Lab as CockpitLab, Stack};
use factory_core::lab::ready::Readiness;

use super::super::wire::{SlotRow, slot_inventory};
use super::super::{context, readiness, stack};
use super::{Answer, Lab, lock_ignoring_poison, now_ms, reservations, store};
use crate::needs::STACK_END;
use factory_core::event::Fields;

impl Lab {
    /// The lab for the cockpit feed: its error when the store can't be read.
    pub async fn cockpit(self: &Arc<Self>) -> CockpitLab {
        let lab = Arc::clone(self);
        let read = tokio::task::spawn_blocking(move || lab.cockpit_now())
            .await
            .unwrap_or_else(|e| Err(super::failed(&e)));
        read.unwrap_or_else(|failure| CockpitLab {
            now: now_ms(),
            error: Some(failure.message),
            ..CockpitLab::default()
        })
    }

    fn cockpit_now(&self) -> Answer<CockpitLab> {
        let cfg = context::machine_config().unwrap_or_default();
        let memory = self.memory(&cfg.ci_slice);
        let (shown, stale, lists) = {
            let list = self.attached.borrow();
            (list.shown.clone(), list.stale, list.lists)
        };
        // adb is down once its stream ended with none following (one that never starts ends at
        // once), up while a stream follows the list, and unknown before the first list.
        let adb = if stale {
            Some(false)
        } else {
            (lists > 0).then_some(true)
        };
        let stacks_seen = lock_ignoring_poison(&self.stacks).clone();
        let hidden = self.hidden_phones(shown.as_deref().unwrap_or_default());
        let peaks = self.needs.peaks();
        self.read(|c| {
            let leases = store::leases(c)?;
            let held = reservations::all(c)?;
            let waiters = store::waiters(c)?;
            let room = super::room::granted(c, memory, &cfg, &stacks_seen, &peaks)?;
            let rows = readiness::all(c)?;
            // The phones adb shows, each with its last probe; the probed ones while no list
            // has come yet. A reserved device is no phone of the lab's, though a list or probe
            // from before it was reserved still names it (#212).
            let reserved = context::reserved_devices();
            let serials: Vec<String> = match &shown {
                Some(list) => list
                    .iter()
                    .filter(|a| a.kind == "phone")
                    .map(|a| a.serial.clone())
                    .collect(),
                None => rows.iter().map(|r| r.serial.clone()).collect(),
            };
            let mut phones: Vec<Option<Readiness>> = serials
                .iter()
                .filter(|serial| !reserved.contains(serial))
                .map(|serial| {
                    rows.iter()
                        .find(|r| &r.serial == serial)
                        .map(|r| r.known.readiness)
                })
                .collect();
            // A phone adb doesn't list, but the USB bus shows: its USB debugging is off.
            phones.extend(hidden.iter().map(|_| Some(Readiness::UsbDebuggingOff)));
            // The slots the store knows, and those only the sweep found a stack on.
            let mut slots = slot_inventory(&store::slots(c)?, &held);
            for (project, slot) in stacks_seen.keys() {
                if !slots
                    .iter()
                    .any(|r| &r.project == project && r.slot == *slot)
                {
                    slots.push(unrecorded(project, *slot));
                }
            }
            let stacks = slots
                .into_iter()
                .map(|row| Stack {
                    up: stacks_seen.get(&(row.project.clone(), row.slot)).copied(),
                    held: leases.iter().any(|lease| {
                        lease.project.as_deref() == Some(row.project.as_str())
                            && lease.slot == Some(row.slot)
                    }),
                    project: row.project,
                    slot: row.slot,
                })
                .collect();
            let lab = CockpitLab {
                now: now_ms(),
                phones,
                stacks,
                queue: waiters.len(),
                // A request's `created` is in seconds since the epoch.
                oldest_wait: waiters.iter().map(|w| w.created).min().map(|s| s * 1000),
                mem_available_mb: memory.available_mb,
                room: Some(room),
                stacks_mb: lock_ignoring_poison(&self.stacks_mb)
                    .map(|mb| i64::try_from(mb).unwrap_or(i64::MAX)),
                docker: *lock_ignoring_poison(&self.docker),
                adb,
                usb_unread_since: self.usb_unread_since(),
                error: None,
            };
            Ok(lab)
        })
    }

    /// Starts the stack sweep: whether each slot's stack runs, kept for the cockpit feed, looked at again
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
                        let containers = stack::Containers::now();
                        let looks: Vec<((String, u32), String, bool)> = slots
                            .into_iter()
                            .map(|row| {
                                let id = stack::slot_stack_id(&row);
                                let up = containers.as_ref().is_some_and(|c| c.runs(&id));
                                ((row.project, row.slot), id, up)
                            })
                            .collect();
                        let up: Vec<&str> = looks
                            .iter()
                            .filter(|(_, _, up)| *up)
                            .map(|(_, id, _)| id.as_str())
                            .collect();
                        let held = containers.as_ref().map(|c| c.memory(&up));
                        lab.measure_stacks(&looks, &held.unwrap_or_default());
                        *lock_ignoring_poison(&lab.stacks) =
                            looks.into_iter().map(|(slot, _, up)| (slot, up)).collect();
                        // Asked on every look, slot or none: docker is a system the cockpit shows.
                        *lock_ignoring_poison(&lab.docker) = Some(containers.is_some());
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
    /// and whether it runs) has held, and what they all hold now (`held`, by project id), and writes a `stack-end` with
    /// its peak for each stack seen to stop since: a measured stack its project's learned need is
    /// read from (#226). A stack any look could not read whole is not measured until it stops:
    /// a peak read before a container came, or while one could not be read, would pass a part
    /// of the stack for all of it.
    fn measure_stacks(
        &self,
        looks: &[((String, u32), String, bool)],
        held: &BTreeMap<String, stack::StackMemory>,
    ) {
        let ended: Vec<((String, u32), u64)> = {
            let mut peaks = lock_ignoring_poison(&self.stack_peaks);
            // What the running stacks hold now: none unless every one of them could be read, so a
            // stack that can't be is never shown as holding nothing.
            let mut now_mb = Some(0u64);
            for (slot, id, _) in looks.iter().filter(|(_, _, up)| *up) {
                let memory = held.get(id).copied();
                let most = peaks.entry(slot.clone()).or_insert(Some(0));
                *most = most.zip(memory).map(|(most, m)| most.max(m.peak_mb));
                now_mb = now_mb
                    .zip(memory.and_then(|m| m.current_mb))
                    .map(|(sum, mb)| sum.saturating_add(mb));
            }
            *lock_ignoring_poison(&self.stacks_mb) = now_mb;
            let stopped: Vec<(String, u32)> = peaks
                .keys()
                .filter(|slot| !looks.iter().any(|(s, _, up)| s == *slot && *up))
                .cloned()
                .collect();
            stopped
                .into_iter()
                .filter_map(|slot| peaks.remove(&slot).flatten().map(|peak| (slot, peak)))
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
