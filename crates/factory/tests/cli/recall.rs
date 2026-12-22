//! `factory recall` and `factory hook after-compact` over logs shaped as Claude Code writes them.

use std::fs;
use std::path::PathBuf;

use serde_json::{Value, json};

use crate::support::{Run, Sandbox};

const SESSION: &str = "11111111-2222-3333-4444-555555555555";
const AGENT: &str = "a0f1e2d3c4b5a6978";

fn at(second: u32) -> String {
    format!("2026-03-01T10:{:02}:{:02}.000Z", second / 60, second % 60)
}

fn said(second: u32, text: &str) -> Value {
    json!({"type": "assistant", "timestamp": at(second),
        "message": {"content": [{"type": "text", "text": text}]}})
}

fn ran(second: u32, id: &str, name: &str, input: Value) -> Value {
    json!({"type": "assistant", "timestamp": at(second),
        "message": {"content": [{"type": "tool_use", "id": id, "name": name, "input": input}]}})
}

fn got(second: u32, id: &str, content: &str) -> Value {
    json!({"type": "user", "timestamp": at(second),
        "message": {"content": [{"type": "tool_result", "tool_use_id": id, "content": content}]}})
}

fn typed(second: u32, text: &str) -> Value {
    json!({"type": "user", "timestamp": at(second), "origin": {"kind": "human"},
        "message": {"content": text}})
}

/// A message the person sent while a turn ran.
fn queued(second: u32, mode: &str, origin: &str, text: &str) -> Value {
    json!({"type": "attachment", "timestamp": at(second), "attachment": {
        "type": "queued_command", "commandMode": mode, "origin": {"kind": origin}, "prompt": text}})
}

fn harness(second: u32, text: &str) -> Value {
    json!({"type": "user", "timestamp": at(second), "isMeta": true, "message": {"content": text}})
}

struct Lab {
    sandbox: Sandbox,
}

impl Lab {
    fn new() -> Lab {
        Lab {
            sandbox: Sandbox::new()
                .env("TZ", "UTC")
                .env("CLAUDE_CODE_SESSION_ID", SESSION),
        }
    }

    fn write(&self, rel: &str, rows: &[Value]) -> PathBuf {
        let path = self
            .sandbox
            .path("home/.claude/projects/-tmp-demo")
            .join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text: String = rows.iter().map(|r| format!("{r}\n")).collect();
        fs::write(&path, text).unwrap();
        path
    }

    fn log(&self, rows: &[Value]) -> PathBuf {
        self.write(&format!("{SESSION}.jsonl"), rows)
    }

    fn recall(&self, args: &[&str]) -> Run {
        let mut argv = vec!["recall"];
        argv.extend(args);
        self.sandbox.factory(&argv)
    }
}

fn lines(run: &Run) -> Vec<&str> {
    run.stdout.lines().collect()
}

#[test]
fn hits_are_newest_first_one_line_each_over_what_was_said_run_returned_and_typed() {
    let lab = Lab::new();
    lab.log(&[
        typed(1, "where is the Needle"),
        said(2, "I look for the needle\n\nin the hay"),
        ran(
            3,
            "t1",
            "Bash",
            json!({"command": "rg needle hay/", "description": "Search the hay"}),
        ),
        got(4, "t1", "hay/a: needle"),
    ]);
    let run = lab.recall(&["NEEDLE"]);
    assert_eq!(run.code, 0, "{run:?}");
    let got = lines(&run);
    assert!(got[0].starts_with("4 hits, 0 not shown"), "{run:?}");
    assert!(got[0].contains("main session's log"), "{run:?}");
    assert_eq!(
        &got[1..],
        [
            "4 03-01 10:00:04 result of \"Search the hay\": hay/a: needle",
            "3 03-01 10:00:03 ran \"Search the hay\": rg needle hay/ Search the hay",
            "2 03-01 10:00:02 said: I look for the needle in the hay",
            "1 03-01 10:00:01 owner: where is the Needle",
        ]
    );
}

#[test]
fn a_hit_shows_around_characters_each_side_and_the_limit_keeps_the_newest() {
    let lab = Lab::new();
    lab.log(&[
        said(1, "needle one"),
        said(2, "abcdefghij needle klmnopqrst"),
        said(3, "needle three"),
    ]);
    let run = lab.recall(&["needle", "--limit", "2", "--around", "4"]);
    let got = lines(&run);
    assert!(got[0].starts_with("3 hits, 1 not shown"), "{run:?}");
    assert_eq!(
        &got[1..],
        [
            "3 03-01 10:00:03 said: needle thr…",
            "2 03-01 10:00:02 said: …hij needle klm…"
        ]
    );
}

#[test]
fn a_long_hit_is_not_cut_at_the_line_limit() {
    let lab = Lab::new();
    lab.log(&[said(
        1,
        &format!("{} needle {}", "a".repeat(300), "b".repeat(300)),
    )]);
    let run = lab.recall(&["needle"]);
    assert!(lines(&run)[1].len() > 400, "{run:?}");
}

