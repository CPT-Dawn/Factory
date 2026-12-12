//! `factory lead spawn`, against a fake herdr and a real git repo.

use std::fs;

use serde_json::{Value, json};

use crate::support::herdr::FakeHerdr;
use crate::support::world::poll_until;
use crate::support::{Sandbox, seed};

/// Writes the factory config, `$XDG_CONFIG_HOME/factory/config.toml`.
// cfg(test), as the harness is, so clippy lets it unwrap.
#[cfg(test)]
fn configure(sandbox: &Sandbox, toml: &str) {
    let dir = sandbox.path("config/factory");
    fs::create_dir_all(&dir).expect("create the factory config dir");
    fs::write(dir.join("config.toml"), toml).expect("write the factory config");
}

/// The ledger's events of type `kind`, oldest first.
fn events(sandbox: &Sandbox, kind: &str) -> Vec<Value> {
    sandbox.events(kind)
}

/// The prompt typed for `#12` on the lead `cart`: the skill, the spec and its brief's path.
// cfg(test), as the harness is, so clippy lets it unwrap.
#[cfg(test)]
fn cart_prompt(sandbox: &Sandbox) -> String {
    let brief = sandbox.path("state/factory/leads/repo/cart.brief.md");
    factory_core::lead::prompt("implement-spec", "#12", &brief.to_string_lossy())
}

/// The brief the lead `slug` was spawned with, beside its report.
// cfg(test), as the harness is, so clippy lets it unwrap.
#[cfg(test)]
fn brief_text(sandbox: &Sandbox, slug: &str) -> String {
    fs::read_to_string(sandbox.path(format!("state/factory/leads/repo/{slug}.brief.md")))
        .unwrap_or_default()
        .trim_end()
        .to_owned()
}

#[test]
fn spawn_prints_one_line_naming_the_lead_workspace_branch_worktree_and_report() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    let report = sandbox.path("state/factory/leads/repo/cart.md");
    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(
        out.stdout,
        format!(
            "lead-cart: workspace w1, branch spec/12-cart, worktree /worktrees/repo/cart, report {}\n",
            report.display()
        )
    );
    assert_eq!(out.stderr, "");
    let created = herdr.requests("worktree.create");
    assert_eq!(created.len(), 1, "{created:?}");
    assert_eq!(created[0]["cwd"], repo.display().to_string());
    assert_eq!(created[0]["branch"], "spec/12-cart");
    assert_eq!(created[0]["base"], "main");
    assert_eq!(created[0]["label"], "cart");
    let started = herdr.requests("agent.start");
    assert_eq!(started.len(), 1, "{started:?}");
    assert_eq!(started[0]["name"], "lead-cart");
    assert_eq!(started[0]["kind"], "claude");
    assert_eq!(started[0]["pane_id"], "w1:p1");
}

#[test]
fn json_gives_the_same_fields() {
    let sandbox = Sandbox::new();
    let _herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12", "--json"]);

    assert_eq!(out.code, 0, "{out:?}");
    let said: Value = serde_json::from_str(out.stdout.trim()).expect("one JSON line");
    let report = sandbox.path("state/factory/leads/repo/cart.md");
    assert_eq!(
        said,
        json!({
            "lead": "lead-cart",
            "workspace": "w1",
            "branch": "spec/12-cart",
            "worktree": "/worktrees/repo/cart",
            "report": report.display().to_string(),
        })
    );
}

#[test]
fn the_lead_starts_with_the_configured_plugins_disabled_and_the_lead_prompt() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 0, "{out:?}");
    let started = herdr.requests("agent.start");
    let args: Vec<&str> = started[0]["args"]
        .as_array()
        .expect("agent.start args")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(args[..4], ["--model", "opus", "--effort", "medium"]);
    assert_eq!(args[4], "--settings");
    let settings: Value = serde_json::from_str(args[5]).expect("--settings is JSON");
    assert_eq!(
        settings,
        json!({"enabledPlugins": {
            "expo@claude-plugins-official": false,
            "cloudflare@cloudflare": false,
        }})
    );
    let prompted = herdr.requests("agent.prompt");
    assert_eq!(prompted.len(), 1, "{prompted:?}");
    assert_eq!(prompted[0]["target"], "lead-cart");
    assert_eq!(prompted[0]["text"], cart_prompt(&sandbox));
}

#[test]
fn the_config_file_picks_the_model_effort_and_plugins() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    configure(
        &sandbox,
        "[lead]\nmodel = \"sonnet\"\neffort = \"high\"\ndisable_plugins = [\"a@b\"]\n",
    );

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 0, "{out:?}");
    let args = herdr.requests("agent.start")[0]["args"].clone();
    assert_eq!(
        json!([&args[0], &args[1], &args[2], &args[3]]),
        json!(["--model", "sonnet", "--effort", "high"])
    );
    let settings: Value =
        serde_json::from_str(args[5].as_str().expect("settings text")).expect("--settings is JSON");
    assert_eq!(settings, json!({"enabledPlugins": {"a@b": false}}));
}

/// What Claude was started with, from herdr's `agent.start`.
// cfg(test), as the harness is, so clippy lets it unwrap.
#[cfg(test)]
fn started_args(herdr: &FakeHerdr) -> Vec<String> {
    herdr.requests("agent.start")[0]["args"]
        .as_array()
        .expect("agent.start args")
        .iter()
        .filter_map(|arg| arg.as_str().map(str::to_owned))
        .collect()
}

#[test]
fn model_and_effort_flags_beat_the_config_and_land_on_the_start_event() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    configure(&sandbox, "[lead]\nmodel = \"sonnet\"\neffort = \"high\"\n");

    let out = sandbox.factory_in(
        &repo,
        &[
            "lead", "spawn", "cart", "#12", "--model", "opus", "--effort", "xhigh",
        ],
    );

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(
        started_args(&herdr)[..4],
        ["--model", "opus", "--effort", "xhigh"]
    );
    let starts = events(&sandbox, "lead-start");
    assert_eq!(starts[0]["model"], "opus", "{starts:?}");
    assert_eq!(starts[0]["effort"], "xhigh", "{starts:?}");
    let prompted = herdr.requests("agent.prompt");
    assert_eq!(prompted[0]["text"], cart_prompt(&sandbox));
}

#[test]
fn one_flag_leaves_the_other_to_the_config() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    configure(&sandbox, "[lead]\nmodel = \"sonnet\"\neffort = \"high\"\n");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12", "--effort", "max"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(
        started_args(&herdr)[..4],
        ["--model", "sonnet", "--effort", "max"]
    );
}

#[test]
fn an_unknown_effort_is_a_usage_error_before_anything_starts() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();

    let out = sandbox.factory_in(
        &repo,
        &["lead", "spawn", "cart", "#12", "--effort", "turbo"],
    );

    assert_eq!(out.code, 2, "{out:?}");
    assert_eq!(out.stdout, "");
    assert!(out.stderr.contains("turbo"), "{out:?}");
    assert_eq!(out.stderr.lines().count(), 1, "{out:?}");
    assert_eq!(herdr.count("worktree.create"), 0);
    assert!(events(&sandbox, "lead-start").is_empty());
}

#[test]
fn every_effort_claude_takes_is_accepted() {
    for effort in ["low", "medium", "high", "xhigh", "max"] {
        let sandbox = Sandbox::new();
        let herdr = FakeHerdr::start(&sandbox);
        let repo = sandbox.repo();

        let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12", "--effort", effort]);

        assert_eq!(out.code, 0, "{effort}: {out:?}");
        assert_eq!(started_args(&herdr)[3], effort);
    }
}

#[test]
fn an_attended_lead_is_not_told_it_runs_unattended() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12", "--attended"]);

    assert_eq!(out.code, 0, "{out:?}");
    let report = sandbox.path("state/factory/leads/repo/cart.md");
    assert_eq!(
        herdr.requests("agent.prompt")[0]["text"],
        cart_prompt(&sandbox)
    );
    let text = brief_text(&sandbox, "cart");
    assert!(!text.contains("unattended"), "{text}");
    assert!(!text.contains("decide from the spec"), "{text}");
    assert!(
        text.starts_with("Integration branch: spec/12-cart"),
        "{text}"
    );
    assert!(text.contains("run devlab release"), "{text}");
    assert!(
        text.contains(&format!("write your final report to {}.", report.display())),
        "{text}"
    );
    assert!(
        text.ends_with("a file at the report path means finished."),
        "{text}"
    );
    let starts = events(&sandbox, "lead-start");
    assert_eq!(starts[0]["attended"], "true", "{starts:?}");
}

