//! `gantry review <base> <label> [spec] [prev]`: a Codex review over a prepared bundle.

use std::fs;

use serde_json::Value;

use crate::router::configure;
use crate::support::Sandbox;

/// Codex the one backend, so a test about Codex's review meets no agy pool on the way: an agy
/// whose usage can't be read is skipped with a line on stderr.
pub(crate) fn codex_only(sandbox: &Sandbox) {
    configure(sandbox, "[[review.backend]]\ncli = \"codex\"\n");
}

pub(crate) const CLEAN_REPORT: &str = r#"## Standards

Nothing hard.

## Findings ledger

```json
{"findings":[{"severity":"advisory","axis":"standards","tag":"mysterious-name","location":"a.txt:1","summary":"a is a vague name"}]}
```

FINDINGS: standards_hard=0 standards_judgement=1 spec_findings=0 spec_advisory=0 questions=0 fixed=0 still_present=0 tags=mysterious-name
VERDICT: clean
"#;

pub(crate) const FINDINGS_REPORT: &str = r#"## Spec

Two things.

## Findings ledger

```json
{"findings":[
  {"severity":"blocking","axis":"spec","tag":"partial-requirement","location":"a.txt:1","summary":"a holds no b"},
  {"severity":"advisory","axis":"standards","tag":"mysterious-name","location":"a.txt:1","summary":"a is a vague name"},
  {"severity":"question","axis":"spec","tag":"spec-conflict","location":"README.md:1","summary":"which title?"},
  {"severity":"blocking","axis":"standards","tag":"missing-test","location":"a.txt:1","summary":"nothing tests a"}
]}
```

FINDINGS: standards_hard=1 standards_judgement=1 spec_findings=1 spec_advisory=0 questions=1 fixed=0 still_present=0 tags=partial-requirement,mysterious-name,spec-conflict,missing-test
VERDICT: findings
"#;

/// A fake `codex` body that keeps the prompt it reads on stdin beside itself, as
/// `bin/codex.stdin`, and writes `report` as its final message, to the file after `-o`.
pub(crate) fn codex_writes(report: &str) -> String {
    format!(
        "out=\nwhile [ $# -gt 0 ]; do [ \"$1\" = -o ] && out=$2; shift; done\n\
         cat > \"$0.stdin\"\n\
         echo '{{\"type\":\"turn.completed\"}}'\n\
         cat > \"$out\" <<'REPORT'\n{report}REPORT"
    )
}

#[test]
fn a_clean_review_prints_one_line_naming_the_report_and_exits_0() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    codex_only(&sandbox);
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));

    let out = sandbox.gantry_in(&repo, &["review", "main", "t1-r1"]);

    assert_eq!(out.code, 0, "{out:?}");
    let report = sandbox.reviews().join("t1-r1.md");
    assert_eq!(
        out.stdout,
        format!(
            "review t1-r1: clean (0 blocking, 1 advisory, 0 question) → {}\n",
            report.display()
        )
    );
    assert_eq!(out.stderr, "");
    assert_eq!(fs::read_to_string(&report).unwrap(), CLEAN_REPORT);
}

#[test]
fn a_report_path_past_the_line_limit_is_shown_whole_so_a_shim_can_read_it() {
    let base = tempfile::Builder::new()
        .prefix("gantry-test-")
        .tempdir()
        .unwrap();
    let state = base
        .path()
        .join("s".repeat(60))
        .join("t".repeat(60))
        .join("u".repeat(60));
    let sandbox = Sandbox::new().env("GANTRY_STATE", &state);
    let repo = sandbox.repo();
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));

    let out = sandbox.gantry_in(&repo, &["review", "main", "t1-r1"]);

    assert_eq!(out.code, 0, "{out:?}");
    let report = state.join("reviews/repo/t1-r1.md");
    assert!(
        report.to_str().unwrap().len() > 200,
        "the test's path is long enough"
    );
    assert_eq!(
        out.stdout,
        format!(
            "review t1-r1: clean (0 blocking, 1 advisory, 0 question) → {}\n",
            report.display()
        )
    );
}

#[test]
fn blocking_findings_follow_the_line_and_exit_10() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    codex_only(&sandbox);
    sandbox.fake("codex", &codex_writes(FINDINGS_REPORT));

    let out = sandbox.gantry_in(&repo, &["review", "main", "t1-r1"]);

    assert_eq!(out.code, 10, "{out:?}");
    let report = sandbox.reviews().join("t1-r1.md");
    assert_eq!(
        out.stdout_lines(),
        vec![
            format!(
                "review t1-r1: findings (2 blocking, 1 advisory, 1 question) → {}",
                report.display()
            )
            .as_str(),
            "- [spec/partial-requirement] a.txt:1: a holds no b",
            "- [standards/missing-test] a.txt:1: nothing tests a",
        ]
    );
    assert_eq!(out.stderr, "");
}

#[test]
fn an_unknown_base_or_an_empty_diff_fails_with_exit_2_before_codex_starts() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));

    for (base, says) in [
        ("nope", "gantry: code-review: unknown ref: nope"),
        (
            "work",
            "gantry: code-review: no committed changes since work",
        ),
    ] {
        let out = sandbox.gantry_in(&repo, &["review", base, "t1-r1"]);

        assert_eq!(out.code, 2, "{base}: {out:?}");
        assert_eq!(out.stdout, "", "{base}");
        assert_eq!(out.stderr_lines().len(), 1, "{base}: {out:?}");
        assert!(out.stderr.starts_with(says), "{base}: {out:?}");
    }
    assert!(sandbox.calls("codex").is_empty());
}

#[test]
fn a_label_outside_letters_digits_underscore_and_dash_is_refused_with_exit_2() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();

    let out = sandbox.gantry_in(&repo, &["review", "main", "t1/r1"]);

    assert_eq!(out.code, 2, "{out:?}");
    assert_eq!(
        out.stderr,
        "gantry: code-review: label may only use letters, digits, _ and -, got: \"t1/r1\"\n"
    );
    assert!(sandbox.calls("codex").is_empty());
}

#[test]
fn the_tier_a_caller_names_lands_in_the_review_event_and_none_is_detected_from_the_diff() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));

    let tiered = sandbox.gantry_in(&repo, &["review", "--tier", "hard", "main", "t1-r1"]);
    let untiered = sandbox.gantry_in(&repo, &["review", "main", "t2-r1"]);

    assert_eq!(
        (tiered.code, untiered.code),
        (0, 0),
        "{tiered:?} {untiered:?}"
    );
    let events: Vec<Value> = sandbox
        .ledger_lines()
        .iter()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(events[0]["tier"], "hard", "{}", events[0]);
    assert_eq!(events[0]["tier_source"], "caller", "{}", events[0]);
    // The sandbox repo's diff is one line in a.txt, so with no tier it is trivial.
    assert_eq!(events[1]["tier"], "trivial", "{}", events[1]);
    assert_eq!(events[1]["tier_source"], "detected", "{}", events[1]);
}

#[test]
fn a_tier_outside_hard_standard_and_trivial_is_refused_with_exit_2() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();

    let out = sandbox.gantry_in(&repo, &["review", "--tier", "urgent", "main", "t1-r1"]);

    assert_eq!(out.code, 2, "{out:?}");
    assert_eq!(out.stdout, "");
    assert_eq!(out.stderr_lines().len(), 1, "{out:?}");
    assert!(out.stderr.contains("urgent"), "{out:?}");
    assert!(sandbox.calls("codex").is_empty());
}

#[test]
fn the_bundle_holds_commits_diff_spec_previous_review_standards_and_evidence() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    sandbox.git(&repo, &["checkout", "-q", "main"]);
    fs::write(
        repo.join("CODING_STANDARDS.md"),
        "# Standards\n\nName things well.\n",
    )
    .unwrap();
    sandbox.git(&repo, &["add", "."]);
    sandbox.git(&repo, &["commit", "-q", "-m", "docs: standards"]);
    sandbox.git(&repo, &["checkout", "-q", "work"]);
    sandbox.git(&repo, &["rebase", "-q", "main"]);
    fs::write(repo.join(".git/gantry-evidence.md"), "cargo test: pass\n").unwrap();
    let spec = sandbox.path("spec.md");
    fs::write(&spec, "# #5 Add a\n\nAdd a.txt.\n").unwrap();
    let previous = sandbox.path("t1-r1.md");
    fs::write(&previous, "a lacks a test\nVERDICT: findings\n").unwrap();
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));

    let out = sandbox.gantry_in(
        &repo,
        &[
            "review",
            "main",
            "t1-r2",
            spec.to_str().unwrap(),
            previous.to_str().unwrap(),
        ],
    );

    assert_eq!(out.code, 0, "{out:?}");
    let bundle_path = sandbox.reviews().join("t1-r2.bundle.md");
    let bundle = fs::read_to_string(&bundle_path).unwrap();
    for part in [
        "feat: add a",
        "a.txt | 1 +",
        "+++ b/a.txt",
        "Add a.txt.",
        "a lacks a test",
        "Name things well.",
        "cargo test: pass",
    ] {
        assert!(bundle.contains(part), "{part:?} missing from:\n{bundle}");
    }
    let prompt = fs::read_to_string(sandbox.reviews().join("t1-r2.prompt")).unwrap();
    assert!(prompt.starts_with("$code-review since main.\n"), "{prompt}");
    assert!(
        prompt.contains(&format!("whole input: {}", bundle_path.display())),
        "{prompt}"
    );
    assert_eq!(
        fs::read_to_string(sandbox.path("bin/codex.stdin")).unwrap(),
        prompt
    );
    let call = &sandbox.calls("codex")[0];
    assert_eq!(call[..4], ["exec", "--json", "-s", "read-only"], "{call:?}");
}

