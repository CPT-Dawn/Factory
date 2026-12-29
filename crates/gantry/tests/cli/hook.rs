//! `gantry hook`: Claude Code's hook JSON on stdin, answered in its hook protocol.
//!
//! The rules are table-tested in gantry-core; these tests pin the protocol around them.

use serde_json::{Value, json};

use crate::support::proc::{
    AGENT_CGROUP, CI_JOB_CGROUP, FakeProc, STACK_CGROUP, configure_ci_slice,
};
use crate::support::{Run, Sandbox};

pub(crate) fn pre_tool(sandbox: &Sandbox, call: &Value) -> Run {
    sandbox.gantry_stdin(&["hook", "pre-tool"], &call.to_string())
}

fn bash(command: &str) -> Value {
    json!({
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": {"command": command},
    })
}

/// The one JSON object a hook that refuses prints on stdout.
fn answer(out: &Run) -> Value {
    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(out.stdout_lines().len(), 1, "{out:?}");
    assert_eq!(out.stderr, "", "{out:?}");
    serde_json::from_str(&out.stdout).unwrap()
}

#[test]
fn pre_tool_denies_npm_in_claude_codes_protocol() {
    let sandbox = Sandbox::new();

    let out = pre_tool(&sandbox, &bash("npm install left-pad"));

    let said = answer(&out);
    let verdict = &said["hookSpecificOutput"];
    assert_eq!(verdict["hookEventName"], "PreToolUse");
    assert_eq!(verdict["permissionDecision"], "deny");
    let reason = verdict["permissionDecisionReason"].as_str().unwrap();
    assert!(reason.contains("bun"), "{reason}");
}

#[test]
fn pre_tool_denies_a_machine_wide_kill_even_with_the_npm_escape_set() {
    let sandbox = Sandbox::new().env("GANTRY_ALLOW_NPM", "1");

    let out = pre_tool(&sandbox, &bash("pkill -f 'gantry daemon'"));

    let said = answer(&out);
    assert_eq!(said["hookSpecificOutput"]["permissionDecision"], "deny");
    let reason = said["hookSpecificOutput"]["permissionDecisionReason"]
        .as_str()
        .unwrap();
    assert!(reason.contains("pgrep -af"), "{reason}");
}

#[test]
fn pre_tool_lets_a_kill_of_one_pid_through() {
    let sandbox = Sandbox::new();

    let out = pre_tool(&sandbox, &bash("kill 4242"));

    assert_eq!(
        (out.code, out.stdout.as_str(), out.stderr.as_str()),
        (0, "", "")
    );
}

/// A fake /proc with one process of the agent's and one of a CI job's, whose name holds a byte
/// that is not UTF-8, in a sandbox whose machine config names the CI slice.
fn fake_proc(sandbox: &Sandbox) -> std::path::PathBuf {
    configure_ci_slice(sandbox, "ci.slice");
    let proc = FakeProc::new(sandbox);
    proc.process(1001, b"1001 (sleep) S 999 1000 1000", AGENT_CGROUP);
    let job = proc.process(2001, b"2001 (job \xff) x) S 1999 2000 2000", CI_JOB_CGROUP);
    // Real, effective, saved and filesystem UIDs: the real one is not the directory's owner.
    // Its name, first, holds a byte that is not UTF-8.
    std::fs::write(
        job.join("status"),
        b"Name:\tjob \xff\nUid:\t4242\t0\t0\t0\n",
    )
    .unwrap();
    proc.root().to_path_buf()
}

#[test]
fn pre_tool_denies_a_kill_of_a_ci_jobs_process_saying_why() {
    let sandbox = Sandbox::new();
    let proc = fake_proc(&sandbox);
    let sandbox = sandbox.env("GANTRY_PROC_DIR", &proc);

    let out = pre_tool(&sandbox, &bash("kill -9 1001 2001"));

    let said = answer(&out);
    assert_eq!(said["hookSpecificOutput"]["permissionDecision"], "deny");
    let reason = said["hookSpecificOutput"]["permissionDecisionReason"]
        .as_str()
        .unwrap();
    assert!(
        reason.contains("2001") && reason.contains("in ci.slice") && !reason.contains("PeekaBus"),
        "{reason}"
    );
}

#[test]
fn pre_tool_lets_a_kill_of_a_ci_jobs_process_through_with_no_ci_slice_configured() {
    for slice in [None, Some("other-ci.slice")] {
        let sandbox = Sandbox::new();
        let proc = fake_proc(&sandbox);
        match slice {
            // No machine config at all: no CI here.
            None => std::fs::remove_file(sandbox.path("config/devlab/config.json")).unwrap(),
            Some(slice) => configure_ci_slice(&sandbox, slice),
        }
        let sandbox = sandbox.env("GANTRY_PROC_DIR", &proc);

        let out = pre_tool(&sandbox, &bash("kill -9 2001"));

        assert_eq!(
            (out.code, out.stdout.as_str(), out.stderr.as_str()),
            (0, "", ""),
            "{slice:?}"
        );
    }
}

#[test]
fn pre_tool_denies_a_kill_of_a_stacks_process_with_or_without_a_ci_slice() {
    for slice in [None, Some("ci.slice")] {
        let sandbox = Sandbox::new();
        // None: a fresh sandbox has no machine config at all, so no CI.
        if let Some(slice) = slice {
            configure_ci_slice(&sandbox, slice);
        }
        assert_eq!(
            sandbox.path("config/devlab/config.json").exists(),
            slice.is_some()
        );
        let proc = FakeProc::new(&sandbox);
        proc.process(3001, b"3001 (postgres) S 2999 3001 3001", STACK_CGROUP);
        let sandbox = sandbox.env("GANTRY_PROC_DIR", proc.root());

        let out = pre_tool(&sandbox, &bash("kill -9 3001"));

        let said = answer(&out);
        assert_eq!(said["hookSpecificOutput"]["permissionDecision"], "deny");
        let reason = said["hookSpecificOutput"]["permissionDecisionReason"]
            .as_str()
            .unwrap();
        assert!(
            reason.contains("PID 3001") && reason.contains("a stack's process (in stacks.slice)"),
            "{slice:?}: {reason}"
        );
    }
}

#[test]
fn pre_tool_reads_a_processs_real_uid_from_its_status_for_pkill_capital_u() {
    let sandbox = Sandbox::new();
    let proc = fake_proc(&sandbox);
    let sandbox = sandbox.env("GANTRY_PROC_DIR", &proc);

    let out = pre_tool(&sandbox, &bash("pkill -U 4242 x"));

    let said = answer(&out);
    let reason = said["hookSpecificOutput"]["permissionDecisionReason"]
        .as_str()
        .unwrap();
    assert!(reason.contains("PID 2001"), "{reason}");
}

#[test]
fn pre_tool_lets_a_kill_of_the_agents_own_process_through() {
    let sandbox = Sandbox::new();
    let proc = fake_proc(&sandbox);
    let faked = Sandbox::new().env("GANTRY_PROC_DIR", &proc);
    // The real /proc: the test's own process.
    let real = Sandbox::new();

    for (sandbox, command) in [
        (&faked, "kill -9 1001".to_owned()),
        (&real, format!("kill {}", std::process::id())),
    ] {
        let out = pre_tool(sandbox, &bash(&command));
        assert_eq!(
            (out.code, out.stdout.as_str(), out.stderr.as_str()),
            (0, "", ""),
            "{command}"
        );
    }
}

#[test]
fn pre_tool_says_nothing_to_a_call_it_allows() {
    let sandbox = Sandbox::new();

    let out = pre_tool(&sandbox, &bash("bun install"));

    assert_eq!(
        (out.code, out.stdout.as_str(), out.stderr.as_str()),
        (0, "", "")
    );
}

/// An `Agent` call at `effort`, from a session at max; `id` says who made it.
fn agent(effort: Option<&str>, id: &str) -> Value {
    let mut input = json!({"description": "probe", "prompt": "say hi"});
    if let Some(effort) = effort {
        input["effort"] = json!(effort);
    }
    json!({
        "hook_event_name": "PreToolUse",
        "tool_name": "Agent",
        "tool_input": input,
        "tool_use_id": id,
        "effort": {"level": "max"},
    })
}

