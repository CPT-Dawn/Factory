//! The digest of one Claude Code session log and its subagents' logs, for a retro: the bun
//! tool's `factory-stats digest`, moved in (#255). Its text and its JSON are the bun tool's
//! byte for byte, JavaScript's string lengths and cuts in UTF-16 units included, but for the
//! errors, which are `factory stats errors`' own, and the messages queued mid-turn (#357).
//!
//! A REPL script's code is in its call's `input.code`, and every shell command it ran is also
//! logged as a Bash `tool_use` of its own: commands are counted from Bash calls only, so none
//! counts twice.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use super::classify::{Kind, js_regex, try_js_regex};
use super::js;
use super::js::{pad_end, pad_start, slot, units};
use super::report::{js_string, locale_compare, num, number_string, round, template, to_fixed1};
use super::session::{SessionMeta, ToolError, is_synthetic, parse_session};

/// Every section is cut to this many lines, with a line saying how many were left out.
pub const CAP: usize = 40;

/// How long after its event a script's shell commands may be logged: they are written when
/// the script settles.
const SETTLE_MS: i64 = 2000;

/// What `factory stats digest` was asked for, as its flags give it.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// The session as the command line named it, for the hint of a missing subagent.
    pub arg: Option<String>,
    pub subagents: bool,
    pub polling: bool,
    pub grep: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub agent: Option<String>,
}

/// Options checked: the one mode they ask for.
#[derive(Clone, Debug)]
pub struct Query {
    opts: Options,
    grep: Option<Regex>,
    from: String,
    to: String,
}

/// A session's logs as they are on disk.
#[derive(Clone, Debug, Default)]
pub struct Session {
    /// The log's path, as the digest shows it.
    pub file: String,
    /// The log's size in bytes.
    pub size: u64,
    pub log: String,
    pub subagents: Vec<Subagent>,
}

/// One subagent's log: `agent-<id>.jsonl`, with its `agent-<id>.meta.json` when there is one.
#[derive(Clone, Debug, Default)]
pub struct Subagent {
    pub name: String,
    pub log: String,
    pub meta: Option<String>,
}

/// Which digest a query made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Summary,
    Subagents,
    Grep,
    Polling,
    Transcript,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Summary => "summary",
            Mode::Subagents => "subagents",
            Mode::Grep => "grep",
            Mode::Polling => "polling",
            Mode::Transcript => "transcript",
        }
    }
}

/// A digest: the bun tool's text and JSON, and a few words for the command's line.
#[derive(Clone, Debug)]
pub struct Digest {
    pub mode: Mode,
    pub text: String,
    /// What [`Digest::json`] writes, a cut surrogate pair's first half as [`MARK`] and [`LONE`]
    /// have it.
    pub data: Value,
    pub headline: String,
}

impl Digest {
    /// `JSON.stringify(data, null, 2)` of the bun tool, on one line: a lone surrogate written
    /// as its escape.
    pub fn json(&self) -> String {
        unlone(&self.data.to_string(), |u| format!("\\u{u:04x}"))
    }
}

/// The text as it prints: a lone surrogate as U+FFFD.
fn printed(text: String) -> String {
    if !text.contains(MARK) {
        return text;
    }
    unlone(&text, |_| "\u{fffd}".to_owned())
}

/// `s` with each lone high surrogate [`slice`] marked written as `shown` has it; every other
/// character, one of the marker's range included, as it is.
fn unlone(s: &str, shown: impl Fn(u32) -> String) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match chars.peek().copied().filter(|_| c == MARK).and_then(lone) {
            Some(u) => {
                chars.next();
                out.push_str(&shown(u));
            }
            None => out.push(c),
        }
    }
    out
}

impl Options {
    /// The options checked as the bun tool checked them, before any log is read. The error is
    /// a usage error's message.
    pub fn query(self) -> Result<Query, String> {
        let modes = [
            self.grep.is_some(),
            self.polling,
            self.from.is_some() || self.to.is_some(),
            self.subagents,
        ]
        .iter()
        .filter(|m| **m)
        .count();
        if modes > 1 {
            return Err("one mode at a time: --grep, --from/--to, --polling or --subagents".into());
        }
        if self.subagents && self.agent.is_some() {
            return Err(
                "--subagents lists every subagent; --agent reads one (alone, or with --grep, --polling or --from/--to)"
                    .into(),
            );
        }
        let grep = match &self.grep {
            Some(source) => Some(
                try_js_regex(source, "")
                    .map_err(|_| format!("--grep is not a regular expression: {source}"))?,
            ),
            None => None,
        };
        let from = clock_arg(self.from.as_deref(), false)?;
        let to = clock_arg(self.to.as_deref(), true)?;
        if from > to {
            let shown = |s: &Option<String>| s.clone().unwrap_or_else(|| "undefined".into());
            return Err(format!(
                "--from {} is after --to {}",
                shown(&self.from),
                shown(&self.to)
            ));
        }
        Ok(Query {
            opts: self,
            grep,
            from,
            to,
        })
    }
}

fn clock_arg(s: Option<&str>, end: bool) -> Result<String, String> {
    static TIME: LazyLock<Regex> =
        LazyLock::new(|| js_regex(r"^(\d{1,2}):(\d{2})(?::(\d{2}))?$", ""));
    let Some(s) = s else {
        return Ok(if end { "23:59:59" } else { "00:00:00" }.into());
    };
    let bad = || format!("times look like HH:MM or HH:MM:SS (UTC, as in the log): {s}");
    let m = TIME.captures(s).ok_or_else(bad)?;
    let part = |i: usize| m.get(i).map(|g| g.as_str());
    let n = |i: usize| part(i).map_or(0, |p| p.parse::<u32>().unwrap_or(99));
    if n(1) > 23 || n(2) > 59 || n(3) > 59 {
        return Err(bad());
    }
    Ok(format!(
        "{:0>2}:{}:{}",
        part(1).unwrap_or_default(),
        part(2).unwrap_or_default(),
        part(3).unwrap_or(if end { "59" } else { "00" })
    ))
}

// ---- JavaScript's strings ----------------------------------------------------------------

use super::js::{is_space as js_space, trim};

