//! The Claude stand-in: what it is told, what it may do, and what its result says of the run.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::review::codex_writes;
use crate::router::{CLEAN_REPORT, after, claude_writes, configure};
use crate::support::Sandbox;

/// A sandbox whose one reviewer is a Claude that answers clean, its reviewer rules at Codex's
/// place for them, and its repo.
fn standin() -> (Sandbox, PathBuf) {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    configure(&sandbox, "[[review.backend]]\ncli = \"claude\"\n");
    fs::create_dir_all(sandbox.path("home/.codex")).unwrap();
    fs::write(
        sandbox.path("home/.codex/AGENTS.md"),
        "A printed secret is blocking.\n",
    )
    .unwrap();
    sandbox.fake("claude", &claude_writes(CLEAN_REPORT));
    (sandbox, repo)
}

/// The system prompt of the one Claude review of `repo`.
fn standin_prompt(sandbox: &Sandbox, repo: &Path) -> String {
    let out = sandbox.factory_in(repo, &["review", "--standalone", "main", "t1"]);
    assert_eq!(out.code, 0, "{out:?}");
    let calls = sandbox.calls("claude");
    after(&calls[0], "--system-prompt").unwrap().to_owned()
}

#[test]
fn claude_reviews_on_its_reviewer_instructions_alone_and_may_only_read() {
    let (sandbox, repo) = standin();
    let sandbox = sandbox.env("CLAUDE_CODE_PLUGIN_DIRS", "/tmp/somewhere");
    sandbox.fake(
        "claude",
        &format!(
            "printf '%s' \"${{CLAUDE_CODE_PLUGIN_DIRS-unset}}\" > \"$0.plugin-dirs\"\n{}",
            claude_writes(CLEAN_REPORT)
        ),
    );

    let out = sandbox.factory_in(&repo, &["review", "--standalone", "main", "t1"]);

    assert_eq!(out.code, 0, "{out:?}");
    let calls = sandbox.calls("claude");
    assert_eq!(calls.len(), 1, "{calls:?}");
    let argv = &calls[0];
    let reviews = sandbox.reviews().display().to_string();
    for (flag, value) in [
        ("--setting-sources", ""),
        ("--permission-mode", "dontAsk"),
        ("--tools", "Read,Grep,Glob,Bash"),
        // No Bash rule: a `Bash(git diff:*)` would let `git diff --output=<file>` write.
        ("--allowedTools", "Read,Grep,Glob"),
        ("--add-dir", &reviews),
    ] {
        assert_eq!(after(argv, flag), Some(value), "{flag} in {argv:?}");
    }
    assert!(
        argv.iter().any(|arg| arg == "--strict-mcp-config"),
        "{argv:?}"
    );
    for absent in ["--mcp-config", "--plugin-dir", "--bare"] {
        assert!(
            !argv.iter().any(|arg| arg == absent),
            "{absent} in {argv:?}"
        );
    }
    let settings: Value = serde_json::from_str(after(argv, "--settings").unwrap()).unwrap();
    assert_eq!(
        settings,
        json!({
            "autoMemoryEnabled": false,
            "includeGitInstructions": false,
            "syncClaudeAiPlugins": false,
        })
    );
    assert_eq!(
        fs::read_to_string(sandbox.path("bin/claude.plugin-dirs")).unwrap(),
        "unset"
    );
}

#[test]
fn the_standins_prompt_holds_the_reviewer_rules_and_says_nothing_of_quotas() {
    let (sandbox, repo) = standin();

    let prompt = standin_prompt(&sandbox, &repo);

    assert!(prompt.contains("A printed secret is blocking."), "{prompt}");
    for absent in ["quota", "Codex", "agy", ".codex"] {
        assert!(!prompt.contains(absent), "{absent} in {prompt}");
    }
}

#[test]
fn the_standins_rules_come_from_the_file_the_config_names() {
    let (sandbox, repo) = standin();
    fs::write(sandbox.path("home/rules.md"), "Bun, never npm.\n").unwrap();
    configure(
        &sandbox,
        "[review]\nsteering = \"~/rules.md\"\n[[review.backend]]\ncli = \"claude\"\n",
    );

    let prompt = standin_prompt(&sandbox, &repo);

    assert!(prompt.contains("Bun, never npm."), "{prompt}");
    assert!(!prompt.contains("A printed secret"), "{prompt}");

    fs::remove_file(sandbox.path("home/rules.md")).unwrap();
    let out = sandbox.factory_in(&repo, &["review", "--standalone", "main", "t2"]);
    assert_eq!(out.code, 2, "{out:?}");
    assert!(out.stderr.contains("reviewer rules"), "{out:?}");
    assert_eq!(sandbox.calls("claude").len(), 1);
}