/// Asserts that the hook refuses `call` and says which efforts to use.
#[track_caller]
fn refuses_max(call: &Value) {
    let said = answer(&pre_tool(&Sandbox::new(), call));
    let verdict = &said["hookSpecificOutput"];
    assert_eq!(verdict["permissionDecision"], "deny", "{said}");
    let reason = verdict["permissionDecisionReason"].as_str().unwrap();
    assert!(reason.contains("low, medium, high or xhigh"), "{reason}");
}

#[test]
fn pre_tool_denies_an_agent_call_at_max() {
    refuses_max(&agent(Some("max"), "toolu_01abc"));
}

#[test]
fn pre_tool_denies_an_agent_call_at_max_that_a_repl_script_makes() {
    // The id Claude Code gives a call a script makes, as a headless session showed it.
    refuses_max(&agent(Some("max"), "toolu_cc_0b6205ca"));
}

#[test]
fn pre_tool_leaves_the_owners_own_effort_alone() {
    let sandbox = Sandbox::new();
    let mut shell = bash("bun install");
    shell["effort"] = json!({"level": "max"});

    for call in [
        shell,
        agent(None, "toolu_01abc"),
        agent(Some("xhigh"), "toolu_01abc"),
    ] {
        let out = pre_tool(&sandbox, &call);

        assert_eq!((out.code, out.stdout.as_str()), (0, ""), "{call}: {out:?}");
    }
}

#[test]
fn pre_tool_lets_npm_through_when_the_escape_variable_is_set() {
    let sandbox = Sandbox::new().env("GANTRY_ALLOW_NPM", "1");

    let out = pre_tool(&sandbox, &bash("npm install"));

    assert_eq!((out.code, out.stdout.as_str()), (0, ""), "{out:?}");
}

#[test]
fn a_hook_that_cannot_read_its_input_fails_open_with_one_line() {
    let sandbox = Sandbox::new();

    for hook in ["pre-tool", "permission-request"] {
        for input in ["", "not json", "[1]"] {
            let out = sandbox.gantry_stdin(&["hook", hook], input);

            // Exit 2 would block the tool call; 3 only shows the line.
            assert_eq!(out.code, 3, "{hook} {input:?}: {out:?}");
            assert_eq!(out.stdout, "", "{hook} {input:?}");
            assert_eq!(out.stderr_lines().len(), 1, "{hook} {input:?}: {out:?}");
            assert!(out.stderr.starts_with("gantry: hook input"), "{out:?}");
        }
    }
}

#[test]
fn pre_tool_denies_a_repl_script_that_uses_process() {
    let sandbox = Sandbox::new();
    let call = json!({
        "hook_event_name": "PreToolUse",
        "tool_name": "REPL",
        "tool_input": {"code": "const home = process.env.HOME;", "description": "x"},
    });

    let out = pre_tool(&sandbox, &call);

    let said = answer(&out);
    assert_eq!(said["hookSpecificOutput"]["permissionDecision"], "deny");
    let reason = said["hookSpecificOutput"]["permissionDecisionReason"]
        .as_str()
        .unwrap();
    assert!(
        reason.contains("process") && reason.contains("printenv"),
        "{reason}"
    );
}

fn repl(code: &str) -> Value {
    json!({
        "hook_event_name": "PreToolUse",
        "tool_name": "REPL",
        "tool_input": {"code": code, "description": "x"},
    })
}

/// The call Claude Code reports for a `$` call a REPL script makes with `.timeout(timeout)`.
fn call_in_script(command: &str, timeout: u64) -> Value {
    json!({
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": {"command": command, "timeout": timeout},
        "tool_use_id": "repl_bdb0a6f8-fefe-4890-931d-af3003fbfa66",
    })
}

#[test]
fn pre_tool_adds_the_verify_hint_to_a_push_with_a_short_timeout() {
    let sandbox = Sandbox::new();

    let out = pre_tool(
        &sandbox,
        &call_in_script("git push -u origin HEAD", 300_000),
    );

    let said = answer(&out);
    let verdict = &said["hookSpecificOutput"];
    assert_eq!(verdict["hookEventName"], "PreToolUse");
    assert_eq!(verdict.get("permissionDecision"), None, "{said}");
    let context = verdict["additionalContext"].as_str().unwrap();
    assert!(
        context.contains("pre-push hook runs verify") && context.contains(".timeout(900000)"),
        "{context}"
    );
}

#[test]
fn pre_tool_tells_an_agent_once_that_the_ci_jobs_need_no_call_per_run() {
    let sandbox = Sandbox::new();
    let call = |agent: &str| {
        let mut call = json!({
            "hook_event_name": "PreToolUse",
            "session_id": "session-1",
            "tool_name": "Bash",
            "tool_input": {"command": "for id in $(cat ids); do gh api repos/o/r/actions/runs/$id/jobs; done"},
        });
        if !agent.is_empty() {
            call["agent_id"] = json!(agent);
        }
        pre_tool(&sandbox, &call)
    };

    // A subagent reads none of what its session was told.
    for agent in ["", "agent-1"] {
        assert!(context_of(&call(agent)).contains("gantry stats jobs --repo"));
        let again = call(agent);
        assert_eq!((again.code, again.stdout.as_str()), (0, ""), "{again:?}");
    }
}

/// The context beside a call the hook lets through.
fn context_of(out: &Run) -> String {
    let said = answer(out);
    let verdict = &said["hookSpecificOutput"];
    assert_eq!(verdict.get("permissionDecision"), None, "{said}");
    verdict["additionalContext"].as_str().unwrap().to_owned()
}

#[test]
fn pre_tool_names_the_push_timeout_the_config_gives() {
    let sandbox = Sandbox::new();
    config(&sandbox, "[guard]\npush_timeout_ms = 700000\n");

    let context = context_of(&pre_tool(&sandbox, &call_in_script("git push", 600_000)));
    assert!(context.contains(".timeout(700000)"), "{context}");
    let out = pre_tool(&sandbox, &call_in_script("git push", 700_000));
    assert_eq!((out.code, out.stdout.as_str()), (0, ""), "{out:?}");

    // A push timeout the Bash tool can give is named as its timeout.
    config(&sandbox, "[guard]\npush_timeout_ms = 500000\n");
    let context = context_of(&pre_tool(&sandbox, &bash("git push")));
    assert!(
        context.contains("timeout: 500000") && context.contains("run_in_background: true"),
        "{context}"
    );
}

#[test]
fn a_guard_table_the_hook_cannot_read_keeps_the_default_and_the_guards() {
    let sandbox = Sandbox::new();
    for text in [
        "[guard]\npush_timeout_ms = \"soon\"\n",
        "[guard]\npush_timeout_ms = 0\n",
        "[guard]\npush_budget = 5\n",
    ] {
        config(&sandbox, text);

        let context = context_of(&pre_tool(&sandbox, &call_in_script("git push", 1000)));
        assert!(context.contains(".timeout(900000)"), "{text}: {context}");
        let said = answer(&pre_tool(&sandbox, &bash("npm install left-pad")));
        assert_eq!(
            said["hookSpecificOutput"]["permissionDecision"], "deny",
            "{text}"
        );
    }
}

#[test]
fn pre_tool_lets_a_push_given_its_time_through_in_silence() {
    let sandbox = Sandbox::new();

    for call in [
        repl("await $`git push`.timeout(900000)"),
        call_in_script("git push", 900_000),
    ] {
        let out = pre_tool(&sandbox, &call);

        assert_eq!(
            (out.code, out.stdout.as_str(), out.stderr.as_str()),
            (0, "", ""),
            "{call}"
        );
    }
}

#[test]
fn pre_tool_denies_a_repl_wait_loop_a_bash_burner_and_an_rm_under_a_variable() {
    let sandbox = Sandbox::new();
    for (call, fix) in [
        (
            repl("for (const pr of prs) await $`gantry wait ci ${pr}`;"),
            "one wait per REPL call.",
        ),
        (bash("while :; do :; done"), "CPUQuota=200%"),
        (bash("rm -rf \"$D\"/*"), "${D:?}"),
    ] {
        let out = pre_tool(&sandbox, &call);

        let said = answer(&out);
        assert_eq!(said["hookSpecificOutput"]["permissionDecision"], "deny");
        let reason = said["hookSpecificOutput"]["permissionDecisionReason"]
            .as_str()
            .unwrap();
        assert!(reason.contains(fix), "{reason}");
    }
}

