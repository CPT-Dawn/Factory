//! `factory monitor start|stop|status`, the context steward, against a fake herdr and session
//! logs under the sandbox's `~/.claude/projects`.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::support::herdr::FakeHerdr;
use crate::support::world::poll_until;
use crate::support::{self, Sandbox, finish, seed, spawn};

#[test]
fn starting_twice_is_a_no_op_and_stopping_stops_it() {
    let sandbox = Sandbox::new();
    let _herdr = FakeHerdr::start(&sandbox);
    let said = |args: &[&str]| {
        let out = sandbox.factory(args);
        assert_eq!(
            (out.code, out.stderr.as_str()),
            (0, ""),
            "{args:?}: {out:?}"
        );
        out.stdout
    };

    assert_eq!(said(&["monitor", "status"]), "monitor off\n");
    assert_eq!(said(&["monitor", "start"]), "monitor started\n");
    assert_eq!(said(&["monitor", "start"]), "monitor already running\n");
    assert_eq!(
        said(&["monitor", "status"]),
        "monitor on: 0 leads, 0 subagents\n"
    );
    assert_eq!(said(&["monitor", "stop"]), "monitor stopped\n");
    assert_eq!(said(&["monitor", "stop"]), "monitor was not running\n");
    assert_eq!(said(&["monitor", "status"]), "monitor off\n");
}

#[test]
fn without_herdr_the_monitor_does_not_start() {
    let sandbox = Sandbox::new();

    let out = sandbox.factory(&["monitor", "start"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(out.stdout, "");
    let socket = sandbox.path("config/herdr/herdr.sock");
    let prefix = format!("factory: herdr unreachable at {}: ", socket.display());
    assert!(out.stderr.starts_with(&prefix), "{out:?}");
    assert_eq!(
        sandbox.factory(&["monitor", "status"]).stdout,
        "monitor off\n"
    );
}

/// Where Claude Code keeps the log of session `id` run in `cwd`: every character of the cwd that
/// isn't a letter or digit becomes `-`.
pub(crate) fn session_log(sandbox: &Sandbox, cwd: &str, id: &str) -> PathBuf {
    let project: String = cwd
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    sandbox
        .path("home/.claude/projects")
        .join(project)
        .join(format!("{id}.jsonl"))
}

/// The log of subagent `agent-<id>` of the session whose log is `lead_log`.
pub(crate) fn subagent_log(lead_log: &Path, id: &str) -> PathBuf {
    lead_log
        .with_extension("")
        .join("subagents")
        .join(format!("agent-{id}.jsonl"))
}

/// An assistant line whose usage puts the context at `tokens`, as Claude Code logs it.
pub(crate) fn usage(tokens: u64, sidechain: bool) -> String {
    json!({
        "type": "assistant",
        "isSidechain": sidechain,
        "message": {"role": "assistant", "usage": {
            "input_tokens": 3,
            "cache_creation_input_tokens": 1000,
            "cache_read_input_tokens": tokens - 1003,
            "output_tokens": 50,
        }},
    })
    .to_string()
}

/// Appends `lines` to the log at `path`, making its directories.
pub(crate) fn append(path: &Path, lines: &[String]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    for line in lines {
        writeln!(file, "{line}").unwrap();
    }
}

pub(crate) fn configure(sandbox: &Sandbox, toml: &str) {
    let dir = sandbox.path("config/factory");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("config.toml"), toml).unwrap();
}

fn status(sandbox: &Sandbox) -> Value {
    let out = sandbox.factory(&["monitor", "status", "--json"]);
    assert_eq!(out.code, 0, "{out:?}");
    serde_json::from_str(&out.stdout).unwrap()
}

/// Asks `monitor status --json` until `done` accepts it, failing the test after [`DEADLINE`].
pub(crate) fn await_status(sandbox: &Sandbox, what: &str, done: impl Fn(&Value) -> bool) -> Value {
    let mut last = Value::Null;
    let seen = poll_until(|| {
        last = status(sandbox);
        done(&last)
    });
    assert!(seen, "never saw {what}; last {last}");
    last
}

pub(crate) fn start(sandbox: &Sandbox) {
    let out = sandbox.factory(&["monitor", "start"]);
    assert_eq!(out.code, 0, "{out:?}");
}

/// A herdr with the lead `lead-<slug>` in pane `w<n>:p1` of the repo `app`, its session `s<n>`
/// run in `/work/app.<slug>`; returns the session's log.
pub(crate) fn lead(
    sandbox: &Sandbox,
    herdr: &FakeHerdr,
    n: u32,
    slug: &str,
    status: &str,
) -> PathBuf {
    let pane = format!("w{n}:p1");
    let cwd = format!("/work/app.{slug}");
    let session = format!("s{n}");
    herdr.workspace(&format!("w{n}"), "app");
    herdr.agent(Some(&format!("lead-{slug}")), &pane, status);
    herdr.session(&pane, &cwd, &session);
    session_log(sandbox, &cwd, &session)
}

#[test]
fn context_comes_from_new_lines_of_leads_and_subagents_logs() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let log = lead(&sandbox, &herdr, 1, "cart", "working");
    append(
        &log,
        &[usage(120_000, false), r#"{"type":"user"}"#.to_owned()],
    );
    start(&sandbox);

    await_status(&sandbox, "the lead's context at 120k", |s| {
        s["leads"][0]["tokens"] == 120_000
    });
    append(&log, &[usage(150_000, false), usage(9_000, true)]);
    let shown = await_status(&sandbox, "the lead's context at 150k", |s| {
        s["leads"][0]["tokens"] == 150_000
    });
    assert_eq!(shown["leads"][0]["lead"], "lead-cart", "{shown}");
    assert_eq!(shown["leads"][0]["log"], log.to_str().unwrap(), "{shown}");

    let sub = subagent_log(&log, "a1");
    append(&sub, &[usage(40_000, true)]);
    fs::write(
        sub.with_extension("meta.json"),
        r#"{"agentType":"implementer","description":"Implement t3"}"#,
    )
    .unwrap();
    await_status(&sandbox, "the subagent at 40k", |s| {
        s["leads"][0]["subagents"][0]["tokens"] == 40_000
    });
    append(&sub, &[usage(170_000, true)]);
    let shown = await_status(&sandbox, "the subagent at 170k", |s| {
        s["leads"][0]["subagents"][0]["tokens"] == 170_000
    });
    assert_eq!(
        shown["leads"][0]["subagents"][0]["agent"], "agent-a1",
        "{shown}"
    );
    assert_eq!(
        shown["leads"][0]["subagents"][0]["description"], "Implement t3",
        "{shown}"
    );
    assert_eq!(
        sandbox.factory(&["monitor", "status"]).stdout,
        "monitor on: 1 lead, 1 subagent; most context: lead-cart/agent-a1 170k\n"
    );
    assert!(herdr.prompts().is_empty(), "{:?}", herdr.prompts());
}

#[test]
fn the_latest_context_is_found_behind_long_lines_and_a_line_being_written() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let log = lead(&sandbox, &herdr, 1, "cart", "working");
    let blob = json!({"type": "api-request-blob", "body": "x".repeat(3 << 20)}).to_string();
    append(&log, &[usage(80_000, false), usage(110_000, false), blob]);
    let line = usage(140_000, false);
    let (begun, rest) = line.split_at(40);
    let mut file = OpenOptions::new().append(true).open(&log).unwrap();
    write!(file, "{begun}").unwrap();
    start(&sandbox);

    await_status(&sandbox, "the context behind the blob", |s| {
        s["leads"][0]["tokens"] == 110_000
    });
    writeln!(file, "{rest}").unwrap();
    await_status(&sandbox, "the line once written", |s| {
        s["leads"][0]["tokens"] == 140_000
    });
}

