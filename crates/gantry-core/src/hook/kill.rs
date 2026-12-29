//! The kill guard: a `kill`, `pkill` or `killall` that would reach a CI job's or a stack's
//! process is refused before it runs. A CI job is one the machine config's CI slice (`ciSlice`)
//! names; with no slice set, nothing is a CI job. The rootless CI daemon runs as the owner, so
//! every agent may signal a job's processes; a kill of PIDs read from `ps` once ended two of
//! main's CI jobs.
//!
//! A stack is found on its own, CI slice or not: its containers sit in the dev daemon's
//! [`STACKS_SLICE`], and a sub-UID is a rootless container's, such as a stack's postgres. With
//! a CI slice set a sub-UID may be a CI job's too, so the refusal names both.
//!
//! The rule reads the command line; what each PID is comes from a [`Processes`] table the caller
//! fills from /proc. A target the line cannot say before it runs, such as `$pid` or
//! `$(pgrep x)`, is let through: it cannot be looked up.

use serde_json::Value;

use super::js;
use super::shell;

/// The first sub-UID: a process owned by this uid or above runs in a rootless container.
pub const SUB_UID_FLOOR: u32 = 100_000;

/// The user slice the rootless dev daemon puts stack containers in: its cgroup parent.
pub const STACKS_SLICE: &str = "stacks.slice";

/// One process, as /proc tells it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Process {
    pub pid: u32,
    /// Its parent.
    pub ppid: u32,
    /// Its process group.
    pub pgid: u32,
    /// The owner of `/proc/<pid>`, as `stat -c %u` gives it: its effective UID.
    pub uid: u32,
    /// Its real UID, the first of `/proc/<pid>/status`'s `Uid:` line: what `pkill -U` picks by.
    pub real_uid: u32,
    /// Its name, `/proc/<pid>/comm`: what pkill and killall match.
    pub name: String,
    /// Its command line, the arguments joined by spaces: what `pkill -f` matches.
    pub cmdline: String,
    /// `/proc/<pid>/cgroup`, as read.
    pub cgroup: String,
}

impl Process {
    /// Whose process the guard keeps this as, and why, such as `a stack's process (in
    /// stacks.slice)`: a stack's in [`STACKS_SLICE`]; a sub-UID, a stack's with no CI slice
    /// `ci_slice` set and a CI job's or stack's with one; or a CI job's under `ci_slice`. None
    /// for a process it lets be killed.
    pub fn guarded(&self, ci_slice: &str) -> Option<String> {
        if self.in_slice(STACKS_SLICE) {
            return Some(format!("a stack's process (in {STACKS_SLICE})"));
        }
        let whose = if ci_slice.is_empty() {
            "a stack's process"
        } else {
            "a CI job's or stack's process"
        };
        if self.uid >= SUB_UID_FLOOR {
            return Some(format!("{whose} (sub-UID {})", self.uid));
        }
        (!ci_slice.is_empty() && self.in_slice(ci_slice))
            .then(|| format!("{whose} (in {ci_slice})"))
    }

    /// Whether its cgroup is under the slice `slice`, in any hierarchy.
    fn in_slice(&self, slice: &str) -> bool {
        self.cgroup
            .lines()
            .filter_map(|line| line.splitn(3, ':').nth(2))
            .any(|path| path.split('/').any(|dir| dir == slice))
    }
}

/// The processes on the machine, read when asked.
pub trait Processes {
    /// The process with this PID, if there is one.
    fn get(&self, pid: u32) -> Option<Process>;
    /// Every process.
    fn all(&self) -> Vec<Process>;
}

