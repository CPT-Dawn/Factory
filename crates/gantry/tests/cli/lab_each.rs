//! One agent on every phone at once: `devlab each` runs one command per item, as many at once as
//! phones are ready, each item on a lease of its own.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use rustix::process::{Pid, Signal, kill_process, test_kill_process};
use serde_json::Value;

use crate::lab::{
    Agent, claim, for_owner, hold_call, lab, lab_in, owned, waiting, write_machine_config,
};
use crate::lab_own::{all_free, board, slots};
use crate::lab_share::{phones, ready_phones};
use crate::support::world::poll_until;
use crate::support::{Run, Sandbox, finish, run, spawn};

/// An item's script, `$1` the item: it takes its phone for itself (a second holder says `clash`)
/// and says it started. Then it runs what the test adds.
fn take() -> String {
    format!(
        "cd \"$LOGS\" || exit 90\n\
         {} || echo clash >> clashes\n\
         trap 'rm \"held-$ANDROID_SERIAL\"' EXIT\n\
         echo \"$1 $ANDROID_SERIAL $DEVLAB_LEASE $DEVLAB_ITEM $DEVLAB_ITEMS $DEVLAB_JOB $$\" >> started\n",
        claim("\"held-$ANDROID_SERIAL\"")
    )
}

/// `devlab each [opts] -- sh -c <script> sh ::: items`, its items' notes in `logs`.
fn each(
    sandbox: &Sandbox,
    wt: &Path,
    owner: u32,
    opts: &[&str],
    script: &str,
    items: &[&str],
) -> Command {
    let script = take() + script;
    let mut args = vec!["each"];
    args.extend(opts);
    args.extend(["--", "sh", "-c", &script, "sh", ":::"]);
    args.extend(items);
    let mut cmd = for_owner(sandbox, wt, owner, &args);
    cmd.env("LOGS", logs(sandbox));
    cmd
}

fn logs(sandbox: &Sandbox) -> PathBuf {
    let dir = sandbox.path("notes");
    fs::create_dir_all(&dir).expect("make the notes' folder");
    dir
}

/// What the items wrote to `file`, a line's words each.
fn noted(sandbox: &Sandbox, file: &str) -> Vec<Vec<String>> {
    fs::read_to_string(logs(sandbox).join(file))
        .unwrap_or_default()
        .lines()
        .map(|line| line.split(' ').map(str::to_owned).collect())
        .collect()
}