fn post_tool(sandbox: &Sandbox, stdout: &str) -> Run {
    let call = json!({
        "hook_event_name": "PostToolUse",
        "tool_name": "Bash",
        "tool_input": {"command": "cat big.txt"},
        "tool_response": {"stdout": stdout, "stderr": "", "interrupted": false},
    });
    sandbox.gantry_stdin(&["hook", "post-tool"], &call.to_string())
}

#[test]
fn post_tool_answers_a_long_result_in_claude_codes_protocol() {
    let sandbox = Sandbox::new();

    let out = post_tool(&sandbox, &"x".repeat(20_500));

    let said = answer(&out);
    // A note beside the result for the model, not a "blocking error" shown to the user.
    assert_eq!(said.get("decision"), None, "{said}");
    assert_eq!(said.get("reason"), None, "{said}");
    let note = &said["hookSpecificOutput"];
    assert_eq!(note["hookEventName"], "PostToolUse");
    let context = note["additionalContext"].as_str().unwrap();
    assert!(
        context.contains("rg -n") && context.contains("20500"),
        "{context}"
    );
}

#[test]
fn post_tool_lets_a_result_of_a_dozen_thousand_characters_pass() {
    let sandbox = Sandbox::new();

    let out = post_tool(&sandbox, &"x".repeat(12_500));

    assert_eq!(
        (out.code, out.stdout.as_str(), out.stderr.as_str()),
        (0, "", "")
    );
}

#[test]
fn post_tool_says_nothing_to_a_short_result() {
    let sandbox = Sandbox::new();

    let out = post_tool(&sandbox, "ok");

    assert_eq!(
        (out.code, out.stdout.as_str(), out.stderr.as_str()),
        (0, "", "")
    );
}

pub(crate) fn config(sandbox: &Sandbox, text: &str) {
    let dir = sandbox.path("config/gantry");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("config.toml"), text).unwrap();
}

fn subagent_stop(sandbox: &Sandbox, agent: &str, report: &str, active: bool) -> Run {
    let call = json!({
        "hook_event_name": "SubagentStop",
        "session_id": "session-1",
        "agent_id": format!("{agent}-1"),
        "agent_type": agent,
        "stop_hook_active": active,
        "last_assistant_message": report,
    });
    sandbox.gantry_stdin(&["hook", "subagent-stop"], &call.to_string())
}

const SIX_LINES: &str = "one\ntwo\nthree\nfour\nfive\nsix";

#[test]
fn subagent_stop_sends_a_long_report_back_in_claude_codes_protocol() {
    let sandbox = Sandbox::new();
    config(
        &sandbox,
        "[hook.report]\nmax_lines = 40\n[hook.report.agent.implementer]\nmax_lines = 5\n",
    );

    let out = subagent_stop(&sandbox, "implementer", SIX_LINES, false);

    let said = answer(&out);
    assert_eq!(said["decision"], "block");
    let reason = said["reason"].as_str().unwrap();
    assert!(
        reason.contains("6 lines") && reason.contains('5'),
        "{reason}"
    );
    // Another agent type has the default template, which this report fits.
    let out = subagent_stop(&sandbox, "merger", SIX_LINES, false);
    assert_eq!((out.code, out.stdout.as_str()), (0, ""), "{out:?}");
}

#[test]
fn subagent_stop_lets_the_report_go_when_it_sent_it_back_once() {
    let sandbox = Sandbox::new();
    config(&sandbox, "[hook.report]\nmax_lines = 5\n");

    assert_eq!(
        answer(&subagent_stop(&sandbox, "implementer", SIX_LINES, false))["decision"],
        "block"
    );
    // Still too long after the revision this hook asked for: asking again would never end.
    let out = subagent_stop(&sandbox, "implementer", SIX_LINES, true);
    assert_eq!(
        (out.code, out.stdout.as_str(), out.stderr.as_str()),
        (0, "", ""),
        "{out:?}"
    );
    // The next time it stops of its own accord, the template holds again.
    assert_eq!(
        answer(&subagent_stop(&sandbox, "implementer", SIX_LINES, false))["decision"],
        "block"
    );
}

#[test]
fn subagent_stop_holds_the_template_when_another_hook_kept_the_agent_going() {
    let sandbox = Sandbox::new();
    config(&sandbox, "[hook.report]\nmax_lines = 5\n");
    // This hook sent another agent back, which is no reason to let this one go.
    assert_eq!(
        answer(&subagent_stop(&sandbox, "merger", SIX_LINES, false))["decision"],
        "block"
    );

    let out = subagent_stop(&sandbox, "implementer", SIX_LINES, true);

    assert_eq!(answer(&out)["decision"], "block");
}

#[test]
fn subagent_stop_without_a_configured_template_sets_no_limit() {
    let sandbox = Sandbox::new();

    let out = subagent_stop(&sandbox, "implementer", &"line\n".repeat(500), false);

    assert_eq!(
        (out.code, out.stdout.as_str(), out.stderr.as_str()),
        (0, "", "")
    );
}

#[test]
fn a_broken_config_fails_open_with_the_file_and_the_line() {
    let sandbox = Sandbox::new();
    config(&sandbox, "[hook.report]\nmax_lines = \"five\"\n");

    let out = subagent_stop(&sandbox, "implementer", SIX_LINES, false);

    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(out.stdout, "");
    assert_eq!(out.stderr_lines().len(), 1, "{out:?}");
    assert!(
        out.stderr.contains("config.toml line 2") && out.stderr.contains("fix the config"),
        "{out:?}"
    );
}

pub(crate) const OWNER: &str = "owner@example.invalid";

/// The owner's list, where Gantry reads it: in its data directory, not in the config.
pub(crate) fn address_list(sandbox: &Sandbox) -> std::path::PathBuf {
    sandbox.path("home/.local/share/gantry/private-addresses")
}

pub(crate) fn leak_config(sandbox: &Sandbox) {
    private_addresses(sandbox, &format!("{OWNER}\n"));
}

pub(crate) fn private_addresses(sandbox: &Sandbox, text: &str) {
    let list = address_list(sandbox);
    std::fs::create_dir_all(list.parent().unwrap()).unwrap();
    std::fs::write(list, text).unwrap();
}

/// A Bash call in `dir`, run in the background, so a push the hook lets through gets no verify
/// hint beside it.
pub(crate) fn bash_in(dir: &std::path::Path, command: &str) -> Value {
    json!({
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "cwd": dir,
        "tool_input": {"command": command, "run_in_background": true},
    })
}

/// A repo whose index adds a file with the private address in it.
fn repo_staging_the_address(sandbox: &Sandbox) -> std::path::PathBuf {
    let repo = sandbox.repo();
    std::fs::write(repo.join("notes.txt"), format!("mail {OWNER} for access\n")).unwrap();
    sandbox.git(&repo, &["add", "notes.txt"]);
    repo
}

fn denied_for_the_address(out: &Run) {
    let said = answer(out);
    assert_eq!(said["hookSpecificOutput"]["permissionDecision"], "deny");
    let reason = said["hookSpecificOutput"]["permissionDecisionReason"]
        .as_str()
        .unwrap();
    assert!(reason.contains("notes.txt"), "{reason}");
    assert!(
        !reason.contains(OWNER),
        "the address stays out of the line: {reason}"
    );
}

#[test]
fn pre_tool_denies_a_commit_whose_staged_diff_has_the_private_address() {
    let sandbox = Sandbox::new();
    leak_config(&sandbox);
    let repo = repo_staging_the_address(&sandbox);

    let out = pre_tool(&sandbox, &bash_in(&repo, "git commit -m 'feat: mail'"));

    denied_for_the_address(&out);
}

/// A repo whose branches are on a bare remote, `origin`, as they are now.
pub(crate) fn repo_with_a_remote(sandbox: &Sandbox) -> std::path::PathBuf {
    let repo = sandbox.repo();
    let remote = sandbox.path("remote.git");
    let remote = remote.to_str().unwrap();
    sandbox.git(&repo, &["init", "-q", "--bare", remote]);
    sandbox.git(&repo, &["remote", "add", "origin", remote]);
    sandbox.git(&repo, &["push", "-q", "origin", "main", "work"]);
    repo
}

/// Commits `file` with `content` on the branch checked out; the commit's short sha.
pub(crate) fn commit_file(
    sandbox: &Sandbox,
    repo: &std::path::Path,
    file: &str,
    content: &str,
) -> String {
    std::fs::write(repo.join(file), content).unwrap();
    sandbox.git(repo, &["add", file]);
    sandbox.git(repo, &["commit", "-q", "-m", &format!("feat: {file}")]);
    sandbox
        .git(repo, &["rev-parse", "--short", "HEAD"])
        .trim()
        .to_owned()
}