#[test]
fn a_lead_is_unattended_unless_told_otherwise_and_the_event_says_so() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(
        herdr.requests("agent.prompt")[0]["text"],
        cart_prompt(&sandbox)
    );
    let text = brief_text(&sandbox, "cart");
    assert!(
        text.contains("You run unattended: wherever a skill says to ask"),
        "{text}"
    );
    assert_eq!(events(&sandbox, "lead-start")[0]["attended"], "false");
}

#[test]
fn a_lead_start_event_lands_in_the_ledger() {
    let sandbox = Sandbox::new();
    let _herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12", "main", "ship-it"]);

    assert_eq!(out.code, 0, "{out:?}");
    let starts = events(&sandbox, "lead-start");
    assert_eq!(starts.len(), 1, "{starts:?}");
    let start = &starts[0];
    for (field, value) in [
        ("repo", "repo"),
        ("slug", "cart"),
        ("spec", "#12"),
        ("skill", "ship-it"),
        ("base", "main"),
        ("branch", "factory/cart"),
        ("outcome", "ok"),
        ("model", "opus"),
        ("effort", "medium"),
    ] {
        assert_eq!(start[field], value, "{field} in {start}");
    }
    assert_eq!(start["stalls"], 0, "{start}");
    // The build names itself the way `--version` does: a short sha, maybe dirty, or unknown.
    let build = start["build"].as_str().expect("build in the start event");
    let sha = build.strip_suffix("-dirty").unwrap_or(build);
    assert!(
        sha == "unknown" || (sha.len() == 7 && sha.bytes().all(|b| b.is_ascii_hexdigit())),
        "{start}"
    );
    assert!(start.get("reason").is_none(), "{start}");
}

#[test]
fn a_lead_end_event_lands_once_the_lead_finishes() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);
    assert_eq!(out.code, 0, "{out:?}");
    herdr.await_watch("w1:p1");
    assert_eq!(events(&sandbox, "lead-end"), Vec::<Value>::new());

    // The lead writes its report, then ends its turn.
    let report = sandbox.path("state/factory/leads/repo/cart.md");
    fs::write(&report, "done\n").expect("write the report");
    herdr.status("w1:p1", "idle");

    assert!(
        poll_until(|| !events(&sandbox, "lead-end").is_empty()),
        "no lead-end in {:?}",
        sandbox.ledger_lines()
    );
    let ends = events(&sandbox, "lead-end");
    assert_eq!(ends.len(), 1, "{ends:?}");
    assert_eq!(ends[0]["repo"], "repo");
    assert_eq!(ends[0]["slug"], "cart");
    assert_eq!(ends[0]["outcome"], "finished");
    let order: Vec<String> = sandbox
        .ledger_lines()
        .iter()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|event| event["type"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(order, ["lead-start", "lead-end"]);
}

#[test]
fn a_missing_repo_fails_before_anything_starts() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let nowhere = sandbox.path("nowhere");

    let out = sandbox.factory(&[
        "lead",
        "spawn",
        "cart",
        "#12",
        "--repo",
        &nowhere.display().to_string(),
    ]);

    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(out.stdout, "");
    assert_eq!(
        out.stderr_lines(),
        vec![format!(
            "factory: lead.sh: {} is not a git repository (no such directory); run from the repo or pass --repo",
            nowhere.display()
        )]
    );
    assert_eq!(
        herdr.count("worktree.create") + herdr.count("agent.start"),
        0
    );
    assert!(events(&sandbox, "lead-start").is_empty());
}

#[test]
fn a_directory_that_is_no_repo_fails_before_anything_starts() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let plain = sandbox.path("plain");
    fs::create_dir_all(&plain).expect("create a plain dir");

    let out = sandbox.factory_in(&plain, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert!(
        out.stderr.starts_with(&format!(
            "factory: lead.sh: {} is not a git repository",
            plain.display()
        )),
        "{out:?}"
    );
    assert_eq!(
        herdr.count("worktree.create") + herdr.count("agent.start"),
        0
    );
    assert!(events(&sandbox, "lead-start").is_empty());
}

#[test]
fn an_existing_branch_fails_before_anything_starts() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    sandbox.git(&repo, &["branch", "factory/cart"]);

    let out = sandbox.factory_in(
        &repo,
        &["lead", "spawn", "cart", "#12", "main", "implement"],
    );

    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(out.stdout, "");
    assert_eq!(
        out.stderr_lines(),
        vec![
            "factory: lead.sh: factory/cart already exists in repo; pick another slug, or delete the branch"
        ]
    );
    assert_eq!(
        herdr.count("worktree.create") + herdr.count("agent.start"),
        0
    );
    assert!(events(&sandbox, "lead-start").is_empty());
}

#[test]
fn an_unknown_base_is_a_usage_error_before_anything_starts() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12", "nope"]);

    assert_eq!(out.code, 2, "{out:?}");
    assert!(
        out.stderr
            .starts_with("factory: lead.sh: unknown base: nope"),
        "{out:?}"
    );
    assert_eq!(
        herdr.count("worktree.create") + herdr.count("agent.start"),
        0
    );
}

/// factory-stats sorts a failure that says `lead.sh: ` as the lead script's, so the text stays.
#[test]
fn a_spawn_failure_keeps_the_lead_sh_prefix_factory_stats_matches() {
    let sandbox = Sandbox::new();
    let _herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    configure(&sandbox, "[lead]\nretry_pause = 700\n");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);
    let json = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12", "--json"]);

    assert!(out.stderr.starts_with("factory: lead.sh: "), "{out:?}");
    let said: Value = serde_json::from_str(json.stdout.trim()).expect("one JSON line");
    assert!(
        said["error"]
            .as_str()
            .is_some_and(|e| e.starts_with("lead.sh: ")),
        "{said}"
    );
}

#[test]
fn a_report_left_by_an_earlier_lead_is_cleared() {
    let sandbox = Sandbox::new();
    let _herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    let report = sandbox.path("state/factory/leads/repo/cart.md");
    fs::create_dir_all(report.parent().expect("a report dir")).expect("create the report dir");
    fs::write(&report, "stale\n").expect("write a stale report");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert!(!report.exists(), "the stale report is still there");
}

#[test]
fn a_draft_left_by_an_earlier_lead_is_cleared() {
    let sandbox = Sandbox::new();
    let _herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    let draft = sandbox.path("state/factory/leads/repo/cart.draft.md");
    fs::create_dir_all(draft.parent().expect("a report dir")).expect("create the report dir");
    fs::write(&draft, "# Draft\n").expect("write a stale draft");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert!(!draft.exists(), "the stale draft is still there");
}

#[test]
fn a_draft_that_cannot_be_cleared_is_named_as_what_failed() {
    let sandbox = Sandbox::new();
    let _herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    // A directory with something in it is no file remove_file can clear.
    let draft = sandbox.path("state/factory/leads/repo/cart.draft.md");
    fs::create_dir_all(draft.join("inside")).expect("put a directory at the draft path");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_ne!(out.code, 0, "{out:?}");
    let said = format!("{}{}", out.stdout, out.stderr);
    assert!(
        said.contains(&format!("cannot clear the draft {}", draft.display())),
        "{out:?}"
    );
}

#[test]
fn a_freshly_started_claude_gets_its_prompt_only_once_it_is_ready() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 0, "{out:?}");
    let methods = herdr.methods();
    let ready = methods
        .iter()
        .rposition(|method| method == "agent.get")
        .expect("spawn asked herdr whether the agent was ready");
    let prompted = methods
        .iter()
        .position(|method| method == "agent.prompt")
        .expect("spawn typed the prompt");
    assert!(
        ready < prompted,
        "prompted before it was ready: {methods:?}"
    );
    assert_eq!(herdr.count("agent.prompt"), 1);
    assert_eq!(herdr.count("agent.send_keys"), 0);
}

#[test]
fn a_trust_dialog_met_while_coming_up_is_answered_with_down_and_enter() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    herdr.blocks_at_startup();
    herdr.screen(
        "w1:p1",
        "Do you trust /worktrees/repo/cart?\n  1. Yes, I trust this folder\n  2. No\n",
    );

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 0, "{out:?}");
    let keys: Vec<Value> = herdr
        .requests("agent.send_keys")
        .iter()
        .map(|params| params["keys"].clone())
        .collect();
    assert_eq!(keys, vec![json!(["down"]), json!(["enter"])]);
    assert_eq!(herdr.count("agent.prompt"), 1);
}

