//! Sorts a tool error into a class, and the class into a kind:
//!   noise: not a failure (a grep with no match, the user saying no or interrupting);
//!   red:   a failing test or check, the normal red step of a TDD loop;
//!   fail:  a harness failure, the thing to drive down.
//!
//! The rules and the text they match are factory-stats' own, byte for byte: each pattern below
//! is the JavaScript source of the bun tool's `classify.ts`, compiled by [`js_regex`] with
//! JavaScript's meaning of `\d`, `\w` and `\b` (ASCII only), so existing stats keep
//! classifying the same way.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::js;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Noise,
    Red,
    Fail,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Noise => "noise",
            Kind::Red => "red",
            Kind::Fail => "fail",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Verdict {
    pub cls: &'static str,
    pub kind: Kind,
}

/// What the session around an error shows. `stopped`: the session stopped this call itself,
/// within moments of it failing (a REPL abort(), the delivery of a script it stopped, an Esc
/// interrupt).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Context {
    pub stopped: bool,
}

/// JavaScript's white space, which its `\\s` matches: Unicode's Zs, the ASCII spaces and line
/// breaks, U+2028, U+2029 and U+FEFF, but not U+0085, which Rust's `\\s` matches.
const JS_SPACE: &str =
    r"\t\n\x0B\x0C\r \xA0\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

/// A JavaScript regular expression, compiled to mean what it means in JavaScript without the
/// `u` flag: `\\d`, `\\w` and `\\b` are ASCII only, `\\s` is JavaScript's white space, an
/// escaped punctuation mark is that mark, and the `i` flag folds ASCII letters only (`ſ` is no
/// `s` and the Kelvin sign no `k` there). `flags` holds JavaScript's flags; only `i` and `g`
/// are used, and `g` changes nothing in a test.
pub fn js_regex(source: &str, flags: &str) -> Regex {
    try_js_regex(source, flags).unwrap_or_else(|e| unreachable!("{source}: {e}"))
}

/// [`js_regex`] of a pattern that may not be one, such as one a command line gave: an error for
/// a pattern that is no regular expression, or uses what Rust's engine lacks (lookaround,
/// back-references).
pub fn try_js_regex(source: &str, flags: &str) -> Result<Regex, regex::Error> {
    let fold = flags.contains('i');
    let mut out = String::with_capacity(source.len() * 2);
    let mut in_class = false;
    let chars: Vec<char> = source.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        match c {
            '\\' => {
                let Some(&next) = chars.get(i) else {
                    out.push_str("\\\\");
                    break;
                };
                i += 1;
                match (next, in_class) {
                    ('d', false) => out.push_str("[0-9]"),
                    ('d', true) => out.push_str("0-9"),
                    ('w', false) => out.push_str("[0-9A-Za-z_]"),
                    ('w', true) => out.push_str("0-9A-Za-z_"),
                    ('b', false) => out.push_str("(?-u:\\b)"),
                    // A class inside a class is the union of the two in Rust.
                    ('s', _) => out.push_str(&format!("[{JS_SPACE}]")),
                    ('S', _) => out.push_str(&format!("[^{JS_SPACE}]")),
                    (p, _) if p.is_ascii_punctuation() => {
                        if "\\.+*?()|[]{}^$#&-~".contains(p) {
                            out.push('\\');
                        }
                        out.push(p);
                    }
                    (other, _) => {
                        out.push('\\');
                        out.push(other);
                    }
                }
            }
            '[' if !in_class => {
                in_class = true;
                out.push('[');
                if chars.get(i) == Some(&'^') {
                    out.push('^');
                    i += 1;
                }
            }
            ']' if in_class => {
                in_class = false;
                out.push(']');
            }
            '[' if in_class => out.push_str("\\["),
            c if fold && c.is_ascii_alphabetic() && in_class => {
                // A range of letters folds as a range of each case.
                let high = chars
                    .get(i + 1)
                    .filter(|h| chars.get(i) == Some(&'-') && h.is_ascii_alphabetic());
                match high {
                    Some(&high) => {
                        i += 2;
                        let (lo, hi) = (c.to_ascii_lowercase(), high.to_ascii_lowercase());
                        let (lo_up, hi_up) = (lo.to_ascii_uppercase(), hi.to_ascii_uppercase());
                        out.push_str(&format!("{lo}-{hi}{lo_up}-{hi_up}"));
                    }
                    None => {
                        out.push(c.to_ascii_lowercase());
                        out.push(c.to_ascii_uppercase());
                    }
                }
            }
            c if fold && c.is_ascii_alphabetic() => {
                out.push('[');
                out.push(c.to_ascii_lowercase());
                out.push(c.to_ascii_uppercase());
                out.push(']');
            }
            other => out.push(other),
        }
    }
    Regex::new(&out)
}

