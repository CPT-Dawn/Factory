//! Session logs, Codex streams and agy results read into the rows factory-stats made of them:
//! `fixtures/stats/parse.json` holds the cases of the bun tool's own `sessions.test.ts`,
//! `codex.test.ts` and `agy.test.ts` (and a few odd records), each with the row, tools and
//! errors the bun tool's parser returned for it.

use gantry_core::stats::review::{ReviewMeta, Reviewer, ends_in_search, unwrap};
use gantry_core::stats::session::{Parsed, SessionMeta, parse_session};
use serde_json::{Map, Value, json};

#[cfg(test)]
fn corpus() -> Value {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/stats/parse.json"
    ))
    .unwrap();
    serde_json::from_str(&text).unwrap()
}

/// A parse as the bun tool shows one: it kept no usage by model and no
/// builder's ticket.
#[cfg(test)]
fn shown(p: &Parsed) -> Value {
    let tools: Map<String, Value> = p.tools.iter().map(|(n, t)| (n.clone(), json!(t))).collect();
    let mut row = json!(p.row);
    for own in ["usage", "ticket"] {
        row.as_object_mut().unwrap().remove(own);
    }
    json!({"row": row, "tools": tools, "errors": p.errors})
}

fn want(case: &Value) -> Value {
    json!({"row": case["row"], "tools": case["tools"], "errors": case["errors"]})
}

#[test]
fn each_session_log_reads_as_the_bun_tool_read_it() {
    for case in corpus()["sessions"].as_array().unwrap() {
        let m = &case["meta"];
        let meta = SessionMeta {
            id: m["id"].as_str().unwrap().to_owned(),
            parent: m["parent"].as_str().map(str::to_owned),
            file: m["file"].as_str().unwrap().to_owned(),
            size: m["size"].as_i64().unwrap(),
            mtime: m["mtime"].as_i64().unwrap(),
        };
        let got = shown(&parse_session(
            case["text"].as_str().unwrap().split('\n'),
            &meta,
        ));
        assert_eq!(got, want(case), "{}", case["name"]);
    }
}

/// What the collector knows of a main session's log.
#[cfg(test)]
fn main_log() -> SessionMeta {
    SessionMeta {
        id: "s".to_owned(),
        parent: None,
        file: "/s.jsonl".to_owned(),
        size: 1,
        mtime: 1,
    }
}

/// A tool call a REPL script makes is logged as a message of its own, model `<synthetic>` with a
/// usage block of zeros: no API request.
#[test]
fn a_synthetic_message_is_no_request() {
    let text = [
        r#"{"type":"assistant","requestId":"r1","message":{"id":"m1","model":"claude-opus-5-5","usage":{"input_tokens":3,"output_tokens":5},"content":[]}}"#,
        r#"{"type":"assistant","message":{"id":"m2","model":"<synthetic>","usage":{"input_tokens":0,"output_tokens":0},"content":[]}}"#,
    ]
    .join("\n");
    let row = parse_session(text.split('\n'), &main_log()).row;
    assert_eq!((row.requests, row.input, row.output), (1, 3, 5));
    assert_eq!(row.model.as_deref(), Some("claude-opus-5-5"));
}

/// The failures of a session whose one REPL script made `calls` (each a tool, its input and the
/// error it met) and then failed itself with `thrown`, if it did: each one's tool and class.
#[cfg(test)]
fn script_failures(calls: &[(&str, Value, &str)], thrown: Option<&str>) -> Vec<(String, String)> {
    let at = "2026-12-22T10:00:00.000Z";
    let mut lines = Vec::new();
    for (i, (tool, input, error)) in calls.iter().enumerate() {
        let id = format!("repl_{i}");
        lines.push(
            json!({"type": "assistant", "timestamp": at, "message": {"model": "<synthetic>",
            "content": [{"type": "tool_use", "id": id, "name": tool, "input": input}]}}),
        );
        lines.push(
            json!({"type": "user", "timestamp": at, "message": {"content": [
            {"type": "tool_result", "tool_use_id": id, "is_error": true, "content": error}]}}),
        );
    }
    if let Some(thrown) = thrown {
        let event = format!(
            r#"<event kind="repl-eval" at="{at}" eval="1"><error>{thrown}</error></event>"#
        );
        lines.push(
            json!({"type": "user", "timestamp": at, "message": {"content": [
            {"type": "tool_result", "tool_use_id": "toolu_1", "content": event}]}}),
        );
    }
    let text: Vec<String> = lines.iter().map(Value::to_string).collect();
    parse_session(text, &main_log())
        .errors
        .into_iter()
        .map(|e| (e.tool, format!("{} {}", e.kind, e.cls)))
        .collect()
}

