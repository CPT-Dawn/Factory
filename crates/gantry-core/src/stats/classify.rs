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

use super::answers::ends_in_answer;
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
/// interrupt). `exists_probe`: the call is the read a REPL script's own `file(…).exists()`
/// makes to see whether the file is there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Context {
    pub stopped: bool,
    pub exists_probe: bool,
}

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
    let chars: Vec<char> = source.chars().collect();
    let caps = groups(&chars);
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        match c {
            '\\' => match escape(&chars, &mut i, false, caps) {
                Escape::Char(ch) => push_class_char(&mut out, ch, fold),
                Escape::Set(set) | Escape::Raw(set) => out.push_str(&set),
            },
            '[' => out.push_str(&js_class(&chars, &mut i, fold, caps)),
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

/// The capturing groups of a pattern, which decide what its escapes mean without the u flag: a
/// number up to their count is a back-reference, and `\k` is one only when a group is named.
#[derive(Clone, Copy, Debug, Default)]
struct Groups {
    count: u64,
    named: bool,
}

/// The capturing groups of the pattern `chars`: each "(" outside a class and not escaped that
/// opens no "(?" group, and each "(?<" that opens no lookbehind, which is a named one too.
fn groups(chars: &[char]) -> Groups {
    let mut found = Groups::default();
    let (mut i, mut in_class) = (0, false);
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 1,
            '[' if !in_class => in_class = true,
            ']' if in_class => in_class = false,
            '(' if !in_class => match (chars.get(i + 1), chars.get(i + 2), chars.get(i + 3)) {
                (Some('?'), Some('<'), Some(c)) if *c != '=' && *c != '!' => {
                    found.count += 1;
                    found.named = true;
                }
                (Some('?'), _, _) => {}
                _ => found.count += 1,
            },
            _ => {}
        }
        i += 1;
    }
    found
}

/// What an escape stands for in JavaScript without the u flag.
enum Escape {
    /// One character, which a range can start or end at.
    Char(char),
    /// A class of characters, written as a Rust class (a class inside a class is the union of
    /// the two in Rust).
    Set(String),
    /// Rust's syntax as it is: an assertion, or what Rust refuses (a back-reference).
    Raw(String),
}