/// The refusal for a Bash or Monitor command or REPL script whose `kill`, `pkill` or `killall` reaches a
/// process the guard keeps ([`Process::guarded`]): a stack's, or a CI job's in the slice
/// `ci_slice` (empty when none is set). Other tools and lines that kill nothing are let through
/// without a look at `processes`.
pub fn guarded_kill(input: &Value, processes: &impl Processes, ci_slice: &str) -> Option<String> {
    let params = input.get("tool_input");
    let text = |key: &str| params?.get(key)?.as_str();
    let lines: Vec<String> = match input.get("tool_name").and_then(Value::as_str) {
        Some("Bash" | "Monitor") => vec![text("command")?.to_owned()],
        Some("REPL") => js::shell_calls(text("code")?)
            .into_iter()
            .map(|call| call.text)
            .collect(),
        _ => return None,
    };
    let kills: Vec<(&'static str, Target)> = lines
        .iter()
        .map(|line| super::commands(line))
        .flat_map(|read| {
            read.iter()
                .flat_map(|words| targets(words))
                .collect::<Vec<_>>()
        })
        .collect();
    if kills.is_empty() {
        return None;
    }
    let mut table: Option<Vec<Process>> = None;
    kills.into_iter().find_map(|(program, target)| {
        let hit = match &target {
            Target::Pid(pid) => processes.get(*pid).filter(|p| p.guarded(ci_slice).is_some()),
            other => table
                .get_or_insert_with(|| processes.all())
                .iter()
                .find(|p| p.guarded(ci_slice).is_some() && other.reaches(p))
                .cloned(),
        }?;
        let whose = hit.guarded(ci_slice)?;
        let name: String = hit.name.chars().take(16).collect();
        Some(format!(
            "{program} reaches PID {} ({name}), {whose}: it would end it. Kill only processes you started; note $! when you start one.",
            hit.pid
        ))
    })
}

/// What one kill command aims at.
enum Target {
    Pid(u32),
    /// A process group: `kill -- -<pgid>`.
    Group(u32),
    /// Every process the caller may signal: `kill -- -1`.
    Every,
    /// pkill's pattern, over the name or (`-f`) the command line, and the filters it was given
    /// that the hook can check (a filter it can't, such as a user by name, narrows nothing).
    Pattern {
        regex: Ere,
        full: bool,
        filters: Vec<Filter>,
    },
    /// One of killall's names: the process name or its program's, or (`-r`) a pattern.
    Name {
        name: String,
        ignore_case: bool,
        regex: Option<Ere>,
    },
}

/// A pattern pkill or killall reads as an extended regex (glibc's), as the hook reads it.
enum Ere {
    Regex(regex::Regex),
    /// One glibc reads and the regex crate can't, even as `translate` rewrites it: it may match
    /// anything.
    Unreadable,
}

impl Ere {
    /// None for a pattern glibc rejects too, such as `[`: the tool refuses it and kills nothing.
    fn new(pattern: &str, ignore_case: bool) -> Option<Ere> {
        let build = |pattern: &str| {
            regex::RegexBuilder::new(pattern)
                .case_insensitive(ignore_case)
                // As glibc's `.`, without REG_NEWLINE.
                .dot_matches_new_line(true)
                .build()
                .map_or(Ere::Unreadable, Ere::Regex)
        };
        match translate(pattern) {
            Reading::Rejected => None,
            Reading::Rust(pattern) => Some(build(&pattern)),
            Reading::Unreadable => Some(Ere::Unreadable),
        }
    }

    fn is_match(&self, text: &str) -> bool {
        match self {
            Ere::Regex(regex) => regex.is_match(text),
            Ere::Unreadable => true,
        }
    }
}

/// How the hook reads a glibc extended regex.
enum Reading {
    /// glibc surely refuses it: a bracket expression or group left open, a range that runs
    /// backwards, or a trailing backslash.
    Rejected,
    /// The pattern in the regex crate's syntax, matching all that glibc's matches, and maybe more:
    /// a backreference, `\1` to `\9`, matches anything.
    Rust(String),
    /// One that holds what the regex crate has no match for, such as `[=e=]`.
    Unreadable,
}

/// Reads a glibc extended regex, as the regex crate's syntax. Out of a bracket expression, a
/// backslash before any but GNU's word and anchor escapes makes the next character itself, and a
/// `)` that closes no group is itself.
fn translate(pattern: &str) -> Reading {
    let mut rust = String::with_capacity(pattern.len());
    let mut readable = true;
    let mut chars = pattern.chars();
    let mut open = 0usize;
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                None => return Reading::Rejected,
                Some('1'..='9') => rust.push_str("(?s:.*)"),
                Some(escape @ ('w' | 'W' | 's' | 'S' | 'b' | 'B' | '<' | '>')) => {
                    rust.push('\\');
                    rust.push(escape);
                }
                Some('`') => rust.push_str("\\A"),
                Some('\'') => rust.push_str("\\z"),
                Some(literal) => rust.push_str(&regex::escape(literal.encode_utf8(&mut [0; 4]))),
            },
            '[' => match bracket(&mut chars) {
                Reading::Rejected => return Reading::Rejected,
                Reading::Rust(class) => rust.push_str(&class),
                Reading::Unreadable => readable = false,
            },
            '(' => {
                open += 1;
                rust.push('(');
            }
            ')' if open == 0 => rust.push_str("\\)"),
            ')' => {
                open -= 1;
                rust.push(')');
            }
            _ => rust.push(c),
        }
    }
    match (open, readable) {
        (1.., _) => Reading::Rejected,
        (0, true) => Reading::Rust(rust),
        (0, false) => Reading::Unreadable,
    }
}

