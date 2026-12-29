//! The hook rules, as tables: each row is one tool call and what the hook says to it.

use gantry_core::hook::{
    Changes, Commit, DEFAULT_PUSH_TIMEOUT_MS, GitAction, Patch, PreTool, Process, Processes, Push,
    PushRef, RESULT_LIMIT, Sent, Staged, Template, Templates, address_list, given, guarded_kill,
    mentions_private, post_tool, pre_tool, script_actions, subagent_stop,
};
use serde_json::{Value, json};

fn bash(command: &str) -> Value {
    json!({"tool_name": "Bash", "tool_input": {"command": command}})
}

fn default_budget() -> u64 {
    DEFAULT_PUSH_TIMEOUT_MS
}

fn blocked(call: &Value, escape: bool) -> Option<String> {
    match pre_tool(call, escape, default_budget) {
        PreTool::Block(reason) => Some(reason),
        _ => None,
    }
}

#[test]
fn pre_tool_blocks_a_js_package_manager_as_the_command_word() {
    for command in [
        "npm install",
        "npx tsc --noEmit",
        "yarn add left-pad",
        "pnpm i",
        "cd app && npm test",
        "echo hi; yarn",
        "ls | pnpm run x",
        "FOO=1 npm run build",
        "sudo npm i -g x",
        "env npm i",
        "time npm test",
        "/usr/bin/npm ci",
        "(npm test)",
        "echo $(npm bin)",
        "echo `npm bin`",
        "bash -c 'npm test'",
        "sh -c \"cd x && yarn\"",
        "npm\ninstall",
        "true && \\\n  npm test",
    ] {
        let reason = blocked(&bash(command), false);
        assert!(reason.is_some(), "{command:?} should be blocked");
    }
}

#[test]
fn a_package_manager_behind_a_wrapper_named_by_its_path_is_refused() {
    for command in [
        "/usr/bin/env npm install",
        "/usr/bin/sudo -u me npm ci",
        "/usr/bin/timeout 60 npm test",
        "exec -c npm test",
    ] {
        assert!(blocked(&bash(command), false).is_some(), "{command:?}");
    }
    for command in [
        // A shell's own words have no path: this is a script of the repo's.
        "./do npm install",
        // The file flock locks is not a wrapper.
        "flock /tmp/timeout echo npm",
    ] {
        assert_eq!(blocked(&bash(command), false), None, "{command:?}");
    }
}

#[test]
fn pre_tool_lets_everything_else_through() {
    for command in [
        "bun install",
        "bunx tsc",
        "bun run build",
        "git commit -m 'drop npm for bun'",
        "rg npm src",
        "echo npm",
        "man npm",
        "cat package.json",
        "ls npm-stuff",
        "cd npm && ls",
        "git log --grep=yarn",
        "npm_config_x=1 bun x",
        "echo 'a; npm b'",
        "",
    ] {
        assert!(
            matches!(
                pre_tool(&bash(command), false, default_budget),
                PreTool::Allow | PreTool::Check(..)
            ),
            "{command:?} should pass"
        );
    }
}

#[test]
fn a_package_manager_in_a_quoted_command_substitution_is_refused() {
    for command in [
        "echo \"$(npm view x)\"",
        "echo \"`npm bin`\"",
        "bash -c 'V=\"$(npm view x version)\"'",
        "cat <<EOF\n$(npm bin)\nEOF",
    ] {
        assert!(blocked(&bash(command), false).is_some(), "{command:?}");
    }
    for command in [
        "echo '$(npm view x)'",
        "echo \"\\$(npm view x)\"",
        "git commit -m \"$(cat <<'EOF'\nfix: no \"$(npm view x)\"\nnpm install\nEOF\n)\"",
        "echo \"$(GANTRY_ALLOW_NPM=1 npm view x)\"",
        // It only looks for npm.
        "NPM=\"$(command -v npm)\"",
    ] {
        assert_eq!(blocked(&bash(command), false), None, "{command:?}");
    }
}

#[test]
fn the_escape_lets_a_package_manager_through_once_set() {
    for command in ["npm install", "cd a && npx tsc"] {
        assert!(matches!(
            pre_tool(&bash(command), true, default_budget),
            PreTool::Allow
        ));
    }
    // Set in the command itself, for the one call.
    for command in [
        "GANTRY_ALLOW_NPM=1 npm install",
        "cd a && GANTRY_ALLOW_NPM=1 pnpm i",
        "FACTORY_ALLOW_NPM=1 npm install",
    ] {
        assert!(matches!(
            pre_tool(&bash(command), false, default_budget),
            PreTool::Allow
        ));
    }
    // Only for the command it prefixes.
    assert!(blocked(&bash("GANTRY_ALLOW_NPM=1 bun i; npm i"), false).is_some());
}

#[test]
fn the_package_manager_block_is_one_line_with_the_fix() {
    let reason = blocked(&bash("npm install"), false).unwrap();
    assert!(!reason.contains('\n'), "{reason}");
    assert!(reason.chars().count() <= 200, "{reason}");
    assert!(reason.contains("bun install"), "{reason}");
    assert!(reason.contains("GANTRY_ALLOW_NPM=1"), "{reason}");
    let reason = blocked(&bash("npx tsc"), false).unwrap();
    assert!(reason.contains("bunx"), "{reason}");
}

#[test]
fn pre_tool_blocks_a_machine_wide_kill_wherever_it_sits() {
    for command in [
        "pkill -f 'claude -p --input-format stream-json'",
        "pkill -f \"target/debug/gantry daemon\"",
        "pkill --full gantry",
        "pkill --ful gantry",
        "pkill -9f gantry",
        "pkill -fx gantry",
        "pkill -TERM -f gantry",
        "pkill -u me -f gantry",
        "killall claude",
        "killall -9 gantry",
        "/usr/bin/killall node",
        "cd x && pkill -f y",
        "true; killall y",
        "ps aux | pkill -f y",
        "sudo pkill -f y",
        "sudo -u root killall y",
        "env X=1 pkill -f y",
        "bash -c 'pkill -f y'",
        "sh -c \"cd x && killall y\"",
        "(pkill -f y)",
        "echo $(pkill -f y)",
        "pkill \\\n  -f y",
        // A bare `--` that is an option's value ends nothing.
        "pkill -u -- -f y",
        "pkill --uid -- -f y",
        "pkill -nf y",
    ] {
        let reason = blocked(&bash(command), false);
        assert!(reason.is_some(), "{command:?} should be blocked");
        // No escape variable reaches this far: a kill hits other agents, not only this one.
        assert!(
            blocked(&bash(command), true).is_some(),
            "{command:?} with the escape"
        );
    }
}

#[test]
fn a_machine_wide_kill_in_a_quoted_command_substitution_is_refused() {
    for command in [
        "echo \"$(killall node)\"",
        "OUT=\"$(pkill -f y 2>&1)\"",
        "bash -s <<EOF\nkillall node\nEOF",
    ] {
        assert!(blocked(&bash(command), false).is_some(), "{command:?}");
    }
    for command in [
        "echo '$(killall node)'",
        "git commit -m \"$(cat <<'EOF'\nfix: no more \"$(killall node)\"\nEOF\n)\"",
    ] {
        assert_eq!(blocked(&bash(command), false), None, "{command:?}");
    }
}

#[test]
fn pre_tool_lets_a_kill_of_one_pid_through() {
    for command in [
        "kill 123",
        "kill -9 123",
        "kill $!",
        "pkill gantry",
        "pkill -9 gantry",
        "pkill -u me gantry",
        "pkill -x gantry",
        // `-f` and `f` here are the values of -u, -U and -s.
        "pkill -u -f gantry",
        "pkill -uf gantry",
        "pkill --uid f gantry",
        "pkill --session -f gantry",
        "pgrep -af gantry",
        "pkill -- -f",
        "echo pkill -f y",
        "echo 'killall y'",
        "man killall",
        "git commit -m 'no more pkill -f'",
        "rg killall src",
        "ls killall-notes",
        "cd pkill && ls",
        "killall_helper x",
    ] {
        assert!(
            matches!(
                pre_tool(&bash(command), false, default_budget),
                PreTool::Allow | PreTool::Check(..)
            ),
            "{command:?} should pass"
        );
    }
}

#[test]
fn the_kill_block_is_one_line_naming_what_to_do_instead() {
    for command in ["pkill -f x", "killall x"] {
        let reason = blocked(&bash(command), false).unwrap();
        assert!(!reason.contains('\n'), "{reason}");
        assert!(reason.chars().count() <= 200, "{reason}");
        assert!(
            reason.contains("pkill -f") && reason.contains("killall"),
            "{reason}"
        );
        assert!(
            reason.contains("$!") && reason.contains("pgrep -af"),
            "{reason}"
        );
    }
}