#[test]
fn an_issue_ref_as_the_spec_is_fetched_with_gh_and_saved_as_a_file() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));
    sandbox.fake("gh", "printf '# #12 Add a\\n\\nAdd a.txt, from gh.\\n'");

    for (n, spec) in ["#12", "12", "https://github.com/o/r/issues/12", "o/r#12"]
        .into_iter()
        .enumerate()
    {
        let label = format!("s{n}-r1");
        let out = sandbox.gantry_in(&repo, &["review", "main", &label, spec]);

        assert_eq!(out.code, 0, "{spec}: {out:?}");
        let saved = sandbox.reviews().join(format!("{label}.spec.md"));
        assert_eq!(
            fs::read_to_string(&saved).unwrap(),
            "# #12 Add a\n\nAdd a.txt, from gh.\n",
            "{spec}"
        );
        let bundle =
            fs::read_to_string(sandbox.reviews().join(format!("{label}.bundle.md"))).unwrap();
        assert!(bundle.contains("Add a.txt, from gh."), "{spec}: {bundle}");
        let prompt = fs::read_to_string(sandbox.reviews().join(format!("{label}.prompt"))).unwrap();
        assert!(
            prompt.contains(&format!("Spec: {}\n", saved.display())),
            "{spec}: {prompt}"
        );
    }
    // A URL goes to gh whole, and `owner/repo#n` as one, so an issue of another repo is
    // fetched from that repo.
    let template = r#"# #{{.number}} {{.title}}{{"\n\n"}}{{.body}}{{"\n"}}"#;
    let expected: Vec<Vec<&str>> = [
        "12",
        "12",
        "https://github.com/o/r/issues/12",
        "https://github.com/o/r/issues/12",
    ]
    .into_iter()
    .map(|issue| {
        vec![
            "issue",
            "view",
            issue,
            "--json",
            "number,title,body",
            "--template",
            template,
        ]
    })
    .collect();
    assert_eq!(sandbox.calls("gh"), expected);
}

#[test]
fn a_spec_gh_cannot_fetch_fails_with_exit_2_before_codex_starts() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));
    sandbox.fake(
        "gh",
        "echo 'GraphQL: Could not resolve to an issue' >&2; exit 1",
    );

    let out = sandbox.gantry_in(&repo, &["review", "main", "t1-r1", "#99"]);

    assert_eq!(out.code, 2, "{out:?}");
    assert_eq!(out.stderr_lines().len(), 1, "{out:?}");
    assert!(
        out.stderr.starts_with(
            "gantry: code-review: could not fetch spec #99 with gh: GraphQL: Could not resolve"
        ),
        "{out:?}"
    );
    assert!(sandbox.calls("codex").is_empty());
}

#[test]
fn a_timeout_kills_the_reviewers_whole_process_group_and_exits_124() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    // The one harness: its failure is the review's, with none after it to take the review.
    configure(&sandbox, "[[review.backend]]\ncli = \"codex\"\n");
    let child_pid = sandbox.path("child.pid");
    sandbox.fake(
        "codex",
        &format!("sleep 300 &\necho $! > '{}'\nwait", child_pid.display()),
    );

    let out = sandbox.gantry_in(&repo, &["review", "--timeout", "1", "main", "t1-r1"]);

    assert_eq!(out.code, 124, "{out:?}");
    assert_eq!(out.stdout, "");
    assert_eq!(out.stderr_lines().len(), 1, "{out:?}");
    assert!(
        out.stderr
            .starts_with("gantry: code-review: codex timed out after 1s"),
        "{out:?}"
    );
    let pid = fs::read_to_string(&child_pid).unwrap();
    let proc = std::path::PathBuf::from(format!("/proc/{}", pid.trim()));
    assert!(
        eventually(|| !is_alive(&proc)),
        "the fake reviewer's child {} outlived the timeout",
        pid.trim()
    );
}

/// A process is alive while its /proc entry exists and it isn't a zombie waiting to be reaped.
fn is_alive(proc: &std::path::Path) -> bool {
    fs::read_to_string(proc.join("stat")).is_ok_and(|stat| {
        stat.rsplit_once(") ")
            .is_some_and(|(_, rest)| !rest.starts_with('Z'))
    })
}

/// Whether `done` holds within a few seconds, checked as it changes.
fn eventually(done: impl Fn() -> bool) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        if done() {
            return true;
        }
        std::thread::yield_now();
    }
    done()
}

#[test]
fn each_run_logs_one_review_event_with_backend_model_round_outcome_and_counts() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    fs::create_dir(sandbox.path("home/.codex")).unwrap();
    fs::write(
        sandbox.path("home/.codex/config.toml"),
        "model = \"gpt-test\"\nmodel_reasoning_effort = \"medium\"\n\n[profiles.x]\nmodel = \"other\"\n",
    )
    .unwrap();
    // Only codex, so its model and effort are what its own config leaves.
    fs::create_dir_all(sandbox.path("config/gantry")).unwrap();
    fs::write(
        sandbox.path("config/gantry/config.toml"),
        "[[review.backend]]\ncli = \"codex\"\n",
    )
    .unwrap();
    sandbox.fake("codex", &codex_writes(FINDINGS_REPORT));

    let out = sandbox.gantry_in(&repo, &["review", "main", "t1-r1"]);

    assert_eq!(out.code, 10, "{out:?}");
    let lines = sandbox.ledger_lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    let event: Value = serde_json::from_str(&lines[0]).unwrap();
    let reviews = sandbox.reviews();
    for (key, expected) in [
        ("type", Value::from("review")),
        ("repo", Value::from("repo")),
        ("label", Value::from("t1-r1")),
        ("round", Value::from(1)),
        ("base", Value::from("main")),
        ("outcome", Value::from("ok")),
        ("verdict", Value::from("findings")),
        ("backend", Value::from("codex")),
        ("pool", Value::from("codex")),
        ("reviewer", Value::from("codex")),
        ("tier", Value::from("trivial")),
        ("tier_source", Value::from("detected")),
        ("model", Value::from("gpt-test")),
        ("effort", Value::from("medium")),
        ("blocking", Value::from(2)),
        ("advisory", Value::from(1)),
        ("question", Value::from(1)),
        ("standards_hard", Value::from(1)),
        (
            "tags",
            Value::from("partial-requirement,mysterious-name,spec-conflict,missing-test"),
        ),
        (
            "report",
            Value::from(reviews.join("t1-r1.md").to_str().unwrap()),
        ),
        (
            "stream",
            Value::from(reviews.join("t1-r1.jsonl").to_str().unwrap()),
        ),
    ] {
        assert_eq!(event[key], expected, "{key} in {event}");
    }
    assert!(event["duration_s"].is_u64(), "{event}");
    // The event names the build that ran the review, as `gantry --version` does.
    let version = sandbox.gantry(&["--version"]).stdout;
    let build = event["build"].as_str().unwrap();
    assert!(
        version.trim_end().ends_with(&format!("({build})")),
        "{build} in {version}"
    );
}

#[test]
fn a_failed_run_logs_its_event_with_outcome_error_and_the_reason() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    // The one harness: its failure is the review's, with none after it to take the review.
    configure(&sandbox, "[[review.backend]]\ncli = \"codex\"\n");
    sandbox.fake("codex", "echo 'stream so far'; exit 1");
    let previous = sandbox.path("t1-r1.md");
    fs::write(&previous, "a lacks a test\nVERDICT: findings\n").unwrap();

    let out = sandbox.gantry_in(
        &repo,
        &[
            "review",
            "main",
            "t1-r2",
            "none",
            previous.to_str().unwrap(),
        ],
    );

    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(out.stderr_lines().len(), 1, "{out:?}");
    assert!(
        out.stderr
            .starts_with("gantry: code-review: codex exited 1; see "),
        "{out:?}"
    );
    let lines = sandbox.ledger_lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    let event: Value = serde_json::from_str(&lines[0]).unwrap();
    assert_eq!(event["outcome"], "error", "{event}");
    assert_eq!(event["round"], 2, "{event}");
    assert!(
        event["reason"]
            .as_str()
            .unwrap()
            .starts_with("codex exited 1"),
        "{event}"
    );
    assert_eq!(event.get("verdict"), None, "{event}");
    let stream = fs::read_to_string(sandbox.reviews().join("t1-r2.jsonl")).unwrap();
    assert_eq!(stream, "stream so far\n");
}

#[test]
fn the_findings_ledger_is_kept_as_json_beside_the_report_and_json_output_names_it() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    sandbox.fake("codex", &codex_writes(FINDINGS_REPORT));

    let out = sandbox.gantry_in(&repo, &["review", "--json", "main", "t1-r1"]);

    assert_eq!(out.code, 10, "{out:?}");
    let reviews = sandbox.reviews();
    let shown: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(out.stdout.lines().count(), 1, "{out:?}");
    assert_eq!(shown["verdict"], "findings");
    assert_eq!(shown["blocking"], 2);
    assert_eq!(shown["report"], reviews.join("t1-r1.md").to_str().unwrap());
    let ledger_path = reviews.join("t1-r1.findings.json");
    assert_eq!(shown["findings"], ledger_path.to_str().unwrap());
    let ledger: Value = serde_json::from_str(&fs::read_to_string(&ledger_path).unwrap()).unwrap();
    assert_eq!(ledger["label"], "t1-r1");
    assert_eq!(ledger["round"], 1);
    assert_eq!(ledger["backend"], "codex");
    assert_eq!(ledger["verdict"], "findings");
    let findings = ledger["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 4, "{ledger}");
    assert_eq!(
        findings[3],
        serde_json::json!({"severity": "blocking", "axis": "standards", "tag": "missing-test",
            "location": "a.txt:1", "summary": "nothing tests a"})
    );
    let report = fs::read_to_string(reviews.join("t1-r1.md")).unwrap();
    assert!(report.contains("FINDINGS: standards_hard=1"), "{report}");
    assert!(report.ends_with("VERDICT: findings\n"), "{report}");
    for kept in ["bundle.md", "prompt", "jsonl"] {
        assert!(reviews.join(format!("t1-r1.{kept}")).is_file(), "{kept}");
    }
}

#[test]
fn a_report_without_a_ledger_is_read_by_its_findings_and_verdict_lines_and_exits_3() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    sandbox.fake(
        "codex",
        &codex_writes(
            "Prose only.\n\nFINDINGS: standards_hard=1 standards_judgement=2 spec_findings=1 spec_advisory=0 questions=1 tags=missing-test\nVERDICT: findings\n",
        ),
    );

    let out = sandbox.gantry_in(&repo, &["review", "--standalone", "main", "t1"]);

    // A precondition, as docs/review-shim.md has it: the ledger the next round reads is missing.
    assert_eq!(out.code, 3, "{out:?}");
    let report = sandbox.reviews().join("t1.md");
    assert_eq!(
        out.stdout_lines(),
        [
            format!(
                "review t1: findings (2 blocking, 2 advisory, 1 question) → {}",
                report.display()
            ),
            format!(
                "the report has no findings ledger: read its blocking findings in {}",
                report.display()
            ),
        ]
    );
}