#[cfg(test)]
fn failures(of: &[(&str, &str)]) -> Vec<(String, String)> {
    of.iter()
        .map(|(tool, cls)| ((*tool).to_owned(), (*cls).to_owned()))
        .collect()
}

const MISSING: &str = "File does not exist. Note: your current working directory is /w.";

#[test]
fn a_scripts_exists_that_finds_no_file_is_noise_and_hides_no_failure() {
    let probe = json!({"file_path": "/w/ready", "offset": 0, "limit": 1});
    let read = json!({"file_path": "/w/ready"});

    assert_eq!(
        script_failures(&[("Read", probe.clone(), MISSING)], None),
        failures(&[("Read", "noise exists-probe")])
    );
    // A read of the whole file is a failure, and the reason its script threw.
    assert_eq!(
        script_failures(&[("Read", read, MISSING)], Some(MISSING)),
        failures(&[("Read", "fail missing-path")])
    );
    assert_eq!(
        script_failures(
            &[("Read", probe, MISSING)],
            Some("TypeError: x is not a function")
        ),
        failures(&[("Read", "noise exists-probe"), ("REPL", "fail script-bug")])
    );
}

#[test]
fn a_commands_no_explains_only_the_script_that_threw_its_exit_code() {
    let ask = json!({"command": "git merge-base --is-ancestor a b"});
    let calls = [("Bash", ask, "Exit code 1")];

    assert_eq!(
        script_failures(&calls, Some("ShellError: exit code 1")),
        failures(&[("Bash", "noise answered-no")])
    );
    assert_eq!(
        script_failures(&calls, Some("TypeError: x is not a function")),
        failures(&[("Bash", "noise answered-no"), ("REPL", "fail script-bug")])
    );
}

#[cfg(test)]
fn review_meta(m: &Value) -> ReviewMeta {
    ReviewMeta {
        id: m["id"].as_str().unwrap().to_owned(),
        file: m["file"].as_str().unwrap().to_owned(),
        size: m["size"].as_i64().unwrap(),
        mtime: m["mtime"].as_i64().unwrap(),
        repo: m["repo"].as_str().unwrap().to_owned(),
        started: m["started"].as_i64(),
    }
}

#[test]
fn each_codex_stream_reads_as_the_bun_tool_read_it() {
    for case in corpus()["codex"].as_array().unwrap() {
        let got = shown(
            &Reviewer::Codex.parse(case["text"].as_str().unwrap(), &review_meta(&case["meta"])),
        );
        assert_eq!(got, want(case), "{}", case["name"]);
    }
}

#[test]
fn each_agy_result_reads_as_the_bun_tool_read_it() {
    for case in corpus()["agy"].as_array().unwrap() {
        let got = shown(
            &Reviewer::Agy.parse(case["text"].as_str().unwrap(), &review_meta(&case["meta"])),
        );
        assert_eq!(got, want(case), "{}", case["name"]);
    }
}

#[test]
fn codex_commands_unwrap_and_end_in_searches_as_the_bun_tool_says() {
    let corpus = corpus();
    for case in corpus["unwraps"].as_array().unwrap() {
        assert_eq!(
            unwrap(case[0].as_str().unwrap()),
            case[1].as_str().unwrap(),
            "{case}"
        );
    }
    for case in corpus["searches"].as_array().unwrap() {
        assert_eq!(
            ends_in_search(case[0].as_str().unwrap()),
            case[1].as_bool().unwrap(),
            "{case}"
        );
    }
}