#[test]
fn other_tools_and_shapes_pass_untouched() {
    for call in [
        json!({}),
        json!({"tool_name": "Read", "tool_input": {"file_path": "npm"}}),
        json!({"tool_name": "Bash"}),
        json!({"tool_name": "Bash", "tool_input": {"command": 7}}),
    ] {
        assert!(
            matches!(pre_tool(&call, false, default_budget), PreTool::Allow),
            "{call}"
        );
    }
}

fn repl(code: &str) -> Value {
    json!({"tool_name": "REPL", "tool_input": {"code": code}})
}

#[test]
fn pre_tool_stops_a_repl_script_that_uses_what_the_repl_lacks() {
    // (script, the word the line must name)
    for (code, word) in [
        ("const home = process.env.HOME;", "process"),
        ("process.exit(1)", "process"),
        ("await $`ls`;\nconst fs = require('fs');", "require"),
        ("const m = BASH_REMATCH[1];", "BASH_REMATCH"),
        ("$`echo ${process.env.HOME}`", "process"),
        ("`a ${`b ${process.pid}`}`", "process"),
        ("const x = a / process.pid / 2;", "process"),
        ("if (ok) { require('x') }", "require"),
        ("const p = (typeof x) + process;", "process"),
        ("const all = [...process.argv];", "process"),
        ("f({...BASH_REMATCH})", "BASH_REMATCH"),
        ("const o = {...require};", "require"),
        ("const y = (a) / process.pid / 2;", "process"),
        ("if (f(x) / process.pid) {}", "process"),
    ] {
        let reason =
            blocked(&repl(code), false).unwrap_or_else(|| panic!("{code:?} should be stopped"));
        assert!(reason.contains(word), "{code:?}: {reason}");
        assert!(!reason.contains('\n'), "{reason}");
        assert!(reason.chars().count() <= 200, "{reason}");
    }
}

#[test]
fn pre_tool_lets_a_repl_script_through_that_only_mentions_those_words() {
    for code in [
        "const x = 'process';",
        "const x = \"it's a require\";",
        "// require it\nconst a = 1;",
        "/* process\n require */ const a = 1;",
        "obj.process = 1; x.require(); y?.process;",
        "const processed = 1, myprocess = 2, requireAll = 3, BASH_REMATCHES = 4;",
        "$`echo process; require`",
        "$`[[ a =~ b ]] && echo \\${BASH_REMATCH[1]}`",
        "const hit = text.match(/require|process/);",
        "const hit = text.split(/[/]process/);",
        "const m = text.match(/(\\d+)/); m[1]",
        "const o = {process: 1}.process;",
        "if (ready) /process/.test(text);",
        "while (more()) /require/.exec(s);",
        "for (;;) /BASH_REMATCH/.test(a);",
        "if (a && (b || c)) /process/.test(t);",
        "",
    ] {
        assert!(
            matches!(pre_tool(&repl(code), false, default_budget), PreTool::Allow),
            "{code:?} should pass"
        );
    }
}

#[test]
fn the_repl_rule_reads_only_the_repl_and_its_code() {
    for call in [
        json!({"tool_name": "Bash", "tool_input": {"command": "echo", "code": "process"}}),
        json!({"tool_name": "REPL", "tool_input": {"command": "process"}}),
        json!({"tool_name": "REPL", "tool_input": {"code": 4}}),
        json!({"tool_name": "REPL"}),
    ] {
        assert!(
            matches!(pre_tool(&call, false, default_budget), PreTool::Allow),
            "{call}"
        );
    }
}

#[test]
fn the_repl_block_names_the_line_it_found_the_word_on() {
    let reason = blocked(&repl("const a = 1;\n\nconst b = require('x');"), false).unwrap();
    assert!(reason.contains("line 3"), "{reason}");
}

fn result(response: Value) -> Value {
    json!({"tool_name": "Bash", "tool_input": {}, "tool_response": response})
}

#[test]
fn post_tool_answers_a_result_over_the_limit_with_one_line() {
    assert_eq!(RESULT_LIMIT, 20_000);
    let over = "x".repeat(20_001);
    // (response, the characters in all its strings)
    for (response, chars) in [
        (
            json!({"stdout": over, "stderr": "", "interrupted": false}),
            20_001,
        ),
        // The parts add up.
        (
            json!({"stdout": "x".repeat(10_000), "stderr": "y".repeat(10_001)}),
            20_001,
        ),
        (
            json!({"type": "text", "file": {"filePath": "/a", "content": over}}),
            20_007,
        ),
        (json!(over), 20_001),
        (
            json!([{"type": "text", "text": "x".repeat(12_000)}, {"type": "text", "text": "x".repeat(8_001)}]),
            20_009,
        ),
    ] {
        let line = post_tool(&result(response.clone()))
            .unwrap_or_else(|| panic!("{} should be answered", preview(&response)));
        assert!(!line.contains('\n'), "{line}");
        assert!(line.chars().count() <= 200, "{line}");
        assert!(line.contains("rg -n") && line.contains("slice"), "{line}");
        // A fact about the result, not an order to the agent.
        assert!(line.starts_with("That result was "), "{line}");
        assert!(line.contains(&chars.to_string()), "{line}");
    }
}

#[test]
fn post_tool_counts_only_text_the_model_read() {
    let long = "x".repeat(21_000);
    let response = |tool: &str, response: Value| {
        post_tool(&json!({"tool_name": tool, "tool_response": response}))
    };
    // The shapes Claude Code 2.1.354 hands the hook.
    for (tool, silent) in [
        (
            "Edit",
            json!({"filePath": "/a", "oldString": "a", "newString": "b", "originalFile": long, "structuredPatch": []}),
        ),
        (
            "Write",
            json!({"type": "update", "filePath": "/a", "content": long, "originalFile": long}),
        ),
        ("NotebookEdit", json!({"original_file": long})),
        (
            "Read",
            json!({"type": "image", "file": {"base64": long, "type": "image/png", "originalSize": 70}}),
        ),
        (
            "Read",
            json!({"type": "pdf", "file": {"filePath": "/a.pdf", "base64": long, "originalSize": 193}}),
        ),
        (
            "Bash",
            json!({"stdout": long, "stderr": "", "interrupted": false, "isImage": true}),
        ),
        (
            "mcp__shot__take",
            json!([{"type": "image", "data": long, "mimeType": "image/png"}]),
        ),
    ] {
        assert_eq!(response(tool, silent.clone()), None, "{}", preview(&silent));
    }
    let bash = json!({"stdout": long, "stderr": "", "interrupted": false, "isImage": false});
    assert!(response("Bash", bash).is_some());
}

fn preview(value: &Value) -> String {
    value.to_string().chars().take(60).collect()
}

#[test]
fn post_tool_says_nothing_to_a_result_within_the_limit() {
    for response in [
        json!({"stdout": "x".repeat(20_000), "stderr": ""}),
        // Characters count, not bytes.
        json!({"stdout": "é".repeat(12_000)}),
        json!({"stdout": "", "interrupted": true, "isImage": false}),
        // Keys and numbers are not output.
        json!({"a".repeat(21_000): 1}),
        json!(null),
        json!("short"),
    ] {
        assert_eq!(
            post_tool(&result(response.clone())),
            None,
            "{}",
            preview(&response)
        );
    }
    assert_eq!(post_tool(&json!({"tool_name": "Bash"})), None);
    assert_eq!(post_tool(&json!({})), None);
}

fn stop(agent: &str, report: &str, active: bool) -> Value {
    json!({
        "hook_event_name": "SubagentStop",
        "agent_type": agent,
        "stop_hook_active": active,
        "last_assistant_message": report,
    })
}

fn lines(n: usize) -> String {
    vec!["a line"; n].join("\n")
}

fn five_lines() -> Templates {
    Templates {
        default: Template {
            max_lines: Some(5),
            max_chars: None,
        },
        agents: Default::default(),
    }
}

#[test]
fn subagent_stop_sends_back_a_report_longer_than_the_template() {
    let reason = subagent_stop(&stop("implementer", &lines(6), false), &five_lines(), false)
        .expect("6 lines is over 5");
    assert!(!reason.contains('\n'), "{reason}");
    assert!(reason.contains('6') && reason.contains('5'), "{reason}");
    // What the shorter report must keep.
    for kept in ["change", "failed", "assumed", "not check"] {
        assert!(reason.contains(kept), "{kept}: {reason}");
    }
}

#[test]
fn subagent_stop_lets_a_report_that_fits_stop() {
    let templates = five_lines();
    for report in [
        lines(5),
        lines(1),
        String::new(),
        format!("{}\n\n", lines(5)),
    ] {
        assert_eq!(
            subagent_stop(&stop("x", &report, false), &templates, false),
            None,
            "{report:?}"
        );
    }
}

#[test]
fn subagent_stop_counts_characters_when_the_template_limits_them() {
    let templates = Templates {
        default: Template {
            max_lines: None,
            max_chars: Some(100),
        },
        agents: Default::default(),
    };
    assert_eq!(
        subagent_stop(&stop("x", &"é".repeat(100), false), &templates, false),
        None
    );
    let reason = subagent_stop(&stop("x", &"é".repeat(101), false), &templates, false).unwrap();
    assert!(reason.contains("101") && reason.contains("100"), "{reason}");
}

