//! The FIFO queue acquire waits in. An owner at its per-owner cap steps aside: it can't be served
//! until one of its own leases ends, so it must not hold up the owners behind it. So does a waiter
//! short of devices, for the waiters that ask for none of the kind it waits for (#58): FIFO holds
//! only among waiters for the same devices. One short of the phones it names holds up only the
//! waiters that name no other, and those phones are promised to it ([`promised`]). One that waits for
//! memory alone lets the requests for phones without a stack pass, which leave it the phones
//! ([`owed`]) and the slot it asks for (#374), and holds up every later claim on memory. A request the
//! lease it holds covers takes no turn at all ([`super::grant::Ask::lacks`]). A job (`devlab
//! job`, ADR 0009) claims memory alone: it holds up only the requests that claim some, and is held
//! up only by a waiter that claims some too and isn't known to wait for a slot or a device first.

use std::collections::BTreeSet;

use super::devices::Mode;
use super::js_round;

/// The devices a waiter asks for, as its last look found them: the waiters behind it read this
/// to see whether it stands in their way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceNeed {
    /// The kind of device it asks for.
    pub mode: Mode,
    /// The devices it asks for in all.
    pub want: u32,
    /// The devices it still has to take: `want` less those its lease holds already.
    pub lacks: u32,
    /// The phones its owner may hold at once now ([`super::config::device_cap`]): an emulator
    /// counts against no owner's cap.
    pub cap: u32,
    /// No free device of its kind was there for it.
    pub short: bool,
}

/// What a waiter claims of the host's memory, as far as its place in the queue goes: for the request
/// being decided what it asks for, for the others what they ask for unless they are known to wait
/// for something else first, a slot or a device.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MemoryClaim {
    #[default]
    None,
    /// A stack to start, or a device that may be an emulator to boot.
    Part,
    /// A job: it asks for nothing else.
    Job,
}

/// What a waiter waits for, as its last look found it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitsFor {
    Memory,
    /// Another waiter before it.
    Turn,
    Slot,
    Phone,
    /// A phone or an emulator, with the emulator cap reached.
    Device,
    /// Its owner is at a cap.
    OwnLease,
    Adb,
}

impl WaitsFor {
    /// As the waiting line of a request behind it says it.
    pub fn words(self) -> &'static str {
        match self {
            WaitsFor::Memory => "memory",
            WaitsFor::Turn => "its turn",
            WaitsFor::Slot => "a stack slot",
            WaitsFor::Phone => "a phone",
            WaitsFor::Device => "a device",
            WaitsFor::OwnLease => "one of its owner's leases to end",
            WaitsFor::Adb => "adb",
        }
    }
}

/// A waiter in the queue. `cap` is none when it asks for no new stack slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueEntry {
    pub id: i64,
    /// `<owner label> @ <worktree name>`, as status and the wait reason show it.
    pub label: String,
    /// Seconds since the epoch.
    pub created: i64,
    /// The owner's key, `<pid>:<start>`.
    pub owner: String,
    pub owner_label: String,
    /// The worktree it asks from: with the owner, it finds the lease that serves it.
    pub worktree: String,
    /// `DEVLAB_LEASE`: the lease it asks for instead of its worktree and owner's.
    pub lease: Option<i64>,
    pub project: Option<String>,
    pub cap: Option<u32>,
    pub max_slots: u32,
    /// None when it asks for no device.
    pub devices: Option<DeviceNeed>,
    /// The serials that fit the phone it names; none when it names none.
    pub named: Option<BTreeSet<String>>,
    /// It asks for a lease of its own (`--own`): no lease that exists serves it.
    pub own: bool,
    pub memory: MemoryClaim,
    /// None before its first look, or when that found something this has no word for.
    pub waits_for: Option<WaitsFor>,
    /// It redeems a reservation: its slot is set aside already.
    pub reserved: bool,
}

impl QueueEntry {
    /// Whether nothing but memory, or its turn at it, keeps it waiting: a request that claims none
    /// may pass it.
    pub fn waits_for_memory_alone(&self) -> bool {
        self.memory == MemoryClaim::Part
            && !self.devices.is_some_and(|d| d.short)
            && matches!(self.waits_for, Some(WaitsFor::Memory | WaitsFor::Turn))
    }

