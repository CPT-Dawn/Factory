//! One kind of waiter never blocks another, and one owner can't hold every phone (#58): a
//! waiter short of a phone lets a waiter for no device go first, an owner holds at most
//! `maxDevicesPerOwner` phones (by default every phone, but all but one while another owner waits
//! for one), and a request for more than it may ever hold is refused at once. Emulators count
//! against no owner's cap (#310).

use std::fs;
use std::time::{Duration, Instant};

use super::lab::{Agent, devlab, for_owner, lab, lab_in, waiting, write_machine_config};
use crate::support::world::{World, poll_until};
use crate::support::{Sandbox, finish, run, spawn};

/// The lab with phones FAKEPHONE01 to FAKEPHONE0`n` plugged in, each ready.
pub(crate) fn phones(n: u32) -> (Sandbox, World) {
    phones_in(Sandbox::new(), n)
}

/// [`phones`] in `sandbox`.
fn phones_in(sandbox: Sandbox, n: u32) -> (Sandbox, World) {
    let (sandbox, world) = lab_in(sandbox);
    for i in 1..=n {
        world
            .apply(&format!(
                "plug FAKEPHONE0{i} device usb:1-{i} model:Pixel_8"
            ))
            .unwrap();
    }
    (sandbox, world)
}

/// [`phones`], once the first look at each has found it ready: a request that does not wait gives
/// a look 1.2 s, which a loaded machine may need more than.
pub(crate) fn ready_phones(n: u32) -> (Sandbox, World) {
    let (sandbox, world) = phones(n);
    let wt = world.worktree("plain-check");
    let mut last = None;
    let ready = poll_until(|| {
        let check = run(devlab(&sandbox, &wt, &["check"]));
        let found = check.code == 0 && check.stdout.lines().count() == n as usize;
        last = Some(check);
        found
    });
    assert!(ready, "{last:?}");
    (sandbox, world)
}

#[test]
fn one_owner_gets_every_phone_while_nobody_else_waits_and_then_leaves_the_next_one_to_who_does() {
    let (sandbox, world) = phones(3);
    let (lead, other) = (Agent::start(), Agent::start());
    let [a1, a2, a3, a4, b] =
        ["plain-a1", "plain-a2", "plain-a3", "plain-a4", "plain-b"].map(|n| world.worktree(n));
    for wt in [&a1, &a2, &a3] {
        held(&sandbox, wt, &lead, &["acquire", "--phone", "--quiet"]);
    }
    let more = spawn(for_owner(
        &sandbox,
        &a4,
        lead.pid(),
        &["acquire", "--phone", "--wait", "4"],
    ));
    assert!(poll_until(|| waiting(&sandbox, &a1) == ["plain-a4"]));
    let theirs = spawn(for_owner(
        &sandbox,
        &b,
        other.pid(),
        &["acquire", "--phone", "--wait", "30"],
    ));
    assert!(poll_until(|| waiting(&sandbox, &a1).len() == 2));

    // The phone given back goes to the other owner, though the first one's request came before.
    let back = run(for_owner(&sandbox, &a1, lead.pid(), &["release"]));
    assert_eq!(back.code, 0, "{back:?}");
    let theirs = finish(theirs);
    let more = finish(more);

    assert_eq!(theirs.code, 0, "{theirs:?}");
    assert_eq!(more.code, 75, "{more:?}");
}