#[test]
fn subagent_stop_sends_a_report_back_once_per_stop_it_asked_for() {
    // (stop_hook_active, this hook sent the agent back, the report is sent back again)
    for (active, sent_back, again) in [
        // This hook asked for the revision: asking again would never end.
        (true, true, false),
        // Another hook kept the agent going: the template still holds.
        (true, false, true),
        // A fresh stop: what this hook did before is history.
        (false, true, true),
        (false, false, true),
    ] {
        let said = subagent_stop(&stop("x", &lines(50), active), &five_lines(), sent_back);
        assert_eq!(
            said.is_some(),
            again,
            "active {active}, sent back {sent_back}"
        );
    }
}

#[test]
fn subagent_stop_without_a_template_or_a_report_says_nothing() {
    assert_eq!(
        subagent_stop(&stop("x", &lines(500), false), &Templates::default(), false),
        None
    );
    assert_eq!(
        subagent_stop(&json!({"agent_type": "x"}), &five_lines(), false),
        None
    );
    assert_eq!(subagent_stop(&json!({}), &five_lines(), false), None);
}

#[test]
fn a_template_for_an_agent_type_overrides_the_default_field_by_field() {
    let mut templates = Templates {
        default: Template {
            max_lines: Some(40),
            max_chars: Some(5000),
        },
        agents: Default::default(),
    };
    templates.agents.insert(
        "implementer".to_owned(),
        Template {
            max_lines: Some(5),
            max_chars: None,
        },
    );

    // The implementer gets its own line limit and the default character limit.
    assert!(subagent_stop(&stop("implementer", &lines(6), false), &templates, false).is_some());
    assert!(
        subagent_stop(
            &stop("implementer", &"x".repeat(5001), false),
            &templates,
            false
        )
        .is_some()
    );
    assert_eq!(
        subagent_stop(&stop("implementer", &lines(5), false), &templates, false),
        None
    );
    // Any other agent gets the default.
    assert_eq!(
        subagent_stop(&stop("merger", &lines(6), false), &templates, false),
        None
    );
    assert!(subagent_stop(&stop("merger", &lines(41), false), &templates, false).is_some());
}

/// The commits and pushes a command runs, each as where it runs and what it takes along.
fn git(command: &str) -> Vec<GitAction> {
    actions(command)
        .into_iter()
        .map(|action| GitAction {
            push: None,
            commit: Commit::default(),
            ..action
        })
        .collect()
}

fn actions(command: &str) -> Vec<GitAction> {
    match pre_tool(&bash(command), false, default_budget) {
        PreTool::Check(actions, _) => actions,
        _ => Vec::new(),
    }
}

/// What each push in a command sends, as the command names it.
fn pushes(command: &str) -> Vec<Push> {
    actions(command)
        .into_iter()
        .filter_map(|action| action.push)
        .collect()
}

#[test]
fn a_repository_the_line_does_not_name_is_unresolved() {
    for (command, unresolved) in [
        ("cd \"$REPO\" && git commit -m x", Some("$REPO")),
        ("cd $REPO && cd sub && git push", Some("$REPO/sub")),
        ("cd - && git commit -m x", Some("-")),
        (
            "git -C \"$(git rev-parse --show-toplevel)\" commit",
            Some("$(git rev-parse --show-toplevel)"),
        ),
        ("GIT_DIR=$X git commit", Some("$X")),
        ("git --work-tree=${W} commit", Some("${W}")),
        ("cd ~other && git commit -m x", Some("~other")),
        ("pushd $A && git commit -m x", Some("$A")),
        // A later directory the line names takes over.
        ("cd $X && cd /abs && git commit", None),
        ("cd - && popd; pushd /a && git commit", None),
        ("cd ~/p && git commit", None),
        ("cd ./- && git commit", None),
        ("git commit -m \"$MSG\"", None),
        // A command substitution is part of the word it is in.
        (
            "git -C $(git rev-parse --show-toplevel) commit -m x",
            Some("$(…)"),
        ),
        ("cd $(mktemp -d)/x && git commit -m x", Some("$(…)/x")),
        ("git -C `pwd` commit -m x", Some("$(…)")),
        ("git commit -m $(cat msg) a", None),
    ] {
        let found = actions(command);
        assert_eq!(found.len(), 1, "{command:?}");
        assert_eq!(found[0].unresolved(), unresolved, "{command:?}");
    }
}

#[test]
fn a_push_names_what_it_sends() {
    let push = |remote: Option<&str>, refs: Vec<PushRef>| Push {
        follow_tags: None,
        unhooked: false,
        remote: remote.map(str::to_owned),
        refs,
    };
    let current = |remote: Option<&str>| push(remote, vec![PushRef::Current]);
    let every_ref = || {
        let all = PushRef::Matching("refs/*".to_owned());
        vec![PushRef::Branches, PushRef::Tags, all]
    };
    let sends = |src: &str, dst: Option<&str>| PushRef::Ref {
        src: src.to_owned(),
        dst: dst.map(str::to_owned),
    };
    let origin = Some("origin");
    for (command, expected) in [
        ("git push", vec![current(None)]),
        ("git push origin", vec![current(origin)]),
        (
            "git push --follow-tags",
            vec![Push {
                follow_tags: Some(true),
                unhooked: false,
                ..current(None)
            }],
        ),
        (
            "git push --no-follow-tags",
            vec![Push {
                follow_tags: Some(false),
                unhooked: false,
                ..current(None)
            }],
        ),
        ("git push -o ci.skip --repo=up", vec![current(Some("up"))]),
        (
            "git push -u origin HEAD",
            vec![push(origin, vec![sends("HEAD", None)])],
        ),
        (
            "git push origin a:b +c refs/heads/d:refs/heads/e",
            vec![push(
                origin,
                vec![
                    sends("a", Some("b")),
                    sends("c", None),
                    sends("refs/heads/d", Some("refs/heads/e")),
                ],
            )],
        ),
        (
            "git push --force-with-lease --push-option x origin main",
            vec![push(origin, vec![sends("main", None)])],
        ),
        (
            "git push --all origin",
            vec![push(origin, vec![PushRef::Branches])],
        ),
        (
            "git push --branches",
            vec![push(None, vec![PushRef::Branches])],
        ),
        (
            "git push --mirror backup",
            vec![push(Some("backup"), every_ref())],
        ),
        (
            "git push origin --tags",
            vec![push(origin, vec![PushRef::Tags])],
        ),
        (
            "git push origin main --tags",
            vec![push(origin, vec![sends("main", None), PushRef::Tags])],
        ),
        (
            "git push origin 'refs/heads/*:refs/heads/*' 'refs/tags/*'",
            vec![push(origin, vec![PushRef::Branches, PushRef::Tags])],
        ),
        (
            "git push origin 'refs/*:refs/*'",
            vec![push(origin, every_ref())],
        ),
        // The branches both sides have.
        (
            "git push origin :",
            vec![push(origin, vec![PushRef::Branches])],
        ),
        // What the line cannot name could be any branch or tag.
        (
            "git push -u origin \"$(git branch --show-current)\"",
            vec![push(origin, vec![PushRef::Branches, PushRef::Tags])],
        ),
        (
            "git push origin $BRANCH:main",
            vec![push(origin, vec![PushRef::Branches, PushRef::Tags])],
        ),
        // A deletion sends nothing.
        ("git push origin :gone", vec![push(origin, vec![])]),
        ("git push origin --delete gone", vec![push(origin, vec![])]),
        ("git push -d origin gone other", vec![push(origin, vec![])]),
        // A commit is no push.
        ("git commit -m push", vec![]),
    ] {
        assert_eq!(pushes(command), expected, "{command:?}");
    }
}

/// A commit or push in `dir`: `tracked` when it takes every tracked change along, `added` the
/// pathspecs an earlier `git add` named (none named: all of them).
fn action(dir: Option<&str>, tracked: bool, added: Option<&[&str]>) -> GitAction {
    GitAction {
        dir: dir.map(str::to_owned),
        git_dir: None,
        work_tree: None,
        tracked,
        added: added.map(|paths| paths.iter().map(|p| (*p).to_owned()).collect()),
        push: None,
        commit: Commit::default(),
    }
}