#[test]
fn an_idle_lead_over_the_threshold_is_asked_once_then_compacted() {
    let sandbox = Sandbox::new();
    configure(&sandbox, "[monitor]\nask = 300000\ngrace = \"1s\"\n");
    let herdr = FakeHerdr::start(&sandbox);
    let log = lead(&sandbox, &herdr, 1, "cart", "idle");
    append(&log, &[usage(312_000, false)]);
    start(&sandbox);

    let prompts = herdr.await_prompts(3);

    let targets: Vec<&str> = prompts.iter().map(|(target, _)| target.as_str()).collect();
    assert_eq!(targets, ["lead-cart"; 3], "{prompts:?}");
    assert!(
        prompts[0]
            .1
            .starts_with("factory monitor: your context is at 312k. At your next natural break"),
        "{prompts:?}"
    );
    assert!(prompts[1].1.starts_with("/compact Keep: "), "{prompts:?}");
    assert_eq!(prompts[2].1, "Compacted. Continue where you left off.");
    let shown = await_status(&sandbox, "the compacted lead", |s| {
        s["leads"][0]["compacting"] == false
    });
    assert_eq!(shown["leads"][0]["asked"], false, "{shown}");
    assert_eq!(shown["leads"][0]["tokens"], Value::Null, "{shown}");
    append(&log, &[usage(40_000, false)]);
    await_status(&sandbox, "the context after compaction", |s| {
        s["leads"][0]["tokens"] == 40_000
    });
    assert_eq!(herdr.prompts().len(), 3, "{:?}", herdr.prompts());
}

#[test]
fn a_working_lead_over_the_threshold_is_not_asked_until_it_idles() {
    let sandbox = Sandbox::new();
    configure(&sandbox, "[monitor]\ngrace = \"1s\"\n");
    let herdr = FakeHerdr::start(&sandbox);
    let log = lead(&sandbox, &herdr, 1, "cart", "working");
    append(&log, &[usage(305_000, false)]);
    start(&sandbox);
    await_status(&sandbox, "the lead at 305k", |s| {
        s["leads"][0]["tokens"] == 305_000
    });
    assert!(herdr.prompts().is_empty(), "{:?}", herdr.prompts());

    herdr.status("w1:p1", "idle");

    let prompts = herdr.await_prompts(1);
    assert!(prompts[0].1.contains("305k"), "{prompts:?}");
}

#[test]
fn a_lead_with_a_registered_wait_is_never_asked_or_compacted() {
    let sandbox = Sandbox::new();
    configure(&sandbox, "[monitor]\ngrace = \"1s\"\n");
    let herdr = FakeHerdr::start(&sandbox);
    let waiting = lead(&sandbox, &herdr, 1, "cart", "idle");
    let free = lead(&sandbox, &herdr, 2, "pay", "idle");
    lead(&sandbox, &herdr, 3, "ship", "working");
    append(&waiting, &[usage(330_000, false)]);
    append(&free, &[usage(320_000, false)]);
    let mut cmd = sandbox.factory_command(&["wait", "lead", "ship"]);
    cmd.env("HERDR_PANE_ID", "w1:p1");
    let waiter = spawn(cmd);
    assert!(
        poll_until(|| sandbox.factory(&["lead", "status", "cart"]).stdout
            == "lead-cart waiting: lead-ship\n"),
        "the wait never registered"
    );
    start(&sandbox);

    let prompts = herdr.await_prompts(3);

    assert!(
        prompts.iter().all(|(target, _)| target == "lead-pay"),
        "{prompts:?}"
    );
    await_status(&sandbox, "the free lead compacted", |s| {
        s["leads"][1]["lead"] == "lead-pay"
            && s["leads"][1]["compacting"] == false
            && s["leads"][1]["asked"] == false
    });
    assert_eq!(herdr.prompts().len(), 3, "{:?}", herdr.prompts());

    herdr.status("w3:p1", "done");
    finish(waiter);
    let prompts = herdr.await_prompts(4);
    assert_eq!(prompts[3].0, "lead-cart", "{prompts:?}");
    assert!(prompts[3].1.contains("330k"), "{prompts:?}");
}