#[test]
fn a_report_with_neither_ledger_nor_verdict_fails_with_exit_3_naming_it() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    // The one harness: its failure is the review's, with none after it to take the review.
    configure(&sandbox, "[[review.backend]]\ncli = \"codex\"\n");
    sandbox.fake("codex", &codex_writes("I looked around.\n"));

    let out = sandbox.gantry_in(&repo, &["review", "--standalone", "main", "t1"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(out.stderr_lines().len(), 1, "{out:?}");
    assert!(
        out.stderr.starts_with(
            "gantry: code-review: the report has no findings ledger and no VERDICT line: "
        ),
        "{out:?}"
    );
}

#[test]
fn a_rerun_under_the_same_label_does_not_read_the_last_runs_report() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    // The one harness: its failure is the review's, with none after it to take the review.
    configure(&sandbox, "[[review.backend]]\ncli = \"codex\"\n");
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));
    assert_eq!(
        sandbox
            .gantry_in(&repo, &["review", "--standalone", "main", "t1"])
            .code,
        0
    );
    sandbox.fake("codex", "exit 0");

    let out = sandbox.gantry_in(&repo, &["review", "--standalone", "main", "t1"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert!(
        out.stderr
            .starts_with("gantry: code-review: codex finished without a report ("),
        "{out:?}"
    );
    assert!(!sandbox.reviews().join("t1.findings.json").exists());
}

#[test]
fn a_run_that_fails_before_the_reviewer_starts_logs_no_report_or_stream() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    fs::create_dir(sandbox.path("home/.codex")).unwrap();
    fs::write(
        sandbox.path("home/.codex/config.toml"),
        "model = \"gpt-test\"\n",
    )
    .unwrap();
    fs::create_dir_all(sandbox.path("config/gantry")).unwrap();
    fs::write(
        sandbox.path("config/gantry/config.toml"),
        "[[review.backend]]\ncli = \"codex\"\n",
    )
    .unwrap();

    let out = sandbox.gantry_in(&repo, &["review", "--standalone", "nope", "t1"]);

    assert_eq!(out.code, 2, "{out:?}");
    let lines = sandbox.ledger_lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    let event: Value = serde_json::from_str(&lines[0]).unwrap();
    assert_eq!(event["outcome"], "error", "{event}");
    assert!(
        event["reason"]
            .as_str()
            .unwrap()
            .starts_with("unknown ref: nope"),
        "{event}"
    );
    for absent in [
        "backend", "pool", "reviewer", "model", "report", "stream", "findings", "verdict",
    ] {
        assert_eq!(event.get(absent), None, "{absent} in {event}");
    }
}

#[test]
fn an_event_that_cannot_be_logged_fails_the_run_in_one_line_naming_the_report() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));
    // The daemon must start, as it routes the review, but no append to the ledger lands.
    fs::create_dir_all(sandbox.ledger().parent().unwrap()).unwrap();
    std::os::unix::fs::symlink("/dev/full", sandbox.ledger()).unwrap();

    let out = sandbox.gantry_in(&repo, &["review", "--standalone", "main", "t1"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(out.stdout, "", "{out:?}");
    assert_eq!(out.stderr_lines().len(), 1, "{out:?}");
    let report = sandbox.reviews().join("t1.md");
    assert!(
        out.stderr.starts_with(&format!(
            "gantry: code-review: review t1: clean (0 blocking, 1 advisory, 0 question) → {}; but its event was not logged: ",
            report.display()
        )),
        "{out:?}"
    );
}

/// Reviews `work` as round 1 with a ledger of `report`, then commits `fix` (a file and its
/// text) and returns the round-2 run's output. The fake codex answers round 2 with `second`.
fn fix_round(
    sandbox: &Sandbox,
    repo: &std::path::Path,
    report: &str,
    second: &str,
) -> crate::support::Run {
    sandbox.fake("codex", &codex_writes(report));
    let first = sandbox.gantry_in(repo, &["review", "main", "t1-r1"]);
    assert!(first.code == 0 || first.code == 10, "{first:?}");
    fs::write(repo.join("b.txt"), "b\n").unwrap();
    sandbox.git(repo, &["add", "."]);
    sandbox.git(repo, &["commit", "-q", "-m", "fix: add b"]);
    sandbox.fake("codex", &codex_writes(second));
    let previous = sandbox.reviews().join("t1-r1.md");
    sandbox.gantry_in(
        repo,
        &[
            "review",
            "main",
            "t1-r2",
            "none",
            previous.to_str().unwrap(),
        ],
    )
}

#[test]
fn a_fix_round_bundles_only_the_diff_since_the_previous_reviews_head() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();

    let out = fix_round(&sandbox, &repo, FINDINGS_REPORT, FIXED_REPORT);

    assert_eq!(out.code, 0, "{out:?}");
    let round_one = fs::read_to_string(sandbox.reviews().join("t1-r1.bundle.md")).unwrap();
    let round_two = fs::read_to_string(sandbox.reviews().join("t1-r2.bundle.md")).unwrap();
    assert!(round_one.contains("+++ b/a.txt"), "{round_one}");
    assert!(round_two.contains("+++ b/b.txt"), "{round_two}");
    assert!(!round_two.contains("+++ b/a.txt"), "{round_two}");
    assert!(round_two.contains("fix: add b"), "{round_two}");
    assert!(!round_two.contains("feat: add a"), "{round_two}");
}

#[test]
fn a_fix_round_without_a_reviewed_head_reviews_the_whole_diff_and_says_so() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    codex_only(&sandbox);
    let previous = sandbox.path("t1-r1.md");
    fs::write(&previous, "a lacks a test\nVERDICT: findings\n").unwrap();
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));

    let out = sandbox.gantry_in(
        &repo,
        &[
            "review",
            "main",
            "t1-r2",
            "none",
            previous.to_str().unwrap(),
        ],
    );

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(
        out.stderr,
        format!(
            "gantry: no reviewed head for {} on this branch; round 2 reviews the whole diff\n",
            previous.display()
        )
    );
    let bundle = fs::read_to_string(sandbox.reviews().join("t1-r2.bundle.md")).unwrap();
    assert!(bundle.contains("+++ b/a.txt"), "{bundle}");
    assert!(bundle.contains("a lacks a test"), "{bundle}");
}

#[test]
fn a_fix_round_with_nothing_committed_since_the_previous_head_fails_with_exit_2() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    sandbox.fake("codex", &codex_writes(FINDINGS_REPORT));
    sandbox.gantry_in(&repo, &["review", "main", "t1-r1"]);
    let previous = sandbox.reviews().join("t1-r1.md");
    let calls = sandbox.calls("codex").len();

    let out = sandbox.gantry_in(
        &repo,
        &[
            "review",
            "main",
            "t1-r2",
            "none",
            previous.to_str().unwrap(),
        ],
    );

    assert_eq!(out.code, 2, "{out:?}");
    assert_eq!(out.stdout, "");
    assert!(
        out.stderr.starts_with(
            "gantry: code-review: no committed changes since the previous review's head "
        ),
        "{out:?}"
    );
    assert_eq!(sandbox.calls("codex").len(), calls);
}

#[test]
fn a_fix_rounds_bundle_carries_the_previous_open_findings_as_structured_input() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();

    let out = fix_round(&sandbox, &repo, FINDINGS_REPORT, FIXED_REPORT);

    assert_eq!(out.code, 0, "{out:?}");
    let bundle = fs::read_to_string(sandbox.reviews().join("t1-r2.bundle.md")).unwrap();
    let (_, tail) = bundle
        .split_once("## Previous findings")
        .unwrap_or_else(|| panic!("no Previous findings in:\n{bundle}"));
    let json = tail
        .split("```json\n")
        .nth(1)
        .unwrap()
        .split("```")
        .next()
        .unwrap();
    let carried: Value = serde_json::from_str(json).unwrap();
    let ids: Vec<&str> = carried["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|finding| finding["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["f1", "f2", "f3", "f4"]);
    assert_eq!(carried["findings"][3]["summary"], "nothing tests a");
    assert_eq!(carried["findings"][3]["severity"], "blocking");
    // The previous report itself stays above them, under its own heading.
    let (before, _) = bundle.split_once("## Previous findings").unwrap();
    assert!(
        before
            .split_once("## Previous review")
            .is_some_and(|(_, report)| report.contains("Two things.")),
        "{bundle}"
    );
}

/// Round 2 of `FINDINGS_REPORT` after a fix that settled all four of its findings.
const FIXED_REPORT: &str = r#"## Findings ledger

```json
{"findings":[
  {"id":"f1","status":"fixed","severity":"blocking","axis":"spec","tag":"partial-requirement","location":"a.txt:1","summary":"a holds no b"},
  {"id":"f2","status":"fixed","severity":"advisory","axis":"standards","tag":"mysterious-name","location":"a.txt:1","summary":"a is a vague name"},
  {"id":"f3","status":"fixed","severity":"question","axis":"spec","tag":"spec-conflict","location":"README.md:1","summary":"which title?"},
  {"id":"f4","status":"fixed","severity":"blocking","axis":"standards","tag":"missing-test","location":"a.txt:1","summary":"nothing tests a"}
]}
```

FINDINGS: standards_hard=0 standards_judgement=0 spec_findings=0 spec_advisory=0 questions=0 fixed=4 still_present=0 tags=
VERDICT: clean
"#;

/// Round 2 of `FINDINGS_REPORT` after a fix that added b.txt: f1 and f3 fixed, f2 and f4 still
/// there, and three new findings, two of them on lines the fix never touched.
const SECOND_REPORT: &str = r#"## Spec

Checked.

## Findings ledger