    /// Whether it is to take one of `project`'s free slots, in a queue read live ([`live_queue`]).
    pub fn takes_slot_of(&self, project: &str) -> bool {
        self.project.as_deref() == Some(project)
            && !self.reserved
            && (self.cap.is_some() || past_slot_cap(self))
    }
}

/// Whether `e` is served by a lease that exists, so it asks for no new slot: the one it names,
/// else its worktree and owner's. A lease of its own serves only who names it.
pub fn has_lease(e: &QueueEntry, leases: &[Holding]) -> bool {
    leases.iter().any(|l| match e.lease {
        Some(id) => l.id == id,
        None => !e.own && !l.own && l.owner == e.owner && l.worktree == e.worktree,
    })
}

/// Whether `e` is held to no slot cap: it asks for a lease of its own on phones alone, which
/// the phone cap bounds, and its slot only comes with them.
pub fn past_slot_cap(e: &QueueEntry) -> bool {
    e.own && e.devices.is_some_and(|d| d.mode == Mode::Phone)
}

/// The queue as it stands now: an entry a lease already serves is held to no slot cap, nor is
/// one [`past_slot_cap`]. Every decision reads it afresh, so a grant changes what the requests
/// behind it see.
pub fn live_queue(queue: &[QueueEntry], leases: &[Holding]) -> Vec<QueueEntry> {
    queue
        .iter()
        .map(|e| QueueEntry {
            cap: if has_lease(e, leases) || past_slot_cap(e) {
                None
            } else {
                e.cap
            },
            ..e.clone()
        })
        .collect()
}

/// Why a waiter's owner may not take another slot yet, given how many it holds; none when it
/// may.
pub fn cap_wait(e: &QueueEntry, held: u32) -> Option<String> {
    let (Some(cap), Some(project)) = (e.cap, &e.project) else {
        return None;
    };
    (held >= cap).then(|| {
        format!(
            "owner {} already holds {held} of {} {project} stack slots; cap {cap} (waits for one of its own leases to end)",
            e.owner_label, e.max_slots
        )
    })
}

/// [`cap_wait`] with the owner's count looked up: `held(owner, project)`.
pub fn waiter_capped(e: &QueueEntry, held: &dyn Fn(&str, &str) -> u32) -> Option<String> {
    let project = e.project.as_deref()?;
    cap_wait(e, held(&e.owner, project))
}

/// Why a waiter's owner may not take the phones it lacks yet, given how many phones it holds;
/// none when it may.
pub fn device_cap_wait(e: &QueueEntry, held: u32) -> Option<String> {
    let d = e.devices?;
    over_device_cap(&d, held).then(|| {
        format!(
            "owner {} already holds {held} phone(s); {} more would pass its cap of {} (maxDevicesPerOwner; waits for one of its own leases to end)",
            e.owner_label, d.lacks, d.cap
        )
    })
}

/// Whether taking the phones `d` lacks would put an owner holding `held` phones over its cap.
/// Only a request for phones alone waits at the cap: one for any device takes phones up to its
/// owner's room under the cap and emulators for the rest, and one for emulators takes no phone.
pub fn over_device_cap(d: &DeviceNeed, held: u32) -> bool {
    d.mode == Mode::Phone && d.lacks > 0 && held.saturating_add(d.lacks) > d.cap
}

/// Whether an owner other than `owner` waits in `queue` for a phone it lacks: then `owner` leaves
/// one of the phones to it, unless the configs set a cap. A waiter for any device wants one too.
pub fn phones_contested(queue: &[QueueEntry], owner: &str) -> bool {
    queue.iter().any(|e| {
        e.owner != owner
            && e.devices
                .is_some_and(|d| d.mode != Mode::Emulator && d.lacks > 0)
    })
}

/// The kind of device `d` can take, its owner holding `held` phones: past its phone cap, a
/// request for any device can take only an emulator.
pub fn takes(d: &DeviceNeed, held: u32) -> Mode {
    if d.mode == Mode::Any && held >= d.cap {
        Mode::Emulator
    } else {
        d.mode
    }
}

/// Whether a request for `mine` (none: no device) competes with a waiter short of `theirs`:
/// a phone and an emulator are not the same device, but `any` takes either.
pub fn competes(mine: Option<Mode>, theirs: Mode) -> bool {
    mine.is_some_and(|mine| mine == theirs || mine == Mode::Any || theirs == Mode::Any)
}