#[test]
fn a_subagent_passing_its_threshold_is_told_to_its_lead_once() {
    let sandbox = Sandbox::new();
    configure(&sandbox, "[monitor]\nsubagent = 200000\n");
    let herdr = FakeHerdr::start(&sandbox);
    let log = lead(&sandbox, &herdr, 1, "cart", "working");
    append(&log, &[usage(90_000, false)]);
    let finished = subagent_log(&log, "a0");
    append(&finished, &[usage(260_000, true)]);
    fs::write(
        finished.with_extension("meta.json"),
        r#"{"agentType":"implementer","description":"Implement t2","finished":true}"#,
    )
    .unwrap();
    start(&sandbox);
    await_status(&sandbox, "the lead", |s| s["leads"][0]["tokens"] == 90_000);

    let first = subagent_log(&log, "a1");
    fs::create_dir_all(first.parent().unwrap()).unwrap();
    fs::write(
        first.with_extension("meta.json"),
        r#"{"agentType":"implementer","description":"Implement t3"}"#,
    )
    .unwrap();
    append(&first, &[usage(150_000, true)]);
    append(&first, &[usage(210_000, true)]);
    append(&first, &[usage(230_000, true)]);
    let second = subagent_log(&log, "a3");
    append(&second, &[usage(220_000, true)]);

    let prompts = herdr.await_prompts(2);

    assert_eq!(prompts[0].0, "lead-cart", "{prompts:?}");
    assert!(
        prompts[0]
            .1
            .starts_with("factory monitor: your subagent agent-a1 (Implement t3) is at 2"),
        "{prompts:?}"
    );
    assert!(
        prompts[0].1.contains("k context, past 200k; "),
        "{prompts:?}"
    );
    assert_eq!(prompts[1].0, "lead-cart", "{prompts:?}");
    assert!(prompts[1].1.contains("agent-a3"), "{prompts:?}");
    // A finished subagent has nothing left to hand on, and leaves the table.
    let shown = await_status(&sandbox, "both live subagents told", |s| {
        s["leads"][0]["subagents"]
            .as_array()
            .is_some_and(|subs| subs.len() == 2)
            && s["leads"][0]["subagents"][1]["told"] == true
    });
    assert_eq!(
        shown["leads"][0]["subagents"][0]["agent"], "agent-a1",
        "{shown}"
    );
    assert_eq!(shown["leads"][0]["subagents"][0]["told"], true, "{shown}");
    assert_eq!(herdr.prompts().len(), 2, "{:?}", herdr.prompts());
}

#[test]
fn the_monitor_and_what_it_told_outlive_a_daemon_restart() {
    let sandbox = Sandbox::new();
    configure(&sandbox, "[monitor]\nsubagent = 200000\n");
    let herdr = FakeHerdr::start(&sandbox);
    let log = lead(&sandbox, &herdr, 1, "cart", "working");
    append(&log, &[usage(90_000, false)]);
    append(&subagent_log(&log, "a1"), &[usage(240_000, true)]);
    start(&sandbox);
    herdr.await_prompts(1);
    await_status(&sandbox, "the subagent told", |s| {
        s["leads"][0]["subagents"][0]["told"] == true
    });

    kill_daemon(&sandbox);
    let shown = await_status(&sandbox, "the monitor back with the subagent", |s| {
        s["running"] == true && s["leads"][0]["subagents"][0]["tokens"] == 240_000
    });

    assert_eq!(shown["leads"][0]["subagents"][0]["told"], true, "{shown}");
    assert_eq!(herdr.prompts().len(), 1, "{:?}", herdr.prompts());
}

#[test]
fn an_asked_lead_is_not_asked_again_after_a_daemon_restart() {
    let sandbox = Sandbox::new();
    configure(&sandbox, "[monitor]\ngrace = \"1h\"\n");
    let herdr = FakeHerdr::start(&sandbox);
    let log = lead(&sandbox, &herdr, 1, "cart", "idle");
    append(&log, &[usage(312_000, false)]);
    start(&sandbox);
    herdr.await_prompts(1);
    await_status(&sandbox, "the lead asked", |s| {
        s["leads"][0]["asked"] == true
    });

    kill_daemon(&sandbox);
    let shown = await_status(&sandbox, "the monitor back with the lead", |s| {
        s["running"] == true && s["leads"][0]["tokens"] == 312_000
    });

    assert_eq!(shown["leads"][0]["asked"], true, "{shown}");
    assert_eq!(herdr.prompts().len(), 1, "{:?}", herdr.prompts());
}