```json
{"findings":[
  {"id":"f1","status":"fixed","severity":"blocking","axis":"spec","tag":"partial-requirement","location":"a.txt:1","summary":"a holds no b"},
  {"id":"f2","status":"still_present","severity":"advisory","axis":"standards","tag":"mysterious-name","location":"a.txt:1","summary":"a is a vague name"},
  {"id":"f3","status":"fixed","severity":"question","axis":"spec","tag":"spec-conflict","location":"README.md:1","summary":"which title?"},
  {"id":"f4","status":"still_present","severity":"blocking","axis":"standards","tag":"missing-test","location":"a.txt:1","summary":"nothing tests a"},
  {"status":"new","severity":"blocking","axis":"spec","tag":"incorrect-behavior","location":"b.txt:1","summary":"b is wrong"},
  {"status":"new","severity":"blocking","axis":"spec","tag":"incorrect-behavior","location":"a.txt:1","summary":"a is wrong too"},
  {"severity":"advisory","axis":"standards","tag":"mysterious-name","location":"a.txt:5","summary":"a stays vague"}
]}
```

FINDINGS: standards_hard=1 standards_judgement=2 spec_findings=2 spec_advisory=0 questions=0 fixed=2 still_present=2 tags=x
VERDICT: findings
"#;

#[test]
fn a_fix_rounds_ledger_marks_each_old_finding_and_drops_new_ones_off_the_fix() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();

    let out = fix_round(&sandbox, &repo, FINDINGS_REPORT, SECOND_REPORT);

    assert_eq!(out.code, 10, "{out:?}");
    let report = sandbox.reviews().join("t1-r2.md");
    assert_eq!(
        out.stdout_lines(),
        vec![
            format!(
                "review t1-r2: findings (2 blocking, 1 advisory, 0 question; 2 fixed, 2 still present, 2 dropped) → {}",
                report.display()
            )
            .as_str(),
            "- [standards/missing-test] a.txt:1: nothing tests a",
            "- [spec/incorrect-behavior] b.txt:1: b is wrong",
        ]
    );
    let ledger: Value = serde_json::from_str(
        &fs::read_to_string(sandbox.reviews().join("t1-r2.findings.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(ledger["fixed"], 2);
    assert_eq!(ledger["still_present"], 2);
    assert_eq!(ledger["dropped"], 2);
    let status: Vec<(&str, &str)> = ledger["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["location"].as_str().unwrap(),
                f["status"].as_str().unwrap_or("new"),
            )
        })
        .collect();
    assert_eq!(
        status,
        [
            ("a.txt:1", "fixed"),
            ("a.txt:1", "still_present"),
            ("README.md:1", "fixed"),
            ("a.txt:1", "still_present"),
            ("b.txt:1", "new"),
        ]
    );
    let dropped: Vec<&str> = ledger["dropped_findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["summary"].as_str().unwrap())
        .collect();
    assert_eq!(dropped, ["a is wrong too", "a stays vague"]);
    // The ledger's head is the one round 3 would start from.
    let head = sandbox.git(&repo, &["rev-parse", "HEAD"]);
    assert_eq!(ledger["head"], head.trim());
    let first: Value = serde_json::from_str(
        &fs::read_to_string(sandbox.reviews().join("t1-r1.findings.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(ledger["from"], first["head"]);
}

#[test]
fn a_fix_rounds_event_carries_what_was_fixed_kept_dropped_and_disputed() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    fs::write(
        repo.join(".git/gantry-evidence.md"),
        "- f1 fixed: b.txt\n- f4 disputed: a.txt needs no test\n",
    )
    .unwrap();

    fix_round(&sandbox, &repo, FINDINGS_REPORT, SECOND_REPORT);

    let lines = sandbox.ledger_lines();
    let event: Value = serde_json::from_str(lines.last().unwrap()).unwrap();
    assert_eq!(event["label"], "t1-r2");
    assert_eq!(event["round"], 2);
    for (key, expected) in [
        ("fixed", 2),
        ("still_present", 2),
        ("dropped", 2),
        ("blocking", 2),
    ] {
        assert_eq!(event[key], expected, "{key} in {event}");
    }
    assert_eq!(event["disputed"], "f4");
    let first: Value = serde_json::from_str(&lines[0]).unwrap();
    assert_eq!(event["from"], first["head"], "{event}");
    assert_eq!(first["disputed"], Value::Null, "{first}");
}

#[test]
fn a_fix_round_keeps_an_old_finding_the_reviewer_left_unmarked_as_still_present() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();

    let out = fix_round(&sandbox, &repo, FINDINGS_REPORT, CLEAN_REPORT);

    // The reviewer marked none of the four old findings: nothing shows them fixed, so they
    // stay open as still present. Its one new finding is off the fix.
    assert_eq!(out.code, 10, "{out:?}");
    assert!(
        out.stdout.starts_with("review t1-r2: findings (2 blocking, 1 advisory, 1 question; 4 still present, 1 dropped) → "),
        "{out:?}"
    );
}

#[test]
fn a_fix_rounds_bundle_is_smaller_than_the_first_rounds() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    fs::write(repo.join("big.txt"), "line\n".repeat(400)).unwrap();
    sandbox.git(&repo, &["add", "."]);
    sandbox.git(&repo, &["commit", "-q", "-m", "feat: add a lot"]);

    fix_round(&sandbox, &repo, FINDINGS_REPORT, CLEAN_REPORT);

    let size = |label: &str| {
        fs::metadata(sandbox.reviews().join(format!("{label}.bundle.md")))
            .unwrap()
            .len()
    };
    assert!(
        size("t1-r2") < size("t1-r1"),
        "{} vs {}",
        size("t1-r2"),
        size("t1-r1")
    );
}

#[test]
fn a_fix_rounds_prompt_asks_for_each_old_finding_marked_and_new_ones_only_on_the_fix() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let first = sandbox.git(&repo, &["rev-parse", "--short=8", "HEAD"]);

    fix_round(&sandbox, &repo, FINDINGS_REPORT, FIXED_REPORT);

    let prompt = fs::read_to_string(sandbox.reviews().join("t1-r2.prompt")).unwrap();
    assert!(
        prompt.starts_with(&format!("$code-review since {}.\n", first.trim())),
        "{prompt}"
    );
    for part in [
        "still_present",
        "id",
        "only on a line the fix touched",
        "hard",
    ] {
        assert!(prompt.contains(part), "{part:?} missing from:\n{prompt}");
    }
    let first_round = fs::read_to_string(sandbox.reviews().join("t1-r1.prompt")).unwrap();
    assert!(!first_round.contains("still_present"), "{first_round}");
}

#[test]
fn a_later_round_without_a_previous_report_continues_from_the_round_before_it() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    sandbox.fake("codex", &codex_writes(FINDINGS_REPORT));
    sandbox.gantry_in(&repo, &["review", "main", "t1-r1"]);
    fs::write(repo.join("b.txt"), "b\n").unwrap();
    sandbox.git(&repo, &["add", "."]);
    sandbox.git(&repo, &["commit", "-q", "-m", "fix: add b"]);
    sandbox.fake("codex", &codex_writes(FIXED_REPORT));

    let out = sandbox.gantry_in(&repo, &["review", "main", "t1-r2", "none"]);

    assert_eq!(out.code, 0, "{out:?}");
    let bundle = fs::read_to_string(sandbox.reviews().join("t1-r2.bundle.md")).unwrap();
    assert!(bundle.contains("+++ b/b.txt"), "{bundle}");
    assert!(!bundle.contains("+++ b/a.txt"), "{bundle}");
    assert!(bundle.contains("## Previous findings"), "{bundle}");
    let ledger: Value = serde_json::from_str(
        &fs::read_to_string(sandbox.reviews().join("t1-r2.findings.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(ledger["fixed"], 4, "{ledger}");
    assert!(
        ledger["from"].as_str().is_some_and(|from| !from.is_empty()),
        "{ledger}"
    );
}

#[test]
fn a_later_round_whose_round_before_has_no_report_is_refused_naming_it_not_reviewed_fresh() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));

    let out = sandbox.gantry_in(&repo, &["review", "main", "t1-r2", "none"]);

    assert_eq!(out.code, 2, "{out:?}");
    assert_eq!(out.stdout, "", "{out:?}");
    assert_eq!(
        out.stderr,
        format!(
            "gantry: code-review: t1-r2 continues t1-r1, which has no report at {}: run t1-r1 first, or pass its report as the previous report\n",
            sandbox.reviews().join("t1-r1.md").display()
        )
    );
    assert!(sandbox.calls("codex").is_empty(), "{out:?}");
}

/// Runs `labels` in turn, each after a fix commit of its own (`<label>.txt`), the fake codex
/// answering each with `report`, and returns the last run's output.
fn rounds(
    sandbox: &Sandbox,
    repo: &std::path::Path,
    report: &str,
    labels: &[&[&str]],
) -> crate::support::Run {
    sandbox.fake("codex", &codex_writes(report));
    let mut last = None;
    for (at, args) in labels.iter().enumerate() {
        if at > 0 {
            fs::write(repo.join(format!("{}.txt", args[0])), "fix\n").unwrap();
            sandbox.git(repo, &["add", "."]);
            sandbox.git(
                repo,
                &["commit", "-q", "-m", &format!("fix: before {}", args[0])],
            );
        }
        let mut argv = vec!["review", "main", args[0], "none"];
        argv.extend_from_slice(&args[1..]);
        last = Some(sandbox.gantry_in(repo, &argv));
    }
    last.unwrap()
}

#[test]
fn round_3_without_escalation_is_refused_in_one_line_that_says_to_report_what_is_open() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();

    let out = rounds(
        &sandbox,
        &repo,
        FINDINGS_REPORT,
        &[&["t1-r1"], &["t1-r2"], &["t1-r3"]],
    );

    assert_eq!(out.code, 2, "{out:?}");
    assert_eq!(out.stdout, "", "{out:?}");
    assert_eq!(
        out.stderr,
        "gantry: code-review: t1-r3 is past the 2-round review cap: report what is still open as open in your final report (t1-r2-light may review a last fix; rounds 3 and 4 are an escalation's, with --escalation)\n"
    );
    assert_eq!(sandbox.calls("codex").len(), 2, "{out:?}");
    assert!(!sandbox.reviews().join("t1-r3.bundle.md").exists());
    assert!(sandbox.events("escalation").is_empty(), "{out:?}");
}

