//! `gantry trial pick`: the setting a ticket's builder runs on, logged once as a `trial-draw`.

use std::collections::BTreeSet;
use std::fs;

use serde_json::{Value, json};

use crate::support::{Run, Sandbox};

const BUILDERS: &str = r#"
[[trial]]
role = "builder"
tier = "standard"
default = "claude:opus:low"
challenger = "claude:sonnet:high"
"#;

fn sandbox(config: &str) -> Sandbox {
    let sandbox = Sandbox::new().env("CLAUDE_CODE_SESSION_ID", "s-1");
    configure(&sandbox, config);
    sandbox
}

fn configure(sandbox: &Sandbox, config: &str) {
    let folder = sandbox.path("config/gantry");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("config.toml"), config).unwrap();
}

#[track_caller]
fn pick(sandbox: &Sandbox, ticket: &str, more: &[&str]) -> Run {
    let mut args = vec!["trial", "pick", ticket, "--role", "builder"];
    args.extend(more);
    let out = sandbox.gantry(&args);
    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(out.stdout_lines().len(), 1, "{out:?}");
    assert_eq!(out.stderr, "", "{out:?}");
    out
}

/// The `trial-draw` events, each without its time.
fn draws(sandbox: &Sandbox) -> Vec<Value> {
    let mut events = sandbox.events("trial-draw");
    for event in &mut events {
        event.as_object_mut().unwrap().remove("ts");
    }
    events
}

#[test]
fn a_ticket_draws_one_of_the_trials_settings_and_the_draw_is_logged() {
    let sandbox = sandbox(BUILDERS);
    let mut drawn = BTreeSet::new();

    for n in 1..=20 {
        let ticket = format!("acme/shop#{n}");
        let out = pick(&sandbox, &ticket, &["--tier", "standard"]);

        let event = draws(&sandbox).pop().unwrap();
        let setting = event["setting"].as_str().unwrap().to_owned();
        assert_eq!(
            event,
            json!({
                "type": "trial-draw",
                "repo": "shop",
                "ticket": ticket,
                "role": "builder",
                "tier": "standard",
                "outcome": "drawn",
                "trial": "claude:opus:low vs claude:sonnet:high",
                "setting": setting,
                "probability": 0.5,
                "session": "s-1",
            })
        );
        let printed = match setting.as_str() {
            "claude:opus:low" => "opus low on claude: drawn",
            "claude:sonnet:high" => "sonnet high on claude: drawn",
            other => panic!("{other} is no setting of the trial"),
        };
        assert!(out.stdout.starts_with(printed), "{out:?}");
        drawn.insert(setting);
    }
    assert_eq!(drawn.len(), 2, "{drawn:?}");
}

#[test]
fn a_second_call_prints_the_first_draw_and_logs_nothing_whatever_changed_since() {
    let sandbox = sandbox(BUILDERS);
    let first = pick(&sandbox, "acme/shop#1", &["--tier", "standard"]);

    let url = "https://github.com/acme/shop/issues/1";
    let again = pick(&sandbox, url, &["--tier", "standard"]);
    assert_eq!(again.stdout, first.stdout);

    for config in ["", "[[trial]\n"] {
        configure(&sandbox, config);
        let again = pick(&sandbox, "acme/shop#1", &["--tier", "hard"]);
        assert_eq!(again.stdout, first.stdout, "{config:?}");
    }
    assert_eq!(draws(&sandbox).len(), 1);
}

#[test]
fn with_no_trial_the_tiers_default_is_printed_and_logged() {
    let sandbox = sandbox(BUILDERS);

    for (ticket, tier, setting, printed) in [
        ("acme/shop#1", "hard", "claude:opus:medium", "opus medium "),
        (
            "acme/shop#2",
            "trivial",
            "claude:sonnet:medium",
            "sonnet medium ",
        ),
    ] {
        let out = pick(&sandbox, ticket, &["--tier", tier]);

        assert!(out.stdout.starts_with(printed), "{out:?}");
        assert!(out.stdout.contains("no builder trial"), "{out:?}");
        assert_eq!(
            draws(&sandbox).pop().unwrap(),
            json!({
                "type": "trial-draw",
                "repo": "shop",
                "ticket": ticket,
                "role": "builder",
                "tier": tier,
                "outcome": "no-trial",
                "setting": setting,
                "session": "s-1",
            })
        );
    }
}

