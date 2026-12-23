//! The pre-tool guards that keep the shared host whole: CPU burners, REPL wait loops, and JS
//! objects run as commands. Each row is a tool call; every deny has near-misses beside it that
//! must pass, since a false positive stops every agent on the machine.

use factory_core::hook::{DEFAULT_PUSH_TIMEOUT_MS, PreTool, pre_tool, run_jobs_loop};

fn default_budget() -> u64 {
    DEFAULT_PUSH_TIMEOUT_MS
}

const PUSH_HINT: &str =
    "give the push .timeout(900000) and read its output file if it moves to the background";
use serde_json::{Value, json};

fn bash(command: &str) -> Value {
    json!({"tool_name": "Bash", "tool_input": {"command": command}})
}

fn monitor(command: &str) -> Value {
    json!({"tool_name": "Monitor", "tool_input": {"command": command, "timeout_ms": 60000}})
}

#[test]
fn a_busy_loop_in_a_monitor_command_is_refused() {
    assert!(denied(&monitor("while :; do :; done")).is_some());
}

#[test]
fn an_rm_under_an_unset_variable_in_a_monitor_command_is_refused() {
    assert!(denied(&monitor(r#"rm -rf "$D"/x"#)).is_some());
}

#[test]
fn a_monitor_call_gets_no_hint_about_the_bash_time_limit() {
    for call in [
        monitor("git push"),
        // A watch on a socket runs no command.
        json!({"tool_name": "Monitor", "tool_input": {"ws": {"url": "ws://127.0.0.1:1"}}}),
    ] {
        match pre_tool(&call, false, default_budget) {
            PreTool::Check(_, hint) => assert_eq!(hint, None, "{call}"),
            said => assert_eq!(said, PreTool::Allow, "{call}"),
        }
    }
}

fn repl(code: &str) -> Value {
    json!({"tool_name": "REPL", "tool_input": {"code": code}})
}

fn denied(call: &Value) -> Option<String> {
    match pre_tool(call, false, default_budget) {
        PreTool::Block(reason) => Some(reason),
        _ => None,
    }
}

/// The refusal for each call, which must be one line of at most 200 characters naming `fix`.
fn assert_denied_with(calls: &[Value], fix: &str) {
    for call in calls {
        let reason = denied(call).unwrap_or_else(|| panic!("{call} should be denied"));
        assert!(reason.contains(fix), "{call}: {reason}");
        assert!(!reason.contains('\n'), "{reason}");
        assert!(
            reason.chars().count() <= 200,
            "{} chars: {reason}",
            reason.len()
        );
    }
}

fn assert_passes(calls: &[Value]) {
    for call in calls {
        assert!(
            !matches!(pre_tool(call, false, default_budget), PreTool::Block(_)),
            "{call} should pass: {:?}",
            pre_tool(call, false, default_budget)
        );
    }
}

/// Claude Code runs these without a prompt (tested on 2.1.354); the few it does ask about are the
/// permission-request hook's to answer.
#[test]
fn an_rm_on_what_the_shell_expands_and_a_quoted_dollar_in_a_grep_pattern_pass() {
    let commands = [
        "rm $FILE",
        "rm -rf \"$D\"",
        "rm -rf /tmp/x/*",
        "rm -f *.log",
        "rm $(cat list.txt)",
        "rm `ls *.tmp`",
        "sudo rm -rf $D",
        "bash -c 'rm /tmp/x'",
        "D=/tmp/x; rm -rf \"$D\"/*",
        "rg 'foo$' f",
        "rg \"foo$\" src",
        "grep -E 'end$' notes.txt",
        "git grep -n -e 'x$'",
        "bash -c \"rg 'x$' src\"",
        "grep -n \"tick-${X\\|retract\" file.yaml | head -70",
    ];
    let calls: Vec<Value> = commands.iter().map(|c| bash(c)).collect();
    assert_passes(&calls);
    assert_passes(&[
        repl("await $`rm -rf $HOME/x/*`;"),
        repl("await $`rg 'foo$' src`.text();"),
        repl("await $(\"bash -c 'rm /tmp/a'\");"),
    ]);
}

#[test]
fn a_recursive_rm_under_a_variable_that_may_be_empty_is_denied() {
    let commands = [
        "rm -rf \"$D\"/*",
        "rm -r ${D}/x",
        "rm -rf $D/",
        "rm -fR \"$D/x\"",
        "rm --recursive -f \"${D}/x\"",
        "rm --rec $D/x",
        "rm $D/x -rf",
        "rm -rf /tmp/a \"$D\"/b",
        "rm -rf -- \"$D\"/x",
        "cd /tmp && sudo rm -rf $D/x",
        "rm -rf ${D%/}/x",
        "rm -rf ${D:-}/x",
        "bash -c 'rm -rf \"$D\"/x'",
        // An empty value, one set for another shell, too late, or for rm alone, is none.
        "D=; rm -rf $D/x",
        "D=\"\"; rm -rf $D/x",
        "(D=/tmp/x); rm -rf $D/x",
        "rm -rf $D/x; D=/tmp/x",
        "D=/tmp/x rm -rf \"$D\"/x",
        "D=/tmp/x true; rm -rf $D/x",
        "E=/tmp/x; rm -rf $D/x",
        // Each side of a pipe and a list in the background run in a child.
        "echo /tmp/x | read -r D; rm -rf \"$D\"/*",
        "echo /tmp/x | read -r D && rm -rf \"$D\"/*",
        "echo /tmp/x | { read -r D; }; rm -rf $D/x",
        "ls | while read -r D; do :; done; rm -rf $D/x",
        "ls | while read -r D; do :; done && rm -rf $D/x",
        "D=/tmp/x | cat; rm -rf $D/x",
        "D=/tmp/x & rm -rf $D/x",
        "X=\"$(D=/tmp/x)\"; rm -rf $D/x",
        // A bash -c sees what was exported to it, unless its script was expanded before.
        "D=/tmp/x; bash -c 'rm -rf \"$D\"/*'",
        "D=/tmp/x; bash -c \"rm -rf \\$D/x\"",
        "D=/tmp/x bash -c \"rm -rf $D/x\"",
        "export D=/tmp/x; sudo bash -c 'rm -rf $D/x'",
        "export D=/tmp/x; env -i bash -c 'rm -rf $D/x'",
        // A command substitution runs wherever the shell expands it.
        "OUT=$(rm -rf $D/x)",
        "OUT=\"$(rm -rf $D/x 2>&1)\"",
        "echo \"a $(echo \"b $(rm -rf $D/x)\")\"",
        "echo \"`rm -rf $D/x`\"",
        "cat <<EOF\nit's $(rm -rf $D/x)\nEOF",
    ];
    let calls: Vec<Value> = commands.iter().map(|c| bash(c)).collect();
    assert_denied_with(&calls, "write ${D:?}/");
    assert_denied_with(
        &[
            repl("await $`rm -rf \"$D\"/*`"),
            repl("await $('rm -r $D/x')"),
        ],
        "write ${D:?}/",
    );
}

/// The outer shell expands a double-quoted script before the inner one starts, so an assignment
/// inside comes too late.
#[test]
fn an_rm_in_a_script_the_outer_shell_expanded_has_only_the_outer_values() {
    assert_denied_with(
        &[
            bash("bash -c \"D=/tmp/x; rm -rf $D/x\""),
            bash("bash -c \"rm -rf '$D'/x\""),
            bash("bash -c \"rm -rf '${D%/}/x'\""),
            bash("bash -c \"bash -c 'D=/tmp/x; rm -rf $D/x'\""),
        ],
        "write ${D:?}/",
    );
    assert_passes(&[
        bash("D=/tmp/x; bash -c \"rm -rf '$D'/x\""),
        bash("bash -c \"echo $D; D=/tmp/x; rm -rf \\$D/x\""),
        bash("bash -c 'D=/tmp/x; rm -rf $D/x'"),
        bash("bash -c \"rm -rf '${D:?}'/x ${D:-/tmp}/y\""),
        // The outer shell runs the substitution, with its own values.
        bash("D=/tmp/x; bash -c \"echo $(rm -rf $D/x)\""),
    ]);
}

#[test]
fn an_rm_in_a_script_behind_sudo_or_env_i_has_only_the_values_that_survive_it() {
    assert_denied_with(
        &[
            bash("D=/tmp/x sudo bash -c 'rm -rf \"$D\"/x'"),
            bash("D=/tmp/x env -i bash -c 'rm -rf \"$D\"/x'"),
            bash("D=/tmp/x /usr/bin/sudo -u me bash -c 'rm -rf $D/x'"),
            bash("export D=/tmp/x; D=/tmp/y sudo bash -c 'rm -rf $D/x'"),
            bash("sudo D=/tmp/x env -i bash -c 'rm -rf $D/x'"),
        ],
        "write ${D:?}/",
    );
    assert_passes(&[
        bash("sudo D=/tmp/x bash -c 'rm -rf $D/x'"),
        bash("env -i D=/tmp/x bash -c 'rm -rf $D/x'"),
        bash("D=/tmp/x sudo -E bash -c 'rm -rf $D/x'"),
        bash("D=/tmp/x sudo -nE bash -c 'rm -rf $D/x'"),
        bash("D=/tmp/x sudo --preserve-env=D bash -c 'rm -rf $D/x'"),
        bash("D=/tmp/x env bash -c 'rm -rf $D/x'"),
        // Another program's `-i` clears nothing.
        bash("D=/tmp/x stdbuf -i 0 bash -c 'rm -rf $D/x'"),
    ]);
}

#[test]
fn an_rm_in_a_here_document_fed_to_a_shell_is_read_as_its_script() {
    let commands = [
        "bash <<'EOF'\nrm -rf \"$D\"/x\nEOF",
        "bash <<EOF\nrm -rf \"$D\"/x\nEOF",
        // D is set, but not for the shell that expands it.
        "D=/tmp/x; bash <<'EOF'\nrm -rf \"$D\"/x\nEOF",
        "D=/tmp/x bash <<EOF\nrm -rf \"$D\"/x\nEOF",
        "bash <<EOF\nD=/tmp/x\nrm -rf \"$D\"/x\nEOF",
        "sh <<-EOF\n\trm -rf $D/x\n\tEOF",
        "bash -s a <<'EOF'\nrm -rf $D/x\nEOF",
        "bash -euo pipefail - <<'EOF'\nrm -rf $D/x\nEOF",
        "sudo bash > /tmp/log 2>&1 <<'EOF'\nrm -rf $D/x\nEOF",
        "cd /tmp && bash <<'EOF' | tail -3 && echo $(date)\nrm -rf $D/x\nEOF",
        "bash <<'EOF' >> $(date).log\nrm -rf $D/x\nEOF",
        "cat <<'A' && bash <<'B'\ntext\nA\nrm -rf $D/x\nB",
        "OUT=$(bash <<'EOF'\nrm -rf $D/x\nEOF\n)",
        "OUT=\"$(bash <<'EOF'\nrm -rf $D/x\nEOF\n)\"",
        "bash -c \"bash <<'EOF'\nrm -rf $D/x\nEOF\n\"",
        // `<<-` strips the tabs before bash reads the script, so the inner document ends.
        "bash <<-'EOF'\n\tcat <<'TEXT'\n\thello\n\tTEXT\n\trm -rf $D/x\n\tEOF",
        "bash <<-EOF\n\tcat <<TEXT\n\thello\n\tTEXT\n\trm -rf $D/x\n\tEOF",
    ];
    let calls: Vec<Value> = commands.iter().map(|c| bash(c)).collect();
    assert_denied_with(&calls, "write ${D:?}/");
}

#[test]
fn an_rm_in_a_here_document_with_a_value_or_fed_to_anything_else_passes() {
    let commands = [
        // This shell expands the body before bash reads it.
        "D=/tmp/x; bash <<EOF\nrm -rf \"$D\"/x\nEOF",
        "D=/tmp/x; bash <<EOF\necho $(rm -rf $D/x)\nEOF",
        "bash <<'EOF'\nD=/tmp/x\nrm -rf \"$D\"/x\nEOF",
        "bash <<EOF\nD=/tmp/x\nrm -rf \"\\$D\"/x\nEOF",
        "export D=/tmp/x; bash <<'EOF'\nrm -rf \"$D\"/x\nEOF",
        "D=/tmp/x bash <<'EOF'\nrm -rf \"$D\"/x\nEOF",
        "cat <<'EOF'\nrm -rf \"$D\"/x\nEOF",
        "cat > run.sh <<'EOF' && bash run.sh\nrm -rf \"$D\"/x\nEOF",
        "python3 - <<'EOF'\nrm -rf \"$D\"/x\nEOF",
        "git commit -F - <<'EOF'\nfix: no\n\nrm -rf \"$D\"/x\nEOF",
        "bash <<'EOF'\ncat <<'TEXT'\nrm -rf $D/x\nTEXT\nEOF",
        // The shell has a script of its own, or runs none.
        "bash run.sh <<'EOF'\nrm -rf $D/x\nEOF",
        "bash -c 'cat' <<'EOF'\nrm -rf $D/x\nEOF",
        "bash -n <<'EOF'\nrm -rf $D/x\nEOF",
    ];
    let calls: Vec<Value> = commands.iter().map(|c| bash(c)).collect();
    assert_passes(&calls);
}

#[test]
fn an_rm_in_backquotes_in_double_quotes_is_read_past_its_escaped_quotes() {
    assert_denied_with(&[bash("echo \"`rm -rf \\\"$D\\\"/x`\"")], "write ${D:?}/");
    assert_passes(&[
        bash("D=/tmp/x; echo \"`rm -rf \\\"$D\\\"/x`\""),
        bash("echo \"\\`rm -rf \\\"$D\\\"/x\\`\""),
        // In a here-document the backslash stays, so the path starts with a quote.
        bash("cat <<EOF\n`rm -rf \\\"$D\\\"/x`\nEOF"),
    ]);
}

#[test]
fn a_recursive_rm_under_a_variable_with_a_value_and_its_lookalikes_pass() {
    let commands = [
        "rm -rf \"$HOME\"/scratch/x",
        "rm -rf ${HOME}/scratch/x",
        "rm -rf \"${D:?}\"/*",
        "rm -rf ${D:?no folder}/x",
        "rm -rf ${D:-/tmp/x}/y",
        "D=/tmp/x; rm -rf \"$D\"/*",
        "D=$(mktemp -d) && rm -rf \"$D\"/*",
        "D=/tmp/x\nrm -rf $D/y",
        "if true; then D=/tmp/x; fi; rm -rf $D/y",
        "D=/tmp/x; (cd /tmp && rm -rf $D/y)",
        "export D=/tmp/x; rm -rf $D/y",
        "local D=/tmp/x; rm -rf $D/y",
        "for D in a b; do rm -rf $D/y; done",
        "ls | while read -r D; do rm -rf \"$D\"/y; done",
        ": \"${D:=/tmp/x}\"; rm -rf $D/y",
        "ls | { read -r D; rm -rf $D/y; }",
        "ls | (read -r D; rm -rf $D/y)",
        "D=/tmp/x; ls | sort; rm -rf $D/y",
        "D=/tmp/x; ls | xargs rm -rf $D/y",
        "D=/tmp/x && true & wait; D=/tmp/x; rm -rf $D/y",
        "D=/tmp/x; case $1 in a) rm -rf $D/y;; esac; rm -rf $D/z",
        "D=/tmp/x; OUT=\"$(rm -rf $D/y 2>&1)\"",
        "D=/tmp/x bash -c 'rm -rf \"$D\"/y'",
        "export D=/tmp/x; bash -c 'rm -rf $D/y'",
        "D=/tmp/x; export D; bash -c 'rm -rf $D/y'",
        "declare -x D=/tmp/x; bash -c 'rm -rf $D/y'",
        "export D=/tmp/x; sudo -E bash -c 'rm -rf $D/y'",
        "D=/tmp/x; bash -c \"rm -rf ${D%/}/y ${E:-$D}/z\"",
        "cat <<'EOF'\n$(rm -rf $D/x)\nEOF",
        "cat <<EOF\nrm -rf $D/x\n\\$(rm -rf $D/x)\nEOF",
        "git commit -m \"$(cat <<'EOF'\nfix: it's `rm -rf $D/x`\n\nSaid \"no\" to\nrm -rf $D/x\nEOF\n)\"",
        "D=/tmp/x; bash -c \"rm -rf $D/y\"",
        "rm -rf \"$D\"",
        "rm -rf /tmp/$D/x",
        "rm -rf \"$D\"old/x",
        "rm -f \"$D\"/x",
        "rm -rf '$D/x'",
        "rm -rf \\$D/x",
        "rm -rf /tmp/x > $D/log",
        "git rm -r --cached $D/x",
        "ls -r $D/x",
        "echo 'rm -rf $D/x'",
    ];
    let calls: Vec<Value> = commands.iter().map(|c| bash(c)).collect();
    assert_passes(&calls);
    assert_passes(&[repl("await $`rm -rf ${dir}/x`")]);
}

proptest::proptest! {
    /// Whatever a line is made of, closed or not, the guards answer rather than panic or hang.
    #[test]
    fn any_command_line_gets_an_answer(
        pieces in proptest::collection::vec(
            proptest::sample::select(vec![
                "\"", "'", "`", "$(", ")", "(", "${", "}", "$", "D", ":-", "/x", "é", "\\", "\n", " ",
                ";", "|", "&&", "&", "<<EOF", "<<<", "EOF", "bash -c ", "bash ", "rm -rf ", "D=", "while ", "done",
                "case ", "export ", "read ", "sudo ",
            ]),
            0..40,
        )
    ) {
        let line = pieces.concat();
        let _ = denied(&bash(&line));
        let _ = denied(&bash(&format!("D=/é; bash -c \"{line}\"")));
    }
}

#[test]
fn a_js_object_run_as_a_command_is_denied() {
    let commands = [
        "[object Object]",
        "[object Object] > out.txt",
        "cd /tmp && [object Object]",
        "[object Promise]",
    ];
    let calls: Vec<Value> = commands.iter().map(|c| bash(c)).collect();
    assert_denied_with(&calls, "pass a string or array");
}

#[test]
fn a_mention_of_an_object_or_a_test_bracket_passes() {
    let commands = [
        "echo '[object Object]'",
        "rg -F '[object' src",
        "[ -f /tmp/x ] && echo y",
        "[[ -n x ]]",
        "git commit -m '[object Object] no more'",
    ];
    let calls: Vec<Value> = commands.iter().map(|c| bash(c)).collect();
    assert_passes(&calls);
}

#[test]
fn the_shell_denies_reach_the_text_of_each_repl_template() {
    for (code, fix) in [
        ("await $`yes > /dev/null &`;", CAP),
        ("const r = await $`while :; do :; done`.nothrow();", CAP),
        ("await $`bash -c 'yes > /dev/null'`;", CAP),
        ("await $`[object Object] > out`;", "pass a string or array"),
        ("const a = 1;\nawait $`stress -c 4`;", "line 2"),
        ("await $`echo \\`yes > /dev/null\\``;", CAP),
        ("$`cd ${dir} && yes > /dev/null`", CAP),
    ] {
        let reason = denied(&repl(code)).unwrap_or_else(|| panic!("{code:?} should be denied"));
        assert!(reason.contains(fix), "{code:?}: {reason}");
        assert!(reason.chars().count() <= 200, "{reason}");
    }
}

#[test]
fn an_interpolation_is_one_literal_word_and_raw_text_is_unknown() {
    let codes = [
        "await $`${'yes > /dev/null'}`;",
        "await $`echo ${out} ${'; yes > /dev/null'}`;",
        "await $`${{raw: x}} > /dev/null`;",
        "await $`${ {raw: 'yes > /dev/null'} }`;",
        "const cmd = 'yes > /dev/null'; await $(cmd);",
        "const s = `yes > /dev/null`;",
        "self.log('stress -c 4, yes > /dev/null');",
        "// await $`yes > /dev/null`\nconst a = 1;",
        "x.$`yes > /dev/null`;",
    ];
    let calls: Vec<Value> = codes.iter().map(|c| repl(c)).collect();
    assert_passes(&calls);
}

const WAIT_FIX: &str = "; one wait per REPL call.";

#[test]
fn a_repl_script_that_waits_more_than_once_is_denied() {
    let codes = [
        "for (const pr of prs) { await $`factory wait ci ${pr} > out.txt`.timeout(600000); }",
        "for (const pr of prs) await $`factory wait ci ${pr}`;",
        "for (let i = 0; i < 3; i++)\n  await $`factory wait ci 1`.nothrow();",
        "while (true) {\n  const r = await $`factory wait review t1-r1`.nothrow();\n  if (r.exitCode === 0) break;\n}",
        "do { await $`factory wait lease 3`; } while (more);",
        "for await (const x of xs) { await $`factory wait ci 1` }",
        "$`bun test`.then(() => $`factory wait ci 3`)",
        "p.catch(async () => { await $`factory wait ci 3` })",
        "p.finally(() => $('factory wait ci 3'))",
        "setInterval(() => $`factory wait ci 3`, 1000)",
        "setTimeout(async () => { await $('factory wait lease 3', 600000) }, 10)",
        "prs.forEach(pr => $`factory wait ci ${pr}`)",
        "await Promise.all(prs.map(pr => $`factory wait ci ${pr}`))",
        "await $`factory wait ci 1`;\nawait $`factory wait ci 2`;",
        "await $`factory wait ci 1 && factory wait ci 2`",
        "for (const x of xs) { await $`cd /tmp && bash -c 'factory wait ci 1'` }",
        "for (const x of xs) await\n  $`factory wait ci 1`;",
        "for (const x of xs)\n  await $`factory wait ci ${x}`\n    .timeout(600000);",
        "p.then(function () { return $`factory wait ci 1` })",
        "p.then(r => r.ok ? $`factory wait ci 1` : null)",
        "p.then((() => $`factory wait ci 1`))",
        "p.then(((r) => $`factory wait ci 1`))",
        "p.then(x, (async () => { await $`factory wait ci 1` }))",
        "setTimeout((async () => { await $`factory wait ci 1` }), 10)",
        "p.then(((() => $`factory wait ci 1`)))",
        "p.then(ok ? (() => $`factory wait ci 1`) : handler)",
        "p.then(f || (r => $`factory wait ci 1`))",
        "p.then(function named(a, b = {}) { $`factory wait ci 1` })",
        "p.then((function(){}, () => $`factory wait ci 1`))",
        "p.then(() => function(){} && $`factory wait ci 1`)",
        "p.then(function(a = xs.map(function() {})) { $`factory wait ci 1` })",
        "p.then(function(a = (function() {})) { return $`factory wait ci 1` })",
    ];
    let calls: Vec<Value> = codes.iter().map(|c| repl(c)).collect();
    assert_denied_with(&calls, WAIT_FIX);
}

#[test]
fn one_awaited_wait_and_mere_mentions_pass() {
    let codes = [
        "await $`factory wait ci 12 > out.txt`.timeout(600000)",
        "const r = await $`factory wait review t1-r1 > /tmp/w 2>&1`.nothrow().timeout(600000);\nif (r.exitCode === 124) log('again');",
        "for (const f of files) { await $`rg -n x ${f}`; }\nawait $`factory wait ci 3`;",
        "for (const f of files) await $`rg x ${f}`;\nawait $`factory wait ci 3`;",
        "for (const f of files)\n  await $`rg x ${f}`;\nawait $`factory wait ci 3`;",
        "const s = 'factory wait ci 1';\nfor (;;) { log('factory wait ci 2'); break; }",
        "// for (;;) await $`factory wait ci 1`\nawait $`factory wait ci 2`",
        "await $`factory wait ci 3`.then(r => log(r.exitCode))",
        "if (ok) { await $`factory wait ci 3` }",
        "while (more()) { await $`echo factory wait ci 1` }",
        "async function f() { await $`factory wait ci 1` }\nawait f();",
        "const out = await $`factory status`.text();\nwhile (x) { y(); }",
        "xs.map(x => x * 2);\nawait $`factory wait lease 3`;",
        "const t = `for (;;) { factory wait ci 1 }`;",
        "do { x(); } while (more)\nawait $`factory wait ci 1`",
        "for (const f of fs) log(f)\nawait $`factory wait ci 1`",
        "p.then((await $`factory wait ci 1`, handler))",
        "p.then(handler, (await $`factory wait ci 1`).text())",
        "p.then((handler), (await $`factory wait ci 1`).text())",
        "p.then(((await $`factory wait ci 1`)), handler)",
        "p.then(ok ? (await $`factory wait ci 1`).text() : handler)",
        "p.then(f(x => x), (await $`factory wait ci 1`).text())",
        "p.then((function(){} && await $`factory wait ci 1`, h))",
        "p.then((function named(a) { return a } && await $`factory wait ci 1`, h))",
        "p.then((function(a = xs.map(function() {})) {} && await $`factory wait ci 1`, h))",
        "p.then((function(a = (function() {})) {} && await $`factory wait ci 1`, h))",
        "p.then((a, b) => a);\nawait $`factory wait ci 1`",
        "await x.then(r => r.text());\nawait $`factory wait ci 1`",
    ];
    let calls: Vec<Value> = codes.iter().map(|c| repl(c)).collect();
    assert_passes(&calls);
}

/// The `Bash` call Claude Code reports for each `$` or `tools.Bash` call a REPL script makes, with
/// the time the script gives it. Its id starts with `repl_` in a terminal session, and with
/// `toolu_cc_` in a headless one.
fn calls_in_script(command: &str, timeout: Option<u64>) -> [Value; 2] {
    [
        "repl_bdb0a6f8-fefe-4890-931d-af3003fbfa66",
        "toolu_cc_92bbf93de082411fa933fe2522e8158a",
    ]
    .map(|id| {
        let mut call = bash(command);
        if let Some(ms) = timeout {
            call["tool_input"]["timeout"] = json!(ms);
        }
        call["tool_use_id"] = json!(id);
        call
    })
}

fn push_hint(call: &Value, push_timeout: u64) -> Option<String> {
    match pre_tool(call, false, || push_timeout) {
        PreTool::Check(_, hint) => hint,
        said => panic!("{call} should be checked: {said:?}"),
    }
}

#[test]
fn a_push_from_a_script_with_a_short_timeout_gets_the_repl_hint_once() {
    let script = repl("await $`git push -u origin HEAD`.timeout(300000)");
    assert_eq!(push_hint(&script, DEFAULT_PUSH_TIMEOUT_MS), None);
    for (command, timeout) in [
        ("git push -u origin HEAD", 300_000),
        ("cd /tmp/w && git push", 600_000),
        ("git fetch && git push", 899_999),
    ] {
        for call in calls_in_script(command, Some(timeout)) {
            let hint = push_hint(&call, DEFAULT_PUSH_TIMEOUT_MS).expect("a hint");
            assert!(hint.contains(PUSH_HINT), "{call}: {hint}");
            assert!(!hint.contains("Bash"), "{call}: {hint}");
            assert!(!hint.contains("run_in_background"), "{call}: {hint}");
            assert!(!hint.contains('\n'), "{hint}");
        }
    }
}

#[test]
fn a_push_from_a_script_given_its_time_gets_no_hint() {
    let script = repl("await $`git push -u origin HEAD`.timeout(900000)");
    assert_eq!(push_hint(&script, DEFAULT_PUSH_TIMEOUT_MS), None);
    // `None` is a `$` call that names no timeout.
    for timeout in [Some(900_000), Some(1_000_000), None] {
        for call in calls_in_script("git push -u origin HEAD", timeout) {
            assert_eq!(push_hint(&call, DEFAULT_PUSH_TIMEOUT_MS), None, "{call}");
        }
    }
}

#[test]
fn the_hint_for_a_push_from_a_script_names_the_configured_push_timeout() {
    for call in calls_in_script("git push", Some(600_000)) {
        let hint = push_hint(&call, 700_000).expect("a hint");
        assert!(hint.contains(".timeout(700000)"), "{hint}");
    }
    for call in calls_in_script("git push", Some(700_000)) {
        assert_eq!(push_hint(&call, 700_000), None, "{call}");
    }
}

#[test]
fn a_push_that_only_deletes_gets_no_hint() {
    for command in [
        "git push origin --delete gone",
        "git push -d origin gone other",
        "git push origin :gone",
    ] {
        assert_eq!(
            push_hint(&bash(command), DEFAULT_PUSH_TIMEOUT_MS),
            None,
            "{command}"
        );
        for call in calls_in_script(command, Some(1000)) {
            assert_eq!(push_hint(&call, DEFAULT_PUSH_TIMEOUT_MS), None, "{call}");
        }
    }
    for command in [
        "git push origin main :gone",
        "git push origin --delete gone && git push",
    ] {
        assert!(
            push_hint(&bash(command), DEFAULT_PUSH_TIMEOUT_MS).is_some(),
            "{command}"
        );
    }
}

#[test]
fn the_push_timeout_is_only_asked_for_a_push() {
    let never = || -> u64 { panic!("the budget was read for a call that does not push") };
    for call in [
        repl("await $`git status`.timeout(1000)"),
        repl("await $`ls`"),
        bash("git commit -m x"),
        bash("ls"),
        bash_with("git push", json!({"run_in_background": true})),
    ] {
        let _ = pre_tool(&call, false, never);
    }
}

#[test]
fn a_deny_wins_over_the_push_hint() {
    for call in calls_in_script("git push && yes > /dev/null", Some(1000)) {
        assert!(denied(&call).is_some(), "{call}");
    }
}

const CAP: &str = "systemd-run --user --scope -p CPUQuota=200% -- <cmd>";

#[test]
fn a_cpu_burner_on_the_bare_host_is_denied_with_the_capped_scope() {
    let commands = [
        "yes > /dev/null",
        "yes >/dev/null",
        "yes 1>/dev/null 2>&1",
        "yes &>/dev/null",
        "yes >> /dev/null",
        "yes &",
        "yes x &",
        "yes > out.txt &",
        "for i in 1 2 3; do yes > /dev/null & done",
        "while :; do :; done",
        "while true; do :; done",
        "while true; do true; done",
        "until false; do :; done",
        "for ((;;)); do :; done",
        "while :; do :; done &",
        "while true\ndo\n  :\ndone",
        "while :; do ((i+=1)); done",
        "while true; do let i++; done",
        "for ((;;)); do ((n++)); done",
        "while ((1)); do :; done",
        "while :; do ((i+=1)); :; done",
        "cd /tmp && while :; do :; done",
        "stress --cpu 8",
        "stress-ng --cpu 0 --timeout 60s",
        "/usr/bin/stress-ng -c 4",
        "timeout 30 stress -c 2",
        "nice stress-ng -c 4",
        "openssl speed",
        "openssl speed -multi 24 rsa",
        "bash -c 'yes > /dev/null'",
        "sh -c \"while :; do :; done\"",
        "systemd-run --user --scope -- stress -c 4",
        "systemd-run --user -p MemoryMax=1G -- yes > /dev/null",
        "systemd-run --user --scope --description '-pCPUQuota=50%' -- stress -c 1",
        "systemd-run --user --unit --property=CPUQuota=5% -- stress -c 1",
        "systemd-run --user --scope -p CPUQuota= -- stress -c 1",
        "systemd-run --user --scope --property=CPUQuota= -- stress -c 1",
        "systemd-run --user --scope -pCPUQuota= -- yes > /dev/null",
        "systemd-run --user --scope -p CPUQuota=% -- stress -c 1",
        "systemd-run --user --scope -p CPUQuota=lots -- stress -c 1",
        "systemd-run --user --scope -p CPUQuota=0% -- stress -c 1",
        "systemd-run --user --scope -p CPUQuota=200% -p CPUQuota= -- stress -c 1",
        "systemd-run --user --scope --property=CPUQuota=50% -pCPUQuota= -- yes > /dev/null",
        "while :; do ((i += (1 + 2))); done",
        "while :; do (( (i++) )); done",
        "until false; do ((n = (n * (2 + 1)) % 7)); done",
    ];
    let calls: Vec<Value> = commands.iter().map(|c| bash(c)).collect();
    assert_denied_with(&calls, CAP);
}

#[test]
fn a_burner_inside_a_cpu_capped_scope_and_finite_lookalikes_pass() {
    let commands = [
        "systemd-run --user --scope -p CPUQuota=200% -- yes > /dev/null",
        "systemd-run --user --scope -p CPUQuota=200% -- stress-ng -c 4",
        "systemd-run --user --scope --property=CPUQuota=50% -- openssl speed",
        "systemd-run --user --scope -pCPUQuota=100% -- stress -c 1",
        "systemd-run --user --scope -p CPUQuota=12.5% -- stress -c 1",
        "systemd-run --user --scope -p CPUQuota= -p CPUQuota=200% -- stress -c 1",
        "systemd-run --user --scope -p CPUQuota=200% -p MemoryMax=1G -- stress -c 1",
        "while :; do ((i += (1 + 2))); sleep 1; done",
        "while :; do ((i += (1 + 2)); done",
        "systemd-run --user --scope -p CPUQuota=200% -- bash -c 'while :; do :; done'",
        "yes | head -3",
        "yes | sdkmanager --licenses",
        "yes y | apt-get install x",
        "yes | head -3 &",
        "echo yes > /dev/null",
        "yes --help",
        "stress --help",
        "stress-ng --version",
        "openssl version",
        "openssl rand -hex 8",
        "while read -r l; do echo \"$l\"; done < f",
        "while true; do sleep 5; done",
        "while :; do date; sleep 1; done",
        "for i in 1 2 3; do :; done",
        "for ((i=0; i<3; i++)); do :; done",
        "while :; do ((i+=1)); sleep 1; done",
        "while ((i < 3)); do ((i++)); done",
        "while true; do let i++; wait_for x; done",
        "rg stress src",
        "git commit -m 'no more yes > /dev/null'",
        "cargo test stress",
        "man stress-ng",
    ];
    let calls: Vec<Value> = commands.iter().map(|c| bash(c)).collect();
    assert_passes(&calls);
}

#[test]
fn a_string_call_gets_the_shell_denies_too() {
    let codes = [
        "await $('yes > /dev/null')",
        "await $('systemd-run --user --scope -p CPUQuota= -- stress -c 1')",
        // A string's text runs in the shell as a template's does.
        "await $(\"while :; do :; done\", 60000);",
        "await $(\"bash -c 'stress -c 4'\");",
    ];
    for code in codes {
        assert!(denied(&repl(code)).is_some(), "{code:?} should be denied");
    }
    assert_passes(&[
        repl("await $('yes | head -3')"),
        repl("await $(`yes > ${target}`)"),
        repl("await $(cmd)"),
    ]);
}

/// The Bash tool's hint for a push when the push timeout is past the tool's 600000 ms cap.
const BASH_PUSH_HINT: &str = "run the push with run_in_background: true and read its output";

fn bash_with(command: &str, extra: Value) -> Value {
    let mut input = extra;
    input["command"] = json!(command);
    json!({"tool_name": "Bash", "tool_input": input})
}

#[test]
fn a_bash_push_on_a_short_timeout_gets_the_verify_hint_beside_its_check() {
    for call in [
        bash("git push -u origin HEAD"),
        bash_with("cd /tmp/w && git push", json!({"timeout": 120000})),
        bash_with("git push", json!({"timeout": 589999})),
        bash_with("git push", json!({"timeout": 600000})),
        bash_with("git push", json!({"timeout": 900000})),
    ] {
        match pre_tool(&call, false, default_budget) {
            PreTool::Check(actions, Some(hint)) => {
                assert!(!actions.is_empty(), "{call}");
                assert!(hint.contains(BASH_PUSH_HINT), "{call}: {hint}");
                assert!(hint.contains("900000"), "{call}: {hint}");
                assert!(!hint.contains("timeout: 900000"), "{call}: {hint}");
                assert!(!hint.contains('\n'), "{hint}");
            }
            other => panic!("{call} should get the hint: {other:?}"),
        }
    }
}

#[test]
fn a_bash_push_run_in_the_background_gets_no_hint() {
    for call in [
        bash_with("git push", json!({"run_in_background": true})),
        bash("git commit -m x"),
    ] {
        assert!(
            matches!(
                pre_tool(&call, false, default_budget),
                PreTool::Check(_, None)
            ),
            "{call}: {:?}",
            pre_tool(&call, false, default_budget)
        );
    }
}

#[test]
fn a_push_timeout_the_bash_tool_can_give_is_named_as_its_timeout() {
    let budget = || 500_000;
    for call in [
        bash("git push"),
        bash_with("git push", json!({"timeout": 499999})),
    ] {
        match pre_tool(&call, false, budget) {
            PreTool::Check(_, Some(hint)) => assert!(
                hint.contains("timeout: 500000") && hint.contains("run_in_background: true"),
                "{call}: {hint}"
            ),
            other => panic!("{call} should get the hint: {other:?}"),
        }
    }
    let given = bash_with("git push", json!({"timeout": 500000}));
    assert!(
        matches!(pre_tool(&given, false, budget), PreTool::Check(_, None)),
        "{given}"
    );
}

#[test]
fn only_a_call_that_asks_for_the_jobs_of_run_after_run_is_told_of_the_kept_jobs() {
    let repl = |code: &str| json!({"tool_name": "REPL", "tool_input": {"code": code}});
    for call in [
        bash(
            "cat ids | xargs -P 12 -I{} sh -c 'gh api \"repos/o/r/actions/runs/{}/jobs?per_page=100\" --jq .jobs'",
        ),
        bash(
            "gh api --paginate repos/o/r/actions/runs --jq '.workflow_runs[].id' | xargs -I% gh api repos/o/r/actions/runs/%/jobs",
        ),
        bash("for id in $(cat ids); do gh api repos/o/r/actions/runs/$id/jobs >> out; done"),
        bash("gh run list | while read id; do gh api \"repos/o/r/actions/runs/${id}/jobs\"; done"),
        monitor("for id in 1 2; do gh api repos/o/r/actions/runs/$id/jobs; done"),
        repl("await $`cat ids | xargs -I{} gh api repos/o/r/actions/runs/{}/jobs`"),
        repl("for (const id of ids) await $`gh api repos/o/r/actions/runs/${id}/jobs`"),
        repl(
            "await Promise.all(ids.map(id => $`gh api repos/o/r/actions/runs/${id}/jobs`.json()))",
        ),
    ] {
        assert!(run_jobs_loop(&call), "{call}");
        assert_eq!(
            pre_tool(&call, false, default_budget),
            PreTool::Allow,
            "never refused: {call}"
        );
    }
    for call in [
        bash("gh api repos/o/r/actions/runs/51161418405/jobs"),
        bash("gh api --paginate repos/o/r/actions/runs/51161418405/jobs"),
        bash("gh api repos/o/r/actions/runs/$id/jobs"),
        bash(
            "gh api repos/o/r/actions/runs --jq .id | head -1 | xargs -I{} gh api repos/o/r/actions/runs/{}/jobs",
        ),
        bash("for i in 1 2 3; do gh api repos/o/r/actions/runs/51161418405/jobs; sleep 20; done"),
        bash("for id in $ids; do gh api repos/o/r/actions/jobs/$id/logs; done"),
        bash("for f in *; do grep 'gh api repos/o/r/actions/runs/$id/jobs' $f; done"),
        bash("git commit -m 'stop: for id in x; do gh api actions/runs/$id/jobs; done'"),
        repl("await $`gh api repos/o/r/actions/runs/${id}/jobs`"),
        json!({"tool_name": "Edit", "tool_input": {"new_string": "for id in x; do gh api actions/runs/$id/jobs; done"}}),
    ] {
        assert!(!run_jobs_loop(&call), "{call}");
    }
}

#[test]
fn a_repl_shell_call_meets_the_rules_a_bash_command_does() {
    let calls = [
        ("await $`npm install`", "bun install"),
        ("await $`cd ${dir} && npx tsc`.nothrow()", "bunx"),
        ("await $('yarn build', 5000)", "bun run"),
        ("await $`pkill -f vite`", "pgrep -af"),
        ("const a = 1;\nawait $`killall node`", "pgrep -af"),
        ("await $`bash -c 'pkill -f ${name}'`", "pgrep -af"),
    ];
    for (code, fix) in calls {
        let reason = denied(&repl(code)).unwrap_or_else(|| panic!("{code:?} should be denied"));
        assert!(
            reason.starts_with("REPL line ") && reason.contains(fix),
            "{code:?}: {reason}"
        );
    }
    let escaped = repl("await $`npm install`");
    assert_eq!(pre_tool(&escaped, true, default_budget), PreTool::Allow);
    assert_passes(&[
        repl("await $`FACTORY_ALLOW_NPM=1 npm install`"),
        repl("await $`rg -n 'npm install' docs`"),
        repl("const s = 'npm install'; await $`echo ${s}`"),
        repl("await $`pkill -x vite`"),
    ]);
}

/// What every refusal of a push that skips its hook says to do.
const HOOKED: &str = "push without --no-verify or core.hooksPath";

#[test]
fn a_push_with_no_verify_is_denied_wherever_the_flag_stands() {
    let commands = [
        "git push --no-verify",
        "git push --no-verify -u origin HEAD",
        "git push origin main --no-verify",
        "git push -o ci.skip --no-verify",
        "git push --no-veri origin main",
        "git -C /tmp/w push --no-verify",
        "git -C \"$REPO\" push origin HEAD --no-verify",
        "cd /tmp/w && git commit -m x && git push --no-verify 2>&1 | tail -5",
        "git push origin main; (git push --no-verify origin next)",
        "timeout 600 git push --no-verify",
        "bash -c 'git push --no-verify'",
    ];
    for command in commands {
        assert_denied_with(&[bash(command), monitor(command)], HOOKED);
        let mut subagents = bash(command);
        subagents["agent_id"] = json!("a1");
        assert_denied_with(&[subagents], HOOKED);
        assert_denied_with(&calls_in_script(command, Some(900_000)), HOOKED);
    }
}

#[test]
fn a_commit_with_no_verify_a_plain_push_and_mentions_of_the_flag_pass() {
    let commands = [
        "git commit --no-verify -m x",
        "git commit --no-verify -m x && git push",
        "git push -u origin HEAD",
        "git push --no-follow-tags --dry-run origin main",
        "git push -n",
        "git push -o --no-verify origin main",
        "git commit -m 'refuse git push --no-verify' && git push",
        "git commit -F - <<'EOF'\nfix: no git push --no-verify\nEOF",
        "git commit -m \"$(cat <<'EOF'\nno git push --no-verify\nEOF\n)\"",
        "rg -n 'git push --no-verify' docs",
        "git log --grep='push --no-verify'",
        "echo git push --no-verify",
    ];
    assert_passes(&commands.map(bash));
}

#[test]
fn a_push_with_its_hooks_path_changed_is_denied() {
    let commands = [
        "git -c core.hooksPath=/dev/null push",
        "git -c core.hooksPath= push origin main",
        "git -c core.hooksPath=.githooks push",
        "git -c core.hooksPath push",
        "git -c CORE.HOOKSPATH=/dev/null push",
        "git -C /tmp/w -c user.name=x -c core.hooksPath=/dev/null push -u origin HEAD",
        "git --config-env=core.hooksPath=NONE push",
        "git --config-env core.hooksPath=NONE push",
        "cd /tmp/w && git -c 'core.hooksPath=/dev/null' push && echo done",
    ];
    for command in commands {
        assert_denied_with(&[bash(command), monitor(command)], HOOKED);
    }
    assert_passes(&[
        bash("git -c core.hooksPath=/dev/null commit -m x"),
        bash("git -c core.hooksPath=/dev/null commit -m x && git push"),
        bash("git -c core.sshCommand=ssh push"),
        bash("git config core.hooksPath .githooks && git push"),
        bash("git push origin main -o core.hooksPath=/dev/null"),
        bash("rg -n 'git -c core.hooksPath=/dev/null push' docs"),
    ]);
}

#[test]
fn a_push_a_repl_script_makes_without_its_hook_is_denied_at_its_line() {
    for code in [
        "const a = 1;\nawait $`git push --no-verify`.timeout(900000)",
        "const a = 1;\nawait $`git -C ${dir} push origin HEAD --no-verify`.nothrow()",
        "const a = 1;\nawait $('git -c core.hooksPath=/dev/null push', 900000)",
        "const a = 1;\nawait $`cd ${dir} && git commit -m ${text} && git push --no-verify`",
    ] {
        assert_denied_with(&[repl(code)], HOOKED);
        let reason = denied(&repl(code)).unwrap();
        assert!(reason.starts_with("REPL line 2: "), "{code:?}: {reason}");
    }
    assert_passes(&[
        repl("await $`git push -u origin HEAD`.timeout(900000)"),
        repl("await $`git commit --no-verify -m x`"),
        repl("await $`rg -n 'git push --no-verify' docs`"),
        repl("const m = 'no git push --no-verify'; await $`git commit -m ${m} && git push`"),
        repl("await write('a.md', 'git push --no-verify')"),
    ]);
}