/// `s.replace(/\s+/g, " ").trim()`.
fn squeeze(s: &str) -> String {
    s.split(js_space)
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Where a lone high surrogate stands in a digest's strings: [`MARK`], then U+F0000 plus the
/// surrogate's offset from U+D800, in the Supplementary Private Use Area-A. The text prints the
/// pair as U+FFFD and the JSON as the surrogate's \uXXXX escape, as the bun tool did; a character
/// of that range with no mark before it is a log's own, and prints as itself.
const LONE: u32 = 0xF_0000;

/// What comes before a [`LONE`] character that stands for a surrogate: U+FFFF, a noncharacter,
/// which no log is expected to hold just before a private-use character.
const MARK: char = '\u{ffff}';

/// `s.slice(0, n)`: a cut between the two halves of a surrogate pair keeps the first half.
fn slice(s: &str, n: usize) -> String {
    let kept = js::slice16(s, n);
    let mut out = kept.to_owned();
    let split = s[kept.len()..]
        .chars()
        .next()
        .filter(|c| c.len_utf16() == 2);
    if let Some(c) = split.filter(|_| units(kept) < n) {
        let high = (u32::from(c) - 0x1_0000) >> 10;
        out.push(MARK);
        out.push(char::from_u32(LONE + high).unwrap_or('\u{fffd}'));
    }
    out
}

/// The lone high surrogate [`LONE`] stands for, if `c` is one, after a [`MARK`].
fn lone(c: char) -> Option<u32> {
    (LONE..LONE + 0x400)
        .contains(&u32::from(c))
        .then(|| 0xD800 + u32::from(c) - LONE)
}

/// `JSON.stringify(v)`: keys that are array indices first, in order, numbers as JavaScript
/// writes them.
pub fn stringify(v: &Value) -> String {
    match v {
        Value::Null | Value::Bool(_) | Value::String(_) => v.to_string(),
        Value::Number(n) => n.as_f64().map_or_else(
            || n.to_string(),
            |x| {
                if x.is_finite() {
                    number_string(x)
                } else {
                    "null".into()
                }
            },
        ),
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(stringify).collect::<Vec<_>>().join(",")
        ),
        Value::Object(map) => {
            let index = |k: &str| {
                (k == "0"
                    || (!k.starts_with('0')
                        && !k.is_empty()
                        && k.bytes().all(|b| b.is_ascii_digit())))
                .then(|| k.parse::<u64>().ok())
                .flatten()
                .filter(|i| *i < u64::from(u32::MAX))
            };
            let mut keys: Vec<(&String, &Value)> = map.iter().collect();
            keys.sort_by(|(a, _), (b, _)| match (index(a), index(b)) {
                (Some(x), Some(y)) => x.cmp(&y),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => Ordering::Equal,
            });
            let body: Vec<String> = keys
                .iter()
                .map(|(k, v)| format!("{}:{}", Value::String((*k).clone()), stringify(v)))
                .collect();
            format!("{{{}}}", body.join(","))
        }
    }
}

fn human(n: u64) -> String {
    let x = n as f64;
    if n < 1024 {
        format!("{n}B")
    } else if n < 1_048_576 {
        format!("{}K", fixed(x / 1024.0, n < 10_240))
    } else {
        format!("{}M", fixed(x / 1_048_576.0, n < 10_485_760))
    }
}

/// `x.toFixed(1)` or `x.toFixed(0)`.
fn fixed(x: f64, one: bool) -> String {
    if one {
        to_fixed1(x)
    } else {
        number_string(round(x))
    }
}

// ---- JSON values as the logs hold them ---------------------------------------------------

fn get<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    v.get(key).filter(|x| !x.is_null())
}