/// Reads a bracket expression past its `[`, as a class in the regex crate's syntax. A `]` first
/// (after any `^`) is a member, as is a backslash; `[:class:]` is read as `unicode_class`, while
/// `[=x=]` and `[.x.]`, which hang on the locale, leave it unreadable.
fn bracket(chars: &mut std::str::Chars<'_>) -> Reading {
    let mut class = String::from("[");
    let rest = chars.as_str();
    let negated = rest.strip_prefix('^');
    if negated.is_some() {
        class.push('^');
    }
    let rest = negated.unwrap_or(rest);
    let leading = rest.strip_prefix(']');
    *chars = leading.unwrap_or(rest).chars();
    // The member before, which a `-` makes the start of a range.
    let mut start = leading.map(|_| ']');
    if leading.is_some() {
        push_member(&mut class, ']');
    }
    let mut readable = true;
    // A class read wider than glibc's, which negated would pick fewer than glibc does.
    let mut widened = false;
    while let Some(c) = chars.next() {
        match c {
            ']' => {
                class.push(']');
                return if readable && !(widened && negated.is_some()) {
                    Reading::Rust(class)
                } else {
                    Reading::Unreadable
                };
            }
            '[' => {
                start = None;
                let rest = chars.as_str();
                let Some(delimiter) = rest.chars().next().filter(|d| matches!(d, ':' | '=' | '.'))
                else {
                    push_member(&mut class, '[');
                    start = Some('[');
                    continue;
                };
                // Past the delimiter, to the same delimiter and a `]`.
                let close: String = [delimiter, ']'].iter().collect();
                let Some((name, after)) = rest[delimiter.len_utf8()..].split_once(close.as_str())
                else {
                    return Reading::Rejected;
                };
                match (delimiter, unicode_class(name)) {
                    (':', Some(members)) => {
                        class.push_str(members);
                        widened |= !matches!(name, "digit" | "xdigit");
                    }
                    _ => readable = false,
                }
                *chars = after.chars();
            }
            '-' => {
                let end = chars.clone().next().filter(|end| !matches!(end, ']' | '['));
                match (start.take(), end) {
                    (Some(from), Some(to)) => {
                        chars.next();
                        if runs_backwards(from, to) {
                            return Reading::Rejected;
                        }
                        class.push('-');
                        push_member(&mut class, to);
                    }
                    _ => {
                        push_member(&mut class, '-');
                        start = Some('-');
                    }
                }
            }
            _ => {
                push_member(&mut class, c);
                start = Some(c);
            }
        }
    }
    Reading::Rejected
}

/// The members of a POSIX class in the regex crate's syntax, as many as glibc's in any UTF-8
/// locale or more (the crate's own `[:alpha:]` is ASCII); None for a name glibc doesn't know.
fn unicode_class(name: &str) -> Option<&'static str> {
    Some(match name {
        "alpha" | "alnum" => r"\w",
        "lower" => r"\p{Lowercase}\p{Lt}",
        "upper" => r"\p{Uppercase}\p{Lt}",
        "digit" => "0-9",
        "xdigit" => "0-9A-Fa-f",
        "space" => r"\s",
        "blank" => r"\t\p{Zs}",
        "punct" => r"\p{P}\p{S}",
        "cntrl" => r"\p{C}\p{Zl}\p{Zp}",
        "graph" => r"[^\s\p{Cc}]",
        "print" => r"[^\p{Cc}]",
        _ => return None,
    })
}

