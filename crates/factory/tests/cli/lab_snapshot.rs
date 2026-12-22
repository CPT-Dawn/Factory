//! Emulator quick-boot snapshots (#309): an emulator stopped after it booted saves its
//! `default_boot` snapshot and its next start loads it; one whose boot never finished is
//! stopped without saving one and its AVD's snapshot is removed, so its next start boots cold
//! instead of loading the state that failed. The world's systemd-run notes each start as
//! `<unit> quick` or `<unit> cold` in `world/boots`, by whether the snapshot was there. The AVDs
//! live in a folder whose name holds a space, so the commands devlab suggests must quote it.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use super::lab::{boot_in_background, lab_in, owned, stop_daemon, write_machine_config};
use crate::support::world::{World, poll_until};
use crate::support::{Sandbox, finish, run};

/// The folder ANDROID_AVD_HOME names.
const AVDS: &str = "home/Android AVDs";

/// [`lab_in`] a sandbox whose AVDs live in [`AVDS`].
fn lab() -> (Sandbox, World) {
    let sandbox = Sandbox::new();
    let avds = sandbox.path(AVDS);
    lab_in(
        sandbox
            .env("ANDROID_AVD_HOME", avds)
            .env("FACTORY_LOOK_MS", "200"),
    )
}

/// AVD `devlab-0`'s folder.
fn avd(sandbox: &Sandbox) -> PathBuf {
    sandbox.path(AVDS).join("devlab-0.avd")
}

/// AVD `devlab-0`'s quick-boot snapshot.
fn snapshot(sandbox: &Sandbox) -> PathBuf {
    avd(sandbox).join("snapshots/default_boot")
}

/// AVD `devlab-0` as an earlier boot left it: made, with a quick-boot snapshot saved.
fn seed_snapshot(sandbox: &Sandbox) {
    let avd = avd(sandbox);
    fs::create_dir_all(snapshot(sandbox)).expect("make the snapshot");
    fs::write(avd.join("config.ini"), "avd.ini.encoding=UTF-8\n").expect("write config.ini");
}