#[test]
fn a_request_for_more_phones_than_the_cap_exits_75_at_once() {
    let (sandbox, world) = phones(2);
    let lead = Agent::start();
    let wt = world.worktree("plain-many");
    let started = Instant::now();

    let refused = run(for_owner(
        &sandbox,
        &wt,
        lead.pid(),
        &["acquire", "--devices", "3", "--phone", "--wait", "60"],
    ));

    assert_eq!(refused.code, 75, "{refused:?}");
    assert!(
        refused
            .stderr
            .contains("asks for 3 phones; one owner may hold at most 2 (maxDevicesPerOwner)"),
        "{refused:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(20), "{refused:?}");
}

#[test]
fn the_default_cap_counts_only_phones_that_are_ready_or_leased() {
    let (sandbox, world) = lab();
    world.apply("lock FAKEPHONE03").unwrap();
    world
        .apply("plug FAKEPHONE04 unauthorized usb:1-4")
        .unwrap();
    for i in 1..=3 {
        world
            .apply(&format!(
                "plug FAKEPHONE0{i} device usb:1-{i} model:Pixel_8"
            ))
            .unwrap();
    }
    let lead = Agent::start();
    let wt = world.worktree("plain-cap");
    let ask = ["acquire", "--devices", "3", "--phone", "--wait", "0"];

    // Two phones are ready: one owner may hold both, as if the locked one and the unauthorized
    // one were not there.
    let refused = || {
        let out = run(for_owner(&sandbox, &wt, lead.pid(), &ask));
        assert_eq!(out.code, 75, "{out:?}");
        out.stderr
    };
    assert!(
        poll_until(|| refused()
            .contains("asks for 3 phones; one owner may hold at most 2 (maxDevicesPerOwner)")),
        "{}",
        refused()
    );

    // Unlocked, it counts: all three phones.
    world.apply("unlock FAKEPHONE03").unwrap();
    assert!(
        poll_until(|| run(for_owner(&sandbox, &wt, lead.pid(), &ask)).code == 0),
        "{:?}",
        run(for_owner(&sandbox, &wt, lead.pid(), &ask))
    );
}

/// `devlab acquire` for `owner` in `dir`, which must be served at once.
fn held(sandbox: &Sandbox, dir: &std::path::Path, owner: &Agent, args: &[&str]) -> String {
    let out = run(for_owner(sandbox, dir, owner.pid(), args));
    assert_eq!(out.code, 0, "{out:?}");
    out.stdout
}

#[test]
fn an_owner_holding_an_emulator_takes_a_free_phone_at_once() {
    // One phone: a cap of one phone per owner.
    let sandbox = Sandbox::new().env("FACTORY_FIRST_PROBES_MS", "10000");
    let (sandbox, world) = phones_in(sandbox, 1);
    let lead = Agent::start();
    let [a, b] = ["plain-a", "plain-b"].map(|n| world.worktree(n));
    held(&sandbox, &a, &lead, &["acquire", "--emulator", "--quiet"]);

    let phone = held(&sandbox, &b, &lead, &["acquire", "--phone", "--wait", "0"]);

    assert_eq!(granted_serial(&phone), "FAKEPHONE01", "{phone}");
}

#[test]
fn an_owner_holding_a_phone_takes_a_free_emulator_at_once() {
    // A cap of one phone per owner, and a second phone free past it.
    let (sandbox, world) = phones(2);
    write_machine_config(&sandbox, r#""maxEmulators": 2, "maxDevicesPerOwner": 1"#);
    let lead = Agent::start();
    let [a, b, c] = ["plain-a", "plain-b", "plain-c"].map(|n| world.worktree(n));
    held(&sandbox, &a, &lead, &["acquire", "--phone", "--quiet"]);

    let emulator = held(
        &sandbox,
        &b,
        &lead,
        &["acquire", "--emulator", "--wait", "0"],
    );
    // Phones first, but not past the cap: the rest of the ask goes to an emulator.
    let any = held(&sandbox, &c, &lead, &["acquire", "--wait", "0"]);

    assert!(
        granted_serial(&emulator).starts_with("emulator"),
        "{emulator}"
    );
    assert!(granted_serial(&any).starts_with("emulator"), "{any}");
}

#[test]
fn an_owner_at_the_phone_cap_a_config_sets_waits_for_another_phone_naming_the_cap() {
    let (sandbox, world) = phones(2);
    write_machine_config(&sandbox, r#""maxDevicesPerOwner": 1"#);
    let lead = Agent::start();
    let [a, b, c] = ["plain-a", "plain-b", "plain-c"].map(|n| world.worktree(n));
    held(&sandbox, &a, &lead, &["acquire", "--emulator", "--quiet"]);
    held(&sandbox, &b, &lead, &["acquire", "--phone", "--quiet"]);

    let more = run(for_owner(
        &sandbox,
        &c,
        lead.pid(),
        &["acquire", "--phone", "--wait", "0"],
    ));

    assert_eq!(more.code, 75, "{more:?}");
    assert!(
        more.stderr.contains(
            "already holds 1 phone(s); 1 more would pass its cap of 1 (maxDevicesPerOwner; waits for one of its own leases to end)"
        ),
        "{more:?}"
    );
}

#[test]
fn a_waiter_for_any_device_at_its_phone_cap_lets_another_owner_take_a_free_phone() {
    // A cap of one phone per owner; no emulator for the request for any device.
    let (sandbox, world) = phones(2);
    write_machine_config(&sandbox, r#""maxEmulators": 0, "maxDevicesPerOwner": 1"#);
    let (lead, other) = (Agent::start(), Agent::start());
    let [a, a2, b] = ["plain-a", "plain-a2", "plain-b"].map(|n| world.worktree(n));
    held(&sandbox, &a, &lead, &["acquire", "--phone", "--quiet"]);
    let any = spawn(for_owner(
        &sandbox,
        &a2,
        lead.pid(),
        &["acquire", "--wait", "4"],
    ));
    assert!(poll_until(|| waiting(&sandbox, &a) == ["plain-a2"]));

    let phone = run(for_owner(
        &sandbox,
        &b,
        other.pid(),
        &["acquire", "--phone", "--wait", "2"],
    ));
    let any = finish(any);

    assert_eq!(phone.code, 0, "{phone:?}");
    assert_eq!(granted_serial(&phone.stdout), "FAKEPHONE02", "{phone:?}");
    assert_eq!(any.code, 75, "{any:?}");
}

#[test]
fn a_request_for_more_devices_than_the_phone_cap_takes_emulators_for_the_rest() {
    // One phone: a cap of one phone per owner.
    let (sandbox, world) = ready_phones(1);
    write_machine_config(&sandbox, r#""maxEmulators": 3"#);
    let lead = Agent::start();
    let [a, b] = ["plain-a", "plain-b"].map(|n| world.worktree(n));

    let emulators = held(
        &sandbox,
        &a,
        &lead,
        &["acquire", "--devices", "2", "--emulator", "--wait", "0"],
    );
    let pair = held(&sandbox, &b, &lead, &["acquire", "--pair", "--wait", "0"]);

    assert!(!emulators.contains("FAKEPHONE01"), "{emulators}");
    assert!(pair.contains("FAKEPHONE01"), "{pair}");
}

#[test]
fn devlab_json_sets_the_device_cap_over_the_machine_config() {
    let (sandbox, world) = phones(3);
    write_machine_config(&sandbox, r#""maxDevicesPerOwner": 1"#);
    let lead = Agent::start();
    let wt = world.worktree("plain-cap");
    fs::write(
        wt.join("devlab.json"),
        r#"{"name":"cap","maxDevicesPerOwner":3}"#,
    )
    .expect("write devlab.json");

    let held = run(for_owner(
        &sandbox,
        &wt,
        lead.pid(),
        &["acquire", "--devices", "3", "--phone", "--quiet"],
    ));

    assert_eq!(held.code, 0, "{held:?}");
}

#[test]
fn a_waiter_short_of_a_phone_lets_a_request_for_no_device_have_its_slot() {
    let (sandbox, world) = phones(1);
    let (holder, phone_waiter, slot_waiter) = (Agent::start(), Agent::start(), Agent::start());
    let [a, b, c] = ["plain-a", "plain-b", "demo-c"].map(|n| world.worktree(n));
    let held = run(for_owner(
        &sandbox,
        &a,
        holder.pid(),
        &["acquire", "--phone", "--quiet"],
    ));
    assert_eq!(held.code, 0, "{held:?}");
    let short = spawn(for_owner(
        &sandbox,
        &b,
        phone_waiter.pid(),
        &["acquire", "--phone", "--wait", "4"],
    ));
    assert!(poll_until(|| waiting(&sandbox, &a) == ["plain-b"]));

    let slot = run(for_owner(
        &sandbox,
        &c,
        slot_waiter.pid(),
        &["acquire", "--no-device", "--wait", "2"],
    ));
    let short = finish(short);

    assert_eq!(slot.code, 0, "{slot:?}");
    assert!(slot.stdout.contains("DEVLAB_SLOT=0"), "{slot:?}");
    assert_eq!(short.code, 75, "{short:?}");
    assert!(short.stderr.contains("no free phone"), "{short:?}");
}

/// The serial a `devlab acquire` printed its lease's `ANDROID_SERIAL` as.
fn granted_serial(out: &str) -> String {
    let at = out.find("ANDROID_SERIAL=").expect("an ANDROID_SERIAL line") + "ANDROID_SERIAL=".len();
    out[at..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect()
}

#[test]
fn successive_phone_leases_rotate_through_the_phones_least_recently_granted_first() {
    let (sandbox, world) = ready_phones(3);
    let lead = Agent::start();
    let wt = world.worktree("plain-rotate");
    let mut granted = Vec::new();

    for _ in 0..4 {
        let held = run(for_owner(
            &sandbox,
            &wt,
            lead.pid(),
            &["acquire", "--phone"],
        ));
        assert_eq!(held.code, 0, "{held:?}");
        granted.push(granted_serial(&held.stdout));
        let released = run(for_owner(&sandbox, &wt, lead.pid(), &["release"]));
        assert_eq!(released.code, 0, "{released:?}");
    }

    // Never-granted phones first (by serial), then the one granted longest ago.
    assert_eq!(
        granted,
        ["FAKEPHONE01", "FAKEPHONE02", "FAKEPHONE03", "FAKEPHONE01"]
    );
}