/// A character as a member of a class in the regex crate's syntax, escaped where it means more.
fn push_member(class: &mut String, member: char) {
    if "\\[]^-&~".contains(member) {
        class.push('\\');
    }
    class.push(member);
}

/// Whether a range runs backwards in every locale's order: both ends digits, lowercase letters or
/// capitals (in which collation agrees with code points), the end before the start. glibc refuses
/// it: `Invalid range end`.
fn runs_backwards(from: char, to: char) -> bool {
    let same_kind = [
        char::is_ascii_digit,
        char::is_ascii_lowercase,
        char::is_ascii_uppercase,
    ]
    .iter()
    .any(|kind| kind(&from) && kind(&to));
    same_kind && to < from
}

impl Target {
    fn reaches(&self, process: &Process) -> bool {
        match self {
            Target::Pid(pid) => process.pid == *pid,
            Target::Group(pgid) => process.pgid == *pgid,
            Target::Every => true,
            Target::Pattern {
                regex,
                full,
                filters,
            } => {
                let text = if *full {
                    &process.cmdline
                } else {
                    &process.name
                };
                regex.is_match(text) && filters.iter().all(|filter| filter.admits(process))
            }
            Target::Name {
                name,
                ignore_case,
                regex,
            } => {
                if let Some(regex) = regex {
                    return regex.is_match(&process.name);
                }
                let program = process
                    .cmdline
                    .split(' ')
                    .next()
                    .unwrap_or_default()
                    .rsplit('/')
                    .next()
                    .unwrap_or_default();
                let wanted = name.rsplit('/').next().unwrap_or_default();
                [process.name.as_str(), program].iter().any(|have| {
                    if *ignore_case {
                        have.eq_ignore_ascii_case(wanted)
                    } else {
                        *have == wanted
                    }
                })
            }
        }
    }
}

/// The kill commands in one simple command, with what each aims at.
fn targets(words: &[String]) -> Vec<(&'static str, Target)> {
    let Some(call) = shell::invocation(words) else {
        return Vec::new();
    };
    let (program, found): (&'static str, Vec<Target>) = match call.program {
        "kill" => ("kill", kill_targets(call.args)),
        "pkill" => ("pkill", pkill_target(call.args).into_iter().collect()),
        "killall" => ("killall", killall_targets(call.args)),
        _ => return Vec::new(),
    };
    found.into_iter().map(|target| (program, target)).collect()
}

/// `kill`'s targets: PIDs, and process groups as negative numbers. The first `-N` before any
/// signal is the signal; `0` is the caller's own group. `-l` and `-p` signal nothing.
fn kill_targets(args: &[String]) -> Vec<Target> {
    let mut signal = false;
    let mut operands = false;
    let mut found = Vec::new();
    let mut words = args.iter();
    while let Some(arg) = words.next() {
        if !operands {
            match arg.as_str() {
                "--" => {
                    operands = true;
                    continue;
                }
                "-l" | "-L" | "--list" | "--table" | "-p" | "--pid" => return Vec::new(),
                "-s" | "-n" | "--signal" => {
                    words.next();
                    signal = true;
                    continue;
                }
                "-q" | "--queue" => {
                    words.next();
                    continue;
                }
                "--timeout" => {
                    words.next();
                    words.next();
                    continue;
                }
                long if long.starts_with("--") => {
                    signal |= long.starts_with("--signal=");
                    continue;
                }
                short if short.len() > 1 && short.starts_with('-') => {
                    let digits = short[1..].bytes().all(|b| b.is_ascii_digit());
                    if !(digits && signal) {
                        signal = true;
                        continue;
                    }
                }
                _ => {}
            }
        }
        match arg.strip_prefix('-') {
            Some(group) => match group.parse::<u32>() {
                Ok(1) => found.push(Target::Every),
                Ok(0) | Err(_) => {}
                Ok(pgid) => found.push(Target::Group(pgid)),
            },
            None => match arg.parse::<u32>() {
                Ok(0) | Err(_) => {}
                Ok(pid) => found.push(Target::Pid(pid)),
            },
        }
    }
    found
}