#[test]
fn pre_tool_asks_to_check_each_commit_or_push_where_it_runs() {
    let plain = action(None, false, None);
    let nothing: Vec<GitAction> = Vec::new();
    for (command, expected) in [
        ("git commit -m x", vec![plain.clone()]),
        ("git commit --amend --no-edit", vec![plain.clone()]),
        ("git commit -am x", vec![action(None, true, None)]),
        ("git commit -a", vec![action(None, true, None)]),
        ("git commit --all -m x", vec![action(None, true, None)]),
        ("git commit -m 'add -a flag'", vec![plain.clone()]),
        ("git push", vec![plain.clone()]),
        ("git push origin main", vec![plain.clone()]),
        ("git --no-pager commit -m x", vec![plain.clone()]),
        ("FOO=1 git commit -m x", vec![plain.clone()]),
        ("sudo git push", vec![plain.clone()]),
        ("git commit -m x && git push", vec![plain.clone()]),
        // The directory the command works in.
        (
            "git -C /r commit -m x",
            vec![action(Some("/r"), false, None)],
        ),
        (
            "git -c user.name=x -C r push",
            vec![action(Some("r"), false, None)],
        ),
        (
            "cd r && git commit -m x",
            vec![action(Some("r"), false, None)],
        ),
        (
            "cd /a && git -C b commit -m x",
            vec![action(Some("/a/b"), false, None)],
        ),
        (
            "cd a && cd /b && git push",
            vec![action(Some("/b"), false, None)],
        ),
        (
            "cd ~/proj && git commit -m x",
            vec![action(Some("~/proj"), false, None)],
        ),
        (
            "cd a && git commit -m x && cd ../b && git commit -m y",
            vec![
                action(Some("a"), false, None),
                action(Some("a/../b"), false, None),
            ],
        ),
        // What an earlier `git add` stages is not staged yet when the hook runs.
        (
            "git add -A && git commit -m x",
            vec![action(None, false, Some(&[]))],
        ),
        (
            "git add --all; git commit -m x",
            vec![action(None, false, Some(&[]))],
        ),
        (
            "git add a.txt b/c && git commit -m x",
            vec![action(None, false, Some(&["a.txt", "b/c"]))],
        ),
        (
            "git add -f a && git add b && git commit",
            vec![action(None, false, Some(&["a", "b"]))],
        ),
        (
            "git add . && git commit -m x",
            vec![action(None, false, Some(&["."]))],
        ),
        (
            "git add -u && git commit -m x",
            vec![action(None, true, None)],
        ),
        (
            "git add -- -odd && git commit -m x",
            vec![action(None, false, Some(&["-odd"]))],
        ),
        (
            "git add . && git commit -am x",
            vec![action(None, true, Some(&["."]))],
        ),
        // A push sends commits, not what is staged.
        ("git add a && git push", vec![plain.clone()]),
        (
            "git add . && git commit -m x && git push",
            vec![action(None, false, Some(&["."])), plain.clone()],
        ),
        ("git commit -m x && git add y", vec![plain.clone()]),
        // A repository's staging is its own.
        (
            "git -C a add . && git commit -m x",
            vec![action(None, false, None)],
        ),
        ("git status", nothing.clone()),
        ("git log --grep=commit", nothing.clone()),
        ("git diff --cached", nothing.clone()),
        ("git stash push", nothing.clone()),
        ("git commit-tree abc", nothing.clone()),
        ("git pushall", nothing.clone()),
        ("echo git push", nothing.clone()),
        ("gh pr create", nothing.clone()),
        ("git", nothing),
    ] {
        let mut actions = git(command);
        // A commit and the push after it run in the same place.
        actions.dedup();
        let mut expected = expected;
        expected.dedup();
        assert_eq!(actions, expected, "{command:?}");
    }
}

#[test]
fn a_cd_in_a_subshell_or_a_child_process_stays_there() {
    for (command, expected) in [
        (
            "(cd sub && git commit -m x) && git push",
            vec![action(Some("sub"), false, None), action(None, false, None)],
        ),
        ("(cd sub); git commit -m x", vec![action(None, false, None)]),
        (
            "(cd a); (cd b; git push)",
            vec![action(Some("b"), false, None)],
        ),
        (
            "cd a && (cd b && git commit) && git push",
            vec![
                action(Some("a/b"), false, None),
                action(Some("a"), false, None),
            ],
        ),
        (
            "echo $(cd sub && pwd); git push",
            vec![action(None, false, None)],
        ),
        ("echo `cd sub`; git push", vec![action(None, false, None)]),
        (
            "bash -c 'cd sub' && git push",
            vec![action(None, false, None)],
        ),
        (
            "bash -c 'cd sub && git push'",
            vec![action(Some("sub"), false, None)],
        ),
        // Each command of a pipeline, and a command sent to the background, is a child.
        ("cd sub | cat; git push", vec![action(None, false, None)]),
        ("echo | cd sub; git push", vec![action(None, false, None)]),
        ("cd sub & git push", vec![action(None, false, None)]),
        (
            "ls | (cd sub; git push)",
            vec![action(Some("sub"), false, None)],
        ),
        // These are no children.
        (
            "cd sub || exit; git push",
            vec![action(Some("sub"), false, None)],
        ),
        (
            "cd sub 2>&1 && git push",
            vec![action(Some("sub"), false, None)],
        ),
        (
            "{ cd sub; git commit; }; git push",
            vec![action(Some("sub"), false, None)],
        ),
    ] {
        let mut actions = git(command);
        actions.dedup();
        assert_eq!(actions, expected, "{command:?}");
    }
}

#[test]
fn a_directory_set_by_pushd_a_wrapper_or_git_itself_is_followed() {
    let at = |dir: &str| action(Some(dir), false, None);
    let repo = |dir: Option<&str>, git_dir: Option<&str>, work_tree: Option<&str>| GitAction {
        git_dir: git_dir.map(str::to_owned),
        work_tree: work_tree.map(str::to_owned),
        ..action(dir, false, None)
    };
    for (command, expected) in [
        ("pushd /b && git commit -m x", vec![at("/b")]),
        (
            "pushd /b; popd; git commit -m x",
            vec![action(None, false, None)],
        ),
        ("pushd /a && pushd b && popd && git push", vec![at("/a")]),
        ("env -C /b git commit -m x", vec![at("/b")]),
        ("env --chdir=/b git commit -m x", vec![at("/b")]),
        ("cd /a && env -C b git push", vec![at("/a/b")]),
        ("sudo -D /b git commit -m x", vec![at("/b")]),
        ("git -C a -C b commit -m x", vec![at("a/b")]),
        (
            "git --git-dir /b/.git --work-tree /b commit -m x",
            vec![repo(None, Some("/b/.git"), Some("/b"))],
        ),
        (
            "git --git-dir=/b/.git commit -m x",
            vec![repo(None, Some("/b/.git"), None)],
        ),
        (
            "GIT_DIR=/b/.git GIT_WORK_TREE=/b git push",
            vec![repo(None, Some("/b/.git"), Some("/b"))],
        ),
        (
            "cd /r && git --work-tree=w commit -m x",
            vec![repo(Some("/r"), None, Some("/r/w"))],
        ),
        // A list sent to the background runs in a child as a whole.
        (
            "cd /b && sleep 1 & git commit -m x",
            vec![action(None, false, None)],
        ),
        ("cd /b &&\ngit push", vec![at("/b")]),
        ("cd /b\ngit push", vec![at("/b")]),
    ] {
        let mut actions = git(command);
        actions.dedup();
        assert_eq!(actions, expected, "{command:?}");
    }
}

#[test]
fn a_commit_that_names_paths_takes_their_working_tree_along() {
    for (command, expected) in [
        (
            "git commit -m x notes.txt",
            action(None, false, Some(&["notes.txt"])),
        ),
        (
            "git commit -i -m x a b",
            action(None, false, Some(&["a", "b"])),
        ),
        ("git commit -o a", action(None, false, Some(&["a"]))),
        (
            "git commit -am 'msg' -- a",
            action(None, true, Some(&["a"])),
        ),
        ("git commit -mfix a", action(None, false, Some(&["a"]))),
        (
            "git commit --message x --author 'A <a>' a",
            action(None, false, Some(&["a"])),
        ),
        (
            "git commit --message=x a",
            action(None, false, Some(&["a"])),
        ),
        ("git commit -F msg.txt", action(None, false, None)),
        ("git commit -C HEAD --amend", action(None, false, None)),
        ("git commit -S -s -m x", action(None, false, None)),
        (
            "git commit --pathspec-from-file=list -m x",
            action(None, false, Some(&[])),
        ),
        (
            "git add a && git commit -m x b",
            action(None, false, Some(&["b"])),
        ),
        (
            "git add -A && git commit -m x b",
            action(None, false, Some(&["b"])),
        ),
        (
            "git add a && git commit -m x --include b",
            action(None, false, Some(&["a", "b"])),
        ),
    ] {
        assert_eq!(git(command), vec![expected], "{command:?}");
    }
}

#[test]
fn an_add_that_names_paths_stages_only_those_paths() {
    for (command, expected) in [
        (
            "git add -u a.txt && git commit -m x",
            action(None, false, Some(&["a.txt"])),
        ),
        (
            "git add --update -- a b && git commit -m x",
            action(None, false, Some(&["a", "b"])),
        ),
        (
            "git add -A sub && git commit -m x",
            action(None, false, Some(&["sub"])),
        ),
        ("git add -u && git commit -m x", action(None, true, None)),
        (
            "git add -A && git commit -m x",
            action(None, false, Some(&[])),
        ),
    ] {
        assert_eq!(git(command), vec![expected], "{command:?}");
    }
}

