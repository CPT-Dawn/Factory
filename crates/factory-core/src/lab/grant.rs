//! Whether one acquire request is served now: the queue, the per-owner cap and the slot layout
//! put together over one picture of the board.

use std::collections::{BTreeMap, BTreeSet};

use super::devices::Mode;
use super::queue::{
    Counts, DeviceNeed, Holding, MemoryClaim, QueueEntry, held_by, live_queue, past_slot_cap,
    phones_held_by, queue_turn,
};
use super::slots::{SlotView, pick_slot};
use crate::admission::admits;

/// The project a request asks a slot of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectAsk {
    pub name: String,
    pub max_slots: u32,
    /// The per-owner cap on this machine.
    pub cap: u32,
    /// Whether the project runs a local stack.
    pub has_stack: bool,
    /// The learned need of a stack of the project (ADR 0006), when the request starts one: a
    /// slot whose stack is down is granted only while room less it stays at or above the host
    /// floor.
    pub stack_need_mb: Option<i64>,
}

/// A `devlab job` that asks for its memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobAsk {
    pub name: String,
    /// The learned need of the jobs of its name in its repo (ADR 0009).
    pub need_mb: i64,
}

/// One acquire request, or a job's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    /// Its entry in the queue.
    pub waiter: i64,
    pub project: Option<ProjectAsk>,
    /// The slot of the lease this worktree and owner already hold, when they hold one: it asks
    /// for no new slot.
    pub existing: Option<Option<u32>>,
    /// The devices it asks for; none for no device.
    pub devices: Option<DeviceNeed>,
    /// The phones its owner may ever hold: its cap with no other owner waiting for one.
    pub most_phones: u32,
    /// Why the devices it asks for are not to be had now, when they are not: it waits once its
    /// turn in the queue comes, before any slot is looked at.
    pub devices_wait: Option<String>,
    /// It redeems a reservation and asks for no device: the slot is its own already, so it takes no
    /// turn in the queue.
    pub redeems: bool,
    /// Free phones serve it: it then waits for no waiter that can take only an emulator.
    pub on_phones: bool,
    /// The phones it would take are owed to earlier requests that wait for memory alone
    /// ([`super::queue::owed`]): it then waits behind those.
    pub takes_owed: bool,
    /// The job it asks memory for: it then asks for no project, device or lease.
    pub job: Option<JobAsk>,
}

impl Ask {
    /// Whether the stack of the slot its lease holds runs.
    fn stack_running(&self, board: &Board) -> bool {
        self.existing
            .flatten()
            .and_then(|slot| board.slots.get(slot as usize))
            .is_some_and(|view| view.stack_running)
    }

    /// What the lease it holds lacks of what it asks for, in words: nothing when the lease covers
    /// it. None when it holds no lease.
    pub fn lacks(&self, board: &Board) -> Option<Vec<String>> {
        let slot = self.existing?;
        let mut lacks = Vec::new();
        if let Some(d) = self.devices.filter(|d| d.lacks > 0) {
            let kind = match d.mode {
                Mode::Phone => "phone",
                Mode::Emulator => "emulator",
                Mode::Any => "device",
            };
            let plural = if d.lacks == 1 { "" } else { "s" };
            lacks.push(format!("{} {kind}{plural}", d.lacks));
        }
        if let Some(project) = &self.project {
            if slot.is_none() {
                lacks.push("a stack slot".to_owned());
            } else if project.stack_need_mb.is_some() && !self.stack_running(board) {
                lacks.push("a running stack".to_owned());
            }
        }
        Some(lacks)
    }

    /// What it claims of the memory: a stack that runs already takes nothing more, and the
    /// devices it lacks may take an emulator unless phones serve it.
    pub fn memory(&self, board: &Board) -> MemoryClaim {
        let stack = !self.stack_running(board)
            && self
                .project
                .as_ref()
                .is_some_and(|p| p.stack_need_mb.is_some());
        let emulator = !self.on_phones
            && self
                .devices
                .is_some_and(|d| d.lacks > 0 && d.mode != Mode::Phone);
        match (&self.job, stack || emulator) {
            (Some(_), _) => MemoryClaim::Job,
            (None, true) => MemoryClaim::Part,
            (None, false) => MemoryClaim::None,
        }
    }

    /// The `slots` of its project left to it once it has passed the requests before it in `queue`
    /// that wait for memory alone (#374); none when it may not pass them. It must ask for phones,
    /// claim no memory, and leave them the phones and the slots they ask for.
    fn passing(
        &self,
        board: &Board,
        queue: &[QueueEntry],
        slots: &[SlotView],
        counts: &Counts<'_>,
    ) -> Option<Vec<SlotView>> {
        if self.devices.is_none() || self.takes_owed || self.memory(board) != MemoryClaim::None {
            return None;
        }
        let mut left = slots.to_vec();
        let (Some(project), None) = (&self.project, self.existing) else {
            return Some(left);
        };
        let take = |slots: &[SlotView]| {
            pick_slot(
                &project.name,
                slots,
                &board.listening,
                project.has_stack,
                None,
            )
            .ok()
        };
        let mut owed: BTreeMap<&str, u32> = BTreeMap::new();
        for e in queue
            .iter()
            .take_while(|e| e.id != self.waiter)
            .filter(|e| e.waits_for_memory_alone() && e.takes_slot_of(&project.name))
        {
            let owed = owed.entry(&e.owner).or_default();
            let held = (counts.slots)(&e.owner, &project.name) + *owed;
            if e.cap.is_some_and(|cap| held >= cap) {
                continue;
            }
            *owed += 1;
            let theirs: Vec<SlotView> = left
                .iter()
                .map(|view| SlotView {
                    last_is_mine: false,
                    ..view.clone()
                })
                .collect();
            left[take(&theirs)? as usize].held = true;
        }
        let mine = queue.iter().find(|e| e.id == self.waiter)?;
        let own = owed.get(mine.owner.as_str()).copied().unwrap_or(0);
        if own > 0 && (counts.slots)(&mine.owner, &project.name) + own >= project.cap {
            return None;
        }
        take(&left).map(|_| left)
    }
}

