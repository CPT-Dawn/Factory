//! Emulator quick-boot snapshots (#309): an emulator stopped after it booted saves its
//! `default_boot` snapshot and its next start loads it; one whose boot never finished is
//! stopped without saving one and its AVD's snapshot is removed, so its next start boots cold
//! instead of loading the state that failed. The world's systemd-run notes each start as
//! `<unit> quick` or `<unit> cold` in `world/boots`, by whether the snapshot was there.

use std::fs;
use std::path::PathBuf;

use super::lab::{boot_in_background, lab, owned, stop_daemon, write_machine_config};
use crate::support::world::poll_until;
use crate::support::{Sandbox, finish, run};

/// AVD `devlab-0`'s quick-boot snapshot.
fn snapshot(sandbox: &Sandbox) -> PathBuf {
    sandbox.path("home/.android/avd/devlab-0.avd/snapshots/default_boot")
}

/// AVD `devlab-0` as an earlier boot left it: made, with a quick-boot snapshot saved.
fn seed_snapshot(sandbox: &Sandbox) {
    let avd = sandbox.path("home/.android/avd/devlab-0.avd");
    fs::create_dir_all(snapshot(sandbox)).expect("make the snapshot");
    fs::write(avd.join("config.ini"), "avd.ini.encoding=UTF-8\n").expect("write config.ini");
}

/// Whether adb was asked to `emu kill` emulator-5580, which saves its snapshot.
fn emu_killed(sandbox: &Sandbox) -> bool {
    let kill = ["-s", "emulator-5580", "emu", "kill"]
        .map(str::to_owned)
        .to_vec();
    sandbox.calls("adb").contains(&kill)
}

#[test]
fn an_emulator_that_exits_while_booting_loses_its_snapshot_and_the_next_boot_is_cold() {
    let (sandbox, world) = lab();
    seed_snapshot(&sandbox);
    let wt = world.worktree("plain-a");
    world.apply("stall emulator-5580").unwrap();
    let child = boot_in_background(&sandbox, &wt, "--emulator");

    // The emulator's process dies while it boots: its unit ends.
    let died = run(sandbox.command("systemctl", &["--user", "stop", "devlab-emu-0"]));
    assert_eq!(died.code, 0, "{died:?}");
    let out = finish(child);
    assert_eq!(out.code, 77, "{out:?}");
    assert!(
        !snapshot(&sandbox).exists(),
        "the snapshot that failed is still there"
    );
    assert!(!emu_killed(&sandbox), "{:?}", sandbox.calls("adb"));

    fs::write(sandbox.path("world/stalled"), "").unwrap();
    let again = owned(&sandbox, &wt, &["acquire", "--emulator", "--quiet"]);
    assert_eq!(again.code, 0, "{again:?}");
    assert_eq!(
        world.read("boots"),
        "devlab-emu-0 quick\ndevlab-emu-0 cold\n"
    );
}

#[test]
fn an_emulator_a_dead_daemon_left_booting_is_killed_unsaved_and_boots_cold_again() {
    let (sandbox, world) = lab();
    seed_snapshot(&sandbox);
    let wt = world.worktree("plain-a");
    world.apply("stall emulator-5580").unwrap();
    let child = boot_in_background(&sandbox, &wt, "--emulator");
    stop_daemon(&sandbox);

    // The next daemon stops the half-booted emulator its dead one left, and the caller's
    // acquire boots a new one.
    let rebooted = poll_until(|| sandbox.calls("systemd-run").len() == 2);
    assert!(rebooted, "{:?}", sandbox.calls("systemd-run"));
    assert_eq!(
        world.read("boots"),
        "devlab-emu-0 quick\ndevlab-emu-0 cold\n"
    );
    assert!(!emu_killed(&sandbox), "{:?}", sandbox.calls("adb"));

    world.settle_trackers();
    fs::write(sandbox.path("world/stalled"), "").unwrap();
    let again = finish(child);
    assert_eq!(again.code, 0, "{again:?}");
}

#[test]
fn a_booted_emulator_stopped_when_idle_saves_its_snapshot_and_boots_quick_again() {
    let (sandbox, world) = lab();
    // 0.02 minutes: about a second.
    write_machine_config(&sandbox, r#""emulatorIdleMin": 0.02"#);
    let wt = world.worktree("plain-idle");
    let held = owned(&sandbox, &wt, &["acquire", "--emulator", "--quiet"]);
    assert_eq!(held.code, 0, "{held:?}");
    assert_eq!(owned(&sandbox, &wt, &["release"]).code, 0);

    let saved = poll_until(|| snapshot(&sandbox).exists());
    assert!(saved, "{:?}", sandbox.calls("adb"));
    assert!(emu_killed(&sandbox), "{:?}", sandbox.calls("adb"));
    let forgotten = poll_until(|| {
        owned(&sandbox, &wt, &["status"])
            .stdout
            .starts_with("devices: none attached\n")
    });
    assert!(forgotten, "{:?}", owned(&sandbox, &wt, &["status"]));

    let again = owned(&sandbox, &wt, &["acquire", "--emulator", "--quiet"]);
    assert_eq!(again.code, 0, "{again:?}");
    assert_eq!(
        world.read("boots"),
        "devlab-emu-0 cold\ndevlab-emu-0 quick\n"
    );
}
