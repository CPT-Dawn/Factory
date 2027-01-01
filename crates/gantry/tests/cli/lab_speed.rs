//! A lease adds little to the command it is for: phones are looked at, readied and cleaned up side
//! by side, only where a request needs it, and one that hangs holds up no other.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::lab::{
    Agent, Caller, await_waiter, board, devlab, for_owner, hold_call, lab, lab_in, owned,
    probe_lock, queued_on, reverses,
};
use crate::support::world::{World, poll_until};
use crate::support::{Run, Sandbox, finish, run, spawn};

/// A lab whose daemon has found the phones FAKEPHONE01 to FAKEPHONE0`n` ready.
fn phones(n: usize) -> (Sandbox, World, PathBuf) {
    phones_in(Sandbox::new(), n)
}

fn phones_in(sandbox: Sandbox, n: usize) -> (Sandbox, World, PathBuf) {
    let (sandbox, world) = lab_in(sandbox);
    let wt = world.worktree("plain-speed");
    for i in 1..=n {
        world
            .apply(&format!(
                "plug FAKEPHONE0{i} device usb:1-{i} model:Pixel_{i}"
            ))
            .unwrap();
    }
    let mut last = None;
    let ready = poll_until(|| {
        let check = run(devlab(&sandbox, &wt, &["check"]));
        let found = check.code == 0 && check.stdout.lines().count() == n;
        last = Some(check);
        found
    });
    assert!(ready, "{last:?}");
    (sandbox, world, wt)
}

/// The phone a lease was granted.
fn phone_of(out: &Run) -> &str {
    assert_eq!(out.code, 0, "{out:?}");
    out.stdout
        .lines()
        .find_map(|l| l.strip_prefix("export ANDROID_SERIAL="))
        .unwrap_or_default()
}

/// The shell lines adb ran on `serial` so far.
fn shells(sandbox: &Sandbox, serial: &str) -> Vec<String> {
    sandbox
        .calls("adb")
        .into_iter()
        .filter(|c| c.len() == 4 && c[1] == serial && c[2] == "shell")
        .map(|c| c[3].clone())
        .collect()
}

/// Leases a phone and releases it, so that the next grant must look at it again; which it was.
fn use_a_phone(sandbox: &Sandbox, wt: &std::path::Path) -> String {
    let held = owned(sandbox, wt, &["acquire", "--phone", "--quiet"]);
    let serial = phone_of(&held).to_owned();
    assert_eq!(owned(sandbox, wt, &["release"]).code, 0);
    serial
}

#[test]
fn a_phone_that_hangs_holds_up_no_grant_of_the_ready_one_beside_it() {
    let (sandbox, world, wt) = phones(2);
    // Used in this order, so the next grant would take FAKEPHONE01, which now hangs for 6 s.
    assert_eq!(use_a_phone(&sandbox, &wt), "FAKEPHONE01");
    assert_eq!(use_a_phone(&sandbox, &wt), "FAKEPHONE02");
    world.apply("slow FAKEPHONE01").unwrap();

    let asked = Instant::now();
    let held = owned(
        &sandbox,
        &wt,
        &["acquire", "--phone", "--quiet", "--wait", "30"],
    );
    let took = asked.elapsed();

    assert_eq!(phone_of(&held), "FAKEPHONE02", "{held:?}");
    assert!(took < Duration::from_millis(5500), "took {took:?}");
}

#[test]
fn a_request_that_does_not_wait_gets_the_ready_phone_beside_one_that_hangs() {
    // The other phone's look has as long as a loaded machine needs.
    let sandbox = Sandbox::new()
        .env("GANTRY_HANG_MS", "25000")
        .env("GANTRY_FIRST_PROBES_MS", "10000");
    let (sandbox, _world, wt) = phones_in(sandbox, 2);
    assert_eq!(use_a_phone(&sandbox, &wt), "FAKEPHONE01");
    assert_eq!(use_a_phone(&sandbox, &wt), "FAKEPHONE02");
    let look = "*'FAKEPHONE01 shell '*'dumpsys power'*";
    let holds = hold_call(&sandbox, "adb", look, 1);

    let ask = ["acquire", "--phone", "--quiet", "--wait", "0"];
    let held = owned(&sandbox, &wt, &ask);
    holds.open(1);

    assert_eq!(phone_of(&held), "FAKEPHONE02", "{held:?}");
}