/// herdr refuses `agent.start` with `agent_pane_busy` while the pane's shell still runs its rc,
/// which is the case right after `worktree.create`.
#[test]
fn a_pane_still_busy_with_its_shell_is_retried_until_it_takes_the_agent() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    for _ in 0..3 {
        herdr.refuse(
            "agent.start",
            "agent_pane_busy",
            "agent target pane w1:p1 is not an available shell",
        );
    }
    // A bare shell mid-rc: were the refusal taken for the trust path, this is what it would read.
    herdr.screen("w1:p1", "user@host ~ $ \n");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(herdr.count("agent.start"), 4);
    assert_eq!(herdr.count("agent.send_keys"), 0);
    assert_eq!(herdr.count("agent.prompt"), 1);
    // Three asks were refused, so three retries, and the event keeps the count.
    assert_eq!(events(&sandbox, "lead-start")[0]["busy_retries"], 3);
}

#[test]
fn a_pane_that_is_never_busy_records_no_retries() {
    let sandbox = Sandbox::new();
    let _herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(events(&sandbox, "lead-start")[0]["busy_retries"], 0);
}

#[test]
fn a_pane_that_stays_busy_fails_the_spawn_naming_herdrs_code() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    for _ in 0..200 {
        herdr.refuse(
            "agent.start",
            "agent_pane_busy",
            "agent target pane w1:p1 is not an available shell",
        );
    }

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(out.stdout, "");
    assert!(
        out.stderr.contains("could not start Claude") && out.stderr.contains("agent_pane_busy"),
        "{out:?}"
    );
    // herdr's own words for the last refusal ride along with its code.
    assert!(out.stderr.contains("is not an available shell"), "{out:?}");
    assert!(herdr.count("agent.start") > 4);
    assert_eq!(herdr.count("agent.read"), 0);
    assert_eq!(herdr.count("agent.prompt"), 0);
    // The failed start still says how long it pushed: one retry per refusal but the last.
    let starts = events(&sandbox, "lead-start");
    assert_eq!(starts[0]["outcome"], "error", "{starts:?}");
    let retries = starts[0]["busy_retries"].as_u64().expect("busy_retries");
    assert_eq!(retries, herdr.count("agent.start") as u64 - 1, "{starts:?}");
}

#[test]
fn a_start_that_fails_off_the_trust_dialog_is_reported() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    herdr.refuse(
        "agent.start",
        "agent_not_ready",
        "agent lead-cart is blocked during startup",
    );
    herdr.agent(Some("lead-cart"), "w1:p1", "idle");
    herdr.screen("w1:p1", "something else entirely\n");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(out.stdout, "");
    assert!(
        out.stderr.starts_with(
            "factory: lead.sh: lead-cart is stuck at startup on something other than folder trust"
        ),
        "{out:?}"
    );
    // herdr's own words ride along, in the same one line.
    assert!(
        out.stderr.contains("agent_not_ready") && out.stderr.contains("blocked during startup"),
        "{out:?}"
    );
    assert_eq!(out.stderr.lines().count(), 1, "{out:?}");
    assert_eq!(herdr.count("agent.prompt"), 0);
    let starts = events(&sandbox, "lead-start");
    assert_eq!(starts.len(), 1, "{starts:?}");
    assert_eq!(starts[0]["outcome"], "error");
}

/// A start that herdr refuses for any other reason is not a stop at startup: the line carries
/// herdr's own error, and nothing says the lead is stuck on a dialog.
#[test]
fn a_start_herdr_refuses_for_another_reason_carries_herdrs_error() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    herdr.refuse(
        "agent.start",
        "agent_name_taken",
        "an agent named lead-cart already exists",
    );
    herdr.screen("w1:p1", "something else entirely\n");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(out.stdout, "");
    assert!(
        out.stderr.starts_with("factory: lead.sh: lead-cart could not start Claude: herdr refused (agent_name_taken): an agent named lead-cart already exists"),
        "{out:?}"
    );
    assert!(!out.stderr.contains("stuck at startup"), "{out:?}");
    assert_eq!(out.stderr.lines().count(), 1, "{out:?}");
    assert!(out.stderr.len() < 400, "{out:?}");
    assert_eq!(herdr.count("agent.prompt"), 0);
    let starts = events(&sandbox, "lead-start");
    assert_eq!(starts[0]["outcome"], "error", "{starts:?}");
    assert!(
        starts[0]["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("agent_name_taken")),
        "{starts:?}"
    );
}

#[test]
fn a_trust_dialog_that_cannot_be_answered_carries_herdrs_error() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    herdr.blocks_at_startup();
    herdr.screen(
        "w1:p1",
        "Do you trust /worktrees/repo/cart?\n  1. Yes, I trust this folder\n  2. No\n",
    );
    herdr.refuse("agent.send_keys", "pane_closed", "pane w1:p1 was closed");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert!(
        out.stderr
            .contains("did not come up after the trust dialog")
            && out.stderr.contains("pane_closed")
            && out.stderr.contains("pane w1:p1 was closed"),
        "{out:?}"
    );
    assert_eq!(out.stderr.lines().count(), 1, "{out:?}");
}

#[test]
fn a_prompt_herdr_refuses_carries_herdrs_error() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    herdr.refuse("agent.prompt", "agent_gone", "agent lead-cart has exited");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert!(
        out.stderr.contains("did not start working")
            && out.stderr.contains("agent_gone")
            && out.stderr.contains("agent lead-cart has exited"),
        "{out:?}"
    );
}

#[test]
fn a_prompt_that_stalls_to_the_end_carries_herdrs_last_words() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    configure(&sandbox, "[lead]\nretry_pause = 0\n");
    for _ in 0..8 {
        herdr.refuse(
            "agent.prompt",
            "agent_prompt_stalled",
            "the input box never submitted",
        );
    }

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert!(
        out.stderr.contains("never started working")
            && out.stderr.contains("agent_prompt_stalled")
            && out.stderr.contains("the input box never submitted"),
        "{out:?}"
    );
}

#[test]
fn a_long_multi_line_herdr_error_still_fits_one_line() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    let message = format!("first line\nsecond line {}", "x".repeat(600));
    herdr.refuse("agent.start", "agent_name_taken", &message);
    herdr.screen("w1:p1", "something else entirely\n");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(out.stderr.lines().count(), 1, "{out:?}");
    assert!(out.stderr.contains("first line second line xxx"), "{out:?}");
    assert!(out.stderr.chars().count() < 400, "{out:?}");
}

#[test]
fn a_stalled_prompt_still_on_screen_gets_an_enter() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    configure(&sandbox, "[lead]\nretry_pause = 0\n");
    herdr.refuse("agent.prompt", "agent_prompt_stalled", "stalled");
    // Claude wraps its input box anywhere: the screen holds the prompt with breaks in it.
    herdr.screen("w1:p1", &cart_prompt(&sandbox).replace(' ', "\n  "));

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 0, "{out:?}");
    let keys: Vec<Value> = herdr
        .requests("agent.send_keys")
        .iter()
        .map(|params| params["keys"].clone())
        .collect();
    assert_eq!(keys, vec![json!(["enter"])]);
    assert_eq!(herdr.count("agent.prompt"), 1);
    let starts = events(&sandbox, "lead-start");
    assert_eq!(starts[0]["stalls"], 1, "{starts:?}");
}

#[test]
fn a_stalled_prompt_that_is_gone_from_the_screen_is_typed_again() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    configure(&sandbox, "[lead]\nretry_pause = 0\n");
    herdr.refuse("agent.prompt", "agent_prompt_stalled", "stalled");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(herdr.count("agent.prompt"), 2);
    assert_eq!(herdr.count("agent.send_keys"), 0);
    let starts = events(&sandbox, "lead-start");
    assert_eq!(starts[0]["stalls"], 1, "{starts:?}");
}

#[test]
fn a_retry_pause_too_long_for_the_cli_to_wait_is_refused_before_anything_starts() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    configure(&sandbox, "[lead]\nretry_pause = 700\n");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 2, "{out:?}");
    assert!(out.stderr.contains("retry_pause is 700s"), "{out:?}");
    assert_eq!(herdr.count("worktree.create"), 0);
}