/// The signal names `pkill` and `killall` take as `-NAME` in front of their options.
const SIGNALS: &[&str] = &[
    "HUP", "INT", "QUIT", "ILL", "TRAP", "ABRT", "IOT", "BUS", "FPE", "KILL", "USR1", "SEGV",
    "USR2", "PIPE", "ALRM", "TERM", "STKFLT", "CHLD", "CONT", "STOP", "TSTP", "TTIN", "TTOU",
    "URG", "XCPU", "XFSZ", "VTALRM", "PROF", "WINCH", "IO", "POLL", "PWR", "SYS", "RTMIN", "RTMAX",
];

/// Whether `-<word>` names a signal: a number, or a name with or without `SIG`.
fn is_signal(word: &str) -> bool {
    let name = word.strip_prefix("SIG").unwrap_or(word);
    let name = name.split(['+', '-']).next().unwrap_or_default();
    (!word.is_empty() && word.bytes().all(|b| b.is_ascii_digit())) || SIGNALS.contains(&name)
}

/// A cluster of short options after its `-`, such as `fx` or `u1000`, as pkill's and killall's
/// getopt read it: its flags up to the first option that takes a value, and that option with its
/// value (the rest of the cluster, or else the next word). As the first word, a signal such as
/// `9` or `KILL` is no cluster: it sets nothing.
fn short_options<'a>(
    group: &'a str,
    first: bool,
    takes_value: &str,
    words: &mut impl Iterator<Item = (usize, &'a str)>,
) -> ShortOptions<'a> {
    let flags_only = |flags| ShortOptions {
        flags,
        valued: None,
    };
    if first && is_signal(group) {
        return flags_only("");
    }
    let Some(at) = group.find(|flag| takes_value.contains(flag)) else {
        return flags_only(group);
    };
    let end = at + group[at..].chars().next().map_or(1, char::len_utf8);
    let rest = &group[end..];
    let value = if rest.is_empty() {
        words.next().map(|(_, word)| word)
    } else {
        Some(rest)
    };
    ShortOptions {
        flags: &group[..at],
        valued: Some(Valued {
            option: &group[at..end],
            value,
        }),
    }
}

/// What a cluster of short options sets.
struct ShortOptions<'a> {
    /// The flags before the first option that takes a value, such as `fx` of `-fxu1000`.
    flags: &'a str,
    /// That option, if any, with its value.
    valued: Option<Valued<'a>>,
}

/// A short option that takes a value, such as `u`, and the value it took, if one came.
struct Valued<'a> {
    option: &'a str,
    value: Option<&'a str>,
}

/// The value of a long option given as `--name=value`, or whether the next word is its value.
fn long_option<'a>(long: &'a str, takes_value: &[&str]) -> (&'a str, bool) {
    match long.split_once('=') {
        Some((name, _)) => (name, false),
        None => (
            long,
            !long.is_empty() && takes_value.iter().any(|option| option.starts_with(long)),
        ),
    }
}

/// A pkill option that narrows the processes it picks: `-P`, `-g`, `-u` or `-U` with numbers.
#[derive(Debug)]
enum Filter {
    Parent(Vec<u32>),
    Group(Vec<u32>),
    EffectiveUid(Vec<u32>),
    RealUid(Vec<u32>),
}

impl Filter {
    /// The filter an option and its value make, when the hook can check it: numbers only (a
    /// user's name needs the passwd file), and no group 0 (the caller's own, unknown here).
    fn of(option: &str, value: &str) -> Option<Filter> {
        let numbers: Vec<u32> = value
            .split(',')
            .map(|n| n.parse().ok())
            .collect::<Option<_>>()?;
        match option {
            "P" | "parent" => Some(Filter::Parent(numbers)),
            "g" | "pgroup" if !numbers.contains(&0) => Some(Filter::Group(numbers)),
            "u" | "euid" => Some(Filter::EffectiveUid(numbers)),
            "U" | "uid" => Some(Filter::RealUid(numbers)),
            _ => None,
        }
    }

    fn admits(&self, process: &Process) -> bool {
        match self {
            Filter::Parent(pids) => pids.contains(&process.ppid),
            Filter::Group(pgids) => pgids.contains(&process.pgid),
            Filter::EffectiveUid(uids) => uids.contains(&process.uid),
            Filter::RealUid(uids) => uids.contains(&process.real_uid),
        }
    }
}