#[test]
fn a_ready_phone_is_granted_before_the_one_beside_it_counts_as_hanging() {
    // A look counts as hanging only long after the grant should be there.
    let sandbox = Sandbox::new().env("GANTRY_HANG_MS", "25000");
    let (sandbox, _world, wt) = phones_in(sandbox, 2);
    assert_eq!(use_a_phone(&sandbox, &wt), "FAKEPHONE01");
    assert_eq!(use_a_phone(&sandbox, &wt), "FAKEPHONE02");
    let look = "*'FAKEPHONE01 shell '*'dumpsys power'*";
    let holds = hold_call(&sandbox, "adb", look, 1);

    let asked = Instant::now();
    let ask = ["acquire", "--phone", "--quiet", "--wait", "40"];
    let held = owned(&sandbox, &wt, &ask);
    let took = asked.elapsed();
    let looked = holds.began(1);
    holds.open(1);

    assert_eq!(phone_of(&held), "FAKEPHONE02", "{held:?}");
    assert!(looked, "the phone that hangs was never looked at");
    assert!(took < Duration::from_secs(15), "took {took:?}");
}

/// A loaded machine slows every look: the phone whose turn it is has the longer to answer, the
/// longer the look at the one beside it took, past the 2 s after which a look counts as hanging.
#[test]
fn a_slow_phone_keeps_its_turn_when_the_one_beside_it_was_slow_too() {
    let sandbox = Sandbox::new().env("GANTRY_HEAD_START_MS", "50");
    let (sandbox, world, wt) = phones_in(sandbox, 3);
    let (other, theirs) = (Agent::start(), world.worktree("plain-other"));
    let third = ["acquire", "--serial", "FAKEPHONE03", "--quiet"];
    let third = run(for_owner(&sandbox, &theirs, other.pid(), &third));
    assert_eq!(phone_of(&third), "FAKEPHONE03", "{third:?}");
    for serial in ["FAKEPHONE01", "FAKEPHONE02"] {
        let named = ["acquire", "--serial", serial, "--quiet"];
        assert_eq!(phone_of(&owned(&sandbox, &wt, &named)), serial);
        assert_eq!(owned(&sandbox, &wt, &["release"]).code, 0);
    }
    let holds = hold_call(&sandbox, "adb", "*'dumpsys power'*", 2);

    let ask = ["acquire", "--phone", "--quiet", "--wait", "40"];
    let asking = Caller::spawn(for_owner(&sandbox, &wt, std::process::id(), &ask));
    // Each look's number, and when it was seen to run.
    let look = |serial| {
        let mut number = None;
        poll_until(|| {
            number = holds.of(serial);
            number.is_some()
        });
        (number.expect("a look at the phone"), Instant::now())
    };
    let (first, first_began) = look("FAKEPHONE01");
    let (second, second_began) = look("FAKEPHONE02");
    // It says so once both looks have gone on for so long that each phone counts as hanging.
    asking.await_said("2 offline");
    let slow = second_began.elapsed();
    holds.open(second);
    // The first phone has three times as long as the look beside it took. It answers after twice as
    // long: late enough for the lab to have given the other phone away, had it been going to.
    assert!(poll_until(|| first_began.elapsed() > slow * 2));
    holds.open(first);

    let held = asking.finish();
    assert_eq!(phone_of(&held), "FAKEPHONE01", "{held:?}");
}

/// A look that ends slowly beside one that counts as hanging shows a loaded machine: the request for
/// that phone looks again at once, and has the phone as soon as its look ends.
#[test]
fn a_request_looks_again_once_its_phone_no_longer_counts_as_hanging() {
    // The request looks again only when it is woken.
    let sandbox = Sandbox::new().env("GANTRY_RECHECK_MS", "600000");
    let (sandbox, world, wt) = phones_in(sandbox, 2);
    assert_eq!(use_a_phone(&sandbox, &wt), "FAKEPHONE01");
    let holds = hold_call(&sandbox, "adb", "*'dumpsys power'*", 2);
    // The lab asks docker each time it looks at a request of this project, which has a stack.
    let demo = world.worktree("demo-again");
    let ask = ["acquire", "--serial", "FAKEPHONE01", "--wait", "60"];
    let asked = Instant::now();
    let asking = Caller::spawn(for_owner(&sandbox, &demo, std::process::id(), &ask));
    // It says so once the look has gone on for so long that the phone counts as hanging.
    asking.await_said("no fresh probe");

    // The status looks at the other phone too, and wakes no request. That look goes on for over a
    // third as long as the first one has, which then no longer counts as hanging.
    let status = spawn(devlab(&sandbox, &wt, &["status"]));
    assert!(poll_until(|| holds.began(2)), "nothing looked at the other");
    let beside = Instant::now();
    assert!(poll_until(|| beside.elapsed() * 3 > asked.elapsed()));
    let looks = sandbox.calls("docker").len();
    holds.open(2);
    let again = poll_until(|| sandbox.calls("docker").len() > looks);
    holds.open(1);

    let held = asking.finish();
    assert!(again, "the request was not looked at again");
    assert_eq!(finish(status).code, 0);
    assert_eq!(held.code, 0, "{held:?}");
}

