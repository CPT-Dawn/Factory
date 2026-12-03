//! The guards over a command line's shell text: what would burn the CPU every agent and CI on
//! this host share, what stops on an approval dialog nobody answers, and a JS object run as a
//! command. Each looks at what the line says and lets through what it cannot read: a false
//! positive stops every agent on the machine.

use super::GitAction;
use super::js;
use super::shell::{self, Invocation, Part};

/// The capped scope a CPU-heavy command runs in on this host.
const CAPPED: &str = "systemd-run --user --scope -p CPUQuota=200% -- <cmd>";

/// The refusal for a command line one of the guards stops, with the fix in it.
pub fn shell_trap(command: &str) -> Option<String> {
    trap_in(command, false)
}

/// The refusal for a REPL script whose wait loop, or the shell text of one of whose `$`…``
/// templates or `$(…)` string calls, one of the guards stops, naming its line. Text the script
/// doesn't say, such as a `${{raw: s}}` splice or a `${…}` in a template passed to `$(…)`, is
/// let through.
pub fn repl_trap(code: &str) -> Option<String> {
    let calls = js::shell_calls(code);
    if let Some(reason) = repl_waits(&calls) {
        return Some(reason);
    }
    calls.iter().filter(|call| call.exact).find_map(|call| {
        let reason = shell_trap(&call.text)?;
        Some(format!("REPL line {}: {reason}", call.line))
    })
}

/// The time the Bash tool gives a call that names none.
const BASH_DEFAULT_MS: u64 = 120_000;

/// The most time the Bash tool gives a call in the foreground, whatever its `timeout` says.
const BASH_CAP_MS: u64 = 600_000;

/// Whether any of a command's git actions is a push.
fn pushes(actions: &[GitAction]) -> bool {
    actions.iter().any(|action| action.push.is_some())
}

/// The context for a Bash call that pushes on a timeout the pre-push verify outlasts: its own
/// `timeout` (at most the tool's cap), or the tool's two minutes when it gives none. A call run
/// in the background has no timeout to outlast. When the push timeout is past the cap, the
/// background is the only way, and the hint says so. `actions` are the call's git actions, as
/// [`super::git_actions`] read them.
pub fn bash_hint(
    actions: &[GitAction],
    timeout: Option<u64>,
    background: bool,
    push_timeout: impl FnOnce() -> u64,
) -> Option<String> {
    if background || !pushes(actions) {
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

/// The context for a REPL script that pushes with a `.timeout` the pre-push verify outlasts.
pub fn repl_hint(code: &str, push_timeout: impl FnOnce() -> u64) -> Option<String> {
    let timed: Vec<_> = js::shell_calls(code)
        .into_iter()
        .filter(|call| call.timeout.is_some() && pushes(&super::git_actions(&call.text)))
        .collect();
    if timed.is_empty() {
        return None;
    }
    let needed = push_timeout();
    let call = timed
        .into_iter()
        .find(|call| call.timeout.is_some_and(|ms| ms < needed))?;
    Some(format!(
        "REPL line {}: the pre-push hook runs verify, which can take up to {needed} ms; give the push .timeout({needed}) and read its output file if it moves to the background.",
        call.line
    ))
}

/// The refusal for a script that runs `factory wait` more than once: from a loop, a callback or a
/// timer, or twice in its text. A wait outlives the REPL call's own time, and the script's
/// result reaches nobody while it waits.
fn repl_waits(calls: &[js::ShellCall]) -> Option<String> {
    let mut seen = 0;
    for call in calls {
        let waits = waits_in(&call.text);
        seen += waits;
        let why = if waits > 0 && call.repeated {
            "runs factory wait from a loop, a callback or a timer"
        } else if seen > 1 {
            "runs a second factory wait"
        } else {
            continue;
        };
        return Some(format!(
            "REPL line {}: this script {why}; one wait per REPL call, or factory wait lead --any.",
            call.line
        ));
    }
    None
}

/// How many `factory wait` commands a command line runs.
fn waits_in(command: &str) -> usize {
    super::commands(command)
        .iter()
        .filter(|words| {
            shell::invocation(words).is_some_and(|call| {
                call.program == "factory" && call.args.first().is_some_and(|a| a == "wait")
            })
        })
        .count()
}

/// [`shell_trap`] over `command`, which is the script of a `bash -c` when `in_script`.
fn trap_in(command: &str, in_script: bool) -> Option<String> {
    let line = shell::line(command);
    let parts = &line.parts;
    if endless_empty_loop(parts) {
        return Some(burns("an endless loop that never waits"));
    }
    for (at, part) in parts.iter().enumerate() {
        let Part::Command(words) = part else {
            continue;
        };
        if words[0].starts_with("[object") {
            return Some(OBJECT.to_owned());
        }
        let Some(call) = shell::invocation(words) else {
            continue;
        };
        if let Some(script) = shell::shell_script(&call) {
            if let Some(reason) = trap_in(script, true) {
                return Some(reason);
            }
            continue;
        }
        if let Some(what) = burner(&call, backgrounded(parts, at)) {
            return Some(burns(what));
        }
        // The word index of the first argument, as the line's marks count words.
        let first = words.len() - call.args.len();
        if call.program == "rm"
            && (in_script || rm_targets(call.args).any(|i| line.expands(at, first + i)))
        {
            return Some(RM_BAIT.to_owned());
        }
        if quoted_anchor(&call, |i| line.quoted_dollar(at, words.len() - i)) {
            return Some(QUOTED_ANCHOR.to_owned());
        }
    }
    None
}

/// The refusal for an rm that stops on an approval dialog, which bypass mode can't skip.
const RM_BAIT: &str = "An rm on a variable, glob or $(…), or inside bash -c, stops on an approval dialog nobody answers: run rm on a literal absolute path, as a command of its own.";

/// Which of an rm's arguments it removes: those that are no options.
fn rm_targets(args: &[String]) -> impl Iterator<Item = usize> + '_ {
    let end = args.iter().position(|a| a == "--");
    args.iter()
        .enumerate()
        .filter_map(move |(at, arg)| match end {
            Some(end) if at > end => Some(at),
            Some(end) if at == end => None,
            _ => (!arg.starts_with('-')).then_some(at),
        })
}

/// The refusal for a command that is a JS object's `[object Object]`.
const OBJECT: &str = "A JS object was interpolated into the command; pass a string or array.";

/// The refusal for a grep pattern whose `$` sits inside shell quotes.
const QUOTED_ANCHOR: &str = "A $ in a quoted grep/rg pattern stops on an approval dialog: use rg -F 'text' or rg -e foo$ unquoted. A ${} value is always quoted: use fixed text, whole line -x (grep -vxF ${path}).";

/// How a grep reads its options' values.
struct Grammar {
    /// The short options that take a value, attached or as the next word.
    short: &'static str,
    /// The short options whose value, when there is one, is only the rest of their word.
    attached: &'static str,
    /// The long options of `GREP_LONG_VALUES` whose value only `=` gives, as GNU grep's `--color`.
    optional: &'static [&'static str],
}