/// The refusal names the commit that leaks, and its file, never the address.
fn denied_naming(out: &Run, commit: &str) {
    let reason = reason_of(out);
    assert!(
        reason.contains(commit) && reason.contains("notes.txt"),
        "{reason}"
    );
    assert!(!reason.contains(OWNER), "{reason}");
}

#[test]
fn a_push_is_refused_naming_the_commit_that_adds_the_address() {
    let sandbox = Sandbox::new();
    leak_config(&sandbox);
    let repo = repo_with_a_remote(&sandbox);
    // The commit before the last one leaks; the last one is clean.
    let leak = commit_file(&sandbox, &repo, "notes.txt", &format!("mail {OWNER}\n"));
    let clean = commit_file(&sandbox, &repo, "clean.txt", "fine\n");

    for command in [
        "git push origin work",
        "git push",
        "git push origin HEAD:work",
    ] {
        let out = pre_tool(&sandbox, &bash_in(&repo, command));
        denied_naming(&out, &leak);
        assert!(!reason_of(&out).contains(&clean), "{command}");
    }
    // With an upstream, a bare push goes where it says.
    sandbox.git(&repo, &["branch", "-q", "-u", "origin/work"]);
    denied_naming(&pre_tool(&sandbox, &bash_in(&repo, "git push")), &leak);
}

#[test]
fn a_push_to_an_existing_branch_checks_only_what_the_remote_branch_lacks() {
    let sandbox = Sandbox::new();
    leak_config(&sandbox);
    let repo = repo_with_a_remote(&sandbox);
    commit_file(&sandbox, &repo, "notes.txt", &format!("mail {OWNER}\n"));
    // Already on the remote: this push does not send it.
    sandbox.git(&repo, &["push", "-q", "origin", "work"]);
    commit_file(&sandbox, &repo, "clean.txt", "fine\n");

    allowed(&pre_tool(&sandbox, &bash_in(&repo, "git push origin work")));
}

#[test]
fn a_clean_bash_push_in_the_foreground_gets_the_verify_hint() {
    let sandbox = Sandbox::new();
    leak_config(&sandbox);
    let repo = repo_with_a_remote(&sandbox);
    commit_file(&sandbox, &repo, "clean.txt", "fine\n");
    let mut call = bash_in(&repo, "git push origin work");
    call["tool_input"]
        .as_object_mut()
        .unwrap()
        .remove("run_in_background");

    let out = pre_tool(&sandbox, &call);

    let said = answer(&out);
    let verdict = &said["hookSpecificOutput"];
    assert_eq!(verdict.get("permissionDecision"), None, "{said}");
    let context = verdict["additionalContext"].as_str().unwrap();
    assert!(
        context.contains("900000") && context.contains("run_in_background: true"),
        "{context}"
    );
}

#[test]
fn a_leaking_bash_push_is_refused_with_no_hint_in_the_way() {
    let sandbox = Sandbox::new();
    leak_config(&sandbox);
    let repo = repo_with_a_remote(&sandbox);
    commit_file(&sandbox, &repo, "notes.txt", &format!("mail {OWNER}\n"));
    let mut call = bash_in(&repo, "git push origin work");
    call["tool_input"]
        .as_object_mut()
        .unwrap()
        .remove("run_in_background");

    let out = pre_tool(&sandbox, &call);

    assert!(reason_of(&out).contains("notes.txt"), "{out:?}");
}

#[test]
fn a_bare_push_goes_where_the_branch_pushes_to() {
    let sandbox = Sandbox::new();
    leak_config(&sandbox);
    let repo = repo_with_a_remote(&sandbox);
    let fork = sandbox.path("fork.git");
    let fork = fork.to_str().unwrap();
    sandbox.git(&repo, &["init", "-q", "--bare", fork]);
    sandbox.git(&repo, &["remote", "add", "fork", fork]);
    sandbox.git(&repo, &["push", "-q", "fork", "main"]);
    commit_file(&sandbox, &repo, "notes.txt", &format!("mail {OWNER}\n"));
    // origin has the leak already; the fork does not.
    sandbox.git(&repo, &["push", "-q", "origin", "work"]);

    for pushes_to in [
        "branch.work.pushRemote",
        "branch.work.remote",
        "remote.pushDefault",
    ] {
        sandbox.git(&repo, &["config", pushes_to, "fork"]);

        let out = pre_tool(&sandbox, &bash_in(&repo, "git push"));

        assert!(
            reason_of(&out).contains("notes.txt"),
            "{pushes_to}: {out:?}"
        );
        sandbox.git(&repo, &["config", "--unset", pushes_to]);
    }
    allowed(&pre_tool(&sandbox, &bash_in(&repo, "git push")));
}

#[test]
fn a_new_branch_push_checks_every_commit_on_no_remote_ref() {
    let sandbox = Sandbox::new();
    leak_config(&sandbox);
    let repo = repo_with_a_remote(&sandbox);
    // The leak is on work, which has not been pushed since; feature starts after it.
    let leak = commit_file(&sandbox, &repo, "notes.txt", &format!("mail {OWNER}\n"));
    sandbox.git(&repo, &["checkout", "-q", "-b", "feature"]);
    commit_file(&sandbox, &repo, "clean.txt", "fine\n");

    let out = pre_tool(&sandbox, &bash_in(&repo, "git push -u origin feature"));
    denied_naming(&out, &leak);

    // Once a remote ref has the leak, a new branch on top of it does not send it.
    sandbox.git(&repo, &["push", "-q", "origin", "work:elsewhere"]);
    allowed(&pre_tool(
        &sandbox,
        &bash_in(&repo, "git push -u origin feature"),
    ));
}

#[test]
fn a_push_of_every_branch_checks_each_of_them() {
    let sandbox = Sandbox::new();
    leak_config(&sandbox);
    let repo = repo_with_a_remote(&sandbox);
    sandbox.git(&repo, &["checkout", "-q", "-b", "other"]);
    let leak = commit_file(&sandbox, &repo, "notes.txt", &format!("mail {OWNER}\n"));
    sandbox.git(&repo, &["checkout", "-q", "work"]);
    sandbox.git(&repo, &["tag", "-a", "-m", "v1", "v1", "other"]);

    allowed(&pre_tool(&sandbox, &bash_in(&repo, "git push origin work")));
    for command in [
        "git push --all origin",
        "git push origin \"$BRANCH\"",
        "git push --tags origin",
        "git push origin v1",
    ] {
        denied_naming(&pre_tool(&sandbox, &bash_in(&repo, command)), &leak);
    }
}

#[test]
fn a_push_that_deletes_a_branch_checks_nothing() {
    let sandbox = Sandbox::new();
    leak_config(&sandbox);
    let repo = repo_with_a_remote(&sandbox);
    commit_file(&sandbox, &repo, "notes.txt", &format!("mail {OWNER}\n"));

    for command in [
        "git push origin --delete work",
        "git push origin :work",
        "git push -d origin work",
    ] {
        allowed(&pre_tool(&sandbox, &bash_in(&repo, command)));
    }
}

#[test]
fn a_push_whose_commits_cannot_be_read_is_denied_with_what_to_do() {
    let sandbox = Sandbox::new();
    leak_config(&sandbox);
    let repo = repo_with_a_remote(&sandbox);
    commit_file(&sandbox, &repo, "notes.txt", "fine\n");
    // The file's content is gone from the object store.
    let blob = sandbox.git(&repo, &["rev-parse", "HEAD:notes.txt"]);
    let (dir, file) = blob.trim().split_at(2);
    std::fs::remove_file(repo.join(".git/objects").join(dir).join(file)).unwrap();

    let out = pre_tool(&sandbox, &bash_in(&repo, "git push origin work"));

    let reason = reason_of(&out);
    assert!(
        reason.starts_with("The hook could not read what this push would send"),
        "{reason}"
    );
}