fn arr(v: Option<&Value>) -> &[Value] {
    v.and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

fn is(v: &Value, key: &str, want: &str) -> bool {
    v.get(key).and_then(Value::as_str) == Some(want)
}

fn truthy(v: &Value, key: &str) -> bool {
    js::truthy(v.get(key))
}

/// `String(x ?? "")`.
fn string_or_empty(v: Option<&Value>) -> String {
    v.filter(|x| !x.is_null())
        .map_or_else(String::new, js_string)
}

/// A value as a map key, as JavaScript's `Map` tells keys apart.
fn key(v: Option<&Value>) -> String {
    v.map_or_else(|| "undefined".into(), Value::to_string)
}

/// What a tool result shows as text: a string, or its blocks' text, images left out.
fn text_of(c: Option<&Value>) -> String {
    if let Some(s) = c.and_then(Value::as_str) {
        return s.to_owned();
    }
    arr(c)
        .iter()
        .map(|b| {
            if is(b, "type", "image") {
                String::new()
            } else {
                b.get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned()
            }
        })
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn text_blocks(c: Option<&Value>, sep: &str) -> String {
    if let Some(s) = c.and_then(Value::as_str) {
        return s.to_owned();
    }
    arr(c)
        .iter()
        .filter(|b| is(b, "type", "text"))
        .map(|b| string_or_empty(b.get("text")))
        .collect::<Vec<_>>()
        .join(sep)
}

/// What the owner sent while a turn ran: Claude Code logs it as an attachment, not as a user
/// message. Other queued commands are the harness's notices and other sessions' messages.
fn queued_prompt(e: &Value) -> Option<String> {
    let queued = e
        .get("attachment")
        .filter(|_| is(e, "type", "attachment"))?;
    let owner = is(queued, "type", "queued_command")
        && is(queued, "commandMode", "prompt")
        && queued.get("origin").is_some_and(|o| is(o, "kind", "human"));
    let text = squeeze(&text_blocks(queued.get("prompt"), " "));
    (owner && !text.is_empty()).then_some(text)
}

/// HH:MM:SS of a log line's timestamp, in UTC as the log has it.
fn clock(e: &Value) -> String {
    e.get("timestamp")
        .and_then(Value::as_str)
        .map_or_else(String::new, |t| {
            let start = js::slice16(t, 11).len();
            js::slice16(&t[start..], 8).to_owned()
        })
}

fn read_log(text: &str) -> Vec<Value> {
    text.split('\n')
        .filter(|l| !l.is_empty())
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(Value::is_object)
        .collect()
}

// ---- reading a log -----------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default)]
struct Tokens {
    requests: f64,
    input: f64,
    cache_read: f64,
    cache_write: f64,
    output: f64,
}

impl Tokens {
    fn total(&self) -> f64 {
        self.input + self.cache_read + self.cache_write + self.output
    }
}

#[derive(Clone, Debug)]
struct Res {
    text: String,
    chars: usize,
    images: usize,
}

#[derive(Clone, Debug)]
struct Call {
    id: String,
    name: String,
    input: Value,
    time: String,
    at: String,
    res: Option<Res>,
}

/// The output of one REPL script, as its repl-eval event delivered it, in a later tool result.
#[derive(Clone, Debug)]
struct Eval {
    at: i64,
    text: String,
}

struct ResultRow {
    chars: usize,
    images: usize,
    call: Option<usize>,
}

struct Log {
    /// "main", or a subagent's id without its `agent-` prefix.
    id: String,
    description: String,
    tokens: Tokens,
    prompts: Vec<String>,
    first_prompt: String,
    calls: Vec<Call>,
    errors: Vec<ToolError>,
    results: Vec<ResultRow>,
    entries: Vec<Value>,
    /// repl-eval events by eval number, in log order: this agent's own numbering.
    evals: HashMap<String, Vec<Eval>>,
}

/// `Number(text)` as a map key, when it is an integer.
fn integer_key(text: &str) -> Option<String> {
    let n = js::string_number(text);
    (n.is_finite() && n.fract() == 0.0).then(|| number_string(n))
}

/// The failures of one log that `factory stats errors` lists, from the parser that fills its store,
/// so the two never disagree: noise and red test runs are left out.
fn failures(id: &str, text: &str) -> Vec<ToolError> {
    // The parser reads this into the session's row, which the digest has no use for.
    let meta = SessionMeta {
        id: id.to_owned(),
        parent: None,
        file: String::new(),
        size: 0,
        mtime: 0,
    };
    let mut errors = parse_session(text.split('\n'), &meta).errors;
    errors.retain(|e| e.kind == Kind::Fail.as_str());
    errors
}

fn scan(id: &str, text: &str, description: String) -> Log {
    let entries = read_log(text);
    let mut tokens = Tokens::default();
    let mut seen = HashSet::new();
    let mut by_id: HashMap<String, usize> = HashMap::new();
    let mut log = Log {
        id: id.to_owned(),
        description,
        tokens,
        prompts: Vec::new(),
        first_prompt: String::new(),
        calls: Vec::new(),
        errors: failures(id, text),
        results: Vec::new(),
        entries: Vec::new(),
        evals: HashMap::new(),
    };
    let add = |field: &mut f64, usage: &Value, key: &str| {
        if let Some(v) = get(usage, key) {
            *field += js::number(v);
        }
    };
    for e in &entries {
        if is(e, "type", "assistant") {
            let empty = Value::Object(Map::new());
            let m = get(e, "message").unwrap_or(&empty);
            let rid = get(e, "requestId").or_else(|| m.get("id"));
            if !is_synthetic(m)
                && js::truthy(m.get("usage"))
                && js::truthy(rid)
                && seen.insert(key(rid))
            {
                let usage = &m["usage"];
                tokens.requests += 1.0;
                add(&mut tokens.input, usage, "input_tokens");
                add(&mut tokens.cache_read, usage, "cache_read_input_tokens");
                add(
                    &mut tokens.cache_write,
                    usage,
                    "cache_creation_input_tokens",
                );
                add(&mut tokens.output, usage, "output_tokens");
            }
            for b in arr(m.get("content")) {
                if !is(b, "type", "tool_use") {
                    continue;
                }
                let call = Call {
                    id: key(b.get("id")),
                    name: template(b.get("name")),
                    input: get(b, "input").cloned().unwrap_or_else(|| json!({})),
                    time: clock(e),
                    at: string_or_empty(e.get("timestamp")),
                    res: None,
                };
                by_id.insert(call.id.clone(), log.calls.len());
                log.calls.push(call);
            }
        } else if is(e, "type", "user") {
            // A harness companion (isVirtual) is no result the session's tools made.
            if truthy(e, "isVirtual") {
                continue;
            }
            let c = e.get("message").and_then(|m| m.get("content"));
            let text = text_blocks(c, " ");
            if log.first_prompt.is_empty() && !trim(&text).is_empty() {
                let first = trim(&text).split('\n').next().unwrap_or_default();
                log.first_prompt = slice(first, 100);
            }
            let s = squeeze(&text);
            if !truthy(e, "isSidechain")
                && !truthy(e, "isMeta")
                && !s.is_empty()
                && !s.starts_with('<')
            {
                log.prompts.push(s);
            }
            for b in arr(c) {
                if !is(b, "type", "tool_result") || truthy(b, "isVirtual") {
                    continue;
                }
                let body = b.get("content");
                let res = Res {
                    text: text_of(body),
                    chars: match body.and_then(Value::as_str) {
                        Some(s) => units(s),
                        None => arr(body)
                            .iter()
                            .filter(|x| !is(x, "type", "image"))
                            .map(|x| units(&stringify(x)))
                            .sum(),
                    },
                    images: arr(body).iter().filter(|x| is(x, "type", "image")).count(),
                };
                for (n, ev) in eval_events(&res.text) {
                    log.evals.entry(n).or_default().push(ev);
                }
                let call = by_id.get(&key(b.get("tool_use_id"))).copied();
                log.results.push(ResultRow {
                    chars: res.chars,
                    images: res.images,
                    call,
                });
                if let Some(i) = call {
                    log.calls[i].res = Some(res);
                }
            }
        } else if let Some(text) = queued_prompt(e) {
            log.prompts.push(format!("{}  {text}", clock(e)));
        }
    }
    log.tokens = tokens;
    log.entries = entries;
    log
}

fn subagents_of(subs: &[Subagent]) -> Vec<Log> {
    let mut subs: Vec<&Subagent> = subs.iter().filter(|s| s.name.ends_with(".jsonl")).collect();
    subs.sort_by(|a, b| a.name.cmp(&b.name));
    let mut logs: Vec<Log> = subs
        .iter()
        .map(|s| {
            let description = s
                .meta
                .as_deref()
                .and_then(|m| serde_json::from_str::<Value>(m).ok())
                .and_then(|m| m.get("description").and_then(Value::as_str).map(squeeze))
                .unwrap_or_default();
            let name = s.name.strip_suffix(".jsonl").unwrap_or(&s.name);
            let id = name.strip_prefix("agent-").unwrap_or(name);
            let mut log = scan(id, &s.log, description);
            if log.description.is_empty() {
                log.description = log.first_prompt.clone();
            }
            log
        })
        .collect();
    let first = |l: &Log| {
        l.entries
            .iter()
            .find(|e| truthy(e, "timestamp"))
            .map_or_else(String::new, |e| js_string(&e["timestamp"]))
    };
    logs.sort_by(|a, b| locale_compare(&first(a), &first(b)));
    logs
}

// ---- repl-eval events --------------------------------------------------------------------

const PARTS: [&str; 3] = ["result", "error", "log"];

/// The text of an event body: what its `<log>`, `<result>` and `<error>` parts hold, in order,
/// squeezed.
fn eval_text(body: &str) -> String {
    let end = body.trim_end_matches(js_space);
    let b = trim(end.strip_suffix("</event>").unwrap_or(body));
    // A part ends at the first close of its tag that only white space and another part, or
    // the end, follow.
    let followed = |rest: &str| {
        let rest = rest.trim_start_matches(js_space);
        rest.is_empty() || PARTS.iter().any(|p| rest.starts_with(&format!("<{p}>")))
    };
    let mut texts = Vec::new();
    let mut at = 0;
    while let Some(lt) = b[at..].find('<').map(|i| at + i) {
        let found = PARTS.iter().find_map(|tag| {
            let open = format!("<{tag}>");
            let close = format!("</{tag}>");
            let start = lt + open.len();
            if !b[lt..].starts_with(&open) {
                return None;
            }
            let mut from = start;
            while let Some(j) = b[from..].find(&close).map(|i| from + i) {
                let after = j + close.len();
                if followed(&b[after..]) {
                    return Some((*tag, &b[start..j], after));
                }
                from = j + 1;
            }
            None
        });
        match found {
            Some((tag, content, after)) => {
                let lead = if tag == "error" { "error: " } else { "" };
                texts.push(format!("{lead}{}", squeeze(content)));
                at = after;
            }
            None => at = lt + 1,
        }
    }
    let text = texts
        .into_iter()
        .filter(|s| !s.is_empty() && s != "error:")
        .collect::<Vec<_>>()
        .join(" ");
    if text.is_empty() {
        "(no output)".into()
    } else {
        text
    }
}

struct Open {
    at: usize,
    end: usize,
    attrs: HashMap<String, String>,
}

/// Every `<event\b[^>]*>` in the text, with its attributes.
fn event_opens(text: &str) -> Vec<Open> {
    static ATTR: LazyLock<Regex> = LazyLock::new(|| js_regex(r#"([\w-]+)="([^"]*)""#, ""));
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(at) = text[from..].find("<event").map(|i| from + i) {
        let name_end = at + "<event".len();
        let boundary = text[name_end..]
            .bytes()
            .next()
            .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == b'_'));
        let close = text[name_end..].find('>').map(|i| name_end + i);
        match (boundary, close) {
            (true, Some(close)) => {
                let attrs = ATTR
                    .captures_iter(&text[name_end..close])
                    .map(|c| (c[1].to_owned(), c[2].to_owned()))
                    .collect();
                out.push(Open {
                    at,
                    end: close + 1,
                    attrs,
                });
                from = close + 1;
            }
            _ => from = at + 1,
        }
    }
    out
}

/// The repl-eval events a tool result carries. The harness names the nonces of the events it
/// really delivered in the result's first line: an event without one of them is quoted text,
/// not a delivery. A result with no such line (an older log) counts only if it begins with
/// the event.
fn eval_events(text: &str) -> Vec<(String, Eval)> {
    static HEADER: LazyLock<Regex> = LazyLock::new(|| {
        js_regex(
            r"authentic event nonces for this delivery:([^\n]*?)(?:\s[—-]\s|\n|$)",
            "",
        )
    });
    if !text.contains("repl-eval") {
        return Vec::new();
    }
    let nonces: Option<HashSet<String>> = HEADER.captures(text).map(|h| {
        let listed = trim(&h[1]);
        if listed.is_empty() {
            HashSet::from([String::new()])
        } else {
            listed
                .split(js_space)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        }
    });
    if nonces.is_none() && !text.trim_start_matches(js_space).starts_with("<event") {
        return Vec::new();
    }
    let opens: Vec<Open> = event_opens(text)
        .into_iter()
        .filter(|o| {
            nonces
                .as_ref()
                .is_none_or(|n| o.attrs.get("nonce").is_some_and(|x| n.contains(x)))
        })
        .collect();
    let mut out = Vec::new();
    for (i, o) in opens.iter().enumerate() {
        let n = o.attrs.get("eval").and_then(|e| integer_key(e));
        let when = js::date_ms(o.attrs.get("at").map_or("", String::as_str));
        let (Some(n), Some(when)) = (n, when) else {
            continue;
        };
        if o.attrs.get("kind").map(String::as_str) != Some("repl-eval") {
            continue;
        }
        let end = opens.get(i + 1).map_or(text.len(), |next| next.at);
        out.push((
            n,
            Eval {
                at: when,
                text: eval_text(&text[o.end..end]),
            },
        ));
    }
    out
}

// ---- the digests -------------------------------------------------------------------------

struct Capped<T> {
    total: usize,
    items: Vec<T>,
    more: usize,
}

fn cap<T: Clone>(all: &[T]) -> Capped<T> {
    Capped {
        total: all.len(),
        items: all.iter().take(CAP).cloned().collect(),
        more: all.len().saturating_sub(CAP),
    }
}

impl<T> Capped<T> {
    fn json(&self, item: impl Fn(&T) -> Value) -> Value {
        json!({"total": self.total, "items": self.items.iter().map(item).collect::<Vec<_>>(), "more": self.more})
    }

    fn more_line(&self) -> Vec<String> {
        if self.more > 0 {
            vec![format!("... {} more", self.more)]
        } else {
            Vec::new()
        }
    }
}

fn command_of(c: &Call) -> String {
    string_or_empty(
        c.input
            .get(if c.name == "REPL" { "code" } else { "command" }),
    )
}

/// The eval number a REPL call was dispatched as, from its "(dispatched #N)" result.
fn dispatched(c: &Call) -> Option<String> {
    static RE: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^\(dispatched #(\d+)\)", ""));
    let res = c.res.as_ref()?;
    RE.captures(&res.text).and_then(|m| integer_key(&m[1]))
}

#[derive(Clone)]
struct Match {
    time: String,
    agent: String,
    tool: String,
    command: String,
    result: String,
    at: String,
}

struct Script<'a> {
    n: String,
    start: i64,
    ev: &'a Eval,
}

fn grep_matches(re: &Regex, logs: &[&Log]) -> Capped<Match> {
    let mut all = Vec::new();
    for l in logs {
        // Each dispatched REPL call and the event that finished it: the first event of its
        // number after the call.
        let scripts: Vec<(usize, Script)> = l
            .calls
            .iter()
            .enumerate()
            .filter_map(|(i, c)| {
                let n = dispatched(c)?;
                let start = js::date_ms(&c.at)?;
                let ev = l.evals.get(&n)?.iter().find(|e| e.at >= start)?;
                Some((i, Script { n, start, ev }))
            })
            .collect();
        // A script's shell command has no result of its own: it belongs to the script whose
        // event came closest to it.
        let owner = |c: &Call| -> Option<&Script> {
            let t = js::date_ms(&c.at)?;
            let mut near: Vec<&Script> = scripts
                .iter()
                .map(|(_, s)| s)
                .filter(|s| s.start <= t && (s.ev.at - t).abs() <= SETTLE_MS)
                .collect();
            near.sort_by_key(|s| (s.ev.at - t).abs());
            near.first().copied()
        };
        for (i, c) in l.calls.iter().enumerate() {
            if c.name != "Bash" && c.name != "REPL" {
                continue;
            }
            let cmd = command_of(c);
            if !re.is_match(&cmd) {
                continue;
            }
            let lines: Vec<&str> = cmd.split('\n').collect();
            let line = lines
                .iter()
                .find(|x| re.is_match(x))
                .or_else(|| lines.iter().find(|x| !trim(x).is_empty()))
                .copied()
                .unwrap_or_default();
            let repl = c.name == "REPL";
            let own = if repl {
                scripts.iter().find(|(j, _)| *j == i).map(|(_, s)| s)
            } else if c.res.is_some() {
                None
            } else {
                owner(c)
            };
            let result = match (&own, &c.res) {
                (Some(s), _) if repl => slice(&s.ev.text, 260),
                (_, Some(res)) => slice(&squeeze(&res.text), 260),
                (Some(s), None) => format!("(in #{})", s.n),
                (None, None) => "(no result)".into(),
            };
            all.push(Match {
                time: c.time.clone(),
                agent: l.id.clone(),
                tool: c.name.clone(),
                command: slice(&squeeze(line), 200),
                result,
                at: c.at.clone(),
            });
        }
    }
    all.sort_by(|a, b| locale_compare(&a.at, &b.at));
    cap(&all)
}

#[derive(Clone, Default)]
struct PollRow {
    agent: String,
    sleep: usize,
    gh_run: usize,
    gh_checks: usize,
    factory_wait: usize,
    poll_empty: usize,
    total: usize,
}

impl PollRow {
    fn counts(&self) -> [usize; 6] {
        [
            self.sleep,
            self.gh_run,
            self.gh_checks,
            self.factory_wait,
            self.poll_empty,
            self.total,
        ]
    }

    fn json(&self) -> Value {
        json!({"agent": self.agent, "sleep": self.sleep, "ghRun": self.gh_run, "ghChecks": self.gh_checks,
            "factoryWait": self.factory_wait, "pollEmpty": self.poll_empty, "total": self.total})
    }

    fn line(&self) -> String {
        let mut cols = vec![pad_end(&self.agent, 18)];
        for (n, head) in self.counts().iter().zip(&POLL_HEAD[1..]) {
            cols.push(pad_start(&n.to_string(), units(head)));
        }
        cols.join("  ")
    }
}

const POLL_HEAD: [&str; 7] = [
    "agent             ",
    "sleep",
    "gh run",
    "gh pr checks",
    "factory wait",
    "empty Poll",
    "total",
];

/// A sleep of 5 s or more, or a loop on sleep.
fn polls_sleep(c: &str) -> bool {
    static LOOP: LazyLock<Regex> =
        LazyLock::new(|| js_regex(r"\b(while|until|for)\b[\s\S]*\bsleep\b", ""));
    static SLEEP: LazyLock<Regex> =
        LazyLock::new(|| js_regex(r"(?:^|[\s;&|(])sleep\s+(\d+(?:\.\d+)?)([smhd]?)", ""));
    if LOOP.is_match(c) {
        return true;
    }
    let mut from = 0;
    while let Some(m) = SLEEP.captures_at(c, from) {
        let whole = m.get(0).map_or(from..from, |g| g.range());
        // (?![\w.]): only the longest reading can be followed by neither.
        let next = c[whole.end..].bytes().next();
        if next.is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.') {
            from = whole.start + c[whole.start..].chars().next().map_or(1, char::len_utf8);
            continue;
        }
        let seconds: f64 = m[1].parse().unwrap_or(0.0);
        let unit = match &m[2] {
            "s" | "" => 1.0,
            "m" => 60.0,
            "h" => 3600.0,
            _ => 86_400.0,
        };
        if seconds * unit >= 5.0 {
            return true;
        }
        from = if whole.is_empty() {
            whole.end + 1
        } else {
            whole.end
        };
    }
    false
}

fn poll_row(l: &Log) -> PollRow {
    static GH_RUN: LazyLock<Regex> = LazyLock::new(|| js_regex(r"\bgh\s+run\s+(view|watch)\b", ""));
    static GH_CHECKS: LazyLock<Regex> = LazyLock::new(|| js_regex(r"\bgh\s+pr\s+checks\b", ""));
    static WAIT: LazyLock<Regex> = LazyLock::new(|| js_regex(r"\bfactory\s+wait\b", ""));
    let mut r = PollRow {
        agent: l.id.clone(),
        ..PollRow::default()
    };
    for c in &l.calls {
        if c.name == "Poll" {
            if c.res
                .as_ref()
                .is_some_and(|res| res.text.contains("(no pending events)"))
            {
                r.poll_empty += 1;
            }
            continue;
        }
        // A REPL script's commands are logged as Bash calls too.
        if c.name != "Bash" {
            continue;
        }
        let cmd = command_of(c);
        r.sleep += usize::from(polls_sleep(&cmd));
        r.gh_run += usize::from(GH_RUN.is_match(&cmd) && !cmd.contains("--log"));
        r.gh_checks += usize::from(GH_CHECKS.is_match(&cmd));
        r.factory_wait += usize::from(WAIT.is_match(&cmd));
    }
    r.total = r.sleep + r.gh_run + r.gh_checks + r.factory_wait + r.poll_empty;
    r
}

fn transcript(log: &Log, from: &str, to: &str) -> Capped<String> {
    let names: HashMap<&str, &str> = log
        .calls
        .iter()
        .map(|c| (c.id.as_str(), c.name.as_str()))
        .collect();
    let mut out = Vec::new();
    for e in &log.entries {
        let kind = e.get("type").and_then(Value::as_str).unwrap_or_default();
        if truthy(e, "isVirtual") || (kind != "user" && kind != "assistant") {
            continue;
        }
        let t = clock(e);
        if t.is_empty() || t.as_str() < from || t.as_str() > to {
            continue;
        }
        let role = pad_end(kind, 9);
        let mut line = |what: &str, body: &str| {
            if !trim(body).is_empty() {
                out.push(format!(
                    "{t}  {role}  {what}: {}",
                    slice(&squeeze(body), 900)
                ));
            }
        };
        let c = e.get("message").and_then(|m| m.get("content"));
        if let Some(s) = c.and_then(Value::as_str) {
            line("text", s);
            continue;
        }
        for b in arr(c) {
            if is(b, "type", "text") {
                line("text", &string_or_empty(b.get("text")));
            } else if is(b, "type", "thinking") {
                line("thinking", &string_or_empty(b.get("thinking")));
            } else if is(b, "type", "tool_use") {
                line(
                    &format!("tool_use {}", template(b.get("name"))),
                    &get(b, "input").map_or_else(|| "{}".to_owned(), stringify),
                );
            } else if is(b, "type", "tool_result") && !truthy(b, "isVirtual") {
                let name = names
                    .get(key(b.get("tool_use_id")).as_str())
                    .copied()
                    .unwrap_or("?");
                let err = if b.get("is_error") == Some(&Value::Bool(true)) {
                    ", error"
                } else {
                    ""
                };
                line(
                    &format!("tool_result({name}{err})"),
                    &text_of(b.get("content")),
                );
            }
        }
    }
    cap(&out)
}

#[derive(Clone)]
struct SubagentRow {
    id: String,
    description: String,
    tokens: f64,
    tool_calls: usize,
    errors: usize,
    classes: Vec<(String, usize)>,
}

/// How often each name comes, the most frequent first.
fn tally<'a>(names: impl Iterator<Item = &'a str>) -> Vec<(String, usize)> {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for name in names {
        *slot(&mut counts, name) += 1;
    }
    counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| locale_compare(&a.0, &b.0)));
    counts
}

