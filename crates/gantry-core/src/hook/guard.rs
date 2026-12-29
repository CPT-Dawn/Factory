//! The guards over a command line's shell text: what would burn the CPU every agent and CI on
//! this host share, a JS object run as a command, an rm that an empty variable would start at
//! `/`, and a push that skips the pre-push hook. Each looks at what the line says and lets
//! through what it cannot read: a false positive stops every agent on the machine.

use super::GitAction;
use super::js;
use super::scope::{Scope, Values};
use super::shell::{self, Invocation, Line, Part};
use crate::name::is_command;

/// The capped scope a CPU-heavy command runs in on this host.
const CAPPED: &str = "systemd-run --user --scope -p CPUQuota=200% -- <cmd>";

/// The refusal for a command line one of the guards stops, with the fix in it.
pub fn shell_trap(command: &str) -> Option<String> {
    trap_in(&shell::line(command), Values::default())
}

/// [`shell_trap`] over `line`, read where the variables in `values` have one.
fn trap_in(line: &Line, values: Values) -> Option<String> {
    let parts = &line.parts;
    let mut scope = Scope::new(values);
    if endless_empty_loop(parts) {
        return Some(burns("an endless loop that never waits"));
    }
    for (at, part) in parts.iter().enumerate() {
        if let Part::Command(words) = part {
            scope.enter(words);
        }
        if let Some(reason) = line
            .scripts(at)
            .find_map(|script| trap_in(script, scope.now.clone()))
        {
            return Some(reason);
        }
        let Part::Command(words) = part else {
            scope.part(part);
            continue;
        };
        if let Some(reason) = command_trap(line, at, words, &scope.now) {
            return Some(reason);
        }
        scope.leave(words);
    }
    None
}

/// [`trap_in`] for the simple command at `at`.
fn command_trap(line: &Line, at: usize, words: &[String], values: &Values) -> Option<String> {
    if words[0].starts_with("[object") {
        return Some(OBJECT.to_owned());
    }
    let call = shell::invocation(words)?;
    let first = words.len() - call.args.len();
    // What this shell expands in the script has this shell's values; the rest, the child's.
    if let Some(script) = line.child_script(at, |name| values.has(name)) {
        return trap_in(&script, values.seen_by(&call));
    }
    if let Some(what) = burner(&call, backgrounded(&line.parts, at)) {
        return Some(burns(what));
    }
    let name = rm_under_variable(&call, |i| {
        line.empty_root(at, first + i, &call.args[i], |name| values.has(name))
    })?;
    Some(format!(
        "A recursive rm on ${name}/ starts at / when {name} is empty: write ${{{name}:?}}/, which stops there instead, or give {name} its value earlier in the same command."
    ))
}

/// The variable without a value a recursive `rm` starts a path at. `root` says it of an argument.
fn rm_under_variable<'a>(
    call: &Invocation<'_>,
    root: impl Fn(usize) -> Option<&'a str>,
) -> Option<&'a str> {
    if call.program != "rm" || !recursive(call.args) {
        return None;
    }
    (0..call.args.len())
        // The word after a redirection is a file the shell opens, not one rm removes.
        .filter(|i| *i == 0 || !call.args[i - 1].ends_with(['>', '<']))
        .find_map(root)
}

/// Whether an rm's options say `-r`, `-R` or `--recursive`, which GNU rm also takes cut short.
fn recursive(args: &[String]) -> bool {
    args.iter()
        .take_while(|arg| *arg != "--")
        .any(|arg| match arg.strip_prefix("--") {
            Some(long) => !long.is_empty() && "recursive".starts_with(long),
            None => arg.starts_with('-') && arg.contains(['r', 'R']),
        })
}

/// The refusal for a REPL script whose wait loop, or the shell text of one of whose `$`…``
/// templates or `$(…)` string calls, one of the rules for a command line stops, naming its line.
/// `escape` is [`super::pre_tool`]'s. A text with parts the script doesn't say, such as a
/// `${{raw: s}}` splice or a `${…}` in a template passed to `$(…)`, passes [`shell_trap`].
pub fn repl_trap(code: &str, escape: bool) -> Option<String> {
    let calls = js::shell_calls(code);
    if let Some(reason) = repl_waits(&calls) {
        return Some(reason);
    }
    calls.iter().find_map(|call| {
        let reason = super::package_manager(&call.text, escape)
            .or_else(|| super::machine_wide_kill(&call.text))
            .or_else(|| unhooked_push(&super::git_actions(&call.text)))
            .or_else(|| call.exact.then(|| shell_trap(&call.text))?)?;
        Some(format!("REPL line {}: {reason}", call.line))
    })
}