#[test]
fn a_wrappers_option_values_are_not_the_command() {
    for command in [
        "sudo -u root npm i",
        "sudo -u root -g wheel -- npm i",
        "env -u HOME npm i",
        "nice -n 5 npx tsc",
        "doas -u root pnpm i",
        "sudo -E FOO=1 yarn",
    ] {
        assert!(blocked(&bash(command), false).is_some(), "{command:?}");
    }
    assert!(git("sudo -u me git push").len() == 1);
}

#[test]
fn a_wrapper_that_takes_values_before_its_command_still_runs_it() {
    for command in [
        "timeout 60 npm test",
        "timeout -s KILL 5m npx tsc",
        "timeout --kill-after 5 60 yarn",
        "ls | xargs npm i",
        "xargs -n 1 -P 4 pnpm add",
        "stdbuf -oL yarn build",
        "stdbuf -o L npm test",
        "ionice -c 3 npm i",
        "setsid npm start",
        "flock /tmp/lock npm i",
        "flock -w 5 /tmp/lock npm i",
        "chrt 10 npm i",
        "taskset 0x1 npm i",
    ] {
        assert!(blocked(&bash(command), false).is_some(), "{command:?}");
    }
    for command in [
        "timeout 60 bun test",
        "xargs echo npm",
        "flock /tmp/npm bun i",
    ] {
        assert!(blocked(&bash(command), false).is_none(), "{command:?}");
    }
}

#[test]
fn a_package_manager_is_refused_before_the_diff_is_asked_for() {
    assert!(blocked(&bash("npm i && git commit -m x"), false).is_some());
}

#[test]
fn a_heredoc_body_is_text_not_commands() {
    assert!(matches!(
        pre_tool(
            &bash("cat <<EOF > notes\nnpm install\nEOF\nls"),
            false,
            default_budget
        ),
        PreTool::Allow
    ));
    assert!(matches!(
        pre_tool(
            &bash("cat <<-'EOF'\n\tnpm install\n\tEOF\nls"),
            false,
            default_budget
        ),
        PreTool::Allow
    ));
    assert!(blocked(&bash("cat <<'EOF'\nnpm i\nEOF\nnpm i"), false).is_some());
    // Unless the command it feeds is a shell, which runs it.
    assert!(blocked(&bash("bash <<'EOF'\nnpm i\nEOF"), false).is_some());
    // The line that ends it is no command of its script.
    for command in ["bash <<npm\nls\nnpm", "bash <<-'npm'\n\tls\n\tnpm\nls"] {
        assert_eq!(blocked(&bash(command), false), None, "{command:?}");
    }
    assert!(git("cat <<EOF\ngit push\nEOF").is_empty());
}

const DIFF: &str = "diff --git a/src/a.txt b/src/a.txt
index 111..222 100644
--- a/src/a.txt
+++ b/src/a.txt
@@ -1,3 +1,4 @@
 context
-old line
+new line by Me@Example.Invalid today
+++ not a header
diff --git a/b.txt b/b.txt
--- a/b.txt
+++ b/b.txt
@@ -1 +1 @@
-me@example.invalid removed
+clean
";

/// The refusal for a commit whose staged diff is `diff`, in the repo `repo`.
fn private_address(diff: &str, addresses: &[String]) -> Option<String> {
    let changes = Changes {
        index: diff.to_owned(),
        ..Changes::default()
    };
    let staged = Staged {
        changes,
        ..Staged::default()
    };
    gantry_core::hook::private_address("repo", &staged, &[], addresses)
}

fn pushed_address(commits: &[Patch], addresses: &[String]) -> Option<String> {
    let sent = Sent {
        commits: commits.to_vec(),
        ..Sent::default()
    };
    gantry_core::hook::pushed_address("repo", &sent, addresses)
}

fn addresses(list: &[&str]) -> Vec<String> {
    list.iter().map(|a| (*a).to_owned()).collect()
}

#[test]
fn a_staged_diff_adding_a_private_address_is_refused_naming_the_file() {
    let reason = private_address(DIFF, &addresses(&["me@example.invalid"])).unwrap();
    assert!(reason.contains("src/a.txt"), "{reason}");
    assert!(
        !reason.contains("example.invalid"),
        "the address stays out of the line: {reason}"
    );
    assert!(
        !reason.contains('\n') && reason.chars().count() <= 200,
        "{reason}"
    );
}

#[test]
fn a_private_address_that_is_only_removed_or_in_context_passes() {
    let removed = "diff --git a/b.txt b/b.txt\n--- a/b.txt\n+++ b/b.txt\n@@ -1 +1 @@\n-me@example.invalid\n+clean\n";
    let context = "diff --git a/b.txt b/b.txt\n--- a/b.txt\n+++ b/b.txt\n@@ -1,2 +1,2 @@\n me@example.invalid\n-a\n+b\n";
    for diff in [removed, context, ""] {
        assert_eq!(
            private_address(diff, &addresses(&["me@example.invalid"])),
            None,
            "{diff}"
        );
    }
}

#[test]
fn with_no_address_configured_nothing_is_private() {
    assert_eq!(private_address(DIFF, &[]), None);
    // An empty entry would match every line.
    assert_eq!(private_address(DIFF, &addresses(&[""])), None);
    assert!(private_address(DIFF, &addresses(&["", "ME@EXAMPLE.INVALID"])).is_some());
}

#[test]
fn any_of_several_addresses_is_private() {
    let diff =
        "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -0,0 +1 @@\n+reach me at other@example.invalid\n";
    let reason = private_address(
        diff,
        &addresses(&["me@example.invalid", "other@example.invalid"]),
    );
    assert!(reason.unwrap().contains(" x"));
}

#[test]
fn a_file_named_with_the_private_address_is_not_named_in_the_line() {
    let diff = "diff --git a/me@example.invalid.txt b/me@example.invalid.txt\n--- a/me@example.invalid.txt\n+++ b/me@example.invalid.txt\n@@ -0,0 +1 @@\n+me@example.invalid\n";
    let reason = private_address(diff, &addresses(&["me@example.invalid"])).unwrap();
    assert!(
        !reason.to_lowercase().contains("example.invalid"),
        "{reason}"
    );
}

#[test]
fn a_new_or_renamed_file_named_with_the_address_is_refused_even_with_clean_content() {
    let created = "diff --git a/me@example.invalid.txt b/me@example.invalid.txt\nnew file mode 100644\nindex 0000000..e69de29\n";
    let renamed = "diff --git a/old.txt b/me@example.invalid.txt\nsimilarity index 100%\nrename from old.txt\nrename to me@example.invalid.txt\n";
    let deleted = "diff --git a/me@example.invalid.txt b/me@example.invalid.txt\ndeleted file mode 100644\n--- a/me@example.invalid.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-gone\n";
    let addresses = addresses(&["me@example.invalid"]);
    for diff in [created, renamed] {
        let reason = private_address(diff, &addresses).expect(diff);
        assert!(
            !reason.to_lowercase().contains("example.invalid"),
            "{reason}"
        );
    }
    assert_eq!(private_address(deleted, &addresses), None);
}

fn patch(commit: &str, diff: &str) -> Patch {
    Patch {
        commit: commit.to_owned(),
        diff: diff.to_owned(),
        ..Patch::default()
    }
}

const CLEAN: &str = "diff --git a/c.txt b/c.txt\n--- a/c.txt\n+++ b/c.txt\n@@ -0,0 +1 @@\n+fine\n";

#[test]
fn a_push_is_refused_naming_the_commit_that_adds_the_address() {
    let me = addresses(&["me@example.invalid"]);
    let sent = [
        patch("1111111", CLEAN),
        patch("2222222", DIFF),
        patch("3333333", CLEAN),
    ];

    let reason = pushed_address(&sent, &me).unwrap();

    assert!(
        reason.contains("2222222") && reason.contains("src/a.txt"),
        "{reason}"
    );
    assert!(!reason.contains("1111111") && !reason.contains("3333333"));
    assert!(!reason.contains("example.invalid"), "{reason}");
    assert!(
        !reason.contains('\n') && reason.chars().count() <= 200,
        "{reason}"
    );
    assert_eq!(pushed_address(&[patch("1111111", CLEAN)], &me), None);
    assert_eq!(pushed_address(&[], &me), None);
}

#[test]
fn a_merge_that_adds_the_address_in_its_own_lines_is_refused() {
    // A combined diff: lines the merge itself adds start with `++`, or with `+` in a column.
    let merge = "diff --cc notes.txt\nindex 111,222..333\n--- a/notes.txt\n+++ b/notes.txt\n@@@ -1,1 -1,1 +1,1 @@@\n- a\n -b\n++me@example.invalid\n";

    let reason = pushed_address(
        &[patch("4444444", merge)],
        &addresses(&["me@example.invalid"]),
    );

    let reason = reason.unwrap();
    assert!(
        reason.contains("4444444") && reason.contains("notes.txt"),
        "{reason}"
    );
}