fn subagent_table(subs: &[Log]) -> Capped<SubagentRow> {
    let rows: Vec<SubagentRow> = subs
        .iter()
        .map(|s| SubagentRow {
            id: s.id.clone(),
            description: s.description.clone(),
            tokens: s.tokens.total(),
            tool_calls: s.calls.len(),
            errors: s.errors.len(),
            classes: tally(s.errors.iter().map(|e| e.cls.as_str())),
        })
        .collect();
    cap(&rows)
}

fn subagent_lines(t: &Capped<SubagentRow>) -> Vec<String> {
    let mut lines: Vec<String> = t
        .items
        .iter()
        .map(|s| {
            let classes: Vec<String> = s.classes.iter().map(|(c, n)| format!("{c} {n}")).collect();
            let mut errors = pad_start(&s.errors.to_string(), 3) + " errors";
            if !classes.is_empty() {
                errors = format!("{errors} ({})", classes.join(", "));
            }
            [
                pad_end(&s.id, 18),
                pad_start(&number_string(s.tokens), 9) + " tokens",
                pad_start(&s.tool_calls.to_string(), 5) + " calls",
                errors,
                s.description.clone(),
            ]
            .join("  ")
        })
        .collect();
    lines.extend(t.more_line());
    lines
}

fn subagent_json(t: &Capped<SubagentRow>, errors: usize) -> Value {
    let mut table = t.json(|s| {
        let classes: Map<String, Value> = s.classes.iter().map(|(c, n)| (c.clone(), json!(n))).collect();
        json!({"id": s.id, "description": s.description, "tokens": num(s.tokens), "toolCalls": s.tool_calls, "errors": s.errors, "classes": classes})
    });
    table["errors"] = json!(errors);
    table
}