#[test]
fn a_later_result_carries_the_description_of_the_script_that_dispatched_it() {
    let lab = Lab::new();
    lab.log(&[
        ran(1, "t1", "REPL", json!({"code": "await build()", "description": "Build the hay"})),
        got(2, "t1", "(dispatched #7)"),
        ran(3, "t2", "Poll", json!({})),
        got(4, "t2", "<system>nonces</system>\n<event kind=\"repl-eval\" eval=\"7\">\n<result>needle &lt;found&gt;</result>\n</event>"),
        json!({"type": "attachment", "timestamp": at(5), "attachment": {"type": "poll_events",
            "envelopes": ["<event kind=\"repl-eval\" eval=\"7\">\n<result>second needle</result>\n</event>"]}}),
    ]);
    let run = lab.recall(&["needle"]);
    let got = lines(&run);
    assert_eq!(got.len(), 3, "{run:?}");
    assert_eq!(
        got[1],
        "5 03-01 10:00:05 result of \"Build the hay\": <result>second needle</result>"
    );
    assert_eq!(
        got[2],
        "4 03-01 10:00:04 result of \"Build the hay\": <result>needle <found></result>"
    );
}

#[test]
fn summaries_recalls_and_copies_are_no_hits() {
    let lab = Lab::new();
    let kept = said(1, "needle kept");
    lab.log(&[
        kept.clone(),
        json!({"type": "user", "timestamp": at(2), "isCompactSummary": true,
            "message": {"content": "summary: needle"}}),
        ran(
            3,
            "t1",
            "Bash",
            json!({"command": "cd /tmp && factory recall needle"}),
        ),
        got(4, "t1", "1 hits: needle"),
        ran(
            5,
            "t2",
            "REPL",
            json!({"code": "await $`factory recall needle`.text()"}),
        ),
        got(6, "t2", "(dispatched #3)"),
        ran(
            7,
            "repl_1",
            "Bash",
            json!({"command": "factory --json recall needle"}),
        ),
        got(8, "repl_1", "needle"),
        got(
            9,
            "p",
            "<event kind=\"repl-eval\" eval=\"3\">\n<result>needle</result>\n</event>",
        ),
        kept,
    ]);
    let run = lab.recall(&["needle"]);
    let got = lines(&run);
    assert!(got[0].starts_with("1 hits, 0 not shown"), "{run:?}");
    assert_eq!(got[1], "1 03-01 10:00:01 said: needle kept");
}

#[test]
fn owner_prints_what_the_person_typed_whole_and_oldest_first() {
    let lab = Lab::new();
    lab.log(&[
        typed(1, "first\nsecond line<system-reminder>be brief</system-reminder>"),
        harness(2, "<local-command-caveat>Caveat</local-command-caveat>"),
        harness(3, "Base directory for this skill: /x"),
        json!({"type": "user", "timestamp": at(4), "message": {"content": "<command-name>/clear</command-name>"}}),
        json!({"type": "user", "timestamp": at(5), "message": {"content": "<command-message>retro</command-message>\n<command-name>/retro</command-name>\n<command-args>the week</command-args>"}}),
        got(6, "t1", "a tool said"),
        queued(7, "task-notification", "task-notification", "<task-notification>done</task-notification>"),
        queued(8, "prompt", "human", "sent mid-turn"),
        json!({"type": "queue-operation", "timestamp": at(9), "content": "sent mid-turn"}),
    ]);
    let run = lab.recall(&["--owner"]);
    assert_eq!(run.code, 0, "{run:?}");
    let got = lines(&run);
    assert!(got[0].starts_with("3 hits, 0 not shown"), "{run:?}");
    assert_eq!(
        &got[1..],
        [
            "1 03-01 10:00:01 owner: first",
            "second line",
            "5 03-01 10:00:05 owner: /retro the week",
            "8 03-01 10:00:08 owner: sent mid-turn",
        ]
    );
    let run = lab.recall(&["--owner", "mid"]);
    assert!(lines(&run)[0].starts_with("1 hits"), "{run:?}");
}

#[test]
fn a_background_agents_report_is_the_result_of_its_call() {
    let lab = Lab::new();
    lab.log(&[
        ran(1, "t1", "Agent", json!({"description": "Build ticket", "prompt": "go"})),
        queued(2, "task-notification", "task-notification",
            "<task-notification>\n<tool-use-id>t1</tool-use-id>\n<result>needle</result>\n</task-notification>"),
    ]);
    let run = lab.recall(&["needle"]);
    assert!(
        lines(&run)[1].starts_with("2 03-01 10:00:02 result of \"Build ticket\": "),
        "{run:?}"
    );
}

#[test]
fn no_match_is_0_hits_and_exit_1() {
    let lab = Lab::new();
    lab.log(&[said(1, "hay")]);
    for args in [&["needle"][..], &["--owner"]] {
        let run = lab.recall(args);
        assert_eq!(run.code, 1, "{run:?}");
        assert!(run.stdout.starts_with("0 hits"), "{run:?}");
    }
}