#[test]
fn a_repo_named_in_digits_still_gets_one_lead_end_after_a_restart() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.path("123");
    fs::create_dir_all(&repo).expect("create the repo dir");
    for args in [
        vec!["init", "-q", "-b", "main"],
        vec![
            "-c",
            "user.name=t",
            "-c",
            "user.email=ping@cptdawn.dev",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "init",
        ],
    ] {
        sandbox.git(&repo, &args);
    }
    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);
    assert_eq!(out.code, 0, "{out:?}");
    let logged = sandbox.factory(&[
        "log",
        "lead-end",
        "repo=123",
        "slug=cart",
        "outcome=finished",
    ]);
    assert_eq!(logged.code, 0, "{logged:?}");
    let pid = fs::read_to_string(sandbox.path("run/factory/daemon.pid")).expect("the daemon's pid");
    sandbox
        .command("kill", &["-9", pid.trim()])
        .output()
        .expect("run kill");
    let gone = std::path::PathBuf::from(format!("/proc/{}", pid.trim()));
    assert!(poll_until(|| !gone.exists()), "the daemon never died");
    fs::write(sandbox.path("state/factory/leads/123/cart.md"), "done\n").expect("write the report");
    herdr.status("w1:p1", "idle");

    // A second lead, ended the same way, shows the restart has settled both.
    let listed = sandbox.factory(&["lead", "list"]);
    assert_eq!(listed.code, 0, "{listed:?}");
    let spawned = sandbox.factory_in(&repo, &["lead", "spawn", "pay", "#13"]);
    assert_eq!(spawned.code, 0, "{spawned:?}");
    herdr.await_watch("w2:p1");
    fs::write(sandbox.path("state/factory/leads/123/pay.md"), "done\n").expect("write the report");
    herdr.status("w2:p1", "idle");

    assert!(
        poll_until(|| events(&sandbox, "lead-end")
            .iter()
            .any(|end| end["slug"] == "pay")),
        "no lead-end for pay in {:?}",
        sandbox.ledger_lines()
    );
    assert_eq!(events(&sandbox, "lead-end").len(), 2);
}

#[test]
fn an_existing_branch_beats_an_unknown_base() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    sandbox.git(&repo, &["branch", "factory/cart"]);

    let out = sandbox.factory_in(
        &repo,
        &["lead", "spawn", "cart", "#12", "nope", "implement"],
    );

    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(herdr.count("worktree.create"), 0);
}

/// Kills the daemon as a crash would, and waits until it is gone.
// cfg(test), as the harness is, so clippy lets it unwrap.
#[cfg(test)]
fn crash_daemon(sandbox: &Sandbox) {
    let pid = fs::read_to_string(sandbox.path("run/factory/daemon.pid")).expect("the daemon's pid");
    let killed = sandbox
        .command("kill", &["-9", pid.trim()])
        .output()
        .expect("run kill");
    assert!(killed.status.success(), "{killed:?}");
    // A command sent while it is dying would be reset, not start a new one.
    let gone = std::path::PathBuf::from(format!("/proc/{}", pid.trim()));
    assert!(poll_until(|| !gone.exists()), "the daemon never died");
}

/// Spawns `slug`, lets it finish, and waits for its `lead-end`: once it lands, the daemon has
/// settled every lead it knew of.
// cfg(test), as the harness is, so clippy lets it unwrap.
#[cfg(test)]
fn spawn_and_finish(
    sandbox: &Sandbox,
    herdr: &FakeHerdr,
    repo: &std::path::Path,
    slug: &str,
    pane: &str,
) {
    let out = sandbox.factory_in(repo, &["lead", "spawn", slug, "#99"]);
    assert_eq!(out.code, 0, "{out:?}");
    herdr.await_watch(pane);
    fs::write(
        sandbox.path(format!("state/factory/leads/repo/{slug}.md")),
        "done\n",
    )
    .expect("write the report");
    herdr.status(pane, "idle");
    assert!(
        poll_until(|| events(sandbox, "lead-end")
            .iter()
            .any(|end| end["slug"] == slug)),
        "no lead-end for {slug} in {:?}",
        sandbox.ledger_lines()
    );
}

#[test]
fn a_lead_whose_agent_dies_without_a_report_ends_dead() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);
    assert_eq!(out.code, 0, "{out:?}");
    herdr.await_watch("w1:p1");

    herdr.close("w1:p1");

    assert!(
        poll_until(|| !events(&sandbox, "lead-end").is_empty()),
        "no lead-end in {:?}",
        sandbox.ledger_lines()
    );
    let ends = events(&sandbox, "lead-end");
    assert_eq!(ends.len(), 1, "{ends:?}");
    assert_eq!(ends[0]["slug"], "cart");
    assert_eq!(ends[0]["outcome"], "dead");
}

#[test]
fn a_lead_that_finishes_between_the_listing_and_the_subscription_still_ends() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);
    assert_eq!(out.code, 0, "{out:?}");
    crash_daemon(&sandbox);
    fs::write(sandbox.path("state/factory/leads/repo/cart.md"), "done\n")
        .expect("write the report");

    // The new daemon lists cart working; it goes idle before the subscription is up.
    herdr.change_before_subscribing("w1:p1", "idle");
    let listed = sandbox.factory(&["lead", "list"]);
    assert_eq!(listed.code, 0, "{listed:?}");

    assert!(
        poll_until(|| !events(&sandbox, "lead-end").is_empty()),
        "no lead-end in {:?}",
        sandbox.ledger_lines()
    );
    assert_eq!(events(&sandbox, "lead-end")[0]["outcome"], "finished");
}

#[test]
fn an_idle_event_newer_than_a_listing_is_not_undone_by_it() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    let report = sandbox.path("state/factory/leads/repo/cart.md");
    // The event is on the subscription before the listing that predates it is answered.
    herdr.overtake_listing("w1:p1", "idle", move || {
        fs::write(&report, "done\n").expect("write the report");
    });

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);
    assert_eq!(out.code, 0, "{out:?}");

    assert!(
        poll_until(|| !events(&sandbox, "lead-end").is_empty()),
        "no lead-end in {:?}",
        sandbox.ledger_lines()
    );
}

#[test]
fn a_lead_whose_start_never_reached_the_ledger_gets_no_end_either() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);
    assert_eq!(out.code, 0, "{out:?}");
    // The daemon kept cart as running, then died before its lead-start was written.
    crash_daemon(&sandbox);
    seed::rewrite_ledger(&sandbox.ledger(), |_| String::new());
    fs::write(sandbox.path("state/factory/leads/repo/cart.md"), "done\n")
        .expect("write the report");
    herdr.status("w1:p1", "idle");

    spawn_and_finish(&sandbox, &herdr, &repo, "pay", "w2:p1");

    let ends: Vec<Value> = events(&sandbox, "lead-end");
    assert_eq!(ends.len(), 1, "{ends:?}");
    assert_eq!(ends[0]["slug"], "pay");
}

/// The details file a spawn line names when the paths are too long for one line, read back.
// cfg(test), as the harness is, so clippy lets it unwrap.
#[cfg(test)]
fn details_named_in(line: &str) -> Value {
    let file = line
        .split(" in ")
        .last()
        .unwrap_or_else(|| panic!("no file named in {line}"));
    let text = fs::read_to_string(file).unwrap_or_else(|e| panic!("cannot read {file}: {e}"));
    serde_json::from_str(text.trim()).expect("the details file is JSON")
}

#[test]
fn a_long_state_path_leaves_the_worktree_and_report_in_a_file_the_line_names() {
    // A report path of 120 characters: too long for the full line, not for the short one.
    let outer = Sandbox::new();
    let base = outer.path("").display().to_string();
    let state =
        "s".repeat(120 - "/leads/repo/cart.md".len() - base.trim_end_matches('/').len() - 1);
    let sandbox = Sandbox::new().env("FACTORY_STATE", outer.path(&state));
    let _herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 0, "{out:?}");
    let lines = out.stdout_lines();
    assert_eq!(lines.len(), 1, "{out:?}");
    assert!(lines[0].chars().count() <= 200, "{}", lines[0]);
    assert!(
        lines[0]
            .starts_with("lead-cart: workspace w1, branch spec/12-cart; worktree and report in "),
        "{}",
        lines[0]
    );
    let details = details_named_in(lines[0]);
    assert_eq!(details["worktree"], "/worktrees/repo/cart");
    assert!(
        details["report"]
            .as_str()
            .is_some_and(|report| report.ends_with(&format!("/{state}/leads/repo/cart.md"))),
        "{details}"
    );
}

#[test]
fn a_state_path_too_long_for_any_line_still_names_its_file_whole() {
    let state = ["s".repeat(100), "t".repeat(100), "u".repeat(100)].join("/");
    let sandbox = Sandbox::new().env("FACTORY_STATE", Sandbox::new().path(&state));
    let _herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 0, "{out:?}");
    let lines = out.stdout_lines();
    assert_eq!(lines.len(), 1, "{out:?}");
    assert!(!lines[0].contains('…'), "cut: {}", lines[0]);
    assert_eq!(
        details_named_in(lines[0])["worktree"],
        "/worktrees/repo/cart"
    );
}

