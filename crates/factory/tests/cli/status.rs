//! `factory status`: leases, the queue, reviewer quotas, waits, leads and session contexts on one
//! screen, read from the daemon's own state.

use rustix::process::Signal;
use serde_json::{Value, json};

use crate::cockpit::{slot_checked, sweep_over};
use crate::lab::{Agent, for_owner, lab, waiting, write_machine_config};
use crate::monitor::{self, append, subagent_log, usage};
use crate::router::{
    CLEAN_REPORT, claude_writes, codex_out_of_quota, configure, reset_in_two_hours,
};
use crate::support::herdr::FakeHerdr;
use crate::support::world::poll_until;
use crate::support::{Run, Sandbox, finish, kill_group, run, seed, spawn, stop_daemon};

/// `factory status`, which must succeed.
fn status(sandbox: &Sandbox) -> Run {
    let out = sandbox.factory(&["status"]);
    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{out:?}");
    out
}

/// `factory status --json`, which must succeed.
fn record(sandbox: &Sandbox) -> Value {
    let out = sandbox.factory(&["status", "--json"]);
    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{out:?}");
    assert_eq!(out.stdout_lines().len(), 1, "{out:?}");
    serde_json::from_str(&out.stdout).unwrap()
}

/// Asks for the screen until `done` accepts it, failing the test when it never does.
fn screen_until(sandbox: &Sandbox, what: &str, done: impl Fn(&[&str]) -> bool) -> Run {
    let mut last = status(sandbox);
    let seen = poll_until(|| {
        last = status(sandbox);
        done(&last.stdout_lines())
    });
    assert!(seen, "never saw {what}; last {last:?}");
    last
}

#[test]
fn an_idle_factory_says_so_in_every_section() {
    let sandbox = Sandbox::new();

    let out = sandbox.factory(&["status"]);

    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{out:?}");
    let lines = out.stdout_lines();
    assert!(lines[0].starts_with("factory status "), "{out:?}");
    let sections: Vec<&str> = lines
        .iter()
        .filter(|line| !line.starts_with(' '))
        .map(|line| line.split([':', ' ']).next().unwrap_or_default())
        .collect();
    assert_eq!(
        sections,
        [
            "factory", "lab", "review", "claude", "codex", "agy", "waits", "leads"
        ],
        "{out:?}"
    );
    // The lab counts what a lead may use, all of it with no CI slice, stack or kvm job (#166).
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("lab: idle, ") && line.ends_with(" GB free for a lead")),
        "{out:?}"
    );
    assert!(lines.contains(&"waits: none"), "{out:?}");
    // No Codex to ask is no 0%: the row says it could not read.
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("codex usage unreadable: ")),
        "{out:?}"
    );
}

