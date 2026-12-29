//! A request that names a real phone, with `--serial` or `--model`: it gets that phone or waits for
//! it, saying who holds it or what is wrong with it, and fails at once when nobody has such a
//! phone. Its wait holds up no request another phone can serve, and none of those takes its phone.

use super::lab::{Caller, devlab, lab, write_machine_config};
use super::lab_reclaim::{Owner, owned_by};
use crate::support::world::{World, poll_until};
use crate::support::{Run, Sandbox};

/// The lab with two Pixels and a vivo, any of which one owner may hold.
fn three_phones() -> (Sandbox, World) {
    let (sandbox, world) = lab();
    write_machine_config(&sandbox, r#""maxDevicesPerOwner": 3"#);
    for (serial, model) in [
        ("FAKEPHONE01", "Pixel_8"),
        ("FAKEPHONE02", "Pixel_8"),
        ("FAKEPHONE03", "vivo_1907"),
    ] {
        world
            .apply(&format!("plug {serial} device usb:1-1 model:{model}"))
            .unwrap();
    }
    (sandbox, world)
}

/// An agent in a worktree of its own.
struct At<'a> {
    sandbox: &'a Sandbox,
    dir: std::path::PathBuf,
    owner: Owner,
}

impl<'a> At<'a> {
    fn new(sandbox: &'a Sandbox, world: &World, name: &str) -> At<'a> {
        At {
            sandbox,
            dir: world.worktree(name),
            owner: Owner::new(),
        }
    }

    fn devlab(&self, args: &[&str]) -> Run {
        owned_by(self.sandbox, &self.dir, &self.owner, args)
    }

    /// `devlab acquire <args>`, once it says `why` it waits.
    fn waits(&self, args: &[&str], why: &str) -> Caller {
        let args = [&["acquire", "--quiet", "--wait", "40"], args].concat();
        let mut cmd = devlab(self.sandbox, &self.dir, &args);
        cmd.env("DEVLAB_OWNER_PID", self.owner.pid().to_string());
        let caller = Caller::spawn(cmd);
        caller.await_said(why);
        caller
    }
}

fn got(out: &Run, serial: &str) {
    assert_eq!(out.code, 0, "{out:?}");
    assert!(
        out.stdout.contains(&format!("ANDROID_SERIAL={serial}\n")),
        "{out:?}"
    );
}

#[test]
fn a_run_gets_the_phone_it_names_by_serial_or_by_part_of_its_model() {
    let (sandbox, world) = three_phones();
    let a = At::new(&sandbox, &world, "plain-a");
    for (pick, serial) in [
        (["--serial", "FAKEPHONE02"], "FAKEPHONE02"),
        (["--serial", "FAKEPHONE02"], "FAKEPHONE02"),
        (["--model", "VIVO-19"], "FAKEPHONE03"),
        (["--model", "vivo 1907"], "FAKEPHONE03"),
    ] {
        let args = [&["run", "--quiet"], &pick[..], &["--", "printenv"]].concat();
        got(&a.devlab(&args), serial);
    }
}

#[test]
fn a_phone_nobody_has_fails_at_once_and_lists_the_phones_there_are() {
    let (sandbox, world) = three_phones();
    let a = At::new(&sandbox, &world, "plain-a");
    let there =
        "the phones are FAKEPHONE01 (Pixel 8), FAKEPHONE02 (Pixel 8), FAKEPHONE03 (vivo 1907)";
    for (pick, what) in [
        (["--serial", "FAKEPHONE09"], "phone FAKEPHONE09"),
        (["--model", "nokia"], "phone whose model contains \"nokia\""),
    ] {
        let args = [&["run"], &pick[..], &["--", "true"]].concat();
        let out = a.devlab(&args);
        assert_eq!(out.code, 2, "{out:?}");
        assert_eq!(
            out.stderr,
            format!("devlab: no {what} is attached; {there}\n"),
            "{out:?}"
        );
    }
}

#[test]
fn a_lease_on_another_phone_is_refused_not_run_on_the_wrong_one() {
    let (sandbox, world) = three_phones();
    let a = At::new(&sandbox, &world, "plain-a");
    got(
        &a.devlab(&["acquire", "--quiet", "--serial", "FAKEPHONE01"]),
        "FAKEPHONE01",
    );
    let other = a.devlab(&["run", "--serial", "FAKEPHONE02", "--", "true"]);
    assert_eq!(other.code, 2, "{other:?}");
    assert!(
        other.stderr.contains(
            "lease 1 of this worktree already holds phone FAKEPHONE01, not the phone FAKEPHONE02: run devlab release first"
        ),
        "{other:?}"
    );
    // The same phone is the lease's own.
    let same = a.devlab(&["run", "--quiet", "--model", "pixel", "--", "printenv"]);
    got(&same, "FAKEPHONE01");
}

#[test]
fn a_wait_for_a_named_phone_says_what_is_wrong_with_it() {
    let (sandbox, world) = three_phones();
    world.apply("lock FAKEPHONE02").unwrap();
    let a = At::new(&sandbox, &world, "plain-a");
    let out = a.devlab(&["acquire", "--serial", "FAKEPHONE02", "--wait", "3"]);
    assert_eq!(out.code, 75, "{out:?}");
    assert!(
        out.stderr
            .contains("no free phone: FAKEPHONE02 (Pixel 8) is locked: unlock it once"),
        "{out:?}"
    );
}

#[test]
fn a_wait_for_a_named_phone_holds_up_no_other_and_no_later_request_takes_the_phone() {
    let (sandbox, world) = three_phones();
    let at = |name| At::new(&sandbox, &world, name);
    let (a, b, c, d) = (at("plain-a"), at("plain-b"), at("plain-c"), at("plain-d"));
    let acquire = |who: &At, serial: &str| {
        got(
            &who.devlab(&["acquire", "--quiet", "--serial", serial]),
            serial,
        );
    };
    acquire(&a, "FAKEPHONE01");
    acquire(&d, "FAKEPHONE02");

    let named = b.waits(
        &["--serial", "FAKEPHONE01"],
        "FAKEPHONE01 (Pixel 8) is held by lease 1 plain-a",
    );
    // Another phone is free: the request behind takes it at once.
    let free = c.devlab(&["acquire", "--quiet", "--phone", "--wait", "0"]);
    got(&free, "FAKEPHONE03");

    // Both wait now. The named phone comes free: it goes to the one that named it, whoever looks
    // first, and the other gets the next.
    let e = at("plain-e");
    let any = e.waits(&["--phone"], "no free phone: 3 phone(s) busy");
    assert_eq!(a.devlab(&["release"]).code, 0);
    got(&named.finish(), "FAKEPHONE01");
    assert_eq!(d.devlab(&["release"]).code, 0);
    got(&any.finish(), "FAKEPHONE02");
}

/// On 25 December three phones stood free behind a request for one of them and a stack (#374).
#[test]
fn a_phone_request_passes_one_that_waits_for_memory_and_leaves_it_its_phone() {
    let (sandbox, world) = three_phones();
    write_machine_config(
        &sandbox,
        r#""maxDevicesPerOwner": 3, "hostFloorMB": 1024, "stackRamMB": 1024"#,
    );
    sandbox.mem_available_mb(1500);
    let at = |name| At::new(&sandbox, &world, name);
    let (a, b, c, d, e) = (
        at("demo-a"),
        at("demo-b"),
        at("plain-c"),
        at("plain-d"),
        at("demo-e"),
    );
    let stack = a.waits(
        &["--stack", "--serial", "FAKEPHONE01"],
        "too little memory to start a stack",
    );

    let phone = ["acquire", "--quiet", "--phone", "--wait", "0"];
    // This one takes a slot of the same project, whose stack it doesn't start.
    got(&b.devlab(&phone), "FAKEPHONE02");
    got(&c.devlab(&phone), "FAKEPHONE03");

    // The one phone left is the first request's, and so is its turn at the memory.
    let another_stack = ["acquire", "--no-device", "--stack", "--wait", "0"];
    for refused in [d.devlab(&phone), e.devlab(&another_stack)] {
        assert_eq!(refused.code, 75, "{refused:?}");
        assert!(
            refused
                .stderr
                .contains(" @ demo-a (waiting since 0 min for memory)"),
            "{refused:?}"
        );
    }
    // Room for one stack is enough: none is set aside for the slot of the one that passed.
    sandbox.mem_available_mb(2048);
    got(&stack.finish(), "FAKEPHONE01");

    // That one waits for room as well, once it asks for its stack.
    assert_eq!(c.devlab(&["release"]).code, 0);
    assert!(poll_until(|| stacks_to_start(&sandbox) == 0));
    let ask = ["run", "--stack", "--wait", "0", "--", "true"];
    sandbox.mem_available_mb(2047);
    let short = b.devlab(&ask);
    assert_eq!(short.code, 75, "{short:?}");
    assert!(
        short.stderr.contains("too little memory to start a stack"),
        "{short:?}"
    );
    sandbox.mem_available_mb(2048);
    assert_eq!(b.devlab(&ask).code, 0);
}

/// The stacks room sets memory aside for.
fn stacks_to_start(sandbox: &Sandbox) -> i64 {
    let out = sandbox.factory(&["status", "--json"]);
    let shown: serde_json::Value = serde_json::from_str(&out.stdout).expect("a status");
    shown["lab"]["room"]["stacks"].as_i64().unwrap_or(-1)
}

#[test]
fn a_named_phone_an_idle_lease_holds_is_taken_back_though_another_is_free() {
    let (sandbox, world) = three_phones();
    write_machine_config(&sandbox, r#""maxDevicesPerOwner": 3, "deviceIdleMin": 0"#);
    let (a, b) = (
        At::new(&sandbox, &world, "plain-a"),
        At::new(&sandbox, &world, "plain-b"),
    );
    got(
        &a.devlab(&["acquire", "--quiet", "--serial", "FAKEPHONE02"]),
        "FAKEPHONE02",
    );
    let taken = b.devlab(&[
        "acquire",
        "--quiet",
        "--serial",
        "FAKEPHONE02",
        "--wait",
        "40",
    ]);
    got(&taken, "FAKEPHONE02");
}

#[test]
fn a_run_for_a_stack_alone_that_never_used_its_device_names_no_device() {
    let (sandbox, world) = three_phones();
    let demo = At::new(&sandbox, &world, "demo-a");
    let hint = "devlab: phone FAKEPHONE01 was held for the whole run and never used through adb: a run that needs only the stack takes --no-device\n";
    let hinted = |args: &[&str]| {
        let out = demo.devlab(&[&["run"], args].concat());
        assert_eq!(out.code, 0, "{out:?}");
        out.stderr.contains("--no-device").then_some(out.stderr)
    };

    let said = hinted(&["--stack", "--", "true"]).expect("the hint");
    assert!(said.ends_with(hint), "{said:?}");
    for args in [
        &["--stack", "--", "sh", "-c", "adb shell echo hi || true"][..],
        &["--stack", "--quiet", "--", "true"],
        &["--stack", "--phone", "--", "true"],
        &["--stack", "--no-device", "--", "true"],
        &["--", "true"],
    ] {
        assert_eq!(hinted(args), None, "{args:?}");
    }
}