fn summary(s: &Session, main: &Log, subs: &[Log], only_subagents: bool) -> Digest {
    let table = subagent_table(subs);
    // Over every subagent: the table shows the first CAP of them.
    let sub_errors: usize = subs.iter().map(|s| s.errors.len()).sum();
    let mut sub = vec![format!(
        "## Subagents ({}, {sub_errors} errors)",
        table.total
    )];
    sub.extend(subagent_lines(&table));
    let headline_subs = format!("{} subagents", table.total);
    if only_subagents {
        return Digest {
            mode: Mode::Subagents,
            text: sub.join("\n"),
            data: json!({"file": s.file, "subagents": subagent_json(&table, sub_errors)}),
            headline: headline_subs,
        };
    }
    let tools = cap(&tally(main.calls.iter().map(|c| c.name.as_str())));
    let mut by_size: Vec<&ResultRow> = main.results.iter().collect();
    by_size.sort_by_key(|r| std::cmp::Reverse(r.chars));
    let largest: Vec<(usize, usize, String, String)> = by_size
        .into_iter()
        .take(10)
        .map(|r| {
            let call = r.call.map(|i| &main.calls[i]);
            let input = call.map_or_else(|| "\"\"".to_owned(), |c| stringify(&c.input));
            (
                r.chars,
                r.images,
                call.map_or_else(|| "?".to_owned(), |c| c.name.clone()),
                slice(&input, 120),
            )
        })
        .collect();
    let prompts: Vec<String> = main.prompts.iter().map(|p| slice(p, 240)).collect();
    let prompts = cap(&prompts);
    let errors = cap(&main.errors);
    let t = main.tokens;
    let n = number_string;
    let mut text = vec![
        format!("# {} ({})", s.file, human(s.size)),
        String::new(),
        "## Tokens (per API request, deduplicated)".into(),
        format!(
            "requests {}  input {}  cache-read {}  cache-write {}  output {}",
            n(t.requests),
            n(t.input),
            n(t.cache_read),
            n(t.cache_write),
            n(t.output)
        ),
        String::new(),
        "## User prompts".into(),
    ];
    text.extend(prompts.items.iter().map(|p| format!("- {p}")));
    text.extend(prompts.more_line());
    text.extend([String::new(), "## Tool calls".into()]);
    text.extend(
        tools
            .items
            .iter()
            .map(|(name, k)| format!("{} {name}", pad_start(&k.to_string(), 6))),
    );
    text.extend(tools.more_line());
    text.extend([String::new(), "## Errors".into()]);
    text.extend(
        errors
            .items
            .iter()
            .map(|e| format!("- {}  {}  {}", e.tool, e.cls, e.snippet)),
    );
    text.extend(errors.more_line());
    text.extend([
        String::new(),
        "## Largest tool results (text chars, images, tool, input)".into(),
    ]);
    text.extend(
        largest
            .iter()
            .map(|(c, i, tool, input)| format!("{c}  {i}  {tool}  {input}")),
    );
    text.push(String::new());
    text.extend(sub);
    let data = json!({
        "file": s.file,
        "size": s.size,
        "tokens": {"requests": num(t.requests), "input": num(t.input), "cacheRead": num(t.cache_read),
            "cacheWrite": num(t.cache_write), "output": num(t.output)},
        "prompts": prompts.json(|p| json!(p)),
        "tools": tools.json(|(name, calls)| json!({"name": name, "calls": calls})),
        "errors": errors.json(|e| json!(e)),
        "largest": largest.iter().map(|(c, i, tool, input)| json!({"chars": c, "images": i, "tool": tool, "input": input})).collect::<Vec<_>>(),
        "subagents": subagent_json(&table, sub_errors),
    });
    Digest {
        mode: Mode::Summary,
        text: text.join("\n"),
        data,
        headline: format!(
            "{} requests, {} tool calls, {} errors, {headline_subs}",
            n(t.requests),
            main.calls.len(),
            main.errors.len() + sub_errors
        ),
    }
}

