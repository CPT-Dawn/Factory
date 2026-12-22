//! `factory review --eval`: the same review, measured nowhere and held to no round or cap.

use std::fs;
use std::path::Path;

use crate::review::codex_only;
use crate::router::{CLEAN_REPORT, claude_writes, configure};
use crate::support::Sandbox;

/// A fake `codex` body that spends tokens and answers clean, on a stream stats reads as a session.
fn codex_spends() -> String {
    let stream = r#"{"type":"thread.started","thread_id":"t"}
{"type":"turn.completed","usage":{"input_tokens":1000,"cached_input_tokens":900,"output_tokens":20}}"#;
    format!(
        "out=\nwhile [ $# -gt 0 ]; do [ \"$1\" = -o ] && out=$2; shift; done\ncat > /dev/null\n\
         cat <<'STREAM'\n{stream}\nSTREAM\ncat > \"$out\" <<'REPORT'\n{CLEAN_REPORT}REPORT"
    )
}

/// What `factory stats` measures of all there is: the report's one line, the report, its JSON and
/// the session list.
fn measured(sandbox: &Sandbox) -> [String; 4] {
    let stats = |args: &[&str]| {
        let out = sandbox.factory(&[&["stats"], args].concat());
        assert_eq!(out.code, 0, "{args:?}: {out:?}");
        out.stdout
    };
    stats(&["collect"]);
    let window = ["report", "--since", "2020-01-01", "--until", "2100-01-01"];
    let line = stats(&window);
    let path = line.trim_end().rsplit(" → ").next().unwrap();
    let report = fs::read_to_string(path).unwrap();
    let json = stats(&[&window[..], &["--json"]].concat());
    [line, report, json, stats(&["sessions"])]
}

fn review(sandbox: &Sandbox, repo: &Path, args: &[&str]) {
    let out = sandbox.factory_in(repo, &[&["review"], args].concat());
    assert_eq!(out.code, 0, "{args:?}: {out:?}");
}

#[test]
fn an_eval_review_writes_its_report_and_event_and_stats_counts_it_nowhere() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    codex_only(&sandbox);
    sandbox.fake("codex", &codex_spends());
    review(&sandbox, &repo, &["--standalone", "main", "retro"]);
    let before = measured(&sandbox);
    assert!(before[0].contains("1 sessions, 1 reviews"), "{before:?}");

    review(&sandbox, &repo, &["--eval", "main", "eval-a"]);

    let events = sandbox.events("review");
    let event = events.last().unwrap();
    assert_eq!(event["label"], "eval-a", "{event}");
    assert_eq!(event["eval"], "true", "{event}");
    assert_eq!(event["outcome"], "ok", "{event}");
    assert_eq!(events[0].get("eval"), None, "{}", events[0]);
    let report = fs::read_to_string(event["report"].as_str().unwrap()).unwrap();
    assert!(report.ends_with("VERDICT: clean\n"), "{report}");
    let waited = sandbox.factory_in(&repo, &["wait", "review", "eval-a"]);
    assert_eq!(waited.code, 0, "{waited:?}");
    assert_eq!(measured(&sandbox), before);
}

#[test]
fn an_eval_review_on_claude_leaves_no_session_for_stats_to_read() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    configure(&sandbox, "[[review.backend]]\ncli = \"claude\"\n");
    sandbox.fake("claude", &claude_writes(CLEAN_REPORT));

    review(&sandbox, &repo, &["--standalone", "main", "retro"]);
    review(&sandbox, &repo, &["--eval", "main", "eval-a"]);

    let unsaved: Vec<bool> = sandbox
        .calls("claude")
        .iter()
        .map(|argv| argv.iter().any(|arg| arg == "--no-session-persistence"))
        .collect();
    assert_eq!(unsaved, [false, true]);
}

#[test]
fn an_eval_review_takes_no_round_and_no_cap() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    codex_only(&sandbox);
    sandbox.fake("codex", &codex_spends());

    let round = sandbox.factory_in(&repo, &["review", "--eval", "main", "t1-r1"]);
    assert_eq!(round.code, 2, "{round:?}");
    assert!(round.stderr.contains("--eval takes no round"), "{round:?}");

    // t1's round 2 reviewed this head to its cap, which refuses a standalone review of it.
    review(&sandbox, &repo, &["main", "t1-r1"]);
    fs::write(repo.join("b.txt"), "b\n").unwrap();
    sandbox.git(&repo, &["add", "."]);
    sandbox.git(&repo, &["commit", "-q", "-m", "fix: add b"]);
    review(&sandbox, &repo, &["main", "t1-r2"]);
    let standalone = sandbox.factory_in(&repo, &["review", "--standalone", "main", "retro"]);
    assert_eq!(standalone.code, 2, "{standalone:?}");

    review(&sandbox, &repo, &["--eval", "main", "eval-a"]);
    // Again: a label is no round to use up.
    review(&sandbox, &repo, &["--eval", "main", "eval-a"]);
    // And t1's own last review is still its to take.
    fs::write(repo.join("c.txt"), "c\n").unwrap();
    sandbox.git(&repo, &["add", "."]);
    sandbox.git(&repo, &["commit", "-q", "-m", "fix: add c"]);
    review(&sandbox, &repo, &["main", "t1-r2-light"]);
}