#[test]
fn a_wait_registered_after_the_ask_holds_the_compaction_off() {
    let sandbox = Sandbox::new();
    configure(&sandbox, "[monitor]\ngrace = \"3s\"\n");
    let herdr = FakeHerdr::start(&sandbox);
    let held = lead(&sandbox, &herdr, 1, "cart", "idle");
    let free = lead(&sandbox, &herdr, 2, "pay", "idle");
    lead(&sandbox, &herdr, 3, "ship", "working");
    append(&held, &[usage(330_000, false)]);
    append(&free, &[usage(320_000, false)]);
    start(&sandbox);
    let asked = herdr.await_prompts(2);
    assert_eq!(asked[0].0, "lead-cart", "{asked:?}");
    let mut cmd = sandbox.factory_command(&["wait", "lead", "ship"]);
    cmd.env("HERDR_PANE_ID", "w1:p1");
    let waiter = spawn(cmd);
    assert!(
        poll_until(|| sandbox.factory(&["lead", "status", "cart"]).stdout
            == "lead-cart waiting: lead-ship\n"),
        "the wait never registered"
    );

    // The free lead, asked after the held one, is compacted once both graces are over.
    let prompts = herdr.await_prompts(4);
    assert!(
        prompts[2..].iter().all(|(target, _)| target == "lead-pay"),
        "{prompts:?}"
    );

    herdr.status("w3:p1", "done");
    finish(waiter);
    let prompts = herdr.await_prompts(6);
    assert_eq!(prompts[4].0, "lead-cart", "{prompts:?}");
    assert!(prompts[4].1.starts_with("/compact Keep: "), "{prompts:?}");
}

#[test]
fn a_lead_that_works_after_the_ask_gets_its_whole_grace_once_idle_again() {
    let sandbox = Sandbox::new();
    configure(&sandbox, "[monitor]\ngrace = \"2s\"\n");
    let herdr = FakeHerdr::start(&sandbox);
    let log = lead(&sandbox, &herdr, 1, "cart", "idle");
    append(&log, &[usage(312_000, false)]);
    start(&sandbox);
    herdr.await_watch("w1:p1");
    herdr.await_prompts(1);

    herdr.status("w1:p1", "working");
    let idle = Instant::now();
    herdr.status("w1:p1", "idle");

    let prompts = herdr.await_prompts(2);
    let waited = idle.elapsed();
    assert!(prompts[1].1.starts_with("/compact Keep: "), "{prompts:?}");
    assert!(
        waited >= Duration::from_secs(2),
        "compacted {waited:?} after it went idle again"
    );
}

/// Writes the final report of the lead `lead-<slug>` of [`lead`], where lead.sh puts it.
fn report(sandbox: &Sandbox, slug: &str) {
    let path = sandbox.path(format!("state/factory/leads/app/{slug}.md"));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "# Report\n").unwrap();
}

#[test]
fn a_finished_lead_sent_back_to_work_is_watched_asked_and_compacted() {
    let sandbox = Sandbox::new();
    configure(&sandbox, "[monitor]\nask = 300000\ngrace = \"1s\"\n");
    let herdr = FakeHerdr::start(&sandbox);
    let log = lead(&sandbox, &herdr, 1, "cart", "idle");
    append(&log, &[usage(250_000, false)]);
    report(&sandbox, "cart");
    let other = lead(&sandbox, &herdr, 2, "shoe", "working");
    append(&other, &[usage(90_000, false)]);
    start(&sandbox);
    herdr.await_watch("w1:p1");
    let shown = await_status(&sandbox, "the working lead", |s| {
        s["leads"][0]["tokens"] == 90_000
    });
    assert_eq!(shown["leads"].as_array().unwrap().len(), 1, "{shown}");
    assert_eq!(shown["leads"][0]["lead"], "lead-shoe", "{shown}");

    herdr.works_when_prompted("w1:p1");
    herdr.prompt("lead-cart", "Merge main and open a PR.");
    await_status(&sandbox, "the finished lead back at work", |s| {
        s["leads"][0]["lead"] == "lead-cart" && s["leads"][0]["tokens"] == 250_000
    });
    append(&log, &[usage(312_000, false)]);
    await_status(&sandbox, "the lead over the threshold", |s| {
        s["leads"][0]["tokens"] == 312_000
    });
    assert_eq!(herdr.prompts().len(), 1, "{:?}", herdr.prompts());

    herdr.status("w1:p1", "idle");
    let asked = herdr.await_prompts(2);
    assert_eq!(asked[1].0, "lead-cart", "{asked:?}");
    assert!(asked[1].1.contains("312k"), "{asked:?}");
    // It answers the ask, then is idle again.
    herdr.status("w1:p1", "idle");
    let prompts = herdr.await_prompts(4);
    let targets: Vec<&str> = prompts.iter().map(|(target, _)| target.as_str()).collect();
    assert_eq!(targets, ["lead-cart"; 4], "{prompts:?}");
    assert!(prompts[2].1.starts_with("/compact Keep: "), "{prompts:?}");
}

#[test]
fn a_finished_lead_back_at_work_between_two_looks_is_still_asked_once_idle() {
    let sandbox = Sandbox::new();
    configure(&sandbox, "[monitor]\nask = 300000\ngrace = \"1s\"\n");
    let herdr = FakeHerdr::start(&sandbox);
    let log = lead(&sandbox, &herdr, 1, "cart", "idle");
    append(&log, &[usage(250_000, false)]);
    report(&sandbox, "cart");
    start(&sandbox);
    herdr.await_watch("w1:p1");

    herdr.works_when_prompted("w1:p1");
    herdr.prompt("lead-cart", "Merge main and open a PR.");
    append(&log, &[usage(312_000, false)]);
    herdr.status("w1:p1", "idle");

    let asked = herdr.await_prompts(2);
    assert_eq!(asked[1].0, "lead-cart", "{asked:?}");
    assert!(asked[1].1.contains("312k"), "{asked:?}");
}