/// t: the error text; c: the command or script that produced it (empty for other tools).
type When = Box<dyn Fn(&str, &str, Context) -> bool + Send + Sync>;

struct Rule {
    cls: &'static str,
    kind: Kind,
    when: When,
}

/// `t` matches the pattern.
fn text(source: &'static str, flags: &'static str) -> When {
    let re = js_regex(source, flags);
    Box::new(move |t, _, _| re.is_match(t))
}

/// `t` matches the first pattern and `c` the second.
fn text_and_command(t_source: &'static str, t_flags: &'static str, c_source: &'static str) -> When {
    let (t_re, c_re) = (js_regex(t_source, t_flags), js_regex(c_source, ""));
    Box::new(move |t, c, _| t_re.is_match(t) && c_re.is_match(c))
}

/// `c` matches the pattern.
fn command(source: &'static str) -> When {
    let re = js_regex(source, "");
    Box::new(move |_, c, _| re.is_match(c))
}

static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    use Kind::{Fail, Noise, Red};
    let rule = |cls, kind, when| Rule { cls, kind, when };
    let exit_137 = js_regex(r"exit code 137\b", "i");
    let devlab_busy = js_regex(r"devlab: (waiting|gave up)|no free (phone|device)", "i");
    let exit_75 = js_regex(r"exit code 75\b", "i");
    let devlab = js_regex(r"devlab", "");
    let herdr_text = js_regex(r"agent_not_ready|herdr:", "");
    let herdr_command = js_regex(r"^herdr\b", "");
    let exit_code = js_regex(r"exit code", "i");
    let tests = js_regex(
        r"\b(bun test|bun run test|vitest|jest|pytest|cargo test|go test|maestro test|flutter test|deno test)\b",
        "",
    );
    vec![
        // abort() sends SIGTERM then SIGKILL to the call's whole tree and reports 137, whatever it
        // was doing (Factory#19). The session did that to itself: noise, not a harness failure.
        rule(
            "aborted",
            Noise,
            Box::new(move |t: &str, _: &str, x: Context| x.stopped && exit_137.is_match(t)) as When,
        ),
        // `timeout N cmd` exits 124 when N runs out: the agent capped its own command and
        // expected the cut. Exit 124 with no `timeout` of its own in the command stays a failure.
        rule(
            "own-timeout",
            Noise,
            text_and_command(
                r"exit code 124\b",
                "i",
                r"(?:^|[\s;&|(`])timeout\s+(?:-\S+\s+)*\d",
            ),
        ),
        // A tool call a REPL script started after the script itself had ended or been stopped.
        rule("call-not-made", Noise, {
            let re = js_regex(
                r"^This tool call did not run\. The code that made it finished or was stopped before the call could start",
                "",
            );
            Box::new(move |t: &str, _: &str, _: Context| re.is_match(js::trim(t))) as When
        }),
        rule(
            "user-rejected",
            Noise,
            text(
                r"doesn't want to proceed|tool use was rejected|user (denied|declined)",
                "i",
            ),
        ),
        rule(
            "interrupted",
            Noise,
            text(
                r"interrupted by user|user interrupted this script|Still running when the code stopped",
                "i",
            ),
        ),
        rule(
            "script-syntax",
            Fail,
            text(
                r"failed to parse|SyntaxError|Syntax error, so nothing ran",
                "",
            ),
        ),
        rule(
            "script-bug",
            Fail,
            text(
                r"\b(ReferenceError|TypeError|RangeError)\b|is not defined\b|is not a function\b",
                "",
            ),
        ),
        rule(
            "stale-read",
            Fail,
            text(r"modified since read|has not been read yet", "i"),
        ),
        rule(
            "edit-mismatch",
            Fail,
            text(
                r"String to replace not found|Found \d+ matches of the string|zero or several matches",
                "i",
            ),
        ),
        rule("devlab-busy", Fail, {
            let devlab = devlab.clone();
            Box::new(move |t: &str, c: &str, _: Context| {
                devlab_busy.is_match(t) || (exit_75.is_match(t) && devlab.is_match(c))
            }) as When
        }),
        rule(
            "device-lost",
            Fail,
            text_and_command(r"exit code 76\b", "i", r"devlab"),
        ),
        rule(
            "emulator",
            Fail,
            text_and_command(r"exit code 77\b", "i", r"devlab"),
        ),
        rule(
            "local-stack",
            Fail,
            text_and_command(r"exit code 78\b", "i", r"devlab"),
        ),
        // `gh pr checks` exits 8 while checks are still pending: a lead polling CI.
        rule(
            "ci-pending",
            Noise,
            text_and_command(r"exit code 8\b", "i", r"\bgh pr checks\b"),
        ),
        // `factory wait` exits 10 for "done, needs attention" and 124 for "not ended yet, wait
        // again": both are answers the lead acts on, not a harness failure.
        rule(
            "wait-outcome",
            Noise,
            text_and_command(r"exit code (10|124)\b", "i", r"\bfactory wait\b"),
        ),
        rule(
            "herdr",
            Fail,
            Box::new(move |t: &str, c: &str, _: Context| {
                herdr_text.is_match(t)
                    || (herdr_command.is_match(js::trim(c)) && exit_code.is_match(t))
            }) as When,
        ),
        rule(
            "review-script",
            Fail,
            text(r"code-review: |codex exited|lead\.sh: ", ""),
        ),
        rule(
            "gh-not-found",
            Fail,
            text(
                r#""message":"Not Found"|HTTP 404|Could not resolve to a"#,
                "",
            ),
        ),
        rule(
            "missing-command",
            Fail,
            text(r"command not found|exit code 127\b|which: no ", "i"),
        ),
        rule(
            "timeout",
            Fail,
            text(r"exit code 143\b|\bTerminated\b|timed out|ETIMEDOUT", "i"),
        ),
        rule(
            "test-failure",
            Red,
            Box::new(move |t: &str, c: &str, _: Context| tests.is_match(t) || tests.is_match(c))
                as When,
        ),
        rule(
            "check-failure",
            Red,
            command(
                r"\b(tsc|typecheck|eslint|biome|clippy|ruff|mypy|shellcheck|cargo check|bun run lint)\b",
            ),
        ),
        // A search finding nothing exits 1 and prints nothing. A pipeline exits with its last
        // command's status, so a silent exit 1 from a line running a search tool is that search.
        rule(
            "no-match",
            Noise,
            text_and_command(
                r"^\s*(Error: )?Exit code 1\s*$",
                "",
                r"\b(grep|rg|ugrep|egrep|find|diff|test|git diff|git grep)\b|\[ ",
            ),
        ),
        rule(
            "missing-path",
            Fail,
            text(
                r"No such file or directory|cannot access|ENOENT|does not exist",
                "i",
            ),
        ),
        rule(
            "command-failed",
            Fail,
            text(r"exit code \d+|ShellError|Command failed", "i"),
        ),
    ]
});