/// Whether a request for `wants` (none: no device) that names the phones `named` waits for a
/// waiter short of `theirs`, `(kind, named)`: they compete, and where that waiter names phones the
/// request names no other. One that can take another goes ahead, leaving those alone.
fn waits_for(
    wants: Option<Mode>,
    named: Option<&BTreeSet<String>>,
    theirs: (Mode, Option<&BTreeSet<String>>),
) -> bool {
    competes(wants, theirs.0)
        && theirs
            .1
            .is_none_or(|theirs| named.is_some_and(|mine| mine.is_subset(theirs)))
}

/// The waiters before `me`, but for one whose owner is at a cap, which no phone would serve.
fn before(queue: &[QueueEntry], me: i64, leases: &[Holding]) -> Vec<QueueEntry> {
    let (slots, phones) = (held_by(leases), phones_held_by(leases));
    let counts = Counts {
        slots: &slots,
        phones: &phones,
    };
    live_queue(queue, leases)
        .into_iter()
        .take_while(|e| e.id != me)
        .filter(|e| !capped(e, &counts))
        .collect()
}

/// The phones waiter `me` leaves alone: those the waiters before it name and are short of.
pub fn promised(queue: &[QueueEntry], me: i64, leases: &[Holding]) -> BTreeSet<String> {
    before(queue, me, leases)
        .into_iter()
        .filter(|e| e.devices.is_some_and(|d| d.short))
        .filter_map(|e| e.named)
        .flatten()
        .collect()
}

/// The phones a waiter for memory alone asks for: free ones, which it takes once memory has room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owed {
    owner: String,
    lacks: u32,
    named: Option<BTreeSet<String>>,
}

/// What the waiters before `me` that wait for memory alone ask of the free phones, as far as their
/// owners' phone caps let them take any. A request that passes them leaves them that.
pub fn owed(queue: &[QueueEntry], me: i64, leases: &[Holding]) -> Vec<Owed> {
    let phones = phones_held_by(leases);
    let mut all: Vec<Owed> = Vec::new();
    for e in before(queue, me, leases) {
        let Some(d) = e
            .devices
            .filter(|d| e.waits_for_memory_alone() && d.mode != Mode::Emulator)
        else {
            continue;
        };
        let room = d
            .cap
            .saturating_sub(phones(&e.owner).saturating_add(owed_to(&all, &e.owner)));
        // One for phones alone takes all it lacks or none; one for any device fills up with
        // emulators.
        let lacks = match d.mode {
            Mode::Phone if d.lacks > room => 0,
            _ => d.lacks.min(room),
        };
        if lacks > 0 {
            all.push(Owed {
                owner: e.owner,
                lacks,
                named: e.named,
            });
        }
    }
    all
}

/// The phones `owed` to `owner`'s requests.
fn owed_to(owed: &[Owed], owner: &str) -> u32 {
    let theirs = owed.iter().filter(|o| o.owner == owner).map(|o| o.lacks);
    theirs.fold(0, u32::saturating_add)
}

/// Whether a waiter before `me` claims memory.
pub fn claims_before(queue: &[QueueEntry], me: i64) -> bool {
    queue
        .iter()
        .take_while(|e| e.id != me)
        .any(|e| e.memory != MemoryClaim::None)
}

/// Which of the phones `free`, in the order a grant takes them, are kept for `owed` from a request
/// that names `named`: as far as they can be, those it doesn't name and those it would take last.
pub fn kept(owed: &[Owed], free: &[String], named: Option<&BTreeSet<String>>) -> BTreeSet<String> {
    let fits = |names: Option<&BTreeSet<String>>, serial: &String| {
        names.is_none_or(|names| names.contains(serial))
    };
    let mut order: Vec<&String> = free.iter().rev().collect();
    order.sort_by_key(|serial| named.is_some() && fits(named, serial));
    // The one with the fewest phones to choose from chooses first.
    let mut owed: Vec<&Owed> = owed.iter().collect();
    owed.sort_by_key(|o| o.named.as_ref().map_or(usize::MAX, BTreeSet::len));
    let mut kept = BTreeSet::new();
    for o in owed {
        let theirs: Vec<String> = order
            .iter()
            .filter(|serial| !kept.contains(**serial) && fits(o.named.as_ref(), serial))
            .take(o.lacks as usize)
            .map(|serial| (*serial).clone())
            .collect();
        kept.extend(theirs);
    }
    kept
}

