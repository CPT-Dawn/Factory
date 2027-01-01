//! The lab inside the daemon: the lease store, and acquire's wait in the queue.
//!
//! An acquire gathers what it needs from outside (listening ports, whether each slot's stack
//! runs) first, then decides and writes in one short transaction. It waits on a change to the
//! board (a grant, a release, a waiter leaving) or the re-check tick, never in a sleep loop of
//! the CLI's.
//!
//! The keeper ([`keeper`]) does what devlab's watcher did: it frees an owner's leases the moment
//! the owner exits, and stops idle emulators and the idle stacks devlab started.

mod keeper;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, Once, OnceLock, mpsc};
use std::time::Duration;

use gantry_adapters::adb::{AdbCli, AdbTrack};
use gantry_adapters::emulator::{EmulatorSpec, avd_for, level_image, serves};
use gantry_core::admission::Peaks;
use gantry_core::admission::admits;
use gantry_core::event::Fields;
use gantry_core::exit::Exit;
use gantry_core::lab::args::{LONGEST_WAIT, wait_span};
use gantry_core::lab::config::{MachineConfig, device_cap};
use gantry_core::lab::devices::{
    Attached, EmulatorView, HeldBy, Mode, Plan, PlanInput, Unready, device_rows, plan_devices,
    rotate_phones, shown_since,
};
use gantry_core::lab::emulator::{
    Boot, State, boot_step, booting_note, free_indexes, index_of, serial_of, unit_name,
};
use gantry_core::lab::events::waits_for_slot_or_device;
use gantry_core::lab::events::{Asked, LeaseEnd};
use gantry_core::lab::grant::{self, Ask, Decision};
use gantry_core::lab::js_number;
use gantry_core::lab::memory::{CiWatch, Memory, after_ci};
use gantry_core::lab::queue::{
    DeviceNeed, Holding, MemoryClaim, Owed, QueueEntry, kept, over_device_cap, owed, owed_past_cap,
    phones_contested, phones_held_by, promised, takes,
};
use gantry_core::lab::ready::{
    Look, PREPPED_FRESH_MS, Readiness, SECURE_LOCK_PROBE, for_grant, secure_lock,
};
use gantry_core::lab::room::Room;
use gantry_core::lab::run::{End, Phase};
use gantry_core::lab::slots::{SlotView, slot_host_ports, slot_project_id};
use gantry_core::lab::sweep::Sweeps;
use rusqlite::Connection;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncWrite, Lines};
use tokio::sync::{Notify, watch};
use tokio::time::Instant;

use super::check::{CHECK, CheckParams, PhoneCheck};
use super::jobs::{self, JobRow};
use super::store::{self, RunRow, Store};
use super::wire::{
    ADB, ADB_PORT, AcquireParams, AdbParams, AdbPortParams, Board, CI_BOOKED, DeviceAsk,
    DeviceLine, EXEC, EXEC_END, ExecEnd, ExecParams, FindParams, GC, Granted, JOB_END, LEASE,
    Lease, LeaseDevice, LeaseRunning, Owner, Process, ProjectAsk, RECEIVED, RELEASE, RUN_END,
    RUN_END_ID, RUN_START, RUN_STOPPING, ReleaseParams, Released, Reservation, RunAsk, RunEnd,
    RunEnded, RunResume, SETTLING, SLOT, STACK_ROOM, STATUS, STOPPING, SlotParams, StackRoomParams,
    StopParams, Stopping, UNRESERVE, UNRESERVE_IDS, Waiter,
};
use super::{activity, events, readiness, reservations};
use super::{android, at_once, context, host, stack};
use crate::ledger::Ledger;
use crate::lock;
use crate::needs::Needs;
use crate::output::Failure;
use crate::paths::{drop_grace, first_probes, head_start, look_every, probe_aged, recheck};
use crate::protocol::{ErrorBody, Outcome, Request, WaitLeaseParams, WaitLeaseResult, send};
use gantry_core::lab::base_name;

/// How many times one look at a request has phones probed again whose ready probe it found
/// too old: a probe that ages past 10 s again as soon as it is made is not believed.
const REPROBES: u32 = 3;
/// Why a device request waits while adb's track stream is down.
const ADB_RESTARTING: &str = "adb is restarting";
/// How long a call that needs the device list waits for adb's first one.
const FIRST_LIST: Duration = Duration::from_secs(15);
/// How often a booting emulator is looked at without a change to the device list.
const BOOT_LOOK: Duration = Duration::from_secs(2);
/// How long a discard whose emulator's unit ran on waits before it tries again.
const DISCARD_RETRY: Duration = Duration::from_secs(5);
/// How long past its deadline a waiter whose caller is away keeps its place, so a caller that
/// lost the daemon as its wait ran out still hears that it gave up.
const AWAY_GRACE_MS: i64 = 30_000;
/// How long a caller may take to say it has its grant before the grant is given back.
const RECEIVED_TIMEOUT: Duration = Duration::from_secs(10);

mod boots;
mod cleanup;
mod named;
mod phones;
mod proxy;
mod reserve;
mod strays;
pub use job::job;
use phones::Freshen;
pub use reserve::reserve;

/// A request's look at the lab that left it waiting.
struct LastLook {
    /// [`Lab::changed`] as the look began: what came after, it has not seen.
    change: u64,
    /// It waits for a slot or a device, whatever memory it claims once it has that.
    elsewhere: bool,
}

pub struct Lab {
    path: PathBuf,
    store: Mutex<Store>,
    /// Reads that change nothing, beside the writes: what the cockpit and the sweeps look at.
    reader: Mutex<store::Reader>,
    /// Bumped on every change a waiter could be waiting for.
    changed: watch::Sender<u64>,
    /// The last look of each request whose caller waits, by waiter.
    looks: watch::Sender<BTreeMap<i64, LastLook>>,
    /// Wakes the keeper alone: a lease stopped using a device while a waiter was short of one.
    idled: Notify,
    /// What `adb track-devices` showed last, and whether its stream still follows it.
    attached: watch::Sender<DeviceList>,
    /// Starts the one device tracker, on the first call that needs the device list.
    tracking: Once,
    /// The phone watcher's queue, once it runs ([`Lab::watch_phones`]).
    phones: OnceLock<mpsc::Sender<phones::Job>>,
    /// Of each phone's last probe, by serial: when it began on this daemon's monotonic clock,
    /// and of which attachment of the phone. What a grant judges the probe's age by, so a wall
    /// clock that steps can't make an old ready probe count (#63). Written with the phone's
    /// readiness row and read beside it, under the store's lock.
    marks: Mutex<HashMap<String, Mark>>,
    /// Each phone's ABI, by serial, once a grant has read it: a phone's never changes.
    abis: Mutex<HashMap<String, String>>,
    /// The emulators whose boot or discard runs.
    boots: Arc<boots::Boots>,
    /// The devices an ended lease is being cleaned off.
    cleanups: Arc<cleanup::Cleanups>,
    /// The lines of the reservations writes dropped since the last `gc` was told them.
    untold: Mutex<Vec<String>>,
    /// Taken to mark adb's list stale, and by a device grant from its last look at the list
    /// until it has committed: no grant commits from a list whose stream ended before (#63).
    list_gate: Mutex<()>,
    /// The waiters whose callers are connected to this daemon; the rest are kept for callers
    /// that come back after a restart, until they can't.
    callers: Mutex<HashSet<i64>>,
    /// Each lease's adb server proxy and the connections open on them ([`Lab::adb_proxy`]).
    proxies: Mutex<proxy::Proxies>,
    /// Held while a lease's adb proxy starts, from its look for a listener until its port is
    /// kept in the store: no caller gets a port a restart would lose (#200).
    proxy_start: tokio::sync::Mutex<()>,
    /// The owners the keeper watches, by [`Lease::owner_key`].
    watched: Mutex<HashSet<String>>,
    /// What the keeper is stopping because it idled; no grant hands it out meanwhile.
    stopping: Mutex<keeper::Stopping>,
    /// Whether each slot's stack ran at the stack sweep's last look, by project and slot
    /// ([`Lab::sweep_stacks`]): what the cockpit says of the stacks.
    stacks: Mutex<BTreeMap<(String, u32), bool>>,
    /// Wakes the stack sweep, once it runs: a change to the lab may have made or ended a slot.
    sweep: OnceLock<mpsc::Sender<()>>,
    /// The changes the stack sweep is to look at, and those its last finished look had seen
    /// ([`Lab::stacks_checking`]).
    sweeps: Mutex<Sweeps>,
    /// The phones the phone watcher's last sweep of the USB bus found with their USB debugging
    /// off, and when ([`Lab::hidden_phones`]).
    hidden: Mutex<phones::Hidden>,
    /// Tells the ledger's thread that events are queued: it alone appends them, so no lab
    /// call waits on the ledger (#62).
    wake: mpsc::Sender<()>,
    /// What the watched CI books now, once the daemon names its watcher
    /// ([`Lab::book_ci_from`]).
    ci: OnceLock<CiBooked>,
    /// The learned needs, from the peaks the ledger holds (#226).
    needs: Arc<Needs>,
    /// The most memory each running stack's containers were seen to hold, in MB, by project
    /// and slot: what lands in its `stack-end` when the sweep sees it stop. None once a look
    /// could not read the stack whole: it is not measured this run.
    stack_peaks: Mutex<BTreeMap<(String, u32), Option<u64>>>,
    /// What the running stacks' containers held at the stack sweep's last look, in MB; none
    /// before its first.
    stacks_mb: Mutex<Option<u64>>,
    /// The stray adb servers, by pid and port, that the last look could not stop: said once,
    /// not again on every look while they run on (#272).
    unstopped: Mutex<HashSet<(u32, u16)>>,
    /// Whether docker answered the stack sweep's last look; none while it had no slot to look
    /// at.
    docker: Mutex<Option<bool>>,
}

/// What the watched CI says now: the bookings of its jobs queued or running, in MB, none while
/// what CI runs isn't known (#176); and whether self-hosted runners are watched.
pub type CiBooked = Arc<dyn Fn() -> CiWatch + Send + Sync>;

/// What `adb track-devices` showed last, and whether its stream still follows it: one value,
/// so that a reader never pairs a list with another moment's word on it.
#[derive(Clone, Default)]
struct DeviceList {
    /// The list the stream showed last; none until its first.
    shown: Option<Vec<Attached>>,
    /// The stream that showed it ended and no list has followed yet.
    stale: bool,
    /// Which attachment of each device adb shows now, by serial: the number of the list that
    /// first showed it as it shows it now. A probe of another is of an earlier attachment, or
    /// state, of it.
    since: BTreeMap<String, i64>,
    /// When each device that adb no longer shows as `device` stopped being one, by serial.
    gone: BTreeMap<String, Instant>,
    /// How many lists the streams have shown.
    lists: i64,
    /// How many streams have ended: a grant that read the list checks, as it commits, that
    /// none ended meanwhile (#63).
    ends: u64,
}

/// Of a phone's last probe: when it began, on the daemon's monotonic clock, and of which
/// attachment of the phone ([`DeviceList::since`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Mark {
    pub attachment: i64,
    pub at: std::time::Instant,
    /// When a lease last had the phone, if since this probe: it did not see what the lease's
    /// command did to it, and no grant goes by it.
    pub used: Option<std::time::Instant>,
    /// A later look at the phone hangs.
    pub overdue: bool,
    /// What it found; none for a phone adb can't use.
    pub look: Option<Look>,
}

impl Mark {
    /// Of a probe that begins now.
    pub fn new(attachment: i64) -> Mark {
        Mark {
            attachment,
            at: std::time::Instant::now(),
            used: None,
            overdue: false,
            look: None,
        }
    }

    /// How many ms before `now` the probe began.
    pub fn age_ms(&self, now: std::time::Instant) -> i64 {
        let age = now.saturating_duration_since(self.at) + probe_aged();
        i64::try_from(age.as_millis()).unwrap_or(i64::MAX)
    }
}

/// The watcher's probes as a look reads them: each phone's readiness row, and its [`Mark`].
pub(super) struct Probes {
    rows: Vec<readiness::ReadyRow>,
    marks: HashMap<String, Mark>,
}

impl DeviceList {
    /// [`DeviceList::gone`] once adb shows `list`.
    fn gone_by(&self, list: &[Attached]) -> BTreeMap<String, Instant> {
        let mut gone = self.gone.clone();
        gone.retain(|serial, _| state_of(list, serial) != Some("device"));
        for was in self.shown.iter().flatten() {
            if was.state == "device" && state_of(list, &was.serial) != Some("device") {
                gone.insert(was.serial.clone(), Instant::now());
            }
        }
        gone
    }

    /// The list, while a stream still follows it.
    fn live(&self) -> Option<Vec<Attached>> {
        if self.stale {
            None
        } else {
            Some(self.shown.clone().unwrap_or_default())
        }
    }
}

mod cockpit;
mod job;
mod overview;
mod room;

type Answer<T> = Result<T, ErrorBody>;

impl Lab {
    pub fn open(path: &Path, ledger: Arc<Ledger>) -> Result<Lab, String> {
        let store = Store::open(path)?;
        let read_only = store::Reader::open(path)
            .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
        // The ledger's thread, on its own connection: it appends what the lab's transactions
        // queued, when told to and at least every few seconds, so a backlog an earlier daemon
        // left goes out too.
        let reader = Connection::open(path)
            .and_then(|c| c.busy_timeout(Duration::from_secs(15)).map(|()| c))
            .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
        let needs = Arc::new(Needs::new(Arc::clone(&ledger)));
        let (wake, woken) = mpsc::channel::<()>();
        let spawned = std::thread::Builder::new()
            .name("lab-ledger".to_owned())
            .spawn(move || {
                loop {
                    if let Err(e) = events::drain(&reader, &ledger) {
                        eprintln!("gantry: lab: cannot read the events to log: {e}");
                    }
                    if let Err(mpsc::RecvTimeoutError::Disconnected) =
                        woken.recv_timeout(Duration::from_secs(5))
                    {
                        return;
                    }
                }
            });
        if let Err(e) = spawned {
            return Err(format!("cannot start the lab's ledger writer: {e}"));
        }
        Ok(Lab {
            path: path.to_owned(),
            store: Mutex::new(store),
            reader: Mutex::new(read_only),
            changed: watch::Sender::new(0),
            looks: watch::Sender::default(),
            idled: Notify::new(),
            attached: watch::Sender::new(DeviceList::default()),
            tracking: Once::new(),
            phones: OnceLock::new(),
            marks: Mutex::new(HashMap::new()),
            abis: Mutex::new(HashMap::new()),
            boots: Arc::default(),
            cleanups: Arc::default(),
            untold: Mutex::new(Vec::new()),
            list_gate: Mutex::new(()),
            watched: Mutex::new(HashSet::new()),
            proxies: Mutex::new(proxy::Proxies::default()),
            proxy_start: tokio::sync::Mutex::new(()),
            stopping: Mutex::new(keeper::Stopping::default()),
            stacks: Mutex::new(BTreeMap::new()),
            sweep: OnceLock::new(),
            sweeps: Mutex::new(Sweeps::default()),
            hidden: Mutex::new(phones::Hidden::default()),
            callers: Mutex::new(HashSet::new()),
            wake,
            ci: OnceLock::new(),
            needs,
            stack_peaks: Mutex::new(BTreeMap::new()),
            stacks_mb: Mutex::new(None),
            unstopped: Mutex::new(HashSet::new()),
            docker: Mutex::new(None),
        })
    }

    /// Why the stack of a lease's slot may not start now, none when it may (#226): room, the
    /// slot's own stack left out of it, less its project's learned need must stay at or above
    /// the host floor, and room must not be below zero: `devlab stack up` starts a stack no grant
    /// admitted.
    fn stack_room(&self, p: &StackRoomParams) -> Answer<Option<String>> {
        let cfg = context::machine_config().unwrap_or_default();
        let peaks = self.needs.peaks();
        let mut seen = lock(&self.stacks).clone();
        // Its own stack is the claim, not a part of room.
        seen.insert((p.project.clone(), p.slot), true);
        let jobs_held = self.jobs_held();
        // After the look at the stacks, as in [`gather`].
        let memory = self.memory(&cfg.ci_slice);
        let room =
            self.write(|c, now| room::granted(c, memory, &cfg, &seen, &jobs_held, &peaks, now))?;
        let need = peaks.stack_need_mb(&p.project, cfg.stack_ram_mb);
        let fits = room.free_mb >= 0 && admits(room.free_mb, need, cfg.host_floor_mb);
        if fits {
            // From here on room sets it aside, until it is seen up.
            self.write(|c, _| set_stackless_on(c, &p.project, p.slot, false))?;
        }
        Ok((!fits).then(|| {
            format!(
                "too little memory to start a stack ({} MB free, need {}){}",
                room.free_mb,
                need.saturating_add(cfg.host_floor_mb),
                after_ci(room.ci_headroom_mb)
            )
        }))
    }

    /// The learned needs the lab grants on.
    pub fn needs(&self) -> Arc<Needs> {
        Arc::clone(&self.needs)
    }