#[test]
fn an_escalations_round_3_continues_round_2s_ledger_and_round_5_is_refused() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();

    escalate(&sandbox, &repo, "t1");
    let third = rounds(
        &sandbox,
        &repo,
        FINDINGS_REPORT,
        &[&["t1-r1"], &["t1-r2"], &["t1-r3", "--escalation"]],
    );

    assert_eq!(third.code, 10, "{third:?}");
    let bundle = fs::read_to_string(sandbox.reviews().join("t1-r3.bundle.md")).unwrap();
    assert!(bundle.contains("+++ b/t1-r3.txt"), "{bundle}");
    assert!(!bundle.contains("+++ b/t1-r2.txt"), "{bundle}");
    assert!(bundle.contains("## Previous findings"), "{bundle}");
    assert!(
        bundle.contains(&sandbox.reviews().join("t1-r2.md").display().to_string()),
        "{bundle}"
    );
    let ledger: Value = serde_json::from_str(
        &fs::read_to_string(sandbox.reviews().join("t1-r3.findings.json")).unwrap(),
    )
    .unwrap();
    assert!(ledger.get("still_present").is_some(), "{ledger}");

    let fifth = sandbox.gantry_in(&repo, &["review", "main", "t1-r5", "none", "--escalation"]);
    assert_eq!(fifth.code, 2, "{fifth:?}");
    assert_eq!(
        fifth.stderr,
        "gantry: code-review: t1-r5 is past the review cap (2 rounds, 4 for an escalation): report what is still open as open in your final report\n"
    );
}

/// Logs the escalation event the lead lands when it re-dispatches `prefix`'s ticket.
fn escalate(sandbox: &Sandbox, repo: &std::path::Path, prefix: &str) {
    let out = sandbox.gantry_in(
        repo,
        &[
            "log",
            "escalation",
            "repo=repo",
            &format!("prefix={prefix}"),
        ],
    );
    assert_eq!(out.code, 0, "{out:?}");
}

/// The escalation events the ledger holds for `prefix`.
fn escalations(sandbox: &Sandbox, prefix: &str) -> Vec<Value> {
    sandbox
        .events("escalation")
        .into_iter()
        .filter(|event| event["prefix"] == prefix)
        .collect()
}

#[test]
fn an_escalations_round_3_logs_its_own_escalation_event_in_one_call() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    escalate(&sandbox, &repo, "t2");

    let out = rounds(
        &sandbox,
        &repo,
        FINDINGS_REPORT,
        &[&["t1-r1"], &["t1-r2"], &["t1-r3", "--escalation"]],
    );

    assert_eq!(out.code, 10, "{out:?}");
    assert_eq!(sandbox.calls("codex").len(), 3, "{out:?}");
    let logged = escalations(&sandbox, "t1");
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert_eq!(logged[0]["repo"], "repo", "{logged:?}");
    assert_eq!(logged[0]["ticket"], "t1", "{logged:?}");
    assert_eq!(logged[0]["label"], "t1-r3", "{logged:?}");
    // It lands before the round's own review event.
    let lines = sandbox.ledger_lines();
    let at = |kind: &str| {
        lines
            .iter()
            .position(|line| {
                line.contains(&format!("\"type\":\"{kind}\"")) && line.contains("t1-r3")
            })
            .unwrap_or_else(|| panic!("no {kind} event for t1-r3: {lines:?}"))
    };
    assert!(at("escalation") < at("review"), "{lines:?}");

    // Round 4 finds it and logs no second one.
    fs::write(repo.join("t1-r4.txt"), "fix\n").unwrap();
    sandbox.git(&repo, &["add", "."]);
    sandbox.git(&repo, &["commit", "-q", "-m", "fix: before t1-r4"]);
    let fourth = sandbox.gantry_in(&repo, &["review", "main", "t1-r4", "none", "--escalation"]);
    assert_eq!(fourth.code, 10, "{fourth:?}");
    assert_eq!(escalations(&sandbox, "t1").len(), 1);
}

#[test]
fn an_escalation_the_lead_logged_gets_no_second_event() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    escalate(&sandbox, &repo, "t1");

    let out = rounds(
        &sandbox,
        &repo,
        FINDINGS_REPORT,
        &[&["t1-r1"], &["t1-r2"], &["t1-r3", "--escalation"]],
    );

    assert_eq!(out.code, 10, "{out:?}");
    assert_eq!(escalations(&sandbox, "t1").len(), 1);
}

#[test]
fn an_escalation_no_backend_can_start_logs_no_escalation_event() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    rounds(&sandbox, &repo, FINDINGS_REPORT, &[&["t1-r1"], &["t1-r2"]]);
    // The one backend left fails its preflight: no reviewer starts round 3.
    fs::create_dir_all(sandbox.path("config/gantry")).unwrap();
    fs::write(
        sandbox.path("config/gantry/config.toml"),
        "[[review.backend]]\ncli = \"agy\"\n",
    )
    .unwrap();
    fs::write(repo.join("t1-r3.txt"), "fix\n").unwrap();
    sandbox.git(&repo, &["add", "."]);
    sandbox.git(&repo, &["commit", "-q", "-m", "fix: before t1-r3"]);

    let out = sandbox.gantry_in(&repo, &["review", "main", "t1-r3", "none", "--escalation"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert!(out.stderr.contains("no review backend can take"), "{out:?}");
    assert!(escalations(&sandbox, "t1").is_empty(), "{out:?}");
}

#[test]
fn escalation_is_refused_on_round_2s_light_review_even_once_escalated() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    escalate(&sandbox, &repo, "t1");

    let out = rounds(
        &sandbox,
        &repo,
        FINDINGS_REPORT,
        &[&["t1-r1"], &["t1-r2"], &["t1-r2-light", "--escalation"]],
    );

    assert_eq!(out.code, 2, "{out:?}");
    assert_eq!(
        out.stderr,
        "gantry: code-review: --escalation is for rounds 3 and 4 and the light review after round 4, not t1-r2-light\n"
    );
    assert_eq!(sandbox.calls("codex").len(), 2, "{out:?}");
}

#[test]
fn a_refused_escalation_logs_no_escalation_event() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();

    // Round 3 with no round 2 to continue is refused before the reviewer starts.
    let out = rounds(
        &sandbox,
        &repo,
        FINDINGS_REPORT,
        &[&["t1-r1"], &["t1-r3", "--escalation"]],
    );

    assert_eq!(out.code, 2, "{out:?}");
    assert!(escalations(&sandbox, "t1").is_empty(), "{out:?}");
    assert!(!sandbox.reviews().join("t1-r3.bundle.md").exists());
}

#[test]
fn a_label_with_no_round_is_refused_unless_the_review_is_standalone() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));

    for label in ["retro-lab-light2", "t434-r5-light-2", "t1-r02-light"] {
        let out = sandbox.gantry_in(&repo, &["review", "main", label]);
        assert_eq!(out.code, 2, "{out:?}");
        assert_eq!(
            out.stderr,
            format!(
                "gantry: code-review: {label} names no review round: label a ticket's review <prefix>-rN (<prefix>-rN-light after the last round), or pass --standalone for a review outside a ticket, such as a retro's\n"
            )
        );
    }
    assert!(sandbox.calls("codex").is_empty());

    let out = sandbox.gantry_in(&repo, &["review", "--standalone", "main", "retro-lab"]);
    assert_eq!(out.code, 0, "{out:?}");
}

#[test]
fn a_new_round_1_on_work_a_prefix_reviewed_to_its_cap_needs_a_follow_up_issue() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    rounds(&sandbox, &repo, FINDINGS_REPORT, &[&["t1-r1"], &["t1-r2"]]);
    let refused = |label: &str, out: &crate::support::Run| {
        assert_eq!(out.code, 2, "{out:?}");
        assert_eq!(out.stdout, "", "{out:?}");
        assert!(
            out.stderr
                .starts_with(&format!("gantry: code-review: {label}: ")),
            "{out:?}"
        );
        assert!(
            out.stderr.ends_with(
                ", and t1 has used its review cap: file a follow-up issue for what is still open and review its work with --follow-up #<issue>\n"
            ),
            "{out:?}"
        );
    };

    let same_head = sandbox.gantry_in(&repo, &["review", "main", "t1fix-r1", "none"]);
    refused("t1fix-r1", &same_head);
    let retro = sandbox.gantry_in(&repo, &["review", "--standalone", "main", "retro"]);
    refused("retro", &retro);
    // A commit that changes nothing is the same work.
    sandbox.git(
        &repo,
        &["commit", "-q", "--allow-empty", "-m", "chore: nothing"],
    );
    let empty_commit = sandbox.gantry_in(&repo, &["review", "main", "t1again-r1", "none"]);
    refused("t1again-r1", &empty_commit);
    // So is the same base under another name: the commit main names.
    let main = sandbox.git(&repo, &["rev-parse", "main"]);
    let base_sha = sandbox.gantry_in(&repo, &["review", main.trim(), "t1sha-r1", "none"]);
    refused("t1sha-r1", &base_sha);
    assert_eq!(sandbox.calls("codex").len(), 2);

    sandbox.fake(
        "gh",
        "printf '# #7 Follow up t1\\n\\nWhat t1 left open.\\n'",
    );
    let follow_up = sandbox.gantry_in(
        &repo,
        &["review", "main", "t1fix-r1", "none", "--follow-up", "#7"],
    );
    assert_eq!(follow_up.code, 10, "{follow_up:?}");
    let waited = sandbox.gantry_in(&repo, &["wait", "review", "t1fix-r1", "--json"]);
    let event: Value = serde_json::from_str(&waited.stdout).unwrap();
    assert_eq!(event["follow_up"], "7", "{event}");
}

#[test]
fn a_spec_review_runs_on_work_a_ticket_reviewed_to_its_cap() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    rounds(&sandbox, &repo, FINDINGS_REPORT, &[&["t1-r1"], &["t1-r2"]]);

    let spec = sandbox.gantry_in(&repo, &["review", "main", "spec-x-r1", "none"]);

    assert_eq!(spec.code, 10, "{spec:?}");
    assert!(sandbox.reviews().join("spec-x-r1.bundle.md").exists());
    // A ticket's new round 1 on the same work is still held to t1's cap.
    let ticket = sandbox.gantry_in(&repo, &["review", "main", "t1fix-r1", "none"]);
    assert_eq!(ticket.code, 2, "{ticket:?}");
}