#[test]
fn json_gives_every_field_of_every_section() {
    let sandbox = Sandbox::new();

    let shown = record(&sandbox);

    let keys = |value: &Value| -> Vec<String> {
        let mut keys: Vec<String> = value.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        keys
    };
    assert_eq!(
        keys(&shown),
        [
            "agy",
            "ci",
            "claude",
            "codex",
            "lab",
            "leads",
            "now",
            "review",
            "review_queue",
            "waits"
        ]
    );
    assert_eq!(keys(&shown["agy"]), ["error", "groups", "guard", "seen"]);
    assert_eq!(keys(&shown["ci"]), ["error", "expected", "next", "repos"]);
    assert_eq!(
        keys(&shown["claude"]),
        [
            "hold",
            "resets",
            "until",
            "used_percent",
            "verdict",
            "windows"
        ]
    );
    assert_eq!(shown["claude"]["verdict"], "unknown", "{shown}");
    assert_eq!(
        keys(&shown["lab"]),
        [
            "leases",
            "mem_after_ci_mb",
            "needs",
            "queue",
            "reservations",
            "room",
            "slots",
            "stacks_checking"
        ]
    );
    assert_eq!(
        keys(&shown["lab"]["room"]),
        [
            "available_mb",
            "ci_headroom_mb",
            "emulators",
            "emulators_mb",
            "free_mb",
            "leads",
            "leads_mb",
            "stacks",
            "stacks_mb"
        ]
    );
    assert_eq!(
        keys(&shown["lab"]["needs"]),
        ["defaults", "floor_mb", "needs"]
    );
    assert_eq!(keys(&shown["leads"]), ["error", "leads", "monitor"]);
    assert!(
        shown["now"].as_i64().unwrap() > 1_700_000_000_000,
        "{shown}"
    );
    let names: Vec<&str> = shown["review"]
        .as_array()
        .unwrap()
        .iter()
        .map(|backend| backend["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["agy-gemini", "codex", "claude"],
        "the default backends: {shown}"
    );
    assert_eq!(
        keys(&shown["review"][0]),
        [
            "concurrency",
            "name",
            "quota",
            "reason",
            "resets",
            "running",
            "tiers",
            "when_busy"
        ]
    );
}

#[test]
fn a_broken_config_is_refused_in_one_line_naming_the_file() {
    let sandbox = Sandbox::new();
    configure(
        &sandbox,
        "[[review.backend]]\ncli = \"claude\"\nconcurrency = 0\n",
    );

    let out = sandbox.factory(&["status"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(out.stdout, "");
    assert_eq!(out.stderr_lines().len(), 1, "{out:?}");
    assert!(out.stderr.contains("config.toml"), "{out:?}");
}

#[test]
fn a_cooled_backend_shows_when_it_resets_and_the_other_is_available() {
    let sandbox = Sandbox::new().env("TZ", "UTC");
    let repo = sandbox.repo();
    let (reset, until) = reset_in_two_hours();
    sandbox.fake("codex", &codex_out_of_quota(&reset));
    sandbox.fake("claude", &claude_writes(CLEAN_REPORT));
    let reviewed = sandbox.factory_in(&repo, &["review", "main", "t1-r1"]);
    assert_eq!(reviewed.code, 0, "{reviewed:?}");

    let out = status(&sandbox);

    let lines = out.stdout_lines();
    let at = until.to_string();
    // A reset on another day than the one the title is dated shows its date too.
    let today = lines[0].strip_prefix("factory status ").unwrap();
    let day = if today[..10] == at[..10] {
        String::new()
    } else {
        format!("{} ", &at[5..10])
    };
    let codex = lines.iter().find(|l| l.starts_with("  codex")).unwrap();
    assert!(
        codex.contains(&format!("cooling, resets {day}{}Z (in 2h)", &at[11..16])),
        "{out:?}"
    );
    let claude = lines.iter().find(|l| l.starts_with("  claude")).unwrap();
    assert!(claude.contains("available, 0/"), "{out:?}");
    assert!(lines.contains(&"review quota"), "{out:?}");
    let shown = record(&sandbox);
    let pool = |name: &str| {
        shown["review"]
            .as_array()
            .unwrap()
            .iter()
            .find(|backend| backend["name"] == name)
            .unwrap_or_else(|| panic!("no {name} in {shown}"))
    };
    assert_eq!(pool("agy-gemini")["quota"], "unknown", "{shown}");
    assert_eq!(pool("codex")["quota"], "cooling", "{shown}");
    assert_eq!(pool("codex")["resets"], until.unix_millis(), "{shown}");
    assert_eq!(pool("claude")["quota"], "available", "{shown}");
    assert_eq!(pool("claude")["resets"], Value::Null, "{shown}");
}

#[test]
fn leads_show_their_context_and_their_subagents_when_the_steward_runs() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let log = monitor::lead(&sandbox, &herdr, 1, "cart", "working");
    append(&log, &[usage(212_000, false)]);
    let sub = subagent_log(&log, "a1");
    append(&sub, &[usage(170_000, true)]);
    monitor::start(&sandbox);
    monitor::await_status(&sandbox, "the subagent at 170k", |s| {
        s["leads"][0]["subagents"][0]["tokens"] == 170_000 && s["leads"][0]["tokens"] == 212_000
    });

    let out = status(&sandbox);

    let lines = out.stdout_lines();
    assert!(lines.contains(&"leads: 1, monitor on"), "{out:?}");
    let cart = lines.iter().find(|l| l.starts_with("  lead-cart")).unwrap();
    assert_eq!(
        cart.split_whitespace().collect::<Vec<_>>(),
        ["lead-cart", "working", "212k", "1", "sub,", "most", "170k"],
        "{out:?}"
    );
    let shown = record(&sandbox);
    let lead = &shown["leads"]["leads"][0];
    assert_eq!(shown["leads"]["monitor"], true, "{shown}");
    assert_eq!(shown["leads"]["error"], Value::Null, "{shown}");
    assert_eq!(lead["name"], "lead-cart", "{shown}");
    assert_eq!(lead["state"], "working", "{shown}");
    assert_eq!(lead["pane"], "w1:p1", "{shown}");
    assert_eq!(lead["session"], "s1", "{shown}");
    assert_eq!(lead["tokens"], 212_000, "{shown}");
    assert_eq!(lead["subagents"][0]["tokens"], 170_000, "{shown}");
    assert_eq!(lead["subagents"][0]["agent"], "agent-a1", "{shown}");
}

#[test]
fn leads_show_without_context_while_the_steward_is_off() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    monitor::lead(&sandbox, &herdr, 1, "cart", "working");

    let out = screen_until(&sandbox, "the lead", |lines| {
        lines.contains(&"leads: 1, monitor off")
    });

    let cart = out
        .stdout_lines()
        .into_iter()
        .find(|l| l.starts_with("  lead-cart"))
        .unwrap();
    assert_eq!(
        cart.split_whitespace().collect::<Vec<_>>(),
        ["lead-cart", "working", "-"],
        "{out:?}"
    );
    assert_eq!(record(&sandbox)["leads"]["leads"][0]["tokens"], Value::Null);
}

#[test]
fn leads_say_so_in_one_line_when_herdr_is_not_there() {
    let sandbox = Sandbox::new();

    let out = status(&sandbox);

    assert!(
        out.stdout_lines()
            .contains(&"leads: herdr unavailable, see factory lead list"),
        "{out:?}"
    );
    let shown = record(&sandbox);
    assert!(
        shown["leads"]["error"]
            .as_str()
            .is_some_and(|why| why.contains("herdr")),
        "{shown}"
    );
}

#[test]
fn a_registered_wait_shows_who_waits_on_what_until_it_ends() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    monitor::lead(&sandbox, &herdr, 1, "cart", "working");
    monitor::lead(&sandbox, &herdr, 2, "pay", "working");
    let mut cmd = sandbox.factory_command(&["wait", "lead", "pay"]);
    cmd.env("HERDR_PANE_ID", "w1:p1");
    let child = spawn(cmd);

    screen_until(&sandbox, "the wait", |lines| {
        lines.contains(&"  lead-cart -> lead-pay")
    });

    let shown = record(&sandbox);
    assert_eq!(
        shown["waits"],
        serde_json::json!([
            {"pane": "w1:p1", "lead": "lead-cart", "kind": "lead", "on": "lead-pay"}
        ]),
        "{shown}"
    );
    assert!(status(&sandbox).stdout_lines().contains(&"waits: 1"));
    herdr.status("w2:p1", "blocked");
    assert_eq!(finish(child).code, 10);
    let out = screen_until(&sandbox, "the wait to end", |lines| {
        lines.contains(&"waits: none")
    });
    assert!(!out.stdout.contains("lead-pay ->"), "{out:?}");
}