    /// Has the lab count CI's part of the host's memory as `booked` says (#176): the watched
    /// CI's jobs queued or running, so idle CI holds nothing against stacks. Until
    /// then, and while `booked` can't say, the CI slice keeps its whole headroom.
    pub fn book_ci_from(&self, booked: CiBooked) {
        let _ = self.ci.set(booked);
    }

    /// What the watched CI says now: what it books (none while it isn't known), and whether
    /// self-hosted runners are watched; neither before the watcher is set.
    fn watched(&self) -> CiWatch {
        self.ci.get().map_or_else(CiWatch::default, |watch| watch())
    }

    /// The CI booking a grant counts now ([`CiWatch::booking`]): the watched CI's, or 0 when
    /// the machine config names no CI slice and no self-hosted runner is watched.
    fn ci_booked_mb(&self) -> Option<i64> {
        self.watched().booking(&context::ci_slice())
    }

    /// The host's memory for a grant: `MemAvailable`, less CI's part as the watched CI books it
    /// under the slice `ci_slice` ([`Memory::with_ci`]).
    pub(crate) fn memory(&self, ci_slice: &str) -> Memory {
        host::memory(ci_slice).with_ci(ci_slice, self.watched().booking(ci_slice))
    }

    /// Settles the emulators an earlier daemon left booting: their booter died with it, so
    /// they are stopped and forgotten ([`Lab::discard_unattended`]), never marked ready. And takes
    /// up the jobs it left running. Runs beside the daemon.
    pub fn recover(self: &Arc<Self>) {
        self.recover_jobs();
        self.discard_unattended();
    }

    /// The device list, once adb has shown one; empty when adb shows none in [`FIRST_LIST`].
    async fn attached(self: &Arc<Self>) -> Vec<Attached> {
        self.track();
        let mut seen = self.attached.subscribe();
        let _ = tokio::time::timeout(FIRST_LIST, seen.wait_for(|d| d.shown.is_some())).await;
        self.attached.borrow().shown.clone().unwrap_or_default()
    }

    /// adb's list ([`Lab::attached`]), once each of `serials` that it stopped showing as `device`
    /// less than [`drop_grace`] ago is back or has had that long, or at `by`: a loose cable drops
    /// a phone for a few seconds, and its lease is not lost for that.
    async fn attached_again(
        self: &Arc<Self>,
        serials: &[String],
        by: Option<Instant>,
    ) -> Vec<Attached> {
        let mut seen = self.attached.subscribe();
        let mut shown = self.attached().await;
        loop {
            let until = {
                let list = seen.borrow_and_update();
                if let Some(now) = &list.shown {
                    shown.clone_from(now);
                }
                // One gone for longer, or since before this daemon looked, is lost already.
                let ends: Option<Vec<Instant>> = serials
                    .iter()
                    .filter(|s| state_of(&shown, s) != Some("device"))
                    .map(|s| list.gone.get(s).map(|at| *at + drop_grace()))
                    .collect();
                ends.and_then(|ends| ends.into_iter().min())
                    .map(|end| by.map_or(end, |by| end.min(by)))
            };
            match until {
                Some(until) if Instant::now() < until => {
                    let _ = tokio::time::timeout_at(until, seen.changed()).await;
                }
                _ => return shown,
            }
        }
    }

    /// The serials of the devices the lease `find` finds holds.
    async fn devices_of<F>(self: &Arc<Self>, find: F) -> Vec<String>
    where
        F: FnOnce(&Connection) -> rusqlite::Result<Option<Lease>> + Send + 'static,
    {
        let lab = Arc::clone(self);
        let lease = blocking(move || lab.read(find)).await.ok().flatten();
        lease.map_or_else(Vec::new, |l| {
            l.devices.into_iter().map(|d| d.serial).collect()
        })
    }

    /// Lets go of each device the machine config reserves now (#212), though adb shows no new
    /// list: it leaves the list adb showed last, and the watcher is told the list without it,
    /// and any lease that held it from before it was reserved lets it go.
    pub(super) fn let_go_of_reserved(&self) {
        let reserved = context::reserved_devices();
        if reserved.is_empty() {
            return;
        }
        let without = {
            let last = self.attached.borrow();
            last.shown
                .as_ref()
                .filter(|shown| shown.iter().any(|a| reserved.contains(&a.serial)))
                .map(|shown| {
                    let kept: Vec<Attached> = shown
                        .iter()
                        .filter(|a| !reserved.contains(&a.serial))
                        .cloned()
                        .collect();
                    (kept, last.since.clone())
                })
        };
        if let Some((kept, since)) = without {
            self.saw_phones(&kept, &since);
            self.attached.send_if_modified(|d| {
                let Some(shown) = d.shown.as_mut() else {
                    return false;
                };
                let before = shown.len();
                shown.retain(|a| !reserved.contains(&a.serial));
                shown.len() != before
            });
        }
        self.let_go_of_leased(&reserved);
    }

    /// Takes each of `reserved` from the lease that holds it, if any: one granted before it was
    /// reserved. No status lists it and no cap counts it then.
    fn let_go_of_leased(&self, reserved: &[String]) {
        let held = self.read(store::taken).unwrap_or_default();
        if !held.iter().any(|s| reserved.contains(s)) {
            return;
        }
        let _ = self.write(|c, _| {
            for serial in reserved {
                store::delete_lease_device(c, serial)?;
            }
            Ok(())
        });
        self.notify_waiters();
    }

    /// Starts following `adb track-devices`, once: each list it shows is told to waiters.
    fn track(self: &Arc<Self>) {
        self.tracking.call_once(|| {
            let lab = Arc::clone(self);
            let spawned = std::thread::Builder::new()
                .name("adb-track".to_owned())
                .spawn(move || {
                    let tracker = AdbTrack::from_env();
                    android::track_forever(
                        &tracker,
                        tracker.pace,
                        &|list| {
                            // A reserved device is no part of the lab: gone from the list
                            // before anyone reads it, it is never shown, granted, prepped,
                            // probed or counted (#212).
                            let reserved = context::reserved_devices();
                            let list: Vec<Attached> = list
                                .into_iter()
                                .filter(|a| !reserved.contains(&a.serial))
                                .collect();
                            lab.let_go_of_leased(&reserved);
                            let (since, gone, lists, ends) = {
                                let last = lab.attached.borrow();
                                // After a gap in the stream, each device may have been
                                // plugged in again: all are new.
                                let before = match &last.shown {
                                    Some(shown) if !last.stale => shown.as_slice(),
                                    _ => &[],
                                };
                                let lists = last.lists + 1;
                                (
                                    shown_since(before, &last.since, &list, lists),
                                    last.gone_by(&list),
                                    lists,
                                    last.ends,
                                )
                            };
                            lab.saw_phones(&list, &since);
                            lab.attached.send_replace(DeviceList {
                                shown: Some(list),
                                stale: false,
                                since,
                                gone,
                                lists,
                                ends,
                            });
                            lab.notify_waiters();
                        },
                        &|| {
                            // Marked under the list gate, not the store's lock: a grant deciding
                            // from the list sees it at its last check and gives nothing from it,
                            // and one past that check has committed by the time the gate is ours.
                            // Once the store's lock is ours too, none that read it still decides.
                            {
                                let _gate = lock(&lab.list_gate);
                                lab.attached.send_modify(|d| {
                                    d.stale = true;
                                    d.ends += 1;
                                });
                            }
                            drop(lock(&lab.store));
                            lab.phone_stream_ended();
                            lab.notify_waiters();
                        },
                        &|| {
                            lab.attached.send_if_modified(|d| {
                                let unknown = d.shown.is_none();
                                if unknown {
                                    d.shown = Some(Vec::new());
                                }
                                unknown
                            });
                        },
                        &|line| eprintln!("gantry: lab: {line}"),
                    )
                });
            if spawned.is_err() {
                self.attached.send_modify(|d| d.shown = Some(Vec::new()));
            }
        });
    }

    /// One write transaction; dead owners' leases, dead stoppers' holds and waiters that can't
    /// come back are dropped first, telling waiters, and runs whose devlab went while no daemon
    /// followed them are recorded as `daemon-stopped`. The reverses the dropped leases' devices
    /// were given are taken back beside it, after the transaction.
    fn write<T>(&self, work: impl FnOnce(&Connection, i64) -> rusqlite::Result<T>) -> Answer<T> {
        self.write_inner(false, work).map(|(out, _)| out)
    }

    /// One read transaction, on a connection of its own: it waits for no write and drops
    /// nothing, so what only looks at the lab (the cockpit, the sweeps) changes none of it.
    fn read<T>(&self, work: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Answer<T> {
        lock(&self.reader).read(work).map_err(|e| ErrorBody {
            code: Exit::Precondition.code(),
            message: format!("lab store {}: {e}; retry", self.path.display()),
        })
    }

    /// [`Lab::write`], and a line for each lease this very write dropped because its owner
    /// exited, and for each reservation dropped since the last such call: what `devlab gc`
    /// reports. A lease the keeper dropped earlier is not told again. A reservation is freed by
    /// whichever write finds its lead gone or its time up, most often one the daemon makes on its
    /// own: the next `gc` tells it, once (#63).
    fn write_telling<T>(
        &self,
        work: impl FnOnce(&Connection, i64) -> rusqlite::Result<T>,
    ) -> Answer<(T, Vec<String>)> {
        self.write_inner(true, work)
    }

    fn write_inner<T>(
        &self,
        tell: bool,
        work: impl FnOnce(&Connection, i64) -> rusqlite::Result<T>,
    ) -> Answer<(T, Vec<String>)> {
        let mut store = lock(&self.store);
        let now = now();
        // Each process is looked up once: one owner may hold several leases.
        let looked = RefCell::new(HashMap::new());
        let alive = |pid: i64, start: &str| {
            *looked
                .borrow_mut()
                .entry((pid, start.to_owned()))
                .or_insert_with(|| host::alive(pid, start))
        };
        let (freed, unreserved, unstopped, ended, out, queued) = store
            .write(|c| {
                let (freed, unreserved) = store::gc(c, now, &alive)?;
                let unstopped = store::clear_dead_stoppers(c, &alive)?;
                let attached = self.callers().clone();
                let pruned = store::prune_waiters(
                    c,
                    now_ms(),
                    AWAY_GRACE_MS,
                    &|id| attached.contains(&id),
                    &alive,
                )?;
                let orphans = store::take_orphan_runs(c, &|id| attached.contains(&id), &alive)?;
                let mut ended = Vec::new();
                for run in &orphans {
                    ended.extend(store::end_run_lease(c, run.id, now)?);
                    let phase = if run.started_ms.is_some() {
                        Phase::Running
                    } else {
                        Phase::Queued
                    };
                    let fields = run_fields(run, End::DaemonStopped.outcome(), phase.word());
                    events::queue(c, "lab-run", &fields)?;
                }
                let out = work(c, now)?;
                let queued = events::queued(c)?;
                Ok((freed, unreserved, unstopped + pruned, ended, out, queued))
            })
            .map_err(|e| ErrorBody {
                code: Exit::Precondition.code(),
                message: format!("lab store {}: {e}; retry", self.path.display()),
            })?;
        let notify = !freed.is_empty() || !unreserved.is_empty();
        // Under the store's lock, so no gc misses a reservation another write just dropped.
        let unreserved = {
            let mut untold = lock(&self.untold);
            untold.extend(unreserved.iter().cloned());
            if tell {
                std::mem::take(&mut *untold)
            } else {
                Vec::new()
            }
        };
        let cleanup = self.cleanups.begin(freed.iter().chain(&ended));
        drop(store);
        if queued {
            let _ = self.wake.send(());
        }
        let lines: Vec<String> = freed
            .iter()
            .map(|l| format!("lease {} ({}, owner exited)", l.id, l.owner_label))
            .chain(unreserved)
            .collect();
        if notify || unstopped > 0 || !ended.is_empty() {
            self.notify();
        }
        let freed: Vec<Lease> = freed.into_iter().chain(ended).collect();
        if !freed.is_empty() {
            keeper::take_back_reverses_on_thread(
                self.attached.borrow().shown.clone(),
                freed,
                keeper::Power::Restore,
                cleanup,
            );
        }
        Ok((out, lines))
    }

    /// Queues one lab event for the ledger's thread, outside any other change.
    fn log(&self, kind: &str, fields: Fields) {
        if let Err(e) = self.write(|c, _| events::queue(c, kind, &fields)) {
            eprintln!("gantry: lab: cannot queue a {kind} event: {}", e.message);
        }
    }

    /// Ends request `waiter`, which gave up waiting for `why` (none: what it waited for last),
    /// and tells the ledger so.
    fn give_up(&self, waiter: i64, p: &AcquireParams, why: Option<&str>) {
        let gone = self.write(|c, now| {
            let fields = events::wait_event(c, waiter, &asked(p), false, why, now)?;
            events::queue(c, "lab-wait", &fields)?;
            store::delete_waiter(c, waiter)
        });
        if let Ok(true) = gone {
            self.notify_waiters();
        }
    }

    fn callers(&self) -> std::sync::MutexGuard<'_, HashSet<i64>> {
        lock(&self.callers)
    }

    /// Request `waiter` looked at the lab as of `change` and waits for `why`.
    fn looked(&self, waiter: i64, change: u64, why: &str) {
        let elsewhere = waits_for_slot_or_device(why);
        self.looks.send_modify(|looks| {
            looks.insert(waiter, LastLook { change, elsewhere });
        });
    }

    /// Takes the claim on memory off each entry of `queue` whose last look says it waits for a
    /// slot or a device first; `fresh`: only off one that has seen every change so far.
    fn set_aside(&self, queue: &mut [QueueEntry], fresh: bool) {
        let change = *self.changed.borrow();
        let looks = self.looks.borrow();
        for entry in queue {
            if entry.memory == MemoryClaim::Part
                && looks
                    .get(&entry.id)
                    .is_some_and(|look| look.elsewhere && (!fresh || look.change == change))
            {
                entry.memory = MemoryClaim::None;
            }
        }
    }

    /// Something in the lab changed that a slot or a lease may have felt: waiters look again
    /// and the stack sweep looks at the stacks again.
    fn notify(&self) {
        self.notify_waiters();
        lock(&self.sweeps).ask();
        if let Some(sweep) = self.sweep.get() {
            let _ = sweep.send(());
        }
    }

    /// Whether the stack sweep has a change to the lab still to look at: what the cockpit says of
    /// the stacks may be about to change, and docker is about to be asked.
    pub fn stacks_checking(&self) -> bool {
        lock(&self.sweeps).checking()
    }

