//! An AVD follows the machine config (PeekaBus#2415): its guest's memory at its next boot, and the
//! image it is made from at its next start, never while its emulator runs or is leased.

use std::fs;
use std::path::PathBuf;

use super::lab::{owned, write_machine_config};
use super::lab_api::{given, granted, install, run_on, with_images};
use super::lab_own::board;
use crate::support::Sandbox;

fn avd(sandbox: &Sandbox, name: &str) -> PathBuf {
    sandbox.path(format!("home/.android/avd/{name}.avd"))
}

fn config_ini(sandbox: &Sandbox, name: &str) -> String {
    fs::read_to_string(avd(sandbox, name).join("config.ini")).expect("read config.ini")
}

/// Leaves a file in AVD `name`, as its guest's data.
fn put_data(sandbox: &Sandbox, name: &str) -> PathBuf {
    let data = avd(sandbox, name).join("userdata-qemu.img");
    fs::write(&data, "an app and its login").expect("write the AVD's data");
    data
}

#[test]
fn a_changed_guest_memory_applies_at_the_next_boot_which_is_cold_once() {
    let (sandbox, world) = with_images();
    let wt = world.worktree("plain-a");
    run_on(&sandbox, &wt, &[]);
    assert!(config_ini(&sandbox, "devlab-0").contains("hw.ramSize=2560\n"));
    let data = put_data(&sandbox, "devlab-0");

    write_machine_config(&sandbox, r#""emulatorGuestMB": 4096"#);
    // The one that runs is taken as it is.
    run_on(&sandbox, &wt, &[]);
    assert!(config_ini(&sandbox, "devlab-0").contains("hw.ramSize=2560\n"));
    // Its slot boots another AVD, and then this one again: cold, then quick as before.
    run_on(&sandbox, &wt, &["--api", "34"]);
    run_on(&sandbox, &wt, &[]);
    let ini = config_ini(&sandbox, "devlab-0");
    assert!(ini.contains("hw.ramSize=4096\n"), "{ini}");
    assert_eq!(ini.matches("hw.ramSize").count(), 1, "{ini}");
    run_on(&sandbox, &wt, &["--api", "34"]);
    run_on(&sandbox, &wt, &[]);
    assert_eq!(
        given(&sandbox, "systemd-run", "-avd"),
        [
            "devlab-0",
            "devlab-0-api34",
            "devlab-0",
            "devlab-0-api34",
            "devlab-0"
        ]
    );
    let boots = world.read("boots").replace("devlab-emu-0 ", "");
    assert_eq!(boots, "cold\ncold\ncold\nquick\nquick\n");
    assert!(data.exists(), "a new memory lost the AVD's data");
}

#[test]
fn a_changed_image_remakes_the_slots_own_avd_at_its_next_start_not_under_a_lease() {
    let (sandbox, world) = with_images();
    install(&sandbox, "android-36/google_apis");
    let wt = world.worktree("plain-a");
    granted(&owned(&sandbox, &wt, &["acquire", "--quiet", "--emulator"]));
    let data = put_data(&sandbox, "devlab-0");

    write_machine_config(
        &sandbox,
        r#""emulatorImage": "system-images;android-36;google_apis;x86_64""#,
    );
    // The lease keeps the emulator it holds, which is still one of API 35.
    run_on(&sandbox, &wt, &["--api", "35"]);
    let refused = owned(&sandbox, &wt, &["run", "--api", "36", "--", "true"]);
    assert_eq!(refused.code, 2, "{refused:?}");
    assert_eq!(owned(&sandbox, &wt, &["release"]).code, 0);
    // So does any request while it runs on, idle.
    run_on(&sandbox, &wt, &[]);
    assert!(data.exists(), "the AVD was remade while its emulator ran");
    assert_eq!(given(&sandbox, "avdmanager", "-k").len(), 1);

    // One for the new level starts it anew, from the new image.
    run_on(&sandbox, &wt, &["--api", "36"]);
    assert!(!data.exists(), "the data of the old image is still there");
    let ini = config_ini(&sandbox, "devlab-0");
    assert!(ini.contains("android-36/google_apis/x86_64"), "{ini}");
    assert!(ini.contains("hw.ramSize=2560\n"), "{ini}");
    // The old level has an AVD of its own from now on.
    run_on(&sandbox, &wt, &["--api", "35"]);
    assert_eq!(
        given(&sandbox, "systemd-run", "-avd"),
        ["devlab-0", "devlab-0", "devlab-0-api35"]
    );
    assert_eq!(world.read("boots"), "devlab-emu-0 cold\n".repeat(3));
}

#[test]
fn an_image_that_is_not_installed_fails_the_start_and_keeps_the_avd() {
    let (sandbox, world) = with_images();
    let wt = world.worktree("plain-a");
    run_on(&sandbox, &wt, &[]);
    run_on(&sandbox, &wt, &["--api", "34"]);
    let data = put_data(&sandbox, "devlab-0");
    write_machine_config(
        &sandbox,
        r#""emulatorImage": "system-images;android-36;google_apis;x86_64""#,
    );
    let out = owned(&sandbox, &wt, &["run", "--emulator", "--", "true"]);
    assert_eq!(out.code, 77, "{out:?}");
    assert!(
        out.stderr.contains(
            "emulatorImage system-images;android-36;google_apis;x86_64 is not installed; install it with: sdkmanager"
        ),
        "{out:?}"
    );
    assert!(data.exists(), "the AVD lost its data for no new one");
    // The emulator that was to make way still runs: it idles on as before, to be lent or stopped.
    let board = board(&sandbox, &wt);
    let running = &board["devices"][0];
    assert_eq!(running["serial"], "emulator-5580", "{board}");
    let holder = running["holder"].as_str().unwrap_or_default();
    assert!(holder.starts_with("idle "), "{board}");
    run_on(&sandbox, &wt, &["--api", "34"]);
    assert_eq!(
        given(&sandbox, "systemd-run", "-avd"),
        ["devlab-0", "devlab-0-api34"]
    );
}

#[test]
fn an_avd_stays_while_the_config_names_no_image_though_a_newer_one_is_installed() {
    let (sandbox, world) = with_images();
    write_machine_config(&sandbox, r#""emulatorImage": """#);
    let wt = world.worktree("plain-a");
    run_on(&sandbox, &wt, &[]);
    install(&sandbox, "android-36/google_apis");
    run_on(&sandbox, &wt, &["--api", "34"]);
    let data = put_data(&sandbox, "devlab-0");
    run_on(&sandbox, &wt, &[]);
    assert!(data.exists(), "an image nobody named replaced the AVD");
    assert_eq!(
        given(&sandbox, "avdmanager", "-k"),
        [
            "system-images;android-35;google_apis;x86_64",
            "system-images;android-34;google_apis;x86_64"
        ]
    );
}

#[test]
fn a_level_avd_follows_a_better_image_of_its_level_and_a_play_store_one_will_do() {
    let (sandbox, world) = with_images();
    install(&sandbox, "android-29/google_apis_playstore");
    let wt = world.worktree("plain-a");
    run_on(&sandbox, &wt, &["--api", "29"]);
    let data = put_data(&sandbox, "devlab-0-api29");
    install(&sandbox, "android-29/google_apis");
    // The one that runs is of the level, whatever its image.
    run_on(&sandbox, &wt, &["--api", "29"]);
    assert!(data.exists(), "the AVD was remade while its emulator ran");
    run_on(&sandbox, &wt, &["--api", "34"]);
    run_on(&sandbox, &wt, &["--api", "29"]);
    assert!(!data.exists(), "the data of the old image is still there");
    assert_eq!(
        given(&sandbox, "avdmanager", "-k"),
        [
            "system-images;android-29;google_apis_playstore;x86_64",
            "system-images;android-34;google_apis;x86_64",
            "system-images;android-29;google_apis;x86_64"
        ]
    );
}
