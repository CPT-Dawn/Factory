//! `factory lead compact`: the steward's compaction of one lead, on the chief of staff's word,
//! against a fake herdr (Factory#179).

use std::time::Duration;

use serde_json::Value;

use crate::monitor::{append, await_status, configure, lead, start, subagent_log, usage};
use crate::router::connections_taken;
use crate::support::herdr::FakeHerdr;
use crate::support::world::poll_until;
use crate::support::{Sandbox, finish, spawn};

/// The `wait.until` of each `agent.prompt` herdr got, oldest first.
fn waits(herdr: &FakeHerdr) -> Vec<Value> {
    herdr
        .requests("agent.prompt")
        .into_iter()
        .map(|params| params["wait"]["until"].clone())
        .collect()
}

#[test]
fn a_paused_lead_herdr_calls_done_is_compacted_and_told_to_continue() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    lead(&sandbox, &herdr, 1, "cart", "done");

    let out = sandbox.factory(&["lead", "compact", "cart"]);

    assert_eq!(
        (out.code, out.stdout.as_str(), out.stderr.as_str()),
        (0, "lead-cart compacted and told to continue\n", ""),
        "{out:?}"
    );
    let prompts = herdr.prompts();
    let texts: Vec<&str> = prompts.iter().map(|(_, text)| text.as_str()).collect();
    assert_eq!(texts.len(), 2, "{prompts:?}");
    assert!(texts[0].starts_with("/compact Keep: "), "{prompts:?}");
    assert_eq!(texts[1], "Compacted. Continue where you left off.");
    assert!(prompts.iter().all(|(target, _)| target == "lead-cart"));
    // The compaction ends when herdr says idle or done: a paused lead is "done" to herdr.
    let waits = waits(&herdr);
    assert_eq!(waits[0], serde_json::json!(["idle", "done"]), "{waits:?}");
}

#[test]
fn a_working_lead_is_asked_to_pause_at_its_next_natural_break_first() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    lead(&sandbox, &herdr, 1, "cart", "working");

    let out = sandbox.factory(&["lead", "compact", "lead-cart", "--json"]);

    assert_eq!(out.code, 0, "{out:?}");
    let shown: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(shown["lead"], "lead-cart", "{shown}");
    assert_eq!(shown["paused"], true, "{shown}");
    let prompts = herdr.prompts();
    let texts: Vec<&str> = prompts.iter().map(|(_, text)| text.as_str()).collect();
    assert_eq!(texts.len(), 3, "{prompts:?}");
    assert!(
        texts[0].starts_with("factory lead compact: at your next natural break"),
        "{prompts:?}"
    );
    assert!(texts[1].starts_with("/compact Keep: "), "{prompts:?}");
    assert_eq!(texts[2], "Compacted. Continue where you left off.");
    let waits = waits(&herdr);
    assert_eq!(waits[0], serde_json::json!(["idle", "done"]), "{waits:?}");
    assert_eq!(waits[1], serde_json::json!(["idle", "done"]), "{waits:?}");
}