#[test]
fn a_push_sends_commits_and_not_what_is_staged() {
    let sandbox = Sandbox::new();
    leak_config(&sandbox);
    let repo = repo_with_a_remote(&sandbox);
    std::fs::write(repo.join("notes.txt"), format!("mail {OWNER}\n")).unwrap();
    sandbox.git(&repo, &["add", "notes.txt"]);

    allowed(&pre_tool(&sandbox, &bash_in(&repo, "git push origin work")));
    // The commit before it still checks what it takes along.
    denied_for_the_address(&pre_tool(
        &sandbox,
        &bash_in(&repo, "git commit -m x && git push origin work"),
    ));
}

#[test]
fn pre_tool_lets_a_commit_through_when_the_staged_diff_is_clean() {
    let sandbox = Sandbox::new();
    leak_config(&sandbox);
    let repo = sandbox.repo();
    std::fs::write(repo.join("clean.txt"), "nothing private\n").unwrap();
    sandbox.git(&repo, &["add", "clean.txt"]);
    // The address is in the working tree, not staged: a plain commit does not take it along.
    std::fs::write(repo.join("a.txt"), format!("{OWNER}\n")).unwrap();

    let out = pre_tool(&sandbox, &bash_in(&repo, "git commit -m 'feat: clean'"));

    assert_eq!(
        (out.code, out.stdout.as_str(), out.stderr.as_str()),
        (0, "", "")
    );
}

#[test]
fn pre_tool_checks_the_working_tree_when_the_command_stages_it_first() {
    let sandbox = Sandbox::new();
    leak_config(&sandbox);
    let repo = sandbox.repo();
    // A tracked change and an untracked file: `commit -a` takes the first, `add -A` both.
    std::fs::write(repo.join("a.txt"), format!("{OWNER}\n")).unwrap();
    let out = pre_tool(&sandbox, &bash_in(&repo, "git commit -am 'fix: a'"));
    let said = answer(&out);
    assert!(
        said["hookSpecificOutput"]["permissionDecisionReason"]
            .as_str()
            .unwrap()
            .contains("a.txt")
    );

    sandbox.git(&repo, &["checkout", "--", "a.txt"]);
    std::fs::write(repo.join("new.txt"), format!("{OWNER}\n")).unwrap();
    let out = pre_tool(
        &sandbox,
        &bash_in(&repo, "git add -A && git commit -m 'feat: new'"),
    );
    let said = answer(&out);
    assert!(
        said["hookSpecificOutput"]["permissionDecisionReason"]
            .as_str()
            .unwrap()
            .contains("new.txt")
    );

    // Without the add, the untracked file is not part of the commit.
    let out = pre_tool(&sandbox, &bash_in(&repo, "git commit -m 'feat: nothing'"));
    assert_eq!((out.code, out.stdout.as_str()), (0, ""), "{out:?}");
}

#[test]
fn pre_tool_follows_git_dash_c_to_the_repo_it_commits_in() {
    let sandbox = Sandbox::new();
    leak_config(&sandbox);
    let repo = repo_staging_the_address(&sandbox);
    let elsewhere = sandbox.path("home");

    let out = pre_tool(
        &sandbox,
        &bash_in(
            &elsewhere,
            &format!("git -C {} commit -m x", repo.display()),
        ),
    );

    denied_for_the_address(&out);
}

#[test]
fn pre_tool_checks_nothing_without_a_configured_address() {
    let sandbox = Sandbox::new();
    let repo = repo_staging_the_address(&sandbox);

    let out = pre_tool(&sandbox, &bash_in(&repo, "git commit -m 'feat: mail'"));

    assert_eq!(
        (out.code, out.stdout.as_str(), out.stderr.as_str()),
        (0, "", "")
    );
}

#[test]
fn the_list_takes_an_address_a_line_among_comments_and_blank_lines() {
    let sandbox = Sandbox::new();
    private_addresses(
        &sandbox,
        &format!("# mine\n\n  someone@example.invalid  # work\n\t{OWNER}\n"),
    );
    let repo = repo_staging_the_address(&sandbox);

    let out = pre_tool(&sandbox, &bash_in(&repo, "git commit -m x"));

    denied_for_the_address(&out);
    private_addresses(&sandbox, &format!("# {OWNER}\n\n"));
    allowed(&pre_tool(&sandbox, &bash_in(&repo, "git commit -m x")));
}

#[test]
fn a_list_the_hook_cannot_read_refuses_the_commit_naming_the_file() {
    let sandbox = Sandbox::new();
    // A folder where the file belongs: not even root reads it as a list.
    std::fs::create_dir_all(address_list(&sandbox)).unwrap();
    let repo = repo_staging_the_address(&sandbox);

    let reason = reason_of(&pre_tool(&sandbox, &bash_in(&repo, "git commit -m x")));

    assert!(
        reason.contains("private-addresses") && !reason.contains('\n'),
        "{reason}"
    );
}

#[test]
fn a_config_that_still_names_the_old_key_is_refused_naming_the_list() {
    let sandbox = Sandbox::new();
    let repo = repo_staging_the_address(&sandbox);
    for old in [
        "[hook]\nprivate_addresses = []\n".to_owned(),
        format!("[hook]\nprivate_addresses = [\"{OWNER}\"]\n"),
    ] {
        config(&sandbox, &old);

        let reason = reason_of(&pre_tool(&sandbox, &bash_in(&repo, "git commit -m x")));

        assert!(
            reason.contains("config.toml") && reason.contains("private-addresses"),
            "{reason}"
        );
        assert!(
            !reason.contains(OWNER) && !reason.contains('\n'),
            "{reason}"
        );
    }
}

#[test]
fn pre_tool_refuses_a_commit_it_cannot_check_because_the_config_is_broken() {
    let sandbox = Sandbox::new();
    config(&sandbox, "[hook]\nreport = 3\n");
    let repo = sandbox.repo();

    let out = pre_tool(&sandbox, &bash_in(&repo, "git commit -m x"));

    // A leak must not slip by on a typo: the call is denied, saying what to fix.
    let said = answer(&out);
    assert_eq!(said["hookSpecificOutput"]["permissionDecision"], "deny");
    let reason = said["hookSpecificOutput"]["permissionDecisionReason"]
        .as_str()
        .unwrap();
    assert!(
        reason.contains("config.toml line 2") && reason.contains("fix the config"),
        "{reason}"
    );
    // A call that is no commit or push never reads the config.
    let out = pre_tool(&sandbox, &bash_in(&repo, "git status"));
    assert_eq!((out.code, out.stdout.as_str()), (0, ""), "{out:?}");
}

pub(crate) fn reason_of(out: &Run) -> String {
    let said = answer(out);
    assert_eq!(
        said["hookSpecificOutput"]["permissionDecision"], "deny",
        "{out:?}"
    );
    said["hookSpecificOutput"]["permissionDecisionReason"]
        .as_str()
        .unwrap()
        .to_owned()
}

pub(crate) fn allowed(out: &Run) {
    assert_eq!(
        (out.code, out.stdout.as_str(), out.stderr.as_str()),
        (0, "", ""),
        "{out:?}"
    );
}

#[test]
fn commit_a_takes_tracked_changes_along_but_not_untracked_files() {
    let sandbox = Sandbox::new();
    leak_config(&sandbox);
    let repo = sandbox.repo();
    std::fs::write(repo.join("untracked.txt"), format!("{OWNER}\n")).unwrap();

    let out = pre_tool(&sandbox, &bash_in(&repo, "git commit -am 'fix: a'"));

    allowed(&out);
}

#[test]
fn a_targeted_add_checks_its_paths_and_what_is_already_staged() {
    let sandbox = Sandbox::new();
    leak_config(&sandbox);
    let repo = sandbox.repo();
    std::fs::write(repo.join("unrelated.txt"), format!("{OWNER}\n")).unwrap();
    std::fs::write(repo.join("clean.txt"), "fine\n").unwrap();
    // An unrelated untracked file with the address is not part of `git add clean.txt`.
    allowed(&pre_tool(
        &sandbox,
        &bash_in(&repo, "git add clean.txt && git commit -m x"),
    ));
    // The path it names is.
    let reason = reason_of(&pre_tool(
        &sandbox,
        &bash_in(&repo, "git add unrelated.txt && git commit -m x"),
    ));
    assert!(reason.contains("unrelated.txt"), "{reason}");

    // The index keeps the address even when the working tree no longer has it.
    sandbox.git(&repo, &["add", "unrelated.txt"]);
    std::fs::write(repo.join("unrelated.txt"), "scrubbed after staging\n").unwrap();
    let reason = reason_of(&pre_tool(
        &sandbox,
        &bash_in(&repo, "git add clean.txt && git commit -m x"),
    ));
    assert!(reason.contains("unrelated.txt"), "{reason}");
}