/// Whether `owner`, holding `held` phones, would pass its cap with the phones `d` lacks and those
/// `owed` to its own earlier requests: that would leave them waiting at the cap.
pub fn owed_past_cap(owed: &[Owed], owner: &str, d: &DeviceNeed, held: u32) -> bool {
    let own = owed_to(owed, owner);
    own > 0 && held.saturating_add(own).saturating_add(d.lacks) > d.cap
}

/// Whether waiter `e`'s owner is at a cap, so that only one of its own leases ending serves it.
fn capped(e: &QueueEntry, counts: &Counts<'_>) -> bool {
    waiter_capped(e, counts.slots).is_some()
        || device_cap_wait(e, (counts.phones)(&e.owner)).is_some()
}

/// What each owner holds: `slots(owner, project)` stack slots, `phones(owner)` phones.
pub struct Counts<'a> {
    pub slots: &'a dyn Fn(&str, &str) -> u32,
    pub phones: &'a dyn Fn(&str) -> u32,
}

/// Whose turn it is: none when it is waiter `me`'s (devices and slots are checked next), else
/// why it waits. `now` is seconds since the epoch.
pub fn queue_turn(queue: &[QueueEntry], me: i64, counts: &Counts<'_>, now: i64) -> Option<String> {
    let mine = queue.iter().find(|e| e.id == me);
    if let Some(e) = mine
        && let Some(why) =
            waiter_capped(e, counts.slots).or_else(|| device_cap_wait(e, (counts.phones)(&e.owner)))
    {
        return Some(why);
    }
    let kind = |e: &QueueEntry| e.devices.map(|d| takes(&d, (counts.phones)(&e.owner)));
    let wants = mine.and_then(kind);
    let claims = mine.map_or(MemoryClaim::None, |e| e.memory);
    // The kinds of device the waiters stepping aside so far wait for: a waiter is short of
    // devices, or queued behind one that is and that it competes with. Either waits on devices,
    // and lets a request that doesn't compete for its own go ahead of it.
    let mut held: Vec<(Mode, Option<&BTreeSet<String>>)> = Vec::new();
    let named = mine.and_then(|e| e.named.as_ref());
    let head = queue.iter().find(|e| {
        if e.id == me {
            return true;
        }
        if capped(e, counts) {
            return false;
        }
        match (e.memory, claims) {
            (MemoryClaim::Job, MemoryClaim::None) | (MemoryClaim::None, MemoryClaim::Job) => {
                return false;
            }
            (MemoryClaim::Part, MemoryClaim::Job) => return true,
            _ => {}
        }
        let on_devices = kind(e).filter(|theirs| {
            e.devices.is_some_and(|d| d.short)
                || held
                    .iter()
                    .any(|k| waits_for(Some(*theirs), e.named.as_ref(), *k))
        });
        match on_devices.map(|kind| (kind, e.named.as_ref())) {
            Some(theirs) if !waits_for(wants, named, theirs) => {
                held.push(theirs);
                false
            }
            _ => true,
        }
    })?;
    (head.id != me).then(|| {
        let waits_for = head
            .waits_for
            .map_or_else(String::new, |what| format!(" for {}", what.words()));
        format!(
            "queued behind {} (waiting since {} min{waits_for})",
            head.label,
            js_round((now - head.created) as f64 / 60.0)
        )
    })
}

/// A lease as the queue counts it: which slot and how many phones it holds, and for whom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holding {
    pub id: i64,
    pub project: Option<String>,
    pub slot: Option<u32>,
    /// Its phones: the device cap counts no emulator.
    pub phones: u32,
    pub worktree: String,
    /// The owner's key, `<pid>:<start>`.
    pub owner: String,
    pub owner_label: String,
    /// A lease of its own (`--own`).
    pub own: bool,
}

/// Stack slots one owner holds in one project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerCount {
    pub project: String,
    pub owner: String,
    pub owner_label: String,
    pub held: u32,
}