/// The refusal for a push among `actions` that turns the pre-push hook off.
pub fn unhooked_push(actions: &[GitAction]) -> Option<String> {
    actions
        .iter()
        .filter_map(|action| action.push.as_ref())
        .any(|push| push.unhooked)
        .then(|| {
            "push without --no-verify or core.hooksPath; give the pre-push hook its time (run_in_background in Bash, .timeout in a REPL), and report one that fails for a reason outside your work."
                .to_owned()
        })
}

/// The time the Bash tool gives a call that names none.
const BASH_DEFAULT_MS: u64 = 120_000;

/// The most time the Bash tool gives a call in the foreground, whatever its `timeout` says.
const BASH_CAP_MS: u64 = 600_000;

/// Whether any of a command's git actions is a push that sends something: the pre-push hook of a
/// repo has nothing to verify in one that only deletes.
fn pushes(actions: &[GitAction]) -> bool {
    actions
        .iter()
        .filter_map(|action| action.push.as_ref())
        .any(|push| !push.refs.is_empty())
}

/// The context for a Bash call that pushes on a timeout the pre-push verify outlasts: its own
/// `timeout` (at most the tool's cap), or the tool's two minutes when it gives none. When the push
/// timeout is past the cap, the background is the only way, and the hint says so. `actions` are
/// the call's git actions, as [`super::git_actions`] read them.
pub fn bash_hint(
    actions: &[GitAction],
    timeout: Option<u64>,
    push_timeout: impl FnOnce() -> u64,
) -> Option<String> {
    if !pushes(actions) {
        return None;
    }
    let needed = push_timeout();
    let given = timeout.unwrap_or(BASH_DEFAULT_MS).min(BASH_CAP_MS);
    (given < needed).then(|| {
        if needed > BASH_CAP_MS {
            format!(
                "the pre-push hook runs verify, which can take up to {needed} ms, past the Bash tool's {BASH_CAP_MS} ms cap; run the push with run_in_background: true and read its output."
            )
        } else {
            format!(
                "the pre-push hook runs verify, which can take up to {needed} ms; give the Bash call timeout: {needed}, or run_in_background: true and read its output."
            )
        }
    })
}

/// The context for a call a REPL script makes that pushes on a `timeout` the pre-push verify
/// outlasts. The Bash tool's cap doesn't hold for it. One that names no timeout gets no hint.
pub fn script_hint(
    actions: &[GitAction],
    timeout: Option<u64>,
    push_timeout: impl FnOnce() -> u64,
) -> Option<String> {
    let given = timeout.filter(|_| pushes(actions))?;
    let needed = push_timeout();
    (given < needed).then(|| {
        format!(
            "the pre-push hook runs verify, which can take up to {needed} ms; give the push .timeout({needed}) and read its output file if it moves to the background."
        )
    })
}

/// Whether a command line, or a REPL script with `repl`, asks GitHub for the jobs of one workflow
/// run after another: `gh api …/actions/runs/<id>/jobs`, with an id the line does not say, under
/// `xargs`, in a shell loop or in a script's loop or callback.
pub fn run_jobs_loop(text: &str, repl: bool) -> bool {
    // Said by every such call, and by next to no other: the text is read closely only then.
    if !(text.contains("actions/runs/") && text.contains("/jobs")) {
        return false;
    }
    if !repl {
        return loops_run_jobs(text, false);
    }
    js::shell_calls(text)
        .iter()
        .any(|call| loops_run_jobs(&call.text, call.repeated))
}

fn loops_run_jobs(command: &str, repeated: bool) -> bool {
    let commands = super::commands(command);
    let calls = || commands.iter().filter_map(|words| shell::invocation(words));
    let asks = calls().any(|call| {
        call.program == "gh"
            && call.args.first().is_some_and(|arg| arg == "api")
            && call.args.iter().any(|arg| jobs_of_some_run(arg))
    });
    if !asks {
        return false;
    }
    // `commands` gives the script of an `xargs … sh -c '…'` in place of the xargs.
    let parts = shell::parts(command);
    let outer = parts.iter().filter_map(|part| match part {
        Part::Command(words) => Some(words),
        _ => None,
    });
    let firsts: Vec<&str> = commands
        .iter()
        .chain(outer)
        .map(|words| words[0].as_str())
        .collect();
    let starts = |with: &[&str]| firsts.iter().any(|first| with.contains(first));
    // `… | head -1 | xargs` asks for one run.
    let one = || {
        calls().any(|call| {
            call.program == "head" && matches!(call.args.join(" ").as_str(), "-1" | "-n1" | "-n 1")
        })
    };
    repeated || starts(&["for", "while", "until"]) || (starts(&["xargs"]) && !one())
}

