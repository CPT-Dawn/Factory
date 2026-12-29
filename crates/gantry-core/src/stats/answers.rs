//! Commands whose exit 1 says "no": which shell lines end in one, so that their exit 1 is an
//! answer and no failure.

use crate::hook::shell::{self, Part, SUBSTITUTION};

/// What a command of the line's last list tells when the line exits 1.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    /// It answers yes or no with its exit status.
    Answer,
    /// It doesn't exit 1, or says why when it does.
    Harmless,
    /// It may be what exited 1.
    Other,
    /// A subshell, or a command substitution of the command after it.
    Child,
}

/// Whether an exit 1 of the shell line `text` is a command's "no". A line exits as its last list
/// (`a && b || c`) does, and a pipeline as its last command, so that list has to hold a command
/// that answers yes or no and none that may have failed itself. A line that can stop
/// earlier (`set -e`, `pipefail`, `exit`) says nothing.
pub fn ends_in_answer(text: &str) -> bool {
    let parts = shell::parts(text);
    let mut depth = 0_usize;
    let mut list: Vec<Step> = Vec::new();
    let mut ended = false;
    for part in &parts {
        match part {
            Part::Command(words) if stops_early(words) => return false,
            Part::Enter => {
                if depth == 0 {
                    start(&mut list, &mut ended);
                    list.push(Step::Child);
                }
                depth += 1;
            }
            // A `)` that closes nothing ends a pattern of `case`.
            Part::Leave => depth = depth.saturating_sub(1),
            _ if depth > 0 => {}
            Part::Command(words) => {
                start(&mut list, &mut ended);
                // Its own substitutions alone: a subshell before them may be what exited 1.
                for _ in words.iter().flat_map(|w| w.matches(SUBSTITUTION)) {
                    list.pop_if(|step| *step == Step::Child);
                }
                list.push(step(words));
            }
            Part::Pipe => {
                list.pop();
            }
            Part::Sequence | Part::Background => ended = true,
        }
    }
    list.contains(&Step::Answer)
        && list
            .iter()
            .all(|s| matches!(s, Step::Answer | Step::Harmless))
}

/// Starts a new list once the one before has ended.
fn start(list: &mut Vec<Step>, ended: &mut bool) {
    if std::mem::take(ended) {
        list.clear();
    }
}

fn stops_early(words: &[String]) -> bool {
    match words.first().map(String::as_str) {
        Some("exit") => true,
        Some("set") => words[1..]
            .iter()
            .any(|w| w == "pipefail" || (w.starts_with('-') && w.contains('e'))),
        _ => false,
    }
}

fn step(words: &[String]) -> Step {
    let plain: Vec<&str> = words
        .iter()
        .map(String::as_str)
        .skip_while(|w| *w == "!")
        .collect();
    if let ["command", "-v", ..] = plain[..] {
        return Step::Answer;
    }
    let Some(run) = shell::invocation(words) else {
        // Assignments alone exit as their command substitution does.
        return if words.iter().any(|w| w.contains("$(") || w.contains('`')) {
            Step::Other
        } else {
            Step::Harmless
        };
    };
    if let Some(script) = shell::shell_script(&run) {
        return if ends_in_answer(script) {
            Step::Answer
        } else {
            Step::Other
        };
    }
    let args: Vec<&str> = run.args.iter().map(String::as_str).collect();
    let answers = match run.program {
        "pgrep" | "test" | "[" => true,
        "grep" => quiet(&args, "ABCDdefm"),
        "rg" => quiet(&args, "ABCEMTdefgjmrt"),
        "diff" => quiet(&args, "CDFIUWXx"),
        "git" => match git_command(&args) {
            ["merge-base", rest @ ..] => rest.contains(&"--is-ancestor"),
            ["diff", rest @ ..] => rest.contains(&"--quiet"),
            // These exit 128 when they fail, but for a refused fetch, which says so.
            ["fetch" | "log" | "status", ..] => return Step::Harmless,
            _ => false,
        },
        "cd" | "echo" | "printf" | "true" | ":" => return Step::Harmless,
        _ => false,
    };
    if answers { Step::Answer } else { Step::Other }
}

/// Whether `args` hold `-q`, alone or in a cluster such as `-qE`; a letter of `takes_value`
/// before it makes it that option's value.
fn quiet(args: &[&str], takes_value: &str) -> bool {
    args.iter().take_while(|a| **a != "--").any(|a| {
        *a == "--quiet"
            || a.strip_prefix('-').is_some_and(|cluster| {
                !cluster.starts_with('-')
                    && cluster
                        .chars()
                        .take_while(|c| !takes_value.contains(*c))
                        .any(|c| c == 'q')
            })
    })
}

/// git's subcommand and its arguments, after git's own options.
fn git_command<'a>(args: &'a [&'a str]) -> &'a [&'a str] {
    let mut at = 0;
    while let Some(arg) = args.get(at) {
        at += match *arg {
            "-C" | "-c" => 2,
            option if option.starts_with('-') => 1,
            _ => break,
        };
    }
    args.get(at..).unwrap_or_default()
}