#[test]
fn a_restarted_daemon_still_writes_the_end_of_a_lead_it_spawned_and_only_once() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    for (slug, spec) in [("cart", "#12"), ("pay", "#13")] {
        let out = sandbox.factory_in(&repo, &["lead", "spawn", slug, spec]);
        assert_eq!(out.code, 0, "{out:?}");
    }
    // The old daemon wrote cart's end and stopped before it kept that.
    let logged = sandbox.factory(&[
        "log",
        "lead-end",
        "repo=repo",
        "slug=cart",
        "outcome=finished",
    ]);
    assert_eq!(logged.code, 0, "{logged:?}");
    let pid = fs::read_to_string(sandbox.path("run/factory/daemon.pid")).expect("the daemon's pid");
    let killed = sandbox
        .command("kill", &["-9", pid.trim()])
        .output()
        .expect("run kill");
    assert!(killed.status.success(), "{killed:?}");
    // A command sent while it is dying would be reset, not start a new one.
    let gone = std::path::PathBuf::from(format!("/proc/{}", pid.trim()));
    assert!(poll_until(|| !gone.exists()), "the daemon never died");
    for (slug, pane) in [("cart", "w1:p1"), ("pay", "w2:p1")] {
        fs::write(
            sandbox.path(format!("state/factory/leads/repo/{slug}.md")),
            "done\n",
        )
        .expect("write the report");
        herdr.status(pane, "idle");
    }

    // The next command starts a new daemon, which settles what the old one left.
    let listed = sandbox.factory(&["lead", "list"]);
    assert_eq!(listed.code, 0, "{listed:?}");

    assert!(
        poll_until(|| {
            events(&sandbox, "lead-end")
                .iter()
                .any(|end| end["slug"] == "pay")
        }),
        "no lead-end for pay in {:?}",
        sandbox.ledger_lines()
    );
    let ends: Vec<String> = events(&sandbox, "lead-end")
        .iter()
        .map(|end| end["slug"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(ends, ["cart", "pay"]);
}

#[test]
fn a_lead_end_logged_for_a_spawned_lead_keeps_the_daemon_from_writing_a_second() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    for (slug, spec) in [("cart", "#12"), ("pay", "#13")] {
        let out = sandbox.factory_in(&repo, &["lead", "spawn", slug, spec]);
        assert_eq!(out.code, 0, "{out:?}");
    }
    herdr.await_watch("w1:p1");
    herdr.await_watch("w2:p1");
    let logged = sandbox.factory(&[
        "log",
        "lead-end",
        "repo=repo",
        "slug=cart",
        "outcome=parked",
    ]);
    assert_eq!(logged.code, 0, "{logged:?}");
    for (slug, pane) in [("cart", "w1:p1"), ("pay", "w2:p1")] {
        fs::write(
            sandbox.path(format!("state/factory/leads/repo/{slug}.md")),
            "done\n",
        )
        .expect("write the report");
        herdr.status(pane, "idle");
    }

    // The daemon settles every lead it knew of in one pass, so pay's end shows cart's is skipped.
    assert!(
        poll_until(|| events(&sandbox, "lead-end")
            .iter()
            .any(|end| end["slug"] == "pay")),
        "no lead-end for pay in {:?}",
        sandbox.ledger_lines()
    );
    let ends: Vec<(String, String)> = events(&sandbox, "lead-end")
        .iter()
        .map(|end| {
            (
                end["slug"].as_str().unwrap_or_default().to_owned(),
                end["outcome"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        ends,
        [
            ("cart".to_owned(), "parked".to_owned()),
            ("pay".to_owned(), "finished".to_owned())
        ]
    );
}

#[test]
fn a_lead_respawned_after_its_logged_end_still_gets_its_own_end() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);
    assert_eq!(out.code, 0, "{out:?}");
    herdr.await_watch("w1:p1");
    let logged = sandbox.factory(&[
        "log",
        "lead-end",
        "repo=repo",
        "slug=cart",
        "outcome=parked",
    ]);
    assert_eq!(logged.code, 0, "{logged:?}");
    herdr.close("w1:p1");
    // A barrier: pay's end lands after the daemon has settled cart, whose own end it skips.
    spawn_and_finish(&sandbox, &herdr, &repo, "pay", "w2:p1");

    let again = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);
    assert_eq!(again.code, 0, "{again:?}");
    herdr.await_watch("w3:p1");
    fs::write(sandbox.path("state/factory/leads/repo/cart.md"), "done\n")
        .expect("write the report");
    herdr.status("w3:p1", "idle");

    assert!(
        poll_until(|| events(&sandbox, "lead-end")
            .iter()
            .any(|end| end["slug"] == "cart" && end["outcome"] == "finished")),
        "no finished lead-end for cart in {:?}",
        sandbox.ledger_lines()
    );
    let outcomes: Vec<String> = events(&sandbox, "lead-end")
        .iter()
        .filter(|end| end["slug"] == "cart")
        .map(|end| end["outcome"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(outcomes, ["parked", "finished"]);
}

#[test]
fn a_failed_start_of_a_running_lead_leaves_it_its_own_end() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    let out = sandbox.factory_in(
        &repo,
        &["lead", "spawn", "cart", "#12", "main", "implement"],
    );
    assert_eq!(out.code, 0, "{out:?}");
    herdr.await_watch("w1:p1");
    herdr.refuse("worktree.create", "internal", "the disk is full");
    let failed = sandbox.factory_in(
        &repo,
        &["lead", "spawn", "cart", "#12", "main", "implement"],
    );
    assert_eq!(failed.code, 3, "{failed:?}");
    let outcomes: Vec<Value> = events(&sandbox, "lead-start")
        .iter()
        .map(|start| start["outcome"].clone())
        .collect();
    assert_eq!(outcomes, ["ok", "error"]);

    fs::write(sandbox.path("state/factory/leads/repo/cart.md"), "done\n")
        .expect("write the report");
    herdr.status("w1:p1", "idle");

    assert!(
        poll_until(|| !events(&sandbox, "lead-end").is_empty()),
        "no lead-end for cart in {:?}",
        sandbox.ledger_lines()
    );
    let ends = events(&sandbox, "lead-end");
    assert_eq!(ends.len(), 1, "{ends:?}");
    assert_eq!(ends[0]["outcome"], "finished");
}

#[test]
fn a_failed_start_after_a_logged_park_gets_no_second_end_on_a_restart() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    let out = sandbox.factory_in(
        &repo,
        &["lead", "spawn", "cart", "#12", "main", "implement"],
    );
    assert_eq!(out.code, 0, "{out:?}");
    herdr.await_watch("w1:p1");
    let logged = sandbox.factory(&[
        "log",
        "lead-end",
        "repo=repo",
        "slug=cart",
        "outcome=parked",
    ]);
    assert_eq!(logged.code, 0, "{logged:?}");
    herdr.refuse("worktree.create", "internal", "the disk is full");
    let failed = sandbox.factory_in(
        &repo,
        &["lead", "spawn", "cart", "#12", "main", "implement"],
    );
    assert_eq!(failed.code, 3, "{failed:?}");
    // The daemon dies before it settles cart, whose database row is still open.
    crash_daemon(&sandbox);
    herdr.close("w1:p1");

    // A barrier: pay's end lands after the restarted daemon has settled what it inherited.
    spawn_and_finish(&sandbox, &herdr, &repo, "pay", "w2:p1");

    let outcomes: Vec<String> = events(&sandbox, "lead-end")
        .iter()
        .filter(|end| end["slug"] == "cart")
        .map(|end| end["outcome"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(outcomes, ["parked"]);
}

/// Gives the sandbox's repo an `origin`: a bare repository holding its main.
// cfg(test), as the harness is, so clippy lets it unwrap.
#[cfg(test)]
fn with_origin(sandbox: &Sandbox, repo: &std::path::Path) {
    let origin = sandbox.path("origin.git");
    let origin = origin.to_str().expect("a UTF-8 path");
    sandbox.git(repo, &["init", "-q", "--bare", "-b", "main", origin]);
    sandbox.git(repo, &["remote", "add", "origin", origin]);
    sandbox.git(repo, &["push", "-q", "origin", "main"]);
}

/// The text of the prompt the `n`th lead spawned was sent.
fn prompt_text(herdr: &FakeHerdr, n: usize) -> String {
    herdr.requests("agent.prompt")[n]["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

#[test]
fn a_spec_lead_cuts_spec_n_slug_from_main_checks_it_out_and_is_told_so() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    herdr.real_worktrees(&sandbox);
    let repo = sandbox.repo();

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert!(out.stdout.contains(", branch spec/12-cart, "), "{out:?}");
    let created = herdr.requests("worktree.create");
    assert_eq!(created[0]["branch"], "spec/12-cart");
    assert_eq!(created[0]["base"], "main");
    let worktree = sandbox.path("worktrees/repo/cart");
    assert_eq!(
        sandbox.git(&worktree, &["branch", "--show-current"]),
        "spec/12-cart\n"
    );
    assert_eq!(
        sandbox.git(&repo, &["rev-parse", "spec/12-cart"]),
        sandbox.git(&repo, &["rev-parse", "main"])
    );
    assert_eq!(prompt_text(&herdr, 0), cart_prompt(&sandbox));
    assert!(
        brief_text(&sandbox, "cart")
            .starts_with("Integration branch: spec/12-cart, already checked out here."),
        "{}",
        brief_text(&sandbox, "cart")
    );
    let starts = events(&sandbox, "lead-start");
    assert_eq!(starts[0]["branch"], "spec/12-cart", "{starts:?}");
}

#[test]
fn a_spec_lead_spawned_after_the_first_finished_reuses_its_branch_and_worktree() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    herdr.real_worktrees(&sandbox);
    let repo = sandbox.repo();
    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);
    assert_eq!(out.code, 0, "{out:?}");
    let worktree = sandbox.path("worktrees/repo/cart");
    fs::write(worktree.join("b.txt"), "b\n").expect("write b.txt");
    sandbox.git(&worktree, &["add", "."]);
    sandbox.git(&worktree, &["commit", "-q", "-m", "feat: add b"]);
    herdr.await_watch("w1:p1");
    fs::write(sandbox.path("state/factory/leads/repo/cart.md"), "done\n").expect("report");
    herdr.status("w1:p1", "idle");
    assert!(
        poll_until(|| !events(&sandbox, "lead-end").is_empty()),
        "{:?}",
        sandbox.ledger_lines()
    );

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart-two", "#12"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert!(out.stdout.contains(", branch spec/12-cart, "), "{out:?}");
    assert_eq!(herdr.count("worktree.create"), 1);
    let opened = herdr.requests("worktree.open");
    assert_eq!(opened.len(), 1, "{opened:?}");
    assert_eq!(opened[0]["path"], worktree.display().to_string());
    // The finished lead's workspace made way for the new one.
    let closed = herdr.requests("workspace.close");
    assert_eq!(closed.len(), 1, "{closed:?}");
    assert_eq!(closed[0]["workspace_id"], "w1");
    assert_eq!(
        sandbox.git(&worktree, &["branch", "--show-current"]),
        "spec/12-cart\n"
    );
    assert!(worktree.join("b.txt").is_file());
    assert!(
        prompt_text(&herdr, 1).starts_with("/implement-spec #12. "),
        "{}",
        prompt_text(&herdr, 1)
    );
    assert!(
        brief_text(&sandbox, "cart-two")
            .starts_with("Integration branch: spec/12-cart, already checked out here."),
        "{}",
        brief_text(&sandbox, "cart-two")
    );
}

#[test]
fn a_spec_lead_on_a_spec_another_lead_still_works_is_refused_with_75() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);
    assert_eq!(out.code, 0, "{out:?}");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "shop", "#12"]);

    assert_eq!(out.code, 75, "{out:?}");
    assert_eq!(out.stdout, "");
    assert_eq!(
        out.stderr_lines(),
        vec![
            "factory: lead.sh: lead-cart already works spec #12 on spec/12-cart in repo; wait for it with factory wait lead cart, then spawn again"
        ]
    );
    assert_eq!(herdr.count("worktree.create"), 1);
    assert_eq!(herdr.count("agent.start"), 1);
    // Another spec, or another repo's #12, is not held up.
    let out = sandbox.factory_in(&repo, &["lead", "spawn", "shop", "#13"]);
    assert_eq!(out.code, 0, "{out:?}");
}