/// The board as the request sees it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Board {
    pub leases: Vec<Holding>,
    /// Every waiter, oldest first, the asker among them.
    pub queue: Vec<QueueEntry>,
    /// The asker's project's slots by index, as far as they are known. A slot is held when a
    /// lease in `leases` holds it, or when its view says so (its stack is still stopping).
    pub slots: Vec<SlotView>,
    /// TCP ports something listens on.
    pub listening: BTreeSet<u32>,
    /// Room for one more claim ([`crate::lab::room::Room::free_mb`]): the memory available less
    /// the CI booking, the stacks granted that don't run yet, the emulators still booting and what
    /// the running jobs have yet to take.
    pub room_mb: i64,
    /// The host floor room less a claim's need must stay at or above.
    pub floor_mb: i64,
    /// The CI headroom already taken from `room_mb`, in MB, to explain a wait.
    pub ci_headroom_mb: i64,
    /// Who runs a job now, by owner and worktree: see [`inside`].
    pub job_callers: BTreeSet<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Served: the slot it holds, and whether that is a new lease.
    Grant { slot: Option<u32>, new: bool },
    /// Not yet, and why.
    Wait(String),
    /// Never: it asks for more than its owner may ever hold. Why.
    Refuse(String),
}

/// The cap a request is held to: none when its lease exists, so it asks for no new slot.
pub fn request_cap(project: Option<&ProjectAsk>, existing: bool) -> Option<u32> {
    if existing {
        None
    } else {
        project.map(|p| p.cap)
    }
}

/// Why `what` (`to start a stack`) is too big for room `room_mb`, which must be at least
/// `at_least` for it.
fn too_little(what: &str, room_mb: i64, at_least: i64, ci_headroom_mb: i64) -> String {
    format!(
        "too little memory {what} ({room_mb} MB free, need {at_least}){}",
        crate::lab::memory::after_ci(ci_headroom_mb)
    )
}

const FOR_A_STACK: &str = "to start a stack";

/// Why the stack of a slot already held (a lease's, or a reservation's being redeemed) can't
/// start on room `room_mb` (#226), or none: a stack `running` takes nothing more, and one that is
/// not waits while room, which already holds its need as promised, is below the floor.
fn held_stack_wait(
    running: bool,
    room_mb: i64,
    floor_mb: i64,
    ci_headroom_mb: i64,
) -> Option<String> {
    let at_least = floor_mb.max(0);
    (!running && room_mb < at_least)
        .then(|| too_little(FOR_A_STACK, room_mb, at_least, ci_headroom_mb))
}

/// Whether `ask`, queued as `mine`, may come from inside what its caller holds: a job from a
/// command of the caller's lease, or a lease from its job. What it holds ends only after the
/// request does, so the request waits behind none that may wait for that memory.
fn inside(ask: &Ask, mine: &QueueEntry, board: &Board) -> bool {
    if ask.job.is_some() {
        board
            .leases
            .iter()
            .any(|l| l.owner == mine.owner && l.worktree == mine.worktree)
    } else {
        board
            .job_callers
            .contains(&(mine.owner.clone(), mine.worktree.clone()))
    }
}

/// The slots of `project` as the board has them. A slot is held by a lease on it, or while its stack
/// is still being stopped.
fn project_slots(project: &ProjectAsk, board: &Board) -> Vec<SlotView> {
    let taken: BTreeSet<u32> = board
        .leases
        .iter()
        .filter(|l| l.project.as_deref() == Some(&project.name))
        .filter_map(|l| l.slot)
        .collect();
    (0..project.max_slots)
        .map(|slot| {
            let view = board.slots.get(slot as usize).cloned().unwrap_or_default();
            SlotView {
                held: view.held || taken.contains(&slot),
                ..view
            }
        })
        .collect()
}