#[test]
fn pre_tool_follows_cd_to_the_repo_the_command_commits_in() {
    let sandbox = Sandbox::new();
    leak_config(&sandbox);
    let repo = repo_staging_the_address(&sandbox);
    let elsewhere = sandbox.path("home");

    let out = pre_tool(
        &sandbox,
        &bash_in(
            &elsewhere,
            &format!("cd {} && git commit -m x", repo.display()),
        ),
    );
    denied_for_the_address(&out);
    // `~` is the home directory the hook runs with.
    let out = pre_tool(
        &sandbox,
        &bash_in(&elsewhere, "cd ~/../repo && git commit -m x"),
    );
    denied_for_the_address(&out);
}

#[test]
fn pre_tool_checks_every_repo_a_command_commits_in() {
    let sandbox = Sandbox::new();
    leak_config(&sandbox);
    let leaking = repo_staging_the_address(&sandbox);
    let clean = sandbox.path("clean");
    std::fs::create_dir(&clean).unwrap();
    sandbox.git(&clean, &["init", "-q", "-b", "main"]);
    let (leaking, clean) = (leaking.display(), clean.display());

    for command in [
        format!("cd {clean} && git commit -m a && cd {leaking} && git commit -m b"),
        format!("cd {leaking} && git commit -m a && cd {clean} && git commit -m b"),
        format!("git -C {clean} commit -m a && git -C {leaking} commit -m b"),
    ] {
        let reason = reason_of(&pre_tool(
            &sandbox,
            &bash_in(&sandbox.path("home"), &command),
        ));
        assert!(reason.contains("notes.txt"), "{command}: {reason}");
    }
    let both_clean = format!("cd {clean} && git commit -m a; git -C {clean} push");
    allowed(&pre_tool(
        &sandbox,
        &bash_in(&sandbox.path("home"), &both_clean),
    ));
}

/// Claude Code's blocking error: exit 2, and one line on stderr that says why.
fn refused_with_one_line(out: &Run) -> String {
    assert_eq!((out.code, out.stdout.as_str()), (2, ""), "{out:?}");
    assert_eq!(out.stderr_lines().len(), 1, "{out:?}");
    out.stderr.clone()
}

#[test]
fn a_commit_whose_repository_cannot_be_worked_out_is_refused_with_one_line() {
    let sandbox = Sandbox::new();
    leak_config(&sandbox);
    let repo = repo_staging_the_address(&sandbox);

    let why = refused_with_one_line(&pre_tool(
        &sandbox,
        &bash_in(&repo, "cd \"$REPO\" && git commit -m x"),
    ));
    assert!(why.contains("$REPO") && why.contains("git -C"), "{why}");
    let why = refused_with_one_line(&pre_tool(
        &sandbox,
        &bash_in(&repo, "git -C $(git rev-parse --show-toplevel) push"),
    ));
    assert!(why.contains("push"), "{why}");
    // The working directory is in no repository.
    let home = sandbox.path("home");
    let why = refused_with_one_line(&pre_tool(&sandbox, &bash_in(&home, "git commit -m x")));
    assert!(why.contains(home.to_str().unwrap()), "{why}");
    for push in ["git push", "git push origin work", "git push --all origin"] {
        let why = refused_with_one_line(&pre_tool(&sandbox, &bash_in(&home, push)));
        assert!(why.contains("push"), "{push}: {why}");
    }

    // With no address to look for, there is nothing to check.
    private_addresses(&sandbox, "# none\n");
    allowed(&pre_tool(
        &sandbox,
        &bash_in(&repo, "cd \"$REPO\" && git commit -m x"),
    ));
}

#[test]
fn a_commit_whose_diff_cannot_be_read_is_denied_with_what_to_do() {
    let sandbox = Sandbox::new();
    leak_config(&sandbox);
    let repo = sandbox.repo();
    std::fs::write(repo.join(".git/index"), "not an index").unwrap();

    let out = pre_tool(&sandbox, &bash_in(&repo, "git commit -m x"));

    let reason = reason_of(&out);
    assert!(
        reason.contains("could not read") && reason.contains("git -C"),
        "{reason}"
    );
    assert!(!reason.contains('\n'), "{reason}");
}

#[test]
fn a_broken_config_never_echoes_what_was_in_it() {
    let sandbox = Sandbox::new();
    // A string where a table belongs: toml's own message would quote it.
    config(&sandbox, &format!("[hook]\nreport = \"{OWNER}\"\n"));
    let repo = sandbox.repo();

    let reason = reason_of(&pre_tool(&sandbox, &bash_in(&repo, "git commit -m x")));

    assert!(!reason.contains(OWNER), "{reason}");
    assert!(reason.contains("config.toml line 2"), "{reason}");
}

#[test]
fn review_does_not_read_the_hooks_settings() {
    let sandbox = Sandbox::new();
    config(&sandbox, "[hook]\nreport = 3\n");
    let repo = sandbox.repo();

    let out = sandbox.gantry_in(&repo, &["review", "main", "t-1"]);

    // It may fail for other reasons (no reviewer is scripted); not for the hook table.
    assert!(!out.stderr.contains("config.toml"), "{out:?}");
}

#[test]
fn a_targeted_update_checks_what_stays_staged_beside_its_paths() {
    let sandbox = Sandbox::new();
    leak_config(&sandbox);
    let repo = repo_staging_the_address(&sandbox);
    sandbox.git(&repo, &["commit", "-q", "--no-verify", "-m", "x"]);
    // notes.txt is tracked; its next version stages the address and then scrubs the working tree.
    std::fs::write(repo.join("notes.txt"), format!("still {OWNER}\n")).unwrap();
    sandbox.git(&repo, &["add", "notes.txt"]);
    std::fs::write(repo.join("notes.txt"), "scrubbed after staging\n").unwrap();
    std::fs::write(repo.join("a.txt"), "edited\n").unwrap();

    // `add -u a.txt` stages a.txt alone: the staged notes.txt goes into the commit as it is.
    let out = pre_tool(
        &sandbox,
        &bash_in(&repo, "git add -u a.txt && git commit -m x"),
    );

    denied_for_the_address(&out);
}

#[test]
fn commit_a_before_the_first_commit_checks_the_working_tree() {
    let sandbox = Sandbox::new();
    leak_config(&sandbox);
    let repo = sandbox.path("fresh");
    std::fs::create_dir(&repo).unwrap();
    sandbox.git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("notes.txt"), "clean when staged\n").unwrap();
    sandbox.git(&repo, &["add", "notes.txt"]);
    std::fs::write(repo.join("notes.txt"), format!("mail {OWNER}\n")).unwrap();

    let out = pre_tool(&sandbox, &bash_in(&repo, "git commit -am 'feat: start'"));

    denied_for_the_address(&out);
}

#[test]
fn a_cd_inside_a_subshell_does_not_move_the_commit_after_it() {
    let sandbox = Sandbox::new();
    leak_config(&sandbox);
    let repo = repo_staging_the_address(&sandbox);
    let elsewhere = sandbox.path("home");

    let out = pre_tool(
        &sandbox,
        &bash_in(
            &repo,
            &format!("(cd {} && ls) && git commit -m x", elsewhere.display()),
        ),
    );

    denied_for_the_address(&out);
}

#[test]
fn a_commit_naming_a_path_checks_that_paths_working_tree() {
    let sandbox = Sandbox::new();
    leak_config(&sandbox);
    let repo = sandbox.repo();
    // a.txt is tracked; the address is in its working tree only, which `commit a.txt` takes.
    std::fs::write(repo.join("a.txt"), format!("mail {OWNER}\n")).unwrap();

    let reason = reason_of(&pre_tool(
        &sandbox,
        &bash_in(&repo, "git commit -m x a.txt"),
    ));

    assert!(reason.contains("a.txt"), "{reason}");
}

#[test]
fn pre_tool_follows_env_c_and_git_dir_to_the_repo_they_name() {
    let sandbox = Sandbox::new();
    leak_config(&sandbox);
    let repo = repo_staging_the_address(&sandbox);
    let elsewhere = sandbox.path("home");
    let repo = repo.display();

    for command in [
        format!("env -C {repo} git commit -m x"),
        format!("git --git-dir {repo}/.git --work-tree {repo} commit -m x"),
        format!("GIT_DIR={repo}/.git GIT_WORK_TREE={repo} git commit -m x"),
    ] {
        denied_for_the_address(&pre_tool(&sandbox, &bash_in(&elsewhere, &command)));
    }
}