#[test]
fn leases_slots_and_the_queue_come_from_the_lab() {
    let (sandbox, world) = lab();
    let (a, b, c) = (Agent::start(), Agent::start(), Agent::start());
    let [wa, wb, wc] = ["demo-a", "demo-b", "demo-c"].map(|n| world.worktree(n));
    for (agent, wt) in [(&a, &wa), (&b, &wb)] {
        let held = run(for_owner(
            &sandbox,
            wt,
            agent.pid(),
            &["acquire", "--no-device"],
        ));
        assert_eq!(held.code, 0, "{held:?}");
    }
    let queued = spawn(for_owner(
        &sandbox,
        &wc,
        c.pid(),
        &["acquire", "--no-device", "--wait", "30"],
    ));
    assert!(poll_until(|| waiting(&sandbox, &wa) == ["demo-c"]));

    let out = status(&sandbox);

    let lines = out.stdout_lines();
    assert!(shows_lab(&lines, "2 leased, 0 free, 1 queued"), "{out:?}");
    let leases: Vec<&&str> = lines.iter().filter(|l| l.starts_with("  lease ")).collect();
    assert_eq!(leases.len(), 2, "{out:?}");
    assert!(
        leases[0].contains("demo-a") && leases[0].contains(&format!("sleep:{}", a.pid())),
        "{out:?}"
    );
    assert!(leases[1].contains("demo-b"), "{out:?}");
    let queue: Vec<&&str> = lines
        .iter()
        .filter(|l| l.starts_with("  queued "))
        .collect();
    assert!(queue.len() == 1 && queue[0].contains("demo-c"), "{out:?}");
    let shown = record(&sandbox);
    assert_eq!(
        shown["lab"]["leases"].as_array().unwrap().len(),
        2,
        "{shown}"
    );
    assert_eq!(shown["lab"]["leases"][0]["id"], 1, "{shown}");
    assert_eq!(shown["lab"]["leases"][0]["slot"], 0, "{shown}");
    assert_eq!(
        shown["lab"]["leases"][0]["owner"],
        format!("sleep:{}", a.pid())
    );
    assert_eq!(shown["lab"]["slots"][0]["lease"], 1, "{shown}");
    assert_eq!(shown["lab"]["slots"][1]["lease"], 2, "{shown}");
    assert_eq!(
        shown["lab"]["queue"].as_array().unwrap().len(),
        1,
        "{shown}"
    );
    assert!(
        shown["lab"]["queue"][0]["label"]
            .as_str()
            .is_some_and(|label| label.contains("demo-c")),
        "{shown}"
    );

    let freed = run(for_owner(&sandbox, &wa, a.pid(), &["release"]));
    assert_eq!(freed.code, 0, "{freed:?}");
    assert_eq!(finish(queued).code, 0);
    let after = status(&sandbox);
    assert!(
        shows_lab(&after.stdout_lines(), "2 leased, 0 free, 0 queued"),
        "{after:?}"
    );
}

