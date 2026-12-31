//! One screen of who has what. Short on purpose: agents read it too.

use std::collections::BTreeMap;

use gantry_core::lab::config::MachineConfig;
use gantry_core::lab::devices::{DeviceRow, device_line};
use gantry_core::lab::memory::gb;
use gantry_core::lab::queue::{Holding, held_by, live_queue, owner_slot_counts, waiter_capped};
use gantry_core::lab::ready::{Readiness, USB_DEBUGGING_OFF_WORDS};
use gantry_core::lab::reserve::lapses_at;
use gantry_core::lab::{ago, js_round};
use gantry_core::status::Job;
use serde::Serialize;

use super::context::{self, project_config};
use super::host;
use super::stack;
use super::wire::{Board, DeviceLine, Lease, Reservation, STATUS, Waiter, slot_inventory};
use crate::client;
use crate::output::Failure;
use crate::paths::Paths;
use gantry_core::lab::base_name;
use gantry_core::lab::room::Room;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    devices: Vec<DeviceLine>,
    leases: Vec<LeaseLine>,
    slots: Vec<SlotLine>,
    owners: Vec<OwnerLine>,
    waiting: Vec<String>,
    /// The running jobs with their booking (`devlab job`); the waiting ones are in `waiting`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    jobs: Vec<Job>,
    /// Always `active`: the daemon answering is the watcher (#18), where devlab asked systemd
    /// about its devlab-watch unit.
    watcher: &'static str,
    #[serde(rename = "memAvailableMB")]
    mem_available_mb: i64,
    /// What is free after the CI slice's headroom; none without a CI slice (#84).
    #[serde(rename = "memAfterCiMB", skip_serializing_if = "Option::is_none")]
    mem_after_ci_mb: Option<i64>,
    /// The room for one more claim, part by part; none while nothing is set aside for the claims
    /// let in, when room is what is free (#391).
    #[serde(skip_serializing_if = "Option::is_none")]
    room: Option<Room>,
}

/// One lease: how old it is, how long it has run nothing, and what it runs (#57).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LeaseLine {
    id: i64,
    worktree: String,
    owner: String,
    /// Minutes since it was granted.
    age_min: i64,
    /// Minutes it has run nothing: 0 while it runs a command.
    idle_min: i64,
    running: Option<String>,
    /// Made with `--own`: only `DEVLAB_LEASE` names it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    own: bool,
}