#[test]
fn a_spec_branch_origin_has_is_taken_up_rather_than_cut_anew() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    herdr.real_worktrees(&sandbox);
    let repo = sandbox.repo();
    with_origin(&sandbox, &repo);
    // Pushed from another clone: `work`'s commit, on origin alone.
    sandbox.git(
        &repo,
        &["push", "-q", "origin", "work:refs/heads/spec/12-shop"],
    );
    let tip = sandbox.git(&repo, &["rev-parse", "work"]);

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert!(out.stdout.contains(", branch spec/12-shop, "), "{out:?}");
    let created = herdr.requests("worktree.create");
    assert_eq!(created[0]["branch"], "spec/12-shop");
    let worktree = sandbox.path("worktrees/repo/cart");
    assert_eq!(sandbox.git(&worktree, &["rev-parse", "HEAD"]), tip);
    assert_eq!(
        sandbox.git(
            &repo,
            &["rev-parse", "--abbrev-ref", "spec/12-shop@{upstream}"]
        ),
        "origin/spec/12-shop\n"
    );
    assert!(brief_text(&sandbox, "cart").contains("Integration branch: spec/12-shop,"));
}

#[test]
fn two_branches_of_one_spec_are_refused_naming_both() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    sandbox.git(&repo, &["branch", "spec/12-cart", "main"]);
    sandbox.git(&repo, &["branch", "spec/12-shop", "main"]);
    // Neither belongs to spec #120.
    sandbox.git(&repo, &["branch", "spec/120-other", "main"]);

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(
        out.stderr_lines(),
        vec![
            "factory: lead.sh: spec #12 has several branches in repo: spec/12-cart, spec/12-shop; delete all but one, then spawn again"
        ]
    );
    assert_eq!(herdr.count("worktree.create"), 0);
}

#[test]
fn a_spec_lead_needs_a_spec_number() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "the-cart"]);

    assert_eq!(out.code, 2, "{out:?}");
    assert_eq!(
        out.stderr_lines(),
        vec![
            "factory: lead.sh: implement-spec works a spec by its issue number, such as #12, not the-cart"
        ]
    );
    assert_eq!(herdr.count("worktree.create"), 0);
}

#[test]
fn an_implement_lead_still_cuts_factory_slug_from_its_base() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    sandbox.git(&repo, &["branch", "spec/12-cart", "main"]);

    let out = sandbox.factory_in(
        &repo,
        &["lead", "spawn", "cart", "#12", "main", "implement"],
    );

    assert_eq!(out.code, 0, "{out:?}");
    assert!(out.stdout.contains(", branch factory/cart, "), "{out:?}");
    let created = herdr.requests("worktree.create");
    assert_eq!(created[0]["branch"], "factory/cart");
    assert_eq!(created[0]["base"], "main");
    assert!(
        prompt_text(&herdr, 0).starts_with("/implement #12. "),
        "{}",
        prompt_text(&herdr, 0)
    );
    assert!(
        brief_text(&sandbox, "cart")
            .starts_with("Integration branch: factory/cart, already checked out here."),
        "{}",
        brief_text(&sandbox, "cart")
    );
}

/// Spawns `cart` on #12, with real worktrees, and lets it finish: its `lead-end` has landed.
// cfg(test), as the harness is, so clippy lets it unwrap.
#[cfg(test)]
fn finished_cart(sandbox: &Sandbox, herdr: &FakeHerdr, repo: &std::path::Path) {
    let out = sandbox.factory_in(repo, &["lead", "spawn", "cart", "#12"]);
    assert_eq!(out.code, 0, "{out:?}");
    herdr.await_watch("w1:p1");
    fs::write(sandbox.path("state/factory/leads/repo/cart.md"), "done\n").expect("report");
    herdr.status("w1:p1", "idle");
    assert!(
        poll_until(|| !events(sandbox, "lead-end").is_empty()),
        "{:?}",
        sandbox.ledger_lines()
    );
}