#[test]
fn a_finished_lead_compacted_after_its_return_is_not_asked_again_once_idle() {
    let sandbox = Sandbox::new();
    configure(&sandbox, "[monitor]\nask = 300000\ngrace = \"1s\"\n");
    let herdr = FakeHerdr::start(&sandbox);
    let log = lead(&sandbox, &herdr, 1, "cart", "idle");
    append(&log, &[usage(250_000, false)]);
    report(&sandbox, "cart");
    let other = lead(&sandbox, &herdr, 2, "shoe", "working");
    append(&other, &[usage(305_000, false)]);
    start(&sandbox);
    herdr.await_watch("w1:p1");
    herdr.works_when_prompted("w1:p1");
    herdr.prompt("lead-cart", "Merge main and open a PR.");
    append(&log, &[usage(312_000, false)]);
    herdr.status("w1:p1", "idle");
    herdr.await_prompts(2);
    herdr.status("w1:p1", "idle");
    let prompts = herdr.await_prompts(4);
    assert_eq!(prompts[3].1, "Compacted. Continue where you left off.");
    await_status(&sandbox, "the compacted lead at work", |s| {
        s["leads"][0]["lead"] == "lead-cart"
            && s["leads"][0]["compacting"] == false
            && s["leads"][0]["tokens"].is_null()
    });

    // Idle again before its log says anything new, then the steward looks again.
    herdr.status("w1:p1", "idle");
    await_status(&sandbox, "the finished lead let go", |s| {
        s["leads"].as_array().is_some_and(|leads| leads.len() == 1)
    });
    // Herdr's events come in order: once the other lead is asked, the steward looked again.
    herdr.status("w2:p1", "idle");

    let prompts = herdr.await_prompts(5);
    assert_eq!(prompts[4].0, "lead-shoe", "{prompts:?}");
    let shown = status(&sandbox);
    assert_eq!(shown["leads"].as_array().unwrap().len(), 1, "{shown}");
    assert_eq!(shown["leads"][0]["lead"], "lead-shoe", "{shown}");
}

#[test]
fn a_lead_that_writes_its_report_while_working_is_not_asked_once_idle() {
    let sandbox = Sandbox::new();
    configure(&sandbox, "[monitor]\nask = 300000\ngrace = \"1s\"\n");
    let herdr = FakeHerdr::start(&sandbox);
    let log = lead(&sandbox, &herdr, 1, "cart", "working");
    append(&log, &[usage(312_000, false)]);
    let other = lead(&sandbox, &herdr, 2, "shoe", "working");
    append(&other, &[usage(305_000, false)]);
    start(&sandbox);
    herdr.await_watch("w1:p1");
    await_status(&sandbox, "both leads", |s| {
        s["leads"].as_array().is_some_and(|leads| leads.len() == 2)
    });

    report(&sandbox, "cart");
    herdr.status("w2:p1", "blocked");
    await_status(&sandbox, "the finished lead dropped", |s| {
        s["leads"].as_array().is_some_and(|leads| leads.len() == 1)
    });
    herdr.status("w1:p1", "idle");
    // Herdr's events come in order: once the other lead is asked, the finished one was idle.
    herdr.status("w2:p1", "idle");

    let prompts = herdr.await_prompts(1);
    assert_eq!(prompts[0].0, "lead-shoe", "{prompts:?}");
    let shown = status(&sandbox);
    assert_eq!(shown["leads"].as_array().unwrap().len(), 1, "{shown}");
    assert!(
        herdr
            .prompts()
            .iter()
            .all(|(target, _)| target == "lead-shoe"),
        "{:?}",
        herdr.prompts()
    );
}

/// A herdr with the chief of staff, an unnamed agent, in pane `w9:p1`, its session `c1` run in
/// `/work/chief`; returns the session's log.
fn chief(sandbox: &Sandbox, herdr: &FakeHerdr, status: &str) -> PathBuf {
    herdr.agent(None, "w9:p1", status);
    herdr.session("w9:p1", "/work/chief", "c1");
    session_log(sandbox, "/work/chief", "c1")
}

/// Starts the monitor from the chief of staff's pane.
fn start_from_chief(sandbox: &Sandbox) {
    let mut cmd = sandbox.factory_command(&["monitor", "start"]);
    cmd.env("HERDR_PANE_ID", "w9:p1")
        .env("CLAUDE_CODE_SESSION_ID", "c1");
    let out = finish(spawn(cmd));
    assert_eq!(
        (out.code, out.stdout.as_str()),
        (0, "monitor started\n"),
        "{out:?}"
    );
}

#[test]
fn the_chief_of_staff_who_starts_the_monitor_is_watched_beside_the_leads() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let own = chief(&sandbox, &herdr, "working");
    let log = lead(&sandbox, &herdr, 1, "cart", "working");
    append(&own, &[usage(250_000, false)]);
    append(&log, &[usage(120_000, false)]);
    start_from_chief(&sandbox);

    let shown = await_status(&sandbox, "the chief and the lead", |s| {
        s["leads"].as_array().is_some_and(|leads| leads.len() == 2)
            && s["leads"][0]["tokens"] == 250_000
            && s["leads"][1]["tokens"] == 120_000
    });
    assert_eq!(shown["leads"][0]["lead"], "chief", "{shown}");
    assert_eq!(shown["leads"][0]["chief"], true, "{shown}");
    assert_eq!(shown["leads"][0]["log"], own.to_str().unwrap(), "{shown}");
    assert_eq!(shown["leads"][1]["lead"], "lead-cart", "{shown}");
    assert_eq!(shown["leads"][1]["chief"], false, "{shown}");
    assert_eq!(
        sandbox.factory(&["monitor", "status"]).stdout,
        "monitor on: chief of staff, 1 lead, 0 subagents; most context: chief 250k\n"
    );

    // A restarted daemon still watches it; stopping the monitor forgets it.
    kill_daemon(&sandbox);
    await_status(&sandbox, "the chief after a restart", |s| {
        s["leads"][0]["lead"] == "chief" && s["leads"][0]["tokens"] == 250_000
    });
    sandbox.factory(&["monitor", "stop"]);
    start(&sandbox);
    await_status(&sandbox, "the lead alone", |s| {
        s["leads"].as_array().is_some_and(|leads| leads.len() == 1)
            && s["leads"][0]["lead"] == "lead-cart"
    });
    assert!(herdr.prompts().is_empty(), "{:?}", herdr.prompts());
}