#[test]
fn a_request_for_one_phone_looks_at_the_one_it_takes_and_a_fresh_look_spares_the_prep() {
    // That phone is looked at alone, however loaded the machine is.
    let sandbox = Sandbox::new().env("GANTRY_HEAD_START_MS", "20000");
    let (sandbox, _world, wt) = phones_in(sandbox, 3);
    for _ in 0..3 {
        use_a_phone(&sandbox, &wt);
    }
    let before = ["FAKEPHONE01", "FAKEPHONE02", "FAKEPHONE03"].map(|s| shells(&sandbox, s).len());

    let held = owned(&sandbox, &wt, &["acquire", "--phone", "--quiet"]);

    assert_eq!(phone_of(&held), "FAKEPHONE01", "{held:?}");
    let asked: Vec<Vec<String>> = ["FAKEPHONE01", "FAKEPHONE02", "FAKEPHONE03"]
        .iter()
        .zip(before)
        .map(|(s, n)| shells(&sandbox, s).split_off(n))
        .collect();
    assert_eq!(asked[0].len(), 1, "{asked:?}");
    assert!(asked[0][0].contains("dumpsys power"), "{asked:?}");
    assert!(!asked[0][0].contains("settings put"), "{asked:?}");
    assert!(asked[1].is_empty() && asked[2].is_empty(), "{asked:?}");
}

#[test]
fn a_request_that_names_its_phone_looks_at_no_other() {
    let (sandbox, _world, wt) = phones(3);
    for _ in 0..3 {
        use_a_phone(&sandbox, &wt);
    }
    let others = || ["FAKEPHONE01", "FAKEPHONE03"].map(|s| shells(&sandbox, s).len());
    let before = others();

    let named = ["acquire", "--serial", "FAKEPHONE02", "--quiet"];
    let held = owned(&sandbox, &wt, &named);

    assert_eq!(phone_of(&held), "FAKEPHONE02", "{held:?}");
    assert_eq!(others(), before);
}

#[test]
fn a_lease_of_its_own_looks_at_a_phone_though_the_worktree_holds_one() {
    let (sandbox, _world, wt) = phones(2);
    for _ in 0..2 {
        use_a_phone(&sandbox, &wt);
    }
    let plain = owned(&sandbox, &wt, &["acquire", "--phone", "--quiet"]);
    assert_eq!(phone_of(&plain), "FAKEPHONE01", "{plain:?}");

    let own = ["acquire", "--own", "--phone", "--quiet", "--wait", "5"];
    let own = owned(&sandbox, &wt, &own);

    assert_eq!(phone_of(&own), "FAKEPHONE02", "{own:?}");
}

#[test]
fn a_phone_plugged_a_moment_ago_is_waited_for_not_ruled_out() {
    let (sandbox, world, wt) = phones(1);
    let look = "*'FAKEPHONE02 shell '*'dumpsys power'*";
    let holds = hold_call(&sandbox, "adb", look, 1);
    world
        .apply("plug FAKEPHONE02 device usb:1-2 model:Pixel_2")
        .unwrap();
    assert!(poll_until(|| holds.began(1)), "nothing looked at it");

    let ask = ["acquire", "--devices", "2", "--phone", "--quiet"];
    let asking = Caller::spawn(for_owner(&sandbox, &wt, std::process::id(), &ask));
    asking.await_said("waiting: ");
    holds.open(1);

    let held = asking.finish();
    assert_eq!(held.code, 0, "{held:?}");
}

#[test]
fn a_phone_whose_setting_a_run_changed_is_prepped_for_the_next_lease() {
    let (sandbox, world, wt) = phones(1);
    let held = owned(&sandbox, &wt, &["acquire", "--phone", "--quiet"]);
    assert_eq!(phone_of(&held), "FAKEPHONE01");
    world
        .apply("setting FAKEPHONE01 verifier_verify_adb_installs 1")
        .unwrap();
    assert_eq!(owned(&sandbox, &wt, &["release"]).code, 0);

    let again = owned(&sandbox, &wt, &["acquire", "--phone", "--quiet"]);

    assert_eq!(phone_of(&again), "FAKEPHONE01");
    let settings = world.read("settings");
    assert!(
        settings.contains("FAKEPHONE01 verifier_verify_adb_installs 0"),
        "{settings}"
    );
}