    /// Something changed that no slot did (a list from adb, a probe, a stream that ended, a
    /// request queued or gone, an emulator): waiters look again, and no stack
    /// sweep runs, since no stack is one phone's or one queued request's (#67 story 47: the
    /// cockpit's stack numbers don't move, nor docker get asked, on their account).
    fn notify_waiters(&self) {
        self.changed.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// Gives lease `lease` back whole, its devices as they are now, and ends request `waiter`:
    /// a request that failed for good. The reverses its devices were given are taken back, and
    /// `from`, the reservation the lease was made from, is put back.
    fn give_back(&self, waiter: i64, lease: i64, from: Option<&Reservation>) -> Answer<()> {
        let dropped = self.write(|c, now| {
            let held = store::lease(c, lease)?;
            if let Some(held) = &held {
                store::drop_lease(c, held, now, LeaseEnd::SettleFailed)?;
                if let Some(from) = from {
                    reservations::restore(c, from, now)?;
                }
            }
            store::delete_waiter(c, waiter)?;
            Ok(held.map(|held| (self.cleanups.begin([&held]), held)))
        })?;
        if let Some((cleanup, held)) = dropped {
            self.notify();
            keeper::take_back_reverses_on_thread(
                self.attached.borrow().shown.clone(),
                vec![held],
                keeper::Power::Restore,
                cleanup,
            );
        }
        Ok(())
    }

    /// Ends a granted request once its caller said it has the answer, or can't. `to_drop` is a
    /// lease to give back with it: a fresh one its caller never learned of.
    fn settle(&self, waiter: i64, to_drop: Option<&Lease>) -> Answer<()> {
        self.write(|c, now| {
            if let Some(lease) = to_drop {
                store::drop_lease(c, lease, now, LeaseEnd::SettleFailed)?;
            }
            store::delete_waiter(c, waiter)
        })?;
        if to_drop.is_some() {
            self.notify();
        }
        Ok(())
    }

    fn remove_waiter(&self, id: i64) {
        if let Ok(true) = self.write(|c, _| store::delete_waiter(c, id)) {
            self.notify_waiters();
        }
    }
}

/// Answers once lease `p.lease` is held no more: released, its owner exited (each look frees
/// a dead owner's leases first), or expired. Fails with exit 4 for an id never granted, and
/// with exit 124 when it is still held at `deadline`, `limit` after the wait began.
pub async fn wait_lease(
    lab: &Arc<Lab>,
    p: &WaitLeaseParams,
    deadline: Instant,
    limit: Duration,
) -> Result<WaitLeaseResult, Failure> {
    let id = p.lease;
    loop {
        // Subscribed before the look, so a release during it is not missed.
        let mut changed = lab.changed.subscribe();
        let looked = {
            let lab = Arc::clone(lab);
            blocking(move || {
                lab.write(|c, _| Ok((store::lease(c, id)?.is_some(), store::last_lease_id(c)?)))
            })
            .await
        };
        match looked.map_err(|body| {
            Failure::new(
                Exit::from_code(body.code).unwrap_or(Exit::Precondition),
                body.message,
            )
        })? {
            (false, last) if id > last => {
                return Err(Failure::new(
                    Exit::NoLease,
                    format!("no lease {id} was ever granted; see devlab status"),
                ));
            }
            (false, _) => {
                return Ok(WaitLeaseResult {
                    lease: id,
                    held: false,
                });
            }
            (true, _) => {}
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(Failure::new(
                Exit::Timeout,
                format!(
                    "lease {id} still held after {}; wait again",
                    gantry_core::duration::show(limit)
                ),
            ));
        }
        // A change, or a look again in a while: an owner can exit unnoticed between changes.
        let next = (now + recheck()).min(deadline);
        tokio::select! {
            _ = changed.changed() => {}
            () = tokio::time::sleep_until(next) => {}
        }
    }
}

/// Answers a lab method that doesn't wait; none for a method that isn't the lab's.
pub async fn respond(lab: &Arc<Lab>, method: &str, params: Value) -> Option<Outcome> {
    if method == ADB_PORT {
        let answer = match parse::<AdbPortParams>(params) {
            Ok(p) => reply(lab.adb_proxy(p.lease).await),
            Err(body) => Err(body),
        };
        return Some(match answer {
            Ok(value) => Outcome::Result(value),
            Err(body) => Outcome::Error(body),
        });
    }
    let work: fn(&Arc<Lab>, Value, &[Attached]) -> Answer<Value> = match method {
        LEASE => |lab, p, seen| reply(lab_lease(lab, parse(p)?, seen)),
        EXEC => |lab, p, seen| reply(lab_exec(lab, parse(p)?, seen)),
        EXEC_END => |lab, p, _| reply(exec_end(lab, &parse::<ExecEnd>(p)?.client)),
        ADB => |lab, p, _| reply(adb_call(lab, &parse(p)?)),
        RELEASE => |lab, p, _| reply(release(lab, parse(p)?)),
        STOPPING => |lab, p, _| reply(stopping(lab, parse(p)?)),
        GC => |lab, _, _| reply(lab.write_telling(|_, _| Ok(())).map(|((), freed)| freed)),
        STATUS => |lab, _, seen| reply(status(lab, seen)),
        SLOT => |lab, p, _| reply(slot(lab, parse(p)?)),
        UNRESERVE => |lab, p, _| reply(reserve::unreserve(lab, parse(p)?)),
        UNRESERVE_IDS => |lab, p, _| reply(reserve::unreserve_ids(lab, parse(p)?)),
        CHECK => |lab, p, _| reply(check(lab, parse::<CheckParams>(p)?.serials)),
        CI_BOOKED => |lab, _, _| reply(Ok(lab.ci_booked_mb())),
        STACK_ROOM => |lab, p, _| reply(lab.stack_room(&parse(p)?)),
        JOB_END => |lab, p, _| reply(job::end(lab, &parse(p)?)),
        _ => return None,
    };
    // A device reserved since adb's last list is let go before anything looks (#212).
    {
        let lab = Arc::clone(lab);
        let _ = tokio::task::spawn_blocking(move || lab.let_go_of_reserved()).await;
    }
    // A lease's devices and the status table are told as adb lists them now, a lease whose phone
    // just dropped off adb once it had time to come back; a check waits for adb's first list,
    // which reaches the phone watcher before it.
    let seen = match method {
        LEASE | EXEC => {
            let find = if method == LEASE {
                serde_json::from_value(params.clone()).ok()
            } else {
                let exec = serde_json::from_value::<ExecParams>(params.clone());
                exec.ok().map(|p| p.find)
            };
            let held = match find {
                Some(find) => lab.devices_of(move |c| found(c, &find)).await,
                None => Vec::new(),
            };
            lab.attached_again(&held, None).await
        }
        STATUS | CHECK => lab.attached().await,
        _ => Vec::new(),
    };
    let lab = Arc::clone(lab);
    let answer = tokio::task::spawn_blocking(move || work(&lab, params, &seen))
        .await
        .unwrap_or_else(|e| Err(failed(&e)));
    Some(match answer {
        Ok(value) => Outcome::Result(value),
        Err(body) => Outcome::Error(body),
    })
}

/// `devlab check`: each phone's readiness, and whether each adb can use has a secure lock. Only a
/// check asks for the lock: it changes no grant, so no probe of the watcher's pays for it.
fn check(lab: &Lab, serials: Vec<String>) -> Answer<Vec<PhoneCheck>> {
    let mut phones = lab.check_phones(serials)?;
    let locks = at_once(&phones, |phone| {
        let reachable = !matches!(
            phone.readiness,
            None | Some(Readiness::Offline | Readiness::Unauthorized | Readiness::UsbDebuggingOff)
        );
        let probe = || AdbCli.shell(&phone.serial, SECURE_LOCK_PROBE);
        reachable.then(|| secure_lock(probe().as_deref())).flatten()
    });
    for (phone, lock) in phones.iter_mut().zip(locks) {
        phone.secure_lock = lock;
    }
    Ok(phones)
}

fn parse<T: DeserializeOwned>(params: Value) -> Answer<T> {
    serde_json::from_value(params).map_err(|e| ErrorBody {
        code: Exit::Usage.code(),
        message: format!(
            "bad lab params: {e}; the daemon may be older than this gantry: restart it"
        ),
    })
}

fn reply<T: Serialize>(answer: Answer<T>) -> Answer<Value> {
    answer.map(|value| serde_json::to_value(value).unwrap_or(Value::Null))
}

fn failed(e: &dyn std::fmt::Display) -> ErrorBody {
    ErrorBody {
        code: Exit::Precondition.code(),
        message: format!("the lab failed in the daemon: {e}; retry"),
    }
}

/// The lease a call finds: the one it names, else the lease of its own it runs in, else its
/// worktree and owner's.
fn found(c: &Connection, f: &FindParams) -> rusqlite::Result<Option<Lease>> {
    let lease = match f.lease {
        Some(id) => Some(id),
        None => store::own_lease_above(c, &f.within)?,
    };
    store::find_lease(c, &f.worktree, &f.owner, lease)
}

fn lab_lease(lab: &Lab, p: FindParams, seen: &[Attached]) -> Answer<Option<Lease>> {
    let lease = lab.write(|c, now| {
        let lease = found(c, &p)?;
        if let Some(lease) = &lease {
            store::touch(c, lease.id, now)?;
        }
        Ok(lease)
    })?;
    Ok(lease.map(|lease| with_states(lease, seen)))
}

/// The caller's lease for `devlab exec`, touched; a usable one counts the exec as running on it.
fn lab_exec(lab: &Lab, p: ExecParams, seen: &[Attached]) -> Answer<Option<Lease>> {
    lab.write(|c, now| {
        let Some(lease) = found(c, &p.find)? else {
            return Ok(None);
        };
        store::touch(c, lease.id, now)?;
        let lease = with_states(lease, seen);
        if lease.lost().is_none() {
            activity::begin_exec(
                c,
                &activity::Exec {
                    client: p.client.clone(),
                    lease: lease.id,
                    command: p.command.clone(),
                },
            )?;
        }
        Ok(Some(lease))
    })
}

/// An adb call of lease `p.lease` for device `p.serial` (#180): why it may not use the device,
/// when a waiter took it from the lease; else none, and the lease uses it until the calling
/// process exits. A lease that is gone, or a device it never held, is not the lab's to refuse.
fn adb_call(lab: &Arc<Lab>, p: &AdbParams) -> Answer<Option<String>> {
    let client = Process {
        pid: p.pid,
        start: p.start.clone(),
    };
    let mut began = false;
    let answer = lab.write(|c, now| {
        let Some(lease) = store::lease(c, p.lease)? else {
            return Ok(None);
        };
        if let Some(why) = reclaimed_why(&lease, &p.serial) {
            return Ok(Some(why));
        }
        if lease.devices.iter().any(|d| d.serial == p.serial) {
            activity::begin_adb_session(c, &client, lease.id, &p.serial, now)?;
            began = true;
        }
        Ok(None)
    })?;
    if began {
        lab.watch_adb(client);
    }
    Ok(answer)
}

/// Why `lease` may no longer use device `serial`, when a waiter took it from the lease: what
/// devlab's `adb` and the lease's adb proxy refuse a call for it with.
fn reclaimed_why(lease: &Lease, serial: &str) -> Option<String> {
    let gone = lease.reclaimed.iter().find(|d| d.serial == serial)?;
    Lease {
        reclaimed: vec![gone.clone()],
        devices: Vec::new(),
        ..lease.clone()
    }
    .lost()
}

/// The exec of `client` ended: its lease is touched, and runs it no longer. The keeper looks
/// again, for a waiter may now take the lease's devices once they idle.
fn exec_end(lab: &Lab, client: &Process) -> Answer<()> {
    let ended = lab.write(|c, now| {
        let lease = activity::end_exec(c, client)?;
        if let Some(lease) = lease {
            store::touch(c, lease, now)?;
        }
        Ok(lease)
    })?;
    if ended.is_some() {
        lab.notify();
    }
    Ok(())
}

/// The lease with what adb says of each of its devices.
fn with_states(mut lease: Lease, seen: &[Attached]) -> Lease {
    for d in &mut lease.devices {
        d.state = state_of(seen, &d.serial).map(str::to_owned);
    }
    lease
}

fn state_of<'a>(seen: &'a [Attached], serial: &str) -> Option<&'a str> {
    seen.iter()
        .find(|a| a.serial == serial)
        .map(|a| a.state.as_str())
}

fn release(lab: &Lab, p: ReleaseParams) -> Answer<Released> {
    let released = lab.write(|c, now| {
        let f = &p.find;
        let mine = |l: &Lease| owned_by(l, &f.owner);
        let dropped = if p.all {
            store::leases(c)?
                .into_iter()
                .filter(|l| mine(l) && (p.everywhere || l.worktree == f.worktree))
                .collect()
        } else {
            match own_lease(c, f)? {
                Ok(found) => found.into_iter().collect(),
                Err(refused) => return Ok(Err(refused)),
            }
        };
        for lease in &dropped {
            store::drop_lease(c, lease, now, LeaseEnd::Release)?;
        }
        let unstopped = match &p.stopper {
            Some(stopper) => store::clear_stopping(c, stopper)?,
            None => 0,
        };
        let still_held = store::leases(c)?.into_iter().filter(mine).collect();
        let cleanup = lab.cleanups.begin(&dropped);
        Ok(Ok((
            Released {
                dropped,
                still_held,
            },
            unstopped,
            cleanup,
        )))
    })?;
    let (released, unstopped, cleanup) = released?;
    if !released.dropped.is_empty() || unstopped > 0 {
        lab.notify();
    }
    // Read before adb runs: the list's lock, held meanwhile, would stop the device tracker, and
    // with it every grant.
    let shown = lab.attached.borrow().shown.clone();
    keeper::take_back_reverses(shown.as_deref(), &released.dropped, keeper::Power::Restore);
    drop(cleanup);
    Ok(released)
}

fn owned_by(lease: &Lease, owner: &Owner) -> bool {
    lease.owner_pid == owner.pid && lease.owner_start == owner.start
}

/// The caller's lease, as [`found`] finds it; a lease named by id that another owner holds
/// is refused instead.
fn own_lease(c: &Connection, f: &FindParams) -> rusqlite::Result<Result<Option<Lease>, ErrorBody>> {
    let lease = found(c, f)?;
    Ok(match lease {
        Some(lease) if f.lease.is_some() && !owned_by(&lease, &f.owner) => Err(not_yours(&lease)),
        found => Ok(found),
    })
}

/// The refusal of a lease named by id that another owner holds.
fn not_yours(lease: &Lease) -> ErrorBody {
    ErrorBody {
        code: Exit::NoLease.code(),
        message: format!(
            "lease {} belongs to {} ({}), not to you: it stays held; ask its owner to release it",
            lease.id, lease.owner_label, lease.worktree
        ),
    }
}

/// The caller's lease, its slot marked as stopping for `p.stopper`, and the stack it was granted.
fn stopping(lab: &Lab, p: StopParams) -> Answer<Option<Stopping>> {
    lab.write(|c, _| {
        let f = &p.find;
        let lease = match own_lease(c, f)? {
            Ok(lease) => lease,
            Err(refused) => return Ok(Err(refused)),
        };
        let Some(lease) = lease else {
            return Ok(Ok(None));
        };
        if let (Some(project), Some(slot)) = (&lease.project, lease.slot) {
            store::mark_stopping(c, project, slot, &p.stopper)?;
        }
        let stack = store::lease_stack(c, lease.id)?;
        Ok(Ok(Some(Stopping { lease, stack })))
    })?
}

fn status(lab: &Lab, seen: &[Attached]) -> Answer<Board> {
    // Each phone's readiness (#55), probed now; the last probe's, in a daemon that runs no
    // phone watcher.
    let checked: Option<Vec<(String, String)>> = lab.probe_phones().ok().map(|phones| {
        phones
            .into_iter()
            .filter_map(|p| Some((p.serial, p.readiness?.word().to_owned())))
            .collect()
    });
    let cfg = context::machine_config().unwrap_or_default();
    let (jobs_held, peaks) = (lab.jobs_held(), lab.needs.peaks());
    let stacks = lock(&lab.stacks).clone();
    let memory = lab.memory(&cfg.ci_slice);
    lab.write(|c, now| {
        let ready = match &checked {
            Some(ready) => ready.clone(),
            None => readiness::all(c)?
                .into_iter()
                .map(|r| (r.serial, r.known.readiness.word().to_owned()))
                .collect(),
        };
        let leases = store::leases(c)?;
        let held: Vec<HeldBy> = leases
            .iter()
            .flat_map(|l| {
                l.devices.iter().map(|d| HeldBy {
                    serial: d.serial.clone(),
                    kind: d.kind.clone(),
                    model: d.model.clone(),
                    holder: l.as_holder(),
                })
            })
            .collect();
        let emulators: Vec<EmulatorView> = store::emulators(c)?
            .into_iter()
            .map(|e| EmulatorView {
                booting: State::from_word(&e.state) == State::Booting,
                serial: e.serial,
                idle_since: e.idle_since,
            })
            .collect();
        let hidden = lab.hidden_phones(seen);
        let usb_off = Readiness::UsbDebuggingOff.word();
        let mut devices: Vec<DeviceLine> = device_rows(seen, &held, &emulators, now)
            .into_iter()
            .map(|r| DeviceLine {
                // A leased phone that left adb's list but is on the USB bus is one with its
                // USB debugging off: its row says so and keeps its holder (#73).
                readiness: if hidden.iter().any(|h| h.serial == r.serial) {
                    Some(usb_off.to_owned())
                } else {
                    (r.kind == "phone")
                        .then(|| ready.iter().find(|(s, _)| *s == r.serial))
                        .flatten()
                        .map(|(_, word)| word.clone())
                },
                serial: r.serial,
                kind: r.kind,
                model: r.model,
                state: r.state,
                holder: r.holder,
            })
            .collect();
        // Then each other phone adb doesn't list but the USB bus shows.
        for h in hidden {
            if !devices.iter().any(|d| d.serial == h.serial) {
                devices.push(DeviceLine {
                    serial: h.serial,
                    kind: "phone".to_owned(),
                    model: h.vendor.to_owned(),
                    state: usb_off.to_owned(),
                    holder: "-".to_owned(),
                    readiness: Some(usb_off.to_owned()),
                });
            }
        }
        let running = activity::running(c, &host::alive)?
            .into_iter()
            .map(|(lease, command)| LeaseRunning { lease, command })
            .collect();
        Ok(Board {
            now,
            leases,
            slots: store::slots(c)?,
            waiters: store::waiters(c)?,
            reservations: reservations::all(c)?,
            devices,
            running,
            jobs: job::shown(c, &jobs_held)?,
            job_needs: job::needs(c, &peaks, cfg.job_ram_mb)?,
            room: Some(room::granted(
                c, memory, &cfg, &stacks, &jobs_held, &peaks, now,
            )?),
        })
    })
}

/// Marks the lease on `slot` of `project`, if there is one, as [`store::set_stackless`] does.
fn set_stackless_on(
    c: &Connection,
    project: &str,
    slot: u32,
    stackless: bool,
) -> rusqlite::Result<()> {
    let leases = store::leases(c)?;
    let on_slot = |l: &&Lease| l.project.as_deref() == Some(project) && l.slot == Some(slot);
    match leases.iter().find(on_slot) {
        Some(lease) => store::set_stackless(c, lease.id, stackless),
        None => Ok(()),
    }
}

fn slot(lab: &Lab, p: SlotParams) -> Answer<()> {
    let how = if p.claimed {
        store::Owned::Claimed
    } else {
        store::Owned::Started
    };
    lab.write(|c, _| {
        if p.stack_ours {
            store::own_stack(c, &p.project, p.slot, p.stack_id.as_deref(), how)
        } else {
            store::disown_stack(c, &p.project, p.slot)?;
            // Its stack is down: room sets none aside until the lease asks for one again (#391).
            set_stackless_on(c, &p.project, p.slot, true)
        }
    })
}