#[test]
fn a_chief_of_staff_crossing_the_threshold_is_asked_once_idle_then_compacted() {
    let sandbox = Sandbox::new();
    configure(&sandbox, "[monitor]\nask = 300000\ngrace = \"1s\"\n");
    let herdr = FakeHerdr::start(&sandbox);
    let own = chief(&sandbox, &herdr, "working");
    append(&own, &[usage(250_000, false)]);
    start_from_chief(&sandbox);
    await_status(&sandbox, "the chief at 250k", |s| {
        s["leads"][0]["tokens"] == 250_000
    });

    append(&own, &[usage(400_000, false)]);
    await_status(&sandbox, "the chief at 400k", |s| {
        s["leads"][0]["tokens"] == 400_000
    });
    assert!(herdr.prompts().is_empty(), "{:?}", herdr.prompts());
    herdr.status("w9:p1", "idle");

    let prompts = herdr.await_prompts(3);
    let targets: Vec<&str> = prompts.iter().map(|(target, _)| target.as_str()).collect();
    assert_eq!(targets, ["w9:p1"; 3], "{prompts:?}");
    assert!(
        prompts[0]
            .1
            .starts_with("factory monitor: your context is at 400k. At your next natural break"),
        "{prompts:?}"
    );
    assert!(prompts[1].1.starts_with("/compact Keep: "), "{prompts:?}");
    assert_eq!(prompts[2].1, "Compacted. Continue where you left off.");
    let shown = await_status(&sandbox, "the compacted chief", |s| {
        s["leads"][0]["compacting"] == false && s["leads"][0]["asked"] == false
    });
    assert_eq!(shown["leads"][0]["tokens"], Value::Null, "{shown}");
}

#[test]
fn a_chief_of_staff_with_a_registered_wait_is_not_asked() {
    let sandbox = Sandbox::new();
    configure(&sandbox, "[monitor]\ngrace = \"1s\"\n");
    let herdr = FakeHerdr::start(&sandbox);
    let own = chief(&sandbox, &herdr, "idle");
    let free = lead(&sandbox, &herdr, 2, "pay", "idle");
    lead(&sandbox, &herdr, 3, "ship", "working");
    append(&own, &[usage(330_000, false)]);
    append(&free, &[usage(320_000, false)]);
    let mut cmd = sandbox.factory_command(&["wait", "lead", "ship"]);
    cmd.env("HERDR_PANE_ID", "w9:p1");
    let waiter = spawn(cmd);
    assert!(
        poll_until(|| sandbox
            .factory(&["status", "--json"])
            .stdout
            .contains("w9:p1")),
        "the wait never registered"
    );
    start_from_chief(&sandbox);

    // The free lead is asked and compacted meanwhile; the waiting chief is left alone.
    let prompts = herdr.await_prompts(3);
    assert!(
        prompts.iter().all(|(target, _)| target == "lead-pay"),
        "{prompts:?}"
    );
    await_status(&sandbox, "the free lead compacted", |s| {
        s["leads"][1]["lead"] == "lead-pay"
            && s["leads"][1]["compacting"] == false
            && s["leads"][1]["asked"] == false
    });
    assert_eq!(herdr.prompts().len(), 3, "{:?}", herdr.prompts());

    herdr.status("w3:p1", "done");
    finish(waiter);

    let prompts = herdr.await_prompts(4);
    assert_eq!(prompts[3].0, "w9:p1", "{prompts:?}");
    assert!(prompts[3].1.contains("330k"), "{prompts:?}");
}

#[test]
fn another_session_in_the_chief_of_staffs_pane_is_not_watched() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let own = chief(&sandbox, &herdr, "working");
    let log = lead(&sandbox, &herdr, 1, "cart", "working");
    append(&own, &[usage(250_000, false)]);
    append(&log, &[usage(120_000, false)]);
    start_from_chief(&sandbox);
    await_status(&sandbox, "the chief at 250k", |s| {
        s["leads"][0]["lead"] == "chief" && s["leads"][0]["tokens"] == 250_000
    });

    // The chief of staff leaves; another session opens in its pane.
    herdr.session("w9:p1", "/work/chief", "c2");
    append(
        &session_log(&sandbox, "/work/chief", "c2"),
        &[usage(360_000, false)],
    );
    kill_daemon(&sandbox);

    let shown = await_status(&sandbox, "the lead after a restart", |s| {
        s["leads"]
            .as_array()
            .is_some_and(|leads| leads.iter().any(|lead| lead["tokens"] == 120_000))
    });
    assert_eq!(shown["leads"].as_array().unwrap().len(), 1, "{shown}");
    assert_eq!(shown["leads"][0]["lead"], "lead-cart", "{shown}");
}

#[test]
fn a_session_that_takes_the_pane_before_herdr_names_the_chief_of_staff_is_not_watched() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    herdr.agent(None, "w9:p1", "working");
    let log = lead(&sandbox, &herdr, 1, "cart", "working");
    append(&log, &[usage(120_000, false)]);
    start_from_chief(&sandbox);
    await_status(&sandbox, "the lead", |s| {
        s["leads"]
            .as_array()
            .is_some_and(|leads| leads.iter().any(|lead| lead["tokens"] == 120_000))
    });

    // Another session takes the pane before herdr ever named the chief of staff's.
    herdr.session("w9:p1", "/work/chief", "c2");
    append(
        &session_log(&sandbox, "/work/chief", "c2"),
        &[usage(360_000, false)],
    );
    kill_daemon(&sandbox);

    let shown = await_status(&sandbox, "the lead after a restart", |s| {
        s["leads"]
            .as_array()
            .is_some_and(|leads| leads.iter().any(|lead| lead["tokens"] == 120_000))
    });
    assert_eq!(shown["leads"].as_array().unwrap().len(), 1, "{shown}");
    assert_eq!(shown["leads"][0]["lead"], "lead-cart", "{shown}");
}