#[test]
fn a_session_is_named_by_its_id_a_subagents_id_or_a_path() {
    let lab = Lab::new();
    lab.log(&[said(1, "lead needle")]);
    lab.write(
        &format!("{SESSION}/subagents/agent-{AGENT}.jsonl"),
        &[said(1, "agent needle")],
    );
    let other = lab.write("other.jsonl", &[said(1, "other needle")]);
    for (arg, text) in [
        (SESSION, "lead needle"),
        (AGENT, "agent needle"),
        (other.to_str().unwrap(), "other needle"),
    ] {
        let run = lab.recall(&["needle", "--session", arg]);
        assert!(run.stdout.contains(text), "{run:?}");
        assert!(!run.stdout.contains("main session's log"), "{run:?}");
    }
    let run = lab.recall(&["needle", "--session", "nothing"]);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.stderr.contains(".claude/projects"), "{run:?}");
}

#[test]
fn without_a_session_to_search_or_a_pattern_it_is_a_usage_error() {
    let sandbox = Sandbox::new();
    let run = sandbox.factory(&["recall", "needle"]);
    assert_eq!(run.code, 2, "{run:?}");
    assert!(run.stderr.contains("--session"), "{run:?}");
    let lab = Lab::new();
    lab.log(&[]);
    for args in [&[][..], &["("]] {
        let run = lab.recall(args);
        assert_eq!(run.code, 2, "{run:?}");
    }
}

#[test]
fn json_holds_the_hits() {
    let lab = Lab::new();
    let log = lab.log(&[said(1, "needle")]);
    let run = lab.recall(&["needle", "--json"]);
    let out: Value = serde_json::from_str(&run.stdout).unwrap();
    assert_eq!(
        out,
        json!({"total": 1, "not_shown": 0, "log": log, "hits": [
            {"line": 1, "time": "03-01 10:00:01", "who": "said", "text": "needle"}]})
    );
}

fn after_compact(lab: &Lab, source: &str, log: &std::path::Path) -> Run {
    let input =
        json!({"hook_event_name": "SessionStart", "source": source, "transcript_path": log});
    lab.sandbox
        .factory_stdin(&["hook", "after-compact"], &input.to_string())
}

#[test]
fn after_a_compaction_the_hook_prints_the_owners_messages_and_names_recall() {
    let lab = Lab::new();
    let log = lab.log(&[
        typed(1, "ship on friday"),
        said(2, "noted"),
        queued(3, "prompt", "human", "no, monday"),
    ]);
    let run = after_compact(&lab, "compact", &log);
    assert_eq!(run.code, 0, "{run:?}");
    let got = lines(&run);
    assert_eq!(got.len(), 4, "{run:?}");
    assert!(got[0].contains("summary may be older"), "{run:?}");
    assert_eq!(got[1], "1 03-01 10:00:01 owner: ship on friday");
    assert_eq!(got[2], "3 03-01 10:00:03 owner: no, monday");
    assert!(got[3].contains("factory recall '<regex>'"), "{run:?}");
}

#[test]
fn the_hook_stays_within_9000_characters_keeping_the_newest_whole() {
    let lab = Lab::new();
    let rows: Vec<Value> = (0..10)
        .map(|i| typed(i, &format!("m{i} {}", "é".repeat(2000))))
        .collect();
    let log = lab.log(&rows);
    let run = after_compact(&lab, "compact", &log);
    assert!(
        run.stdout.chars().count() <= 9000,
        "{}",
        run.stdout.chars().count()
    );
    let got = lines(&run);
    assert_eq!(got.len(), 12, "{run:?}");
    assert!(got[10].ends_with(&"é".repeat(2000)), "the newest is whole");
    assert!(got[1].contains("[cut"), "the oldest is cut and says so");
    assert!(got[1].chars().count() < 600, "{}", got[1]);

    let rows: Vec<Value> = (0..40).map(|i| typed(i, &"x".repeat(600))).collect();
    let run = after_compact(&lab, "compact", &lab.log(&rows));
    assert!(run.stdout.chars().count() <= 9000);
    assert!(run.stdout.contains("older messages left out"), "{run:?}");

    let run = after_compact(&lab, "compact", &lab.log(&[typed(1, &"y".repeat(20_000))]));
    assert!(run.stdout.chars().count() <= 9000);
    assert!(
        run.stdout.contains("[cut") && run.stdout.chars().count() > 8000,
        "{run:?}"
    );
}

#[test]
fn the_hook_prints_nothing_for_another_source_or_a_log_it_cannot_read() {
    let lab = Lab::new();
    let log = lab.log(&[typed(1, "hello")]);
    for (source, log) in [
        ("startup", log.clone()),
        ("compact", log.with_extension("gone")),
    ] {
        let run = after_compact(&lab, source, &log);
        assert_eq!((run.code, run.stdout.as_str()), (0, ""), "{run:?}");
    }
}