/// Serves `ask` now, or says why it waits. `now` is seconds since the epoch.
pub fn decide(ask: &Ask, board: &Board, now: i64) -> Decision {
    if let Some(d) = &ask.devices
        && d.mode == Mode::Phone
        && d.want > ask.most_phones
    {
        return Decision::Refuse(format!(
            "asks for {} phones; one owner may hold at most {} (maxDevicesPerOwner)",
            d.want, ask.most_phones
        ));
    }
    // Every entry is read live: one a lease serves by now asks for no new slot, the asker's
    // own entry as the request itself sees it.
    let mut queue: Vec<QueueEntry> = live_queue(&board.queue, &board.leases)
        .into_iter()
        .map(|e| {
            if e.id != ask.waiter {
                return e;
            }
            let mut mine = QueueEntry {
                project: ask.project.as_ref().map(|p| p.name.clone()),
                cap: request_cap(ask.project.as_ref(), ask.existing.is_some()),
                max_slots: ask.project.as_ref().map_or(0, |p| p.max_slots),
                devices: ask.devices.map(|d| DeviceNeed {
                    mode: if ask.on_phones { Mode::Phone } else { d.mode },
                    ..d
                }),
                memory: ask.memory(board),
                ..e
            };
            if past_slot_cap(&mine) {
                mine.cap = None;
            }
            mine
        })
        .collect();
    if queue
        .iter()
        .any(|e| e.id == ask.waiter && inside(ask, e, board))
    {
        queue.retain(|e| e.id == ask.waiter || e.memory == MemoryClaim::None);
    }
    let (slots, phones) = (held_by(&board.leases), phones_held_by(&board.leases));
    let counts = Counts {
        slots: &slots,
        phones: &phones,
    };
    let mut slots = ask
        .project
        .as_ref()
        .map_or_else(Vec::new, |project| project_slots(project, board));
    if let Some(left) = ask.passing(board, &queue, &slots, &counts) {
        queue.retain(|e| e.id == ask.waiter || !e.waits_for_memory_alone());
        slots = left;
    }
    // One its lease covers takes nothing that a waiter could wait for, so it takes no turn.
    let covered = ask.lacks(board).is_some_and(|lacks| lacks.is_empty());
    if !ask.redeems
        && !covered
        && let Some(why) = queue_turn(&queue, ask.waiter, &counts, now)
    {
        return Decision::Wait(why);
    }
    if let Some(job) = &ask.job
        && !admits(board.room_mb, job.need_mb, board.floor_mb)
    {
        return Decision::Wait(too_little(
            &format!("for job {}", job.name),
            board.room_mb,
            job.need_mb.saturating_add(board.floor_mb),
            board.ci_headroom_mb,
        ));
    }
    if let Some(why) = &ask.devices_wait {
        return Decision::Wait(why.clone());
    }
    if let Some(slot) = ask.existing {
        // A slot already held, asked for its stack, starts it on room as a new one does (#226).
        if ask
            .project
            .as_ref()
            .is_some_and(|p| p.stack_need_mb.is_some())
            && let Some(why) = held_stack_wait(
                ask.stack_running(board),
                board.room_mb,
                board.floor_mb,
                board.ci_headroom_mb,
            )
        {
            return Decision::Wait(why);
        }
        return Decision::Grant { slot, new: false };
    }
    let Some(project) = &ask.project else {
        return Decision::Grant {
            slot: None,
            new: true,
        };
    };
    let short = |need: i64| {
        too_little(
            FOR_A_STACK,
            board.room_mb,
            need.saturating_add(board.floor_mb),
            board.ci_headroom_mb,
        )
    };
    // While room is below zero no stack is granted, not even a slot whose stack runs (#226).
    if let Some(need) = project.stack_need_mb
        && board.room_mb < 0
    {
        return Decision::Wait(short(need));
    }
    let starved = project
        .stack_need_mb
        .filter(|need| !admits(board.room_mb, *need, board.floor_mb))
        .map(short);
    match pick_slot(
        &project.name,
        &slots,
        &board.listening,
        project.has_stack,
        starved.as_deref(),
    ) {
        Ok(slot) => Decision::Grant {
            slot: Some(slot),
            new: true,
        },
        Err(why) => Decision::Wait(why),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lab::config::slot_cap;
    use crate::lab::devices::Mode;
    use crate::lab::queue::{WaitsFor, phones_contested, waiter_capped};
    use proptest::prelude::*;

    const PROJECT: &str = "demo";
    const OWNERS: usize = 3;
    const WORKTREES: usize = 4;

    fn owner(o: usize) -> String {
        format!("{o}:start")
    }

    fn port(slot: u32) -> u32 {
        27000 + slot * 100
    }

    fn entry(id: i64, o: usize, wt: usize, cap: u32, max_slots: u32) -> QueueEntry {
        QueueEntry {
            id,
            label: format!("claude:{o} @ wt{wt}"),
            created: 0,
            owner: owner(o),
            owner_label: format!("claude:{o}"),
            worktree: format!("wt{wt}"),
            lease: None,
            project: Some(PROJECT.to_owned()),
            cap: Some(cap),
            max_slots,
            devices: None,
            named: None,
            own: false,
            memory: MemoryClaim::None,
            waits_for: None,
            reserved: false,
        }
    }

    /// Owner `o`'s lease from worktree `wt` on `slot`; its id is the slot's.
    fn holding(o: usize, wt: usize, slot: u32) -> Holding {
        Holding {
            id: i64::from(slot) + 1,
            project: Some(PROJECT.to_owned()),
            slot: Some(slot),
            phones: 0,
            worktree: format!("wt{wt}"),
            owner: owner(o),
            owner_label: format!("claude:{o}"),
            own: false,
        }
    }

    fn ask(waiter: i64, max_slots: u32, cap: u32, existing: Option<Option<u32>>) -> Ask {
        Ask {
            waiter,
            project: Some(ProjectAsk {
                name: PROJECT.to_owned(),
                max_slots,
                cap,
                has_stack: false,
                stack_need_mb: None,
            }),
            existing,
            devices: None,
            most_phones: 2,
            devices_wait: None,
            redeems: false,
            on_phones: false,
            takes_owed: false,
            job: None,
        }
    }

    fn board(leases: Vec<Holding>, queue: Vec<QueueEntry>, max_slots: u32) -> Board {
        Board {
            leases,
            queue,
            slots: (0..max_slots)
                .map(|s| SlotView {
                    own_ports: vec![port(s)],
                    ..SlotView::default()
                })
                .collect(),
            listening: BTreeSet::new(),
            room_mb: 0,
            floor_mb: 0,
            ci_headroom_mb: 0,
            job_callers: BTreeSet::new(),
        }
    }

    #[test]
    fn a_stack_start_waits_for_room_when_no_slot_has_its_stack_running() {
        let mut a = ask(1, 2, 2, None);
        if let Some(p) = a.project.as_mut() {
            p.has_stack = true;
            p.stack_need_mb = Some(2048);
        }
        let mut b = board(vec![], vec![entry(1, 0, 0, 1, 2)], 2);
        b.floor_mb = 5120;
        b.room_mb = 3400;
        assert_eq!(
            decide(&a, &b, 0),
            Decision::Wait(
                "too little memory to start a stack (3400 MB free, need 7168)".to_owned()
            )
        );
        // One MB short of room less its need staying at the floor still waits.
        b.room_mb = 7167;
        assert!(matches!(decide(&a, &b, 0), Decision::Wait(_)));
        // Once room is back, or when a slot's stack already runs, it is granted.
        b.room_mb = 7168;
        assert!(matches!(decide(&a, &b, 0), Decision::Grant { .. }));
        // CI's headroom is already taken from the room a wait names.
        b.room_mb = 3400;
        b.ci_headroom_mb = 2048;
        assert_eq!(
            decide(&a, &b, 0),
            Decision::Wait(
                "too little memory to start a stack (3400 MB free, need 7168): too little memory after CI's headroom (2048 MB)".to_owned()
            )
        );
        b.ci_headroom_mb = 0;
        // Room below zero grants no stack, whatever its need and the floor: not even a slot whose
        // stack already runs.
        b.room_mb = -1;
        b.floor_mb = 0;
        if let Some(p) = a.project.as_mut() {
            p.stack_need_mb = Some(0);
        }
        assert!(matches!(decide(&a, &b, 0), Decision::Wait(_)));
        b.slots[1].stack_running = true;
        assert_eq!(
            decide(&a, &b, 0),
            Decision::Wait("too little memory to start a stack (-1 MB free, need 0)".to_owned())
        );
        b.room_mb = 0;
        assert_eq!(
            decide(&a, &b, 0),
            Decision::Grant {
                slot: Some(1),
                new: true
            }
        );
    }

    #[test]
    fn a_held_slot_asked_for_its_stack_waits_on_room_as_a_new_one_does() {
        let mut a = ask(1, 2, 2, None);
        if let Some(p) = a.project.as_mut() {
            p.has_stack = true;
            p.stack_need_mb = Some(1024);
        }
        a.existing = Some(Some(1));
        let mut b = board(vec![], vec![entry(1, 0, 0, 1, 2)], 2);
        b.floor_mb = 2048;
        // Its stack is not up: room already holds its need as promised, and must be at the floor.
        b.room_mb = 2047;
        assert_eq!(
            decide(&a, &b, 0),
            Decision::Wait(
                "too little memory to start a stack (2047 MB free, need 2048)".to_owned()
            )
        );
        b.room_mb = 2048;
        let held = Decision::Grant {
            slot: Some(1),
            new: false,
        };
        assert_eq!(decide(&a, &b, 0), held);
        // Its stack runs, so it holds its memory already: it is granted below zero too.
        b.slots[1].stack_running = true;
        b.room_mb = -1;
        assert_eq!(decide(&a, &b, 0), held);
        // A held slot asked for without its stack claims no memory.
        if let Some(p) = a.project.as_mut() {
            p.stack_need_mb = None;
        }
        b.room_mb = -1;
        assert_eq!(decide(&a, &b, 0), held);
    }

    #[test]
    fn a_request_its_lease_covers_takes_no_turn_and_one_it_does_not_says_what_it_lacks() {
        let queue = vec![entry(1, 1, 1, 1, 2), entry(2, 0, 0, 1, 2)];
        let mut b = board(vec![holding(0, 0, 0)], queue, 2);
        let need = |mode: Mode, want: u32, lacks: u32| {
            Some(DeviceNeed {
                mode,
                want,
                lacks,
                cap: 2,
                short: false,
            })
        };
        let asks = |slot: Option<u32>, devices: Option<DeviceNeed>, stack: bool| {
            let mut a = ask(2, 2, 1, Some(slot));
            a.devices = devices;
            if let Some(p) = a.project.as_mut() {
                p.stack_need_mb = stack.then_some(1024);
            }
            a
        };
        let held = Decision::Grant {
            slot: Some(0),
            new: false,
        };
        let covered = [
            asks(Some(0), None, false),
            asks(Some(0), need(Mode::Phone, 1, 0), false),
        ];
        for a in covered {
            assert_eq!(a.lacks(&b), Some(vec![]), "{a:?}");
            assert_eq!(decide(&a, &b, 0), held, "{a:?}");
        }
        for (a, lacks) in [
            (asks(None, None, false), vec!["a stack slot"]),
            (asks(Some(0), None, true), vec!["a running stack"]),
            (
                asks(Some(0), need(Mode::Phone, 1, 1), false),
                vec!["1 phone"],
            ),
            (
                asks(Some(0), need(Mode::Any, 3, 2), true),
                vec!["2 devices", "a running stack"],
            ),
        ] {
            let lacks = lacks.into_iter().map(str::to_owned).collect();
            assert_eq!(a.lacks(&b), Some(lacks), "{a:?}");
            assert_eq!(
                decide(&a, &b, 0),
                Decision::Wait("queued behind claude:1 @ wt1 (waiting since 0 min)".to_owned()),
                "{a:?}"
            );
        }
        b.slots[0].stack_running = true;
        assert_eq!(decide(&asks(Some(0), None, true), &b, 0), held);
        assert_eq!(ask(2, 2, 1, None).lacks(&b), None);
    }

    /// A job's request at waiter `id`, whose name needs `need_mb`.
    fn job_ask(id: i64, need_mb: i64) -> Ask {
        Ask {
            project: None,
            job: Some(JobAsk {
                name: "build".to_owned(),
                need_mb,
            }),
            ..ask(id, 0, 0, None)
        }
    }

    /// Owner `o`'s job waiting at `id`.
    fn job_entry(id: i64, o: usize) -> QueueEntry {
        QueueEntry {
            project: None,
            cap: None,
            memory: MemoryClaim::Job,
            ..entry(id, o, o, 0, 0)
        }
    }

    #[test]
    fn a_job_waits_until_room_less_its_need_stays_at_the_floor() {
        let mut b = board(vec![], vec![job_entry(1, 0)], 2);
        b.floor_mb = 2048;
        b.room_mb = 6143;
        assert_eq!(
            decide(&job_ask(1, 4096), &b, 0),
            Decision::Wait("too little memory for job build (6143 MB free, need 6144)".to_owned())
        );
        b.room_mb = 6144;
        assert_eq!(decide(&job_ask(1, 4096), &b, 0), NEW);
    }

    #[test]
    fn a_waiting_job_holds_up_a_stack_to_start_and_no_request_that_claims_no_memory() {
        let behind =
            || Decision::Wait("queued behind claude:0 @ wt0 (waiting since 0 min)".to_owned());
        let mut b = board(vec![], vec![job_entry(1, 0), entry(2, 1, 1, 2, 2)], 2);
        b.room_mb = 4096;
        let mut stack = ask(2, 2, 2, None);
        if let Some(p) = stack.project.as_mut() {
            p.has_stack = true;
            p.stack_need_mb = Some(1024);
        }
        assert_eq!(decide(&stack, &b, 0), behind());
        assert!(matches!(
            decide(&ask(2, 2, 2, None), &b, 0),
            Decision::Grant { .. }
        ));
        // The stack of a slot the caller holds runs already: it takes nothing more.
        stack.existing = Some(Some(0));
        assert_eq!(decide(&stack, &b, 0), behind());
        b.slots[0].stack_running = true;
        assert!(matches!(decide(&stack, &b, 0), Decision::Grant { .. }));
        // A phone takes no memory; what may boot an emulator does, unless phones serve it.
        let device = |mode: Mode, on_phones: bool| Ask {
            on_phones,
            ..device_ask(2, Some(need(mode, 1, false)))
        };
        assert_eq!(decide(&device(Mode::Phone, false), &b, 0), NEW);
        assert_eq!(decide(&device(Mode::Any, true), &b, 0), NEW);
        assert_eq!(decide(&device(Mode::Any, false), &b, 0), behind());
        assert_eq!(decide(&device(Mode::Emulator, false), &b, 0), behind());
    }

    /// Owner 0's waiter at 1 for a stack, whose last look found that it waits for `what`.
    fn stack_waiter(what: Option<WaitsFor>) -> QueueEntry {
        QueueEntry {
            memory: MemoryClaim::Part,
            waits_for: what,
            ..entry(1, 0, 0, 2, 2)
        }
    }

    #[test]
    fn a_request_that_claims_no_memory_passes_one_that_waits_for_memory_alone() {
        let phone = Some(need(Mode::Phone, 1, false));
        let goes = |first: QueueEntry, ask: &Ask| {
            let b = board(vec![], vec![first, device_entry(2, 1, ask.devices)], 2);
            decide(ask, &b, 0) == NEW
        };
        let mine = device_ask(2, phone);
        for (what, passes) in [
            (Some(WaitsFor::Memory), true),
            // It waits its turn at the memory, behind a job.
            (Some(WaitsFor::Turn), true),
            (Some(WaitsFor::Slot), false),
            // It has yet to look, or its last look found something unknown.
            (None, false),
        ] {
            assert_eq!(goes(stack_waiter(what), &mine), passes, "{what:?}");
        }
        // One that asks for a phone too is passed when it is left its phone.
        let with_phone = |short: bool| QueueEntry {
            devices: Some(need(Mode::Phone, 1, short)),
            ..stack_waiter(Some(WaitsFor::Memory))
        };
        assert!(goes(with_phone(false), &mine));
        assert!(!goes(with_phone(true), &mine));
        let takes_owed = Ask {
            takes_owed: true,
            ..mine
        };
        assert!(!goes(with_phone(false), &takes_owed));
    }

    /// Every `devlab run` in a repo with a devlab.json takes a slot, with `--stack` or without.
    #[test]
    fn a_phone_request_that_takes_a_slot_leaves_the_ones_it_passes_theirs() {
        let mine = Ask {
            devices: Some(need(Mode::Phone, 1, false)),
            ..ask(3, 3, 2, None)
        };
        let stack = |id: i64, o: usize| QueueEntry {
            id,
            ..QueueEntry {
                memory: MemoryClaim::Part,
                waits_for: Some(WaitsFor::Memory),
                ..entry(id, o, o, 2, 3)
            }
        };
        let gets = |leases: Vec<Holding>, first: &[QueueEntry], o: usize| {
            let queue = [first, &[entry(3, o, 3, 2, 3)]].concat();
            match decide(&mine, &board(leases, queue, 3), 0) {
                Decision::Grant { slot, .. } => slot,
                Decision::Wait(_) | Decision::Refuse(_) => None,
            }
        };
        assert_eq!(gets(vec![], &[stack(1, 0)], 1), Some(1));
        assert_eq!(gets(vec![], &[stack(1, 0), stack(2, 2)], 1), Some(2));
        let one_free = || vec![holding(2, 3, 0), holding(2, 2, 1)];
        assert_eq!(gets(one_free(), &[stack(1, 0)], 1), None);
        // One whose slot is reserved, or whose owner is at its cap, takes none of the free ones.
        let reserved = QueueEntry {
            reserved: true,
            ..stack(1, 0)
        };
        assert_eq!(gets(one_free(), &[reserved], 1), Some(2));
        assert_eq!(gets(one_free(), &[stack(1, 2)], 1), Some(2));
        // Its owner's cap has room for the earlier request's slot or its own, not for both.
        assert_eq!(gets(vec![], &[stack(1, 1)], 1), Some(1));
        assert_eq!(gets(vec![holding(1, 2, 0)], &[stack(1, 1)], 1), None);
    }

    #[test]
    fn a_later_claim_on_memory_or_a_slot_waits_behind_one_that_waits_for_memory() {
        let behind = Decision::Wait(
            "queued behind claude:0 @ wt0 (waiting since 0 min for memory)".to_owned(),
        );
        let phone = Some(need(Mode::Phone, 1, false));
        // The phone request between them, which passes, opens no way for the third.
        let mut b = board(
            vec![],
            vec![
                stack_waiter(Some(WaitsFor::Memory)),
                device_entry(2, 1, phone),
                entry(3, 2, 2, 2, 2),
            ],
            2,
        );
        b.room_mb = 8192;
        let mut stack = ask(3, 2, 2, None);
        if let Some(p) = stack.project.as_mut() {
            p.has_stack = true;
            p.stack_need_mb = Some(1024);
        }
        let emulator = device_ask(3, Some(need(Mode::Emulator, 1, false)));
        let slot = ask(3, 2, 2, None);
        for later in [stack, emulator, job_ask(3, 1024), slot] {
            assert_eq!(decide(&later, &b, 0), behind, "{later:?}");
        }
    }

    /// What the first waiter waits for may be the memory the second one's lease or job holds.
    #[test]
    fn a_request_from_inside_a_lease_or_a_job_waits_behind_none_that_waits_for_memory() {
        let first = |memory: MemoryClaim| QueueEntry {
            memory,
            ..job_entry(1, 0)
        };
        let mut stack = ask(2, 2, 2, None);
        if let Some(p) = stack.project.as_mut() {
            p.has_stack = true;
            p.stack_need_mb = Some(1024);
        }
        for memory in [MemoryClaim::Job, MemoryClaim::Part] {
            let mut b = board(vec![], vec![first(memory), entry(2, 1, 1, 2, 2)], 2);
            b.room_mb = 4096;
            let waits = |ask: &Ask, b: &Board| matches!(decide(ask, b, 0), Decision::Wait(_));
            assert!(waits(&stack, &b) && waits(&job_ask(2, 1024), &b));
            // Another worktree of the owner holds nothing the request is inside of.
            b.job_callers = BTreeSet::from([(owner(1), "wt2".to_owned())]);
            b.leases = vec![holding(1, 2, 0)];
            assert!(waits(&stack, &b) && waits(&job_ask(2, 1024), &b));
            b.job_callers = BTreeSet::from([(owner(1), "wt1".to_owned())]);
            assert!(!waits(&stack, &b));
            b.leases = vec![holding(1, 1, 0)];
            assert!(!waits(&job_ask(2, 1024), &b));
            // Room must still have its need.
            assert!(waits(&job_ask(2, 5000), &b));
        }
    }

    #[test]
    fn the_head_of_the_queue_takes_the_lowest_free_slot() {
        let b = board(vec![holding(0, 0, 0)], vec![entry(1, 1, 1, 1, 2)], 2);
        assert_eq!(
            decide(&ask(1, 2, 1, None), &b, 0),
            Decision::Grant {
                slot: Some(1),
                new: true
            }
        );
    }

    #[test]
    fn a_request_behind_the_head_waits_naming_it() {
        let b = board(vec![], vec![entry(1, 0, 0, 1, 2), entry(2, 1, 1, 1, 2)], 2);
        assert_eq!(
            decide(&ask(2, 2, 1, None), &b, 0),
            Decision::Wait("queued behind claude:0 @ wt0 (waiting since 0 min)".to_owned())
        );
    }

    #[test]
    fn a_reservation_is_redeemed_out_of_turn() {
        let queue = vec![entry(1, 0, 0, 2, 2), entry(2, 1, 1, 2, 2)];
        let b = board(vec![holding(1, 1, 1)], queue, 2);
        let mut a = ask(2, 2, 2, Some(Some(1)));
        if let Some(p) = a.project.as_mut() {
            p.stack_need_mb = Some(0);
        }
        assert!(matches!(decide(&a, &b, 0), Decision::Wait(_)));
        a.redeems = true;
        assert_eq!(
            decide(&a, &b, 0),
            Decision::Grant {
                slot: Some(1),
                new: false
            }
        );
    }

    #[test]
    fn an_owner_at_its_cap_waits_and_steps_aside_for_the_next() {
        let b = board(
            vec![holding(0, 0, 0)],
            vec![entry(1, 0, 1, 1, 2), entry(2, 1, 2, 1, 2)],
            2,
        );
        assert_eq!(
            decide(&ask(1, 2, 1, None), &b, 0),
            Decision::Wait(
                "owner claude:0 already holds 1 of 2 demo stack slots; cap 1 (waits for one of its own leases to end)"
                    .to_owned()
            )
        );
        assert_eq!(
            decide(&ask(2, 2, 1, None), &b, 0),
            Decision::Grant {
                slot: Some(1),
                new: true
            }
        );
    }

    #[test]
    fn a_lease_that_exists_is_served_again_over_the_cap() {
        let b = board(vec![holding(0, 0, 0)], vec![entry(1, 0, 0, 1, 2)], 2);
        assert_eq!(
            decide(&ask(1, 2, 1, Some(Some(0))), &b, 0),
            Decision::Grant {
                slot: Some(0),
                new: false
            }
        );
    }

    #[test]
    fn a_request_its_own_lease_now_serves_keeps_its_place_ahead_of_later_owners() {
        // Owner 0 queued twice from wt0 at cap 1. The first was served with slot 0, so the
        // second asks for no new slot and is the head: owner 1 behind it waits its turn.
        let b = board(
            vec![holding(0, 0, 0)],
            vec![entry(2, 0, 0, 1, 2), entry(3, 1, 1, 1, 2)],
            2,
        );
        assert_eq!(
            decide(&ask(3, 2, 1, None), &b, 0),
            Decision::Wait("queued behind claude:0 @ wt0 (waiting since 0 min)".to_owned())
        );
        assert_eq!(
            decide(&ask(2, 2, 1, Some(Some(0))), &b, 0),
            Decision::Grant {
                slot: Some(0),
                new: false
            }
        );
    }

    #[test]
    fn a_slot_whose_stack_is_still_stopping_is_held_with_no_lease_on_it() {
        let mut b = board(vec![holding(0, 1, 1)], vec![entry(1, 1, 2, 1, 2)], 2);
        b.slots[0].held = true;
        assert_eq!(
            decide(&ask(1, 2, 1, None), &b, 0),
            Decision::Wait("all 2 stack slots of demo are held".to_owned())
        );
    }

    #[test]
    fn every_slot_held_is_a_wait_that_says_so() {
        let b = board(
            vec![holding(0, 0, 0), holding(1, 1, 1)],
            vec![entry(1, 2, 2, 1, 2)],
            2,
        );
        assert_eq!(
            decide(&ask(1, 2, 1, None), &b, 0),
            Decision::Wait("all 2 stack slots of demo are held".to_owned())
        );
    }

    #[test]
    fn a_request_without_a_project_holds_no_slot() {
        let b = board(vec![], vec![entry(1, 0, 0, 1, 2)], 2);
        let no_project = Ask {
            waiter: 1,
            project: None,
            existing: None,
            devices: None,
            most_phones: 2,
            devices_wait: None,
            redeems: false,
            on_phones: false,
            takes_owed: false,
            job: None,
        };
        assert_eq!(
            decide(&no_project, &b, 0),
            Decision::Grant {
                slot: None,
                new: true
            }
        );
    }

    #[test]
    fn devices_to_be_waited_for_hold_a_request_after_its_turn_and_before_its_slot() {
        let b = board(vec![], vec![entry(1, 0, 0, 1, 2)], 2);
        let no_phone = Ask {
            devices_wait: Some("no free phone: 1 phone(s) busy".to_owned()),
            ..ask(1, 2, 1, None)
        };
        assert_eq!(
            decide(&no_phone, &b, 0),
            Decision::Wait("no free phone: 1 phone(s) busy".to_owned())
        );
    }

    fn need(mode: Mode, lacks: u32, short: bool) -> DeviceNeed {
        DeviceNeed {
            mode,
            want: lacks,
            lacks,
            cap: 2,
            short,
        }
    }

    /// Waiter `id` of owner `o` asking for `devices`, with no project.
    fn device_entry(id: i64, o: usize, devices: Option<DeviceNeed>) -> QueueEntry {
        QueueEntry {
            project: None,
            cap: None,
            max_slots: 0,
            devices,
            ..entry(id, o, o, 1, 2)
        }
    }

    fn device_ask(waiter: i64, devices: Option<DeviceNeed>) -> Ask {
        Ask {
            waiter,
            project: None,
            existing: None,
            devices,
            most_phones: 2,
            devices_wait: None,
            redeems: false,
            on_phones: false,
            takes_owed: false,
            job: None,
        }
    }

    const NEW: Decision = Decision::Grant {
        slot: None,
        new: true,
    };

    #[test]
    fn a_phone_waiter_short_of_a_phone_lets_a_waiter_for_no_device_go_first() {
        let phone_waiter = device_entry(1, 0, Some(need(Mode::Phone, 1, true)));
        let b = board(vec![], vec![phone_waiter, entry(2, 1, 1, 1, 2)], 2);
        assert_eq!(
            decide(&ask(2, 2, 1, None), &b, 0),
            Decision::Grant {
                slot: Some(0),
                new: true
            }
        );
    }

    #[test]
    fn a_phone_waiter_short_of_a_phone_lets_an_emulator_waiter_go_first() {
        let phone_waiter = device_entry(1, 0, Some(need(Mode::Phone, 1, true)));
        let emulator = Some(need(Mode::Emulator, 1, false));
        let b = board(vec![], vec![phone_waiter, device_entry(2, 1, emulator)], 2);
        assert_eq!(decide(&device_ask(2, emulator), &b, 0), NEW);
    }

    /// A waiter queued only behind a device-short waiter it competes with waits on those devices
    /// too, though some are free for it: it steps aside for a request that needs none of them.
    #[test]
    fn a_waiter_held_behind_a_device_short_one_steps_aside_too() {
        let phone_waiter = device_entry(1, 0, Some(need(Mode::Phone, 1, true)));
        let any_waiter = device_entry(2, 1, Some(need(Mode::Any, 1, false)));
        let emulator = Some(need(Mode::Emulator, 1, false));
        for (asker, devices) in [(None, None), (Some(Mode::Emulator), emulator)] {
            let b = board(
                vec![],
                vec![
                    phone_waiter.clone(),
                    any_waiter.clone(),
                    device_entry(3, 2, devices),
                ],
                2,
            );
            let expected = match asker {
                // An emulator competes with any device: it keeps its place behind the second.
                Some(_) => {
                    Decision::Wait("queued behind claude:1 @ wt1 (waiting since 0 min)".to_owned())
                }
                None => NEW,
            };
            assert_eq!(
                decide(&device_ask(3, devices), &b, 0),
                expected,
                "{asker:?}"
            );
        }
    }

    #[test]
    fn waiters_for_the_same_devices_keep_their_order() {
        for (short_of, mine) in [
            (Mode::Phone, Mode::Phone),
            (Mode::Phone, Mode::Any),
            (Mode::Any, Mode::Emulator),
        ] {
            let first = device_entry(1, 0, Some(need(short_of, 1, true)));
            let mine = Some(need(mine, 1, false));
            let b = board(vec![], vec![first, device_entry(2, 1, mine)], 2);
            assert_eq!(
                decide(&device_ask(2, mine), &b, 0),
                Decision::Wait("queued behind claude:0 @ wt0 (waiting since 0 min)".to_owned()),
                "{short_of:?} then {mine:?}"
            );
        }
    }

    #[test]
    fn a_device_waiter_not_short_of_devices_keeps_its_place() {
        let first = device_entry(1, 0, Some(need(Mode::Phone, 1, false)));
        let b = board(vec![], vec![first, entry(2, 1, 1, 1, 2)], 2);
        assert_eq!(
            decide(&ask(2, 2, 1, None), &b, 0),
            Decision::Wait("queued behind claude:0 @ wt0 (waiting since 0 min)".to_owned())
        );
    }

    /// Owner `o`'s lease holding `phones` phones, with no slot.
    fn phones_lease(id: i64, o: usize, phones: u32) -> Holding {
        Holding {
            id,
            project: None,
            slot: None,
            phones,
            worktree: format!("wt{id}"),
            owner: owner(o),
            owner_label: format!("claude:{o}"),
            own: false,
        }
    }

    #[test]
    fn an_owner_at_its_device_cap_waits_naming_it_and_steps_aside_for_other_owners() {
        let phone = Some(need(Mode::Phone, 1, false));
        let leases = vec![phones_lease(1, 0, 1), phones_lease(2, 0, 1)];
        let b = board(
            leases,
            vec![device_entry(1, 0, phone), device_entry(2, 1, phone)],
            2,
        );
        assert_eq!(
            decide(&device_ask(1, phone), &b, 0),
            Decision::Wait(
                "owner claude:0 already holds 2 phone(s); 1 more would pass its cap of 2 (maxDevicesPerOwner; waits for one of its own leases to end)"
                    .to_owned()
            )
        );
        assert_eq!(decide(&device_ask(2, phone), &b, 0), NEW);
    }

    #[test]
    fn an_owner_at_its_phone_cap_is_served_emulators_and_any_device() {
        let leases = vec![phones_lease(1, 0, 1), phones_lease(2, 0, 1)];
        for mode in [Mode::Emulator, Mode::Any] {
            let more = Some(need(mode, 1, false));
            let b = board(leases.clone(), vec![device_entry(1, 0, more)], 2);
            assert_eq!(decide(&device_ask(1, more), &b, 0), NEW, "{mode:?}");
        }
    }

    #[test]
    fn a_waiter_for_any_device_at_its_phone_cap_holds_up_no_phone_request() {
        let short_any = Some(need(Mode::Any, 1, true));
        let phone = Some(need(Mode::Phone, 1, false));
        let b = board(
            vec![phones_lease(1, 0, 2)],
            vec![device_entry(1, 0, short_any), device_entry(2, 1, phone)],
            2,
        );
        assert_eq!(decide(&device_ask(2, phone), &b, 0), NEW);
        // It still waits on emulators: a request for one queues behind it.
        let emulator = Some(need(Mode::Emulator, 1, false));
        let b = board(
            vec![phones_lease(1, 0, 2)],
            vec![device_entry(1, 0, short_any), device_entry(2, 1, emulator)],
            2,
        );
        assert_eq!(
            decide(&device_ask(2, emulator), &b, 0),
            Decision::Wait("queued behind claude:0 @ wt0 (waiting since 0 min)".to_owned())
        );
    }

    #[test]
    fn a_top_up_within_what_the_owner_has_left_is_served() {
        let phone = Some(need(Mode::Phone, 1, false));
        let b = board(
            vec![phones_lease(1, 0, 1)],
            vec![device_entry(1, 0, phone)],
            2,
        );
        assert_eq!(decide(&device_ask(1, phone), &b, 0), NEW);
    }

    #[test]
    fn a_request_for_more_phones_than_the_cap_is_refused_whatever_is_free() {
        let three = Some(need(Mode::Phone, 3, false));
        let b = board(vec![], vec![device_entry(1, 0, three)], 2);
        assert_eq!(
            decide(&device_ask(1, three), &b, 0),
            Decision::Refuse(
                "asks for 3 phones; one owner may hold at most 2 (maxDevicesPerOwner)".to_owned()
            )
        );
    }

    #[test]
    fn a_request_past_the_cap_that_another_owner_sets_waits_rather_than_being_refused() {
        // Three phones, one of them left to an owner who waits: the cap is 2 until it is served.
        let three = Some(need(Mode::Phone, 3, false));
        let phone = Some(need(Mode::Phone, 1, false));
        let queue = vec![device_entry(1, 0, three), device_entry(2, 1, phone)];
        let ask = Ask {
            most_phones: 3,
            ..device_ask(1, three)
        };
        let b = board(vec![], queue, 2);
        assert!(matches!(decide(&ask, &b, 0), Decision::Wait(_)));
        assert_eq!(decide(&device_ask(2, phone), &b, 0), NEW);
    }

    #[test]
    fn phones_are_contested_while_another_owner_waits_for_one_it_lacks() {
        let queue = |mode, lacks| vec![device_entry(1, 1, Some(need(mode, lacks, false)))];
        assert!(phones_contested(&queue(Mode::Phone, 1), &owner(0)));
        assert!(phones_contested(&queue(Mode::Any, 1), &owner(0)));
        assert!(!phones_contested(&queue(Mode::Emulator, 1), &owner(0)));
        assert!(!phones_contested(&queue(Mode::Phone, 0), &owner(0)));
        // An owner doesn't contest its own phones.
        assert!(!phones_contested(&queue(Mode::Phone, 1), &owner(1)));
        assert!(!phones_contested(&[device_entry(1, 1, None)], &owner(0)));
    }

    #[test]
    fn a_request_for_more_devices_than_the_phone_cap_is_no_refusal_when_emulators_may_serve_it() {
        for mode in [Mode::Emulator, Mode::Any] {
            let three = Some(need(mode, 3, false));
            let b = board(vec![], vec![device_entry(1, 0, three)], 2);
            assert_eq!(decide(&device_ask(1, three), &b, 0), NEW, "{mode:?}");
        }
    }

    #[derive(Debug, Clone)]
    enum Op {
        Ask { owner: usize, worktree: usize },
        Release(usize),
        Squat(u32),
    }

    fn op() -> impl Strategy<Value = Op> {
        prop_oneof![
            3 => (0..OWNERS, 0..WORKTREES).prop_map(|(owner, worktree)| Op::Ask { owner, worktree }),
            2 => (0..8usize).prop_map(Op::Release),
            1 => (0..4u32).prop_map(Op::Squat),
        ]
    }

    /// A board played forward: leases (owner, worktree, slot) and waiters (id, owner, worktree).
    struct Sim {
        max_slots: u32,
        cap: u32,
        leases: Vec<(usize, usize, u32)>,
        waiters: Vec<(i64, usize, usize)>,
        next_waiter: i64,
        listening: BTreeSet<u32>,
    }

    impl Sim {
        fn board(&self) -> Board {
            let mut b = board(
                self.leases
                    .iter()
                    .map(|&(o, wt, s)| holding(o, wt, s))
                    .collect(),
                self.waiters
                    .iter()
                    .map(|&(id, o, wt)| entry(id, o, wt, self.cap, self.max_slots))
                    .collect(),
                self.max_slots,
            );
            b.listening = self.listening.clone();
            b
        }

        fn existing(&self, o: usize, wt: usize) -> Option<Option<u32>> {
            self.leases
                .iter()
                .find(|&&(lo, lwt, _)| lo == o && lwt == wt)
                .map(|&(_, _, s)| Some(s))
        }

        /// Serves waiters, oldest first, until none can be served; checks every grant.
        fn settle(&mut self) -> Result<(), TestCaseError> {
            loop {
                let board = self.board();
                let served = self
                    .waiters
                    .iter()
                    .enumerate()
                    .find_map(|(at, &(id, o, wt))| {
                        let a = ask(id, self.max_slots, self.cap, self.existing(o, wt));
                        match decide(&a, &board, 0) {
                            Decision::Grant { slot, new } => Some((at, o, wt, slot, new)),
                            Decision::Wait(_) | Decision::Refuse(_) => None,
                        }
                    });
                let Some((at, o, wt, slot, new)) = served else {
                    return Ok(());
                };
                self.waiters.remove(at);
                if new {
                    let slot =
                        slot.ok_or_else(|| TestCaseError::fail("a new lease without a slot"))?;
                    prop_assert!(
                        !self.leases.iter().any(|&(_, _, s)| s == slot),
                        "slot {slot} granted twice"
                    );
                    prop_assert!(
                        !self.listening.contains(&port(slot)),
                        "a squatted slot granted"
                    );
                    self.leases.push((o, wt, slot));
                    let held = self.leases.iter().filter(|&&(lo, _, _)| lo == o).count();
                    prop_assert!(
                        held as u32 <= self.cap,
                        "owner {o} holds {held}, cap {}",
                        self.cap
                    );
                }
            }
        }

        /// Once settled, the head of the queue (its first waiter not at its cap) is only still
        /// waiting when no free slot is usable.
        fn head_waits_only_for_want_of_a_slot(&self) -> Result<(), TestCaseError> {
            let board = self.board();
            let held = held_by(&board.leases);
            let Some(head) = board
                .queue
                .iter()
                .find(|e| waiter_capped(e, &held).is_none())
            else {
                return Ok(());
            };
            let usable = (0..self.max_slots).find(|&s| {
                !self.leases.iter().any(|&(_, _, held)| held == s)
                    && !self.listening.contains(&port(s))
            });
            prop_assert_eq!(
                usable,
                None,
                "head {} waits with slot {:?} usable",
                &head.label,
                usable
            );
            Ok(())
        }
    }

    proptest! {
        #[test]
        fn no_slot_twice_no_owner_over_its_cap_and_the_head_always_progresses(
            max_slots in 1u32..=4,
            project_cap in proptest::option::of(0u32..=5),
            ops in proptest::collection::vec(op(), 0..60),
        ) {
            let mut sim = Sim {
                max_slots,
                cap: slot_cap(max_slots, project_cap, None),
                leases: Vec::new(),
                waiters: Vec::new(),
                next_waiter: 1,
                listening: BTreeSet::new(),
            };
            for op in ops {
                match op {
                    Op::Ask { owner, worktree } => {
                        sim.waiters.push((sim.next_waiter, owner, worktree));
                        sim.next_waiter += 1;
                    }
                    Op::Release(at) => {
                        if !sim.leases.is_empty() {
                            let at = at % sim.leases.len();
                            sim.leases.remove(at);
                        }
                    }
                    Op::Squat(slot) => {
                        let p = port(slot);
                        if !sim.listening.remove(&p) {
                            sim.listening.insert(p);
                        }
                    }
                }
                sim.settle()?;
                sim.head_waits_only_for_want_of_a_slot()?;
            }
        }
    }
}
