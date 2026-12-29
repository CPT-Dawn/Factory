//! No emulator stays `booting` without a boot (#370): one whose lease lost its emulator, one whose
//! lease ended while it booted, and one whose boot ended with its row still there.

use std::fs;
use std::path::Path;

use crate::lab::{Agent, boot_in_background, for_owner, lab, owned, waiting, write_machine_config};
use crate::support::world::poll_until;
use crate::support::{Sandbox, finish, run, seed, spawn};

/// The room `factory status --json` shows booked for emulators still booting, in MB.
fn booked_mb(sandbox: &Sandbox) -> serde_json::Value {
    let out = sandbox.factory(&["status", "--json"]);
    let status: serde_json::Value =
        serde_json::from_str(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"));
    status["lab"]["room"]["emulators_mb"].clone()
}

/// Waits until `devlab status` shows no emulator booting.
fn assert_none_boots(sandbox: &Sandbox, dir: &Path) {
    let status = || owned(sandbox, dir, &["status"]).stdout;
    let none = poll_until(|| !status().contains(" booting "));
    assert!(none, "it stays booting: {}", status());
}

/// A flow powers its lease's emulator off, and the lease still holds the serial: the next
/// request boots another one, where it once booted that serial and died on
/// `UNIQUE constraint failed: lease_devices.serial` with its emulator left booting.
#[test]
fn an_emulator_powered_off_inside_its_lease_is_not_booted_for_another() {
    let (sandbox, world) = lab();
    let (a, b) = (Agent::start(), Agent::start());
    let [wa, wb] = ["plain-a", "plain-b"].map(|n| world.worktree(n));
    let ask = ["acquire", "--emulator", "--quiet"];
    let held = run(for_owner(&sandbox, &wa, a.pid(), &ask));
    assert!(held.stdout.contains("emulator-5580"), "{held:?}");
    let off = run(sandbox.command("systemctl", &["--user", "stop", "devlab-emu-0"]));
    assert_eq!(off.code, 0, "{off:?}");

    let next = run(for_owner(&sandbox, &wb, b.pid(), &ask));

    assert_eq!(next.code, 0, "{next:?}");
    assert!(
        next.stdout.contains("export ANDROID_SERIAL=emulator-5582"),
        "{next:?}"
    );
    assert_none_boots(&sandbox, &wa);
}

/// The lease ends while its emulator boots: the boot goes on, and the emulator is the next
/// request's.
#[test]
fn an_emulator_whose_lease_ended_while_it_booted_is_ready_for_the_next() {
    let (sandbox, world) = lab();
    let sandbox = sandbox.env("FACTORY_LOOK_MS", "200");
    let wt = world.worktree("plain-a");
    world.apply("stall emulator-5580").unwrap();
    let child = boot_in_background(&sandbox, &wt, "--emulator");
    let released = owned(&sandbox, &wt, &["release"]);
    assert_eq!(released.code, 0, "{released:?}");

    fs::write(sandbox.path("world/stalled"), "").unwrap();
    finish(child);

    assert_none_boots(&sandbox, &wt);
    let next = owned(&sandbox, &wt, &["acquire", "--emulator", "--quiet"]);
    assert_eq!(next.code, 0, "{next:?}");
    assert_eq!(sandbox.calls("systemd-run").len(), 1, "it booted again");
}

/// The lease ends while its emulator boots, and the emulator is killed before it has booted.
#[test]
fn an_emulator_killed_after_its_lease_ended_is_forgotten() {
    let (sandbox, world) = lab();
    let sandbox = sandbox.env("FACTORY_LOOK_MS", "200");
    let wt = world.worktree("plain-a");
    world.apply("stall emulator-5580").unwrap();
    let child = boot_in_background(&sandbox, &wt, "--emulator");
    let released = owned(&sandbox, &wt, &["release"]);
    assert_eq!(released.code, 0, "{released:?}");

    let killed = run(sandbox.command("systemctl", &["--user", "stop", "devlab-emu-0"]));
    assert_eq!(killed.code, 0, "{killed:?}");
    finish(child);

    assert_none_boots(&sandbox, &wt);
}

/// A boot whose hand-over the store refuses ends its lease with the emulator up and its row still
/// `booting`: lease 6685 of 24 December. The request that waits for its memory gets it.
#[test]
fn an_emulator_whose_hand_over_failed_is_forgotten_and_its_memory_goes_to_the_next() {
    let (sandbox, world) = lab();
    let sandbox = sandbox.env("FACTORY_LOOK_MS", "200");
    // Two places, and memory for one emulator.
    write_machine_config(
        &sandbox,
        r#""maxEmulators": 2, "hostFloorMB": 0, "emulatorRamMB": 2048"#,
    );
    sandbox.mem_available_mb(3072);
    let (a, c) = (Agent::start(), Agent::start());
    let [wa, wb, wc] = ["demo-a", "plain-b", "plain-c"].map(|n| world.worktree(n));
    let held = run(for_owner(
        &sandbox,
        &wa,
        a.pid(),
        &["acquire", "--no-device"],
    ));
    assert_eq!(held.code, 0, "{held:?}");
    world.apply("stall emulator-5580").unwrap();
    let booting = boot_in_background(&sandbox, &wb, "--emulator");
    // Stands in for a build that booted a serial another lease held (ADR 0004): that lease holds
    // the serial by the time the boot hands it over.
    let seeded = seed::write_with(
        &sandbox.path("state/factory/lab.db"),
        "INSERT INTO lease_devices (lease_id, serial, kind, model)
         SELECT MIN(id), 'emulator-5580', 'emulator', '' FROM leases",
        (),
    );
    assert_eq!(seeded, 1);
    assert_eq!(booked_mb(&sandbox), 2048);
    let next = spawn(for_owner(
        &sandbox,
        &wc,
        c.pid(),
        &["acquire", "--emulator", "--wait", "30"],
    ));
    let queued = poll_until(|| !waiting(&sandbox, &wc).is_empty());
    assert!(queued, "the second request never waited");

    fs::write(sandbox.path("world/stalled"), "").unwrap();
    let out = finish(booting);

    assert_eq!(out.code, 77, "{out:?}");
    let next = finish(next);
    assert_eq!(next.code, 0, "{next:?}");
    assert!(next.stderr.contains("memory"), "{next:?}");
    assert_none_boots(&sandbox, &wb);
    assert_eq!(booked_mb(&sandbox), 0);
    let kill = ["--user", "kill", "--signal=SIGKILL", "devlab-emu-0"]
        .map(str::to_owned)
        .to_vec();
    assert!(sandbox.calls("systemctl").contains(&kill), "it runs on");
}

/// An emulator nobody boots holds the one place, with no process: the next request gets it from
/// the daemon that ran all along.
#[test]
fn a_request_is_granted_once_an_emulator_no_boot_runs_for_is_forgotten() {
    let (sandbox, world) = lab();
    let wt = world.worktree("plain-a");
    assert_eq!(owned(&sandbox, &wt, &["gc"]).code, 0);
    // Stands in for the row a build before #370 left of a boot that had ended (ADR 0004): its
    // lease is gone, and so is its process.
    seed::write(
        &sandbox.path("state/factory/lab.db"),
        "INSERT INTO emulators (idx, serial, state) VALUES (0, 'emulator-5580', 'booting');",
    );

    let next = owned(
        &sandbox,
        &wt,
        &["acquire", "--emulator", "--quiet", "--wait", "20"],
    );

    assert_eq!(next.code, 0, "{next:?}");
    assert_none_boots(&sandbox, &wt);
}