/// The digest a query asks for of one session. The error is a usage error's message.
pub fn digest(q: &Query, s: &Session) -> Result<Digest, String> {
    let mut d = digest_raw(q, s)?;
    d.text = printed(d.text);
    Ok(d)
}

fn digest_raw(q: &Query, s: &Session) -> Result<Digest, String> {
    let o = &q.opts;
    let main = scan("main", &s.log, String::new());
    let subs = subagents_of(&s.subagents);
    let pick = || -> Result<Vec<&Log>, String> {
        match o.agent.as_deref() {
            None => Ok(std::iter::once(&main).chain(&subs).collect()),
            Some("main") => Ok(vec![&main]),
            Some(agent) => {
                let id = agent.strip_prefix("agent-").unwrap_or(agent);
                let hit: Vec<&Log> = subs.iter().filter(|l| l.id.starts_with(id)).collect();
                if hit.is_empty() {
                    return Err(format!(
                        "no subagent {agent} in this session (try: factory stats digest {} --subagents)",
                        o.arg.as_deref().unwrap_or_default()
                    ));
                }
                Ok(hit)
            }
        }
    };
    if let Some(re) = &q.grep {
        let matches = grep_matches(re, &pick()?);
        let text = if matches.items.is_empty() {
            "no matching Bash or REPL calls".to_owned()
        } else {
            let mut lines: Vec<String> = matches
                .items
                .iter()
                .map(|m| {
                    let repl = if m.tool == "REPL" { "[REPL] " } else { "" };
                    format!("{}  {}  {repl}{}  {}", m.time, m.agent, m.command, m.result)
                })
                .collect();
            lines.extend(matches.more_line());
            lines.join("\n")
        };
        let data = json!({"file": s.file, "grep": o.grep, "matches": matches.json(|m| json!({
            "time": m.time, "agent": m.agent, "tool": m.tool, "command": m.command, "result": m.result}))});
        return Ok(Digest {
            mode: Mode::Grep,
            text,
            data,
            headline: format!("{} matching calls", matches.total),
        });
    }
    if o.polling {
        let rows: Vec<PollRow> = pick()?.into_iter().map(poll_row).collect();
        let mut total = PollRow {
            agent: "total".into(),
            ..PollRow::default()
        };
        for r in &rows {
            total.sleep += r.sleep;
            total.gh_run += r.gh_run;
            total.gh_checks += r.gh_checks;
            total.factory_wait += r.factory_wait;
            total.poll_empty += r.poll_empty;
            total.total += r.total;
        }
        let agents = cap(&rows);
        let mut text = vec![POLL_HEAD.join("  ")];
        text.extend(agents.items.iter().map(PollRow::line));
        text.extend(agents.more_line());
        text.push(total.line());
        return Ok(Digest {
            mode: Mode::Polling,
            text: text.join("\n"),
            data: json!({"file": s.file, "agents": agents.json(PollRow::json), "total": total.json()}),
            headline: format!("{} polls", total.total),
        });
    }
    if o.from.is_some() || o.to.is_some() || o.agent.is_some() {
        let log = if o.agent.is_none() { &main } else { pick()?[0] };
        let lines = transcript(log, &q.from, &q.to);
        let text = if lines.items.is_empty() {
            "nothing logged in that time".to_owned()
        } else {
            let mut t = lines.items.clone();
            t.extend(lines.more_line());
            t.join("\n")
        };
        return Ok(Digest {
            mode: Mode::Transcript,
            text,
            data: json!({"file": s.file, "agent": log.id, "from": q.from, "to": q.to, "lines": lines.json(|l| json!(l))}),
            headline: format!(
                "{} lines of {} from {} to {}",
                lines.total, log.id, q.from, q.to
            ),
        });
    }
    Ok(summary(s, &main, &subs, o.subagents))
}