#[test]
fn a_standalone_review_of_a_capped_prefixs_fix_is_refused_naming_its_escalation() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    rounds(&sandbox, &repo, FINDINGS_REPORT, &[&["t1-r1"], &["t1-r2"]]);
    let capped = sandbox.git(&repo, &["rev-parse", "--short=8", "HEAD"]);
    let capped = capped.trim();
    // The post-cap fix: new work, so not the same work the cap already refuses.
    fs::write(
        repo.join("fix.txt"),
        "fix
",
    )
    .unwrap();
    sandbox.git(&repo, &["add", "."]);
    sandbox.git(&repo, &["commit", "-q", "-m", "fix: after the cap"]);
    let refused = |out: &crate::support::Run, label: &str, how: &str| {
        assert_eq!(out.code, 2, "{out:?}");
        assert_eq!(out.stdout, "", "{out:?}");
        assert_eq!(
            out.stderr,
            format!(
                "gantry: code-review: {label}: {how}, and t1 has used its review cap: a standalone review is no round of t1's; rounds 3 and 4 need an escalation event for t1 in the ledger (gantry log escalation repo=repo prefix=t1) and --escalation, and without one, report what is still open as open in your final report\n"
            )
        );
    };

    let fixdiff = sandbox.gantry_in(&repo, &["review", "--standalone", capped, "t1-fixdiff"]);
    refused(&fixdiff, "t1-fixdiff", "its base is work t1-r2 reviewed");
    let check = sandbox.gantry_in(&repo, &["review", "--standalone", "main", "t1-check"]);
    refused(&check, "t1-check", "its branch holds work t1-r2 reviewed");
    let report = sandbox.reviews().join("t1-r2.md");
    let again = sandbox.gantry_in(
        &repo,
        &[
            "review",
            "--standalone",
            "HEAD",
            "t1-again",
            "none",
            &report.display().to_string(),
        ],
    );
    refused(&again, "t1-again", "its previous report is t1-r2's");
    // A copy of the report under another name is still t1-r2's, even when a later review
    // that is within its cap logged that very path.
    let copy = sandbox.reviews().join("last-review.md");
    fs::copy(&report, &copy).unwrap();
    let main = sandbox.git(&repo, &["rev-parse", "--short=8", "main"]);
    let logged = sandbox.gantry_in(
        &repo,
        &[
            "log",
            "review",
            "repo=repo",
            "label=t5-r1",
            "round=1",
            "base=main",
            &format!("head={}", main.trim()),
            &format!("report={}", copy.display()),
            "outcome=ok",
        ],
    );
    assert_eq!(logged.code, 0, "{logged:?}");
    let copied = sandbox.gantry_in(
        &repo,
        &[
            "review",
            "--standalone",
            "HEAD",
            "t1-copied",
            "none",
            &copy.display().to_string(),
        ],
    );
    refused(&copied, "t1-copied", "its previous report is t1-r2's");
    // Work stacked on the ticket branch's post-cap tip goes on from what t1 reviewed.
    sandbox.git(&repo, &["checkout", "-q", "-b", "stacked"]);
    fs::write(repo.join("stacked.txt"), "stacked\n").unwrap();
    sandbox.git(&repo, &["add", "."]);
    sandbox.git(&repo, &["commit", "-q", "-m", "fix: stacked"]);
    let stacked = sandbox.gantry_in(&repo, &["review", "--standalone", "work", "t1-stacked"]);
    refused(&stacked, "t1-stacked", "its base is work t1-r2 reviewed");
    // Rewriting the ticket branch drops the reviewed heads, not the branch's rounds.
    sandbox.git(&repo, &["checkout", "-q", "work"]);
    sandbox.git(&repo, &["reset", "-q", "--hard", "main"]);
    fs::write(repo.join("redo.txt"), "redo\n").unwrap();
    sandbox.git(&repo, &["add", "."]);
    sandbox.git(&repo, &["commit", "-q", "-m", "fix: redone"]);
    let redone = sandbox.gantry_in(&repo, &["review", "--standalone", "main", "t1-redone"]);
    refused(&redone, "t1-redone", "its branch holds work t1-r2 reviewed");
    assert_eq!(sandbox.calls("codex").len(), 2);

    // A branch no review has seen still runs standalone.
    sandbox.git(&repo, &["checkout", "-q", "-b", "fresh", "main"]);
    fs::write(repo.join("fresh.txt"), "fresh\n").unwrap();
    sandbox.git(&repo, &["add", "."]);
    sandbox.git(&repo, &["commit", "-q", "-m", "feat: fresh"]);
    let fresh = sandbox.gantry_in(&repo, &["review", "--standalone", "main", "fresh-check"]);
    assert_eq!(fresh.code, 10, "{fresh:?}");
    assert_eq!(sandbox.calls("codex").len(), 3);
    // Once git has lost a capped prefix's heads, its branch's name still ties the work to it.
    for label in ["t7-r1", "t7-r2"] {
        let logged = sandbox.gantry_in(
            &repo,
            &[
                "log",
                "review",
                "repo=repo",
                &format!("label={label}"),
                "base=main",
                "head=deadbeef",
                "branch=fresh",
                "outcome=ok",
            ],
        );
        assert_eq!(logged.code, 0, "{logged:?}");
    }
    let lost = sandbox.gantry_in(&repo, &["review", "--standalone", "main", "fresh-again"]);
    assert_eq!(lost.code, 2, "{lost:?}");
    assert!(
        lost.stderr.contains(
            "fresh-again: its branch holds work t7-r2 reviewed, and t7 has used its review cap"
        ),
        "{lost:?}"
    );
}

#[test]
fn an_event_from_before_base_commit_reads_its_base_as_the_commit_it_names() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));
    let head = sandbox.git(&repo, &["rev-parse", "--short=8", "HEAD"]);
    let logged = sandbox.gantry_in(
        &repo,
        &[
            "log",
            "review",
            "repo=repo",
            "label=old-r2",
            "round=2",
            "base=main",
            &format!("head={}", head.trim()),
            "outcome=ok",
        ],
    );
    assert_eq!(logged.code, 0, "{logged:?}");
    sandbox.git(
        &repo,
        &["commit", "-q", "--allow-empty", "-m", "chore: nothing"],
    );
    let main = sandbox.git(&repo, &["rev-parse", "main"]);

    let out = sandbox.gantry_in(&repo, &["review", main.trim(), "old2-r1", "none"]);

    assert_eq!(out.code, 2, "{out:?}");
    assert!(
        out.stderr
            .contains("was reviewed as old-r2, and old has used its review cap"),
        "{out:?}"
    );
    assert!(sandbox.calls("codex").is_empty());
}

/// The git on the test's own PATH, outside the sandbox.
fn real_git() -> std::path::PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").expect("PATH"))
        .map(|dir| dir.join("git"))
        .find(|path| path.is_file())
        .expect("git on PATH")
}

#[test]
fn a_capped_patch_moved_onto_another_base_is_the_same_work() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    rounds(&sandbox, &repo, FINDINGS_REPORT, &[&["t1-r1"], &["t1-r2"]]);
    sandbox.git(&repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("b.txt"), "b\n").unwrap();
    sandbox.git(&repo, &["add", "."]);
    sandbox.git(&repo, &["commit", "-q", "-m", "feat: add b"]);
    sandbox.git(&repo, &["checkout", "-q", "work"]);
    sandbox.git(&repo, &["rebase", "-q", "main"]);

    let rebased = sandbox.gantry_in(&repo, &["review", "main", "t1re-r1", "none"]);

    assert_eq!(rebased.code, 2, "{rebased:?}");
    assert!(
        rebased
            .stderr
            .contains("was reviewed as t1-r2, and t1 has used its review cap"),
        "{rebased:?}"
    );
    // A patch that changes more than the capped one did is new work.
    fs::write(repo.join("c.txt"), "c\n").unwrap();
    sandbox.git(&repo, &["add", "."]);
    sandbox.git(&repo, &["commit", "-q", "-m", "feat: add c"]);
    let grown = sandbox.gantry_in(&repo, &["review", "main", "t1more-r1", "none"]);
    assert_eq!(grown.code, 10, "{grown:?}");
    assert_eq!(sandbox.calls("codex").len(), 3);
}

#[test]
fn a_capped_binary_patch_is_told_from_another_replacement_of_the_file() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    sandbox.git(&repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("logo.png"), b"\x89PNG\0old\0").unwrap();
    sandbox.git(&repo, &["add", "."]);
    sandbox.git(&repo, &["commit", "-q", "-m", "feat: add a logo"]);
    sandbox.git(&repo, &["checkout", "-q", "work"]);
    sandbox.git(&repo, &["rebase", "-q", "main"]);
    fs::write(repo.join("logo.png"), b"\x89PNG\0first\0").unwrap();
    sandbox.git(&repo, &["add", "."]);
    sandbox.git(&repo, &["commit", "-q", "-m", "feat: a first logo"]);
    rounds(&sandbox, &repo, FINDINGS_REPORT, &[&["t1-r1"], &["t1-r2"]]);
    sandbox.git(&repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("b.txt"), "b\n").unwrap();
    sandbox.git(&repo, &["add", "."]);
    sandbox.git(&repo, &["commit", "-q", "-m", "feat: add b"]);
    sandbox.git(&repo, &["checkout", "-q", "-b", "other", "main"]);
    for (file, text) in [("a.txt", "a\n"), ("t1-r2.txt", "fix\n")] {
        fs::write(repo.join(file), text).unwrap();
    }
    fs::write(repo.join("logo.png"), b"\x89PNG\0second\0").unwrap();
    sandbox.git(&repo, &["add", "."]);
    sandbox.git(&repo, &["commit", "-q", "-m", "feat: a second logo"]);

    let other = sandbox.gantry_in(&repo, &["review", "main", "t2-r1", "none"]);
    assert_eq!(other.code, 10, "{other:?}");

    sandbox.git(&repo, &["checkout", "-q", "work"]);
    sandbox.git(&repo, &["rebase", "-q", "main"]);
    let rebased = sandbox.gantry_in(&repo, &["review", "main", "t1re-r1", "none"]);
    assert_eq!(rebased.code, 2, "{rebased:?}");
}