/// What a grant needs from outside the store, gathered before its transaction.
struct Facts {
    listening: BTreeSet<u32>,
    /// Whether each slot's stack runs, by slot.
    running: Vec<bool>,
    memory: Memory,
    /// The CI booking `memory` was counted with; none when it wasn't read or CI isn't known.
    ci_booked_mb: Option<i64>,
    /// The machine config the memory was read by: its host floor and stack size.
    cfg: MachineConfig,
    /// The measured peaks the learned needs come from.
    peaks: Arc<Peaks>,
    /// What each running job held just before the memory was read, in MB, by id.
    jobs_held: BTreeMap<i64, i64>,
    /// Whether each slot's stack ran when docker was last asked, by project and slot: just now for
    /// the request's project, at the stack sweep's last look for the others.
    seen: BTreeMap<(String, u32), bool>,
}

fn gather(
    lab: &Lab,
    p: &AcquireParams,
    waiter: i64,
    attached: Vec<Attached>,
    probes_by: Instant,
) -> Facts {
    if p.devices.is_some() {
        forget_dead_emulators(lab, &attached);
    }
    let cfg = context::machine_config().unwrap_or_default();
    let own = gather_stack(p.project.as_ref());
    // This look at the project's own stacks is newer than the sweep's.
    let mut seen = lock(&lab.stacks).clone();
    seen.extend(own.seen);
    // Late, so the probes are young when the grant reads them.
    refresh_phones(lab, p, waiter, probes_by);
    // After the look at the stacks: room books no memory for one seen running, so the memory must
    // be read with that stack already on it.
    let (jobs_held, memory, ci_booked_mb) = if p.devices.is_some() || starts_stack(p) {
        let jobs_held = lab.jobs_held();
        let booked = lab.watched().booking(&cfg.ci_slice);
        (
            jobs_held,
            host::memory(&cfg.ci_slice).with_ci(&cfg.ci_slice, booked),
            booked,
        )
    } else {
        (BTreeMap::new(), Memory::default(), None)
    };
    Facts {
        memory,
        ci_booked_mb,
        cfg,
        peaks: lab.needs.peaks(),
        jobs_held,
        seen,
        ..own
    }
}

/// Whether request `p` starts its project's stack: it then claims memory (#226).
fn starts_stack(p: &AcquireParams) -> bool {
    p.project
        .as_ref()
        .is_some_and(|project| project.stack_need_mb.is_some())
}

/// The facts about a project's stacks and the host's ports, for a request that asks for no device.
fn gather_stack(project: Option<&ProjectAsk>) -> Facts {
    let mut seen = BTreeMap::new();
    let running = match project.and_then(|p| Some((p, p.stack.as_ref()?))) {
        Some((project, stack)) => {
            let containers = stack::Containers::now();
            (0..project.max_slots)
                .map(|slot| {
                    let id = slot_project_id(&stack.project_id, slot);
                    let up = containers.as_ref().map(|c| c.runs(&id));
                    if let Some(up) = up {
                        seen.insert((project.name.clone(), slot), up);
                    }
                    up.unwrap_or(false)
                })
                .collect()
        }
        None => Vec::new(),
    };
    Facts {
        listening: host::listening_ports(),
        running,
        memory: Memory::default(),
        ci_booked_mb: None,
        cfg: MachineConfig::default(),
        peaks: Arc::default(),
        jobs_held: BTreeMap::new(),
        seen,
    }
}

/// For a request that takes a phone, has the phone watcher bring up to date the readiness of the
/// free phones it may take ([`Lookable`]), waiting for it until `by`: it looks again at one it has
/// not looked at lately. The grant reads the store's rows. A request for one phone has the one it
/// would take looked at alone first, for [`head_start`]: past that another ready phone will do soon,
/// so one that hangs holds up no other. Not in a transaction: the watcher writes the store.
fn refresh_phones(lab: &Lab, p: &AcquireParams, waiter: i64, by: Instant) {
    let lookable = || {
        let (Some(seen), since) = ({
            let list = lab.attached.borrow();
            (list.shown.clone(), list.since.clone())
        }) else {
            return Lookable::default();
        };
        lab.write(|c, _| {
            let sight = Sight {
                seen: &seen,
                since: &since,
                probes: &lab.probes(c)?,
                now: std::time::Instant::now(),
            };
            lookable(c, p, waiter, &sight)
        })
        .unwrap_or_default()
    };
    let before = lookable();
    if let Some((next, _)) = &before.next {
        let wanted = Freshen {
            serials: vec![next.clone()],
            any: true,
        };
        lab.refresh_phones(wanted, by.min(Instant::now() + head_start()).into_std());
        if lookable()
            .next
            .is_some_and(|(serial, ready)| ready && serial == *next)
        {
            return;
        }
    }
    if !before.free.is_empty() {
        let wanted = Freshen {
            serials: before.free,
            any: before.one,
        };
        lab.refresh_phones(wanted, by.into_std());
    }
}

/// The phones a grant to a request may need looked at.
#[derive(Default)]
struct Lookable {
    /// Every free phone adb shows that the request may take: one it names, when it names any, and
    /// none promised to a waiter before it, in the order of their turns. None when it takes no
    /// phone.
    free: Vec<String>,
    /// Those whose ready probe is too old to grant on.
    lapsed: Vec<String>,
    /// The request takes its owner's only phone. The others' readiness changes nothing for it once
    /// one is ready, since an owner may always have one.
    one: bool,
    /// For such a request: the phone whose turn it is, and whether that one's ready probe is fresh.
    /// One plugged in a moment ago has its turn too, though its first look has not ended.
    next: Option<(String, bool)>,
    /// Such a request has a phone whose ready probe is fresh.
    served: bool,
}

/// The phones a grant to waiter `waiter`'s request `p` may need looked at, as `sight` has them.
fn lookable(
    c: &Connection,
    p: &AcquireParams,
    waiter: i64,
    sight: &Sight<'_>,
) -> rusqlite::Result<Lookable> {
    let Some(ask) = &p.devices else {
        return Ok(Lookable::default());
    };
    if Mode::from_word(&ask.mode) == Mode::Emulator {
        return Ok(Lookable::default());
    }
    let lease = serving(c, p)?;
    let held = lease.iter().flat_map(|l| &l.devices);
    let have = held
        .filter(|d| state_of(sight.seen, &d.serial) == Some("device"))
        .count();
    let lacks = ask
        .want
        .saturating_sub(u32::try_from(have).unwrap_or(u32::MAX));
    if lacks == 0 {
        return Ok(Lookable::default());
    }
    let named = match &ask.phone {
        Some(pick) => {
            let probed = &sight.probes.rows;
            match named::fitting(c, pick, waiter, lease.as_ref(), Some(sight.seen), probed)? {
                Ok(named) => Some(named),
                // The grant refuses it, whatever its phones are.
                Err(_) => return Ok(Lookable::default()),
            }
        }
        None => None,
    };
    let taken = store::taken(c)?;
    let holdings = holdings(c)?;
    let queue = queue_entries(c)?;
    let promised = promised(&queue, waiter, &holdings);
    let readiness = |a: &Attached| grant_readiness(sight.probes, sight.since, a, sight.now);
    let mut turns: Vec<String> = sight
        .seen
        .iter()
        .filter(|a| a.kind == "phone" && !taken.contains(&a.serial))
        .filter(|a| !promised.contains(&a.serial))
        .map(|a| a.serial.clone())
        .collect();
    rotate_phones(&mut turns, &store::phone_grants(c)?);
    let may_serve: Vec<String> = turns
        .iter()
        .filter(|serial| {
            sight.seen.iter().any(|a| {
                a.serial == **serial && matches!(readiness(a), None | Some(Readiness::Ready))
            })
        })
        .cloned()
        .collect();
    let kept = kept(&owed(&queue, waiter, &holdings), &may_serve, named.as_ref());
    turns.retain(|serial| named.as_ref().is_none_or(|named| named.contains(serial)));
    turns.sort_by_key(|serial| kept.contains(serial));
    let free: Vec<&Attached> = turns
        .iter()
        .filter_map(|serial| sight.seen.iter().find(|a| a.serial == *serial))
        .collect();
    let serials = |of: &dyn Fn(Option<Readiness>) -> bool| -> Vec<String> {
        free.iter()
            .filter(|a| of(readiness(a)))
            .map(|a| a.serial.clone())
            .collect()
    };
    let lapsed = serials(&|r| r.is_none());
    let fresh = |a: &Attached| readiness(a) == Some(Readiness::Ready);
    let one = lacks == 1 && phones_held_by(&holdings)(&p.owner.key()) == 0;
    Ok(Lookable {
        one,
        served: one && free.iter().any(|a| fresh(a)),
        next: free
            .iter()
            .find(|a| fresh(a) || readiness(a).is_none() || unlooked(sight.probes, sight.since, a))
            .filter(|_| one)
            .map(|a| (a.serial.clone(), fresh(a))),
        free: serials(&|_| true),
        lapsed,
    })
}

/// Forgets the ready emulators whose unit ended: adb no longer lists them, and they hold a
/// place under the emulator cap they no longer use. A lease that held one finds it unplugged.
fn forget_dead_emulators(lab: &Lab, attached: &[Attached]) {
    let Ok(rows) = lab.write(|c, _| store::emulators(c)) else {
        return;
    };
    for row in rows {
        if State::from_word(&row.state) == State::Ready
            && state_of(attached, &row.serial) != Some("device")
            && android::emulators().unit_active(&unit_name(row.idx)) == Some(false)
        {
            let _ = lab.write(|c, _| store::delete_emulator(c, row.idx, "ready"));
        }
    }
}

/// A grant, with the device work it leaves for after its transaction.
struct Taken {
    granted: Granted,
    /// The lease is new to this request.
    fresh: bool,
    /// The boot of the emulators to boot; each is in the store as booting.
    boots: boots::Underway,
    /// The idle emulators that run on until their place boots again, as the store had them.
    replaced: Vec<store::EmulatorRow>,
    /// The phones just granted, whose ABI is still to be read.
    phones: Vec<String>,
    /// The idle emulators just granted.
    reused: Vec<String>,
    /// The reservation a fresh lease was made from, put back if the lease is given back.
    from: Option<Reservation>,
    /// The request's `lab-wait`, written once the grant is handed over: one that fails as it
    /// is settled was no grant.
    waited: Fields,
}

/// Room for one claim of a request, in MB, and the CI headroom taken from it, to explain a wait.
#[derive(Clone, Copy, Default)]
pub(super) struct Free {
    pub(super) room_mb: i64,
    pub(super) ci_headroom_mb: i64,
}

impl Free {
    /// `room` less `claimed_mb` the same request claims for something else.
    fn of(room: Room, claimed_mb: i64) -> Free {
        Free {
            room_mb: room.free_mb.saturating_sub(claimed_mb.max(0)),
            ci_headroom_mb: room.ci_headroom_mb,
        }
    }
}

/// Drops from lease `lease` the devices adb's list `seen` no longer shows as `device`, and
/// says how many it still holds.
fn drop_lost(c: &Connection, lease: Option<&Lease>, seen: &[Attached]) -> rusqlite::Result<u32> {
    let mut have = 0u32;
    for held in lease.map_or(&[][..], |l| l.devices.as_slice()) {
        if state_of(seen, &held.serial) == Some("device") {
            have += 1;
        } else {
            store::delete_lease_device(c, &held.serial)?;
        }
    }
    Ok(have)
}

/// Which phones a request may take: those in `named`, when it names one, and none in `promised`
/// ([`promised`]). It takes one kept for `owed` ([`kept`]) only when no other is left.
#[derive(Clone, Copy)]
struct Choice<'a> {
    named: Option<&'a BTreeSet<String>>,
    promised: &'a BTreeSet<String>,
    owed: &'a [Owed],
}

/// What the request's device ask plans for the `want` devices its lease lacks (a top-up), or
/// why it waits. `phone_room`: the phones its owner may still take under its cap.
#[allow(clippy::too_many_arguments)]
fn plan(
    c: &Connection,
    ask: &DeviceAsk,
    want: u32,
    phone_room: u32,
    choice: Choice<'_>,
    sight: Sight<'_>,
    free: Free,
    stopping: &keeper::Stopping,
) -> rusqlite::Result<Result<Option<Planned>, String>> {
    let Sight {
        seen,
        since,
        probes,
        now,
    } = sight;
    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    if want == 0 {
        return Ok(Ok(None));
    }
    let taken = store::taken(c)?;
    let is_taken = |serial: &str| taken.iter().any(|t| t == serial);
    let emus = store::emulators(c)?;
    let phones = |state: &'static str| {
        seen.iter()
            .filter(move |a| a.kind == "phone" && a.state == state)
    };
    let ready_of = |a: &Attached| grant_readiness(probes, since, a, now);
    let mode = Mode::from_word(&ask.mode);
    let mut free_phones: Vec<String> = phones("device")
        .filter(|a| !is_taken(&a.serial) && ready_of(a) == Some(Readiness::Ready))
        .map(|a| a.serial.clone())
        .collect();
    let ready = free_phones.len();
    free_phones.retain(|serial| !choice.promised.contains(serial));
    let promised_phones = count(ready - free_phones.len());
    rotate_phones(&mut free_phones, &store::phone_grants(c)?);
    let kept = kept(choice.owed, &free_phones, choice.named);
    free_phones.retain(|serial| choice.named.is_none_or(|named| named.contains(serial)));
    free_phones.sort_by_key(|serial| kept.contains(serial));
    // The free phones that can't be granted, by what is wrong with each; a held one is busy.
    // A request for emulators alone takes no phone, and its wait counts none of them.
    let mut unready = Unready::default();
    for a in seen
        .iter()
        .filter(|a| mode != Mode::Emulator && a.kind == "phone" && !is_taken(&a.serial))
    {
        match ready_of(a) {
            Some(Readiness::Ready) => {}
            Some(Readiness::Locked) => unready.locked += 1,
            Some(Readiness::Asleep) => unready.asleep += 1,
            Some(Readiness::StayAwakeOff) => unready.stay_awake_off += 1,
            Some(Readiness::BatteryFaked) => unready.battery_faked += 1,
            Some(Readiness::Unauthorized) => unready.unauthorized += 1,
            // A ready probe too old that was not made again in time: not known to be anything.
            // (No phone adb lists is found with its USB debugging off: that is one adb doesn't.)
            None | Some(Readiness::Offline | Readiness::UsbDebuggingOff) => unready.offline += 1,
        }
    }
    // An idle emulator that runs another AVD than the ask's level needs, or whose row names another
    // GPU than the ask's, or none, is booted again as the ask wants rather than handed over as it
    // runs.
    let idle = |as_asked: bool| -> Vec<String> {
        emus.iter()
            .filter(|e| {
                State::from_word(&e.state) == State::Ready
                    && !is_taken(&e.serial)
                    && !stopping.emulators.contains(&e.idx)
                    && state_of(seen, &e.serial) == Some("device")
                    && (e.gpu.as_deref() == Some(ask.gpu.as_str())
                        && serves(e.idx, &e.avd, ask.api))
                        == as_asked
            })
            .map(|e| e.serial.clone())
            .collect()
    };
    let input = PlanInput {
        want,
        mode,
        free_phones,
        phone_room,
        idle_emulators: idle(true),
        other_emulators: idle(false),
        emulators_running: count(emus.len()),
        max_emulators: ask.max_emulators,
        mem_available_mb: free.room_mb,
        ci_headroom_mb: free.ci_headroom_mb,
        host_floor_mb: ask.host_floor_mb,
        emulator_ram_mb: ask.emulator_ram_mb,
        unready,
        busy_phones: count(
            seen.iter()
                .filter(|a| a.kind == "phone" && is_taken(&a.serial))
                .count(),
        ),
        promised_phones,
    };
    let plan = match (plan_devices(&input), choice.named) {
        (Err(_), Some(named)) => Err(named::why_waits(c, named, choice.promised, &sight)?),
        (plan, _) => plan,
    };
    Ok(plan.map(|plan| {
        Some(Planned {
            takes_owed: plan.phones.iter().any(|serial| kept.contains(serial)),
            plan,
            used: emus.iter().map(|e| e.idx).collect(),
        })
    }))
}

/// What phone `a` is to a grant at `now` ([`for_grant`]), from the watcher's `probes` as the
/// store has them now: a probe of another attachment of the phone than the one adb shows now
/// (`since`) is of an earlier attachment, or state, of it, and not about it. Its age is
/// told on the monotonic clock.
pub(super) fn grant_readiness(
    probes: &Probes,
    since: &BTreeMap<String, i64>,
    a: &Attached,
    now: std::time::Instant,
) -> Option<Readiness> {
    match probed_readiness(probes, since, a, now) {
        // One that was ready, and hangs now that it is looked at again, is out of reach.
        (None | Some(Readiness::Ready), true) => Some(Readiness::Offline),
        (found, _) => found,
    }
}