#[test]
fn a_chief_of_staff_outside_claude_code_is_pinned_to_the_session_herdr_names() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let own = chief(&sandbox, &herdr, "working");
    let log = lead(&sandbox, &herdr, 1, "cart", "working");
    append(&own, &[usage(250_000, false)]);
    append(&log, &[usage(120_000, false)]);
    let mut cmd = sandbox.factory_command(&["monitor", "start"]);
    cmd.env("HERDR_PANE_ID", "w9:p1");
    let out = finish(spawn(cmd));
    assert_eq!(
        (out.code, out.stdout.as_str()),
        (0, "monitor started\n"),
        "{out:?}"
    );
    await_status(&sandbox, "the chief at 250k", |s| {
        s["leads"][0]["lead"] == "chief" && s["leads"][0]["tokens"] == 250_000
    });

    // While the daemon is down, the chief of staff leaves and another session takes its pane.
    herdr.session("w9:p1", "/work/chief", "c2");
    append(
        &session_log(&sandbox, "/work/chief", "c2"),
        &[usage(360_000, false)],
    );
    kill_daemon(&sandbox);

    let shown = await_status(&sandbox, "the lead after a restart", |s| {
        s["leads"]
            .as_array()
            .is_some_and(|leads| leads.iter().any(|lead| lead["tokens"] == 120_000))
    });
    assert_eq!(shown["leads"].as_array().unwrap().len(), 1, "{shown}");
    assert_eq!(shown["leads"][0]["lead"], "lead-cart", "{shown}");
}

#[test]
fn a_chief_of_staff_an_earlier_build_kept_by_its_pane_alone_is_not_watched_after_a_restart() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let own = chief(&sandbox, &herdr, "working");
    append(&own, &[usage(250_000, false)]);
    stopped_with_a_legacy_chief(&sandbox, &herdr);

    only_the_lead_after_a_restart(&sandbox);
}

#[test]
fn a_chief_of_staff_an_earlier_build_kept_by_its_pane_alone_is_not_watched_once_another_session_takes_it()
 {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let own = chief(&sandbox, &herdr, "working");
    append(&own, &[usage(250_000, false)]);
    stopped_with_a_legacy_chief(&sandbox, &herdr);

    // While the daemon is down, the chief of staff leaves and another session takes its pane.
    herdr.session("w9:p1", "/work/chief", "c2");
    append(
        &session_log(&sandbox, "/work/chief", "c2"),
        &[usage(360_000, false)],
    );

    only_the_lead_after_a_restart(&sandbox);
}

/// Watches lead-cart at 120k beside the chief of staff in w9:p1, then stops the daemon and leaves
/// its database holding the chief of staff as an earlier build kept it.
fn stopped_with_a_legacy_chief(sandbox: &Sandbox, herdr: &FakeHerdr) {
    let log = lead(sandbox, herdr, 1, "cart", "working");
    append(&log, &[usage(120_000, false)]);
    start(sandbox);
    await_status(sandbox, "the lead", |s| s["leads"][0]["tokens"] == 120_000);
    support::stop_daemon(sandbox);
    // As an earlier build kept its chief of staff: by pane alone, with no session.
    seed::write(
        &sandbox.path("state/factory/factory.db"),
        "UPDATE monitor SET chief = 'w9:p1', chief_session = NULL WHERE id = 1",
    );
}

/// The restarted daemon watches lead-cart at 120k and no chief of staff.
fn only_the_lead_after_a_restart(sandbox: &Sandbox) {
    let shown = await_status(sandbox, "the lead after a restart", |s| {
        s["leads"]
            .as_array()
            .is_some_and(|leads| leads.iter().any(|lead| lead["tokens"] == 120_000))
    });

    assert_eq!(shown["leads"].as_array().unwrap().len(), 1, "{shown}");
    assert_eq!(shown["leads"][0]["lead"], "lead-cart", "{shown}");
    assert_eq!(
        sandbox.factory(&["monitor", "status"]).stdout,
        "monitor on: 1 lead, 0 subagents; most context: lead-cart 120k\n"
    );
}

#[test]
fn a_chief_of_staff_whose_session_herdr_cannot_name_is_refused() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    herdr.agent(None, "w9:p1", "working");
    lead(&sandbox, &herdr, 1, "cart", "working");
    // Not running: the steward does not start.
    refused_for_no_session(&sandbox);
    assert_eq!(
        sandbox.factory(&["monitor", "status"]).stdout,
        "monitor off\n"
    );

    // Running: it keeps watching the leads alone.
    start(&sandbox);
    refused_for_no_session(&sandbox);
    let shown = await_status(&sandbox, "the lead", |s| s["leads"][0].is_object());
    assert_eq!(shown["leads"].as_array().unwrap().len(), 1, "{shown}");
    assert_eq!(shown["leads"][0]["lead"], "lead-cart", "{shown}");
}

