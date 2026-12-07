//! Reserved devices (Factory#212): serials the machine config's `reservedDevices` names, such
//! as a tablet that stays plugged in as a desk display. The lab never touches one: status
//! doesn't list it, no grant takes it, it is neither prepped nor probed, it counts toward no
//! cap and it raises no USB debugging alert.

use std::path::PathBuf;

use crate::lab::{devlab, lab, owned, write_machine_config};
use crate::lab_usb::plug_usb;
use crate::support::world::{World, poll_until};
use crate::support::{Sandbox, run};

const TABLET: &str = "FAKETABLET01";
const PLUG_TABLET: &str = "plug FAKETABLET01 device usb:1-9 model:Tab_A transport_id:9";
const PLUG_PIXEL: &str = "plug FAKEPHONE01 device usb:1-1 model:Pixel_8 transport_id:1";

/// A lab whose machine config reserves the tablet, with phones probed ten times a second, and
/// its daemon running and following adb.
fn reserving() -> (Sandbox, World, PathBuf) {
    let (sandbox, world) = lab();
    write_machine_config(
        &sandbox,
        r#""readinessCheckSec": 0.1, "reservedDevices": ["FAKETABLET01"]"#,
    );
    let wt = world.worktree("plain-reserved");
    let status = run(devlab(&sandbox, &wt, &["status"]));
    assert_eq!(status.code, 0, "{status:?}");
    (sandbox, world, wt)
}

/// Plugs `plugs` in, the tablet first, and waits until status lists the Pixel: the daemon has
/// seen every list before it.
fn plugged(world: &World, sandbox: &Sandbox, wt: &std::path::Path, plugs: &[&str]) {
    for plug in plugs {
        world.apply(plug).unwrap();
    }
    assert!(
        poll_until(|| run(devlab(sandbox, wt, &["status"]))
            .stdout
            .contains("FAKEPHONE01")),
        "the daemon never listed the Pixel"
    );
}

#[test]
fn status_and_its_json_leave_a_reserved_device_out() {
    let (sandbox, world, wt) = reserving();
    plugged(&world, &sandbox, &wt, &[PLUG_TABLET, PLUG_PIXEL]);

    let text = run(devlab(&sandbox, &wt, &["status"]));
    let json = run(devlab(&sandbox, &wt, &["status", "--json"]));

    assert_eq!(text.code, 0, "{text:?}");
    assert!(!text.stdout.contains(TABLET), "{text:?}");
    assert_eq!(json.code, 0, "{json:?}");
    assert!(json.stdout.contains("FAKEPHONE01"), "{json:?}");
    assert!(!json.stdout.contains(TABLET), "{json:?}");
}