/// What the last probe of phone `a` that ended says it is to a grant, and whether the look that
/// runs at it now is overdue.
fn probed_readiness(
    probes: &Probes,
    since: &BTreeMap<String, i64>,
    a: &Attached,
    now: std::time::Instant,
) -> (Option<Readiness>, bool) {
    let attachment = since.get(&a.serial);
    let probed = probes
        .rows
        .iter()
        .find(|r| r.serial == a.serial)
        .and_then(|r| {
            let mark = probes
                .marks
                .get(&a.serial)
                .filter(|m| Some(&m.attachment) == attachment)?;
            Some((r.known.readiness, mark))
        });
    let hangs = probed.is_some_and(|(_, mark)| mark.overdue);
    let aged = probed.map(|(was, mark)| {
        let age = mark.used.map_or_else(|| mark.age_ms(now), |_| i64::MAX);
        (was, age)
    });
    (for_grant(&a.state, aged), hangs)
}

/// Whether phone `a`, not ready to a grant now, may turn out ready once a look at it ends: it was
/// plugged a moment ago, its last probe is too old, or it was ready and is slow to answer now.
fn may_turn_ready(
    probes: &Probes,
    since: &BTreeMap<String, i64>,
    a: &Attached,
    now: std::time::Instant,
) -> bool {
    unlooked(probes, since, a)
        || matches!(
            probed_readiness(probes, since, a, now),
            (None, _) | (Some(Readiness::Ready), true)
        )
}

/// Whether phone `a` is there for adb, and no look at it since it was plugged has ended yet.
fn unlooked(probes: &Probes, since: &BTreeMap<String, i64>, a: &Attached) -> bool {
    let mark = probes.marks.get(&a.serial);
    a.state == "device" && mark.map(|m| &m.attachment) != since.get(&a.serial)
}

/// Whether phone `a` is one a grant could take ([`grant_readiness`]): ready, or ready when last
/// probed too long ago, which the grant probes again before it believes.
pub(super) fn grantable(
    probes: &Probes,
    since: &BTreeMap<String, i64>,
    a: &Attached,
    now: std::time::Instant,
) -> bool {
    a.kind == "phone"
        && a.state == "device"
        && matches!(
            grant_readiness(probes, since, a, now),
            None | Some(Readiness::Ready)
        )
}

impl Lab {
    /// The watcher's probes as the store has them now; called in a transaction.
    pub(super) fn probes(&self, c: &Connection) -> rusqlite::Result<Probes> {
        Ok(Probes {
            rows: readiness::all(c)?,
            marks: lock(&self.marks).clone(),
        })
    }
}

/// What a look at a request sees of the devices: adb's list now, and since when it has shown
/// each as it does ([`DeviceList::since`]); `now`: the monotonic clock a probe's age is told on.
struct Sight<'a> {
    seen: &'a [Attached],
    since: &'a BTreeMap<String, i64>,
    probes: &'a Probes,
    now: std::time::Instant,
}

/// A device plan, and the emulator indexes in use when it was made.
struct Planned {
    plan: Plan,
    /// It takes a phone kept for an earlier request that waits for memory alone.
    takes_owed: bool,
    used: Vec<u32>,
}

/// Why a look at a request grants it nothing.
enum Refused {
    /// It waits, for this.
    Wait(String),
    /// These free phones' ready probes are more than 10 s old, or from before a lease held them,
    /// or the one whose turn it is among them has none yet: have them probed again, and look
    /// again. Nothing is granted.
    Reprobe(Freshen),
    /// It is never served, for this: it gives up at once, with this exit.
    Never(Exit, String),
    /// Its wait was over by the time its look would have granted: the deadline wins over a
    /// probe that ended after it (#63). Nothing the look did is kept.
    Late,
}

impl Refused {
    /// What the wait says; a look that asks for no [`Refused::Reprobe`] gets none.
    fn why(self) -> String {
        match self {
            Refused::Wait(why) | Refused::Never(_, why) => why,
            Refused::Reprobe(_) => "a phone is being probed again".to_owned(),
            Refused::Late => "the wait ended before the phones' probes did".to_owned(),
        }
    }
}

/// Leaves the waiter to callers that come back, once its caller's connection ends.
struct Present(Arc<Lab>, i64);

impl Drop for Present {
    fn drop(&mut self) {
        self.0.callers().remove(&self.1);
        self.0.looks.send_modify(|looks| {
            looks.remove(&self.1);
        });
    }
}

/// Where a request stands once queued.
enum Queued {
    /// In the queue at `id`, giving up at `deadline_ms`; `resumed`: a place it had before.
    Waiting {
        id: i64,
        deadline_ms: Option<i64>,
        resumed: bool,
    },
    /// Granted before the daemon could answer it.
    Granted { id: i64, granted: Box<Granted> },
}

/// Queues the request, or takes back the place it had if it is still its own: the one it names,
/// else the one its devlab call holds, so a caller that never heard of its place keeps it too.
/// The caller counts as attached from here.
fn enqueue(lab: &Lab, p: &AcquireParams) -> Answer<(Queued, Option<RunRow>)> {
    let seen = lab.attached.borrow().shown.clone();
    lab.write(|c, now| {
        let kept = store::place(c, p)?;
        let queued = match kept {
            Some(store::Place {
                waiter,
                granted: Some(granted),
            }) => Queued::Granted {
                id: waiter.id,
                granted: Box::new(granted),
            },
            Some(store::Place { waiter, .. }) => Queued::Waiting {
                id: waiter.id,
                deadline_ms: waiter.deadline_ms,
                resumed: true,
            },
            None => {
                let (id, deadline_ms) = insert(c, p, now)?;
                // Another owner leaves it a phone from now on, however long its first look takes.
                if let Some(ask) = &p.devices {
                    let lease = serving(c, p)?;
                    let need = device_need(ask, lease.as_ref(), seen.as_deref(), u32::MAX, false);
                    activity::set_ask(c, id, Some(need))?;
                }
                Queued::Waiting {
                    id,
                    deadline_ms,
                    resumed: false,
                }
            }
        };
        let id = match &queued {
            Queued::Waiting { id, .. } | Queued::Granted { id, .. } => *id,
        };
        lab.callers().insert(id);
        let run = match (&p.run, &p.client) {
            (Some(_), Some(_)) => Some(store::begin_run(c, &fresh_run(p, id))?),
            _ => None,
        };
        Ok((queued, run))
    })
}

/// The run `p` asks for, as queued now at waiter `id`.
fn fresh_run(p: &AcquireParams, id: i64) -> RunRow {
    let ask = p.run.clone().unwrap_or(RunAsk {
        command: String::new(),
        session: None,
        keep: false,
        each: false,
    });
    RunRow {
        id,
        worktree: p.worktree.clone(),
        command: ask.command,
        session: ask.session,
        client: p.client.clone().unwrap_or(Process {
            pid: 0,
            start: String::new(),
        }),
        queued_ms: now_ms(),
        granted_ms: None,
        started_ms: None,
        lease: None,
        slot: None,
    }
}

fn insert(c: &Connection, p: &AcquireParams, now: i64) -> rusqlite::Result<(i64, Option<i64>)> {
    let deadline_ms = i64::try_from(wait_span(p.wait_sec).as_millis())
        .ok()
        .and_then(|wait| now_ms().checked_add(wait));
    let name = base_name(&p.worktree);
    let id = store::insert_waiter(
        c,
        &Waiter {
            id: 0,
            created: now,
            label: format!("{} @ {name}", p.owner.label),
            owner: p.owner.key(),
            owner_label: p.owner.label.clone(),
            worktree: p.worktree.clone(),
            lease: p.lease,
            project: p.project.as_ref().map(|project| project.name.clone()),
            slot_cap: p
                .project
                .as_ref()
                .filter(|_| !(p.own && asks_phones(p)))
                .map(|project| project.cap),
            max_slots: p.project.as_ref().map_or(0, |project| project.max_slots),
            deadline_ms,
            client_pid: p.client.as_ref().map(|client| client.pid),
            client_start: p.client.as_ref().map(|client| client.start.clone()),
            reservation: p.reservation,
            reserve_slots: None,
            own: p.own,
        },
    )?;
    activity::forget_waiter(c, id)?;
    // Until its first look says more.
    let emulators = p.devices.is_some() && !asks_phones(p);
    jobs::claims(c, id, starts_stack(p) || emulators)?;
    Ok((id, deadline_ms))
}

/// Whether `p` asks for phones alone.
fn asks_phones(p: &AcquireParams) -> bool {
    p.devices
        .as_ref()
        .is_some_and(|ask| Mode::from_word(&ask.mode) == Mode::Phone)
}

/// The lease that serves request `p` already: none when it asks for one of its own.
fn serving(c: &Connection, p: &AcquireParams) -> rusqlite::Result<Option<Lease>> {
    if p.own {
        return Ok(None);
    }
    store::find_lease(c, &p.worktree, &p.owner, p.lease)
}

/// What request `p` asks for, as its `lab-wait` says it.
fn asked(p: &AcquireParams) -> Asked {
    Asked {
        mode: p.devices.as_ref().map(|d| d.mode.clone()),
        count: p.devices.as_ref().map_or(0, |d| d.want),
        stack: p.project.is_some(),
    }
}

/// The project `p` asks a slot of, a stack it starts needing its project's learned need
/// (#226), the machine config's `stackRamMB` until one is measured.
fn project_ask(p: &AcquireParams, facts: &Facts) -> Option<grant::ProjectAsk> {
    p.project.as_ref().map(|project| grant::ProjectAsk {
        stack_need_mb: project.stack_need_mb.map(|_| {
            facts
                .peaks
                .stack_need_mb(&project.name, facts.cfg.stack_ram_mb)
        }),
        ..grant_project(project)
    })
}

fn grant_project(project: &ProjectAsk) -> grant::ProjectAsk {
    grant::ProjectAsk {
        name: project.name.clone(),
        max_slots: project.max_slots,
        cap: project.cap,
        has_stack: project.stack.is_some(),
        stack_need_mb: project.stack_need_mb,
    }
}

/// The leases and the reservations as a request is decided on them: both hold a slot of their
/// owner's, and a lease its phones.
fn holdings(c: &Connection) -> rusqlite::Result<Vec<Holding>> {
    let mut leases: Vec<Holding> = store::leases(c)?.iter().map(Lease::holding).collect();
    leases.extend(reservations::all(c)?.iter().map(|r| r.holding()));
    Ok(leases)
}

/// The queue, each waiter with what it asks of devices, the phones it names, what its last look
/// found it waits for, and what it claims of the memory, whatever it waits for first
/// ([`Lab::set_aside`]).
fn queue_entries(c: &Connection) -> rusqlite::Result<Vec<QueueEntry>> {
    let asks = activity::asks(c)?;
    let jobs = jobs::queued(c)?;
    let claiming = jobs::claiming(c)?;
    let mut named = activity::named(c)?;
    let reasons = events::reasons(c)?;
    let reservations: BTreeSet<i64> = reservations::all(c)?.iter().map(|r| r.id).collect();
    Ok(store::waiters(c)?
        .iter()
        .map(|w| QueueEntry {
            devices: asks.get(&w.id).copied(),
            named: named.remove(&w.id),
            memory: if jobs.contains_key(&w.id) {
                MemoryClaim::Job
            } else if claiming.contains(&w.id) {
                MemoryClaim::Part
            } else {
                MemoryClaim::None
            },
            waits_for: reasons.get(&w.id).copied(),
            reserved: w.reservation.is_some_and(|id| reservations.contains(&id)),
            ..w.entry()
        })
        .collect())
}

/// The board a request is decided on: the leases and the reservations ([`holdings`]), the
/// queue, and the asker's project's slots.
fn grant_board(
    c: &Connection,
    project: Option<&ProjectAsk>,
    worktree: &str,
    facts: &Facts,
    stopping: &keeper::Stopping,
    free: Free,
) -> rusqlite::Result<grant::Board> {
    let rows = store::slots(c)?;
    Ok(grant::Board {
        leases: holdings(c)?,
        queue: queue_entries(c)?,
        slots: project.map_or_else(Vec::new, |project| {
            (0..project.max_slots)
                .map(|slot| {
                    let (own_ports, stack_ports) = slot_host_ports(
                        &project.ports,
                        project.stride,
                        slot,
                        project.stack.as_ref().map(|s| s.ports.as_slice()),
                    );
                    SlotView {
                        held: rows
                            .iter()
                            .any(|r| r.project == project.name && r.slot == slot && r.stopping),
                        last_is_mine: rows.iter().any(|r| {
                            r.project == project.name
                                && r.slot == slot
                                && r.last_worktree.as_deref() == Some(worktree)
                        }),
                        stack_running: facts.running.get(slot as usize).copied().unwrap_or(false),
                        own_ports,
                        stack_ports,
                        stopping: stopping.slots.contains(&(project.name.clone(), slot)),
                    }
                })
                .collect()
        }),
        listening: facts.listening.clone(),
        room_mb: free.room_mb,
        floor_mb: facts.cfg.host_floor_mb,
        ci_headroom_mb: free.ci_headroom_mb,
        job_callers: jobs::all(c)?.iter().map(JobRow::caller).collect(),
    })
}

/// A run's request (its run kept under the waiter's id) gets lease `lease`, new to it: the lease
/// ends with the run unless the run keeps it (`--keep`). `from`: the reservation it was made from.
fn ends_with_run(
    c: &Connection,
    p: &AcquireParams,
    waiter: i64,
    lease: &Lease,
    from: Option<&Reservation>,
) -> rusqlite::Result<()> {
    match &p.run {
        Some(run) if !run.keep => store::end_with_run(c, waiter, lease.id, from),
        _ => Ok(()),
    }
}

/// Keeps the stack lease `lease` is granted for its slot, by the project id request `p` named it
/// with: the one its `--stop-stack` stops (#63).
fn granted_stack(c: &Connection, p: &AcquireParams, lease: &Lease) -> rusqlite::Result<()> {
    match (&p.project, lease.slot) {
        (
            Some(ProjectAsk {
                stack: Some(stack), ..
            }),
            Some(slot),
        ) => store::set_lease_stack(c, lease.id, &slot_project_id(&stack.project_id, slot)),
        _ => Ok(()),
    }
}