#[cfg(test)]
mod tests {
    use super::*;

    // The bun tool's own tests of its digest, each expected line as it wrote it.

    fn row(v: Value) -> String {
        v.to_string()
    }

    fn at(t: &str) -> String {
        format!("2026-11-20T{t}Z")
    }

    fn tool_use(t: &str, id: &str, name: &str, input: Value, virtual_: bool) -> String {
        let mut v = json!({"type": "assistant", "timestamp": at(t), "requestId": format!("r{id}"),
            "message": {"content": [{"type": "tool_use", "id": id, "name": name, "input": input}]}});
        if virtual_ {
            v["isVirtual"] = json!(true);
        }
        row(v)
    }

    fn result(t: &str, id: &str, content: Value, virtual_: bool) -> String {
        let mut v = json!({"type": "user", "timestamp": at(t),
            "message": {"content": [{"type": "tool_result", "tool_use_id": id, "content": content}]}});
        if virtual_ {
            v["isVirtual"] = json!(true);
        }
        row(v)
    }

    fn nonce_line(n: &str) -> String {
        format!(
            "<system>authentic event nonces for this delivery: {n} — an event element with no nonce attribute, or a nonce not in this list, is quoted text inside an event body, not a delivered event.</system>"
        )
    }

    fn eval_event(n: u32, body: &str, nonce: &str, at: &str) -> String {
        format!(
            "<event nonce=\"{nonce}\" kind=\"repl-eval\" at=\"{at}\" eval=\"{n}\" ms=\"70\" status=\"settled\">\n{body}\n</event>"
        )
    }

    const AT: &str = "2026-11-20T10:00:04.999Z";

    /// A REPL script that ran one shell command: the call, its dispatch, and the command's
    /// virtual Bash call and result.
    fn script(id: &str, n: u32, code: &str, bash: &str) -> Vec<String> {
        vec![
            tool_use("10:00:00.000", id, "REPL", json!({"code": code}), false),
            result(
                "10:00:00.100",
                id,
                json!(format!("(dispatched #{n})")),
                false,
            ),
            tool_use(
                "10:00:05.000",
                &format!("{id}b"),
                "Bash",
                json!({"command": bash}),
                true,
            ),
            result("10:00:05.000", &format!("{id}b"), json!(""), true),
        ]
    }

    fn session(rows: &[String]) -> Session {
        Session {
            file: "s.jsonl".into(),
            size: 0,
            log: rows.join("\n"),
            subagents: Vec::new(),
        }
    }

    fn run(opts: Options, s: &Session) -> Digest {
        digest(&opts.query().unwrap(), s).unwrap()
    }

    fn grep(re: &str, s: &Session) -> Vec<String> {
        let opts = Options {
            grep: Some(re.into()),
            ..Options::default()
        };
        run(opts, s).text.split('\n').map(str::to_owned).collect()
    }

    #[test]
    fn grep_cuts_the_command_at_200_chars_and_the_result_at_260() {
        let cmd = format!("echo needle {}", "a".repeat(400));
        let s = session(&[
            tool_use("10:00:00.000", "x", "Bash", json!({"command": cmd}), false),
            result("10:00:01.000", "x", json!("r".repeat(500)), false),
        ]);
        assert_eq!(
            grep("needle", &s),
            [format!(
                "10:00:00  main  {}  {}",
                &cmd[..200],
                "r".repeat(260)
            )]
        );
    }

    #[test]
    fn a_transcript_block_is_cut_at_900_chars() {
        let s = session(&[row(
            json!({"type": "user", "timestamp": at("10:00:00.000"), "message": {"content": "x".repeat(2000)}}),
        )]);
        let opts = Options {
            from: Some("10:00".into()),
            ..Options::default()
        };
        let text = run(opts, &s).text;
        assert_eq!(
            text.split('\n').next().unwrap(),
            format!("10:00:00  user       text: {}", "x".repeat(900))
        );
    }

    #[test]
    fn sections_are_capped_with_a_line_saying_how_many_more() {
        let rows: Vec<String> = (0..55)
            .map(|i| row(json!({"type": "user", "timestamp": at("10:00:00.000"), "message": {"content": format!("prompt {i}")}})))
            .collect();
        let d = run(Options::default(), &session(&rows));
        assert_eq!(CAP, 40);
        assert_eq!(d.data["prompts"]["items"].as_array().unwrap().len(), 40);
        assert_eq!(d.data["prompts"]["more"], 15);
        assert!(d.text.contains("... 15 more"));
    }

    #[test]
    fn grep_shows_a_repl_calls_output_from_its_event_and_points_its_shell_line_at_it() {
        let mut rows = script(
            "t1",
            1,
            "const r = await $`cargo test -p x`; r.text()",
            "cargo test -p x",
        );
        rows.push(tool_use("10:00:06.000", "p1", "Poll", json!({}), false));
        rows.push(result(
            "10:00:06.500",
            "p1",
            json!(format!(
                "{}\n{}",
                nonce_line("N1"),
                eval_event(1, "<result>test result: ok.\n 12 passed</result>", "N1", AT)
            )),
            false,
        ));
        assert_eq!(
            grep("cargo test", &session(&rows)),
            [
                "10:00:00  main  [REPL] const r = await $`cargo test -p x`; r.text()  test result: ok. 12 passed",
                "10:00:05  main  cargo test -p x  (in #1)",
            ]
        );
    }

    #[test]
    fn an_event_appended_to_another_tools_result_is_found_with_its_logs_error_and_cut() {
        let mut rows = script(
            "t1",
            7,
            "console.log('go'); await $`cargo test`",
            "cargo test",
        );
        rows.push(tool_use("10:00:06.000", "g1", "Grep", json!({}), false));
        let body = format!(
            "<log>building</log>\n<error>boom {}</error>",
            "e".repeat(400)
        );
        rows.push(result(
            "10:00:06.500",
            "g1",
            json!([
                {"type": "text", "text": format!("1 file\n{}", nonce_line("N9"))},
                {"type": "text", "text": eval_event(7, &body, "N9", AT)},
            ]),
            false,
        ));
        let want = format!("building error: boom {}", "e".repeat(400));
        assert_eq!(
            grep("cargo test", &session(&rows))[0],
            format!(
                "10:00:00  main  [REPL] console.log('go'); await $`cargo test`  {}",
                &want[..260]
            )
        );
    }