#[test]
fn a_check_that_cannot_finish_says_why_when_no_address_is_in_the_why() {
    let sandbox = Sandbox::new();
    leak_config(&sandbox);
    let repo = sandbox.repo();
    for n in 0..2001 {
        std::fs::write(repo.join(format!("new-{n}.txt")), "x\n").unwrap();
    }

    let reason = reason_of(&pre_tool(
        &sandbox,
        &bash_in(&repo, "git add . && git commit -m x"),
    ));

    assert!(
        reason.contains("2001 untracked files") && reason.contains("git add"),
        "{reason}"
    );
    assert!(!reason.contains('\n'), "{reason}");
}

/// A sandbox home as stow leaves it: the harness checkout at `~/Kode/DotFiles`, the live
/// `~/.claude/settings.json` a link into it, an agent's worktree of another repo under
/// `~/.herdr/worktrees`, a worktree of the harness repo beside it, and the owner's checkout of
/// another repo. Each is returned by name.
struct Harness {
    home: std::path::PathBuf,
    checkout: std::path::PathBuf,
    worktree: std::path::PathBuf,
    harness_worktree: std::path::PathBuf,
    elsewhere: std::path::PathBuf,
}

fn harness_home(sandbox: &Sandbox) -> Harness {
    let home = sandbox.path("home");
    let checkout = home.join("Kode/DotFiles");
    let worktree = home.join(".herdr/worktrees/Shop/shop-t1");
    let harness_worktree = home.join(".herdr/worktrees/DotFiles/dotfiles-t3");
    let elsewhere = home.join("Kode/Shop");
    for dir in [
        checkout.join("claude/.claude"),
        home.join(".claude/projects"),
        worktree.clone(),
        harness_worktree.join("claude/.claude"),
        elsewhere.clone(),
    ] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let live = checkout.join("claude/.claude/settings.json");
    std::fs::write(&live, "{}\n").unwrap();
    std::os::unix::fs::symlink(&live, home.join(".claude/settings.json")).unwrap();
    Harness {
        home,
        checkout,
        worktree,
        harness_worktree,
        elsewhere,
    }
}

fn write_call(tool: &str, cwd: Option<&std::path::Path>, target: &str) -> Value {
    let field = if tool == "NotebookEdit" {
        "notebook_path"
    } else {
        "file_path"
    };
    let mut call = json!({
        "hook_event_name": "PreToolUse",
        "tool_name": tool,
        "tool_input": {field: target, "content": "x"},
    });
    if let Some(cwd) = cwd {
        call["cwd"] = json!(cwd);
    }
    call
}

/// The refusal of a write to the live harness, which says what to do instead.
fn harness_refusal(out: &Run) -> String {
    let reason = reason_of(out);
    assert!(
        reason.contains("Name the change in your report"),
        "{reason}"
    );
    reason
}

#[test]
fn pre_tool_refuses_a_worktree_sessions_write_through_a_stow_link_into_the_harness() {
    let sandbox = Sandbox::new();
    let at = harness_home(&sandbox);
    let live = at.home.join(".claude/settings.json");
    let live = live.to_str().unwrap();

    for tool in ["Edit", "Write", "NotebookEdit"] {
        let reason = harness_refusal(&pre_tool(
            &sandbox,
            &write_call(tool, Some(&at.worktree), live),
        ));
        assert!(reason.starts_with(tool), "{reason}");
    }
}

/// An attended session in another repo edits the harness on purpose, as a retro started there
/// does: only a session under the worktrees root is refused.
#[test]
fn pre_tool_lets_an_attended_session_in_another_repo_write_the_harness() {
    let sandbox = Sandbox::new();
    let at = harness_home(&sandbox);
    let experiments = at.checkout.join("harness/EXPERIMENTS.md");
    let skill = at.home.join(".claude/skills/retro/SKILL.md");

    for cwd in [&at.elsewhere, &at.checkout, &at.home] {
        for target in [
            at.home.join(".claude/settings.json"),
            experiments.clone(),
            skill.clone(),
        ] {
            allowed(&pre_tool(
                &sandbox,
                &write_call("Write", Some(cwd), target.to_str().unwrap()),
            ));
        }
    }
    harness_refusal(&pre_tool(
        &sandbox,
        &write_call("Write", Some(&at.worktree), experiments.to_str().unwrap()),
    ));
}

/// A dangling link, such as a stow link whose file left the checkout, is judged where it points:
/// a write through it would make that file.
#[test]
fn pre_tool_refuses_a_worktree_sessions_write_through_a_dangling_link_into_the_harness() {
    let sandbox = Sandbox::new();
    let at = harness_home(&sandbox);
    std::fs::create_dir_all(at.checkout.join("zsh")).unwrap();
    std::os::unix::fs::symlink(at.checkout.join("zsh/.zshrc"), at.home.join(".zshrc")).unwrap();
    std::os::unix::fs::symlink("Kode/DotFiles/zsh/.zprofile", at.home.join(".zprofile")).unwrap();
    std::os::unix::fs::symlink(sandbox.path("away/.bashrc"), at.home.join(".bashrc")).unwrap();

    for name in [".zshrc", ".zprofile"] {
        harness_refusal(&pre_tool(
            &sandbox,
            &write_call(
                "Write",
                Some(&at.worktree),
                at.home.join(name).to_str().unwrap(),
            ),
        ));
    }
    // A loop of links ends at the kernel's limit and is judged where it is.
    std::os::unix::fs::symlink(".loop", at.home.join(".loop")).unwrap();
    for name in [".bashrc", ".loop"] {
        allowed(&pre_tool(
            &sandbox,
            &write_call(
                "Write",
                Some(&at.worktree),
                at.home.join(name).to_str().unwrap(),
            ),
        ));
    }
}

#[test]
fn pre_tool_refuses_a_new_file_under_a_protected_dir_and_a_relative_target_into_one() {
    let sandbox = Sandbox::new();
    let at = harness_home(&sandbox);
    let new_key = at.home.join(".ssh/id_new");

    harness_refusal(&pre_tool(
        &sandbox,
        &write_call("Write", Some(&at.worktree), new_key.to_str().unwrap()),
    ));
    harness_refusal(&pre_tool(
        &sandbox,
        &write_call(
            "Edit",
            Some(&at.worktree),
            "../../../../.config/gantry/config.toml",
        ),
    ));
    harness_refusal(&pre_tool(
        &sandbox,
        &write_call("Edit", Some(&at.worktree), "~/.local/bin/gantry"),
    ));
}

/// The Edit and Write tools tidy a path by text before they write: a `..` after a folder that
/// does not exist, or after a symlinked one, is judged where its text lands too.
#[test]
fn pre_tool_refuses_a_target_whose_tidied_text_lands_in_the_harness() {
    let sandbox = Sandbox::new();
    let at = harness_home(&sandbox);
    let away = sandbox.path("away/deep");
    std::fs::create_dir_all(&away).unwrap();
    std::os::unix::fs::symlink(&away, at.home.join("elsewhere")).unwrap();
    // A stow link that is no protected root itself: only where it leads is.
    std::fs::create_dir_all(at.checkout.join("zsh")).unwrap();
    std::fs::write(at.checkout.join("zsh/.zshrc"), "\n").unwrap();
    std::os::unix::fs::symlink(at.checkout.join("zsh/.zshrc"), at.home.join(".zshrc")).unwrap();
    let home = at.home.to_str().unwrap();

    for (cwd, target) in [
        (
            &at.worktree,
            format!("{home}/nope/../.claude/settings.json"),
        ),
        (
            &at.worktree,
            "a/../../../../../.claude/settings.json".to_owned(),
        ),
        (&at.worktree, "a/../../../../../.ssh/config".to_owned()),
        (&at.worktree, format!("{home}/elsewhere/../.ssh/config")),
        (&at.worktree, format!("{home}/nope/../.zshrc")),
        (&at.worktree, format!("{home}/elsewhere/../.zshrc")),
    ] {
        harness_refusal(&pre_tool(
            &sandbox,
            &write_call("Write", Some(cwd), &target),
        ));
    }
    allowed(&pre_tool(
        &sandbox,
        &write_call(
            "Write",
            Some(&at.worktree),
            &format!("{home}/nope/../notes.md"),
        ),
    ));
}