#[test]
fn a_wrappers_long_options_take_their_values_too() {
    for command in [
        "sudo --user root npm i",
        "sudo --user=root npm i",
        "env --unset HOME npm i",
    ] {
        assert!(blocked(&bash(command), false).is_some(), "{command:?}");
    }
}

#[test]
fn a_line_mentions_a_private_address_as_a_diff_would_add_it() {
    let list = addresses(&["Owner@Example.invalid", " "]);
    for (text, mentions) in [
        ("cannot read notes-owner@example.invalid.txt: denied", true),
        ("git diff failed: fatal: not a git repository", false),
        ("", false),
    ] {
        assert_eq!(mentions_private(text, &list), mentions, "{text:?}");
    }
    assert!(!mentions_private("anything", &addresses(&[" "])));
}

#[test]
fn the_list_is_an_address_a_line_and_says_which_lines_are_not() {
    let list = address_list(
        "# mine\n\n a@example.invalid \n b+x#y@example.invalid # work\nNot One <c@example.invalid>\nd\n",
    );

    assert_eq!(
        list.addresses,
        [
            "a@example.invalid",
            "b+x#y@example.invalid",
            "Not One <c@example.invalid>",
            "d"
        ]
    );
    assert_eq!(list.odd_lines, [5, 6]);
}

/// A process table the kill rule reads instead of /proc.
struct Table(Vec<Process>);

impl Processes for Table {
    fn get(&self, pid: u32) -> Option<Process> {
        self.0.iter().find(|p| p.pid == pid).cloned()
    }
    fn all(&self) -> Vec<Process> {
        self.0.clone()
    }
}

/// The agent's own processes, in its own group, and a CI job's: 2001 and 2002 run as sub-UIDs
/// in a container, 2003 is the owner's runner in the CI slice.
fn machine() -> Table {
    let mine = |pid, name: &str, cmdline: &str| Process {
        pid,
        ppid: 999,
        pgid: 1000,
        uid: 1000,
        real_uid: 1000,
        name: name.to_owned(),
        cmdline: cmdline.to_owned(),
        cgroup: "0::/user.slice/user-1000.slice/user@1000.service/app.slice/agent.scope".to_owned(),
    };
    let ci = |pid, uid, name: &str, cmdline: &str| Process {
        pid,
        ppid: 1999,
        pgid: 2000,
        uid,
        real_uid: uid,
        name: name.to_owned(),
        cmdline: cmdline.to_owned(),
        cgroup: "0::/user.slice/user-1000.slice/user@1000.service/ci.slice/job-710.scope"
            .to_owned(),
    };
    Table(vec![
        mine(1001, "bun", "bun run dev"),
        mine(1002, "sleep", "sleep 30"),
        Process {
            cgroup: "0::/user.slice/user-1000.slice/user@1000.service/app.slice/podman.scope"
                .to_owned(),
            ..ci(2001, 100_999, "bun", "bun test --ci")
        },
        ci(2002, 101_000, "cargo", "cargo test --workspace"),
        Process {
            uid: 1000,
            ..ci(2003, 1000, "peekabus-runne", "peekabus-runner --job 710")
        },
    ])
}

/// The CI slice the tests' machine config names.
const SLICE: &str = "ci.slice";

fn ci_refusal(command: &str) -> Option<String> {
    guarded_kill(&bash(command), &machine(), SLICE)
}

#[test]
fn a_kill_aimed_at_a_ci_jobs_process_is_refused_saying_why() {
    for command in [
        // A sub-UID, by its uid alone (its cgroup is not the CI slice).
        "kill 2001",
        // The owner's own uid, in the CI slice.
        "kill 2003",
        "kill -9 2002",
        "kill -KILL 2002",
        "kill -SIGTERM 2002",
        "kill -s TERM 2002",
        "kill --signal=KILL 2002",
        "kill -n 9 2002",
        "kill 1002 2002",
        "kill -- 2002",
        "/usr/bin/kill 2002",
        "sudo kill 2002",
        "cd x && kill 2002",
        "true; kill -9 1001 2001 1002",
        "ps aux | grep bun && kill 2001",
        "bash -c 'kill 2001'",
        "echo $(kill 2001)",
        // Its process group, and every process the caller may signal.
        "kill -9 -2000",
        "kill -- -2000",
        "kill -9 -1",
    ] {
        let reason = ci_refusal(command).unwrap_or_else(|| panic!("{command:?} should be refused"));
        assert!(!reason.contains('\n'), "{reason}");
        assert!(reason.chars().count() <= 200, "{reason}");
        assert!(reason.contains("CI"), "{reason}");
    }
}

#[test]
fn a_pkill_or_killall_whose_pattern_matches_a_ci_jobs_process_is_refused() {
    for command in [
        // pkill matches the name, as a regex, unless -f matches the command line.
        "pkill bun",
        "pkill -9 car",
        "pkill -KILL 'carg.'",
        "pkill -x cargo",
        "pkill -i BUN",
        "pkill peekabus",
        "pkill -f 'cargo test'",
        "pkill -f -- '--workspace'",
        "pkill -u me bun",
        "pkill .",
        // Filters that still pick a CI job's process, or that the hook can't check.
        "pkill -P 1999 cargo",
        "pkill --parent=999,1999 cargo",
        "pkill -u 101000 cargo",
        "pkill -U101000 cargo",
        "pkill -u me cargo",
        "pkill -g 0 cargo",
        // killall matches whole names, or regexes with -r.
        "killall cargo",
        "killall -9 bun",
        "killall -I CARGO",
        "killall -r '^car'",
        "killall sleep cargo",
        "/usr/bin/killall bun",
        "cd x && pkill bun",
    ] {
        let reason = ci_refusal(command).unwrap_or_else(|| panic!("{command:?} should be refused"));
        // A stack's postgres runs as a sub-UID under a rootless daemon: the guard keeps it too.
        assert!(
            reason.contains("CI job") && reason.contains("stack"),
            "{reason}"
        );
        assert!(reason.chars().count() <= 200, "{reason}");
    }
}

#[test]
fn pkill_picks_by_effective_uid_with_u_and_by_real_uid_with_capital_u() {
    // A CI job's process the owner started, running as a sub-UID.
    let job = Table(vec![Process {
        pid: 2002,
        ppid: 1999,
        pgid: 2000,
        uid: 101_000,
        real_uid: 1000,
        name: "cargo".to_owned(),
        cmdline: "cargo test".to_owned(),
        cgroup: "0::/user.slice/user-1000.slice/user@1000.service/app.slice/x.scope".to_owned(),
    }]);
    for command in [
        "pkill -U 1000 cargo",
        "pkill --uid=1000 cargo",
        "pkill -u 101000 cargo",
        "pkill --euid 101000 cargo",
    ] {
        assert!(
            guarded_kill(&bash(command), &job, SLICE).is_some(),
            "{command:?} should be refused"
        );
    }
    for command in [
        "pkill -U 101000 cargo",
        "pkill --uid 101000 cargo",
        "pkill -u 1000 cargo",
    ] {
        assert_eq!(
            guarded_kill(&bash(command), &job, SLICE),
            None,
            "{command:?} should run"
        );
    }
}

#[test]
fn a_pattern_pkill_or_killall_itself_rejects_kills_nothing() {
    for command in [
        "pkill '['",
        "pkill -f '(cargo'",
        "pkill 'bun\\'",
        "pkill -x '('",
        "pkill -9 -- '[a'",
        "pkill '[[:alpha:]'",
        "pkill '(c)\\1[]'",
        "pkill '[é'",
        "pkill '[[:alpha:]é'",
        "killall -r '[c'",
        // A reversed range: glibc refuses it, as `pkill: Invalid range end`.
        "pkill '[z-a]'",
        "pkill -f 'x[9-0]'",
        "killall -r '^[Z-A]'",
    ] {
        assert_eq!(ci_refusal(command), None, "{command:?} should run");
    }
    // One that glibc reads and the regex crate can't, with a backreference or a lone ')', is read
    // as if each backreference matched anything and the ')' were itself.
    for command in [
        "pkill '^worker([0-9])\\1$'",
        "pkill ')'",
        "pkill -f 'worker)'",
        "pkill '(c)\\1[]x][[:alpha:]]'",
        "pkill '(c)\\1[é]'",
        "killall -r '^(s)\\1'",
        "killall -r '(c)\\1[)]'",
    ] {
        assert_eq!(ci_refusal(command), None, "{command:?} should run");
    }
    for command in [
        // In a bracket expression a backslash is itself, and out of one `\\a` is an `a`.
        "pkill 'ca[\\r]go'",
        "pkill '^(c)\\1*a[\\r]go'",
        "pkill 'c\\argo'",
        // peekabus-runne, the CI runner, holds a doubled 'n'.
        "pkill '(n)\\1'",
        "killall -r 'r(u)n\\1*'",
        // Read as matching more than glibc would: the c of cargo, and anything after.
        "killall -r '(c)\\1'",
        // A range across case, whose order hangs on the locale's collation, may match anything.
        "pkill '[a-Z]'",
    ] {
        assert!(
            ci_refusal(command).is_some_and(|reason| reason.contains("CI")),
            "{command:?} should be refused"
        );
    }
}