/// The full name of the pkill long option a prefix names, as getopt matches it.
fn pkill_long(prefix: &str) -> Option<&'static str> {
    const FLAGS: &[&str] = &["full", "exact", "ignore-case"];
    if prefix.is_empty() {
        return None;
    }
    FLAGS
        .iter()
        .chain(super::PKILL_VALUE_LONG)
        .find(|option| option.starts_with(prefix))
        .copied()
}

/// `pkill`'s pattern, an extended regex over the process name, or the command line with `-f`;
/// none named matches every process its other options pick.
fn pkill_target(args: &[String]) -> Option<Target> {
    if args.is_empty() {
        return None;
    }
    let (mut full, mut exact, mut ignore_case) = (false, false, false);
    let mut filters = Vec::new();
    let mut pattern: Option<&str> = None;
    let mut words = args.iter().map(String::as_str).enumerate();
    while let Some((at, arg)) = words.next() {
        if arg == "--" {
            pattern = words.next().map(|(_, word)| word);
            break;
        }
        if let Some(long) = arg.strip_prefix("--") {
            let (prefix, given) = match long.split_once('=') {
                Some((prefix, value)) => (prefix, Some(value)),
                None => (long, None),
            };
            match pkill_long(prefix) {
                Some("full") => full = true,
                Some("exact") => exact = true,
                Some("ignore-case") => ignore_case = true,
                Some(option) => {
                    let value = given.or_else(|| words.next().map(|(_, word)| word));
                    filters.extend(value.and_then(|value| Filter::of(option, value)));
                }
                None => {}
            }
            continue;
        }
        if let Some(group) = arg.strip_prefix('-').filter(|group| !group.is_empty()) {
            let ShortOptions { flags, valued } =
                short_options(group, at == 0, super::PKILL_VALUE_SHORT, &mut words);
            full |= flags.contains('f');
            exact |= flags.contains('x');
            ignore_case |= flags.contains('i');
            if let Some(Valued { option, value }) = valued {
                filters.extend(value.and_then(|value| Filter::of(option, value)));
            }
            continue;
        }
        pattern = Some(arg);
        break;
    }
    let pattern = pattern.unwrap_or("");
    // What pkill compiles for -x.
    let pattern = if exact {
        format!("^({pattern})$")
    } else {
        pattern.to_owned()
    };
    let regex = Ere::new(&pattern, ignore_case)?;
    Some(Target::Pattern {
        regex,
        full,
        filters,
    })
}

/// killall's options that take the next word as their value.
const KILLALL_VALUE_SHORT: &str = "osuyZn";
const KILLALL_VALUE_LONG: &[&str] = &[
    "older-than",
    "younger-than",
    "signal",
    "user",
    "context",
    "ns",
];

/// `killall`'s names, matched whole against the process name or its program's (`-I` ignoring
/// case), or as regexes over the name with `-r`.
fn killall_targets(args: &[String]) -> Vec<Target> {
    let (mut regexes, mut ignore_case) = (false, false);
    let mut names: Vec<&str> = Vec::new();
    let mut operands = false;
    let mut words = args.iter().map(String::as_str).enumerate();
    while let Some((at, arg)) = words.next() {
        if operands {
            names.push(arg);
            continue;
        }
        if arg == "--" {
            operands = true;
        } else if let Some(long) = arg.strip_prefix("--") {
            let (name, value_next) = long_option(long, KILLALL_VALUE_LONG);
            let is = |option: &str| !name.is_empty() && option.starts_with(name);
            regexes |= is("regexp");
            ignore_case |= is("ignore-case");
            if value_next {
                words.next();
            }
        } else if let Some(group) = arg.strip_prefix('-').filter(|group| !group.is_empty()) {
            let ShortOptions { flags, .. } =
                short_options(group, at == 0, KILLALL_VALUE_SHORT, &mut words);
            regexes |= flags.contains('r');
            ignore_case |= flags.contains('I');
        } else {
            names.push(arg);
        }
    }
    names
        .into_iter()
        .filter_map(|name| {
            let regex = if regexes {
                Some(Ere::new(name, ignore_case)?)
            } else {
                None
            };
            Some(Target::Name {
                name: name.to_owned(),
                ignore_case,
                regex,
            })
        })
        .collect()
}