#[test]
fn a_follow_up_is_never_the_issue_an_older_capped_event_saved_as_its_spec() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));
    sandbox.fake(
        "gh",
        r#"case "$3 $5" in
  *12" url") echo https://github.com/o/r/issues/12 ;;
  *12" "*) printf '# #12 Add a\n\nAdd a.txt.\n' ;;
  *) echo https://github.com/o/r/issues/13 ;;
esac"#,
    );
    let saved = sandbox.path("t1-r2.spec.md");
    fs::write(&saved, "# #12 Add a\n\nAdd a.txt.\n").unwrap();
    let head = sandbox.git(&repo, &["rev-parse", "--short=8", "HEAD"]);
    let logged = sandbox.gantry_in(
        &repo,
        &[
            "log",
            "review",
            "repo=repo",
            "label=t1-r2",
            "round=2",
            "base=main",
            &format!("head={}", head.trim()),
            &format!("spec={}", saved.display()),
            "outcome=ok",
        ],
    );
    assert_eq!(logged.code, 0, "{logged:?}");

    let reused = sandbox.gantry_in(
        &repo,
        &[
            "review",
            "main",
            "t1fix-r1",
            "none",
            "--follow-up",
            "o/r#12",
        ],
    );

    assert_eq!(reused.code, 2, "{reused:?}");
    assert_eq!(
        reused.stderr,
        "gantry: code-review: --follow-up names the new issue filed for what is still open, not the ticket t1 reviewed (o/r#12)\n"
    );
    let new = sandbox.gantry_in(
        &repo,
        &["review", "main", "t1fix-r1", "none", "--follow-up", "#13"],
    );
    assert_eq!(new.code, 0, "{new:?}");
}

#[test]
fn a_follow_up_is_never_another_repos_issue_an_older_capped_event_saved_as_its_spec() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));
    // The saved heading names #12 of another repo; this repo's own #12 is another issue.
    sandbox.fake(
        "gh",
        r#"case "$3 $5" in
  "https://github.com/other/repo/issues/12 url") echo https://github.com/other/repo/issues/12 ;;
  "https://github.com/other/repo/issues/12 "*) printf '# #12 Add a\n\nAdd a.txt.\n' ;;
  "12 url") echo https://github.com/o/r/issues/12 ;;
  "12 "*) printf '# #12 Fix b\n\nFix b.txt.\n' ;;
  *) echo "no issue $3" >&2; exit 1 ;;
esac"#,
    );
    let saved = sandbox.path("t1-r2.spec.md");
    fs::write(&saved, "# #12 Add a\n\nAdd a.txt.\n").unwrap();
    let head = sandbox.git(&repo, &["rev-parse", "--short=8", "HEAD"]);
    let logged = sandbox.gantry_in(
        &repo,
        &[
            "log",
            "review",
            "repo=repo",
            "label=t1-r2",
            "round=2",
            "base=main",
            &format!("head={}", head.trim()),
            &format!("spec={}", saved.display()),
            "outcome=ok",
        ],
    );
    assert_eq!(logged.code, 0, "{logged:?}");

    let reused = sandbox.gantry_in(
        &repo,
        &[
            "review",
            "main",
            "t1fix-r1",
            "none",
            "--follow-up",
            "other/repo#12",
        ],
    );

    assert_eq!(reused.code, 2, "{reused:?}");
    assert_eq!(
        reused.stderr,
        "gantry: code-review: --follow-up names the new issue filed for what is still open, not the ticket t1 reviewed (other/repo#12)\n"
    );
    assert!(sandbox.calls("codex").is_empty());
    let local = sandbox.gantry_in(
        &repo,
        &["review", "main", "t1fix-r1", "none", "--follow-up", "#12"],
    );
    assert_eq!(local.code, 0, "{local:?}");
}

#[test]
fn a_past_base_git_cannot_look_up_refuses_the_fresh_round() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let main = sandbox.git(&repo, &["rev-parse", "--short=8", "main"]);
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));
    let logged = sandbox.gantry_in(
        &repo,
        &[
            "log",
            "review",
            "repo=repo",
            "label=old-r2",
            "round=2",
            "base=gone",
            &format!("head={}", main.trim()),
            "outcome=ok",
        ],
    );
    assert_eq!(logged.code, 0, "{logged:?}");
    sandbox.fake(
        "git",
        &format!(
            "case \"$*\" in *gone*) echo 'fatal: timed out' >&2; exit 128 ;; esac\nexec '{}' \"$@\"",
            real_git().display()
        ),
    );

    let out = sandbox.gantry_in(&repo, &["review", "main", "t2-r1", "none"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert!(
        out.stderr
            .contains("t2-r1: cannot tell whether old-r2 reviewed this work: "),
        "{out:?}"
    );
    assert!(out.stderr.contains("fatal: timed out"), "{out:?}");
    assert!(sandbox.calls("codex").is_empty());
}

/// The follow-up check looks past reviews up the same way, and says so when git fails it.
#[test]
fn a_past_base_git_cannot_look_up_refuses_the_follow_up_with_a_next_step() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let main = sandbox.git(&repo, &["rev-parse", "--short=8", "main"]);
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));
    sandbox.fake(
        "gh",
        r#"case "$*" in
  *--jq*) case "$3" in *12) echo https://github.com/o/r/issues/12 ;; *) echo https://github.com/o/r/issues/13 ;; esac ;;
  *) printf '# #13 Fix a\n\nFix a.txt.\n' ;;
esac"#,
    );
    let logged = sandbox.gantry_in(
        &repo,
        &[
            "log",
            "review",
            "repo=repo",
            "label=old-r2",
            "round=2",
            "base=gone",
            "spec_issue=#12",
            &format!("head={}", main.trim()),
            "outcome=ok",
        ],
    );
    assert_eq!(logged.code, 0, "{logged:?}");
    sandbox.fake(
        "git",
        &format!(
            "case \"$*\" in *gone*) echo 'fatal: timed out' >&2; exit 128 ;; esac\nexec '{}' \"$@\"",
            real_git().display()
        ),
    );

    let out = sandbox.gantry_in(
        &repo,
        &["review", "main", "t2-r1", "none", "--follow-up", "#13"],
    );

    assert_eq!(out.code, 3, "{out:?}");
    assert!(
        out.stderr
            .contains("t2-r1: cannot tell whether old-r2 reviewed this work: "),
        "{out:?}"
    );
    assert!(out.stderr.contains("fatal: timed out"), "{out:?}");
    assert!(
        out.stderr
            .trim_end()
            .ends_with("; run the review again once git answers"),
        "{out:?}"
    );
    assert!(sandbox.calls("codex").is_empty());
}

#[test]
fn a_follow_up_is_never_the_issue_the_capped_rounds_reviewed() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    sandbox.fake("codex", &codex_writes(FINDINGS_REPORT));
    sandbox.fake(
        "gh",
        r#"case "$*" in
  *--jq*) case "$3" in *12) echo https://github.com/o/r/issues/12 ;; *) echo https://github.com/o/r/issues/13 ;; esac ;;
  *) printf '# #12 Add a\n\nAdd a.txt.\n' ;;
esac"#,
    );
    for label in ["t1-r1", "t1-r2"] {
        if label == "t1-r2" {
            fs::write(repo.join("fix.txt"), "fix\n").unwrap();
            sandbox.git(&repo, &["add", "."]);
            sandbox.git(&repo, &["commit", "-q", "-m", "fix: before t1-r2"]);
        }
        let out = sandbox.gantry_in(&repo, &["review", "main", label, "#12"]);
        assert_eq!(out.code, 10, "{out:?}");
    }

    let reused = sandbox.gantry_in(
        &repo,
        &[
            "review",
            "main",
            "t1fix-r1",
            "none",
            "--follow-up",
            "o/r#12",
        ],
    );

    assert_eq!(reused.code, 2, "{reused:?}");
    assert_eq!(
        reused.stderr,
        "gantry: code-review: --follow-up names the new issue filed for what is still open, not the ticket t1 reviewed (o/r#12)\n"
    );
    assert_eq!(sandbox.calls("codex").len(), 2);
    let new = sandbox.gantry_in(
        &repo,
        &["review", "main", "t1fix-r1", "none", "--follow-up", "#13"],
    );
    assert_eq!(new.code, 10, "{new:?}");
    // Nor is the issue a capped follow-up reviewed.
    fs::write(repo.join("fix2.txt"), "fix\n").unwrap();
    sandbox.git(&repo, &["add", "."]);
    sandbox.git(&repo, &["commit", "-q", "-m", "fix: before t1fix-r2"]);
    let fix_r2 = sandbox.gantry_in(&repo, &["review", "main", "t1fix-r2", "none"]);
    assert_eq!(fix_r2.code, 10, "{fix_r2:?}");
    let again = sandbox.gantry_in(
        &repo,
        &["review", "main", "t1again-r1", "none", "--follow-up", "#13"],
    );
    assert_eq!(again.code, 2, "{again:?}");
    assert!(
        again.stderr.contains("not the ticket t1fix reviewed (#13)"),
        "{again:?}"
    );
}

#[test]
fn a_follow_up_gh_cannot_fetch_or_that_is_the_spec_is_refused() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));
    sandbox.fake(
        "gh",
        "echo 'GraphQL: Could not resolve to an issue' >&2; exit 1",
    );

    let missing = sandbox.gantry_in(
        &repo,
        &["review", "main", "t1-r1", "none", "--follow-up", "#99"],
    );
    assert_eq!(missing.code, 2, "{missing:?}");
    assert!(
        missing.stderr.starts_with(
            "gantry: code-review: could not fetch follow-up issue #99 with gh: GraphQL: Could not resolve"
        ),
        "{missing:?}"
    );
    // Issue 12 of this repo, under two spellings, is the same issue, whatever its body
    // reads from one fetch to the next: one URL.
    sandbox.fake(
        "gh",
        r#"case "$*" in
  *--jq*) case "$3" in *12) echo https://github.com/o/r/issues/12 ;; *) echo https://github.com/o/r/issues/13 ;; esac ;;
  *) printf '# #12 Add a\n\nAdd a.txt, fetch %s.\n' "$$" ;;