#[test]
fn a_spawn_from_inside_the_spec_worktree_reopens_it() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    herdr.real_worktrees(&sandbox);
    let repo = sandbox.repo();
    finished_cart(&sandbox, &herdr, &repo);
    let worktree = sandbox.path("worktrees/repo/cart");

    let out = sandbox.factory_in(&worktree, &["lead", "spawn", "cart-two", "#12"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert!(out.stdout.contains(", branch spec/12-cart, "), "{out:?}");
    // herdr, asked over its socket, has the new lead's workspace on that worktree, and only it:
    // the finished lead's is closed.
    assert_eq!(
        herdr.listed_workspaces(),
        vec![("w2".to_owned(), Some(worktree.display().to_string()))]
    );
    // git, not the fake, says where the branch is: still in that worktree, and only there.
    let listed = sandbox.git(&repo, &["worktree", "list", "--porcelain"]);
    let on_branch: Vec<&str> = listed
        .split("\n\n")
        .filter(|entry| entry.contains("branch refs/heads/spec/12-cart"))
        .collect();
    assert_eq!(on_branch.len(), 1, "{listed}");
    assert!(
        on_branch[0].starts_with(&format!("worktree {}", worktree.display())),
        "{listed}"
    );
    assert_eq!(
        sandbox.git(&worktree, &["branch", "--show-current"]),
        "spec/12-cart\n"
    );
    assert!(
        out.stdout
            .contains(&format!("worktree {}", worktree.display())),
        "{out:?}"
    );
}

#[test]
fn a_spec_spawned_from_another_specs_worktree_starts_at_its_own_base() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    herdr.real_worktrees(&sandbox);
    let repo = sandbox.repo();
    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);
    assert_eq!(out.code, 0, "{out:?}");
    let cart = sandbox.path("worktrees/repo/cart");
    fs::write(cart.join("b.txt"), "b\n").expect("write b.txt");
    sandbox.git(&cart, &["add", "."]);
    sandbox.git(&cart, &["commit", "-q", "-m", "feat: add b"]);
    let main = sandbox.git(&repo, &["rev-parse", "main"]);
    let cart_tip = sandbox.git(&cart, &["rev-parse", "HEAD"]);
    assert_ne!(main, cart_tip);

    // From inside spec #12's worktree: the base is main, not the branch checked out there.
    let out = sandbox.factory_in(&cart, &["lead", "spawn", "pay", "#13"]);
    assert_eq!(out.code, 0, "{out:?}");
    assert!(out.stdout.contains(", branch spec/13-pay, "), "{out:?}");
    assert_eq!(sandbox.git(&repo, &["rev-parse", "spec/13-pay"]), main);

    // Named as the base, spec #12's branch is where the new one starts.
    let out = sandbox.factory_in(&cart, &["lead", "spawn", "ship", "#14", "spec/12-cart"]);
    assert_eq!(out.code, 0, "{out:?}");
    assert!(out.stdout.contains(", branch spec/14-ship, "), "{out:?}");
    assert_eq!(sandbox.git(&repo, &["rev-parse", "spec/14-ship"]), cart_tip);
    // Spec #12's branch stays where its lead left it.
    assert_eq!(sandbox.git(&repo, &["rev-parse", "spec/12-cart"]), cart_tip);
}

#[test]
fn a_spec_branch_in_the_main_checkout_is_refused() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    sandbox.git(&repo, &["checkout", "-q", "-b", "spec/12-cart"]);

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert!(
        out.stderr
            .contains("spec/12-cart is checked out in the main checkout"),
        "{out:?}"
    );
    assert_eq!(
        herdr.count("worktree.create") + herdr.count("worktree.open"),
        0
    );
}

#[test]
fn a_running_lead_is_named_with_75_though_origin_is_out_of_reach() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    herdr.real_worktrees(&sandbox);
    let repo = sandbox.repo();
    with_origin(&sandbox, &repo);
    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);
    assert_eq!(out.code, 0, "{out:?}");
    fs::rename(sandbox.path("origin.git"), sandbox.path("gone.git")).expect("hide origin");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "shop", "#12"]);

    assert_eq!(out.code, 75, "{out:?}");
    assert!(
        out.stderr.contains("lead-cart already works spec #12"),
        "{out:?}"
    );
    // With no branch of the spec here, one isn't cut while origin can't say it has none.
    let out = sandbox.factory_in(&repo, &["lead", "spawn", "shop", "#13"]);
    assert_eq!(out.code, 3, "{out:?}");
    assert!(
        out.stderr
            .contains("cannot look for the branch of spec #13"),
        "{out:?}"
    );
}

#[test]
fn origins_spec_branch_beats_a_stray_one_here() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    herdr.real_worktrees(&sandbox);
    let repo = sandbox.repo();
    with_origin(&sandbox, &repo);
    sandbox.git(
        &repo,
        &["push", "-q", "origin", "work:refs/heads/spec/12-shop"],
    );
    sandbox.git(&repo, &["branch", "spec/12-cart", "main"]);

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert!(out.stdout.contains(", branch spec/12-shop, "), "{out:?}");
}

#[test]
fn a_lead_spawned_on_the_spec_before_spec_branches_still_holds_it() {
    let sandbox = Sandbox::new();
    let _herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    let out = sandbox.factory_in(
        &repo,
        &["lead", "spawn", "cart", "#12", "main", "implement"],
    );
    assert_eq!(out.code, 0, "{out:?}");
    // As an implement-spec lead spawned before spec branches started: on factory/cart.
    seed::rewrite_ledger(&sandbox.ledger(), |lines| {
        let old = lines.replace("\"skill\":\"implement\"", "\"skill\":\"implement-spec\"");
        assert_ne!(old, lines, "{lines}");
        old
    });

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "shop", "#12"]);

    assert_eq!(out.code, 75, "{out:?}");
    assert!(
        out.stderr
            .contains("lead-cart already works spec #12 on factory/cart"),
        "{out:?}"
    );
    // Its implement leads hold no spec.
    let out = sandbox.factory_in(
        &repo,
        &["lead", "spawn", "shop", "#13", "main", "implement"],
    );
    assert_eq!(out.code, 0, "{out:?}");
    let out = sandbox.factory_in(&repo, &["lead", "spawn", "pay", "#13"]);
    assert_eq!(out.code, 0, "{out:?}");
}

#[test]
fn a_lead_from_before_spec_branches_is_named_though_origin_is_out_of_reach() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    with_origin(&sandbox, &repo);
    let out = sandbox.factory_in(
        &repo,
        &["lead", "spawn", "cart", "#12", "main", "implement"],
    );
    assert_eq!(out.code, 0, "{out:?}");
    // As an implement-spec lead spawned before spec branches started kept it.
    seed::rewrite_ledger(&sandbox.ledger(), |lines| {
        lines.replace("\"skill\":\"implement\"", "\"skill\":\"implement-spec\"")
    });
    fs::rename(sandbox.path("origin.git"), sandbox.path("gone.git")).expect("hide origin");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "shop", "#12"]);

    assert_eq!(out.code, 75, "{out:?}");
    assert_eq!(
        out.stderr_lines(),
        vec![
            "factory: lead.sh: lead-cart already works spec #12 on factory/cart in repo; wait for it with factory wait lead cart, then spawn again"
        ]
    );
    // herdr, asked over its socket, has only cart's workspace: none was cut or opened for shop.
    assert_eq!(herdr.listed_workspace_ids(), vec!["w1"]);
}

#[test]
fn a_lead_from_before_spec_branches_is_named_before_an_unknown_base() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    with_origin(&sandbox, &repo);
    let out = sandbox.factory_in(
        &repo,
        &["lead", "spawn", "cart", "#12", "main", "implement"],
    );
    assert_eq!(out.code, 0, "{out:?}");
    // As an implement-spec lead spawned before spec branches started kept it.
    seed::rewrite_ledger(&sandbox.ledger(), |lines| {
        lines.replace("\"skill\":\"implement\"", "\"skill\":\"implement-spec\"")
    });

    // A base the repo doesn't have, with origin in reach and out of it.
    let out = sandbox.factory_in(&repo, &["lead", "spawn", "shop", "#12", "trunk"]);
    assert_eq!(out.code, 75, "{out:?}");
    assert!(
        out.stderr.contains("lead-cart already works spec #12"),
        "{out:?}"
    );
    fs::rename(sandbox.path("origin.git"), sandbox.path("gone.git")).expect("hide origin");
    let out = sandbox.factory_in(&repo, &["lead", "spawn", "shop", "#12", "trunk"]);
    assert_eq!(out.code, 75, "{out:?}");
    assert!(
        out.stderr.contains("lead-cart already works spec #12"),
        "{out:?}"
    );
    assert_eq!(herdr.listed_workspace_ids(), vec!["w1"]);
    // With no lead on the spec, the unknown base is still refused as one, origin out of reach
    // or not.
    let out = sandbox.factory_in(&repo, &["lead", "spawn", "pay", "#13", "trunk"]);
    assert_eq!(out.code, 2, "{out:?}");
    assert!(out.stderr.contains("unknown base: trunk"), "{out:?}");
    fs::rename(sandbox.path("gone.git"), sandbox.path("origin.git")).expect("restore origin");
    let out = sandbox.factory_in(&repo, &["lead", "spawn", "pay", "#13", "trunk"]);
    assert_eq!(out.code, 2, "{out:?}");
    assert!(out.stderr.contains("unknown base: trunk"), "{out:?}");
}