/// Whether `path` is the jobs of a workflow run whose id is not written out.
fn jobs_of_some_run(path: &str) -> bool {
    path.split_once("actions/runs/")
        .and_then(|(_, rest)| rest.split_once("/jobs"))
        .is_some_and(|(id, _)| !id.contains('/') && !id.bytes().all(|b| b.is_ascii_digit()))
}

/// The refusal for a script that runs `gantry wait` more than once: from a loop, a callback or a
/// timer, or twice in its text. A wait outlives the REPL call's own time, and the script's
/// result reaches nobody while it waits.
fn repl_waits(calls: &[js::ShellCall]) -> Option<String> {
    let mut seen = 0;
    for call in calls {
        let waits = waits_in(&call.text);
        seen += waits;
        let why = if waits > 0 && call.repeated {
            "runs gantry wait from a loop, a callback or a timer"
        } else if seen > 1 {
            "runs a second gantry wait"
        } else {
            continue;
        };
        return Some(format!(
            "REPL line {}: this script {why}; one wait per REPL call.",
            call.line
        ));
    }
    None
}

/// How many `gantry wait` commands a command line runs.
fn waits_in(command: &str) -> usize {
    super::commands(command)
        .iter()
        .filter(|words| {
            shell::invocation(words).is_some_and(|call| {
                is_command(call.program) && call.args.first().is_some_and(|a| a == "wait")
            })
        })
        .count()
}

/// The refusal for a command that is a JS object's `[object Object]`.
const OBJECT: &str = "A JS object was interpolated into the command; pass a string or array.";

fn burns(what: &str) -> String {
    format!(
        "{what} burns the CPU every agent and CI on this host share; run it in a capped scope: {CAPPED}."
    )
}

/// The CPU burner a command runs, unless it runs in a CPU-capped scope.
fn burner(call: &Invocation<'_>, backgrounded: bool) -> Option<&'static str> {
    let args = call.args;
    match call.program {
        "systemd-run" => {
            let (capped, command) = scoped(args);
            if capped {
                return None;
            }
            burner(&shell::invocation(command)?, backgrounded)
        }
        "yes" if backgrounded || to_null(args) => Some("yes on its own"),
        "stress" | "stress-ng" if !asks_about_itself(args) => Some("a stress run"),
        "openssl" if args.first().is_some_and(|a| a == "speed") => Some("openssl speed"),
        _ => None,
    }
}

/// `--help` or `--version`, which run nothing.
fn asks_about_itself(args: &[String]) -> bool {
    args.iter()
        .any(|a| matches!(a.as_str(), "--help" | "-h" | "--version" | "-V"))
}

/// Whether the command's standard output goes to /dev/null.
fn to_null(args: &[String]) -> bool {
    const TO: &[&str] = &["&>>", "1>>", ">>", "&>", "1>", ">|", ">"];
    args.iter().enumerate().any(|(at, arg)| {
        TO.iter().any(|to| match arg.strip_prefix(to) {
            Some("") => args.get(at + 1).is_some_and(|next| next == "/dev/null"),
            Some(rest) => rest == "/dev/null",
            None => false,
        })
    })
}

/// Whether the command at `at` runs in the background: its and-or list ends in `&`, and no
/// pipe reads what it prints.
fn backgrounded(parts: &[Part], at: usize) -> bool {
    for part in &parts[at + 1..] {
        match part {
            Part::Background => return true,
            Part::Pipe | Part::Sequence => return false,
            Part::Command(_) | Part::Enter | Part::Leave => {}
        }
    }
    false
}

/// systemd-run's options that take the next word as their value.
const SYSTEMD_RUN_VALUES: &[&str] = &[
    "-p",
    "--property",
    "-u",
    "--unit",
    "--description",
    "--slice",
    "-E",
    "--setenv",
    "--uid",
    "--gid",
    "-M",
    "--machine",
    "-H",
    "--host",
    "--nice",
    "--working-directory",
];

/// Whether systemd-run's options set a CPU quota on what it runs, and the command it runs. An
/// option's value, such as a `--description`, sets nothing, and the last `CPUQuota=` wins, as
/// in systemd: an empty one after a cap resets it.
fn scoped(args: &[String]) -> (bool, &[String]) {
    let mut capped = false;
    let mut at = 0;
    while let Some(arg) = args.get(at) {
        if arg == "--" {
            return (capped, &args[at + 1..]);
        }
        if !arg.starts_with('-') {
            break;
        }
        let value = args.get(at + 1);
        let property = match arg.as_str() {
            "-p" | "--property" => value.map(String::as_str),
            other => other
                .strip_prefix("--property=")
                .or_else(|| other.strip_prefix("-p")),
        };
        if let Some(quota) = property.and_then(|p| p.strip_prefix("CPUQuota=")) {
            capped = caps(quota);
        }
        at += if SYSTEMD_RUN_VALUES.contains(&arg.as_str()) {
            2
        } else {
            1
        };
    }
    (capped, &args[at.min(args.len())..])
}

/// Whether a `CPUQuota=` value caps the CPU: a percentage above zero. An empty one resets the
/// quota, so it caps nothing.
fn caps(value: &str) -> bool {
    value
        .strip_suffix('%')
        .and_then(|share| share.parse::<f64>().ok())
        .is_some_and(|share| share.is_finite() && share > 0.0)
}

/// A word of the line, and whether it starts its command; the operators between commands are
/// words too.
type Token<'a> = (&'a str, bool);