#[test]
fn the_room_for_a_lead_sets_aside_each_stack_granted_or_queued_that_does_not_run_yet() {
    let (sandbox, world) = lab();
    write_machine_config(&sandbox, r#""stackRamMB": 1024, "readinessCheckSec": 0.1"#);
    let (a, b, c) = (Agent::start(), Agent::start(), Agent::start());
    let [wa, wb, wc] = ["demo-a", "demo-b", "demo-c"].map(|n| world.worktree(n));
    for (agent, wt) in [(&a, &wa), (&b, &wb)] {
        let held = run(for_owner(
            &sandbox,
            wt,
            agent.pid(),
            &["acquire", "--no-device"],
        ));
        assert_eq!(held.code, 0, "{held:?}");
    }
    let queued = spawn(for_owner(
        &sandbox,
        &wc,
        c.pid(),
        &["acquire", "--no-device", "--wait", "30"],
    ));
    assert!(poll_until(|| waiting(&sandbox, &wa) == ["demo-c"]));

    // Two slots leased with no stack up, and one request queued for a slot.
    let room = room_when(&sandbox, |room| room["stacks"] == 3);
    assert_eq!(room["stacks_mb"], 3 * 1024, "{room}");
    // A lead is admitted on the two stacks granted alone: the queued request is promised nothing
    // yet (#225). 6.5 GB less those 2 GB leaves a 4 GB lead room above the floor of 0; with the
    // queued stack's 1 GB too it would not fit.
    sandbox.mem_available_mb(6 * 1024 + 512);
    let admitted = sandbox.factory(&["wait", "room", "demo", "--timeout", "1s"]);
    assert_eq!(admitted.code, 0, "{admitted:?}");
    sandbox.mem_available_mb(64 * 1024);
    let out = status(&sandbox);
    assert!(
        out.stdout_lines()
            .iter()
            .any(|line| line.starts_with("lab: 2 leased, 0 free, 1 queued, ")
                && line.ends_with(" GB free for a lead")),
        "{out:?}"
    );
    let feed = crate::cockpit::feed(&sandbox);
    assert!(
        crate::cockpit::row(&feed, "host", "room")["text"]
            .as_str()
            .is_some_and(|room| room.ends_with(" GiB")),
        "{feed}"
    );

    // A stack that runs is in the host's available memory already.
    world.apply("container supabase_db_demo").unwrap();
    let room = room_when(&sandbox, |room| room["stacks"] == 2);
    assert_eq!(room["stacks_mb"], 2 * 1024, "{room}");

    let freed = run(for_owner(&sandbox, &wa, a.pid(), &["release"]));
    assert_eq!(freed.code, 0, "{freed:?}");
    assert_eq!(finish(queued).code, 0);
}

#[test]
fn a_queued_reserve_sets_aside_a_stack_for_each_slot_it_asks_for() {
    let (sandbox, world) = lab();
    write_machine_config(&sandbox, r#""stackRamMB": 1024, "maxSlotsPerOwner": 2"#);
    let (a, b, lead) = (Agent::start(), Agent::start(), Agent::start());
    let [wa, wb, wl] = ["demo-a", "demo-b", "demo-lead"].map(|n| world.worktree(n));
    for (agent, wt) in [(&a, &wa), (&b, &wb)] {
        let held = run(for_owner(
            &sandbox,
            wt,
            agent.pid(),
            &["acquire", "--no-device"],
        ));
        assert_eq!(held.code, 0, "{held:?}");
    }
    let queued = spawn(for_owner(
        &sandbox,
        &wl,
        lead.pid(),
        &["reserve", "--slots", "2", "--wait", "30"],
    ));
    assert!(poll_until(|| waiting(&sandbox, &wa) == ["demo-lead"]));

    // Both slots held, and two more asked for.
    let room = room_when(&sandbox, |room| room["stacks"] == 4);
    assert_eq!(room["stacks_mb"], 4 * 1024, "{room}");

    for (agent, wt) in [(&a, &wa), (&b, &wb)] {
        assert_eq!(
            run(for_owner(&sandbox, wt, agent.pid(), &["release"])).code,
            0
        );
    }
    assert_eq!(finish(queued).code, 0);
}

#[test]
fn a_queued_reserve_sets_aside_only_the_slots_its_owners_cap_leaves_it() {
    let (sandbox, world) = lab();
    write_machine_config(&sandbox, r#""stackRamMB": 1024, "maxSlotsPerOwner": 2"#);
    let (a, lead) = (Agent::start(), Agent::start());
    let [wa, wl] = ["demo-a", "demo-lead"].map(|n| world.worktree(n));
    let reserved = run(for_owner(&sandbox, &wl, lead.pid(), &["reserve"]));
    assert_eq!(reserved.code, 0, "{reserved:?}");
    let held = run(for_owner(
        &sandbox,
        &wa,
        a.pid(),
        &["acquire", "--no-device"],
    ));
    assert_eq!(held.code, 0, "{held:?}");
    let queued = spawn(for_owner(
        &sandbox,
        &wl,
        lead.pid(),
        &["reserve", "--slots", "2", "--wait", "30"],
    ));
    assert!(poll_until(|| waiting(&sandbox, &wa) == ["demo-lead"]));

    let room = record(&sandbox)["lab"]["room"].clone();

    // Both slots held, and the one more a cap of two leaves the lead.
    assert_eq!(room["stacks"], 3, "{room}");
    assert_eq!(run(for_owner(&sandbox, &wa, a.pid(), &["release"])).code, 0);
    assert_eq!(finish(queued).code, 0);
}

#[test]
fn an_owners_queued_requests_together_set_aside_no_more_than_its_cap() {
    let (sandbox, world) = lab();
    write_machine_config(&sandbox, r#""stackRamMB": 1024, "maxSlotsPerOwner": 2"#);
    let (a, b, lead) = (Agent::start(), Agent::start(), Agent::start());
    let [wa, wb, wl, wm] =
        ["demo-a", "demo-b", "demo-lead", "demo-more"].map(|n| world.worktree(n));
    for (agent, wt) in [(&a, &wa), (&b, &wb)] {
        let held = run(for_owner(
            &sandbox,
            wt,
            agent.pid(),
            &["acquire", "--no-device"],
        ));
        assert_eq!(held.code, 0, "{held:?}");
    }
    let reserve = spawn(for_owner(
        &sandbox,
        &wl,
        lead.pid(),
        &["reserve", "--slots", "2", "--wait", "8"],
    ));
    assert!(poll_until(|| waiting(&sandbox, &wa) == ["demo-lead"]));
    let acquire = spawn(for_owner(
        &sandbox,
        &wm,
        lead.pid(),
        &["acquire", "--no-device", "--quiet", "--wait", "8"],
    ));
    assert!(poll_until(|| waiting(&sandbox, &wa).len() == 2));

    let room = record(&sandbox)["lab"]["room"].clone();

    // Both slots held, and the two a cap of two lets the lead take, whichever request takes them.
    assert_eq!(room["stacks"], 4, "{room}");
    assert_eq!(finish(reserve).code, 75);
    assert_eq!(finish(acquire).code, 75);
}

#[test]
fn a_queued_request_that_will_use_a_slot_already_set_aside_takes_no_second_stack() {
    let (sandbox, world) = lab();
    write_machine_config(&sandbox, r#""stackRamMB": 1024"#);
    let (owner, lead, child) = (Agent::start(), Agent::start(), Agent::start());
    let [wo, wl, wc] = ["demo-owner", "demo-lead", "demo-child"].map(|n| world.worktree(n));
    let held = run(for_owner(
        &sandbox,
        &wo,
        owner.pid(),
        &["acquire", "--no-device"],
    ));
    assert_eq!(held.code, 0, "{held:?}");
    let reserved = run(for_owner(&sandbox, &wl, lead.pid(), &["reserve"]));
    assert_eq!(reserved.code, 0, "{reserved:?}");
    // No phone is plugged in: the lease's owner asks for one for its lease, and an implementer
    // asks for one with the lead's reservation; both wait.
    let ask = ["acquire", "--phone", "--quiet", "--wait", "8"];
    let for_lease = spawn(for_owner(&sandbox, &wo, owner.pid(), &ask));
    let mut with_reservation = for_owner(&sandbox, &wc, child.pid(), &ask);
    with_reservation.env("DEVLAB_RESERVATION", "1");
    let for_reservation = spawn(with_reservation);
    assert!(poll_until(|| waiting(&sandbox, &wo).len() == 2));

    let room = record(&sandbox)["lab"]["room"].clone();

    assert_eq!(room["stacks"], 2, "{room}");
    // With the reservation given back, the implementer's request asks for a slot of its own.
    let released = run(for_owner(
        &sandbox,
        &wl,
        lead.pid(),
        &["reserve", "--release"],
    ));
    assert_eq!(released.code, 0, "{released:?}");
    let room = record(&sandbox)["lab"]["room"].clone();
    assert_eq!(room["stacks"], 2, "{room}");
    assert!(
        record(&sandbox)["lab"]["reservations"]
            .as_array()
            .is_some_and(Vec::is_empty)
    );
    assert_eq!(finish(for_lease).code, 75);
    assert_eq!(finish(for_reservation).code, 75);
}

#[test]
fn an_acquire_queued_on_a_reservation_before_the_upgrade_takes_no_second_stack_once_resumed() {
    let (sandbox, world) = lab();
    write_machine_config(&sandbox, r#""stackRamMB": 1024"#);
    let (lead, child) = (Agent::start(), Agent::start());
    let [wl, wc] = ["demo-lead", "demo-child"].map(|n| world.worktree(n));
    let reserved = run(for_owner(&sandbox, &wl, lead.pid(), &["reserve"]));
    assert_eq!(reserved.code, 0, "{reserved:?}");
    // No phone is plugged in: an implementer asks for one with the lead's reservation, and waits.
    let mut ask = for_owner(
        &sandbox,
        &wc,
        child.pid(),
        &["acquire", "--phone", "--quiet", "--wait", "120"],
    );
    ask.env("DEVLAB_RESERVATION", "1");
    let queued = spawn(ask);
    assert!(poll_until(|| waiting(&sandbox, &wl) == ["demo-child"]));

    // The caller sleeps through an upgrade: the store the new daemon opens has the request as a
    // build before #166 kept it, naming no reservation (the column it adds starts empty).
    kill_group(queued.id(), Signal::STOP);
    stop_daemon(&sandbox);
    seed::write(
        &sandbox.path("state/factory/lab.db"),
        "UPDATE waiters SET reservation = NULL",
    );
    kill_group(queued.id(), Signal::CONT);

    // Resumed, the request still waits to turn the reservation into its lease: one stack, the
    // reservation's.
    let room = room_when(&sandbox, |room| {
        room["stacks"] == 1 && waiting(&sandbox, &wl) == ["demo-child"]
    });
    assert_eq!(room["stacks_mb"], 1024, "{room}");
    kill_group(queued.id(), Signal::TERM);
    let _ = finish(queued);
}

#[test]
fn a_phone_acquire_queued_on_a_lease_with_no_slot_sets_no_stack_aside() {
    let (sandbox, world) = lab();
    write_machine_config(&sandbox, r#""stackRamMB": 1024, "maxDevicesPerOwner": 3"#);
    world
        .apply("plug FAKEPHONE01 device usb:1-1 model:Pixel_8")
        .unwrap();
    let lead = Agent::start();
    let [wp, wd] = ["plain-lead", "demo-child"].map(|n| world.worktree(n));
    let held = run(for_owner(
        &sandbox,
        &wp,
        lead.pid(),
        &["acquire", "--phone", "--quiet"],
    ));
    assert_eq!(held.code, 0, "{held:?}");
    // From a project's worktree, the lead asks for a second phone for that lease, which holds no
    // slot; no other phone is plugged in, so it waits.
    let mut ask = for_owner(
        &sandbox,
        &wd,
        lead.pid(),
        &[
            "acquire",
            "--phone",
            "--devices",
            "2",
            "--quiet",
            "--wait",
            "8",
        ],
    );
    ask.env("DEVLAB_LEASE", "1");
    let queued = spawn(ask);
    assert!(poll_until(|| waiting(&sandbox, &wp) == ["demo-child"]));

    let room = record(&sandbox)["lab"]["room"].clone();

    // The grant adds the phone to the lease as it is: no slot, so no stack to start.
    assert_eq!(
        (&room["stacks"], &room["stacks_mb"]),
        (&json!(0), &json!(0)),
        "{room}"
    );
    assert_eq!(finish(queued).code, 75);
}

#[test]
fn a_worktree_whose_config_names_no_stack_sets_none_aside_beside_one_that_does() {
    let (sandbox, world) = lab();
    write_machine_config(&sandbox, r#""stackRamMB": 1024"#);
    let (a, b, c) = (Agent::start(), Agent::start(), Agent::start());
    let [wa, wb] = ["demo-a", "demo-b"].map(|n| world.worktree(n));
    // The same project, checked out where its devlab.json names no stack.
    let wc = world.worktree("bare-c");
    std::fs::write(wc.join("devlab.json"), r#"{"name": "demo", "maxSlots": 2}"#).unwrap();
    for (agent, wt) in [(&a, &wa), (&b, &wb)] {
        let held = run(for_owner(
            &sandbox,
            wt,
            agent.pid(),
            &["acquire", "--no-device"],
        ));
        assert_eq!(held.code, 0, "{held:?}");
    }
    let queued = spawn(for_owner(
        &sandbox,
        &wc,
        c.pid(),
        &["acquire", "--no-device", "--wait", "30"],
    ));
    assert!(poll_until(|| waiting(&sandbox, &wa) == ["bare-c"]));

    let room = record(&sandbox)["lab"]["room"].clone();

    assert_eq!(room["stacks"], 2, "{room}");
    assert_eq!(run(for_owner(&sandbox, &wa, a.pid(), &["release"])).code, 0);
    assert_eq!(finish(queued).code, 0);
}

#[test]
fn a_project_with_no_stack_sets_none_aside() {
    let (sandbox, world) = lab();
    write_machine_config(&sandbox, r#""stackRamMB": 1024"#);
    let (a, b) = (Agent::start(), Agent::start());
    let [wa, wb] = ["solo-a", "solo-b"].map(|n| {
        let wt = world.worktree(n);
        std::fs::write(wt.join("devlab.json"), r#"{"name": "solo", "maxSlots": 1}"#).unwrap();
        wt
    });
    let held = run(for_owner(
        &sandbox,
        &wa,
        a.pid(),
        &["acquire", "--no-device"],
    ));
    assert_eq!(held.code, 0, "{held:?}");
    let queued = spawn(for_owner(
        &sandbox,
        &wb,
        b.pid(),
        &["acquire", "--no-device", "--wait", "30"],
    ));
    assert!(poll_until(|| waiting(&sandbox, &wa) == ["solo-b"]));

    let room = record(&sandbox)["lab"]["room"].clone();

    assert_eq!(
        (&room["stacks"], &room["stacks_mb"]),
        (&json!(0), &json!(0)),
        "{room}"
    );
    assert_eq!(run(for_owner(&sandbox, &wa, a.pid(), &["release"])).code, 0);
    assert_eq!(finish(queued).code, 0);
}

/// `factory status --json`'s room for a lead once `done` accepts it, checked to be the
/// available memory less its parts.
fn room_when(sandbox: &Sandbox, done: impl Fn(&Value) -> bool) -> Value {
    let mut room = Value::Null;
    let seen = poll_until(|| {
        room = record(sandbox)["lab"]["room"].clone();
        done(&room)
    });
    assert!(seen, "never saw the room wanted; last {room}");
    let part = |key: &str| {
        room[key]
            .as_i64()
            .unwrap_or_else(|| panic!("no {key}: {room}"))
    };
    assert_eq!(
        part("free_mb"),
        part("available_mb")
            - part("ci_headroom_mb")
            - part("stacks_mb")
            - part("leads_mb")
            - part("emulators_mb"),
        "{room}"
    );
    room
}

#[test]
fn a_freed_slot_shows_as_free_with_the_worktree_that_had_it() {
    let (sandbox, world) = lab();
    let a = Agent::start();
    let wa = world.worktree("demo-a");
    let held = run(for_owner(
        &sandbox,
        &wa,
        a.pid(),
        &["acquire", "--no-device"],
    ));
    assert_eq!(held.code, 0, "{held:?}");
    let freed = run(for_owner(&sandbox, &wa, a.pid(), &["release"]));
    assert_eq!(freed.code, 0, "{freed:?}");

    let out = status(&sandbox);

    assert!(
        shows_lab(&out.stdout_lines(), "0 leased, 1 free, 0 queued"),
        "{out:?}"
    );
    assert!(out.stdout.contains("/0 free, last demo-a\n"), "{out:?}");
}

#[test]
fn five_leads_three_backends_and_a_busy_lab_fit_one_terminal_screen() {
    let (sandbox, world) = lab();
    configure(
        &sandbox,
        "[[review.backend]]\ncli = \"codex\"\n\n[[review.backend]]\ncli = \"claude\"\n\n\
         [[review.backend]]\ncli = \"agy\"\nname = \"gemini\"\n",
    );
    let herdr = FakeHerdr::start(&sandbox);
    let slugs = [
        "checkout",
        "payments",
        "search-index",
        "onboarding",
        "docs-site",
    ];
    for (n, slug) in (1..).zip(slugs) {
        let log = monitor::lead(&sandbox, &herdr, n, slug, "working");
        append(&log, &[usage(200_000 + u64::from(n) * 1_000, false)]);
    }
    monitor::start(&sandbox);
    let (a, b, c) = (Agent::start(), Agent::start(), Agent::start());
    let [wa, wb, wc] = ["demo-a", "demo-b", "demo-c"].map(|n| world.worktree(n));
    for (agent, wt) in [(&a, &wa), (&b, &wb)] {
        let held = run(for_owner(
            &sandbox,
            wt,
            agent.pid(),
            &["acquire", "--no-device"],
        ));
        assert_eq!(held.code, 0, "{held:?}");
    }
    let queued = spawn(for_owner(
        &sandbox,
        &wc,
        c.pid(),
        &["acquire", "--no-device", "--wait", "30"],
    ));
    assert!(poll_until(|| waiting(&sandbox, &wa) == ["demo-c"]));

    let out = screen_until(&sandbox, "all five leads with a context", |lines| {
        lines.iter().filter(|l| l.starts_with("  lead-")).count() == 5
            && lines.iter().all(|l| !l.ends_with("  -"))
    });

    let lines = out.stdout_lines();
    assert!(lines.len() <= 24, "{} rows:\n{}", lines.len(), out.stdout);
    for line in &lines {
        assert!(line.chars().count() <= 80, "{line:?} in\n{}", out.stdout);
    }
    for name in [
        "codex",
        "claude",
        "gemini",
        "lead-checkout",
        "lead-docs-site",
    ] {
        assert!(out.stdout.contains(name), "{name} in\n{}", out.stdout);
    }
    let freed = run(for_owner(&sandbox, &wa, a.pid(), &["release"]));
    assert_eq!(freed.code, 0, "{freed:?}");
    assert_eq!(finish(queued).code, 0);
}

/// While the stack sweep has a change to the lab still to look at, `status --json` says so,
/// and once its look is over it says not: a test that counts the sweep's docker calls waits for
/// that (docs/flakes.md).
#[test]
fn a_status_says_the_stack_sweep_is_checking_until_its_look_is_over() {
    let (sandbox, world) = lab();
    let (a, b) = (Agent::start(), Agent::start());
    let acquire = |agent: &Agent, worktree: &str, ask: &str| {
        let held = run(for_owner(
            &sandbox,
            &world.worktree(worktree),
            agent.pid(),
            &["acquire", ask],
        ));
        assert_eq!(held.code, 0, "{held:?}");
    };
    let checking = |sandbox: &Sandbox| record(sandbox)["lab"]["stacks_checking"].clone();
    acquire(&a, "demo-a", "--no-device");
    assert!(poll_until(|| checking(&sandbox) == false));
    // docker answers once the hold is gone. An emulator for a worktree with no project asks
    // docker nothing itself, but the sweep its grant wakes asks about demo's slot.
    let hold = sandbox.path("docker.hold");
    std::fs::write(&hold, "").unwrap();
    sandbox.fake(
        "docker",
        &format!(
            "while [ -e '{}' ]; do sleep 0.05; done\nexit 1",
            hold.display()
        ),
    );

    acquire(&b, "plain-b", "--emulator");
    let held = checking(&sandbox);
    std::fs::remove_file(&hold).unwrap();
    let mut last = Value::Null;
    let over = poll_until(|| {
        last = checking(&sandbox);
        last == false
    });

    assert_eq!(held, true);
    assert!(over, "{last}");
}

#[test]
fn a_status_runs_no_external_command_and_asks_herdr_nothing() {
    let (sandbox, world) = lab();
    let herdr = FakeHerdr::start(&sandbox);
    monitor::lead(&sandbox, &herdr, 1, "cart", "working");
    let a = Agent::start();
    let held = run(for_owner(
        &sandbox,
        &world.worktree("demo-a"),
        a.pid(),
        &["acquire", "--no-device"],
    ));
    assert_eq!(held.code, 0, "{held:?}");
    // The daemon's first look at herdr is its own, at its start; so is its stacks' sweep, which
    // the lease just granted wakes: its docker calls are over once it has asked docker of the slot
    // and the daemon says the sweep has nothing left to look at (see `slot_checked`).
    screen_until(&sandbox, "the daemon to know its lead", |lines| {
        lines.contains(&"leads: 1, monitor off")
    });
    let mut last = Value::Null;
    assert!(
        poll_until(|| {
            last = crate::cockpit::feed(&sandbox);
            slot_checked(&sandbox) && sweep_over(&sandbox)
        }),
        "the stack sweep never looked at the slot: {last}"
    );
    let tools = ["adb", "docker", "systemctl", "gh", "codex", "claude", "agy"];
    let calls = |sandbox: &Sandbox| -> Vec<usize> {
        tools.iter().map(|tool| sandbox.calls(tool).len()).collect()
    };
    let (before, herdr_before) = (calls(&sandbox), herdr.methods());

    for _ in 0..3 {
        status(&sandbox);
        record(&sandbox);
    }

    assert_eq!(calls(&sandbox), before);
    assert_eq!(herdr.methods(), herdr_before);
}

#[test]
fn a_status_is_a_screen_of_plain_lines_under_the_output_contract() {
    let sandbox = Sandbox::new();

    let out = status(&sandbox);

    assert!(out.stdout.ends_with('\n'), "{out:?}");
    for line in out.stdout_lines() {
        assert!(line.chars().count() <= 80, "{line:?}");
        assert_eq!(line, line.trim_end(), "{line:?}");
    }
}

#[test]
fn a_reserved_slot_is_the_leads_and_not_free() {
    let (sandbox, world) = lab();
    let (lead, other) = (Agent::start(), Agent::start());
    let held = run(for_owner(
        &sandbox,
        &world.worktree("demo-other"),
        other.pid(),
        &["acquire", "--no-device", "--quiet"],
    ));
    assert_eq!(held.code, 0, "{held:?}");
    let reserved = run(for_owner(
        &sandbox,
        &world.worktree("demo-lead"),
        lead.pid(),
        &["reserve"],
    ));
    assert_eq!(reserved.code, 0, "{reserved:?}");

    let out = status(&sandbox);

    let lines = out.stdout_lines();
    assert!(
        shows_lab(&lines, "1 leased, 1 reserved, 0 free, 0 queued"),
        "{out:?}"
    );
    let row = lines.iter().find(|l| l.starts_with("  reserved ")).unwrap();
    assert!(
        row.contains("demo-lead") && row.contains(&format!("sleep:{}", lead.pid())),
        "{out:?}"
    );
    let shown = record(&sandbox);
    assert_eq!(shown["lab"]["reservations"][0]["id"], 1, "{shown}");
    assert_eq!(shown["lab"]["reservations"][0]["slot"], 1, "{shown}");
    assert_eq!(
        shown["lab"]["slots"][0]["reservation"],
        Value::Null,
        "{shown}"
    );
}

#[test]
fn a_reserved_slot_sets_its_stack_aside_from_the_room_for_a_lead() {
    let (sandbox, world) = lab();
    write_machine_config(&sandbox, r#""stackRamMB": 512"#);
    let lead = Agent::start();
    let reserved = run(for_owner(
        &sandbox,
        &world.worktree("demo-lead"),
        lead.pid(),
        &["reserve"],
    ));
    assert_eq!(reserved.code, 0, "{reserved:?}");

    let room = room_when(&sandbox, |room| room["stacks"] == 1);

    assert_eq!(room["stacks_mb"], 512, "{room}");
}

/// Whether `lines` hold the lab's line with `counts`, which ends on the memory left for a lead.
fn shows_lab(lines: &[&str], counts: &str) -> bool {
    lines.iter().any(|line| {
        line.strip_prefix("lab: ")
            .and_then(|rest| rest.strip_prefix(counts))
            .is_some_and(|rest| rest.starts_with(", ") && rest.ends_with(" GB free for a lead"))
    })
}