/// The lease granted, or why the request waits.
/// `reprobe`: whether a phone's ready probe found too old, or missing for the phone whose turn it
/// is, asks for a [`Refused::Reprobe`]; else the phone is taken for offline. `by`: when the request's wait ends, if it had not when
/// the look began; a device grant decided after it is [`Refused::Late`].
fn try_grant(
    lab: &Lab,
    p: &AcquireParams,
    waiter: i64,
    facts: &Facts,
    reprobe: bool,
    by: Option<std::time::Instant>,
) -> Answer<Result<Taken, Refused>> {
    if let Some(ask) = &p.devices
        && let Some(api) = ask.api
        && let Err(why) = level_image(api, &ask.image)
    {
        return Err(ErrorBody {
            code: Exit::Precondition.code(),
            message: why,
        });
    }
    // Held from a device grant's last check until its transaction has committed: a stream that
    // ends meanwhile waits for the commit to mark its list stale.
    let mut gate = None;
    // A claim on memory, a stack to start or an emulator to boot, is admitted on room.
    let claims_memory = p.devices.is_some() || starts_stack(p);
    let looked = lab.write(|c, now| {
        // A probe's age is told on the monotonic clock, a lease's in seconds.
        let probed_by = std::time::Instant::now();
        // Devices are planned from the list adb shows as this transaction runs, never from
        // one read before the probes. A stream that ends marks its list stale, counting the
        // end, under the list gate: a device grant checks under that gate, held until it has
        // committed, that no stream ended since this read, so none is granted from a list its
        // stream stopped following, and the request waits for the stream to show one again. A
        // request for no device goes on.
        let (attached, since, ends) = match &p.devices {
            Some(_) => {
                let list = lab.attached.borrow();
                (list.live(), list.since.clone(), list.ends)
            }
            None => (Some(Vec::new()), BTreeMap::new(), 0),
        };
        let probes = lab.probes(c)?;
        // A request that names a phone nobody has is told so at once.
        let named = match p.devices.as_ref().and_then(|ask| ask.phone.as_ref()) {
            Some(pick) => {
                let lease = serving(c, p)?;
                let (lease, seen) = (lease.as_ref(), attached.as_deref());
                match named::fitting(c, pick, waiter, lease, seen, &probes.rows)? {
                    Ok(named) => Some(named),
                    Err(refused) => return Ok(Err(refused)),
                }
            }
            None => None,
        };
        if let Some(ask) = &p.devices
            && let (Some(api), Some(seen)) = (ask.api, &attached)
            && let Some(lease) = serving(c, p)?
            && let Some(refused) = named::other_level(c, api, &lease, seen)?
        {
            return Ok(Err(refused));
        }
        let renamed = match &named {
            Some(named) => activity::set_named(c, waiter, named)?,
            None => false,
        };
        // Before the grant writes anything: a look that has a phone probed again keeps only the
        // phones its request names.
        if reprobe && let Some(seen) = &attached {
            let sight = Sight {
                seen,
                since: &since,
                probes: &probes,
                now: probed_by,
            };
            let look = lookable(c, p, waiter, &sight)?;
            // A phone became ready, or the look at the one before it too old, since the watcher
            // answered: it says whether that one's turn is over.
            let early = look.served && look.next.as_ref().is_some_and(|(_, fresh)| !fresh);
            let again = if early { look.free } else { look.lapsed };
            if early || (!look.served && !again.is_empty()) {
                // The look that follows finds the names as they are, so it wakes nobody.
                if renamed {
                    lab.notify_waiters();
                }
                return Ok(Err(Refused::Reprobe(Freshen {
                    serials: again,
                    any: look.one,
                })));
            }
        }
        // What a device grant writes from here is undone when it turns out to come too late, or
        // from a list whose stream ended meanwhile.
        c.execute_batch("SAVEPOINT look")?;
        let mut lease = serving(c, p)?;
        // A reservation of the caller's project is used once: it becomes the caller's lease,
        // without a turn in the queue. One that is gone (used, released or its lead exited)
        // asks for a slot the normal way. The claim is undone when the request then waits: its
        // lease is made for good only in a grant, so a request that waits, or gives up, leaves
        // the reservation as it was.
        c.execute_batch("SAVEPOINT claim")?;
        let mut claimed = None;
        if lease.is_none()
            && let (Some(id), Some(project)) = (p.reservation, &p.project)
            && let Some((mut made, from)) =
                reservations::claim(c, id, &project.name, &p.worktree, &p.owner, now)?
        {
            if p.own {
                store::make_own(c, &mut made, p.client.as_ref())?;
            }
            lease = Some(made);
            claimed = Some(from);
        }
        let stopping = lock(&lab.stopping).clone();
        let room = if claims_memory {
            room::granted(
                c,
                facts.memory,
                &facts.cfg,
                &facts.seen,
                &facts.jobs_held,
                &facts.peaks,
                now,
            )?
        } else {
            Room::default()
        };
        // A request that starts a stack and boots emulators claims both from one room: its
        // emulators are planned on room less the stack's need (none when a slot's stack already
        // runs, which it would take), and its stack on room less the emulators' RAM.
        let stack_need_mb = project_ask(p, facts)
            .and_then(|project| project.stack_need_mb)
            .filter(|_| !facts.running.iter().any(|up| *up))
            .unwrap_or(0);
        // The held devices adb no longer lists as `device` are dropped from the lease first: no
        // plan or cap counts them.
        let have = match (&p.devices, &attached) {
            (Some(_), Some(seen)) => drop_lost(c, lease.as_ref(), seen)?,
            _ => 0,
        };
        // The phones one owner may hold are counted of those ready or leased: an offline,
        // unauthorized or locked one is no phone to share, nor one whose ready probe is too old
        // to grant on (#63).
        let taken = store::taken(c)?;
        let sharable = attached.as_deref().map(|seen| {
            let n = seen
                .iter()
                .filter(|a| {
                    a.kind == "phone"
                        && (taken.contains(&a.serial)
                            || grant_readiness(&probes, &since, a, probed_by)
                                == Some(Readiness::Ready))
                })
                .count();
            u32::try_from(n).unwrap_or(u32::MAX)
        });
        let held = holdings(c)?;
        let phones_held = phones_held_by(&held)(&p.owner.key());
        let queue = queue_entries(c)?;
        let contested = phones_contested(&queue, &p.owner.key());
        let configured = p.devices.as_ref().and_then(|ask| ask.max_per_owner);
        let cap = phone_cap(sharable, configured, contested);
        // Never served is said on what is known: a phone that may turn out ready is waited for.
        let unknown = attached.iter().flatten().filter(|a| {
            a.kind == "phone"
                && !taken.contains(&a.serial)
                && may_turn_ready(&probes, &since, a, probed_by)
        });
        let unknown = u32::try_from(unknown.count()).unwrap_or(u32::MAX);
        let most_phones = phone_cap(
            sharable.map(|n| n.saturating_add(unknown)),
            configured,
            false,
        );
        let (promised, owed) = match &p.devices {
            Some(_) => (promised(&queue, waiter, &held), owed(&queue, waiter, &held)),
            None => (BTreeSet::new(), Vec::new()),
        };
        let planned = match (&p.devices, &attached) {
            (Some(_), None) => Err(ADB_RESTARTING.to_owned()),
            (Some(ask), Some(attached)) => plan(
                c,
                ask,
                ask.want.saturating_sub(have),
                cap.saturating_sub(phones_held),
                Choice {
                    named: named.as_ref(),
                    promised: &promised,
                    owed: &owed,
                },
                Sight {
                    seen: attached,
                    since: &since,
                    probes: &probes,
                    now: probed_by,
                },
                Free::of(room, stack_need_mb),
                &stopping,
            )?,
            (None, _) => Ok(None),
        };
        let (planned, devices_wait) = match planned {
            Ok(planned) => (planned, None),
            Err(why) => (None, Some(why)),
        };
        let on_phones = planned.as_ref().is_some_and(|planned| {
            let plan = &planned.plan;
            !plan.phones.is_empty()
                && plan.boot == 0
                && plan.reuse.is_empty()
                && plan.reboot.is_empty()
        });
        let devices = p.devices.as_ref().map(|ask| {
            device_need(
                ask,
                lease.as_ref(),
                attached.as_deref(),
                cap,
                devices_wait.is_some(),
            )
        });
        let takes_owed = planned.as_ref().is_some_and(|planned| planned.takes_owed)
            || devices.is_some_and(|d| owed_past_cap(&owed, &p.owner.key(), &d, phones_held));
        let booted_mb = match (&planned, &p.devices) {
            (Some(planned), Some(ask)) => {
                i64::from(planned.plan.boot).saturating_mul(ask.emulator_ram_mb)
            }
            _ => 0,
        };
        // Room holds no need of a stack for a lease that asked for none yet.
        let unbooked_mb = match &lease {
            Some(lease) if store::stackless(c)?.contains(&lease.id) => project_ask(p, facts)
                .and_then(|project| project.stack_need_mb)
                .unwrap_or(0),
            _ => 0,
        };
        let mut board = grant_board(
            c,
            p.project.as_ref(),
            &p.worktree,
            facts,
            &stopping,
            Free::of(room, booted_mb.saturating_add(unbooked_mb)),
        )?;
        lab.set_aside(&mut board.queue, false);
        // An owner at its phone cap waits for one of its own leases, not for a phone: the
        // keeper takes none from anyone for it.
        let capped = devices.is_some_and(|d| over_device_cap(&d, phones_held));
        // A request short of devices that waits says which it needs, so the keeper may take
        // them from a lease that runs nothing (#57); it looks as soon as the request first says
        // so. One that won't wait takes nothing from anyone.
        let reclaim = match (&devices, &devices_wait) {
            (Some(d), Some(why)) if why != ADB_RESTARTING && p.wait_sec > 0.0 && !capped => {
                Some((takes(d, phones_held).as_str(), d.lacks))
            }
            _ => None,
        };
        let ask = Ask {
            waiter,
            project: project_ask(p, facts),
            existing: lease.as_ref().map(|l| l.slot),
            devices,
            most_phones,
            devices_wait,
            redeems: claimed.is_some() && p.devices.is_none(),
            on_phones,
            takes_owed,
            job: None,
        };
        let (slot, new) = match grant::decide(&ask, &board, now) {
            Decision::Wait(why) => {
                if claimed.is_some() {
                    c.execute_batch("ROLLBACK TO claim")?;
                }
                c.execute_batch("RELEASE claim")?;
                let told = events::waiting(c, waiter, &why)?;
                jobs::claims(c, waiter, ask.memory(&board) != MemoryClaim::None)?;
                // After the claim is undone, so a waiter with a reservation keeps its need.
                // What it asks of devices, and what it waits for, tells the waiters behind it whether
                // it is in their way (#58, #374): when that changes, they look again.
                let reclaims = activity::set_need(c, waiter, reclaim)?;
                if activity::set_ask(c, waiter, devices)? || reclaims || renamed || told {
                    lab.notify_waiters();
                }
                // Whether the lease covers the request isn't known while adb's list is stale.
                let known = p.devices.is_none() || attached.is_some();
                let lacks = lease
                    .filter(|_| claimed.is_none() && known)
                    .zip(ask.lacks(&board))
                    .filter(|(_, lacks)| !lacks.is_empty());
                return Ok(Err(Refused::Wait(match lacks {
                    Some((lease, lacks)) => {
                        format!("{why}; lease {} lacks {}", lease.id, lacks.join(" and "))
                    }
                    None => why,
                })));
            }
            Decision::Refuse(why) => {
                if claimed.is_some() {
                    c.execute_batch("ROLLBACK TO claim")?;
                }
                c.execute_batch("RELEASE claim")?;
                return Ok(Err(Refused::Never(Exit::Busy, why)));
            }
            Decision::Grant { slot, new } => (slot, new),
        };
        c.execute_batch("RELEASE claim")?;
        let fresh = new || lease.is_none() || claimed.is_some();
        // The slot goes back to the reservation only from the lease it was made into.
        let claimed_from = claimed.clone();
        let from = claimed.filter(|_| !new);
        let lease = match lease {
            Some(lease) if !new => lease,
            _ => {
                let mut made = store::insert_lease(
                    c,
                    p.project.as_ref().map(|project| project.name.as_str()),
                    &p.worktree,
                    &p.owner,
                    slot,
                    now,
                )?;
                if p.own {
                    store::make_own(c, &mut made, p.client.as_ref())?;
                }
                made
            }
        };
        let (previous, schema) = match (&p.project, lease.slot) {
            (Some(project), Some(slot)) => (
                store::claim_slot(c, &project.name, slot, &p.worktree)?,
                store::slot_schema(c, &project.name, slot)?,
            ),
            _ => (None, None),
        };
        if fresh {
            ends_with_run(c, p, waiter, &lease, from.as_ref())?;
        }
        granted_stack(c, p, &lease)?;
        if starts_stack(p) {
            store::set_stackless(c, lease.id, false)?;
        } else if fresh {
            store::set_stackless(c, lease.id, true)?;
        }
        let (mut boots, mut phones, mut reused) = (Vec::new(), Vec::new(), Vec::new());
        let mut replaced = Vec::new();
        // A grant is the answer to a reclaim: the lease holds what this request asked for.
        activity::clear_reclaimed(c, lease.id)?;
        if let (Some(Planned { plan, used, .. }), Some(ask)) = (planned, &p.devices) {
            for serial in &plan.phones {
                let model = attached
                    .iter()
                    .flatten()
                    .find(|a| a.serial == *serial)
                    .map_or_else(String::new, |a| a.model.clone());
                store::insert_lease_device(
                    c,
                    lease.id,
                    &LeaseDevice {
                        serial: serial.clone(),
                        kind: "phone".to_owned(),
                        abi: None,
                        model,
                        state: None,
                    },
                )?;
                store::record_phone_grant(c, serial, now_ms())?;
                phones.push(serial.clone());
            }
            for serial in &plan.reuse {
                store::insert_lease_device(c, lease.id, &emulator_device(serial))?;
                store::emulator_held(c, serial)?;
                reused.push(serial.clone());
            }
            // An emulator serial the machine config reserves is one devlab never boots (#212). Nor
            // does it boot one a lease still holds, whose emulator ended and was forgotten: that
            // lease's commands would reach the new one, and no second lease can hold it (#370).
            let mut skipped = used.clone();
            skipped.extend(
                context::reserved_devices()
                    .iter()
                    .chain(&taken)
                    .filter_map(|serial| index_of(serial, ask.port_base)),
            );
            replaced = store::emulators(c)?;
            replaced.retain(|row| plan.reboot.contains(&row.serial));
            let rebooted = plan
                .reboot
                .iter()
                .filter_map(|serial| index_of(serial, ask.port_base));
            for idx in rebooted.chain(free_indexes(&skipped, plan.boot)) {
                let serial = serial_of(idx, ask.port_base);
                let avd = avd_for(idx, ask.api, &ask.image);
                store::insert_emulator(c, idx, &serial, &ask.gpu, &avd, lease.id)?;
                boots.push(idx);
            }
        }
        store::touch(c, lease.id, now)?;
        if fresh {
            let reservation = claimed_from.as_ref().map(|r| r.id);
            let booting = u32::try_from(boots.len()).unwrap_or(u32::MAX);
            events::lease_began(c, lease.id, reservation, booting)?;
        }
        let waited = events::wait_event(c, waiter, &asked(p), true, None, now)?;
        // A grant that boots emulators can't be handed to a caller again after a restart: the
        // daemon that comes back stops them, so the place goes now, as it did before.
        if fresh && boots.is_empty() {
            store::mark_granted(c, waiter, lease.id, previous.as_deref(), facts.ci_booked_mb)?;
        } else {
            store::delete_waiter(c, waiter)?;
        }
        let lease = store::lease(c, lease.id)?.unwrap_or(lease);
        if p.devices.is_some() {
            // The deadline wins over a probe that ended after it, and a stream that ended as
            // this look decided leaves nothing granted from its list: the request waits for the
            // next one (#63).
            let held = lock(&lab.list_gate);
            let late = by.is_some_and(|by| std::time::Instant::now() >= by);
            let lost = {
                let list = lab.attached.borrow();
                list.stale || list.ends != ends
            };
            if late || lost {
                c.execute_batch("ROLLBACK TO look; RELEASE look")?;
                return Ok(Err(if late {
                    Refused::Late
                } else {
                    Refused::Wait(ADB_RESTARTING.to_owned())
                }));
            }
            gate = Some(held);
        }
        c.execute_batch("RELEASE look")?;
        Ok(Ok(Taken {
            granted: Granted {
                lease,
                previous,
                schema,
                ci_booked_mb: facts.ci_booked_mb,
            },
            fresh,
            boots: lab.boots.begin(boots),
            replaced,
            phones,
            reused,
            from,
            waited,
        }))
    });
    drop(gate);
    match looked? {
        Err(Refused::Never(exit, message)) => Err(ErrorBody {
            code: exit.code(),
            message,
        }),
        looked => Ok(looked),
    }
}

/// What request `ask` asks of devices, as a look sees it: with lease `lease` (when it has one)
/// and adb's list `seen` (none: stale); `sharable`: how many phones on it are ready or leased
/// (none: stale); `short`: no free device of its kind was there.
fn device_need(
    ask: &DeviceAsk,
    lease: Option<&Lease>,
    seen: Option<&[Attached]>,
    cap: u32,
    short: bool,
) -> DeviceNeed {
    let usable = |serial: &str| {
        seen.into_iter()
            .flatten()
            .any(|a| a.serial == serial && a.state == "device")
    };
    let have = lease
        .iter()
        .flat_map(|l| &l.devices)
        .filter(|d| usable(&d.serial))
        .count();
    let have = u32::try_from(have).unwrap_or(u32::MAX);
    DeviceNeed {
        mode: Mode::from_word(&ask.mode),
        want: ask.want,
        lacks: ask.want.saturating_sub(have),
        cap,
        short,
    }
}

/// The phones one owner may hold ([`device_cap`]), of the `sharable` ready or leased; while adb's
/// list is stale (none), only a cap the configs set holds.
fn phone_cap(sharable: Option<u32>, configured: Option<u32>, contested: bool) -> u32 {
    match sharable {
        Some(phones) => device_cap(phones, configured, contested),
        None => configured.map_or(u32::MAX, |cap| cap.max(1)),
    }
}

fn emulator_device(serial: &str) -> LeaseDevice {
    LeaseDevice {
        serial: serial.to_owned(),
        kind: "emulator".to_owned(),
        abi: Some("x86_64".to_owned()),
        model: "emulator".to_owned(),
        state: None,
    }
}

/// The device work after a grant, none of it in a transaction: the new phones' ABIs, the
/// emulators to boot, then each device readied. Notes go to the caller as it goes. An emulator
/// that won't boot is exit 77, and the request gets none of its devices: the caller of this
/// function gives the whole lease back (`Lab::give_back`). A device the lease holds that is gone by the end is exit 76. Else the
/// lease as it is then, with its devices' states.
async fn settle<W: AsyncWrite + Unpin>(
    lab: &Arc<Lab>,
    p: &AcquireParams,
    taken: Taken,
    writer: &mut W,
    id: Option<u64>,
) -> Answer<Lease> {
    let lease_id = taken.granted.lease.id;
    let Some(ask) = p.devices.clone() else {
        return Ok(taken.granted.lease);
    };
    let booting = taken.boots.idxs();
    if !booting.is_empty() {
        let note = Outcome::Note(booting_note(booting.len()));
        send(writer, id, note).await;
        if let Err(why) = boot(lab, &ask, lease_id, booting, &taken.replaced).await {
            let lab = Arc::clone(lab);
            let (phones, reused) = (taken.phones.clone(), taken.reused.clone());
            blocking(move || {
                lab.write(|c, now| {
                    for serial in phones.iter().chain(&reused) {
                        store::delete_held_device(c, lease_id, serial)?;
                    }
                    for serial in &reused {
                        store::emulator_idle(c, serial, now)?;
                    }
                    Ok(())
                })?;
                lab.notify_waiters();
                Ok(())
            })
            .await?;
            return Err(ErrorBody {
                code: Exit::Emulator.code(),
                message: why,
            });
        }
    }
    let warnings = {
        let (lab, phones) = (Arc::clone(lab), taken.phones.clone());
        blocking(move || {
            let held = lab.write(|c, _| store::lease_devices(c, lease_id))?;
            let readied = at_once(&held, |d| lab.ready(d, &ask));
            lab.write(|c, _| {
                for (d, (_, abi)) in held.iter().zip(&readied) {
                    if phones.contains(&d.serial) {
                        store::set_abi(c, &d.serial, abi.as_deref())?;
                    }
                }
                Ok(())
            })?;
            Ok(held
                .iter()
                .zip(readied)
                .filter_map(|(d, (warning, _))| Some(format!("{}: {}", d.serial, warning?)))
                .collect::<Vec<String>>())
        })
        .await?
    };
    for warning in warnings {
        send(writer, id, Outcome::Note(warning)).await;
    }
    let lease = lab.write(|c, _| store::lease(c, lease_id))?;
    let held = lease.iter().flat_map(|l| &l.devices);
    let held: Vec<String> = held.map(|d| d.serial.clone()).collect();
    let seen = lab.attached_again(&held, None).await;
    let lease = with_states(lease.unwrap_or(taken.granted.lease), &seen);
    match lease.lost() {
        Some(why) => Err(ErrorBody {
            code: Exit::DeviceLost.code(),
            message: why,
        }),
        None => Ok(lease),
    }
}