esac"#,
    );
    let spec = sandbox.gantry_in(
        &repo,
        &["review", "main", "t1-r1", "#12", "--follow-up", "o/r#12"],
    );
    assert_eq!(spec.code, 2, "{spec:?}");
    assert_eq!(
        spec.stderr,
        "gantry: code-review: --follow-up names the new issue filed for what is still open, not the ticket under review (o/r#12)\n"
    );
    let junk = sandbox.gantry_in(
        &repo,
        &["review", "main", "t1-r1", "none", "--follow-up", "soon"],
    );
    assert_eq!(junk.code, 2, "{junk:?}");
    assert_eq!(
        junk.stderr,
        "gantry: code-review: --follow-up names an issue (#12, 12, owner/repo#12 or an issue URL), got: soon\n"
    );
    assert!(sandbox.calls("codex").is_empty());
    // A spec gh cannot fetch says what to check.
    sandbox.fake(
        "gh",
        r#"case "$3" in *12) echo 'GraphQL: Could not resolve to an issue' >&2; exit 1 ;; *) echo https://github.com/o/r/issues/13 ;; esac"#,
    );
    let lost_spec = sandbox.gantry_in(
        &repo,
        &["review", "main", "t1-r1", "#12", "--follow-up", "#13"],
    );
    assert_eq!(lost_spec.code, 2, "{lost_spec:?}");
    assert_eq!(
        lost_spec.stderr,
        "gantry: code-review: could not fetch the spec's issue 12 with gh: GraphQL: Could not resolve to an issue; check gh auth status and the spec's issue ref, then run the review again\n"
    );
    sandbox.fake(
        "gh",
        r#"case "$*" in
  *--jq*) case "$3" in *12) echo https://github.com/o/r/issues/12 ;; *) echo https://github.com/o/r/issues/13 ;; esac ;;
  *) printf '# #12 Add a\n\nAdd a.txt.\n' ;;
esac"#,
    );
    // Another issue is a follow-up.
    let other = sandbox.gantry_in(
        &repo,
        &["review", "main", "t1-r1", "#12", "--follow-up", "#13"],
    );
    assert_eq!(other.code, 0, "{other:?}");
}

#[test]
fn escalation_is_refused_on_rounds_1_and_2() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();

    let out = sandbox.gantry_in(&repo, &["review", "main", "t1-r1", "none", "--escalation"]);

    assert_eq!(out.code, 2, "{out:?}");
    assert_eq!(
        out.stderr,
        "gantry: code-review: --escalation is for rounds 3 and 4, not t1-r1\n"
    );
}

#[test]
fn the_light_review_after_round_2_reviews_only_the_last_fix_and_runs_once() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();

    let light = rounds(
        &sandbox,
        &repo,
        FINDINGS_REPORT,
        &[&["t1-r1"], &["t1-r2"], &["t1-r2-light"]],
    );

    assert_eq!(light.code, 10, "{light:?}");
    let bundle = fs::read_to_string(sandbox.reviews().join("t1-r2-light.bundle.md")).unwrap();
    assert!(bundle.contains("+++ b/t1-r2-light.txt"), "{bundle}");
    assert!(!bundle.contains("+++ b/t1-r2.txt"), "{bundle}");
    assert!(bundle.contains("## Previous findings"), "{bundle}");
    let event: Value = serde_json::from_str(sandbox.ledger_lines().last().unwrap()).unwrap();
    assert_eq!(event["label"], "t1-r2-light", "{event}");
    assert_eq!(event["round"], 3, "{event}");

    let again = sandbox.gantry_in(&repo, &["review", "main", "t1-r2-light", "none"]);
    assert_eq!(again.code, 2, "{again:?}");
    assert_eq!(
        again.stderr,
        "gantry: code-review: t1-r2-light has run, and the light review is the last: report what is still open as open in your final report\n"
    );
    assert_eq!(sandbox.calls("codex").len(), 3, "{again:?}");
}

#[test]
fn a_light_review_after_any_round_but_the_last_is_refused() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();

    let out = sandbox.gantry_in(&repo, &["review", "main", "t1-r1-light", "none"]);

    assert_eq!(out.code, 2, "{out:?}");
    assert_eq!(
        out.stderr,
        "gantry: code-review: t1-r1-light: a light review follows the last round, t1-r2 or an escalation's t1-r4\n"
    );
}

#[test]
fn a_round_on_a_new_branch_reviews_the_whole_diff_but_still_marks_the_round_befores_findings() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    rounds(&sandbox, &repo, FINDINGS_REPORT, &[&["t1-r1"], &["t1-r2"]]);
    // The escalation starts over on a branch of its own: round 2's head is not on it.
    sandbox.git(&repo, &["checkout", "-q", "-b", "again", "main"]);
    fs::write(repo.join("c.txt"), "c\n").unwrap();
    sandbox.git(&repo, &["add", "."]);
    sandbox.git(&repo, &["commit", "-q", "-m", "feat: add c"]);
    sandbox.fake("codex", &codex_writes(SECOND_REPORT));
    escalate(&sandbox, &repo, "t1");

    let out = sandbox.gantry_in(&repo, &["review", "main", "t1-r3", "none", "--escalation"]);

    assert_eq!(out.code, 10, "{out:?}");
    assert!(
        out.stderr.contains("round 3 reviews the whole diff"),
        "{out:?}"
    );
    let bundle = fs::read_to_string(sandbox.reviews().join("t1-r3.bundle.md")).unwrap();
    assert!(bundle.contains("+++ b/c.txt"), "{bundle}");
    assert!(bundle.contains("## Previous findings"), "{bundle}");
    let ledger: Value = serde_json::from_str(
        &fs::read_to_string(sandbox.reviews().join("t1-r3.findings.json")).unwrap(),
    )
    .unwrap();
    // Round 2's five open findings: SECOND_REPORT fixes f1 and f3, keeps f2 and f4, and leaves
    // f5 unmarked, which stays open.
    assert_eq!(ledger["fixed"], 2, "{ledger}");
    assert_eq!(ledger["still_present"], 3, "{ledger}");
}

#[test]
fn a_commit_made_while_the_review_is_prepared_is_left_for_the_next_round() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    codex_only(&sandbox);
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));
    // The spec is fetched after the diff is taken.
    sandbox.fake(
        "gh",
        "echo late > late.txt\n\
         git add late.txt\n\
         git -c user.name=t -c user.email=test@example.invalid commit -q -m 'feat: too late'\n\
         printf '# #12 Add a\\n'",
    );
    let head = sandbox.git(&repo, &["rev-parse", "HEAD"]).trim().to_owned();

    let out = sandbox.gantry_in(&repo, &["review", "main", "t1-r1", "#12"]);

    assert_eq!(out.code, 0, "{out:?}");
    let now = sandbox.git(&repo, &["rev-parse", "HEAD"]);
    assert_ne!(now.trim(), head, "gh committed");
    let read = |name: &str| fs::read_to_string(sandbox.reviews().join(name)).unwrap();
    let ledger: Value = serde_json::from_str(&read("t1-r1.findings.json")).unwrap();
    assert_eq!(ledger["head"], head.as_str(), "{ledger}");
    let event = sandbox.events("review").remove(0);
    assert_eq!(event["head"], &head[..8], "{event}");
    let bundle = read("t1-r1.bundle.md");
    assert!(bundle.contains("feat: add a"), "{bundle}");
    for late in ["late.txt", "too late"] {
        assert!(!bundle.contains(late), "{late}: {bundle}");
    }
}

#[test]
fn a_fix_round_keeps_a_finding_on_a_file_with_a_non_ascii_name_whatever_gits_prefixes() {
    for setting in [None, Some("diff.noprefix"), Some("diff.mnemonicPrefix")] {
        let sandbox = Sandbox::new();
        let repo = sandbox.repo();
        codex_only(&sandbox);
        if let Some(setting) = setting {
            sandbox.git(&repo, &["config", setting, "true"]);
        }
        sandbox.fake("codex", &codex_writes(FINDINGS_REPORT));
        let first = sandbox.gantry_in(&repo, &["review", "main", "t1-r1"]);
        assert_eq!(first.code, 10, "{setting:?}: {first:?}");
        fs::create_dir(repo.join("docs")).unwrap();
        fs::write(repo.join("docs/café.md"), "un café\n").unwrap();
        sandbox.git(&repo, &["add", "."]);
        sandbox.git(&repo, &["commit", "-q", "-m", "fix: say it"]);
        let found = r#",
  {"status":"new","severity":"advisory","axis":"standards","tag":"mysterious-name","location":"docs/café.md:1","summary":"which café?"}
]}"#;
        sandbox.fake("codex", &codex_writes(&FIXED_REPORT.replace("\n]}", found)));

        let out = sandbox.gantry_in(&repo, &["review", "main", "t1-r2"]);

        assert_eq!(out.code, 0, "{setting:?}: {out:?}");
        assert!(
            out.stdout.starts_with(
                "review t1-r2: clean (0 blocking, 1 advisory, 0 question; 4 fixed) → "
            ),
            "{setting:?}: {out:?}"
        );
        let event = sandbox.events("review").remove(1);
        assert_eq!(event["files"], "a.txt,docs/café.md", "{setting:?}: {event}");
        let bundle = fs::read_to_string(sandbox.reviews().join("t1-r2.bundle.md")).unwrap();
        assert!(
            bundle.contains("+++ b/docs/café.md"),
            "{setting:?}: {bundle}"
        );
    }
}

#[test]
fn a_touched_doc_is_carried_as_committed_not_as_the_working_tree_has_it() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    codex_only(&sandbox);
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));
    for (name, text) in [("edited.md", "as committed\n"), ("removed.md", "kept\n")] {
        fs::write(repo.join(name), text).unwrap();
    }
    sandbox.git(&repo, &["add", "."]);
    sandbox.git(&repo, &["commit", "-q", "-m", "docs: write"]);
    fs::write(repo.join("edited.md"), "a scribble\n").unwrap();
    fs::remove_file(repo.join("removed.md")).unwrap();

    let out = sandbox.gantry_in(&repo, &["review", "main", "t1-r1"]);

    assert_eq!(out.code, 0, "{out:?}");
    let bundle = fs::read_to_string(sandbox.reviews().join("t1-r1.bundle.md")).unwrap();
    assert!(!bundle.contains("a scribble"), "{bundle}");
    for line in ["as committed", "kept"] {
        // Once in the diff, with its plus sign, and once in the doc itself.
        assert!(bundle.lines().any(|l| l == line), "{line}: {bundle}");
    }
}