#[test]
fn two_phones_of_one_lease_are_readied_at_once() {
    let (sandbox, _world, wt) = phones(3);
    let holds = hold_call(&sandbox, "adb", "*ro.product.cpu.abi*", 2);

    let asking = spawn(for_owner(
        &sandbox,
        &wt,
        std::process::id(),
        &["acquire", "--devices", "2", "--phone"],
    ));
    let both = poll_until(|| holds.began(2));
    holds.open(1);
    holds.open(2);

    let held = finish(asking);
    assert!(both, "the phones were not readied at once: {held:?}");
    assert_eq!(held.code, 0, "{held:?}");
}

/// A phone that was ready and answers slowly now may be ready again in a moment: a request for more
/// phones than answer so far waits for it. No cap is said to forbid it.
#[test]
fn a_request_for_two_phones_that_both_answer_slowly_waits_for_them() {
    let (sandbox, _world, wt) = phones(2);
    // Used, so the next grant must look at each again.
    assert_eq!(use_a_phone(&sandbox, &wt), "FAKEPHONE01");
    assert_eq!(use_a_phone(&sandbox, &wt), "FAKEPHONE02");
    let holds = hold_call(&sandbox, "adb", "*'dumpsys power'*", 2);

    let ask = ["acquire", "--devices", "2", "--phone", "--wait", "60"];
    let asking = Caller::spawn(for_owner(&sandbox, &wt, std::process::id(), &ask));
    // It says so once both looks have gone on for so long that each phone counts as hanging.
    asking.await_said("waiting: ");
    holds.open(1);
    holds.open(2);

    let held = asking.finish();
    assert_eq!(held.code, 0, "{held:?}");
}

#[test]
fn a_release_whose_phone_answers_slowly_leaves_adb_s_list_followed() {
    let (sandbox, world, wt) = phones(1);
    let held = owned(&sandbox, &wt, &["acquire", "--phone", "--quiet"]);
    assert_eq!(held.code, 0, "{held:?}");
    let holds = hold_call(&sandbox, "adb", "*deviceidle*", 1);
    let releasing = spawn(for_owner(&sandbox, &wt, std::process::id(), &["release"]));
    assert!(poll_until(|| holds.began(1)), "no clean-up ran");

    world
        .apply("plug FAKEPHONE02 device usb:1-2 model:Pixel_9")
        .unwrap();
    let listed = poll_until(|| {
        owned(&sandbox, &wt, &["status"])
            .stdout
            .contains("FAKEPHONE02")
    });
    let still = releasing.id();
    let running = std::path::Path::new(&format!("/proc/{still}")).exists();
    holds.open(1);

    assert_eq!(finish(releasing).code, 0);
    assert!(listed && running, "listed {listed}, releasing {running}");
}

#[test]
fn adb_runs_while_the_store_is_unlocked() {
    let (sandbox, world, _) = phones(2);
    let wt = world.worktree("demo-unlocked");
    let probes = sandbox.path("probes");
    probe_lock(&sandbox, "adb", &probes);

    for args in [
        &["acquire", "--devices", "1", "--phone"][..],
        &["status"][..],
        &["prep"][..],
        &["release"][..],
        &["run", "--phone", "--", "true"][..],
    ] {
        let out = owned(&sandbox, &wt, args);
        assert_eq!(out.code, 0, "{args:?}: {out:?}");
    }

    let seen = std::fs::read_to_string(&probes).unwrap_or_default();
    assert!(seen.contains("adb free"), "adb never ran: {seen}");
    assert!(!seen.contains("held"), "{seen}");
}