impl Lab {
    /// Readies device `d`, just granted to a request that asks `ask`: a warning when it is not
    /// ready after all, and its ABI. A phone the watcher's look of the last seconds, made for this
    /// grant, found ready with every setting as a prep puts it is not touched, once its ABI is
    /// known. From here on that look says nothing to the next grant.
    fn ready(&self, d: &LeaseDevice, ask: &DeviceAsk) -> (Option<&'static str>, Option<String>) {
        let attachment = self.attached.borrow().since.get(&d.serial).copied();
        let now = std::time::Instant::now();
        let prepped = lock(&self.marks).get_mut(&d.serial).is_some_and(|mark| {
            let fresh = Some(mark.attachment) == attachment
                && mark.used.is_none()
                && !mark.overdue
                && mark.age_ms(now) <= PREPPED_FRESH_MS;
            mark.used = Some(now);
            let look = mark.look.as_ref().filter(|_| fresh);
            look.is_some_and(|look| look.prepped(ask.stay_awake, ask.animations_off))
        });
        let known = lock(&self.abis).get(&d.serial).cloned();
        if prepped && known.is_some() {
            return (None, known);
        }
        let (warning, abi) = android::prep(&AdbCli, &d.serial, ask.stay_awake, ask.animations_off);
        // An emulator's place may be booted from another image: its ABI is not kept.
        if d.kind == "phone"
            && let Some(abi) = &abi
        {
            lock(&self.abis).insert(d.serial.clone(), abi.clone());
        }
        (warning, abi.or(known))
    }
}

/// Boots the emulators at `idxs` for lease `lease`. They stay booting until every one has
/// finished, then join the lease together. One whose unit won't start or ends, or that doesn't
/// boot in time, fails them all: those still booting are stopped and forgotten, never marked
/// ready, and those that finished idle. One of `replaced` that still runs idles on. Those whose
/// hand-over fails are still booting in the store: the keeper stops and forgets them once this
/// boot is over ([`Lab::discard_unattended`]).
async fn boot(
    lab: &Arc<Lab>,
    ask: &DeviceAsk,
    lease: i64,
    idxs: &[u32],
    replaced: &[store::EmulatorRow],
) -> Result<(), String> {
    let specs: Vec<EmulatorSpec> = idxs.iter().map(|idx| android::spec(*idx, ask)).collect();
    // How many units started, and why the next one could not; a start that panicked may have
    // started any of them.
    let (began, started) = {
        let specs = specs.clone();
        let all = specs.len();
        tokio::task::spawn_blocking(move || {
            for (began, spec) in specs.iter().enumerate() {
                if let Err(why) = android::emulators()
                    .ensure_avd(spec)
                    .and_then(|()| android::emulators().start(spec))
                {
                    return (began, Err(why));
                }
            }
            (specs.len(), Ok(()))
        })
        .await
        .unwrap_or_else(|e| (all, Err(daemon_failed(&e))))
    };
    if let Err(why) = started {
        let mut booting = specs;
        let unstarted = booting.split_off(began);
        lab.forget(booting, unstarted, replaced.to_vec()).await;
        return Err(why);
    }
    let begun = Instant::now();
    let (mut pending, mut finished) = (specs, Vec::new());
    loop {
        let mut changed = lab.attached.subscribe();
        let seen = lab.attached().await;
        let elapsed = begun.elapsed().as_secs();
        let steps = {
            let pending = pending.clone();
            tokio::task::spawn_blocking(move || {
                pending
                    .iter()
                    .map(|spec| {
                        let look =
                            android::look(&android::emulators(), &AdbCli, spec, &seen, elapsed);
                        boot_step(spec.idx, &spec.serial, look)
                    })
                    .collect::<Vec<Boot>>()
            })
            .await
            .map_err(|e| daemon_failed(&e))
        };
        let steps = match steps {
            Ok(steps) => steps,
            Err(why) => {
                lab.forget(pending, Vec::new(), Vec::new()).await;
                let _ = lab.hand_over(finished, None).await;
                return Err(why);
            }
        };
        let failed = steps.iter().find_map(|step| match step {
            Boot::Failed(why) => Some(why.clone()),
            _ => None,
        });
        let mut waiting = Vec::new();
        for (spec, step) in pending.into_iter().zip(steps) {
            if step == Boot::Ready {
                finished.push(spec);
            } else {
                waiting.push(spec);
            }
        }
        if let Some(why) = failed {
            lab.forget(waiting, Vec::new(), Vec::new()).await;
            let _ = lab.hand_over(finished, None).await;
            return Err(why);
        }
        if waiting.is_empty() {
            return lab.hand_over(finished, Some(lease)).await;
        }
        pending = waiting;
        tokio::select! {
            _ = changed.changed() => {}
            () = tokio::time::sleep(look_every(BOOT_LOOK)) => {}
        }
    }
}

fn daemon_failed(e: &dyn std::fmt::Display) -> String {
    format!("the emulator boot failed in the daemon ({e}); run devlab acquire again")
}

impl Lab {
    /// Marks emulators that finished booting ready, all or none, and hands them to lease
    /// `lease`; with no lease, or when the lease ended while they booted, they idle. Then their
    /// screens are unlocked. An error when one of them is no longer booting in the store.
    async fn hand_over(
        self: &Arc<Self>,
        specs: Vec<EmulatorSpec>,
        lease: Option<i64>,
    ) -> Result<(), String> {
        if specs.is_empty() {
            return Ok(());
        }
        let lab = Arc::clone(self);
        let done = blocking(move || {
            let handed = lab.write(|c, now| {
                let rows = store::emulators(c)?;
                if let Some(gone) = specs.iter().find(|spec| {
                    !rows.iter().any(|r| {
                        r.idx == spec.idx
                            && r.serial == spec.serial
                            && State::from_word(&r.state) == State::Booting
                    })
                }) {
                    return Ok(Err(format!(
                        "{} was forgotten while it booted; run devlab acquire again",
                        gone.serial
                    )));
                }
                let holder = match lease {
                    Some(id) => store::lease(c, id)?.map(|l| l.id),
                    None => None,
                };
                for spec in &specs {
                    store::set_emulator_ready(c, spec.idx, holder.is_none().then_some(now))?;
                    if let Some(id) = holder {
                        store::insert_lease_device(c, id, &emulator_device(&spec.serial))?;
                    }
                }
                Ok(Ok(()))
            })?;
            if handed.is_ok() {
                for spec in &specs {
                    if let Err(why) = android::emulators().booted(&spec.avd) {
                        eprintln!("gantry: lab: {why}");
                    }
                    let _ = AdbCli.shell(&spec.serial, "input keyevent 82");
                }
            }
            lab.notify_waiters();
            Ok(handed)
        })
        .await;
        match done {
            Ok(handed) => handed,
            Err(body) => Err(body.message),
        }
    }

    /// Discards the emulators in `booting`, whose boots began and won't finish ([`Lab::discard`]),
    /// and forgets those in `unstarted`, whose units never started and whose snapshots stay. Where
    /// the one of `replaced` that was to make way may still run, it is in the store again as it was.
    async fn forget(
        self: &Arc<Self>,
        booting: Vec<EmulatorSpec>,
        unstarted: Vec<EmulatorSpec>,
        replaced: Vec<store::EmulatorRow>,
    ) {
        if booting.is_empty() && unstarted.is_empty() {
            return;
        }
        let lab = Arc::clone(self);
        let _ = blocking(move || {
            for spec in &booting {
                let underway = lab.boots.begin(vec![spec.idx]);
                lab.discard(spec.idx, &spec.avd, underway);
            }
            for spec in &unstarted {
                let was = replaced
                    .iter()
                    .find(|row| row.idx == spec.idx)
                    .filter(|_| android::emulators().unit_active(&spec.unit) != Some(false));
                lab.write(|c, _| match was {
                    Some(row) => store::put_back_emulator(c, row),
                    None => store::delete_emulator(c, spec.idx, "booting"),
                })?;
            }
            lab.notify_waiters();
            Ok(())
        })
        .await;
    }

    /// Stops the emulator at `idx`, which runs AVD `avd` and whose boot began and won't finish,
    /// without saving a snapshot, then forgets it ([`SystemdEmulators::discard`]). While its unit
    /// runs on after a discard that failed, or the store can't forget it, its row stays booting, so
    /// no grant starts that unit again, and a thread tries again every [`DISCARD_RETRY`] until it is
    /// forgotten (#309). `underway` is this discard, over once it is. Blocks.
    fn discard(self: &Arc<Self>, idx: u32, avd: &str, underway: boots::Underway) {
        let (unit, avd) = (unit_name(idx), avd.to_owned());
        let forgotten = move |lab: &Lab| {
            // Done with the unit: the discard finished, or the unit ended though the snapshot
            // stays, which the AVD's mark keeps its next start from loading.
            if let Err(why) = android::emulators().discard(&unit, &avd) {
                eprintln!("gantry: lab: {why}");
                if android::emulators().unit_active(&unit) != Some(false) {
                    return false;
                }
            }
            if let Err(e) = lab.write(|c, _| store::delete_emulator(c, idx, "booting")) {
                eprintln!("gantry: lab: cannot forget {unit}: {}", e.message);
                return false;
            }
            lab.notify_waiters();
            true
        };
        if forgotten(self) {
            return;
        }
        let lab = Arc::clone(self);
        keeper::on_thread("lab-discard", move || {
            let _underway = underway;
            loop {
                std::thread::sleep(look_every(DISCARD_RETRY));
                if forgotten(&lab) {
                    return;
                }
            }
        });
    }
}

/// Serves one `lab.acquire`: queues it, writes a note each time the reason it waits changes,
/// then the grant or the error. A client that hangs up leaves the queue. A run's acquire is then
/// followed to its end, which lands in the ledger.
pub async fn acquire<W, R, S>(
    lab: Arc<Lab>,
    request: Request,
    writer: &mut W,
    lines: &mut Lines<R>,
    stopping: S,
) where
    W: AsyncWrite + Unpin,
    R: AsyncBufRead + Unpin,
    S: Future<Output = ()>,
{
    let id = Some(request.id);
    let mut p: AcquireParams = match parse(request.params) {
        Ok(p) => p,
        Err(body) => {
            send(writer, id, Outcome::Error(body)).await;
            return;
        }
    };
    if !p.owner.found {
        let _ = writeln!(
            std::io::stderr(),
            "gantry: lab: warning: the devlab call in {} has no claude or codex ancestor; {} owns its lease",
            p.worktree,
            p.owner.label
        );
    }
    if p.own {
        p.lease = None;
    } else if p.lease.is_none() && !p.within.is_empty() {
        let (lab, within) = (Arc::clone(&lab), std::mem::take(&mut p.within));
        // A store that can't be read refuses the request as it queues.
        p.lease = blocking(move || lab.read(|c| store::own_lease_above(c, &within)))
            .await
            .unwrap_or_default();
    }
    let p = Arc::new(p);
    tokio::pin!(stopping);
    let queued = {
        let (lab, p) = (Arc::clone(&lab), Arc::clone(&p));
        blocking(move || enqueue(&lab, &p)).await
    };
    let mut run = p.run.as_ref().map(|_| {
        let (row, kept) = match &queued {
            Ok((_, Some(row))) => (row.clone(), true),
            _ => (fresh_run(&p, 0), false),
        };
        Run {
            lab: Arc::clone(&lab),
            row,
            kept,
        }
    });
    let (waiter, deadline_ms, resumed) = match queued.map(|(queued, _)| queued) {
        Ok(Queued::Waiting {
            id,
            deadline_ms,
            resumed,
        }) => (id, deadline_ms, resumed),
        Ok(Queued::Granted {
            id: waiter,
            granted,
        }) => {
            let _attached = Present(Arc::clone(&lab), waiter);
            // Its grant was never handed over: it is told now, waited until now, for the
            // reason it last waited for. One the store can't say is not told, not told empty.
            let waited = lab
                .write(|c, now| events::wait_event(c, waiter, &asked(&p), true, None, now))
                .map_err(|e| {
                    eprintln!(
                        "gantry: lab: cannot read the wait of request {waiter}: {}; its lab-wait is not written",
                        e.message
                    );
                })
                .ok();
            let place = (waiter, *granted, true);
            deliver(
                &lab,
                writer,
                lines,
                id,
                (place, waited),
                run,
                stopping.as_mut(),
            )
            .await;
            return;
        }
        Err(body) => {
            fail(run.as_ref(), writer, id, body).await;
            return;
        }
    };
    let _attached = Present(Arc::clone(&lab), waiter);
    // A request queued makes no slot, so the stacks have nothing new to show: waiters look again.
    lab.notify_waiters();
    let place = Outcome::Queued(waiter);
    if !send(writer, id, place).await {
        lab.remove_waiter(waiter);
        lose(run.as_ref()).await;
        return;
    }
    // A wait that ran out while the daemon was away takes nothing that came free meanwhile.
    if resumed && deadline_ms.is_some_and(|ms| ms <= now_ms()) {
        lab.give_up(waiter, &p, None);
        let body = ErrorBody {
            code: Exit::Busy.code(),
            message: format!(
                "gave up after {} s: the wait ran out while the daemon restarted",
                js_number(p.wait_sec)
            ),
        };
        fail(run.as_ref(), writer, id, body).await;
        return;
    }
    let now = Instant::now();
    let left = deadline_ms.map_or(LONGEST_WAIT, |ms| {
        Duration::from_millis(u64::try_from(ms.saturating_sub(now_ms())).unwrap_or(0))
    });
    let deadline = now
        .checked_add(left)
        .or_else(|| now.checked_add(LONGEST_WAIT))
        .unwrap_or(now);
    let mut said = String::new();
    let mut first = true;
    loop {
        let mut changed = lab.changed.subscribe();
        let change = *changed.borrow_and_update();
        // A request looks at least once; after that, not once its wait is over. Nor does a
        // look grant once it is over: the phones' probes it waits for end with the wait.
        let tried = if !first && Instant::now() >= deadline {
            Ok(None)
        } else {
            // A look begun before the wait's end grants nothing once it is over, however long
            // its probes took (#63); one begun after it (a wait of 0) has its one look.
            let by = (Instant::now() < deadline).then(|| deadline.into_std());
            let seen = if p.devices.is_some() {
                // A phone its lease holds that just dropped off adb may be back in a moment:
                // the look would give it up for another.
                let asks = Arc::clone(&p);
                let held = lab.devices_of(move |c| serving(c, &asks)).await;
                lab.attached_again(&held, Some(deadline)).await
            } else {
                Vec::new()
            };
            let (lab, p) = (Arc::clone(&lab), Arc::clone(&p));
            blocking(move || {
                // The one look of a request that does not wait has time for a look at a phone.
                let probes_by = deadline.max(Instant::now() + first_probes());
                let probes_by = if first { probes_by } else { deadline };
                let facts = gather(&lab, &p, waiter, seen, probes_by);
                let mut reprobes = 0;
                loop {
                    if !first && Instant::now() >= deadline {
                        return Ok(None);
                    }
                    // A ready probe found too old is made again while the wait lasts, a few
                    // times at most; past that, the phone is not known to be ready.
                    let reprobe = reprobes < REPROBES && Instant::now() < deadline;
                    match try_grant(&lab, &p, waiter, &facts, reprobe, by)? {
                        Err(Refused::Reprobe(wanted)) => {
                            reprobes += 1;
                            lab.refresh_phones(wanted, deadline.into_std());
                        }
                        tried => return Ok(Some(tried)),
                    }
                }
            })
            .await
        };
        first = false;
        let why = match tried {
            // The wait ran out before this look: what the last one found.
            Ok(None) => said.clone(),
            Ok(Some(Ok(taken))) => {
                // Before anyone else hears of the grant, and before the devices are readied.
                if p.run.as_ref().is_some_and(|run| run.each) {
                    send(writer, id, Outcome::Note(SETTLING.to_owned())).await;
                }
                lab.notify();
                lab.watch_owner(&taken.granted.lease);
                let (fresh, previous, schema, ci_booked_mb) = (
                    taken.fresh,
                    taken.granted.previous.clone(),
                    taken.granted.schema.clone(),
                    taken.granted.ci_booked_mb,
                );
                let lease = taken.granted.lease.clone();
                let from = taken.from.clone();
                let waited = Some(taken.waited.clone());
                match settle(&lab, &p, taken, writer, id).await {
                    Ok(lease) => {
                        let granted = Granted {
                            lease,
                            previous,
                            schema,
                            ci_booked_mb,
                        };
                        let place = (waiter, granted, fresh);
                        deliver(
                            &lab,
                            writer,
                            lines,
                            id,
                            (place, waited),
                            run,
                            stopping.as_mut(),
                        )
                        .await;
                    }
                    Err(mut body) => {
                        // An emulator that would not boot (exit 77), or a device of a fresh lease
                        // gone before its prep (exit 76), gives the lease back before its caller
                        // hears so: it can ask `devlab env` at once and find none. Any other
                        // failure keeps the lease, and only a caller that never hears of a fresh
                        // one loses it.
                        let mut given_back = false;
                        if body.code == Exit::Emulator.code()
                            || (fresh && body.code == Exit::DeviceLost.code())
                        {
                            match lab.give_back(waiter, lease.id, from.as_ref()) {
                                Ok(()) => given_back = true,
                                // Not the exit it failed with: the lease is still held.
                                Err(why) => {
                                    body = ErrorBody {
                                        code: why.code,
                                        message: format!(
                                            "{}; lease {} is still held ({}): run devlab release",
                                            body.message, lease.id, why.message
                                        ),
                                    };
                                }
                            }
                        }
                        let outcome = Outcome::Error(body);
                        let answered = send(writer, id, outcome).await;
                        if !given_back {
                            let _ = lab.settle(waiter, (!answered && fresh).then_some(&lease));
                        }
                        if let Some(mut run) = run {
                            if answered {
                                run.granted((!given_back).then_some(&lease)).await;
                                run.follow(writer, lines, None, stopping.as_mut()).await;
                            } else {
                                run.granted(None).await;
                                run.record(End::Lost.outcome(), Phase::Queued.word()).await;
                            }
                        }
                    }
                }
                return;
            }
            // A look past the wait says what the last one found, if one did.
            Ok(Some(Err(Refused::Late))) if !said.is_empty() => said.clone(),
            Ok(Some(Err(refused))) => refused.why(),
            Err(body) => {
                lab.remove_waiter(waiter);
                fail(run.as_ref(), writer, id, body).await;
                return;
            }
        };
        lab.looked(waiter, change, &why);
        if Instant::now() >= deadline {
            lab.give_up(waiter, &p, Some(&why));
            let body = ErrorBody {
                code: Exit::Busy.code(),
                message: format!("gave up after {} s: {why}", js_number(p.wait_sec)),
            };
            fail(run.as_ref(), writer, id, body).await;
            return;
        }
        if why != said {
            let note = Outcome::Note(format!("waiting: {why}"));
            if !send(writer, id, note).await {
                lab.remove_waiter(waiter);
                lose(run.as_ref()).await;
                return;
            }
            said = why;
        }
        tokio::select! {
            _ = changed.changed() => {}
            () = tokio::time::sleep(recheck()) => {}
            () = tokio::time::sleep_until(deadline) => {}
            // The daemon is stopping: the place, and a run's, stay for its caller to ask the
            // next daemon for.
            () = stopping.as_mut() => return,
            line = lines.next_line() => {
                let Ok(Some(line)) = line else {
                    lab.remove_waiter(waiter);
                    lose(run.as_ref()).await;
                    return;
                };
                if let Some(run) = &mut run
                    && let Some(end) = run_end(&line)
                {
                    lab.remove_waiter(waiter);
                    run.record(end.outcome, &end.phase).await;
                    let body = ErrorBody {
                        code: Exit::Precondition.code(),
                        message: "the run was stopped while queued".to_owned(),
                    };
                    send(writer, id, Outcome::Error(body)).await;
                    return;
                }
            }
        }
    }
}

