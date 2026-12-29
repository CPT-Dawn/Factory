//! The classifier sorts each error as factory-stats' does: the verdicts and snippets of
//! `fixtures/stats/classify.json` are the bun tool's own, printed by its `classify.ts` for the
//! cases of its `classify.test.ts` and one case or more on each side of every rule, but for the
//! three it called `no-match` that Gantry calls `answered-no`.

use gantry_core::stats::classify::{Context, classify, snippet};
use serde_json::{Value, json};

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
            exists_probe: false,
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

#[cfg(test)]
fn verdict(command: &str, text: &str) -> (&'static str, &'static str) {
    let v = classify(text, Some(&json!({"command": command})), Context::default());
    (v.cls, v.kind.as_str())
}

#[test]
fn an_error_classes_alike_under_gantrys_old_name_and_its_new_one() {
    let texts = [
        (
            "factory wait ci 349",
            "Exit code 124\nci 349: not finished within 540s",
        ),
        (
            "factory  wait review t1-r1",
            "Exit code 10\nreview t1-r1: findings",
        ),
        (
            "factory wait ci 349",
            "Exit code 2\nfactory: unexpected argument; see factory --help",
        ),
        (
            "factory status",
            "Exit code 3\nfactory: daemon unreachable at /run/factory/factory.sock: refused",
        ),
        (
            "factory review main t1-r1",
            "Exit code 75\nfactory: code-review: every reviewer is out of quota",
        ),
        ("devlab run -- x", "Exit code 75\nno free slot"),
    ];
    let new = |text: &str| text.replace("factory", "gantry");
    for (command, text) in texts {
        assert_eq!(
            verdict(&new(command), &new(text)),
            verdict(command, text),
            "{command}: {text}"
        );
    }
    let corpus = corpus();
    for case in corpus["classify"].as_array().unwrap() {
        let ctx = Context {
            stopped: case["stopped"].as_bool().unwrap(),
            exists_probe: false,
        };
        let renamed: Value = serde_json::from_str(&new(&case.to_string())).unwrap();
        let input = (!renamed["input"].is_null()).then_some(&renamed["input"]);
        let verdict = classify(renamed["text"].as_str().unwrap(), input, ctx);
        assert_eq!(verdict.cls, case["cls"].as_str().unwrap(), "{renamed}");
    }
}

#[test]
fn an_exit_1_that_says_no_is_noise() {
    for command in [
        "git merge-base --is-ancestor a b",
        "git -C '/w/t 1' merge-base --is-ancestor origin/main HEAD",
        "cd /w && git fetch -q origin && git merge-base --is-ancestor a b && echo yes",
        "git log --oneline -1; git merge-base --is-ancestor a $(git rev-parse b) && echo in",
        "cd /w && git log --oneline -3 && git merge-base --is-ancestor a b && echo in",
        "pgrep -f 'bun test'",
        "test -e docs/x.md && echo y",
        "bash -c 'test -e \"docs/x.md\" && echo y'",
        "[ -d .github ]",
        "bun test > t.log; grep -q pass t.log",
        "ls | grep -qE 'a|b'",
        "rg -Fq needle src",
        "rg --quiet needle src",
        "diff -rq a b",
        "git diff --quiet",
        "! git diff --quiet HEAD",
        "command -v shellcheck",
        "command -v shellcheck;\n",
        "case $1 in a) x=1 ;; esac; test -d $(bun run path)",
    ] {
        assert_eq!(
            verdict(command, "Exit code 1\nsome earlier output"),
            ("answered-no", "noise"),
            "{command}"
        );
    }
}

#[test]
fn an_exit_1_another_command_may_have_made_is_no_answer() {
    for (command, text) in [
        ("test -f x && bun test", "Exit code 1\n1 fail"),
        ("bun test && git diff --quiet", "Exit code 1\n1 fail"),
        ("(bun test) && git diff --quiet", "Exit code 1\n1 fail"),
        (
            "(bun test) && git merge-base --is-ancestor a $(git rev-parse b)",
            "Exit code 1\n1 fail",
        ),
        ("x=$(bun test) && test -n \"$x\"", "Exit code 1\n1 fail"),
        ("set -e; bun test; git diff --quiet", "Exit code 1\n1 fail"),
        (
            "set -o pipefail; bun test | grep -q ok",
            "Exit code 1\n1 fail",
        ),
        ("pgrep bun; bun test", "Exit code 1\n1 fail"),
        ("grep -q ok log | bun test", "Exit code 1\n1 fail"),
        ("git diff --stat a b", "Exit code 1\nwhat"),
        ("git merge-base a b", "Exit code 1\nwhat"),
        ("grep -e q x.txt", "Exit code 1\nwhat"),
        ("grep -eq x.txt", "Exit code 1\nwhat"),
        ("devlab run -- pgrep x", "Exit code 1\nwhat"),
        (
            "cd /gone && test -f x",
            "Exit code 1\nbash: line 1: cd: /gone: No such file or directory",
        ),
        (
            "git merge-base --is-ancestor a b",
            "Exit code 128\nfatal: Not a valid object name a",
        ),
    ] {
        let (cls, _) = verdict(command, text);
        assert_ne!(cls, "answered-no", "{command}");
    }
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