const GREP: Grammar = Grammar {
    short: "efmABCdD",
    attached: "",
    optional: &["color"],
};
const RG: Grammar = Grammar {
    short: "efgmtTjMABCErd",
    attached: "",
    optional: &[],
};
const GIT_GREP: Grammar = Grammar {
    short: "efmABC",
    attached: "O",
    optional: &["color", "open-files-in-pager"],
};

/// Their long options that take the next word as their value when no `=` gives it.
const GREP_LONG_VALUES: &[&str] = &[
    "after-context",
    "before-context",
    "binary-files",
    "color",
    "colors",
    "context",
    "context-separator",
    "devices",
    "dfa-size-limit",
    "directories",
    "encoding",
    "engine",
    "exclude",
    "exclude-dir",
    "exclude-from",
    "field-context-separator",
    "field-match-separator",
    "glob",
    "group-separator",
    "hostname-bin",
    "hyperlink-format",
    "iglob",
    "ignore-file",
    "include",
    "label",
    "max-columns",
    "max-count",
    "max-depth",
    "max-filesize",
    "open-files-in-pager",
    "path-separator",
    "pre",
    "pre-glob",
    "regex-size-limit",
    "replace",
    "sort",
    "sortr",
    "threads",
    "type",
    "type-add",
    "type-clear",
    "type-not",
];

/// Whether a grep, egrep, rg or git grep call has a pattern with a quoted `$`, unless it matches
/// fixed strings. `quoted` says it of the argument that many words from the command's end.
fn quoted_anchor(call: &Invocation<'_>, quoted: impl Fn(usize) -> bool) -> bool {
    let (args, grammar) = match call.program {
        "grep" | "egrep" => (call.args, &GREP),
        "rg" => (call.args, &RG),
        "git" => match super::GitGlobals::of(call, None).rest.split_first() {
            Some((sub, rest)) if sub == "grep" => (rest, &GIT_GREP),
            _ => return false,
        },
        _ => return false,
    };
    patterns(args, grammar).is_some_and(|patterns| {
        patterns
            .into_iter()
            .any(|at| at < args.len() && quoted(args.len() - at))
    })
}

/// Which of a grep's `args` are patterns: the values of `-e` and `--regexp`, or else its first
/// word that is no option nor an option's value. None when it matches fixed strings.
fn patterns(args: &[String], grammar: &Grammar) -> Option<Vec<usize>> {
    let mut patterns = Vec::new();
    let mut positional = None;
    // Patterns come from `-e` or `-f`, so the words that are no options are all paths.
    let mut given = false;
    let mut fixed = false;
    let mut options_end = false;
    let mut at = 0;
    while let Some(arg) = args.get(at) {
        at += 1;
        if options_end || !arg.starts_with('-') || arg == "-" {
            positional.get_or_insert(at - 1);
        } else if arg == "--" {
            options_end = true;
        } else if let Some(long) = arg.strip_prefix("--") {
            let (name, value) = long
                .split_once('=')
                .map_or((long, None), |(n, v)| (n, Some(v)));
            fixed |= name == "fixed-strings";
            given |= matches!(name, "regexp" | "file");
            let takes = matches!(name, "regexp" | "file")
                || (GREP_LONG_VALUES.contains(&name) && !grammar.optional.contains(&name));
            match (name, value) {
                ("regexp", Some(_)) => patterns.push(at - 1),
                ("regexp", None) => patterns.push(at),
                _ => {}
            }
            at += usize::from(takes && value.is_none());
        } else {
            let group = &arg[1..];
            for (pos, flag) in group.char_indices() {
                fixed |= flag == 'F';
                if grammar.attached.contains(flag) {
                    break;
                }
                if !grammar.short.contains(flag) {
                    continue;
                }
                let attached = pos + flag.len_utf8() < group.len();
                given |= matches!(flag, 'e' | 'f');
                if flag == 'e' {
                    patterns.push(if attached { at - 1 } else { at });
                }
                at += usize::from(!attached);
                break;
            }
        }
    }
    if fixed {
        return None;
    }
    if !given {
        patterns.extend(positional);
    }
    Some(patterns)
}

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