/// The command a tool call ran, when it has one (Bash's command, REPL's script).
pub fn command_of(input: Option<&Value>) -> &str {
    let Some(Value::Object(input)) = input else {
        return "";
    };
    input
        .get("command")
        .and_then(Value::as_str)
        .or_else(|| input.get("code").and_then(Value::as_str))
        .unwrap_or("")
}

/// The class and kind of the error `text` that the call with `input` met.
pub fn classify(text: &str, input: Option<&Value>, ctx: Context) -> Verdict {
    let cmd = command_of(input);
    RULES
        .iter()
        .find(|rule| (rule.when)(text, cmd, ctx))
        .map_or(
            Verdict {
                cls: "other",
                kind: Kind::Fail,
            },
            |rule| Verdict {
                cls: rule.cls,
                kind: rule.kind,
            },
        )
}

static SPACES: LazyLock<Regex> = LazyLock::new(|| js_regex(r"\s+", "g"));
static UUIDS: LazyLock<Regex> =
    LazyLock::new(|| js_regex(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f-]{14,}", "gi"));
static HEXES: LazyLock<Regex> = LazyLock::new(|| js_regex(r"\b[0-9a-f]{12,}\b", "gi"));
static TMP_PATHS: LazyLock<Regex> = LazyLock::new(|| js_regex(r#"\/tmp\/[^\s'"]+"#, "g"));
static NUMBERS: LazyLock<Regex> = LazyLock::new(|| js_regex(r"\b\d{4,}\b", "g"));

/// One line, ids and long numbers masked, so the same error from two runs groups together: at
/// most `max` UTF-16 units, as JavaScript counts them.
pub fn snippet(text: &str, max: usize) -> String {
    let text = SPACES.replace_all(text, " ");
    let text = UUIDS.replace_all(&text, "<id>");
    let text = HEXES.replace_all(&text, "<hex>");
    let text = TMP_PATHS.replace_all(&text, "/tmp/…");
    let text = NUMBERS.replace_all(&text, "<n>");
    js::slice16(js::trim(&text), max).to_owned()
}