#[test]
fn a_bare_issue_number_spawns_the_same_lead_as_its_hash_ref() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "12"]);

    assert_eq!(out.code, 0, "{out:?}");
    let prompted = herdr.requests("agent.prompt");
    assert_eq!(prompted.len(), 1, "{prompted:?}");
    assert_eq!(prompted[0]["text"], cart_prompt(&sandbox));
    assert_eq!(events(&sandbox, "lead-start")[0]["spec"], "#12");
}

/// `#12` unquoted in a shell is a comment: the spec never arrives, and the refusal says how
/// to write it so it does.
#[test]
fn a_missing_spec_names_the_bare_number_form() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart"]);

    assert_eq!(out.code, 2, "{out:?}");
    assert_eq!(out.stdout, "");
    assert!(
        out.stderr
            .contains("pass the issue number (83), not #83 unquoted"),
        "{out:?}"
    );
    assert_eq!(out.stderr.lines().count(), 1, "{out:?}");
    assert_eq!(herdr.count("worktree.create"), 0);
}

/// Commits a `bun.lock` to `main` of `repo`, which leads cut their worktrees from.
// cfg(test), as the harness is, so clippy lets it unwrap.
#[cfg(test)]
fn lock_with_bun(sandbox: &Sandbox, repo: &std::path::Path) {
    sandbox.git(repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("bun.lock"), "{}\n").expect("write bun.lock");
    sandbox.git(repo, &["add", "bun.lock"]);
    sandbox.git(repo, &["commit", "-q", "-m", "chore: lock"]);
    sandbox.git(repo, &["checkout", "-q", "work"]);
}

#[test]
fn a_new_worktree_with_a_bun_lock_gets_its_deps_installed_before_the_lead_starts() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    herdr.real_worktrees(&sandbox);
    let repo = sandbox.repo();
    lock_with_bun(&sandbox, &repo);
    let worktree = sandbox.path("worktrees/repo/cart");
    // Where bun ran.
    let seen = sandbox.path("bun-saw");
    sandbox.fake(
        "bun",
        &format!(
            "pwd > '{seen}'; echo installed 3 packages",
            seen = seen.display()
        ),
    );

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12", "--json"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(
        sandbox.calls("bun"),
        [["install", "--frozen-lockfile"]],
        "bun runs once, frozen"
    );
    assert_eq!(
        fs::read_to_string(&seen).expect("bun ran").trim(),
        worktree.display().to_string()
    );
    let said: Value = serde_json::from_str(out.stdout.trim()).expect("one JSON line");
    let log = sandbox.path("state/factory/leads/repo/cart.setup.log");
    assert_eq!(
        said["setup"],
        json!({
            "command": "bun install --frozen-lockfile",
            "outcome": "ok",
            "log": log.display().to_string(),
        })
    );
    assert!(
        fs::read_to_string(&log)
            .expect("the setup log")
            .contains("installed 3 packages")
    );
    assert_eq!(events(&sandbox, "lead-start")[0]["setup"], "ok");
    assert_eq!(
        herdr.requests("agent.prompt")[0]["text"],
        cart_prompt(&sandbox)
    );
}

#[test]
fn a_failed_setup_is_reported_and_the_lead_starts_told_of_it() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    herdr.real_worktrees(&sandbox);
    let repo = sandbox.repo();
    lock_with_bun(&sandbox, &repo);
    sandbox.fake("bun", "echo 'lockfile had changes' >&2; exit 1");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12", "--json"]);

    assert_eq!(
        out.code, 0,
        "a failed setup does not stop the spawn: {out:?}"
    );
    let said: Value = serde_json::from_str(out.stdout.trim()).expect("one JSON line");
    let log = sandbox.path("state/factory/leads/repo/cart.setup.log");
    assert_eq!(
        said["setup"],
        json!({
            "command": "bun install --frozen-lockfile",
            "outcome": "failed",
            "reason": "exit 1",
            "log": log.display().to_string(),
        })
    );
    assert!(
        fs::read_to_string(&log)
            .expect("the setup log")
            .contains("lockfile had changes")
    );
    assert_eq!(events(&sandbox, "lead-start")[0]["setup"], "failed");
    assert_eq!(herdr.requests("agent.start").len(), 1);
    assert_eq!(
        herdr.requests("agent.prompt")[0]["text"],
        cart_prompt(&sandbox)
    );
    let brief = brief_text(&sandbox, "cart");
    assert!(
        brief.contains("setup (`bun install --frozen-lockfile`) failed"),
        "{brief}"
    );
    assert!(brief.contains(&log.display().to_string()), "{brief}");
}

#[test]
fn a_failed_setup_shows_on_the_spawn_line() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    herdr.real_worktrees(&sandbox);
    let repo = sandbox.repo();
    lock_with_bun(&sandbox, &repo);
    sandbox.fake("bun", "exit 1");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert!(out.stdout.contains("setup failed"), "{out:?}");
    let named = out.stdout.trim_end().rsplit(' ').next().expect("a file");
    let details = fs::read_to_string(named).unwrap_or_else(|_| out.stdout.clone());
    assert!(details.contains("cart.setup.log"), "{details}");
}

#[test]
fn the_repos_configured_setup_runs_in_place_of_bun() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    herdr.real_worktrees(&sandbox);
    let repo = sandbox.repo();
    lock_with_bun(&sandbox, &repo);
    sandbox.fake("bun", "exit 0");
    configure(&sandbox, "[lead.setup]\nrepo = \"touch readied\"\n");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12", "--json"]);

    assert_eq!(out.code, 0, "{out:?}");
    let worktree = sandbox.path("worktrees/repo/cart");
    assert_eq!(
        sandbox.git(&worktree, &["status", "--porcelain", "--", "readied"]),
        "?? readied\n"
    );
    assert!(sandbox.calls("bun").is_empty());
    let said: Value = serde_json::from_str(out.stdout.trim()).expect("one JSON line");
    assert_eq!(said["setup"]["command"], "touch readied");
    assert_eq!(said["setup"]["outcome"], "ok");
}

#[test]
fn an_empty_configured_setup_leaves_even_a_bun_repo_alone() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    herdr.real_worktrees(&sandbox);
    let repo = sandbox.repo();
    lock_with_bun(&sandbox, &repo);
    sandbox.fake("bun", "exit 0");
    configure(&sandbox, "[lead.setup]\nrepo = \"\"\n");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12", "--json"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert!(sandbox.calls("bun").is_empty());
    let said: Value = serde_json::from_str(out.stdout.trim()).expect("one JSON line");
    assert_eq!(said.get("setup"), None, "{said}");
    assert_eq!(events(&sandbox, "lead-start")[0]["setup"], "none");
}

#[test]
fn a_repo_without_a_bun_lock_spawns_with_no_setup() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    herdr.real_worktrees(&sandbox);
    let repo = sandbox.repo();
    sandbox.fake("bun", "exit 0");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12", "--json"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert!(sandbox.calls("bun").is_empty());
    let said: Value = serde_json::from_str(out.stdout.trim()).expect("one JSON line");
    assert_eq!(said.get("setup"), None, "{said}");
    assert!(
        !sandbox
            .path("state/factory/leads/repo/cart.setup.log")
            .exists()
    );
    assert_eq!(events(&sandbox, "lead-start")[0]["setup"], "none");
}

#[test]
fn what_a_setup_leaves_running_is_killed_once_it_exits() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    herdr.real_worktrees(&sandbox);
    let repo = sandbox.repo();
    let pid = sandbox.path("straggler.pid");
    configure(
        &sandbox,
        &format!(
            "[lead.setup]\nrepo = \"sleep 300 & echo $! > '{}'\"\n",
            pid.display()
        ),
    );

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12", "--json"]);

    assert_eq!(out.code, 0, "{out:?}");
    let said: Value = serde_json::from_str(out.stdout.trim()).expect("one JSON line");
    assert_eq!(said["setup"]["outcome"], "ok", "{said}");
    let pid = fs::read_to_string(&pid).expect("the setup wrote its straggler's pid");
    // As ps tells it: a state, or none for a process gone; Z is one gone but not yet reaped.
    let runs = |pid: &str| {
        let said = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", pid])
            .output()
            .expect("run ps");
        let state = String::from_utf8_lossy(&said.stdout).trim().to_owned();
        !state.is_empty() && !state.starts_with('Z')
    };
    assert!(
        poll_until(|| !runs(pid.trim())),
        "the setup's backgrounded sleep {} still runs",
        pid.trim()
    );
}