#[test]
fn with_a_config_that_fails_the_tiers_default_is_printed_and_logged() {
    let sandbox = sandbox("[[trial]\n");

    let out = pick(&sandbox, "acme/shop#1", &["--tier", "standard"]);

    assert!(out.stdout.starts_with("opus medium "), "{out:?}");
    assert!(out.stdout.contains("config.toml"), "{out:?}");
    let events = draws(&sandbox);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["outcome"], "no-trial");
}

#[test]
fn with_a_daemon_that_fails_every_ticket_gets_the_trials_default() {
    let sandbox = sandbox(BUILDERS);
    let not_a_dir = sandbox.path("state-is-a-file");
    fs::write(&not_a_dir, "").unwrap();
    let sandbox = sandbox.env("GANTRY_STATE", &not_a_dir);

    // One of these would draw the challenger.
    for n in 1..=8 {
        let ticket = format!("acme/shop#{n}");
        let out = pick(&sandbox, &ticket, &["--tier", "standard"]);

        assert!(out.stdout.starts_with("opus low on claude: "), "{out:?}");
        assert!(out.stdout.contains("daemon unreachable"), "{out:?}");
    }
    let out = pick(&sandbox, "acme/shop#1", &["--tier", "standard", "--json"]);
    let shown: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(shown["model"], "opus", "{shown}");
    assert_eq!(shown["outcome"], Value::Null, "{shown}");
    let error = shown["error"].as_str().unwrap();
    assert!(error.contains("daemon unreachable"), "{shown}");
}

#[test]
fn a_clause_keeps_the_default_and_is_logged_with_a_trial_or_without() {
    for (config, setting, printed) in [
        (BUILDERS, "claude:opus:low", "opus low "),
        ("", "claude:opus:medium", "opus medium "),
    ] {
        let sandbox = sandbox(config);
        for n in 1..=8 {
            let ticket = format!("acme/shop#{n}");
            let more = ["--tier", "standard", "--clause", "money"];
            let out = pick(&sandbox, &ticket, &more);

            assert!(out.stdout.starts_with(printed), "{out:?}");
            assert!(out.stdout.contains("kept out of trials: money"), "{out:?}");
            assert_eq!(
                draws(&sandbox).pop().unwrap(),
                json!({
                    "type": "trial-draw",
                    "repo": "shop",
                    "ticket": ticket,
                    "role": "builder",
                    "tier": "standard",
                    "outcome": "clause",
                    "setting": setting,
                    "clause": "money",
                    "session": "s-1",
                })
            );
        }
    }
}

#[test]
fn json_carries_the_draw_with_its_model_and_effort_apart() {
    let sandbox = sandbox("");

    let out = pick(&sandbox, "acme/shop#1", &["--tier", "hard", "--json"]);

    let mut shown: Value = serde_json::from_str(&out.stdout).unwrap();
    shown.as_object_mut().unwrap().remove("ts");
    assert_eq!(
        shown,
        json!({
            "type": "trial-draw",
            "repo": "shop",
            "ticket": "acme/shop#1",
            "role": "builder",
            "tier": "hard",
            "outcome": "no-trial",
            "setting": "claude:opus:medium",
            "session": "s-1",
            "harness": "claude",
            "model": "opus",
            "effort": "medium",
        })
    );
}

#[test]
fn a_call_that_names_no_ticket_role_tier_or_clause_is_refused_and_logs_nothing() {
    let sandbox = sandbox(BUILDERS);

    for (args, why) in [
        (["12", "builder", "standard", "money"], "owner/repo#12"),
        (
            ["acme/shop#1", "reviewer", "standard", "money"],
            "gantry review",
        ),
        (["acme/shop#1", "builder", "spec", "money"], "hard"),
        (["acme/shop#1", "builder", "standard", "hurry"], "locking"),
    ] {
        let [ticket, role, tier, clause] = args;
        let out = sandbox.gantry(&[
            "trial", "pick", ticket, "--role", role, "--tier", tier, "--clause", clause,
        ]);

        assert_eq!(out.code, 2, "{args:?}: {out:?}");
        assert_eq!(out.stdout, "", "{args:?}");
        assert_eq!(out.stderr_lines().len(), 1, "{args:?}: {out:?}");
        assert!(out.stderr.contains(why), "{args:?}: {out:?}");
    }
    assert!(draws(&sandbox).is_empty());
}