#[test]
fn a_posix_class_reaches_past_ascii_as_glibcs_does_in_a_utf8_locale() {
    let cafe = Table(vec![Process {
        pid: 2004,
        ppid: 1999,
        pgid: 2000,
        uid: 1000,
        real_uid: 1000,
        name: "café".to_owned(),
        cmdline: "café --serve".to_owned(),
        cgroup: "0::/user.slice/user-1000.slice/user@1000.service/ci.slice/job-710.scope"
            .to_owned(),
    }]);
    for command in [
        "pkill '^caf[[:alpha:]]$'",
        "pkill '^caf[[:alnum:]]$'",
        "pkill '^caf[[:lower:]]$'",
        "pkill -i '^CAF[[:upper:]]$'",
        "pkill '^caf[[:graph:]]$'",
        "pkill '^caf[[:print:]]$'",
        "killall -r '^caf[^[:digit:]]$'",
    ] {
        assert!(
            guarded_kill(&bash(command), &cafe, SLICE).is_some(),
            "{command:?} should be refused"
        );
    }
    // Negated, a class read wider than glibc's would pick fewer: `_` is in no POSIX letter class.
    let underscore = Table(vec![Process {
        name: "_".to_owned(),
        ..cafe.0[0].clone()
    }]);
    for command in [
        "killall -r '^[^[:alpha:]]$'",
        "pkill '^[^[:alnum:][:space:]]$'",
    ] {
        assert!(
            guarded_kill(&bash(command), &underscore, SLICE).is_some(),
            "{command:?} should be refused"
        );
    }
    for command in ["pkill '^caf[[:digit:]]$'", "pkill '^caf[[:punct:]]$'"] {
        assert_eq!(
            guarded_kill(&bash(command), &cafe, SLICE),
            None,
            "{command:?} should run"
        );
    }
}

proptest::proptest! {
    /// Whatever pattern pkill or killall -r is given, bracket and group marks and multibyte
    /// characters in any order, the guard answers rather than panics.
    #[test]
    fn any_pkill_or_killall_pattern_gets_an_answer(pattern in "[\\[\\]()\\\\:=.^éa]{0,12}") {
        for command in [
            format!("pkill '{pattern}'"),
            format!("pkill -x '{pattern}'"),
            format!("killall -r '{pattern}'"),
        ] {
            let _ = ci_refusal(&command);
        }
    }
}

#[test]
fn a_kill_of_the_agents_own_processes_still_runs() {
    for command in [
        "kill 1001",
        "kill -9 1001 1002",
        "kill -- -1000",
        "kill 0",
        "kill -1",
        "kill -l 9",
        "kill -l",
        "kill 4242",
        "kill $!",
        "kill $pid",
        "kill %1",
        "kill $(pgrep sleep)",
        "pgrep bun | xargs kill",
        "pkill sleep",
        "pkill -x car",
        "pkill -f 'sleep 30'",
        // Filters that leave only the agent's own processes.
        "pkill -P 999 '^cargo$'",
        "pkill --parent 999 bun",
        "pkill -u 1000 cargo",
        "pkill -g 1000 bun",
        "pkill -P 999,998 .",
        "killall sleep",
        "killall car",
        "killall -r '^sle'",
        "echo kill 2001",
        "ps -o uid,cgroup -p 2001",
        "pgrep -af cargo",
        "",
    ] {
        assert_eq!(ci_refusal(command), None, "{command:?} should run");
    }
    // Only Bash and the REPL run commands.
    let other = json!({"tool_name": "Read", "tool_input": {"command": "kill 2001"}});
    assert_eq!(guarded_kill(&other, &machine(), SLICE), None);
}

#[test]
fn a_repl_scripts_kill_of_a_ci_jobs_process_is_refused_too() {
    let repl = |code: &str| json!({"tool_name": "REPL", "tool_input": {"code": code}});
    for code in [
        "await $`kill -9 2001`",
        "await $('pkill cargo')",
        "const a = 1;\nawait Promise.all([$`ls`, $`kill 2003`])",
    ] {
        let reason = guarded_kill(&repl(code), &machine(), SLICE);
        assert!(
            reason.is_some_and(|r| r.contains("CI")),
            "{code:?} should be refused"
        );
    }
    for code in ["await $`kill ${pid}`", "await $`kill 1001`", "'kill 2001'"] {
        assert_eq!(
            guarded_kill(&repl(code), &machine(), SLICE),
            None,
            "{code:?} should run"
        );
    }
}

#[test]
fn a_ci_job_is_a_sub_uid_or_a_cgroup_under_the_ci_slice() {
    let process = |uid, cgroup: &str| Process {
        pid: 1,
        ppid: 0,
        pgid: 1,
        uid,
        real_uid: uid,
        name: "x".to_owned(),
        cmdline: "x".to_owned(),
        cgroup: cgroup.to_owned(),
    };
    let user = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/x.scope";
    assert!(process(100_000, user).guarded(SLICE).is_some());
    assert!(process(99_999, user).guarded(SLICE).is_none());
    assert!(
        process(0, "0::/system.slice/ci.slice/job.scope")
            .guarded(SLICE)
            .is_some()
    );
    assert!(
        process(1000, "0::/user.slice/not-ci.slice/x.scope")
            .guarded(SLICE)
            .is_none()
    );
    // A v1 hierarchy line names the slice after its controllers.
    assert!(
        process(1000, "12:cpu,cpuacct:/ci.slice/x\n0::/")
            .guarded(SLICE)
            .is_some()
    );
}

#[test]
fn a_ci_job_is_one_only_when_the_machine_config_names_a_ci_slice() {
    let job = Process {
        pid: 1,
        ppid: 0,
        pgid: 1,
        uid: 100_000,
        real_uid: 100_000,
        name: "x".to_owned(),
        cmdline: "x".to_owned(),
        cgroup: "0::/user.slice/user-1000.slice/user@1000.service/ci.slice/x.scope".to_owned(),
    };
    assert_eq!(
        job.guarded("").as_deref(),
        Some("a stack's process (sub-UID 100000)"),
        "with no CI, a sub-UID is a stack's"
    );
    assert_eq!(
        job.guarded("other-ci.slice").as_deref(),
        Some("a CI job's or stack's process (sub-UID 100000)")
    );
    let mine = Process {
        uid: 1000,
        real_uid: 1000,
        ..job
    };
    assert_eq!(mine.guarded(""), None);
    assert_eq!(mine.guarded("other-ci.slice"), None);
    assert!(mine.guarded("ci.slice").is_some());
}

#[test]
fn with_no_ci_slice_the_kill_guard_keeps_only_stacks() {
    // 2003 runs in the slice CI would be, but none is configured.
    for command in ["kill -9 2003", "kill 1001 2003", "pkill peekabus"] {
        assert_eq!(
            guarded_kill(&bash(command), &machine(), ""),
            None,
            "{command:?} should run"
        );
    }
    // 2001 and 2002 run as sub-UIDs: with no CI, a stack's.
    for command in [
        "kill -9 2001",
        "kill 2002 2003",
        "pkill cargo",
        "kill -- -1",
    ] {
        let reason = guarded_kill(&bash(command), &machine(), "")
            .unwrap_or_else(|| panic!("{command:?} should be refused"));
        assert!(
            reason.contains("a stack's process (sub-UID"),
            "{command:?}: {reason}"
        );
    }
}

/// A stack's postgres in the dev daemon's stacks slice, as the owner sees it under a rootless
/// daemon, and a sub-UID process of another of its containers.
fn stacks() -> Table {
    let stack = |pid, uid, cgroup: &str| Process {
        pid,
        ppid: 2999,
        pgid: pid,
        uid,
        real_uid: uid,
        name: "postgres".to_owned(),
        cmdline: "postgres -D /etc/postgresql".to_owned(),
        cgroup: cgroup.to_owned(),
    };
    Table(vec![
        stack(
            3001,
            1000,
            "0::/user.slice/user-1000.slice/user@1000.service/stacks.slice/docker-3f2a.scope",
        ),
        stack(
            3002,
            100_070,
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/x.scope",
        ),
    ])
}