/// How a grant's caller took it.
enum Receipt {
    /// The caller has it; `then`, the line of a run that said so by starting or ending.
    Received { then: Option<String> },
    /// The caller never had it, and a fresh lease went back; `end`, a run's, if it said one.
    Gone { end: Option<RunEnd> },
    /// The daemon stopped first: the grant, and a run's, stay for the caller to ask for again.
    Stopping,
}

/// Answers a grant and, for a run, follows the run to its end.
async fn deliver<W, R, S>(
    lab: &Lab,
    writer: &mut W,
    lines: &mut Lines<R>,
    id: Option<u64>,
    ((waiter, granted, fresh), waited): ((i64, Granted, bool), Option<Fields>),
    run: Option<Run>,
    mut stopping: Pin<&mut S>,
) where
    W: AsyncWrite + Unpin,
    R: AsyncBufRead + Unpin,
    S: Future<Output = ()>,
{
    let lease = granted.lease.clone();
    let receipt = answer(
        lab,
        writer,
        lines,
        id,
        (waiter, granted, fresh),
        &mut stopping,
    )
    .await;
    // The caller has its grant: only now was the request granted.
    if let (Receipt::Received { .. }, Some(waited)) = (&receipt, waited) {
        lab.log("lab-wait", waited);
    }
    let Some(mut run) = run else { return };
    match receipt {
        Receipt::Received { then } => {
            run.granted(Some(&lease)).await;
            run.follow(writer, lines, then, stopping).await;
        }
        Receipt::Gone { end: Some(end) } => {
            run.granted(None).await;
            run.record(end.outcome, &end.phase).await;
        }
        Receipt::Gone { end: None } => {
            run.granted(None).await;
            run.record(End::Lost.outcome(), Phase::Queued.word()).await;
        }
        Receipt::Stopping => {}
    }
}

/// Sends the grant, then lets the waiter go once the caller says it has it ([`RECEIVED`]), and
/// confirms. A run says so by starting or ending too, unless it ended while still queued. A
/// caller gone before it says so never learns of a `fresh` lease: it is given back. Until the
/// waiter goes, a daemon that restarts hands its caller the same grant.
async fn answer<W, R, S>(
    lab: &Lab,
    writer: &mut W,
    lines: &mut Lines<R>,
    id: Option<u64>,
    (waiter, granted, fresh): (i64, Granted, bool),
    stopping: &mut Pin<&mut S>,
) -> Receipt
where
    W: AsyncWrite + Unpin,
    R: AsyncBufRead + Unpin,
    S: Future<Output = ()>,
{
    let lease = granted.lease.clone();
    let give_back = |end| {
        let _ = lab.settle(waiter, fresh.then_some(&lease));
        Receipt::Gone { end }
    };
    let value = serde_json::to_value(granted).unwrap_or(Value::Null);
    let sent = send(writer, id, Outcome::Result(value)).await;
    if !sent {
        return give_back(None);
    }
    let next = tokio::select! {
        next = tokio::time::timeout(RECEIVED_TIMEOUT, lines.next_line()) => next,
        () = stopping.as_mut() => return Receipt::Stopping,
    };
    let Ok(Ok(Some(line))) = next else {
        return give_back(None);
    };
    match serde_json::from_str::<Request>(&line) {
        Ok(said) if said.method == RECEIVED => {
            let outcome = match lab.settle(waiter, None) {
                Ok(()) => Outcome::Result(Value::Bool(true)),
                Err(body) => Outcome::Error(body),
            };
            send(writer, Some(said.id), outcome).await;
            Receipt::Received { then: None }
        }
        _ => match run_end(&line) {
            Some(end) if end.phase == Phase::Queued.word() => give_back(Some(end)),
            _ => {
                let _ = lab.settle(waiter, None);
                Receipt::Received { then: Some(line) }
            }
        },
    }
}

/// A run's end, if `line` is one.
fn run_end(line: &str) -> Option<RunEnd> {
    let request: Request = serde_json::from_str(line).ok()?;
    (request.method == RUN_END)
        .then(|| serde_json::from_value(request.params).ok())
        .flatten()
}

/// The devices lease `lease` holds, as `<kind> <serial>`, when it used none of them through adb: no
/// call is on record and no connection of its adb proxy uses one now.
fn never_used(lab: &Lab, c: &Connection, lease: i64) -> rusqlite::Result<Vec<String>> {
    let Some(held) = store::lease(c, lease)? else {
        return Ok(Vec::new());
    };
    let used = activity::adb_uses(c)?.keys().any(|(id, _)| *id == lease)
        || !lab.proxied(std::slice::from_ref(&held)).is_empty();
    if used {
        return Ok(Vec::new());
    }
    Ok(held
        .devices
        .iter()
        .map(|d| format!("{} {}", d.kind, d.serial))
        .collect())
}

/// A `devlab run` the daemon follows, from its acquire to its end, across daemon restarts:
/// the store keeps it (`kept`) until its end is recorded.
struct Run {
    lab: Arc<Lab>,
    row: RunRow,
    kept: bool,
}

impl Run {
    /// The run has had its grant: `lease`, or none when it was given back.
    async fn granted(&mut self, lease: Option<&Lease>) {
        self.row.granted_ms.get_or_insert_with(now_ms);
        self.row.lease = lease.map(|lease| lease.id);
        self.row.slot = lease.and_then(|lease| lease.slot);
        if let (true, Some(lease)) = (self.kept, self.row.lease) {
            let (lab, id, ms, slot) = (
                Arc::clone(&self.lab),
                self.row.id,
                self.row.granted_ms.unwrap_or_default(),
                self.row.slot,
            );
            let _ = blocking(move || lab.write(|c, _| store::run_granted(c, id, ms, lease, slot)))
                .await;
        }
    }

    /// Reads the run's connection after the grant, from its line `first` if it was read
    /// already: its start, then its end, which is answered once recorded, or the connection
    /// closing without one, which is a lost run. A daemon that stops leaves the run to the next
    /// one, which the run asks to follow it ([`RUN_RESUME`](super::wire::RUN_RESUME)).
    async fn follow<W, R, S>(
        &mut self,
        writer: &mut W,
        lines: &mut Lines<R>,
        first: Option<String>,
        stopping: S,
    ) where
        W: AsyncWrite + Unpin,
        R: AsyncBufRead + Unpin,
        S: Future<Output = ()>,
    {
        tokio::pin!(stopping);
        let mut first = first;
        // A signal stopped devlab while its command runs: the run's end, should the connection
        // close before devlab says the command is gone.
        let mut stopped: Option<RunEnd> = None;
        loop {
            let line = match first.take() {
                Some(line) => line,
                None => tokio::select! {
                    line = lines.next_line() => match line {
                        Ok(Some(line)) => line,
                        _ => {
                            if let Some(end) = stopped {
                                self.record(end.outcome, &end.phase).await;
                                return;
                            }
                            let phase = if self.row.started_ms.is_some() {
                                Phase::Running
                            } else {
                                Phase::Queued
                            };
                            self.record(End::Lost.outcome(), phase.word()).await;
                            return;
                        }
                    },
                    () = &mut stopping => return,
                },
            };
            let Ok(request) = serde_json::from_str::<Request>(&line) else {
                continue;
            };
            if let Some(end) = run_end(&line) {
                let unused = self.record(end.outcome, &end.phase).await;
                if request.id == RUN_END_ID {
                    let ended = RunEnded { unused };
                    let done = Outcome::Result(serde_json::to_value(ended).unwrap_or_default());
                    send(writer, Some(request.id), done).await;
                }
                return;
            }
            if request.method == RUN_STOPPING {
                stopped = serde_json::from_value(request.params).ok().or(stopped);
                continue;
            }
            if request.method == RUN_START && self.row.started_ms.is_none() {
                let ms = now_ms();
                self.row.started_ms = Some(ms);
                if self.kept {
                    let (lab, id) = (Arc::clone(&self.lab), self.row.id);
                    let _ = blocking(move || lab.write(|c, _| store::run_started(c, id, ms))).await;
                }
            }
        }
    }

    /// Writes the run's `lab-run` event, unless another took the run out of the store first. The
    /// devices of the lease that ended with it, when the run used none of them through adb.
    async fn record(&self, outcome: String, phase: &str) -> Vec<String> {
        let mut unused = Vec::new();
        if self.kept {
            let (lab, id) = (Arc::clone(&self.lab), self.row.id);
            let taken = blocking(move || {
                lab.write(|c, now| {
                    let Some(run) = store::take_run(c, id)? else {
                        return Ok(None);
                    };
                    let mut unused = Vec::new();
                    if let Some(lease) = run.lease {
                        store::touch(c, lease, now)?;
                        unused = never_used(&lab, c, lease)?;
                    }
                    let ended = store::end_run_lease(c, id, now)?;
                    let cleanup = lab.cleanups.begin(&ended);
                    Ok(Some((unused, ended, cleanup)))
                })
            })
            .await;
            match taken {
                Ok(None) => return unused,
                // A run's end frees its lease's devices for the keeper's next look, or ends the
                // lease it made.
                Ok(Some((left, ended, cleanup))) => {
                    self.lab.notify();
                    if let Some(ended) = ended {
                        unused = left;
                        keeper::take_back_reverses_on_thread(
                            self.lab.attached.borrow().shown.clone(),
                            vec![ended],
                            keeper::Power::Restore,
                            cleanup,
                        );
                    }
                }
                Err(_) => {}
            }
        }
        let (lab, fields) = (Arc::clone(&self.lab), run_fields(&self.row, outcome, phase));
        let _ = tokio::task::spawn_blocking(move || lab.log("lab-run", fields)).await;
        unused
    }
}

/// Picks up a run ([`RUN_RESUME`](super::wire::RUN_RESUME)) whose daemon went away, and follows it to its end.
pub async fn resume_run<W, R, S>(
    lab: Arc<Lab>,
    request: Request,
    writer: &mut W,
    lines: &mut Lines<R>,
    stopping: S,
) where
    W: AsyncWrite + Unpin,
    R: AsyncBufRead + Unpin,
    S: Future<Output = ()>,
{
    let id = Some(request.id);
    let found = match parse::<RunResume>(request.params) {
        Ok(p) => {
            let lab = Arc::clone(&lab);
            blocking(move || {
                lab.write(|c, _| {
                    let run = store::run_of(c, &p.client)?;
                    Ok(run.filter(|run| lab.callers().insert(run.id)))
                })
            })
            .await
        }
        Err(body) => Err(body),
    };
    let found = found.and_then(|row| {
        row.ok_or_else(|| ErrorBody {
            code: Exit::Precondition.code(),
            message: "no run of this devlab for the daemon to follow".to_owned(),
        })
    });
    let row = match found {
        Ok(row) => row,
        Err(body) => {
            let outcome = Outcome::Error(body);
            send(writer, id, outcome).await;
            return;
        }
    };
    let _attached = Present(Arc::clone(&lab), row.id);
    let followed = Outcome::Result(Value::Bool(true));
    if !send(writer, id, followed).await {
        return;
    }
    let mut run = Run {
        lab,
        row,
        kept: true,
    };
    run.follow(writer, lines, None, stopping).await;
}

/// The `lab-run` event of `run`, ended with `outcome` in `phase`.
fn run_fields(run: &RunRow, outcome: String, phase: &str) -> Fields {
    let now = now_ms();
    let secs = |since: i64| u64::try_from(now.saturating_sub(since) / 1000).unwrap_or(0);
    let mut fields = Fields::new();
    fields.insert("worktree".to_owned(), run.worktree.clone().into());
    if let Some(lease) = run.lease {
        fields.insert("lease".to_owned(), lease.into());
        if let Some(slot) = run.slot {
            fields.insert("slot".to_owned(), slot.into());
        }
    }
    fields.insert("command".to_owned(), run.command.clone().into());
    let queued_until = run.granted_ms.unwrap_or(now);
    fields.insert(
        "queue_s".to_owned(),
        u64::try_from(queued_until.saturating_sub(run.queued_ms) / 1000)
            .unwrap_or(0)
            .into(),
    );
    fields.insert("run_s".to_owned(), run.started_ms.map_or(0, secs).into());
    fields.insert("outcome".to_owned(), outcome.into());
    fields.insert("phase".to_owned(), phase.into());
    if let Some(session) = &run.session {
        fields.insert("session".to_owned(), session.clone().into());
    }
    fields
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Answer<T> + Send + 'static,
) -> Answer<T> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|e| Err(failed(&e)))
}

/// Refuses request `id` with `body`, once its run, if it has one, is on record as ended by it.
async fn fail<W: AsyncWrite + Unpin>(
    run: Option<&Run>,
    writer: &mut W,
    id: Option<u64>,
    body: ErrorBody,
) {
    if let Some(run) = run {
        run.record(End::Exit(body.code).outcome(), Phase::Queued.word())
            .await;
    }
    send(writer, id, Outcome::Error(body)).await;
}

/// Records the run of a caller that went away while it queued, if it has one.
async fn lose(run: Option<&Run>) {
    if let Some(run) = run {
        run.record(End::Lost.outcome(), Phase::Queued.word()).await;
    }
}

/// Milliseconds since the epoch, on the lab's wall clock ([`crate::clock::lab_now_ms`]).
pub(super) fn now_ms() -> i64 {
    crate::clock::lab_now_ms()
}

/// Seconds since the epoch, on the lab's wall clock.
pub fn now() -> i64 {
    now_ms().div_euclid(1000)
}