/// Stack slots held per (project, owner), in the order the leases first show them.
pub fn owner_slot_counts(leases: &[Holding]) -> Vec<OwnerCount> {
    let mut out: Vec<OwnerCount> = Vec::new();
    for lease in leases {
        let (Some(project), Some(_)) = (&lease.project, lease.slot) else {
            continue;
        };
        match out
            .iter_mut()
            .find(|c| &c.project == project && c.owner == lease.owner)
        {
            Some(count) => count.held += 1,
            None => out.push(OwnerCount {
                project: project.clone(),
                owner: lease.owner.clone(),
                owner_label: lease.owner_label.clone(),
                held: 1,
            }),
        }
    }
    out
}

/// The counts as a lookup, `held(owner, project)`.
pub fn held_by(leases: &[Holding]) -> impl Fn(&str, &str) -> u32 + use<> {
    let counts = owner_slot_counts(leases);
    move |owner, project| {
        counts
            .iter()
            .find(|c| c.owner == owner && c.project == project)
            .map_or(0, |c| c.held)
    }
}

/// Phones held per owner, as a lookup `held(owner)`.
pub fn phones_held_by(leases: &[Holding]) -> impl Fn(&str) -> u32 + use<> {
    let counts: Vec<(String, u32)> = leases.iter().map(|l| (l.owner.clone(), l.phones)).collect();
    move |owner| {
        counts
            .iter()
            .filter(|(o, _)| o == owner)
            .map(|(_, n)| *n)
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // claude:100 holds 2 of peekabus's 3 slots (cap 2); codex:200 holds none.
    fn lead(id: i64) -> QueueEntry {
        QueueEntry {
            id,
            label: format!("claude:100 @ s5-t{id}"),
            created: 0,
            owner: "100:a".to_owned(),
            owner_label: "claude:100".to_owned(),
            worktree: format!("s5-t{id}"),
            lease: None,
            project: Some("peekabus".to_owned()),
            cap: Some(2),
            max_slots: 3,
            devices: None,
            named: None,
            own: false,
            memory: MemoryClaim::None,
            waits_for: None,
            reserved: false,
        }
    }

    fn other(id: i64) -> QueueEntry {
        QueueEntry {
            id,
            label: "codex:200 @ main".to_owned(),
            created: 0,
            owner: "200:b".to_owned(),
            owner_label: "codex:200".to_owned(),
            worktree: "main".to_owned(),
            lease: None,
            project: Some("peekabus".to_owned()),
            cap: Some(2),
            max_slots: 3,
            devices: None,
            named: None,
            own: false,
            memory: MemoryClaim::None,
            waits_for: None,
            reserved: false,
        }
    }

    fn held(lead_holds: u32) -> impl Fn(&str, &str) -> u32 {
        move |owner, project| {
            if owner == "100:a" && project == "peekabus" {
                lead_holds
            } else {
                0
            }
        }
    }

    fn no_phones(_: &str) -> u32 {
        0
    }

    fn counts(slots: &dyn Fn(&str, &str) -> u32) -> Counts<'_> {
        Counts {
            slots,
            phones: &no_phones,
        }
    }

    #[test]
    fn an_owner_at_its_cap_waits_and_the_wait_names_the_cap() {
        assert_eq!(
            queue_turn(&[lead(1), other(2)], 1, &counts(&held(2)), 0).as_deref(),
            Some(
                "owner claude:100 already holds 2 of 3 peekabus stack slots; cap 2 (waits for one of its own leases to end)"
            )
        );
    }

    #[test]
    fn another_owner_queued_behind_it_is_served_meanwhile() {
        assert_eq!(
            queue_turn(&[lead(1), other(2)], 2, &counts(&held(2)), 0),
            None
        );
    }

    #[test]
    fn an_owner_under_its_cap_is_served_in_its_turn() {
        assert_eq!(
            queue_turn(&[lead(1), other(2)], 1, &counts(&held(1)), 0),
            None
        );
        assert_eq!(
            queue_turn(&[lead(1), other(2)], 2, &counts(&held(1)), 0).as_deref(),
            Some("queued behind claude:100 @ s5-t1 (waiting since 0 min)")
        );
    }

    #[test]
    fn once_one_of_its_own_leases_ends_the_capped_owner_is_first_again() {
        assert_eq!(
            queue_turn(&[lead(1), other(3)], 1, &counts(&held(1)), 0),
            None
        );
        assert!(
            queue_turn(&[lead(1), other(3)], 3, &counts(&held(1)), 0)
                .is_some_and(|why| why.starts_with("queued behind"))
        );
    }

    #[test]
    fn a_lease_that_asks_for_no_new_slot_or_another_projects_is_never_capped() {
        let top_up = QueueEntry {
            cap: None,
            ..lead(1)
        };
        assert_eq!(
            queue_turn(&[top_up, other(2)], 1, &counts(&held(2)), 0),
            None
        );
        let elsewhere = QueueEntry {
            project: Some("fleet".to_owned()),
            ..lead(1)
        };
        assert_eq!(queue_turn(&[elsewhere], 1, &counts(&held(2)), 0), None);
    }

    #[test]
    fn the_wait_behind_another_says_how_long_it_has_waited_in_rounded_minutes() {
        assert_eq!(
            queue_turn(&[other(1), lead(2)], 2, &counts(&held(0)), 89).as_deref(),
            Some("queued behind codex:200 @ main (waiting since 1 min)")
        );
        assert_eq!(
            queue_turn(&[other(1), lead(2)], 2, &counts(&held(0)), 29).as_deref(),
            Some("queued behind codex:200 @ main (waiting since 0 min)")
        );
    }

    #[test]
    fn a_lease_of_its_own_serves_only_who_names_it_and_its_waiter_is_served_by_none() {
        let lease = |own: bool| Holding {
            id: 7,
            project: Some("peekabus".to_owned()),
            slot: Some(0),
            phones: 1,
            worktree: "s5-t1".to_owned(),
            owner: "100:a".to_owned(),
            owner_label: "claude:100".to_owned(),
            own,
        };
        let asks = |own: bool, lease: Option<i64>| QueueEntry {
            own,
            lease,
            ..lead(1)
        };
        for (waiter, held, served) in [
            (asks(false, None), lease(false), true),
            (asks(true, None), lease(false), false),
            (asks(false, None), lease(true), false),
            (asks(false, Some(7)), lease(true), true),
        ] {
            assert_eq!(has_lease(&waiter, &[held]), served, "{waiter:?}");
        }
    }

    #[test]
    fn only_a_lease_of_its_own_on_phones_alone_is_held_to_no_slot_cap() {
        let cap = |own: bool, mode: Mode| {
            let waiter = QueueEntry {
                own,
                devices: phone_waiter(1, false, &[])
                    .devices
                    .map(|d| DeviceNeed { mode, ..d }),
                ..lead(1)
            };
            live_queue(&[waiter], &[])[0].cap
        };
        assert_eq!(cap(true, Mode::Phone), None);
        assert_eq!(cap(true, Mode::Any), Some(2));
        assert_eq!(cap(true, Mode::Emulator), Some(2));
        assert_eq!(cap(false, Mode::Phone), Some(2));
    }

    /// Waiter `id` for one phone, short of it or not, naming `named` when that is not empty.
    fn phone_waiter(id: i64, short: bool, named: &[&str]) -> QueueEntry {
        QueueEntry {
            project: None,
            cap: None,
            owner: format!("{id}:o"),
            devices: Some(DeviceNeed {
                mode: Mode::Phone,
                want: 1,
                lacks: 1,
                cap: 2,
                short,
            }),
            named: (!named.is_empty()).then(|| named.iter().map(|s| (*s).to_owned()).collect()),
            ..other(id)
        }
    }

    #[test]
    fn a_job_holds_up_only_the_requests_that_claim_memory() {
        let job = QueueEntry {
            project: None,
            cap: None,
            memory: MemoryClaim::Job,
            ..lead(1)
        };
        let goes =
            |queue: &[QueueEntry], me: i64| queue_turn(queue, me, &counts(&held(0)), 0).is_none();
        let asks = |memory: MemoryClaim| QueueEntry { memory, ..other(2) };
        assert!(goes(&[job.clone(), asks(MemoryClaim::None)], 2));
        assert!(!goes(&[job.clone(), asks(MemoryClaim::Part)], 2));
        assert!(!goes(&[job.clone(), asks(MemoryClaim::Job)], 2));
    }

    /// A request that waits for a slot or a phone may wait for the very lease a job runs in.
    #[test]
    fn a_job_is_held_up_only_by_the_waiters_that_wait_for_memory() {
        let goes = |first: QueueEntry| {
            let job = QueueEntry {
                project: None,
                cap: None,
                memory: MemoryClaim::Job,
                ..other(2)
            };
            queue_turn(&[first, job], 2, &counts(&held(0)), 0).is_none()
        };
        let emulator = Some(DeviceNeed {
            want: 1,
            cap: 1,
            lacks: 1,
            mode: Mode::Emulator,
            short: true,
        });
        let first = |memory: MemoryClaim, devices: Option<DeviceNeed>| QueueEntry {
            memory,
            devices,
            ..lead(1)
        };
        assert!(goes(first(MemoryClaim::None, None)));
        assert!(goes(first(MemoryClaim::None, emulator)));
        assert!(!goes(first(MemoryClaim::Part, None)));
        assert!(!goes(first(MemoryClaim::Part, emulator)));
        assert!(!goes(first(MemoryClaim::Job, None)));
    }

    #[test]
    fn the_wait_behind_another_says_what_that_one_waits_for() {
        for (what, words) in [
            (WaitsFor::Memory, "memory"),
            (WaitsFor::Turn, "its turn"),
            (WaitsFor::Slot, "a stack slot"),
            (WaitsFor::Phone, "a phone"),
        ] {
            let first = QueueEntry {
                waits_for: Some(what),
                ..other(1)
            };
            assert_eq!(
                queue_turn(&[first, lead(2)], 2, &counts(&held(0)), 60).as_deref(),
                Some(
                    format!("queued behind codex:200 @ main (waiting since 1 min for {words})")
                        .as_str()
                )
            );
        }
    }

    /// [`phone_waiter`] for a stack too, which waits for memory.
    fn memory_waiter(id: i64, lacks: u32, named: &[&str]) -> QueueEntry {
        let phones = phone_waiter(id, false, named);
        QueueEntry {
            devices: phones.devices.map(|d| DeviceNeed { lacks, ..d }),
            memory: MemoryClaim::Part,
            waits_for: Some(WaitsFor::Memory),
            ..phones
        }
    }

    #[test]
    fn the_phones_asked_for_with_a_stack_are_kept_from_a_request_that_passes_it() {
        let free = ["R1", "R2", "R3"].map(str::to_owned);
        let keeps = |ahead: &[QueueEntry], named: &[&str]| -> Vec<String> {
            let me = phone_waiter(9, false, named);
            let queue = [ahead, std::slice::from_ref(&me)].concat();
            let owed = owed(&queue, 9, &[]);
            kept(&owed, &free, me.named.as_ref()).into_iter().collect()
        };
        let any = memory_waiter(1, 1, &[]);
        let two = memory_waiter(2, 2, &[]);
        let first = memory_waiter(3, 1, &["R1"]);
        let model = memory_waiter(4, 1, &["R1", "R2"]);
        assert_eq!(keeps(std::slice::from_ref(&any), &[]), ["R3"]);
        assert_eq!(keeps(std::slice::from_ref(&any), &["R3"]), ["R2"]);
        assert_eq!(keeps(&[two], &["R3"]), ["R1", "R2"]);
        assert_eq!(keeps(&[model.clone(), first.clone()], &[]), ["R1", "R2"]);
        assert_eq!(keeps(&[any.clone(), first], &["R1"]), ["R1", "R3"]);
        assert_eq!(keeps(&[model], &["R2"]), ["R1"]);
        // A stack alone asks for no phone, and one short of a phone has none here to keep.
        let stack = QueueEntry {
            devices: None,
            ..any.clone()
        };
        let short = QueueEntry {
            devices: phone_waiter(1, true, &[]).devices,
            ..any
        };
        assert!(keeps(&[stack, short], &[]).is_empty());
    }

    #[test]
    fn a_waiter_for_memory_is_owed_no_more_phones_than_its_owners_cap_lets_it_take() {
        let any = |id: i64| {
            let two = memory_waiter(id, 2, &[]);
            QueueEntry {
                owner: "a:o".to_owned(),
                devices: two.devices.map(|d| DeviceNeed {
                    mode: Mode::Any,
                    ..d
                }),
                ..two
            }
        };
        let held = Holding {
            id: 1,
            project: None,
            slot: None,
            phones: 1,
            worktree: "elsewhere".to_owned(),
            owner: "a:o".to_owned(),
            owner_label: "codex:200".to_owned(),
            own: false,
        };
        let lacks = |queue: &[QueueEntry], leases: &[Holding]| -> Vec<u32> {
            owed(queue, 9, leases).iter().map(|o| o.lacks).collect()
        };
        // The cap is 2: the second of the owner's requests finds it taken up by the first.
        assert_eq!(lacks(&[any(1), any(2)], &[]), [2]);
        assert_eq!(lacks(&[any(1), any(2)], &[held]), [1]);
    }

    #[test]
    fn an_owner_leaves_its_own_earlier_request_room_under_its_phone_cap() {
        let mine = phone_waiter(2, false, &[]).devices.expect("a phone");
        let owed = owed(&[memory_waiter(1, 1, &[])], 2, &[]);
        assert!(!owed_past_cap(&owed, "1:o", &mine, 0));
        assert!(owed_past_cap(&owed, "1:o", &mine, 1));
        assert!(!owed_past_cap(&owed, "2:o", &mine, 1));
    }

    #[test]
    fn a_waiter_short_of_the_phone_it_names_holds_up_only_requests_for_that_phone() {
        let goes = |queue: &[QueueEntry]| queue_turn(queue, 2, &counts(&held(0)), 0).is_none();
        for (named, ahead) in [
            (&[][..], true),
            (&["R2"], true),
            (&["R1", "R2"], true),
            (&["R1"], false),
        ] {
            let queue = [
                phone_waiter(1, true, &["R1"]),
                phone_waiter(2, false, named),
            ];
            assert_eq!(goes(&queue), ahead, "{named:?}");
        }
        // One for any phone keeps its place before one that names a phone, as before.
        let queue = [phone_waiter(1, true, &[]), phone_waiter(2, false, &["R1"])];
        assert!(!goes(&queue));
    }

    #[test]
    fn the_phone_a_waiter_names_is_promised_to_it_against_later_requests_alone() {
        let queue = [
            phone_waiter(1, true, &["R1"]),
            phone_waiter(2, true, &["R2"]),
            phone_waiter(3, true, &[]),
        ];
        let serials = |me, leases: &[Holding]| -> Vec<String> {
            promised(&queue, me, leases).into_iter().collect()
        };
        assert!(serials(1, &[]).is_empty());
        assert_eq!(serials(2, &[]), ["R1"]);
        assert_eq!(serials(3, &[]), ["R1", "R2"]);
        // One at its phone cap takes no phone, so it keeps none from the others.
        let capped = Holding {
            id: 1,
            project: None,
            slot: None,
            phones: 2,
            worktree: "elsewhere".to_owned(),
            owner: "1:o".to_owned(),
            owner_label: "codex:200".to_owned(),
            own: false,
        };
        assert_eq!(serials(3, &[capped]), ["R2"]);
    }

    #[test]
    fn counts_per_owner_against_the_cap_for_status() {
        let lease = |project: Option<&str>, slot: Option<u32>, owner: &str, label: &str| Holding {
            id: 0,
            project: project.map(str::to_owned),
            slot,
            phones: 0,
            worktree: "wt".to_owned(),
            owner: owner.to_owned(),
            owner_label: label.to_owned(),
            own: false,
        };
        let leases = [
            lease(Some("peekabus"), Some(0), "100:a", "claude:100"),
            lease(Some("peekabus"), Some(1), "100:a", "claude:100"),
            lease(Some("peekabus"), Some(2), "200:b", "codex:200"),
            lease(Some("peekabus"), None, "300:c", "claude:300"),
            lease(None, None, "300:c", "claude:300"),
        ];
        let count = |owner: &str, label: &str, held| OwnerCount {
            project: "peekabus".to_owned(),
            owner: owner.to_owned(),
            owner_label: label.to_owned(),
            held,
        };
        assert_eq!(
            owner_slot_counts(&leases),
            vec![
                count("100:a", "claude:100", 2),
                count("200:b", "codex:200", 1)
            ]
        );
        let held = held_by(&leases);
        assert_eq!(held("100:a", "peekabus"), 2);
        assert_eq!(held("300:c", "peekabus"), 0);
    }
}