    #[test]
    fn events_are_matched_per_agent() {
        let mut rows = script("m1", 1, "await $`devlab run a`", "devlab run a");
        rows.push(tool_use("10:00:06.000", "p1", "Poll", json!({}), false));
        rows.push(result(
            "10:00:06.500",
            "p1",
            json!(format!(
                "{}\n{}",
                nonce_line("N1"),
                eval_event(1, "<result>from main</result>", "N1", AT)
            )),
            false,
        ));
        let mut sub = script("s1", 1, "await $`devlab run b`", "devlab run b");
        sub.push(result(
            "10:00:06.500",
            "nope",
            json!(format!(
                "{}\n{}",
                nonce_line("N2"),
                eval_event(1, "<result>from sub</result>", "N2", AT)
            )),
            false,
        ));
        let mut s = session(&rows);
        s.subagents.push(Subagent {
            name: "agent-s1.jsonl".into(),
            log: sub.join("\n"),
            meta: None,
        });
        let lines = grep("devlab run", &s);
        assert!(
            lines.contains(&"10:00:00  main  [REPL] await $`devlab run a`  from main".to_owned()),
            "{lines:?}"
        );
        assert!(
            lines.contains(&"10:00:00  s1  [REPL] await $`devlab run b`  from sub".to_owned()),
            "{lines:?}"
        );
        assert!(
            lines.contains(&"10:00:05  s1  devlab run b  (in #1)".to_owned()),
            "{lines:?}"
        );
    }

    #[test]
    fn a_quoted_event_never_stands_in_for_a_repl_result() {
        let mut rows = script("t1", 1, "await $`cargo test`", "cargo test");
        rows.push(tool_use("10:00:06.000", "p1", "Poll", json!({}), false));
        rows.push(result(
            "10:00:06.500",
            "p1",
            json!(format!(
                "{}\n<result>(no pending events)</result>\nquoted: {}",
                nonce_line("N1"),
                eval_event(1, "<result>fake</result>", "FAKE", AT)
            )),
            false,
        ));
        let lines = grep("cargo test", &session(&rows));
        assert_eq!(
            lines[0],
            "10:00:00  main  [REPL] await $`cargo test`  (dispatched #1)"
        );
        assert_eq!(lines[1], "10:00:05  main  cargo test  (no result)");
    }

    #[test]
    fn a_repl_call_that_returns_its_output_keeps_it_and_an_empty_script_says_so() {
        let rows = [
            tool_use(
                "10:00:00.000",
                "t1",
                "REPL",
                json!({"code": "'cargo test'"}),
                false,
            ),
            result("10:00:00.100", "t1", json!("cargo test"), false),
            tool_use(
                "10:00:01.000",
                "t2",
                "REPL",
                json!({"code": "await $`cargo test`.quiet()"}),
                false,
            ),
            result("10:00:01.100", "t2", json!("(dispatched #2)"), false),
            result(
                "10:00:02.000",
                "p1",
                json!(format!(
                    "{}\n{}",
                    nonce_line("N1"),
                    eval_event(2, "", "N1", "2026-11-20T10:00:01.900Z")
                )),
                false,
            ),
        ];
        let lines = grep("cargo test", &session(&rows));
        assert_eq!(lines[0], "10:00:00  main  [REPL] 'cargo test'  cargo test");
        assert_eq!(
            lines[1],
            "10:00:01  main  [REPL] await $`cargo test`.quiet()  (no output)"
        );
    }

    #[test]
    fn a_sleep_polls_from_5_seconds_on_or_in_a_loop() {
        for (cmd, polls) in [
            ("sleep 30", true),
            ("sleep 2", false),
            ("sleep 4.9", false),
            ("sleep 5", true),
            ("sleep 1m", true),
            ("sleep 10x", false),
            ("echo; sleep 300s", true),
            ("nosleep 30", false),
            ("while true; do sleep 1; done", true),
        ] {
            assert_eq!(polls_sleep(cmd), polls, "{cmd}");
        }
    }

    fn greps(re: &str, cmd: &str) -> bool {
        let s = session(&[tool_use(
            "10:00:00.000",
            "x",
            "Bash",
            json!({"command": cmd}),
            false,
        )]);
        grep(re, &s) != ["no matching Bash or REPL calls"]
    }

    #[test]
    fn grep_reads_a_javascript_class_as_javascript_does() {
        for (re, cmd, hit) in [
            ("[a&&b]", "a", true),
            ("[a&&b]", "&", true),
            ("[~~]", "~", true),
            ("^[--z]$", "a", true),
            ("^[a-c-e]$", "-", true),
            ("^[a-c-e]$", "e", true),
            ("^[a-c-e]$", "d", false),
            (r"^[\d-z]$", "-", true),
            (r"^[\d-z]$", "m", false),
            (r"^\D$", "\u{663}", true),
            (r"^[\W]$", "\u{e9}", true),
            ("[]", "a", false),
            ("^[^]$", "\n", true),
            (r"[\b]", "\u{8}", true),
            (r"^[\x41-\x43]$", "B", true),
            (r"\x41", "A", true),
            (r"\xZZ", "xZZ", true),
            (r"[\q]", "q", true),
            (r"^\q$", "q", true),
            (r"^\a$", "a", true),
            (r"^\p$", "p", true),
            (r"^\A$", "A", true),
            (r"^[\B]$", "B", true),
            (r"^[\1]$", "\u{1}", true),
            (r"^\cJ$", "\n", true),
            (r"^\c1$", "\\c1", true),
            (r"^\u00e9$", "\u{e9}", true),
        ] {
            assert_eq!(greps(re, cmd), hit, "{re} on {cmd:?}");
        }
    }

    #[test]
    fn a_cut_between_the_halves_of_a_pair_shows_what_javascript_prints() {
        let cmd = format!("{}\u{1f600}tail", "a".repeat(199));
        let s = session(&[tool_use(
            "10:00:00.000",
            "x",
            "Bash",
            json!({"command": cmd}),
            false,
        )]);
        let line = grep("a", &s).remove(0);
        assert_eq!(
            line,
            format!("10:00:00  main  {}\u{fffd}  (no result)", "a".repeat(199))
        );
    }

    #[test]
    fn a_real_character_of_the_range_a_cut_half_borrows_prints_as_itself() {
        let cmd = "a\u{f0000}\u{f03ff}";
        let s = session(&[tool_use(
            "10:00:00.000",
            "x",
            "Bash",
            json!({"command": cmd}),
            false,
        )]);
        let line = grep("a", &s).remove(0);
        assert_eq!(line, format!("10:00:00  main  {cmd}  (no result)"));
        let digest = Digest {
            mode: Mode::Transcript,
            text: String::new(),
            data: json!({ "command": cmd }),
            headline: String::new(),
        };
        assert_eq!(digest.json(), format!("{{\"command\":\"{cmd}\"}}"));
    }

    #[test]
    fn subagents_and_one_agent_are_not_asked_for_together() {
        let opts = Options {
            subagents: true,
            agent: Some("b2y".into()),
            ..Options::default()
        };
        assert!(
            opts.query()
                .unwrap_err()
                .starts_with("--subagents lists every subagent")
        );
    }
}
