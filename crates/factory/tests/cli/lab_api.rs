//! An emulator of an API level, with `--api`: an AVD per slot and level, made on first use from an
//! installed system image, within `maxEmulators`; a level with no image fails at once.

use std::fs;
use std::path::Path;

use super::lab::{for_owner, lab, owned};
use crate::support::world::{World, poll_until};
use crate::support::{Run, Sandbox, finish, run, spawn};

/// The lab with system images of API 34 and 35 installed, the machine's own being 35's; one
/// emulator may run.
pub(crate) fn with_images() -> (Sandbox, World) {
    let (sandbox, world) = lab();
    for image in ["android-34/google_apis", "android-35/google_apis"] {
        install(&sandbox, image);
    }
    (sandbox, world)
}

/// Installs system image `image`, as `<level>/<tag>`.
pub(crate) fn install(sandbox: &Sandbox, image: &str) {
    fs::create_dir_all(sandbox.path(format!("home/Android/Sdk/system-images/{image}/x86_64")))
        .expect("install a system image");
}

/// Runs a command on an emulator from `wt`, with `api` as its further options.
pub(crate) fn run_on(sandbox: &Sandbox, wt: &Path, api: &[&str]) {
    let args = [&["run", "--quiet", "--emulator"], api, &["--", "printenv"]].concat();
    granted(&owned(sandbox, wt, &args));
}

/// What each call of `tool` was given for `flag`, in order.
pub(crate) fn given(sandbox: &Sandbox, tool: &str, flag: &str) -> Vec<String> {
    sandbox
        .calls(tool)
        .iter()
        .filter_map(|call| {
            let at = call.iter().position(|a| a == flag)?;
            call.get(at + 1).cloned()
        })
        .collect()
}

pub(crate) fn granted(out: &Run) {
    assert_eq!(out.code, 0, "{out:?}");
    assert!(
        out.stdout.contains("ANDROID_SERIAL=emulator-5580"),
        "{out:?}"
    );
}

#[test]
fn a_level_gets_an_avd_of_its_own_kept_for_the_next_request_within_the_one_slot() {
    let (sandbox, world) = with_images();
    let wt = world.worktree("plain-a");
    run_on(&sandbox, &wt, &[]);
    // The idle emulator is of the machine's level: it stops for one of level 34, in its slot.
    run_on(&sandbox, &wt, &["--api", "34"]);
    // One of the level runs: it is taken as it is.
    run_on(&sandbox, &wt, &["--api", "34"]);
    // Any emulator is the machine's own again, and so is one of the machine's level.
    run_on(&sandbox, &wt, &[]);
    run_on(&sandbox, &wt, &["--api", "35"]);

    assert_eq!(
        given(&sandbox, "systemd-run", "-avd"),
        ["devlab-0", "devlab-0-api34", "devlab-0"]
    );
    assert_eq!(
        given(&sandbox, "avdmanager", "-k"),
        [
            "system-images;android-35;google_apis;x86_64",
            "system-images;android-34;google_apis;x86_64"
        ]
    );
    // Each stop saved its snapshot, so an AVD that booted before boots quick.
    assert_eq!(
        world.read("boots"),
        "devlab-emu-0 cold\ndevlab-emu-0 cold\ndevlab-emu-0 quick\n"
    );
}

#[test]
fn another_level_waits_for_the_slots_last_emulator_to_end() {
    let (sandbox, world) = with_images();
    let wt = world.worktree("plain-a");
    run_on(&sandbox, &wt, &[]);
    // systemd says the old emulator is not active, but still holds its unit's name.
    world.apply("break systemd-run ending").unwrap();
    run_on(&sandbox, &wt, &["--api", "34"]);
    assert_eq!(world.read("boots").lines().count(), 2);
}

#[test]
fn a_level_with_no_image_fails_at_once_with_the_levels_there_are_and_the_command() {
    let (sandbox, world) = with_images();
    let wt = world.worktree("plain-a");
    let out = owned(
        &sandbox,
        &wt,
        &["run", "--emulator", "--api", "33", "--", "true"],
    );
    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(
        out.stderr,
        "devlab: no x86_64 system image of API 33 is installed (installed: 34, 35); install one with: sdkmanager \"system-images;android-33;google_apis;x86_64\"\n",
        "{out:?}"
    );
    assert!(sandbox.calls("avdmanager").is_empty());
}

#[test]
fn a_lease_on_another_level_is_refused_and_the_cap_bounds_every_level() {
    let (sandbox, world) = with_images();
    let (wt, other) = (world.worktree("plain-a"), world.worktree("plain-b"));
    granted(&owned(
        &sandbox,
        &wt,
        &["acquire", "--quiet", "--api", "34"],
    ));
    let refused = owned(&sandbox, &wt, &["run", "--api", "35", "--", "true"]);
    assert_eq!(refused.code, 2, "{refused:?}");
    assert!(
        refused.stderr.contains(
            "lease 1 of this worktree already holds emulator emulator-5580, not an API 35 emulator: run devlab release first"
        ),
        "{refused:?}"
    );
    let full = owned(&sandbox, &other, &["acquire", "--api", "35", "--wait", "0"]);
    assert_eq!(full.code, 75, "{full:?}");
    assert!(
        full.stderr.contains("the emulator cap (1) is reached"),
        "{full:?}"
    );
}

#[test]
fn a_failed_boot_of_a_level_loses_that_avds_snapshot_and_boots_cold_again() {
    let (sandbox, world) = with_images();
    let wt = world.worktree("plain-a");
    let run_on = |api: &str| {
        granted(&owned(
            &sandbox,
            &wt,
            &["run", "--quiet", "--api", api, "--", "printenv"],
        ));
    };
    run_on("34");
    run_on("35");
    let snapshot = |avd: &str| {
        let avds = sandbox.path("home/.android/avd");
        avds.join(format!("{avd}.avd/snapshots/default_boot"))
            .exists()
    };
    assert!(snapshot("devlab-0-api34"), "the first boot saved none");

    world.apply("stall emulator-5580").unwrap();
    let child = spawn(for_owner(
        &sandbox,
        &wt,
        std::process::id(),
        &["acquire", "--api", "34"],
    ));
    let booting = poll_until(|| world.read("boots").lines().count() == 3);
    assert!(booting, "{}", world.read("boots"));
    let died = run(sandbox.command("systemctl", &["--user", "stop", "devlab-emu-0"]));
    assert_eq!(died.code, 0, "{died:?}");
    let out = finish(child);

    assert_eq!(out.code, 77, "{out:?}");
    assert!(!snapshot("devlab-0-api34"), "the failed snapshot stays");
    assert!(snapshot("devlab-0"), "another AVD lost its snapshot");
    fs::write(sandbox.path("world/stalled"), "").unwrap();
    run_on("34");
    assert!(world.read("boots").ends_with("quick\ndevlab-emu-0 cold\n"));
}
