//! Session logs, Codex streams and agy results read into the rows factory-stats made of them:
//! `fixtures/stats/parse.json` holds the cases of the bun tool's own `sessions.test.ts`,
//! `codex.test.ts` and `agy.test.ts` (and a few odd records), each with the row, tools and
//! errors the bun tool's parser returned for it.

use factory_core::stats::review::{ReviewMeta, Reviewer, ends_in_search, unwrap};
use factory_core::stats::session::{Parsed, SessionMeta, parse_session};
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

fn shown(p: &Parsed) -> Value {
    let tools: Map<String, Value> = p.tools.iter().map(|(n, t)| (n.clone(), json!(t))).collect();
    json!({"row": p.row, "tools": tools, "errors": p.errors})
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
        let got = shown(&parse_session(case["text"].as_str().unwrap(), &meta));
        assert_eq!(got, want(case), "{}", case["name"]);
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
    let meta = SessionMeta {
        id: "s".to_owned(),
        parent: None,
        file: "/s.jsonl".to_owned(),
        size: 1,
        mtime: 1,
    };
    let row = parse_session(&text, &meta).row;
    assert_eq!((row.requests, row.input, row.output), (1, 3, 5));
    assert_eq!(row.model.as_deref(), Some("claude-opus-5-5"));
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