/// Whether the line runs a loop that never ends and never waits: `while :`, `while true`,
/// `while ((1))`, `until false` or `for ((;;))`, whose body does only `:`, `true`, `let` or
/// `((…))` arithmetic.
fn endless_empty_loop(parts: &[Part]) -> bool {
    let mut tokens: Vec<Token<'_>> = Vec::new();
    for part in parts {
        let operator = match part {
            Part::Command(words) => {
                tokens.extend(words.iter().enumerate().map(|(i, w)| (w.as_str(), i == 0)));
                continue;
            }
            Part::Sequence => ";",
            Part::Enter => "(",
            Part::Leave => ")",
            Part::Pipe => "|",
            Part::Background => "&",
        };
        tokens.push((operator, false));
    }
    (0..tokens.len()).any(|at| endless_loop_at(&tokens[at..]))
}

/// `tokens` after its first `n` when they read `words` (`*` standing for any one word).
fn after<'t, 'a>(tokens: &'t [Token<'a>], words: &[&str]) -> Option<&'t [Token<'a>]> {
    let head = tokens.get(..words.len())?;
    let matches = head
        .iter()
        .zip(words)
        .all(|((word, _), want)| *want == "*" || word == want);
    matches.then(|| &tokens[words.len()..])
}

fn endless_loop_at(tokens: &[Token<'_>]) -> bool {
    if !tokens.first().is_some_and(|(_, starts)| *starts) {
        return false;
    }
    const HEADS: &[&[&str]] = &[
        &["while", ":", ";"],
        &["while", "true", ";"],
        &["until", "false", ";"],
        &["while", "(", "(", "1", ")", ")", ";"],
        &["for", "(", "(", ";", ";", ")", ")", ";"],
        &["for", "(", "(", ";", ";", ")", ")"],
    ];
    let Some(rest) = HEADS.iter().find_map(|head| after(tokens, head)) else {
        return false;
    };
    let Some(body) = after(rest, &["do"]) else {
        return false;
    };
    let mut body = after(body, &[";"]).unwrap_or(body);
    let mut idle = false;
    loop {
        if after(body, &["done"]).is_some() {
            return idle;
        }
        let Some(more) = idle_step(body) else {
            return false;
        };
        (body, idle) = (more, true);
    }
}

/// Whether the parentheses in `tokens` pair up, as those of `((i += (1 + 2)))` do inside its
/// outer two.
fn balanced(tokens: &[Token<'_>]) -> bool {
    let mut depth = 0usize;
    for (word, _) in tokens {
        match *word {
            "(" => depth += 1,
            ")" => match depth.checked_sub(1) {
                Some(less) => depth = less,
                None => return false,
            },
            _ => {}
        }
    }
    depth == 0
}

/// What follows one command of a loop body that does no more than spin, with its `;`: `:`,
/// `true`, `let …` or `((…))`, whose arithmetic may group with parentheses of its own.
fn idle_step<'t, 'a>(body: &'t [Token<'a>]) -> Option<&'t [Token<'a>]> {
    let end = body.iter().position(|(word, _)| *word == ";")?;
    let (command, rest) = (&body[..end], &body[end + 1..]);
    let idle = match command {
        [(":" | "true", _)] => true,
        [("let", _), args @ ..] => !args.is_empty(),
        [("(", _), ("(", _), inner @ .., (")", _), (")", _)] => {
            !inner.is_empty() && balanced(inner)
        }
        _ => false,
    };
    idle.then_some(rest)
}