/// The one object `each --json` prints.
fn report(out: &Run) -> Value {
    serde_json::from_str(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"))
}

/// How many of the items' logs say `text`.
fn logs_that_say(sandbox: &Sandbox, text: &str) -> usize {
    let entries = |dir: PathBuf| {
        let entries = fs::read_dir(dir).into_iter().flatten().flatten();
        entries.map(|entry| entry.path())
    };
    entries(sandbox.path("state/gantry/scratch"))
        .flat_map(entries)
        .flat_map(entries)
        .filter(|log| fs::read_to_string(log).is_ok_and(|said| said.contains(text)))
        .count()
}

fn is_running(pid: &str) -> bool {
    let pid = pid.parse().ok().and_then(Pid::from_raw).expect("a pid");
    test_kill_process(pid).is_ok()
}

#[test]
fn six_items_run_three_at_a_time_on_three_phones_each_once() {
    let (sandbox, world) = ready_phones(3);
    let (lead, wt) = (Agent::start(), world.worktree("plain-each"));
    // The first items wait for one another: fewer than three at once would never end.
    let together = "until [ \"$(wc -l < started)\" -ge 3 ]; do sleep 0.05; done; echo \"out $1\"";
    let items = ["a", "b", "c", "d", "e", "f g"];

    let out = run(each(&sandbox, &wt, lead.pid(), &[], together, &items));

    assert_eq!(out.code, 0, "{out:?}");
    let started = noted(&sandbox, "started");
    let text = fs::read_to_string(logs(&sandbox).join("started")).unwrap_or_default();
    assert_eq!(started.len(), 6, "{text}");
    for item in items {
        assert_eq!(text.matches(&format!("{item} FAKE")).count(), 1, "{text}");
    }
    assert!(text.contains(" f g 6 "), "{text}");
    let first: BTreeSet<&String> = started[..3].iter().map(|line| &line[1]).collect();
    assert_eq!(first.len(), 3, "{text}");
    assert!(noted(&sandbox, "clashes").is_empty());
    let lines: Vec<&str> = out.stdout.lines().collect();
    assert_eq!(lines.len(), 7, "{out:?}");
    for line in &lines[..6] {
        assert!(
            line.starts_with("ok  ") && line.contains("Pixel 8"),
            "{line}"
        );
        let log = line.rsplit("  ").next().unwrap_or_default();
        let said = fs::read_to_string(log).unwrap_or_else(|e| panic!("{e}: {log}"));
        let item = line.rsplit("  ").nth(1).unwrap_or_default();
        assert!(said.contains(&format!("out {item}\n")), "{line}: {said}");
        assert!(
            log.contains("/state/gantry/scratch/plain-each/each-"),
            "{log}"
        );
    }
    assert!(lines[6].starts_with("6 of 6 ok in "), "{out:?}");
    assert!(all_free(&sandbox, &wt));
}

#[test]
fn one_failing_item_fails_the_run_and_stops_no_other() {
    let (sandbox, world) = ready_phones(3);
    let (lead, wt) = (Agent::start(), world.worktree("plain-fails"));
    let fails = "[ \"$1\" != b ] || exit 3";

    let out = run(each(
        &sandbox,
        &wt,
        lead.pid(),
        &["--json", "--jobs", "2"],
        fails,
        &["a", "b", "c", "d"],
    ));

    assert_eq!(out.code, 1, "{out:?}");
    let report = report(&out);
    assert_eq!(
        (
            &report["ok"],
            &report["passed"],
            &report["failed"],
            &report["jobs"]
        ),
        (&false.into(), &3.into(), &1.into(), &2.into()),
        "{report}"
    );
    let exits: Vec<Option<u64>> = (0..4)
        .map(|i| report["items"][i]["exit"].as_u64())
        .collect();
    assert_eq!(exits, [Some(0), Some(3), Some(0), Some(0)], "{report}");
    assert_eq!(report["items"][1]["item"], "b");
    assert_eq!(report["items"][1]["tries"], 1);
}

#[test]
fn a_phone_lost_midway_puts_its_item_back_once() {
    let (sandbox, world) = ready_phones(3);
    let (lead, wt) = (Agent::start(), world.worktree("plain-lost"));
    // Item b fails once its phone is gone, as a flow on it would.
    let on_a_lost_phone = "if [ \"$1\" = b ] && [ ! -e lost ]; then\n\
        echo $ANDROID_SERIAL > b-holds\n\
        until [ -e lost ]; do sleep 0.05; done; exit 1; fi";
    let going = spawn(each(
        &sandbox,
        &wt,
        lead.pid(),
        &["--json"],
        on_a_lost_phone,
        &["a", "b", "c", "d"],
    ));
    assert!(poll_until(|| !noted(&sandbox, "b-holds").is_empty()));
    let serial = noted(&sandbox, "b-holds")[0][0].clone();
    world.apply(&format!("unplug {serial}")).unwrap();
    fs::write(logs(&sandbox).join("lost"), "").expect("say the phone is gone");

    let out = finish(going);

    assert_eq!(out.code, 0, "{out:?}");
    let report = report(&out);
    let tries: Vec<u64> = (0..4)
        .filter_map(|i| report["items"][i]["tries"].as_u64())
        .collect();
    assert_eq!(tries, [1, 2, 1, 1], "{report}");
    assert!(out.stderr.contains("b lost its device"), "{out:?}");
    let b: Vec<Vec<String>> = noted(&sandbox, "started")
        .into_iter()
        .filter(|line| line[0] == "b")
        .collect();
    assert_eq!(b.len(), 2, "{b:?}");
    assert!(b[0][1] == serial && b[1][1] != serial, "{b:?}");
    assert!(all_free(&sandbox, &wt));
}

#[test]
fn an_item_whose_second_try_is_granted_nothing_names_no_device_of_its_first() {
    let (sandbox, world) = ready_phones(2);
    let (lead, other) = (Agent::start(), Agent::start());
    let (wt, theirs) = (world.worktree("plain-twice"), world.worktree("plain-holds"));
    let held = ["acquire", "--serial", "FAKEPHONE02"];
    let held = run(for_owner(&sandbox, &theirs, other.pid(), &held));
    assert_eq!(held.code, 0, "{held:?}");
    let fails = "until [ -e lost ]; do sleep 0.05; done; exit 1";
    let opts = ["--json", "--phone", "--wait", "1"];
    let going = spawn(each(&sandbox, &wt, lead.pid(), &opts, fails, &["a"]));
    assert!(poll_until(|| !noted(&sandbox, "started").is_empty()));
    world.apply("unplug FAKEPHONE01").unwrap();
    fs::write(logs(&sandbox).join("lost"), "").expect("say the phone is gone");

    let out = finish(going);

    let report = report(&out);
    let item = &report["items"][0];
    assert_eq!(
        (&item["exit"], &item["tries"]),
        (&75.into(), &2.into()),
        "{out:?}"
    );
    for of_a_grant in ["model", "lease", "seconds"] {
        assert!(item[of_a_grant].is_null(), "{of_a_grant}: {report}");
    }
}

#[test]
fn a_phone_that_a_loose_cable_drops_for_a_moment_is_no_lost_device() {
    let (sandbox, world) = lab_in(Sandbox::new().env("GANTRY_DROP_MS", "20000"));
    let plug = "plug FAKEPHONE01 device usb:1-1 model:Pixel_8";
    world.apply(plug).unwrap();
    let (lead, wt) = (Agent::start(), world.worktree("plain-loose"));
    // The item fails while its phone is gone.
    let fails = "until [ -e gone ]; do sleep 0.05; done; exit 3";
    let going = spawn(each(&sandbox, &wt, lead.pid(), &["--json"], fails, &["a"]));
    assert!(poll_until(|| !noted(&sandbox, "started").is_empty()));
    world.apply("unplug FAKEPHONE01").unwrap();
    fs::write(logs(&sandbox).join("gone"), "").expect("say the phone is gone");
    let holds = logs(&sandbox).join("held-FAKEPHONE01");
    assert!(poll_until(|| !holds.exists()), "the item never ended");
    world.apply(plug).unwrap();

    let out = finish(going);

    let report = report(&out);
    let item = &report["items"][0];
    assert_eq!((&item["exit"], &item["tries"]), (&3.into(), &1.into()));
    assert!(!out.stderr.contains("lost its device"), "{out:?}");
}

#[test]
fn a_signal_midway_leaves_no_lease_waiter_reservation_or_process() {
    // SIGKILL can't be passed on: the items stop because the run is gone.
    for (signal, code) in [(Signal::TERM, Some(143)), (Signal::KILL, None)] {
        let (sandbox, world) = ready_phones(3);
        let (lead, wt) = (Agent::start(), world.worktree("demo-signal"));
        slots(&wt, 4, 4);
        let hangs = "until [ -e never ]; do sleep 0.05; done";
        // One more job than there are phones: an item is in the queue too.
        let items = ["a", "b", "c", "d", "e", "f"];
        let mut going = spawn(each(
            &sandbox,
            &wt,
            lead.pid(),
            &["--phone", "--jobs", "4"],
            hangs,
            &items,
        ));
        assert!(poll_until(
            || noted(&sandbox, "started").len() == 3 && waiting(&sandbox, &wt).len() == 1
        ));

        let pid = i32::try_from(going.id()).ok().and_then(Pid::from_raw);
        kill_process(pid.expect("a pid"), signal).expect("signal the run");

        if let Some(code) = code {
            let out = finish(going);
            assert_eq!(out.code, code, "{out:?}");
            assert!(
                out.stdout.contains("0 of 6 ok, 4 failed, 2 not run"),
                "{out:?}"
            );
        } else {
            going.wait().expect("reap the run");
        }
        assert!(
            poll_until(|| all_free(&sandbox, &wt)),
            "{signal:?}: {}",
            board(&sandbox, &wt)
        );
        let started = noted(&sandbox, "started");
        assert_eq!(started.len(), 3, "{started:?}");
        for line in &started {
            let pid = &line[line.len() - 1];
            assert!(poll_until(|| !is_running(pid)), "{signal:?}: {line:?}");
        }
    }
}

#[test]
fn a_second_owner_who_waits_gets_the_next_phone_given_back() {
    for opts in [
        &["--phone"][..],
        &["--phone", "--jobs", "6"],
        &["--jobs", "6"],
    ] {
        let (sandbox, world) = ready_phones(3);
        // No emulator to turn to: a request for any device waits for a phone too.
        write_machine_config(&sandbox, "\"maxEmulators\": 0");
        let (lead, other) = (Agent::start(), Agent::start());
        let (wt, theirs) = (world.worktree("plain-lead"), world.worktree("plain-other"));
        let gated = "until [ -e \"go-$1\" ] || [ -e go-all ]; do sleep 0.05; done";
        let going = spawn(each(
            &sandbox,
            &wt,
            lead.pid(),
            opts,
            gated,
            &["a", "b", "c", "d", "e", "f"],
        ));
        assert!(poll_until(|| noted(&sandbox, "started").len() == 3));
        let mut wants = for_owner(
            &sandbox,
            &theirs,
            other.pid(),
            &["run", "--", "sh", "-c", "echo other - >> \"$LOGS/started\""],
        );
        wants.env("LOGS", logs(&sandbox));
        let wants = spawn(wants);
        assert!(poll_until(
            || waiting(&sandbox, &wt).contains(&"plain-other".to_owned())
        ));

        // With six jobs, any three of the items may be the ones that run.
        let first = format!("go-{}", noted(&sandbox, "started")[0][0]);
        fs::write(logs(&sandbox).join(first), "").expect("let one item end");

        let served = finish(wants);
        assert_eq!(served.code, 0, "{opts:?}: {served:?}");
        let started = noted(&sandbox, "started");
        assert_eq!(started[3][0], "other", "{opts:?}: {started:?}");
        fs::write(logs(&sandbox).join("go-all"), "").expect("let the rest end");
        let out = finish(going);
        assert_eq!(out.code, 0, "{opts:?}: {out:?}");
    }
}

#[test]
fn items_that_start_stacks_take_turns_when_memory_has_room_for_one() {
    let (sandbox, world) = ready_phones(3);
    write_machine_config(&sandbox, r#""hostFloorMB": 2048, "stackRamMB": 1024"#);
    let (lead, wt) = (Agent::start(), world.worktree("demo-stacks"));
    slots(&wt, 4, 4);
    // Room for one stack; the stack that starts takes it.
    sandbox.mem_available_mb(3072);
    let real = sandbox.path("scripts/supabase-real");
    fs::rename(sandbox.path("scripts/supabase"), &real).expect("keep the fake supabase");
    sandbox.fake(
        "supabase",
        &format!(
            "if [ \"$1\" = start ]; then\n\
             printf 'MemTotal: 67108864 kB\\nMemAvailable: %s kB\\n' $((2048 * 1024)) > {0}.low\n\
             mv {0}.low {0}; fi\n\
             . {1}",
            sandbox.path("meminfo").display(),
            real.display()
        ),
    );
    let alone = claim("stack-up")
        + " || echo clash >> clashes\n\
           until [ -e go ]; do sleep 0.05; done; rm stack-up";
    let going = spawn(each(
        &sandbox,
        &wt,
        lead.pid(),
        &["--stack", "--phone", "--wait", "0"],
        &alone,
        &["a", "b", "c"],
    ));
    // The others wait past a --wait of none, for a run whose items hold leases gives up on none.
    let short = "too little memory to start a stack";
    let waited = poll_until(|| {
        noted(&sandbox, "started").len() == 1
            && waiting(&sandbox, &wt).len() == 2
            && logs_that_say(&sandbox, short) > 0
    });
    fs::write(logs(&sandbox).join("go"), "").expect("let the items end");

    let out = finish(going);

    assert!(waited, "{out:?}");
    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(noted(&sandbox, "started").len(), 3);
    assert!(noted(&sandbox, "clashes").is_empty());
    assert!(out.stdout.contains("3 of 3 ok"), "{out:?}");
}

#[test]
fn a_phone_still_being_readied_keeps_the_others_waiting() {
    let (sandbox, world) = ready_phones(2);
    let (lead, other) = (Agent::start(), Agent::start());
    let (wt, theirs) = (world.worktree("plain-lead"), world.worktree("plain-other"));
    let take = ["acquire", "--serial", "FAKEPHONE02"];
    let held = run(for_owner(&sandbox, &theirs, other.pid(), &take));
    assert_eq!(held.code, 0, "{held:?}");
    let preps = hold_call(&sandbox, "adb", "*ro.product.cpu.abi*", 1);

    let going = spawn(each(
        &sandbox,
        &wt,
        lead.pid(),
        &["--phone", "--jobs", "2", "--wait", "0"],
        "",
        &["a", "b", "c"],
    ));
    // One item has the free phone, whose prep hangs, and the other one was told to wait.
    let both = poll_until(|| preps.began(1) && logs_that_say(&sandbox, "waiting: ") == 1);
    preps.open(1);

    let out = finish(going);
    assert!(both, "{out:?}");
    assert_eq!(out.code, 0, "{out:?}");
    assert!(out.stdout.contains("3 of 3 ok"), "{out:?}");
}

#[test]
fn an_item_granted_after_a_wait_waits_no_more_while_its_phone_is_readied() {
    let (sandbox, world) = phones(1);
    let (lead, other) = (Agent::start(), Agent::start());
    let (wt, theirs) = (world.worktree("plain-lead"), world.worktree("plain-other"));
    let phone = ["acquire", "--phone"];
    let held = run(for_owner(&sandbox, &theirs, other.pid(), &phone));
    assert_eq!(held.code, 0, "{held:?}");
    // What the phone's next look finds has it readied again.
    world
        .apply("setting FAKEPHONE01 verifier_verify_adb_installs 1")
        .unwrap();
    let going = spawn(each(
        &sandbox,
        &wt,
        lead.pid(),
        &["--phone", "--jobs", "2", "--wait", "6"],
        "",
        &["a", "b"],
    ));
    let waited = poll_until(|| logs_that_say(&sandbox, "waiting: ") == 2);
    let preps = hold_call(&sandbox, "adb", "*ro.product.cpu.abi*", 1);
    let released = run(for_owner(&sandbox, &theirs, other.pid(), &["release"]));
    assert_eq!(released.code, 0, "{released:?}");
    let readied = poll_until(|| preps.began(1));
    // A request that began to wait after both items gives up after them, had they waited on.
    let clock = ["acquire", "--phone", "--wait", "6"];
    let outwaited = run(for_owner(&sandbox, &theirs, other.pid(), &clock));
    preps.open(1);

    let out = finish(going);
    assert!(waited && readied, "{out:?}");
    assert_eq!(outwaited.code, 75, "{outwaited:?}");
    assert_eq!(out.code, 0, "{out:?}");
    assert!(out.stdout.contains("2 of 2 ok"), "{out:?}");
}

#[test]
fn an_owners_slot_cap_does_not_stop_it_short_of_the_phones() {
    let (sandbox, world) = ready_phones(3);
    let (lead, wt) = (Agent::start(), world.worktree("demo-cap"));
    slots(&wt, 4, 1);
    let together = "until [ \"$(wc -l < started)\" -ge 3 ]; do sleep 0.05; done";

    let out = run(each(
        &sandbox,
        &wt,
        lead.pid(),
        &[],
        together,
        &["a", "b", "c"],
    ));

    assert_eq!(out.code, 0, "{out:?}");
    // A lease of its own that takes no phone stays under the cap.
    let held = run(for_owner(
        &sandbox,
        &wt,
        lead.pid(),
        &["acquire", "--no-device"],
    ));
    assert_eq!(held.code, 0, "{held:?}");
    let over = run(for_owner(
        &sandbox,
        &wt,
        lead.pid(),
        &["acquire", "--own", "--no-device", "--wait", "0"],
    ));
    assert_eq!(over.code, 75, "{over:?}");
    assert!(over.stderr.contains("cap 1"), "{over:?}");
}

#[test]
fn items_nothing_can_serve_end_the_run_with_the_reason() {
    let (sandbox, world) = phones(1);
    write_machine_config(&sandbox, "\"maxEmulators\": 0");
    let (lead, other) = (Agent::start(), Agent::start());
    let (wt, theirs) = (world.worktree("plain-none"), world.worktree("plain-holds"));
    let held = run(for_owner(&sandbox, &theirs, other.pid(), &["acquire"]));
    assert_eq!(held.code, 0, "{held:?}");

    let out = run(each(
        &sandbox,
        &wt,
        lead.pid(),
        &["--wait", "0"],
        "",
        &["a", "b", "c"],
    ));

    assert_eq!(out.code, 1, "{out:?}");
    assert!(out.stderr.contains("nothing free in 0s: "), "{out:?}");
    assert!(out.stdout.starts_with("exit 75 "), "{out:?}");
    assert!(
        out.stdout.contains("0 of 3 ok, 1 failed, 2 not run"),
        "{out:?}"
    );

    // A phone nobody has is the same for every item: the first one's refusal ends the run.
    let out = run(each(
        &sandbox,
        &wt,
        lead.pid(),
        &["--serial", "FAKEPHONE09"],
        "",
        &["a", "b", "c"],
    ));
    assert_eq!(out.code, 1, "{out:?}");
    assert!(
        out.stderr.contains("no phone FAKEPHONE09 is attached"),
        "{out:?}"
    );
    assert!(
        out.stdout.contains("0 of 3 ok, 1 failed, 2 not run"),
        "{out:?}"
    );
}

#[test]
fn each_refuses_a_command_line_it_cannot_run() {
    let (sandbox, world) = lab();
    let wt = world.worktree("plain-usage");
    for (args, why) in [
        (&["each", "--", "true"][..], "::: <item>..."),
        (&["each", "--", "true", ":::"], "::: <item>..."),
        (&["each", ":::", "a"], "::: <item>..."),
        (
            &["each", "--keep", "--", "true", ":::", "a"],
            "--keep is run's only",
        ),
        (
            &["each", "--jobs", "0", "--", "true", ":::", "a"],
            "--jobs takes",
        ),
        (&["each", "--", "true", ":::", "a", ":::", "b"], "one :::"),
        (
            &["run", "--jobs", "2", "--", "true"],
            "unknown option --jobs",
        ),
    ] {
        let out = owned(&sandbox, &wt, args);
        assert_eq!(out.code, 2, "{args:?}: {out:?}");
        assert!(out.stderr.contains(why), "{args:?}: {out:?}");
    }
}
