//! The cockpit's Lab and Queue sections, and the stacks and docker in Systems: slots active out
//! of known, phones ready out of plugged in, requests queued and the oldest's age, from the
//! daemon's stored checks. The phone watcher re-checks each free phone's readiness and leaves
//! leased ones alone. No row names a holder, slot owner or waiter.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::cockpit::{chip, feed, feed_until, row, section};
use crate::lab::{Agent, for_owner, lab, owned, write_machine_config};
use crate::support::world::{World, poll_until};
use crate::support::{Sandbox, SetOnDrop, finish, run, seed, spawn};

const PIXEL: &str = "plug FAKEPHONE01 device usb:1-1 model:Pixel_8";

/// The golden world with phones and stacks re-checked ten times a second, its daemon running.
fn watching() -> (Sandbox, World) {
    let (sandbox, world) = lab();
    let sandbox = sandbox.env("FACTORY_ADB_BACKOFF_MS", "1000");
    write_machine_config(&sandbox, r#""readinessCheckSec": 0.1"#);
    let wt = world.worktree("plain-bar");
    let status = run(crate::lab::devlab(&sandbox, &wt, &["status"]));
    assert_eq!(status.code, 0, "{status:?}");
    (sandbox, world)
}

fn phones(feed: &Value) -> Value {
    row(feed, "lab", "phones")["text"].clone()
}

/// How many adb calls were made to phone `serial`.
fn calls_to(sandbox: &Sandbox, serial: &str) -> usize {
    sandbox
        .calls("adb")
        .iter()
        .filter(|c| c.first().is_some_and(|a| a == "-s") && c.get(1).is_some_and(|s| s == serial))
        .count()
}

/// How many times phone `serial`'s screen was probed.
fn probes(sandbox: &Sandbox, serial: &str) -> usize {
    sandbox
        .calls("adb")
        .iter()
        .filter(|c| c.get(1).is_some_and(|s| s == serial))
        .filter(|c| c.last().is_some_and(|cmd| cmd.contains("dumpsys power")))
        .count()
}

#[test]
fn a_free_phone_that_locks_is_not_ready_until_it_is_unlocked() {
    let (sandbox, world) = watching();
    world.apply(PIXEL).unwrap();
    let (ready, last) = feed_until(&sandbox, |f| phones(f) == "1/1 ready");
    assert!(ready, "{last}");
    assert_eq!(row(&last, "lab", "phones")["tone"], "ok", "{last}");

    world.apply("lock FAKEPHONE01").unwrap();
    let (locked, last) = feed_until(&sandbox, |f| phones(f) == "0/1 ready");
    assert!(locked, "{last}");
    assert_eq!(row(&last, "lab", "phones")["tone"], "warn", "{last}");

    world.apply("unlock FAKEPHONE01").unwrap();
    let (cleared, last) = feed_until(&sandbox, |f| phones(f) == "1/1 ready");
    assert!(cleared, "{last}");
}

#[test]
fn a_leased_phone_gets_no_recheck_and_its_holder_is_never_named() {
    let (sandbox, world) = watching();
    world.apply(PIXEL).unwrap();
    world
        .apply("plug FAKEPHONE02 device usb:1-2 model:Pixel_7")
        .unwrap();
    let (ready, last) = feed_until(&sandbox, |f| phones(f) == "2/2 ready");
    assert!(ready, "{last}");
    let owner = Agent::start();
    let held = run(for_owner(
        &sandbox,
        &world.worktree("plain-held"),
        owner.pid(),
        &["acquire", "--phone"],
    ));
    assert_eq!(held.code, 0, "{held:?}");
    let (leased, free) = if held.stdout.contains("ANDROID_SERIAL=FAKEPHONE01") {
        ("FAKEPHONE01", "FAKEPHONE02")
    } else {
        ("FAKEPHONE02", "FAKEPHONE01")
    };

    world.apply(&format!("lock {leased}")).unwrap();
    let before = calls_to(&sandbox, leased);
    let free_before = probes(&sandbox, free);
    assert!(
        poll_until(|| probes(&sandbox, free) >= free_before + 10),
        "the free phone was probed {} more times",
        probes(&sandbox, free) - free_before
    );

    assert_eq!(calls_to(&sandbox, leased), before);

    // adb's stream ends and comes back: the free phone is prepped and probed again, as it may
    // have been replugged meanwhile, and the leased one is left alone.
    world.restart_trackers(|| {});
    let free_before = probes(&sandbox, free);
    assert!(poll_until(|| probes(&sandbox, free) >= free_before + 5));
    assert_eq!(
        calls_to(&sandbox, leased),
        before,
        "{:?}",
        sandbox.calls("adb")
    );
    let last = feed(&sandbox);
    let text = last.to_string();
    assert!(
        !text.contains("plain-held") && !text.contains(leased) && !text.contains("Pixel"),
        "{last}"
    );
}

#[test]
fn slots_count_active_out_of_known_and_systems_counts_the_stacks_up() {
    let (sandbox, world) = watching();
    let wt = world.worktree("demo-outside");
    let held = owned(&sandbox, &wt, &["acquire", "--no-device", "--quiet"]);
    assert_eq!(held.code, 0, "{held:?}");
    // demo has two slots: the sweep finds the one never leased too.
    let (active, last) = feed_until(&sandbox, |f| {
        row(f, "lab", "slots")["text"] == "1/2 active"
            && row(f, "systems", "stacks")["text"] == "0/2 up"
    });
    assert!(active, "{last}");
    assert_eq!(chip(&last, "lab")["text"], "1/2", "{last}");
    assert_eq!(row(&last, "systems", "stacks")["kind"], "meter", "{last}");
    assert!(!last.to_string().contains("demo-outside"), "{last}");
    assert_eq!(owned(&sandbox, &wt, &["release"]).code, 0);

    world.apply("container supabase_db_demo").unwrap();
    let (up, last) = feed_until(&sandbox, |f| {
        row(f, "systems", "stacks")["text"] == "1/2 up"
            && row(f, "lab", "slots")["text"] == "0/2 active"
    });
    assert!(up, "{last}");
    assert_eq!(row(&last, "systems", "stacks")["value"], 0.5, "{last}");
    // The world's containers have no cgroup to read: what they hold is not shown as nothing.
    assert!(row(&last, "lab", "stacks memory").is_null(), "{last}");

    world.apply("container supabase_db_demo_s1").unwrap();
    let (all, last) = feed_until(&sandbox, |f| row(f, "systems", "stacks").is_null());
    assert!(all, "every stack up has no row: {last}");
}

#[test]
fn docker_down_is_a_system_down() {
    let (sandbox, world) = watching();
    let wt = world.worktree("demo-docker");
    let held = owned(&sandbox, &wt, &["acquire", "--no-device", "--quiet"]);
    assert_eq!(held.code, 0, "{held:?}");
    let (seen, last) = feed_until(&sandbox, |f| {
        row(f, "systems", "stacks")["text"] == "0/2 up"
    });
    assert!(seen, "{last}");
    assert!(row(&last, "systems", "docker").is_null(), "{last}");

    world.apply("break docker").unwrap();
    let (down, last) = feed_until(&sandbox, |f| row(f, "systems", "docker")["text"] == "down");
    assert!(down, "{last}");
    assert_eq!(
        row(&last, "systems", "docker")["tone"],
        "critical",
        "{last}"
    );
    assert_eq!(chip(&last, "systems")["text"], "1 down", "{last}");
    assert_eq!(chip(&last, "systems")["tone"], "critical", "{last}");

    world.apply("mend docker").unwrap();
    let (up, last) = feed_until(&sandbox, |f| row(f, "systems", "docker").is_null());
    assert!(up, "{last}");
}

#[test]
fn the_queue_counts_requests_waiting_and_the_oldest_ones_age_without_naming_them() {
    let (sandbox, world) = lab();
    let (a, b) = (Agent::start(), Agent::start());
    world.apply(PIXEL).unwrap();
    let (wa, wb) = (
        world.worktree("plain-first"),
        world.worktree("plain-second"),
    );
    let held = run(for_owner(&sandbox, &wa, a.pid(), &["acquire", "--phone"]));
    assert_eq!(held.code, 0, "{held:?}");
    let empty = feed(&sandbox);
    assert_eq!(chip(&empty, "queue")["text"], "empty", "{empty}");

    let queued = spawn(for_owner(
        &sandbox,
        &wb,
        b.pid(),
        &["acquire", "--phone", "--wait", "30"],
    ));
    let (waiting, last) = feed_until(&sandbox, |f| chip(f, "queue")["text"] == "1 waiting");
    assert!(waiting, "{last}");
    assert_eq!(row(&last, "queue", "waiting")["text"], "1", "{last}");
    assert!(
        row(&last, "queue", "oldest")["text"]
            .as_str()
            .is_some_and(|age| age.ends_with('s') || age.ends_with('m')),
        "{last}"
    );
    let text = last.to_string();
    assert!(
        !text.contains("plain-first") && !text.contains("plain-second"),
        "{last}"
    );

    let freed = run(for_owner(&sandbox, &wa, a.pid(), &["release"]));
    assert_eq!(freed.code, 0, "{freed:?}");
    assert_eq!(finish(queued).code, 0);
    let (gone, last) = feed_until(&sandbox, |f| chip(f, "queue")["text"] == "empty");
    assert!(gone, "{last}");
    assert!(row(&last, "queue", "oldest").is_null(), "{last}");
}

#[test]
fn the_cockpit_reads_the_lab_without_writing_to_it() {
    let (sandbox, world) = lab();
    let wt = world.worktree("demo-read");
    let held = owned(&sandbox, &wt, &["acquire", "--no-device", "--quiet"]);
    assert_eq!(held.code, 0, "{held:?}");
    // The grant's event is in the ledger: no write of the daemon's own is left to make.
    assert!(poll_until(|| std::fs::read_to_string(sandbox.ledger())
        .is_ok_and(|ledger| ledger.contains("demo-read"))));
    let (seen, last) = feed_until(&sandbox, |f| row(f, "lab", "slots")["text"] == "1/2 active");
    assert!(seen, "{last}");

    // Another writer holds the store: a cockpit that wrote would wait for it, one that reads
    // doesn't.
    let lock = seed::hold_write_lock(&sandbox.path("state/factory/lab.db"));
    let started = Instant::now();
    let last = feed(&sandbox);
    let took = started.elapsed();
    drop(lock);

    assert!(section(&last, "lab")["error"].is_null(), "{last}");
    assert_eq!(row(&last, "lab", "slots")["text"], "1/2 active", "{last}");
    assert!(took < Duration::from_secs(3), "{took:?}");
}

#[test]
fn the_watcher_keeps_its_rechecks_while_adbs_list_keeps_changing() {
    let (sandbox, world) = lab();
    write_machine_config(&sandbox, r#""readinessCheckSec": 0.3"#);
    let wt = world.worktree("plain-churn");
    assert_eq!(run(crate::lab::devlab(&sandbox, &wt, &["status"])).code, 0);
    world.apply(PIXEL).unwrap();
    let (ready, last) = feed_until(&sandbox, |f| phones(f) == "1/1 ready");
    assert!(ready, "{last}");

    let done = AtomicBool::new(false);
    let locked = std::thread::scope(|scope| {
        scope.spawn(|| {
            let deadline = Instant::now() + Duration::from_secs(30);
            while !done.load(Ordering::Relaxed) && Instant::now() < deadline {
                world
                    .apply("plug FAKEPHONE02 device usb:1-2 model:Pixel_7")
                    .unwrap();
                world.apply("unplug FAKEPHONE02").unwrap();
            }
        });
        let _stop = SetOnDrop(&done);
        world.apply("lock FAKEPHONE01").unwrap();
        // Pixel 8 locked: no phone is ready, whether Pixel 7 is listed at that moment or not.
        feed_until(&sandbox, |f| {
            phones(f).as_str().is_some_and(|t| t.starts_with("0/"))
        })
    });

    assert!(locked.0, "{}", locked.1);
}
