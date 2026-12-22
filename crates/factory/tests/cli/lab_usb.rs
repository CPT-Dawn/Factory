//! A phone with USB debugging off (#73): adb doesn't list it, so the daemon finds it on the USB
//! bus, read from a sysfs tree the test lays out under `FACTORY_SYSFS_ROOT`. It shows as "turn
//! on USB debugging" on the bar and in `devlab status`, and no grant takes it.

use std::path::Path;

use serde_json::Value;

use crate::lab::{devlab, lab, owned, write_machine_config};
use crate::support::world::{World, poll_until};
use crate::support::{Sandbox, run};

const PIXEL: &str = "plug FAKEPHONE01 device usb:1-1 model:Pixel_8";

/// The golden world with phones and the USB bus looked at ten times a second, its daemon running.
fn watching() -> (Sandbox, World) {
    let (sandbox, world) = lab();
    let sandbox = sandbox.env("FACTORY_ADB_BACKOFF_MS", "1000");
    write_machine_config(&sandbox, r#""readinessCheckSec": 0.1"#);
    let wt = world.worktree("plain-usb");
    let status = run(devlab(&sandbox, &wt, &["status"]));
    assert_eq!(status.code, 0, "{status:?}");
    (sandbox, world)
}

/// A USB device on the sandbox's bus, as sysfs shows one.
pub(super) fn plug_usb(sandbox: &Sandbox, name: &str, vendor: &str, serial: &str) {
    let dir = sandbox.path("sysfs/bus/usb/devices").join(name);
    std::fs::create_dir_all(&dir).expect("make the device");
    std::fs::write(dir.join("idVendor"), format!("{vendor}\n")).expect("write the vendor");
    std::fs::write(dir.join("serial"), format!("{serial}\n")).expect("write the serial");
}

fn unplug_usb(sandbox: &Sandbox, name: &str) {
    std::fs::remove_dir_all(sandbox.path("sysfs/bus/usb/devices").join(name))
        .expect("remove the device");
}

fn feed(sandbox: &Sandbox) -> Value {
    crate::cockpit::feed(sandbox)
}

/// The cockpit's phones: ready out of plugged in, those with USB debugging off counted.
fn phones(feed: &Value) -> String {
    crate::cockpit::row(feed, "lab", "phones")["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

fn feed_until(sandbox: &Sandbox, mut done: impl FnMut(&Value) -> bool) -> (bool, Value) {
    let mut last = Value::Null;
    let ok = poll_until(|| {
        last = feed(sandbox);
        done(&last)
    });
    (ok, last)
}

fn status_text(sandbox: &Sandbox, world: &World) -> String {
    let out = run(devlab(sandbox, &world.worktree("plain-usb"), &["status"]));
    assert_eq!(out.code, 0, "{out:?}");
    out.stdout
}

#[test]
fn a_known_vendor_device_adb_does_not_list_counts_as_a_phone_not_ready_and_shows_in_status() {
    let (sandbox, world) = watching();
    plug_usb(&sandbox, "1-2", "04e8", "SAMSUNG0001");

    let (shown, last) = feed_until(&sandbox, |f| phones(f) == "0/1 ready");
    assert!(shown, "{last}");
    assert_eq!(
        crate::cockpit::row(&last, "lab", "phones")["tone"],
        "warn",
        "{last}"
    );

    let text = status_text(&sandbox, &world);
    let line = text
        .lines()
        .find(|l| l.contains("SAMSUNG0001"))
        .unwrap_or_else(|| panic!("no line for it in {text}"));
    assert!(
        line.contains("phone") && line.contains("turn on USB debugging"),
        "{text}"
    );

    // Turned on: adb lists it now while it stays on the bus, and it is a phone like any other:
    // never both the phone and its warning, not even in between.
    world
        .apply("plug SAMSUNG0001 device usb:1-2 model:Samsung")
        .unwrap();
    let mut doubled = Vec::new();
    let (cleared, last) = feed_until(&sandbox, |f| {
        if !phones(f).ends_with("/1 ready") {
            doubled.push(f.clone());
        }
        phones(f) == "1/1 ready"
    });
    assert!(cleared, "{last}");
    assert!(doubled.is_empty(), "{doubled:?}");
    assert!(!status_text(&sandbox, &world).contains("turn on USB debugging"));
}

#[test]
fn devices_that_are_no_hidden_phone_are_left_out() {
    let (sandbox, world) = watching();
    world.apply(PIXEL).unwrap();
    // The Pixel adb lists is on the bus too; a keyboard is no phone.
    plug_usb(&sandbox, "1-1", "18d1", "FAKEPHONE01");
    plug_usb(&sandbox, "1-3", "046d", "KEYBOARD01");
    plug_usb(&sandbox, "1-4", "2717", "XIAOMI0001");
    // Neither an interface, nor a device with no serial or a blank one, is a phone adb could list.
    std::fs::create_dir_all(sandbox.path("sysfs/bus/usb/devices/1-4:1.0")).unwrap();
    plug_usb(&sandbox, "1-6", "2d95", "");
    let bare = sandbox.path("sysfs/bus/usb/devices/1-7");
    std::fs::create_dir_all(&bare).unwrap();
    std::fs::write(bare.join("idVendor"), "22b8\n").unwrap();

    // The Pixel ready, and the Xiaomi alone with its USB debugging off.
    let (counted, last) = feed_until(&sandbox, |f| phones(f) == "1/2 ready");
    assert!(counted, "{last}");
    let text = status_text(&sandbox, &world);
    assert!(!text.contains("KEYBOARD01"), "{text}");
    assert_eq!(text.matches("turn on USB debugging").count(), 1, "{text}");
}

#[test]
fn a_phone_adb_lists_is_not_flagged_while_adb_s_stream_comes_back() {
    let (sandbox, world) = watching();
    world.apply(PIXEL).unwrap();
    plug_usb(&sandbox, "1-1", "18d1", "FAKEPHONE01");
    let (ready, last) = feed_until(&sandbox, |f| phones(f) == "1/1 ready");
    assert!(ready, "{last}");

    // With no list to go by, no phone is said to be missing from it.
    world.restart_trackers(|| {});
    let before = sandbox.calls("adb").len();
    assert!(poll_until(|| sandbox.calls("adb").len() >= before + 10));
    let last = feed(&sandbox);
    assert_eq!(phones(&last), "1/1 ready", "{last}");
    assert!(!status_text(&sandbox, &world).contains("turn on USB debugging"));
}

#[test]
fn a_leased_phone_that_left_adb_but_not_the_bus_is_one_phone_and_keeps_its_holder() {
    let (sandbox, world) = watching();
    world.apply(PIXEL).unwrap();
    let (ready, last) = feed_until(&sandbox, |f| phones(f) == "1/1 ready");
    assert!(ready, "{last}");
    let wt = world.worktree("plain-held");
    let held = owned(&sandbox, &wt, &["acquire", "--phone"]);
    assert_eq!(held.code, 0, "{held:?}");

    // Its USB debugging goes off under the lease: adb loses it, the bus still has it.
    plug_usb(&sandbox, "1-1", "18d1", "FAKEPHONE01");
    world.apply("unplug FAKEPHONE01").unwrap();
    assert!(poll_until(
        || status_text(&sandbox, &world).contains("turn on USB debugging")
    ));
    let text = status_text(&sandbox, &world);
    let lines: Vec<&str> = text.lines().filter(|l| l.contains("FAKEPHONE01")).collect();
    assert_eq!(lines.len(), 1, "{text}");
    assert!(
        lines[0].contains("turn on USB debugging") && lines[0].contains("lease 1 plain-held"),
        "{text}"
    );
    let (shown, last) = feed_until(&sandbox, |f| phones(f) == "0/1 ready");
    assert!(shown, "{last}");
    assert!(!last.to_string().contains("plain-held"), "{last}");
}

#[test]
fn a_phone_said_to_have_its_debugging_off_is_forgotten_when_unplugged_while_adb_is_away() {
    let (sandbox, world) = watching();
    plug_usb(&sandbox, "1-2", "04e8", "SAMSUNG0001");
    let (shown, last) = feed_until(&sandbox, |f| phones(f) == "0/1 ready");
    assert!(shown, "{last}");

    world.restart_trackers(|| unplug_usb(&sandbox, "1-2"));
    let (gone, last) = feed_until(&sandbox, |f| phones(f) == "0/0 ready");
    assert!(gone, "{last}");
}

#[test]
fn a_device_that_is_no_phone_does_not_keep_an_unplugged_phones_warning_while_adb_is_away() {
    let (sandbox, world) = watching();
    plug_usb(&sandbox, "1-2", "04e8", "SHARED0001");
    let (shown, last) = feed_until(&sandbox, |f| phones(f) == "0/1 ready");
    assert!(shown, "{last}");

    // The phone goes and a keyboard with its serial takes its port.
    world.restart_trackers(|| {
        unplug_usb(&sandbox, "1-2");
        plug_usb(&sandbox, "1-2", "046d", "SHARED0001");
    });
    let (gone, last) = feed_until(&sandbox, |f| phones(f) == "0/0 ready");
    assert!(gone, "{last}");
}

#[test]
fn no_grant_takes_a_phone_with_usb_debugging_off() {
    let (sandbox, world) = watching();
    plug_usb(&sandbox, "1-2", "04e8", "SAMSUNG0001");
    let (shown, last) = feed_until(&sandbox, |f| phones(f) == "0/1 ready");
    assert!(shown, "{last}");

    let refused = owned(
        &sandbox,
        &world.worktree("plain-usb"),
        &["acquire", "--phone", "--wait", "0"],
    );
    assert_eq!(refused.code, 75, "{refused:?}");
    assert!(!refused.stdout.contains("SAMSUNG0001"), "{refused:?}");
}

#[test]
fn the_sweep_runs_no_process() {
    let (sandbox, _world) = watching();
    plug_usb(&sandbox, "1-2", "04e8", "SAMSUNG0001");
    let (shown, last) = feed_until(&sandbox, |f| phones(f) == "0/1 ready");
    assert!(shown, "{last}");
    let before = sandbox.calls("adb").len();

    // Several sweeps later (it looks every tenth of a second), one more appears and goes.
    plug_usb(&sandbox, "1-5", "2d95", "VIVO0001");
    let (shown, last) = feed_until(&sandbox, |f| phones(f) == "0/2 ready");
    assert!(shown, "{last}");
    unplug_usb(&sandbox, "1-5");
    let (gone, last) = feed_until(&sandbox, |f| phones(f) == "0/1 ready");
    assert!(gone, "{last}");

    assert_eq!(
        sandbox.calls("adb").len(),
        before,
        "{:?}",
        sandbox.calls("adb")
    );
    assert!(Path::new(&sandbox.path("sysfs")).exists());
}

#[test]
fn a_usb_bus_that_cannot_be_read_keeps_the_last_phones_stale_since_its_last_read() {
    let (sandbox, _world) = watching();
    plug_usb(&sandbox, "1-2", "04e8", "SAMSUNG0001");
    let (shown, last) = feed_until(&sandbox, |f| phones(f) == "0/1 ready");
    assert!(shown, "{last}");

    // The bus goes unreadable: a file where its directory was.
    let bus = sandbox.path("sysfs/bus/usb/devices");
    std::fs::remove_dir_all(&bus).expect("remove the bus");
    std::fs::write(&bus, "").expect("put a file in its place");
    let lab_error = |f: &Value| {
        f["sections"]
            .as_array()
            .and_then(|s| s.iter().find(|s| s["id"] == "lab"))
            .and_then(|lab| lab["error"].as_str())
            .unwrap_or_default()
            .to_owned()
    };
    let (said, last) = feed_until(&sandbox, |f| lab_error(f) == "read failed");
    assert!(said, "{last}");
    assert_eq!(phones(&last), "0/1 ready", "the last phones found: {last}");
    assert!(
        crate::cockpit::section(&last, "lab")["stale_since"].is_string(),
        "{last}"
    );

    // Read again, empty: the phone is gone and so is the error.
    std::fs::remove_file(&bus).expect("remove the file");
    std::fs::create_dir_all(&bus).expect("bring the bus back");
    let (cleared, last) = feed_until(&sandbox, |f| {
        lab_error(f).is_empty() && phones(f) == "0/0 ready"
    });
    assert!(cleared, "{last}");
}