/// The escape whose backslash is just before chars[i], read past it.
fn escape(chars: &[char], i: &mut usize, in_class: bool, caps: Groups) -> Escape {
    let Some(&c) = chars.get(*i) else {
        return Escape::Char('\\');
    };
    *i += 1;
    let set = |s: &str| Escape::Set(s.to_owned());
    let hex = |n: usize, i: &mut usize| {
        let digits: String = chars.get(*i..*i + n)?.iter().collect();
        if !digits.chars().all(|d| d.is_ascii_hexdigit()) {
            return None;
        }
        let ch = u32::from_str_radix(&digits, 16)
            .ok()
            .and_then(char::from_u32)?;
        *i += n;
        Some(ch)
    };
    // A legacy octal escape: up to three octal digits, at most \377.
    let octal = |first: char, i: &mut usize| {
        let mut n = first.to_digit(8).unwrap_or(0);
        let mut taken = 0;
        while let Some(d) = chars.get(*i).and_then(|d| d.to_digit(8)) {
            if taken == 2 || n * 8 + d > 0o377 {
                break;
            }
            n = n * 8 + d;
            *i += 1;
            taken += 1;
        }
        Escape::Char(char::from_u32(n).unwrap_or('\0'))
    };
    match c {
        'd' => set("[0-9]"),
        'D' => set("[^0-9]"),
        'w' => set("[0-9A-Za-z_]"),
        'W' => set("[^0-9A-Za-z_]"),
        's' => Escape::Set(format!("[{}]", js::space_class())),
        'S' => Escape::Set(format!("[^{}]", js::space_class())),
        // In a class, \b is a backspace; out of one, an ASCII word boundary.
        'b' if in_class => Escape::Char('\u{8}'),
        'b' => Escape::Raw("(?-u:\\b)".into()),
        'B' if !in_class => Escape::Raw("(?-u:\\B)".into()),
        'n' => Escape::Char('\n'),
        't' => Escape::Char('\t'),
        'r' => Escape::Char('\r'),
        'f' => Escape::Char('\u{c}'),
        'v' => Escape::Char('\u{b}'),
        // Not followed by its digits, it is the letter itself.
        'x' => Escape::Char(hex(2, i).unwrap_or('x')),
        'u' => Escape::Char(hex(4, i).unwrap_or('u')),
        // In a class, a digit or "_" may follow \c too (Annex B's ClassControlLetter).
        'c' => match chars
            .get(*i)
            .filter(|l| l.is_ascii_alphabetic() || (in_class && (l.is_ascii_digit() || **l == '_')))
        {
            Some(letter) => {
                *i += 1;
                Escape::Char(char::from_u32(u32::from(*letter) % 32).unwrap_or('\0'))
            }
            // Without its letter, \c is a backslash, and the c is read again as itself.
            None => {
                *i -= 1;
                Escape::Char('\\')
            }
        },
        '0' if !chars.get(*i).is_some_and(char::is_ascii_digit) => Escape::Char('\0'),
        '0'..='7' if in_class || c == '0' => octal(c, i),
        // A back-reference, which Rust has none of, when the number, all its digits, is no more
        // than the pattern's groups; else a legacy octal escape, or an 8 or 9 as itself.
        '1'..='9' if !in_class => {
            let end = (*i..=chars.len())
                .find(|&e| !chars.get(e).is_some_and(char::is_ascii_digit))
                .unwrap_or(chars.len());
            let digits: String = chars[*i - 1..end].iter().collect();
            if digits.parse::<u64>().is_ok_and(|n| n <= caps.count) {
                *i = end;
                Escape::Raw(format!("\\{digits}"))
            } else if c >= '8' {
                Escape::Char(c)
            } else {
                octal(c, i)
            }
        }
        'k' if caps.named && !in_class => Escape::Raw("\\k".into()),
        // Any other escaped character is that character.
        other => Escape::Char(other),
    }
}

/// A character as a member of a Rust class, or as a literal: written as its code where Rust's
/// syntax would read it otherwise ("&&", "--" and "~~" are set operations in a Rust class, "["
/// a nested class), and both cases of an ASCII letter under fold.
fn push_class_char(out: &mut String, c: char, fold: bool) {
    if fold && c.is_ascii_alphabetic() {
        out.push('[');
        out.push(c.to_ascii_lowercase());
        out.push(c.to_ascii_uppercase());
        out.push(']');
    } else if c.is_ascii_punctuation() || c.is_ascii_whitespace() || c.is_ascii_control() {
        out.push_str(&format!("\\x{{{:X}}}", u32::from(c)));
    } else {
        out.push(c);
    }
}

