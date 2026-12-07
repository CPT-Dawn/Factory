//! The classifier sorts each error as factory-stats' does: the verdicts and snippets of
//! `fixtures/stats/classify.json` are the bun tool's own, printed by its `classify.ts` for the
//! cases of its `classify.test.ts` and one case or more on each side of every rule.

use factory_core::stats::classify::{Context, classify, snippet};
use serde_json::Value;

#[cfg(test)]
fn corpus() -> Value {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/stats/classify.json"
    ))
    .unwrap();
    serde_json::from_str(&text).unwrap()
}

#[test]
fn every_error_gets_the_class_and_kind_the_bun_tool_gave_it() {
    let corpus = corpus();
    let mut wrong = Vec::new();
    for case in corpus["classify"].as_array().unwrap() {
        let text = case["text"].as_str().unwrap();
        let input = (!case["input"].is_null()).then_some(&case["input"]);
        let ctx = Context {
            stopped: case["stopped"].as_bool().unwrap(),
        };
        let verdict = classify(text, input, ctx);
        let want = (
            case["cls"].as_str().unwrap(),
            case["kind"].as_str().unwrap(),
        );
        if (verdict.cls, verdict.kind.as_str()) != want {
            wrong.push(format!(
                "{text:?} {input:?} {ctx:?}: got {verdict:?}, want {want:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn snippets_mask_ids_and_numbers_and_cut_where_the_bun_tool_cuts() {
    let corpus = corpus();
    for (key, max) in [("snippet", 140), ("snippet60", 60)] {
        for case in corpus[key].as_array().unwrap() {
            let text = case["text"].as_str().unwrap();
            assert_eq!(
                snippet(text, max),
                case["snippet"].as_str().unwrap(),
                "{text:?} at {max}"
            );
        }
    }
}