#[derive(Serialize)]
struct SlotLine {
    project: String,
    slot: u32,
    stack: String,
    holder: String,
    last: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OwnerLine {
    project: String,
    owner: String,
    held: u32,
    cap: Option<u32>,
    max_slots: Option<u32>,
}

/// The devices adb lists as `device`, in the status table's order.
pub fn ready_serials() -> Result<Vec<String>, Failure> {
    Ok(board()?
        .devices
        .into_iter()
        .filter(|d| d.state == "ready")
        .map(|d| d.serial)
        .collect())
}

/// devlab's status: its screen, or with `json` the screen's JSON.
pub fn render(json: bool) -> Result<String, Failure> {
    let board = board()?;
    if json {
        let report = report(&board, &context::machine_config()?);
        return serde_json::to_string_pretty(&report)
            .map_err(|e| Failure::precondition(format!("cannot write the status: {e}")));
    }
    screen(&board)
}

/// The daemon's board.
pub(super) fn board() -> Result<Board, Failure> {
    client::call(&Paths::from_env()?, STATUS, &())
}

/// The board as devlab's status screen shows it.
fn screen(board: &Board) -> Result<String, Failure> {
    let report = report(board, &context::machine_config()?);
    let mut out = Vec::new();
    if report.devices.is_empty() {
        out.push("devices: none attached".to_owned());
    } else {
        out.push("devices".to_owned());
        for d in &report.devices {
            // A phone adb calls ready shows its readiness (#55): locked, asleep, …
            let state = match &d.readiness {
                Some(word) if d.kind == "phone" && d.state == "ready" => word.clone(),
                // A phone adb doesn't list says what to do, not adb's word for it (#73).
                Some(word) if word == Readiness::UsbDebuggingOff.word() => {
                    USB_DEBUGGING_OFF_WORDS.to_owned()
                }
                _ => d.state.clone(),
            };
            out.push(device_line(&DeviceRow {
                serial: d.serial.clone(),
                kind: d.kind.clone(),
                model: d.model.clone(),
                state,
                holder: d.holder.clone(),
            }));
        }
    }
    if !report.leases.is_empty() {
        out.push("leases".to_owned());
        for l in &report.leases {
            let running = l
                .running
                .as_deref()
                .map_or_else(String::new, |command| format!(", running {command}"));
            out.push(format!(
                "  lease {} {} ({}){}: age {}m, idle {}m{running}",
                l.id,
                l.worktree,
                l.owner,
                if l.own { " --own" } else { "" },
                l.age_min,
                l.idle_min
            ));
        }
    }
    if !report.jobs.is_empty() {
        out.push("jobs".to_owned());
        for job in &report.jobs {
            out.push(format!(
                "  job {} {} {} ({}): {}, age {}m",
                job.id,
                job.name,
                base_name(&job.worktree),
                job.owner,
                job.booking(),
                minutes(board.now, job.created)
            ));
        }
    }
    if !report.slots.is_empty() {
        out.push("stack slots".to_owned());
        for s in &report.slots {
            let last = if !s.last.is_empty() && s.holder == "free" {
                format!(" (last: {})", s.last)
            } else {
                String::new()
            };
            out.push(format!(
                "  {} {:<3} {:<28} {}{last}",
                s.project, s.slot, s.stack, s.holder
            ));
        }
        let mut projects: Vec<&str> = Vec::new();
        for o in &report.owners {
            if !projects.contains(&o.project.as_str()) {
                projects.push(&o.project);
            }
        }
        for project in projects {
            let mine: Vec<&OwnerLine> = report
                .owners
                .iter()
                .filter(|o| o.project == project)
                .collect();
            let cap = mine
                .first()
                .and_then(|o| o.cap.zip(o.max_slots))
                .map_or_else(String::new, |(cap, max)| format!(" (cap {cap} of {max})"));
            let held: Vec<String> = mine
                .iter()
                .map(|o| {
                    let at_cap = if o.cap.is_some_and(|cap| o.held >= cap) {
                        " at cap"
                    } else {
                        ""
                    };
                    let cap = o.cap.map_or_else(|| "?".to_owned(), |c| c.to_string());
                    format!("{} {}/{cap}{at_cap}", o.owner, o.held)
                })
                .collect();
            out.push(format!("  {project} per owner{cap}: {}", held.join(", ")));
        }
    }
    if !report.waiting.is_empty() {
        out.push(format!("waiting: {}", report.waiting.join("; ")));
    }
    let after_ci = report
        .mem_after_ci_mb
        .map_or_else(String::new, |mb| format!(", {} GB free after CI", gb(mb)));
    let room = report
        .room
        .and_then(|room| Some((room.free_mb, room.set_aside()?)))
        .map_or_else(String::new, |(mb, aside)| {
            format!(", {} GB room ({aside})", gb(mb))
        });
    out.push(format!(
        "memory {} GB free{after_ci}{room}; watcher {}",
        gb(report.mem_available_mb),
        report.watcher
    ));
    Ok(out.join("\n"))
}

fn report(board: &Board, cfg: &MachineConfig) -> Report {
    let memory = host::memory(&cfg.ci_slice).with_ci(&cfg.ci_slice, host::ci_booked_mb());
    let rows = slot_inventory(&board.slots, &board.reservations);
    let slots = rows
        .iter()
        .map(|s| {
            let holder = board.leases.iter().find(|l| {
                l.project.as_deref() == Some(s.project.as_str()) && l.slot == Some(s.slot)
            });
            let reserved = board
                .reservations
                .iter()
                .find(|r| r.project == s.project && r.slot == s.slot);
            let id = stack::slot_stack_id(s);
            SlotLine {
                project: s.project.clone(),
                slot: s.slot,
                // One devlab owns is one its idle timer stops (#84).
                stack: match (stack::running(&id), s.stack_ours) {
                    (true, true) => format!("up ({id}, devlab's)"),
                    (true, false) => format!("up ({id})"),
                    (false, _) => "down".to_owned(),
                },
                holder: holder.map_or_else(
                    || {
                        reserved.map_or_else(
                            || "free".to_owned(),
                            |r| {
                                format!(
                                    "reserved by {} (reservation {}), {}",
                                    r.owner_label,
                                    r.id,
                                    lapse(board.now, r)
                                )
                            },
                        )
                    },
                    |l| format!("lease {} {}", l.id, base_name(&l.worktree)),
                ),
                last: s
                    .last_worktree
                    .as_deref()
                    .map_or_else(String::new, |wt| base_name(wt).to_owned()),
            }
        })
        .collect();
    // A reservation counts against its owner's cap like a lease.
    let holdings: Vec<Holding> = board
        .leases
        .iter()
        .map(Lease::holding)
        .chain(board.reservations.iter().map(Reservation::holding))
        .collect();
    // Each project's cap, read from the config of a worktree that holds one of its slots.
    let mut caps: BTreeMap<String, Option<(u32, u32)>> = BTreeMap::new();
    let mut cap_of = |project: &str| -> Option<(u32, u32)> {
        *caps.entry(project.to_owned()).or_insert_with(|| {
            let worktree = board
                .leases
                .iter()
                .find(|l| l.project.as_deref() == Some(project))
                .map(|l| &l.worktree)
                .or_else(|| {
                    board
                        .reservations
                        .iter()
                        .find(|r| r.project == project)
                        .map(|r| &r.worktree)
                })?;
            let p = project_config(worktree).ok().flatten()?;
            Some((gantry_core::lab::config::owner_cap(cfg, &p), p.max_slots))
        })
    };
    let owners = owner_slot_counts(&holdings)
        .into_iter()
        .map(|o| {
            let c = cap_of(&o.project);
            OwnerLine {
                project: o.project,
                owner: o.owner_label,
                held: o.held,
                cap: c.map(|(cap, _)| cap),
                max_slots: c.map(|(_, max)| max),
            }
        })
        .collect();
    let held = held_by(&holdings);
    let queue: Vec<_> = board.waiters.iter().map(Waiter::entry).collect();
    let waiting = board
        .waiters
        .iter()
        .zip(live_queue(&queue, &holdings))
        .map(|(w, entry)| {
            let capped = if waiter_capped(&entry, &held).is_some() {
                " (owner at its slot cap)"
            } else {
                ""
            };
            let books = board
                .job_needs
                .get(&w.id)
                .map_or_else(String::new, |mb| format!(", books {} GB", gb(*mb)));
            format!(
                "{} for {}{books}{capped}",
                w.label,
                ago(board.now, w.created)
            )
        })
        .collect();
    let leases = board
        .leases
        .iter()
        .map(|l| {
            let running = board
                .running
                .iter()
                .find(|r| r.lease == l.id)
                .map(|r| r.command.clone());
            LeaseLine {
                id: l.id,
                worktree: base_name(&l.worktree).to_owned(),
                owner: l.owner_label.clone(),
                age_min: minutes(board.now, l.created),
                idle_min: if running.is_some() {
                    0
                } else {
                    minutes(board.now, l.touched)
                },
                running,
                own: l.own,
            }
        })
        .collect();
    Report {
        devices: board.devices.clone(),
        leases,
        slots,
        owners,
        waiting,
        jobs: board.jobs.clone(),
        watcher: "active",
        mem_available_mb: memory.available_mb,
        mem_after_ci_mb: memory.ci_headroom_mb.map(|_| memory.free_mb()),
        room: board.room.filter(|room| room.set_aside().is_some()),
    }
}

/// Whole minutes from `then` to `now`, rounded as [`ago`] rounds them.
/// When an idle reservation goes back to the pool: `lapses in 20 min unless used`, rounded up.
fn lapse(now: i64, r: &Reservation) -> String {
    let secs = lapses_at(r.created, r.used) - now;
    if secs <= 0 {
        "lapses now unless used".to_owned()
    } else {
        format!("lapses in {} min unless used", (secs + 59) / 60)
    }
}

fn minutes(now: i64, then: i64) -> i64 {
    #[allow(clippy::cast_precision_loss)]
    js_round((now - then) as f64 / 60.0)
}