/// The clean-up of an ended lease comes before the next lease's look at the phone: the battery it
/// faked is real again by then, and its reverses go before the next lease maps its own.
#[test]
fn a_waiter_gets_the_phone_only_once_the_last_lease_is_cleaned_off_it() {
    let (sandbox, world, _) = phones(1);
    let (a, b) = (Agent::start(), Agent::start());
    let [wa, wb] = ["demo-a", "demo-b"].map(|n| world.worktree(n));
    let ask = ["acquire", "--phone", "--quiet", "--wait", "30"];
    let first = run(for_owner(&sandbox, &wa, a.pid(), &ask));
    assert_eq!(first.code, 0, "{first:?}");
    let waiting = spawn(for_owner(&sandbox, &wb, b.pid(), &ask));
    await_waiter(&sandbox, &wb);
    world.apply("fake-battery FAKEPHONE01").unwrap();
    let holds = hold_call(&sandbox, "adb", "*deviceidle*", 1);
    let looks = || {
        let shells = shells(&sandbox, "FAKEPHONE01");
        shells
            .iter()
            .filter(|s| s.contains("dumpsys power"))
            .count()
    };
    let before = looks();

    let releasing = spawn(for_owner(&sandbox, &wa, a.pid(), &["release"]));
    assert!(poll_until(|| holds.began(1)), "no clean-up ran");
    // The waiter was woken by the release: the daemon has answered another request since.
    assert_eq!(owned(&sandbox, &wa, &["gc"]).code, 0);
    let early = looks() - before;
    holds.open(1);

    let second = finish(waiting);
    assert_eq!(finish(releasing).code, 0);
    assert_eq!(phone_of(&second), "FAKEPHONE01", "{second:?}");
    assert_eq!(
        early, 0,
        "the phone was looked at before its clean-up ended"
    );
    assert!(
        reverses(&sandbox, "FAKEPHONE01").contains("tcp:8787"),
        "{}",
        reverses(&sandbox, "FAKEPHONE01")
    );
}

/// Both owners' looks wait for the same look at the freed phone. The owner that holds a phone
/// asked first, but the other one waits for one too, and gets it.
#[test]
fn a_request_still_at_its_first_look_already_has_a_phone_left_to_it() {
    let (sandbox, world, _) = phones(2);
    let (lead, third, other) = (Agent::start(), Agent::start(), Agent::start());
    let [a, b, c, d] = ["plain-a", "plain-b", "plain-c", "plain-d"].map(|n| world.worktree(n));
    let ask = ["acquire", "--phone", "--quiet", "--wait", "20"];
    let first = run(for_owner(&sandbox, &a, lead.pid(), &ask));
    assert_eq!(first.code, 0, "{first:?}");
    let freed = run(for_owner(&sandbox, &c, third.pid(), &ask));
    assert_eq!(phone_of(&freed), "FAKEPHONE02", "{freed:?}");
    let more = spawn(for_owner(&sandbox, &b, lead.pid(), &ask));
    await_waiter(&sandbox, &b);
    let look = "*'FAKEPHONE02 shell '*'dumpsys power'*";
    let holds = hold_call(&sandbox, "adb", look, 1);
    let releasing = spawn(for_owner(&sandbox, &c, third.pid(), &["release"]));
    assert!(poll_until(|| holds.began(1)), "nothing looked at it");

    let theirs = spawn(for_owner(&sandbox, &d, other.pid(), &ask));
    let queued = poll_until(|| queued_on(&board(&sandbox)).len() == 2);
    holds.open(1);

    assert!(queued, "the second request never queued");
    assert_eq!(finish(releasing).code, 0);
    let served = finish(theirs);
    assert_eq!(phone_of(&served), "FAKEPHONE02", "{served:?}");
    let released = run(for_owner(&sandbox, &a, lead.pid(), &["release"]));
    assert_eq!(released.code, 0, "{released:?}");
    assert_eq!(phone_of(&finish(more)), "FAKEPHONE01");
}

#[test]
fn a_leased_command_is_told_when_it_started_unless_its_caller_says() {
    let (sandbox, world) = lab();
    let wt = world.worktree("demo-start");
    let acquired = owned(&sandbox, &wt, &["acquire", "--no-device", "--quiet"]);
    assert_eq!(acquired.code, 0, "{acquired:?}");
    let print = ["--", "sh", "-c", "date +%s; echo \"$DEVLAB_COMMAND_START\""];
    for verb in [&["run", "--no-device", "--quiet"][..], &["exec"][..]] {
        let args = [verb, &print].concat();
        let told = |set: &str| -> Vec<String> {
            let mut cmd = for_owner(&sandbox, &wt, std::process::id(), &args);
            cmd.env("DEVLAB_COMMAND_START", set);
            let out = run(cmd);
            assert_eq!(out.code, 0, "{out:?}");
            out.stdout.lines().map(str::to_owned).collect()
        };

        let own = told("");
        let (now, start): (i64, i64) = (own[0].parse().unwrap(), own[1].parse().unwrap());
        assert!((0..=5).contains(&(now - start)), "{verb:?}: {own:?}");
        assert_eq!(told("1234")[1], "1234", "{verb:?}");
    }
}