fn daemon_log(sandbox: &Sandbox) -> String {
    fs::read_to_string(sandbox.path("run/factory/daemon.log")).unwrap_or_default()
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
    // The boot under way outlasts any drain.
    let sandbox = sandbox.env("FACTORY_DRAIN_MS", "500");
    seed_snapshot(&sandbox);
    let wt = world.worktree("plain-a");
    world.apply("stall emulator-5580").unwrap();
    let child = boot_in_background(&sandbox, &wt, "--emulator");
    stop_daemon(&sandbox);

    // The next daemon stops the half-booted emulator its dead one left, and the caller's
    // acquire boots a new one. The fake logs its call before it notes the boot, so wait for
    // the boot note itself.
    let rebooted = poll_until(|| world.read("boots").lines().count() == 2);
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

#[test]
fn an_emulator_whose_unit_never_started_keeps_its_avds_snapshot() {
    let (sandbox, world) = lab();
    seed_snapshot(&sandbox);
    let wt = world.worktree("plain-a");
    world.apply("break systemd-run").unwrap();

    let out = owned(&sandbox, &wt, &["acquire", "--emulator", "--quiet"]);

    assert_eq!(out.code, 77, "{out:?}");
    assert!(
        snapshot(&sandbox).exists(),
        "a boot that never began lost its snapshot"
    );

    world.apply("mend systemd-run").unwrap();
    let again = owned(&sandbox, &wt, &["acquire", "--emulator", "--quiet"]);
    assert_eq!(again.code, 0, "{again:?}");
    assert_eq!(world.read("boots"), "devlab-emu-0 quick\n");
}

/// Makes AVD `devlab-0`'s folder and its snapshots folder read-only (`0o555`) or writable
/// again (`0o755`), as a read-only mount would.
fn lock_avd(sandbox: &Sandbox, mode: u32) {
    let snapshots = snapshot(sandbox).parent().unwrap().to_path_buf();
    for dir in [snapshots.parent().unwrap(), &snapshots] {
        fs::set_permissions(dir, fs::Permissions::from_mode(mode)).unwrap();
    }
}

#[test]
fn a_snapshot_that_cannot_be_removed_is_logged_and_fails_the_next_start_until_it_is() {
    let (sandbox, world) = lab();
    seed_snapshot(&sandbox);
    let lock = |mode| lock_avd(&sandbox, mode);
    let wt = world.worktree("plain-a");
    world.apply("stall emulator-5580").unwrap();
    let child = boot_in_background(&sandbox, &wt, "--emulator");
    // The AVD's folder turns read-only while it boots: the cleanup can write nothing there.
    lock(0o555);

    let died = run(sandbox.command("systemctl", &["--user", "stop", "devlab-emu-0"]));
    assert_eq!(died.code, 0, "{died:?}");
    let out = finish(child);
    lock(0o755);

    assert_eq!(out.code, 77, "{out:?}");
    let named = format!("could not remove {}", snapshot(&sandbox).display());
    let logged = poll_until(|| daemon_log(&sandbox).contains(&named));
    assert!(logged, "{}", daemon_log(&sandbox));

    // The next start does not load the snapshot that failed: while it stays, the start fails.
    fs::write(sandbox.path("world/stalled"), "").unwrap();
    lock(0o555);
    let refused = owned(&sandbox, &wt, &["acquire", "--emulator", "--quiet"]);
    assert_eq!(refused.code, 77, "{refused:?}");
    let said = format!("devlab: could not start devlab-emu-0: {named}");
    assert!(refused.stderr.contains(&said), "{refused:?}");

    // The command it suggests removes the snapshot from the read-only folder whose name holds
    // a space.
    let suggested = refused
        .stderr
        .lines()
        .find_map(|l| l.split_once("; run: ").map(|(_, cmd)| cmd.to_owned()))
        .expect("a command to run");
    let ran = run(sandbox.command("sh", &["-c", &suggested]));
    lock(0o755);
    assert_eq!(ran.code, 0, "{suggested}: {ran:?}");
    assert!(
        !snapshot(&sandbox).exists(),
        "{suggested} left the snapshot"
    );

    let again = owned(&sandbox, &wt, &["acquire", "--emulator", "--quiet"]);
    assert_eq!(again.code, 0, "{again:?}");
    assert_eq!(
        world.read("boots"),
        "devlab-emu-0 quick\ndevlab-emu-0 cold\n"
    );
}

#[test]
fn an_emulator_that_would_not_stop_holds_its_place_until_a_later_try_stops_it() {
    let (sandbox, world) = lab();
    // The boot under way outlasts any drain, and the unit any wait for its end.
    let sandbox = sandbox
        .env("FACTORY_DRAIN_MS", "500")
        .env("FACTORY_UNIT_LOOK_MS", "100")
        .env("FACTORY_LOOK_MS", "1000");
    seed_snapshot(&sandbox);
    let wt = world.worktree("plain-a");
    world.apply("stall emulator-5580").unwrap();
    let mut child = boot_in_background(&sandbox, &wt, "--emulator");
    world.apply("break systemctl kill").unwrap();
    // The AVD's folder turns read-only too: the cleanup can write nothing there.
    lock_avd(&sandbox, 0o555);
    // The caller gives up, so no ask is left to start the AVD again, and the daemon dies.
    child.kill().unwrap();
    child.wait().unwrap();
    stop_daemon(&sandbox);

    // The next daemon cannot stop the half-booted emulator its dead one left. It says what to
    // do, and the emulator keeps its place, booting. Each try takes ten looks at the unit.
    let said = "devlab-emu-0 would not stop; \
                run: systemctl --user kill --signal=SIGKILL devlab-emu-0";
    let status = || owned(&sandbox, &wt, &["status"]).stdout;
    let logged =
        poll_until(|| status().contains(" booting ") && daemon_log(&sandbox).contains(said));
    assert!(logged, "{}\n{}", status(), daemon_log(&sandbox));

    // Once systemd can stop it, a later try does, though no start asks for the AVD.
    lock_avd(&sandbox, 0o755);
    world.apply("mend systemctl kill").unwrap();
    let active = || {
        run(sandbox.command(
            "systemctl",
            &["--user", "is-active", "--quiet", "devlab-emu-0"],
        ))
    };
    let stopped = poll_until(|| active().code != 0);
    assert!(stopped, "{:?}", active());
    let forgotten = poll_until(|| status().starts_with("devices: none attached\n"));
    assert!(forgotten, "{}", status());

    fs::write(sandbox.path("world/stalled"), "").unwrap();
    let again = owned(&sandbox, &wt, &["acquire", "--emulator", "--quiet"]);
    assert_eq!(again.code, 0, "{again:?}");
    assert_eq!(
        world.read("boots"),
        "devlab-emu-0 quick\ndevlab-emu-0 cold\n"
    );
}

#[test]
fn an_avd_whose_folder_is_read_only_does_not_boot() {
    let (sandbox, world) = lab();
    seed_snapshot(&sandbox);
    let wt = world.worktree("plain-a");
    lock_avd(&sandbox, 0o555);

    let out = owned(&sandbox, &wt, &["acquire", "--emulator", "--quiet"]);
    lock_avd(&sandbox, 0o755);

    // Its start could not note that a boot began, so a boot that failed could not be cleaned up.
    assert_eq!(out.code, 77, "{out:?}");
    let said = format!(
        "could not start devlab-emu-0: could not write {}",
        avd(&sandbox).join("devlab-discard-pending").display()
    );
    assert!(out.stderr.contains(&said), "{out:?}");
    assert!(
        sandbox.calls("systemd-run").is_empty(),
        "{:?}",
        sandbox.calls("systemd-run")
    );
    assert!(
        snapshot(&sandbox).exists(),
        "a boot that never began lost its snapshot"
    );
}