#[test]
fn pre_tool_lets_a_write_to_memory_or_a_harness_worktree_through() {
    let sandbox = Sandbox::new();
    let at = harness_home(&sandbox);
    let memory = at.home.join(".claude/projects/shop/memory/MEMORY.md");
    let own = at.harness_worktree.join("claude/.claude/settings.json");

    allowed(&pre_tool(
        &sandbox,
        &write_call("Write", Some(&at.worktree), memory.to_str().unwrap()),
    ));
    allowed(&pre_tool(
        &sandbox,
        &write_call("Write", Some(&at.harness_worktree), own.to_str().unwrap()),
    ));
    allowed(&pre_tool(
        &sandbox,
        &write_call("Write", Some(&at.worktree), "src/main.rs"),
    ));
}

#[test]
fn pre_tool_guards_the_harness_checkout_the_config_names() {
    let sandbox = Sandbox::new();
    let at = harness_home(&sandbox);
    let dots = sandbox.path("dots");
    std::fs::create_dir_all(&dots).unwrap();
    config(
        &sandbox,
        &format!("[stats]\ndotfiles = {:?}\n", dots.to_str().unwrap()),
    );
    let readme = dots.join("README.md");

    harness_refusal(&pre_tool(
        &sandbox,
        &write_call("Write", Some(&at.worktree), readme.to_str().unwrap()),
    ));
    allowed(&pre_tool(
        &sandbox,
        &write_call("Write", Some(&dots), readme.to_str().unwrap()),
    ));
    let other = at.checkout.join("README.md");
    allowed(&pre_tool(
        &sandbox,
        &write_call("Write", Some(&at.worktree), other.to_str().unwrap()),
    ));
}

/// With no cwd the hook cannot tell the session is in a worktree: the write passes.
#[test]
fn pre_tool_with_no_cwd_lets_a_write_through() {
    let sandbox = Sandbox::new();
    let at = harness_home(&sandbox);
    let live = at.home.join(".claude/settings.json");

    allowed(&pre_tool(
        &sandbox,
        &write_call("Write", None, live.to_str().unwrap()),
    ));
    allowed(&pre_tool(
        &sandbox,
        &write_call("Write", None, ".claude/settings.json"),
    ));
}

#[test]
fn pre_tool_refuses_ssh_in_a_worktree_and_nowhere_else() {
    let sandbox = Sandbox::new();
    let at = harness_home(&sandbox);
    let shell = |cwd: &std::path::Path, command: &str| {
        json!({
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "cwd": cwd,
            "tool_input": {"command": command},
        })
    };
    let src = at.worktree.join("src");
    std::fs::create_dir_all(&src).unwrap();

    for command in ["ssh host", "cd src && scp a host:b", "echo x | sftp host"] {
        let reason = reason_of(&pre_tool(&sandbox, &shell(&src, command)));
        assert!(reason.contains("git push and fetch still work"), "{reason}");
    }
    let mut script = repl("await $`ssh host uptime`");
    script["cwd"] = json!(at.worktree);
    let reason = reason_of(&pre_tool(&sandbox, &script));
    assert!(reason.starts_with("REPL line 1: ssh"), "{reason}");

    allowed(&pre_tool(&sandbox, &shell(&at.elsewhere, "ssh host")));
    allowed(&pre_tool(&sandbox, &shell(&at.worktree, "rg ssh")));
    allowed(&pre_tool(
        &sandbox,
        &json!({"tool_name": "Bash", "tool_input": {"command": "ssh host"}}),
    ));
}

#[test]
fn pre_tool_refuses_op_from_a_subagent_and_a_worktree_and_lets_an_attended_session_run_it() {
    let sandbox = Sandbox::new();
    let at = harness_home(&sandbox);
    let read = "op read op://dev/key/password";
    let mut by_agent = bash_in(&at.elsewhere, read);
    by_agent["agent_id"] = json!("agent-1");

    for call in [bash_in(&at.worktree, read), by_agent] {
        let reason = reason_of(&pre_tool(&sandbox, &call));
        assert!(reason.contains("only the owner can answer"), "{reason}");
    }
    allowed(&pre_tool(&sandbox, &bash_in(&at.elsewhere, read)));
    allowed(&pre_tool(&sandbox, &bash_in(&at.worktree, "op --help")));
}

/// The request Claude Code sends before it opens an approval dialog.
fn permission_request(dir: &std::path::Path, tool: &str, input: &Value) -> Value {
    json!({
        "session_id": "session-1",
        "transcript_path": "/dev/null",
        "cwd": dir,
        "permission_mode": "bypassPermissions",
        "hook_event_name": "PermissionRequest",
        "tool_name": tool,
        "tool_input": input,
    })
}

fn ask(sandbox: &Sandbox, request: &Value) -> Run {
    sandbox.gantry_stdin(&["hook", "permission-request"], &request.to_string())
}

/// The ledger's events, each without its moment.
fn logged(sandbox: &Sandbox) -> Vec<Value> {
    sandbox
        .ledger_lines()
        .iter()
        .map(|line| {
            let mut event: Value = serde_json::from_str(line).unwrap();
            event.as_object_mut().unwrap().remove("ts").unwrap();
            event
        })
        .collect()
}

#[test]
fn permission_request_denies_a_command_and_logs_one_dialog() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let command = json!({"command": "rm -rf $(pwd)", "description": "Clean up"});

    let out = ask(&sandbox, &permission_request(&repo, "Bash", &command));

    let said = answer(&out);
    let said = &said["hookSpecificOutput"];
    assert_eq!(said["hookEventName"], "PermissionRequest", "{out:?}");
    assert_eq!(said["decision"]["behavior"], "deny", "{out:?}");
    let message = said["decision"]["message"].as_str().unwrap();
    for part in [
        "could not check what this command removes or runs",
        "literal absolute path",
        "fix the quoting",
    ] {
        assert!(message.contains(part), "{message}");
    }
    assert_eq!(
        logged(&sandbox),
        [json!({
            "type": "dialog",
            "repo": "repo",
            "session": "session-1",
            "command": "rm -rf $(pwd)",
        })]
    );
}

#[test]
fn a_dialog_names_its_agent_and_the_main_repo_and_keeps_120_characters_of_the_command() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let worktree = sandbox.path("t1");
    sandbox.git(
        &repo,
        &["worktree", "add", "-q", worktree.to_str().unwrap()],
    );
    let src = worktree.join("src");
    std::fs::create_dir_all(&src).unwrap();
    let long = format!("rm -rf $(cat é.txt) k=v\n{}", "x".repeat(200));
    let mut request = permission_request(&src, "Monitor", &json!({"command": long}));
    request["agent_id"] = json!("agent-1");
    request["agent_type"] = json!("implementer");

    let out = ask(&sandbox, &request);

    assert_eq!(
        answer(&out)["hookSpecificOutput"]["decision"]["behavior"],
        "deny"
    );
    let kept = format!("rm -rf $(cat é.txt) k=v\n{}", "x".repeat(96));
    assert_eq!(kept.chars().count(), 120);
    assert_eq!(
        logged(&sandbox),
        [json!({
            "type": "dialog",
            "repo": "repo",
            "session": "session-1",
            "agent_type": "implementer",
            "command": kept,
        })]
    );
}

#[test]
fn permission_request_leaves_every_other_tool_to_the_owner() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    for tool in ["AskUserQuestion", "Edit", "ExitPlanMode", "mcp__x__bash"] {
        allowed(&ask(&sandbox, &permission_request(&repo, tool, &json!({}))));
    }
    assert!(!sandbox.ledger().exists());
}

/// The answer never waits on the ledger: a dialog that can't be logged is denied all the same.
#[test]
fn permission_request_denies_when_the_event_cannot_be_logged() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    std::fs::create_dir_all(sandbox.ledger()).unwrap();
    let command = json!({"command": "rm -rf $(pwd)"});

    let out = ask(&sandbox, &permission_request(&repo, "Bash", &command));

    assert_eq!(out.code, 0, "{out:?}");
    let said: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(said["hookSpecificOutput"]["decision"]["behavior"], "deny");
    assert_eq!(out.stderr_lines().len(), 1, "{out:?}");
    assert!(out.stderr.contains("dialog event not logged"), "{out:?}");
}