#[test]
fn a_lead_with_a_registered_wait_is_left_alone() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    lead(&sandbox, &herdr, 1, "cart", "idle");
    lead(&sandbox, &herdr, 2, "ship", "working");
    let mut cmd = sandbox.factory_command(&["wait", "lead", "ship"]);
    cmd.env("HERDR_PANE_ID", "w1:p1");
    let waiter = spawn(cmd);
    assert!(
        poll_until(|| sandbox.factory(&["lead", "status", "cart"]).stdout
            == "lead-cart waiting: lead-ship\n"),
        "the wait never registered"
    );

    let out = sandbox.factory(&["lead", "compact", "cart"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(out.stdout, "");
    assert_eq!(
        out.stderr,
        "factory: lead-cart waits on lead-ship; compact it once its wait ends\n"
    );
    assert!(herdr.prompts().is_empty(), "{:?}", herdr.prompts());
    herdr.status("w2:p1", "done");
    finish(waiter);
}

#[test]
fn a_lead_herdr_lacks_is_refused() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);

    let out = sandbox.factory(&["lead", "compact", "pay"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(
        out.stderr,
        "factory: herdr has no lead named lead-pay; see factory lead list\n"
    );
    assert!(herdr.prompts().is_empty());
}

#[test]
fn the_monitor_forgets_its_ask_once_the_lead_is_compacted_by_hand() {
    let sandbox = Sandbox::new();
    configure(&sandbox, "[monitor]\nask = 300000\ngrace = \"1h\"\n");
    let herdr = FakeHerdr::start(&sandbox);
    let log = lead(&sandbox, &herdr, 1, "cart", "idle");
    append(&log, &[usage(312_000, false)]);
    start(&sandbox);
    herdr.await_prompts(1);
    await_status(&sandbox, "the lead asked", |s| {
        s["leads"][0]["asked"] == true
    });

    let out = sandbox.factory(&["lead", "compact", "cart"]);

    assert_eq!(out.code, 0, "{out:?}");
    let shown = await_status(&sandbox, "the ask forgotten", |s| {
        s["leads"][0]["asked"] == false
    });
    assert_eq!(shown["leads"][0]["tokens"], Value::Null, "{shown}");
    let prompts = herdr.prompts();
    assert_eq!(prompts.len(), 3, "{prompts:?}");
    assert!(prompts[1].1.starts_with("/compact Keep: "), "{prompts:?}");
}

#[test]
fn a_lead_the_monitor_is_compacting_is_refused() {
    let sandbox = Sandbox::new();
    configure(&sandbox, "[monitor]\nask = 300000\ngrace = \"1s\"\n");
    let herdr = FakeHerdr::start(&sandbox);
    let log = lead(&sandbox, &herdr, 1, "cart", "idle");
    herdr.works_when_prompted("w1:p1");
    herdr.holds_prompt_waits("w1:p1");
    append(&log, &[usage(312_000, false)]);
    start(&sandbox);
    herdr.await_prompts(1);
    herdr.status("w1:p1", "idle");
    let compacting = herdr.await_prompts(2);
    assert!(
        compacting[1].1.starts_with("/compact Keep: "),
        "{compacting:?}"
    );

    let out = sandbox.factory(&["lead", "compact", "cart"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(
        out.stderr,
        "factory: the monitor is compacting lead-cart already; see factory monitor status\n"
    );
    assert_eq!(herdr.prompts().len(), 2, "{:?}", herdr.prompts());
    herdr.status("w1:p1", "done");
}

#[test]
fn a_lead_pausing_by_hand_hears_no_subagent_notice_until_it_continues() {
    let sandbox = Sandbox::new();
    configure(&sandbox, "[monitor]\nsubagent = 200000\n");
    let herdr = FakeHerdr::start(&sandbox);
    let log = lead(&sandbox, &herdr, 1, "cart", "working");
    herdr.works_when_prompted("w1:p1");
    herdr.holds_prompt_waits("w1:p1");
    append(&log, &[usage(90_000, false)]);
    start(&sandbox);
    await_status(&sandbox, "the lead at 90k", |s| {
        s["leads"][0]["tokens"] == 90_000
    });
    let compact = spawn(sandbox.factory_command(&["lead", "compact", "cart"]));
    herdr.await_prompts(1);

    append(&subagent_log(&log, "a1"), &[usage(240_000, true)]);
    await_status(&sandbox, "the subagent at 240k", |s| {
        s["leads"][0]["subagents"][0]["tokens"] == 240_000
    });
    // The monitor publishes its table after its turn: at 240k it has had its turn at the
    // subagent, while the pause still holds.
    herdr.status("w1:p1", "done");
    herdr.await_prompts(2);
    herdr.status("w1:p1", "idle");
    let out = finish(compact);

    assert_eq!(out.code, 0, "{out:?}");
    let prompts = herdr.await_prompts(4);
    let texts: Vec<&str> = prompts.iter().map(|(_, text)| text.as_str()).collect();
    assert!(texts[0].starts_with("factory lead compact: "), "{texts:?}");
    assert!(texts[1].starts_with("/compact Keep: "), "{texts:?}");
    assert_eq!(texts[2], "Compacted. Continue where you left off.");
    assert!(
        texts[3].starts_with("factory monitor: your subagent agent-a1"),
        "{texts:?}"
    );
}

#[test]
fn a_subagent_notice_in_flight_is_answered_before_a_pause_by_hand_begins() {
    let sandbox = Sandbox::new();
    configure(&sandbox, "[monitor]\nsubagent = 200000\n");
    let herdr = FakeHerdr::start(&sandbox);
    let log = lead(&sandbox, &herdr, 1, "cart", "working");
    herdr.works_when_prompted("w1:p1");
    herdr.holds_prompt_waits("w1:p1");
    herdr.holds_prompts_starting("factory monitor: your subagent");
    append(&log, &[usage(90_000, false)]);
    start(&sandbox);
    await_status(&sandbox, "the lead at 90k", |s| {
        s["leads"][0]["tokens"] == 90_000
    });
    append(&subagent_log(&log, "a1"), &[usage(240_000, true)]);
    herdr.await_prompts(1);

    // The notice is still on its way when the daemon takes the pause by hand: the pause waits
    // for it, however long it takes, rather than reach the lead beside it.
    let daemon: u32 = std::fs::read_to_string(sandbox.path("run/factory/daemon.pid"))
        .expect("a daemon runs")
        .trim()
        .parse()
        .expect("a pid");
    let socket = sandbox.path("run/factory/factory.sock");
    let before = connections_taken(daemon, &socket);
    let compact = spawn(sandbox.factory_command(&["lead", "compact", "cart"]));
    assert!(
        poll_until(|| connections_taken(daemon, &socket) > before),
        "the daemon never took the compaction"
    );
    let pause_beside_the_notice = herdr.got_prompts_within(2, Duration::from_secs(2));
    herdr.release_prompts();
    herdr.await_prompts(2);
    herdr.status("w1:p1", "done");
    herdr.await_prompts(3);
    herdr.status("w1:p1", "idle");
    let out = finish(compact);

    assert_eq!(out.code, 0, "{out:?}");
    assert!(!pause_beside_the_notice, "{:?}", herdr.prompts());
    assert_eq!(herdr.overlapping_prompts(), Vec::new());
    let prompts = herdr.await_prompts(4);
    let texts: Vec<&str> = prompts.iter().map(|(_, text)| text.as_str()).collect();
    assert!(
        texts[0].starts_with("factory monitor: your subagent agent-a1"),
        "{texts:?}"
    );
    assert!(texts[1].starts_with("factory lead compact: "), "{texts:?}");
    assert!(texts[2].starts_with("/compact Keep: "), "{texts:?}");
    assert_eq!(texts[3], "Compacted. Continue where you left off.");
}