/// A JavaScript class, from just past its "[" to just past its "]", as a Rust class that means
/// the same: a "-" makes a range only between two characters, as JavaScript reads it, "[]"
/// matches nothing and "[^]" anything.
fn js_class(chars: &[char], i: &mut usize, fold: bool, caps: Groups) -> String {
    let negate = chars.get(*i) == Some(&'^');
    if negate {
        *i += 1;
    }
    let atom = |i: &mut usize| {
        let c = chars[*i];
        *i += 1;
        if c == '\\' {
            escape(chars, i, true, caps)
        } else {
            Escape::Char(c)
        }
    };
    let mut body = String::new();
    let mut closed = false;
    while *i < chars.len() {
        if chars[*i] == ']' {
            *i += 1;
            closed = true;
            break;
        }
        let first = atom(i);
        let range = chars.get(*i) == Some(&'-') && chars.get(*i + 1).is_some_and(|c| *c != ']');
        match first {
            Escape::Char(lo) if range => {
                *i += 1;
                match atom(i) {
                    Escape::Char(hi)
                        if fold && lo.is_ascii_alphabetic() && hi.is_ascii_alphabetic() =>
                    {
                        // A range of letters folds as a range of each case.
                        let (lo, hi) = (lo.to_ascii_lowercase(), hi.to_ascii_lowercase());
                        let (lo_up, hi_up) = (lo.to_ascii_uppercase(), hi.to_ascii_uppercase());
                        body.push_str(&format!("{lo}-{hi}{lo_up}-{hi_up}"));
                    }
                    Escape::Char(hi) => {
                        push_class_char(&mut body, lo, false);
                        body.push('-');
                        push_class_char(&mut body, hi, false);
                    }
                    Escape::Set(hi) | Escape::Raw(hi) => {
                        push_class_char(&mut body, lo, fold);
                        push_class_char(&mut body, '-', false);
                        body.push_str(&hi);
                    }
                }
            }
            Escape::Char(c) => push_class_char(&mut body, c, fold),
            Escape::Set(s) | Escape::Raw(s) => body.push_str(&s),
        }
    }
    if !closed {
        // Unterminated: JavaScript refuses it, and so does Rust.
        return format!("[{body}");
    }
    match (body.is_empty(), negate) {
        (true, false) => r"[^\x{0}-\x{10FFFF}]".to_owned(),
        (true, true) => r"[\x{0}-\x{10FFFF}]".to_owned(),
        (false, true) => format!("[^{body}]"),
        (false, false) => format!("[{body}]"),
    }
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
        // was doing (Gantry#19). The session did that to itself: noise, not a harness failure.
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
        // The file isn't there: what the script asked.
        rule("exists-probe", Noise, {
            let missing = js_regex(r"^File does not exist\b", "");
            Box::new(move |t: &str, _: &str, x: Context| {
                x.exists_probe && missing.is_match(js::trim(t))
            }) as When
        }),
        // Exit 1 from a command that answers yes or no (`git merge-base --is-ancestor`, `pgrep`,
        // `test`, `grep -q`, …), unless a `cd` or a `git fetch` before it says it failed.
        rule("answered-no", Noise, {
            let exit_1 = js_regex(r"^\s*(Error: )?Exit code 1\b", "");
            let failed_before = js_regex(r"\bcd:|\[rejected\]|(^|\n)error: ", "");
            Box::new(move |t: &str, c: &str, _: Context| {
                exit_1.is_match(t) && !failed_before.is_match(t) && ends_in_answer(c)
            }) as When
        }),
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
        // `gantry wait` (`factory wait` in older logs) exits 10 for "done, needs attention" and 124
        // for "not ended yet, wait again": both are answers the lead acts on, not a harness
        // failure.
        rule(
            "wait-outcome",
            Noise,
            text_and_command(r"exit code (10|124)\b", "i", r"\b(gantry|factory) wait\b"),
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

#[cfg(test)]
mod js_escape_tests {
    use super::try_js_regex;

    fn hits(source: &str, text: &str) -> bool {
        try_js_regex(source, "")
            .unwrap_or_else(|e| panic!("{source} is refused: {e}"))
            .is_match(text)
    }

    #[test]
    fn a_class_reads_backslash_c_and_a_digit_or_underscore_as_a_control_character() {
        assert!(hits(r"^[\c1]$", "\u{11}"));
        assert!(hits(r"^[\c_]$", "\u{1f}"));
        assert!(!hits(r"^[\c1]$", "c"));
        // Out of a class, it is still a backslash, a c and a 1.
        assert!(hits(r"^\c1$", "\\c1"));
    }

    #[test]
    fn a_number_past_the_patterns_groups_is_an_octal_escape_or_the_digit_itself() {
        assert!(hits(r"^\141$", "a"));
        assert!(hits(r"^(a)\141$", "aa"));
        assert!(hits(r"^\12$", "\n"));
        assert!(hits(r"^\8$", "8"));
        assert!(hits(r"^(?:a)\1$", "a\u{1}"));
    }

    #[test]
    fn a_number_within_the_patterns_groups_is_a_back_reference_which_is_refused() {
        assert!(try_js_regex(r"(a)\1", "").is_err());
        assert!(try_js_regex(r"(?<n>a)\1", "").is_err());
    }

    #[test]
    fn backslash_k_is_the_letter_unless_the_pattern_names_a_group() {
        assert!(hits(r"^\k<n>$", "k<n>"));
        assert!(hits(r"^[(?<]\k$", "(k"));
        assert!(try_js_regex(r"(?<n>a)\k<n>", "").is_err());
    }
}