#[test]
fn acquire_and_run_are_never_granted_a_reserved_device_though_it_is_the_only_one() {
    let (sandbox, world) = lab();
    write_machine_config(&sandbox, r#""reservedDevices": ["FAKETABLET01"]"#);
    // Plugged in before the daemon starts: the first list it follows shows the tablet alone.
    world.apply(PLUG_TABLET).unwrap();
    let wt = world.worktree("plain-reserved");

    let acquired = owned(&sandbox, &wt, &["acquire", "--phone", "--wait", "2"]);
    let ran = owned(
        &sandbox,
        &wt,
        &["run", "--phone", "--wait", "2", "--", "true"],
    );

    assert_eq!(acquired.code, 75, "{acquired:?}");
    assert!(!acquired.stdout.contains(TABLET), "{acquired:?}");
    assert_eq!(ran.code, 75, "{ran:?}");
    assert!(!ran.stdout.contains(TABLET), "{ran:?}");
}

#[test]
fn a_reserved_device_is_neither_prepped_nor_probed() {
    let (sandbox, world, wt) = reserving();
    plugged(&world, &sandbox, &wt, &[PLUG_TABLET, PLUG_PIXEL]);
    // Some rounds of re-checks, ten a second, after the Pixel's own prep and probe.
    let probes_of_pixel = || {
        sandbox
            .calls("adb")
            .iter()
            .filter(|c| c.iter().any(|a| a == "FAKEPHONE01"))
            .count()
    };
    let first = probes_of_pixel();
    assert!(
        poll_until(|| probes_of_pixel() > first + 3),
        "no re-check ran"
    );

    assert_no_adb_call_to_the_tablet(&sandbox);
}

#[test]
fn the_per_owner_device_cap_counts_no_reserved_device() {
    let (sandbox, world, wt) = reserving();
    // Two phones and the tablet: all phones but one is one phone, not the two that counting
    // the tablet would make.
    plugged(
        &world,
        &sandbox,
        &wt,
        &[
            PLUG_TABLET,
            "plug FAKEPHONE02 device usb:1-2 model:Pixel_7 transport_id:2",
            PLUG_PIXEL,
        ],
    );
    let first = owned(&sandbox, &wt, &["acquire", "--phone", "--quiet"]);
    assert_eq!(first.code, 0, "{first:?}");

    let second = owned(
        &sandbox,
        &world.worktree("plain-reserved-b"),
        &["acquire", "--phone", "--wait", "0"],
    );

    assert_eq!(second.code, 75, "{second:?}");
    assert!(
        second
            .stderr
            .contains("already holds 1 device(s); 1 more would pass its cap of 1"),
        "{second:?}"
    );
}

#[test]
fn a_reserved_device_with_usb_debugging_off_raises_no_alert() {
    let (sandbox, _world, wt) = reserving();
    // Both of a known Android vendor and unlisted by adb; only the phone may be said hidden.
    plug_usb(&sandbox, "1-9", "18d1", TABLET);
    plug_usb(&sandbox, "1-2", "04e8", "SAMSUNG0001");

    let mut text = String::new();
    let shown = poll_until(|| {
        text = run(devlab(&sandbox, &wt, &["status"])).stdout;
        text.contains("SAMSUNG0001")
    });
    assert!(shown, "{text}");
    assert!(!text.contains(TABLET), "{text}");
    // The Samsung is counted with its USB debugging off; the reserved tablet is not counted.
    let mut feed = serde_json::Value::Null;
    assert!(
        poll_until(|| {
            feed = crate::cockpit::feed(&sandbox);
            crate::cockpit::row(&feed, "lab", "phones")["text"] == "0/1 ready"
        }),
        "{feed}"
    );
}

#[test]
fn prep_named_a_reserved_device_leaves_it_alone_and_says_so() {
    let (sandbox, world, wt) = reserving();
    plugged(&world, &sandbox, &wt, &[PLUG_TABLET, PLUG_PIXEL]);

    let out = run(devlab(&sandbox, &wt, &["prep", TABLET]));
    let checked = run(devlab(&sandbox, &wt, &["check", TABLET]));

    assert_eq!(
        (out.code, out.stdout.as_str()),
        (0, "FAKETABLET01: reserved: devlab leaves it alone\n"),
        "{out:?}"
    );
    assert!(!checked.stdout.contains("ready"), "{checked:?}");
    assert_no_adb_call_to_the_tablet(&sandbox);
}

#[test]
fn a_lease_that_held_a_device_before_it_was_reserved_lets_it_go_with_no_new_list() {
    let (sandbox, world) = lab();
    write_machine_config(&sandbox, r#""maxDevicesPerOwner": 1"#);
    let wt = world.worktree("plain-reserved");
    world.apply(PLUG_TABLET).unwrap();
    let held = owned(
        &sandbox,
        &wt,
        &["acquire", "--phone", "--wait", "5", "--quiet"],
    );
    assert_eq!(held.code, 0, "{held:?}");
    assert!(held.stdout.contains(TABLET), "{held:?}");
    plugged(&world, &sandbox, &wt, &[PLUG_PIXEL]);

    // Reserved while its lease still holds it, and adb shows no list after.
    write_machine_config(
        &sandbox,
        r#""maxDevicesPerOwner": 1, "reservedDevices": ["FAKETABLET01"]"#,
    );

    let text = run(devlab(&sandbox, &wt, &["status"]));
    assert!(!text.stdout.contains(TABLET), "{text:?}");
    let json = run(devlab(&sandbox, &wt, &["status", "--json"]));
    assert!(!json.stdout.contains(TABLET), "{json:?}");
    let feed = crate::cockpit::feed(&sandbox);
    assert_eq!(
        crate::cockpit::row(&feed, "lab", "phones")["text"],
        "1/1 ready",
        "the Pixel alone: {feed}"
    );
    let more = owned(
        &sandbox,
        &world.worktree("plain-reserved-b"),
        &["acquire", "--phone", "--wait", "5"],
    );
    assert_eq!(more.code, 0, "{more:?}");
    assert!(more.stdout.contains("FAKEPHONE01"), "{more:?}");
}

#[test]
fn an_emulator_serial_reserved_is_one_devlab_never_boots() {
    let (sandbox, world) = lab();
    write_machine_config(&sandbox, r#""reservedDevices": ["emulator-5580"]"#);
    let wt = world.worktree("plain-reserved");

    let got = owned(&sandbox, &wt, &["acquire", "--emulator", "--quiet"]);

    assert_eq!(got.code, 0, "{got:?}");
    assert!(
        got.stdout.contains("export ANDROID_SERIAL=emulator-5582"),
        "{got:?}"
    );
}

#[test]
fn an_error_elsewhere_in_the_machine_config_keeps_the_reservation() {
    let (sandbox, world, _wt) = reserving();
    write_machine_config(
        &sandbox,
        r#""readinessCheckSec": 0.1, "reservedDevices": ["FAKETABLET01"], "waitSec": "soon""#,
    );
    world.apply(PLUG_TABLET).unwrap();
    world.apply(PLUG_PIXEL).unwrap();

    // The Pixel is prepped and probed; the tablet beside it is not, though the config is broken.
    let pixel_calls = || {
        sandbox
            .calls("adb")
            .iter()
            .filter(|c| c.iter().any(|a| a == "FAKEPHONE01"))
            .count()
    };
    assert!(
        poll_until(|| pixel_calls() > 3),
        "the Pixel was never probed"
    );
    assert_no_adb_call_to_the_tablet(&sandbox);
}

/// No adb call the fake recorded names the tablet.
fn assert_no_adb_call_to_the_tablet(sandbox: &Sandbox) {
    let touched: Vec<Vec<String>> = sandbox
        .calls("adb")
        .into_iter()
        .filter(|c| c.iter().any(|a| a.contains(TABLET)))
        .collect();
    assert!(touched.is_empty(), "{touched:?}");
}