#[test]
fn with_no_ci_slice_a_kill_of_a_stacks_process_is_refused_naming_the_stack() {
    for (command, why) in [
        ("kill 3001", "in stacks.slice"),
        ("kill -9 3002", "sub-UID 100070"),
        ("pkill postgres", "in stacks.slice"),
    ] {
        let reason = guarded_kill(&bash(command), &stacks(), "")
            .unwrap_or_else(|| panic!("{command:?} should be refused"));
        assert!(
            reason.contains("a stack's process") && reason.contains(why),
            "{command:?}: {reason}"
        );
        assert!(!reason.contains("CI"), "{command:?}: {reason}");
    }
}

#[test]
fn with_a_ci_slice_a_stacks_slice_process_is_a_stacks_too() {
    let reason = guarded_kill(&bash("kill 3001"), &stacks(), SLICE).expect("3001 is a stack's");
    assert!(
        reason.contains("a stack's process (in stacks.slice)"),
        "{reason}"
    );
}

#[test]
fn a_pkill_of_a_ci_jobs_process_in_a_monitor_command_is_refused() {
    let mut call = bash("pkill bun");
    call["tool_name"] = json!("Monitor");
    assert!(guarded_kill(&call, &machine(), SLICE).is_some());
}

#[test]
fn the_kill_guards_refusal_names_the_slice_and_no_project() {
    let reason = ci_refusal("kill 2003").expect("2003 runs in the CI slice");
    assert!(
        reason.contains("PID 2003") && reason.contains("in ci.slice"),
        "{reason}"
    );
    assert!(!reason.contains("PeekaBus"), "{reason}");
}

#[test]
fn a_commit_or_push_in_quotes_or_a_here_document_is_found() {
    for (command, dir) in [
        ("echo \"$(git push)\"", None),
        ("out=\"$(cd /a && git commit -m x)\"; echo $out", Some("/a")),
        ("cd /a && echo \"`git push`\"", Some("/a")),
        ("bash <<'EOF'\ncd /a\ngit commit -m x\nEOF", Some("/a")),
        ("cd /a && bash -s <<EOF\ngit push\nEOF", Some("/a")),
        ("bash <<EOF\ncd $REPO\ngit push\nEOF", Some("$REPO")),
        ("bash -c 'echo \"$(git push)\"'", None),
        ("cat <<EOF\n$(git push)\nEOF", None),
    ] {
        let found = actions(command);
        assert_eq!(found.len(), 1, "{command:?}: {found:?}");
        assert_eq!(found[0].dir.as_deref(), dir, "{command:?}");
    }
    // A `cd` in there stays in there, and text is no command.
    for (command, dir) in [
        ("echo \"$(cd /a)\" && git push", None),
        ("bash <<'EOF'\ncd /a\nEOF\ngit push", None),
        ("git commit -m \"$(cat <<'EOF'\ngit push\nEOF\n)\"", None),
    ] {
        let found = actions(command);
        assert_eq!(found.len(), 1, "{command:?}: {found:?}");
        assert_eq!(found[0].dir.as_deref(), dir, "{command:?}");
    }
    assert!(actions("echo '$(git push)'").is_empty());
}

#[test]
fn a_folder_in_a_variable_is_read_where_a_literal_gives_it() {
    let earlier = |name: &str| (name == "OLD").then(|| "/old".to_owned());
    let dir = |code: &str| {
        let found = script_actions(code, &earlier);
        assert_eq!(found.len(), 1, "{code:?}: {found:?}");
        found[0].dir.clone().unwrap_or_default()
    };
    for (before, folder) in [
        ("const W = '/a';", "/a"),
        ("let W = \"/a\"; W = '/a'; W = W;", "/a"),
        ("const x = f()\nconst W = '/a'\n", "/a"),
        ("globalThis.W = '/a';", "/a"),
        ("const R = '/a', W = `${R}/b`;", "/a/b"),
        ("const V = '/a'; const W = V;", "/a"),
        ("const W = OLD;", "/old"),
        ("const W = '/a'; if (W == '/b') {} f(W, 1);", "/a"),
        ("const W = '/a'; x.W = '/b'; o = {W: '/c'};", "/a"),
        // What no literal gives is not known, whatever the name held before.
        ("", "${W}"),
        ("const W = '/a' + b;", "${W}"),
        ("let W = '/a'; W = await f();", "${W}"),
        ("const W = '/a'; const {W, x} = f();", "${W}"),
        ("const W = '/a'; const [x, W] = f();", "${W}"),
        ("const W = '/a'; for (const W of all)", "${W}"),
        ("const W = '/a'; all.map((W, i) =>", "${W}"),
        ("const W = `${x}/b`;", "${x}/b"),
        ("let W = '/a'; W = '/b';", "${W}"),
        ("let W = '/a'; W = `${W}/b`;", "${W}"),
        ("let W = '/a'; W += '/b';", "${W}"),
        ("let W = '/a'; W ??= '/b';", "${W}"),
        ("let W = '/a'; W ||= '/b';", "${W}"),
        ("let W = '/a'; W &&= f();", "${W}"),
        ("let W = 1; W++;", "${W}"),
        ("let W = '/a'; --W;", "${W}"),
        ("let W = '/a'; ({W} = f());", "${W}"),
        ("let W = '/a'; ({x: [W]} = f());", "${W}"),
        ("let W = '/a'; if (x) W = '/b';", "${W}"),
        ("let W = '/a'; if (x) { W = '/b' }", "${W}"),
        ("if (x) { globalThis.W = '/a' }", "${W}"),
        ("let W = '/a'; x && (W = '/b');", "${W}"),
        ("let W = '/a'; { const W = '/b'; }", "${W}"),
        (
            "let W = '/a'; const set = () => { W = '/b' }; set();",
            "${W}",
        ),
        (
            "const W = '/a'; Object.assign(globalThis, {W: '/b'});",
            "${W}",
        ),
        ("const W = '/a'; globalThis[k] = '/b';", "${W}"),
        ("let OLD; const W = OLD;", "${W}"),
        ("const W = '/a' as x;", "${W}"),
        ("const W = `${V}`, V = `${W}`;", "${V}"),
    ] {
        for push in ["$`cd ${W} && git push`", "$(`git -C ${W} push`)"] {
            assert_eq!(dir(&format!("{before} {push}")), folder, "{before}");
        }
    }
    // A name bound anywhere else in the script may be that one, wherever it is used.
    for code in [
        "async function f(OLD) { await $`git -C ${OLD} push` } await f(x)",
        "const f = async function (OLD) { await $`git -C ${OLD} push` }",
        "const o = { async f(a, OLD) { await $`git -C ${OLD} push` } }",
        "const f = async (OLD = '/a') => { await $`git -C ${OLD} push` }",
        "const f = async ({x: OLD}) => $`git -C ${OLD} push`",
        "const f = async (...OLD) => $`git -C ${OLD} push`",
        "const f = async OLD => $`git -C ${OLD} push`",
        "try { f() } catch (OLD) { await $`git -C ${OLD} push` }",
        "for (let OLD = '/a'; x; OLD = f()) await $`git -C ${OLD} push`",
        "for (const x of all) { await $`git -C ${OLD} push`; OLD = x }",
        "const f = () => $`git -C ${OLD} push`; OLD = x; await f()",
        "class OLD {} await $`git -C ${OLD} push`",
        "await $`git push`.cwd(OLD); function f(OLD) {}",
    ] {
        assert!(["${OLD}", "${…}"].contains(&dir(code).as_str()), "{code}");
    }
    for code in [
        "for (const x of [OLD, y]) { f(x) } await $`git -C ${OLD} push`",
        "if (f(OLD)) { g({cwd: OLD}) } await $`git -C ${OLD} push`",
        "const x = OLD + '/a', y = OLD ?? x;\nawait $`git -C ${OLD} push`",
        "all.map(async (x) => { await $`git -C ${OLD} push` })",
        "const x = OLD\nawait $`git -C ${OLD} push`",
    ] {
        assert_eq!(dir(code), "/old", "{code}");
    }
    assert_eq!(dir("const W = '/a b'; $`cd ${W} && git push`"), "/a b");
    assert_eq!(dir("$`cd ${OLD}/x && git push`"), "/old/x");
    assert_eq!(dir("$`git push`.nothrow().cwd('/a')"), "/a");
    assert_eq!(dir("$`git push`.cwd(`${OLD}/x`)"), "/old/x");
    assert_eq!(dir("$`git push`.cwd(a.b)"), "${…}");
    assert_eq!(dir("$`cd ${a.b} && git push`"), "${…}");
}

#[test]
fn a_variable_holds_what_the_last_script_to_set_it_gave() {
    let scripts = ["R = '/a'; W = '/b'", "const W = `${R}/c`", "R = '/d'"].map(str::to_owned);
    assert_eq!(given(&scripts, "W").as_deref(), Some("/a/c"));
    assert_eq!(given(&scripts, "R").as_deref(), Some("/d"));
    assert_eq!(given(&scripts, "X"), None);
    let lost = ["W = '/b'", "W = f()"].map(str::to_owned);
    assert_eq!(given(&lost, "W"), None);
}