#[test]
fn a_chief_of_staff_herdr_cannot_name_yet_is_not_watched_once_another_session_takes_its_pane() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    herdr.agent(None, "w9:p1", "working");
    let log = lead(&sandbox, &herdr, 1, "cart", "working");
    append(&log, &[usage(120_000, false)]);
    start(&sandbox);
    // The chief of staff starts outside Claude Code before herdr names its session.
    refused_for_no_session(&sandbox);

    // While the daemon is down, another session takes the pane.
    kill_daemon(&sandbox);
    herdr.session("w9:p1", "/work/chief", "c2");
    append(
        &session_log(&sandbox, "/work/chief", "c2"),
        &[usage(360_000, false)],
    );

    let shown = await_status(&sandbox, "the lead after a restart", |s| {
        s["leads"]
            .as_array()
            .is_some_and(|leads| leads.iter().any(|lead| lead["tokens"] == 120_000))
    });
    assert_eq!(shown["leads"].as_array().unwrap().len(), 1, "{shown}");
    assert_eq!(shown["leads"][0]["lead"], "lead-cart", "{shown}");
}

#[test]
fn a_start_that_fails_registers_no_chief_of_staff() {
    let sandbox = Sandbox::new();
    configure(&sandbox, "[monitor]\nask = \"lots\"\n");
    let herdr = FakeHerdr::start(&sandbox);
    let own = chief(&sandbox, &herdr, "working");
    lead(&sandbox, &herdr, 1, "cart", "working");
    append(&own, &[usage(250_000, false)]);
    let mut cmd = sandbox.factory_command(&["monitor", "start"]);
    cmd.env("HERDR_PANE_ID", "w9:p1");
    let out = finish(spawn(cmd));
    assert_ne!(out.code, 0, "{out:?}");

    configure(&sandbox, "");
    start(&sandbox);

    let shown = await_status(&sandbox, "the lead", |s| s["leads"][0].is_object());
    assert_eq!(shown["leads"].as_array().unwrap().len(), 1, "{shown}");
    assert_eq!(shown["leads"][0]["lead"], "lead-cart", "{shown}");
}

/// Starts the monitor from w9:p1 outside Claude Code, which fails as herdr names no session there.
fn refused_for_no_session(sandbox: &Sandbox) {
    let mut cmd = sandbox.factory_command(&["monitor", "start"]);
    cmd.env("HERDR_PANE_ID", "w9:p1");
    let out = finish(spawn(cmd));
    assert_ne!(out.code, 0, "{out:?}");
    assert!(
        out.stdout.contains("names no session in pane w9:p1")
            || out.stderr.contains("names no session in pane w9:p1"),
        "{out:?}"
    );
}

fn kill_daemon(sandbox: &Sandbox) {
    let pid = fs::read_to_string(sandbox.path("run/factory/daemon.pid")).unwrap_or_default();
    let pid: u32 = pid.trim().parse().unwrap_or(0);
    assert!(pid > 0, "no daemon pid");
    support::kill_group(pid, rustix::process::Signal::KILL);
    let socket = sandbox.path("run/factory/factory.sock");
    assert!(
        poll_until(|| std::os::unix::net::UnixStream::connect(&socket).is_err()),
        "the daemon outlived SIGKILL"
    );
}

#[test]
fn monitor_status_gives_the_subagent_threshold_the_config_sets() {
    let cases = [
        (None, json!(200_000)),
        (Some("subagent = 150000"), json!(150_000)),
        (Some("subagent = \"off\""), Value::Null),
        (Some("subagent = false"), Value::Null),
    ];
    for (line, expected) in cases {
        let sandbox = Sandbox::new();
        if let Some(line) = line {
            configure(&sandbox, &format!("[monitor]\n{line}\n"));
        }
        let _herdr = FakeHerdr::start(&sandbox);
        start(&sandbox);

        let shown = status(&sandbox);

        assert_eq!(shown["subagent_at"], expected, "{line:?}: {shown}");
        let said = sandbox.factory(&["monitor", "status"]).stdout;
        let off = expected.is_null();
        assert_eq!(
            said.ends_with("; subagent messages off\n"),
            off,
            "{line:?}: {said}"
        );
    }
}

#[test]
fn a_subagent_setting_that_is_neither_a_number_nor_off_stops_the_monitor_starting() {
    for value in ["\"never\"", "true", "-5"] {
        let sandbox = Sandbox::new();
        configure(&sandbox, &format!("[monitor]\nsubagent = {value}\n"));
        let _herdr = FakeHerdr::start(&sandbox);

        let out = sandbox.factory(&["monitor", "start"]);

        assert_eq!(out.code, 3, "{value}: {out:?}");
        assert!(
            out.stderr.contains(
                "line 2: monitor.subagent: a context size in tokens, \"off\" or false; fix the config"
            ),
            "{value}: {out:?}"
        );
    }
}

#[test]
fn with_subagent_messages_off_no_subagent_is_told_about_at_any_size() {
    let sandbox = Sandbox::new();
    configure(&sandbox, "[monitor]\nsubagent = \"off\"\n");
    let herdr = FakeHerdr::start(&sandbox);
    let log = lead(&sandbox, &herdr, 1, "cart", "working");
    append(&log, &[usage(90_000, false)]);
    append(&subagent_log(&log, "a1"), &[usage(950_000, true)]);
    start(&sandbox);

    await_status(&sandbox, "the subagent at 950k", |s| {
        s["leads"][0]["subagents"][0]["tokens"] == 950_000
    });
    append(&subagent_log(&log, "a2"), &[usage(400_000, true)]);
    let shown = await_status(&sandbox, "the second subagent at 400k", |s| {
        s["leads"][0]["subagents"][1]["tokens"] == 400_000
    });

    assert_eq!(shown["leads"][0]["subagents"][0]["told"], false, "{shown}");
    assert_eq!(shown["leads"][0]["subagents"][1]["told"], false, "{shown}");
    assert!(herdr.prompts().is_empty(), "{:?}", herdr.prompts());
}