#[test]
fn without_codexs_rules_the_standin_still_reviews() {
    let (sandbox, repo) = standin();
    fs::remove_file(sandbox.path("home/.codex/AGENTS.md")).unwrap();

    let prompt = standin_prompt(&sandbox, &repo);

    assert!(prompt.contains("review bundle"), "{prompt}");
}

#[test]
fn the_standins_prompt_fits_a_run_with_and_without_the_review_skill() {
    let (sandbox, repo) = standin();
    let skill = sandbox.path("home/.agents/skills/code-review");

    let without = standin_prompt(&sandbox, &repo);

    fs::create_dir_all(&skill).unwrap();
    fs::write(skill.join("SKILL.md"), "# How to review\n").unwrap();
    let out = sandbox.factory_in(&repo, &["review", "--standalone", "main", "t2"]);
    assert_eq!(out.code, 0, "{out:?}");
    let calls = sandbox.calls("claude");
    let with = after(&calls[1], "--system-prompt").unwrap();

    for prompt in [without.as_str(), with] {
        for said in [
            // The skill is followed only where there is one, and the axes are named where not.
            "Where your prompt carries the review skill, follow it",
            "Where it carries none",
            "standards",
            "spec",
            "Bash runs only commands that read",
        ] {
            assert!(prompt.contains(said), "{said} in {prompt}");
        }
    }
}

/// A fake `claude` body that prints `result` and exits `code`.
fn claude_prints(result: &Value, code: i32) -> String {
    format!("cat > /dev/null\ncat <<'RESULT'\n{result}\nRESULT\nexit {code}")
}

#[test]
fn a_claude_reviews_event_names_the_model_that_answered() {
    let (sandbox, repo) = standin();
    let result = json!({
        "type": "result",
        "stop_reason": "end_turn",
        "result": CLEAN_REPORT,
        "modelUsage": {
            "claude-haiku-5-5": {"inputTokens": 900, "outputTokens": 40},
            "claude-opus-5-6[1m]": {"inputTokens": 9, "outputTokens": 4000, "canonicalModel": "claude-opus-5-6"},
        },
    });
    sandbox.fake("claude", &claude_prints(&result, 0));

    let out = sandbox.factory_in(&repo, &["review", "--standalone", "main", "t1", "--json"]);

    assert_eq!(out.code, 0, "{out:?}");
    let shown: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(shown["model"], "claude-opus-5-6", "{shown}");
    let event = &sandbox.events("review")[0];
    assert_eq!(event["model"], "claude-opus-5-6", "{event}");
}

#[test]
fn a_run_claude_refuses_is_logged_as_refused_whatever_it_exits_with() {
    let (sandbox, repo) = standin();
    let refusal = json!({
        "type": "result",
        "stop_reason": "refusal",
        "result": "API Error: Claude is unable to respond to this request.",
        "modelUsage": {"claude-opus-5-6": {"outputTokens": 3}},
    });
    for (label, code) in [("t1", 0), ("t2", 1)] {
        sandbox.fake("claude", &claude_prints(&refusal, code));

        let out = sandbox.factory_in(&repo, &["review", "--standalone", "main", label]);

        assert_eq!(out.code, 3, "{out:?}");
        assert!(out.stderr.contains("claude refused the review"), "{out:?}");
        let events = sandbox.events("review");
        let event = events.last().unwrap();
        assert_eq!(event["outcome"], "refused", "{event}");
        assert_eq!(event["model"], "claude-opus-5-6", "{event}");
        assert_eq!(event.get("verdict"), None, "{event}");
        let waited = sandbox.factory_in(&repo, &["wait", "review", label]);
        assert_eq!(waited.code, 10, "{waited:?}");
        assert!(
            waited.stdout.starts_with(&format!(
                "review {label}: refused (claude refused the review"
            )),
            "{waited:?}"
        );
    }
}

#[test]
fn a_run_claude_refuses_goes_on_to_the_chains_next_reviewer() {
    let (sandbox, repo) = standin();
    configure(
        &sandbox,
        "[[review.backend]]\ncli = \"claude\"\n[[review.backend]]\ncli = \"codex\"\n",
    );
    let refusal = json!({"stop_reason": "refusal", "result": ""});
    sandbox.fake("claude", &claude_prints(&refusal, 0));
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));

    let out = sandbox.factory_in(&repo, &["review", "--standalone", "main", "t1"]);

    assert_eq!(out.code, 0, "{out:?}");
    let event = &sandbox.events("review")[0];
    assert_eq!(event["outcome"], "ok", "{event}");
    assert_eq!(event["failed"], "claude", "{event}");
}
