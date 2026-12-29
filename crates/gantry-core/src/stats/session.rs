//! Claude Code session logs (`~/.claude/projects/<slug>/<id>.jsonl`, subagents under
//! `<id>/subagents/`) digested into one row per session, its tool counts and its classified
//! errors, as factory-stats' `sessions.ts` digests them.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;
use serde_json::{Map, Value};

use super::classify::{Context, Kind, Verdict, classify, js_regex, snippet};
use super::js;
use super::prices::Usage;
use crate::trial::Ticket;

/// One row of the metrics store's `sessions` table.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SessionRow {
    pub id: String,
    pub parent: Option<String>,
    pub file: String,
    pub size: i64,
    pub mtime: i64,
    /// attended, lead, headless, subagent, codex or agy.
    pub kind: String,
    pub repo: Option<String>,
    pub cwd: Option<String>,
    pub branch: Option<String>,
    pub cc_version: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub harness: Option<String>,
    pub started: Option<i64>,
    pub ended: Option<i64>,
    pub requests: i64,
    pub input: i64,
    pub cache_read: i64,
    pub cache_write: i64,
    pub output: i64,
    pub prompts: i64,
    pub interrupts: i64,
    pub rejections: i64,
    pub compactions: i64,
    pub tool_calls: i64,
    pub turn_ms: i64,
    /// A JSON array of the skills the session ran, sorted.
    pub skills: String,
    /// A subagent's type (implementer, merger, Explore, …) from its .meta.json; None for
    /// top-level sessions.
    pub agent: Option<String>,
    /// The ticket a builder's brief names on its `Trial key:` line, as `owner/repo#12`.
    pub ticket: Option<String>,
    /// A JSON array of the review reports this session ran a review for.
    pub reviews: String,
    /// A JSON array of the session's [`Usage`], by model and prompt length; None for a review
    /// that ran outside Claude Code.
    pub usage: Option<String>,
}

/// A tool's calls and errors in one session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ToolCount {
    pub calls: i64,
    pub errors: i64,
}

/// One classified error.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ToolError {
    pub ts: Option<i64>,
    pub tool: String,
    pub cls: String,
    pub kind: &'static str,
    pub snippet: String,
}

/// A session's row, its tools in the order they first showed, and its errors.
#[derive(Clone, Debug, PartialEq)]
pub struct Parsed {
    pub row: SessionRow,
    pub tools: Vec<(String, ToolCount)>,
    pub errors: Vec<ToolError>,
}

impl Parsed {
    pub(crate) fn tool(&mut self, name: &str) -> &mut ToolCount {
        js::slot(&mut self.tools, name)
    }

    pub(crate) fn error(&mut self, ts: Option<i64>, tool: &str, cls: &str, kind: Kind, text: &str) {
        self.errors.push(ToolError {
            ts,
            tool: tool.to_owned(),
            cls: cls.to_owned(),
            kind: kind.as_str(),
            snippet: snippet(text, 140),
        });
    }
}

/// What the collector knows of a log before it reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionMeta {
    pub id: String,
    pub parent: Option<String>,
    pub file: String,
    pub size: i64,
    pub mtime: i64,
}

impl SessionRow {
    /// A row with nothing read into it yet.
    pub fn empty(id: &str, file: &str, size: i64, mtime: i64, kind: &str) -> SessionRow {
        SessionRow {
            id: id.to_owned(),
            parent: None,
            file: file.to_owned(),
            size,
            mtime,
            kind: kind.to_owned(),
            repo: None,
            cwd: None,
            branch: None,
            cc_version: None,
            model: None,
            effort: None,
            harness: None,
            started: None,
            ended: None,
            requests: 0,
            input: 0,
            cache_read: 0,
            cache_write: 0,
            output: 0,
            prompts: 0,
            interrupts: 0,
            rejections: 0,
            compactions: 0,
            tool_calls: 0,
            turn_ms: 0,
            skills: "[]".to_owned(),
            agent: None,
            ticket: None,
            reviews: "[]".to_owned(),
            usage: None,
        }
    }
}

pub(super) const REPL_ERROR_ID: &str = "repl-error-";
/// The id prefix of a tool call that a REPL script made itself.
const NESTED_ID: &str = "repl_";
/// How close (ms) a stop must be to a failure for the stop to have caused it.
const STOP_WINDOW_MS: i64 = 2000;
/// Slash commands that are no skill.
pub(super) const NOT_SKILLS: [&str; 7] = [
    "clear", "model", "effort", "exit", "compact", "context", "resume",
];

/// review.sh's output names its reviewer, then the report on a line of its own (in a REPL
/// result the newline shows escaped); before 34609d8 it printed "<report> (reviewer: <name>)".
/// `gantry wait review` prints "review <label>: <verdict> (<counts>) → <report>".
static REVIEW_RAN: LazyLock<Regex> = LazyLock::new(|| {
    let path = r#"([^\s'"\`\\]+\/reviews\/[^\s'"\`\\]+\.md)"#;
    let source = format!(
        r"reviewer: [\w-]+(?:\s|\\n)+report: {path}|{path} \(reviewer: [\w-]+\)|review [\w./-]+-r\d+: [\w-]+ (?:\([^)\n]*\) )?→ {path}"
    );
    js_regex(&source, "g")
});
pub(super) static REPL_EVENT: LazyLock<Regex> =
    LazyLock::new(|| js_regex(r"<event\b([^>]*)>([\s\S]*?)<\/event>", "g"));
pub(super) static REPL_EVAL: LazyLock<Regex> =
    LazyLock::new(|| js_regex(r#"kind="repl-eval""#, ""));
pub(super) static EVAL_ID: LazyLock<Regex> = LazyLock::new(|| js_regex(r#"eval="(\d+)""#, ""));
static ERROR: LazyLock<Regex> = LazyLock::new(|| js_regex(r"<error>([\s\S]*?)(<\/error>|$)", ""));
static AT: LazyLock<Regex> = LazyLock::new(|| js_regex(r#"\bat="([^"]*)""#, ""));
pub(super) static COMMAND_NAME: LazyLock<Regex> =
    LazyLock::new(|| js_regex(r"<command-name>\/?([\w:-]+)<\/command-name>", ""));
static ABORT: LazyLock<Regex> = LazyLock::new(|| js_regex(r"\.abort\(\)", ""));
static EXIT_1: LazyLock<Regex> = LazyLock::new(|| js_regex(r"exit code 1\b", "i"));
static WORKTREE: LazyLock<Regex> = LazyLock::new(|| js_regex(r"\/worktrees?\/", ""));

#[derive(Clone, Copy, PartialEq, Eq)]
enum Via {
    Direct,
    Companion,
    Event,
    Nested,
}

struct Failed {
    name: String,
    ts: Option<i64>,
    ms: Option<i64>,
    msg: String,
    input: Option<Value>,
    via: Via,
}

pub(super) fn content(record: &Value) -> &[Value] {
    record
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// Whether Claude Code wrote a message itself, as it logs each tool call a REPL script makes: no
/// API request, though it carries a usage block of zeros.
pub(super) fn is_synthetic(message: &Value) -> bool {
    js::text(message, "model") == Some("<synthetic>")
}

/// A JavaScript Map key for a JSON value: what `String(value)` tells apart.
fn key(value: Option<&Value>) -> String {
    match value {
        None => "\u{0}undefined".to_owned(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => format!("\u{0}{other}"),
    }
}

fn starts_with(value: Option<&Value>, prefix: &str) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|s| s.starts_with(prefix))
}

/// `textOf`: a result's text, its blocks' texts joined by newlines.
pub(super) fn text_of(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .map(|b| js::text(b, "text").unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// A token count, 0 for none.
fn tokens(value: Option<&Value>) -> i64 {
    let n = js::count(value);
    if n.is_finite() { n as i64 } else { 0 }
}

/// One request's tokens as they are priced. A log that doesn't split its cache writes by
/// lifetime has 5-minute ones.
fn usage_of(model: Option<&str>, usage: &Value) -> Usage {
    let cache_write_1h = tokens(
        usage
            .get("cache_creation")
            .and_then(|c| c.get("ephemeral_1h_input_tokens")),
    );
    Usage {
        model: model.unwrap_or_default().to_owned(),
        long: false,
        input: tokens(usage.get("input_tokens")),
        cache_read: tokens(usage.get("cache_read_input_tokens")),
        cache_write_5m: (tokens(usage.get("cache_creation_input_tokens")) - cache_write_1h).max(0),
        cache_write_1h,
        output: tokens(usage.get("output_tokens")),
    }
}

fn first_string(slot: &mut Option<String>, value: Option<&Value>) {
    if slot.is_none() {
        *slot = value.and_then(Value::as_str).map(str::to_owned);
    }
}

fn near(a: Option<i64>, b: Option<i64>) -> bool {
    matches!((a, b), (Some(a), Some(b)) if (a - b).abs() <= STOP_WINDOW_MS)
}

/// Whether a failure is the read that a REPL script's own `file(…).exists()` makes: one line from
/// line 0, where a read of the file's text gives no lines or counts them from 1.
fn is_exists_probe(f: &Failed) -> bool {
    let number = |key| f.input.as_ref()?.get(key)?.as_i64();
    f.via == Via::Nested
        && f.name == "Read"
        && number("offset") == Some(0)
        && number("limit") == Some(1)
}

/// Digests one session log, line by line, so a log of tens of megabytes need not be held whole.
pub fn parse_session<L: AsRef<str>>(
    lines: impl IntoIterator<Item = L>,
    meta: &SessionMeta,
) -> Parsed {
    let kind = if meta.parent.is_some() {
        "subagent"
    } else {
        "attended"
    };
    let mut row = SessionRow::empty(&meta.id, &meta.file, meta.size, meta.mtime, kind);
    row.parent.clone_from(&meta.parent);
    let mut parsed = Parsed {
        row,
        tools: Vec::new(),
        errors: Vec::new(),
    };
    let mut calls: HashMap<String, (String, Option<Value>)> = HashMap::new();
    let mut requests: HashSet<String> = HashSet::new();
    let mut evals: HashSet<String> = HashSet::new();
    let mut skills: BTreeSet<String> = BTreeSet::new();
    let mut reviews: Vec<String> = Vec::new();
    let mut usage: Vec<Usage> = Vec::new();
    let mut entrypoint: Option<String> = None;
    let mut briefed = meta.parent.is_none();
    // Failures are classed after the whole log is read: the signal that the session stopped a
    // call itself can come just before or just after it.
    let mut failed: Vec<Failed> = Vec::new();
    let mut stops: Vec<i64> = Vec::new();
    // A script's nested calls are written together when it settles: one unbroken run of
    // records with one timestamp. A guard that refuses a script's calls refuses them one by
    // one, and the run tells one mistake: its first refusal is kept, the rest are dropped.
    let mut batch = 0u64;
    let mut refused_in: Option<(u64, Option<i64>)> = None;

    for line in lines {
        let line = line.as_ref();
        if line.is_empty() {
            continue;
        }
        let Ok(mut e) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if !e.is_object() {
            continue;
        }
        let ms = match e.get("timestamp") {
            Some(Value::String(s)) if !s.is_empty() => js::date_ms(s),
            _ => None,
        };
        let ts = ms.map(js::seconds);
        let row = &mut parsed.row;
        if let Some(ts) = ts {
            row.started = Some(row.started.map_or(ts, |s| s.min(ts)));
            row.ended = Some(row.ended.map_or(ts, |s| s.max(ts)));
        }
        first_string(&mut row.cwd, e.get("cwd"));
        first_string(&mut row.branch, e.get("gitBranch"));
        first_string(&mut row.cc_version, e.get("version"));
        first_string(&mut entrypoint, e.get("entrypoint"));
        let kind = js::text(&e, "type");
        // Any user or assistant record that is not a script's nested call ends the run of one
        // script's nested calls.
        if matches!(kind, Some("user" | "assistant")) {
            let blocks: Vec<&Value> = content(&e)
                .iter()
                .filter(|b| matches!(js::text(b, "type"), Some("tool_use" | "tool_result")))
                .collect();
            let nested = |b: &&Value| {
                let id = match b.get("id") {
                    None | Some(Value::Null) => b.get("tool_use_id"),
                    id => id,
                };
                starts_with(id, NESTED_ID)
            };
            if blocks.is_empty() || !blocks.iter().all(nested) {
                batch += 1;
            }
        }
        match kind {
            Some("assistant") => {
                let empty = Value::Object(Map::new());
                let m = e.get("message").filter(|m| !m.is_null()).unwrap_or(&empty);
                let synthetic = is_synthetic(m);
                if js::truthy(m.get("model")) && !synthetic {
                    row.model = m.get("model").and_then(Value::as_str).map(str::to_owned);
                }
                first_string(&mut row.effort, e.get("effort"));
                let rid = match e.get("requestId") {
                    None | Some(Value::Null) => m.get("id"),
                    rid => rid,
                };
                if !synthetic
                    && js::truthy(m.get("usage"))
                    && js::truthy(rid)
                    && requests.insert(key(rid))
                {
                    let request = usage_of(js::text(m, "model"), &m["usage"]);
                    row.requests += 1;
                    row.input += request.input;
                    row.cache_read += request.cache_read;
                    row.cache_write += request.cache_write_5m + request.cache_write_1h;
                    row.output += request.output;
                    request.add_to(&mut usage);
                }
                // Each call's input is moved out of the line, not copied: a Write's holds a file.
                for c in e
                    .get_mut("message")
                    .and_then(|m| m.get_mut("content"))
                    .and_then(Value::as_array_mut)
                    .map_or(&mut [][..], Vec::as_mut_slice)
                {
                    if js::text(c, "type") != Some("tool_use") {
                        continue;
                    }
                    let name = c
                        .get("name")
                        .map_or_else(|| "undefined".to_owned(), js::show);
                    parsed.row.tool_calls += 1;
                    parsed.tool(&name).calls += 1;
                    let input = c.get("input");
                    if name == "Skill"
                        && let Some(skill) =
                            input.and_then(|i| i.get("skill")).and_then(Value::as_str)
                    {
                        skills.insert(skill.to_owned());
                    }
                    let code = input
                        .and_then(|i| i.get("code"))
                        .map_or_else(String::new, |c| {
                            if c.is_null() {
                                String::new()
                            } else {
                                js::show(c)
                            }
                        });
                    if name == "REPL" && ABORT.is_match(&code) {
                        stops.extend(ms);
                    }
                    let id = key(c.get("id"));
                    calls.insert(id, (name, c.get_mut("input").map(Value::take)));
                }
            }
            Some("user") => {
                let c = e.get("message").and_then(|m| m.get("content"));
                if !briefed {
                    briefed = true;
                    row.ticket = trial_key(&text_of(c));
                }
                let quiet = js::truthy(e.get("isSidechain")) || js::truthy(e.get("isMeta"));
                if let Some(Value::String(s)) = c {
                    prompt(s, quiet, ms, &mut parsed.row, &mut stops, &mut skills);
                }
                for b in c.and_then(Value::as_array).map_or(&[][..], Vec::as_slice) {
                    if js::text(b, "type") == Some("text")
                        && let Some(text) = js::text(b, "text")
                    {
                        prompt(text, quiet, ms, &mut parsed.row, &mut stops, &mut skills);
                    }
                    if js::text(b, "type") != Some("tool_result") {
                        continue;
                    }
                    let call = calls.get(&key(b.get("tool_use_id")));
                    let body = text_of(b.get("content"));
                    if body.contains("left running was stopped") {
                        stops.extend(ms);
                    }
                    if body.contains("reviewer: ") || body.contains(" → ") {
                        for m in REVIEW_RAN.captures_iter(&body) {
                            if let Some(path) = m.get(1).or_else(|| m.get(2)).or_else(|| m.get(3))
                                && !reviews.iter().any(|r| r == path.as_str())
                            {
                                reviews.push(path.as_str().to_owned());
                            }
                        }
                    }
                    // A failed script is also logged as a virtual result of its own, id
                    // "repl-error-<uuid>", that no tool call made. When the repl-eval event below
                    // tells the same failure, that one is dropped (see after the loop).
                    let companion = starts_with(b.get("tool_use_id"), REPL_ERROR_ID);
                    // A call a REPL script made has an id "repl_<uuid>": its failure is the cause
                    // of the script's own.
                    let nested = !companion && starts_with(b.get("tool_use_id"), NESTED_ID);
                    if b.get("is_error") == Some(&Value::Bool(true)) {
                        let via = if companion {
                            Via::Companion
                        } else if nested {
                            Via::Nested
                        } else {
                            Via::Direct
                        };
                        let name = if companion {
                            "REPL".to_owned()
                        } else {
                            call.map_or_else(|| "?".to_owned(), |(n, _)| n.clone())
                        };
                        let input = call.and_then(|(_, i)| i.clone());
                        fail(
                            &mut parsed,
                            &mut failed,
                            &mut refused_in,
                            batch,
                            Failed {
                                name,
                                ts,
                                ms,
                                msg: body.clone(),
                                input,
                                via,
                            },
                        );
                    }
                    // Code mode: a REPL script's failure arrives as a repl-eval event with an
                    // <error>, not as is_error.
                    if body.contains("repl-eval") {
                        for m in REPL_EVENT.captures_iter(&body) {
                            let (attrs, inner) = (
                                m.get(1).map_or("", |x| x.as_str()),
                                m.get(2).map_or("", |x| x.as_str()),
                            );
                            if !REPL_EVAL.is_match(attrs) || !inner.contains("<error>") {
                                continue;
                            }
                            let id = EVAL_ID.captures(attrs).and_then(|c| c.get(1)).map_or_else(
                                || evals.len().to_string(),
                                |id| id.as_str().to_owned(),
                            );
                            if !evals.insert(id) {
                                continue;
                            }
                            let msg = ERROR
                                .captures(inner)
                                .and_then(|c| c.get(1))
                                .map_or(inner, |x| x.as_str());
                            // The event's own time: a Poll that collects it later logs it later
                            // than it happened.
                            let at = AT
                                .captures(attrs)
                                .and_then(|c| c.get(1))
                                .and_then(|a| js::date_ms(a.as_str()));
                            let failure = Failed {
                                name: "REPL".to_owned(),
                                ts,
                                ms: at.or(ms),
                                msg: msg.to_owned(),
                                input: None,
                                via: Via::Event,
                            };
                            fail(&mut parsed, &mut failed, &mut refused_in, batch, failure);
                        }
                    }
                }
            }
            Some("system") => {
                if js::text(&e, "subtype") == Some("turn_duration") {
                    let n = js::number(e.get("durationMs").unwrap_or(&Value::Null));
                    if n.is_finite() && e.get("durationMs").is_some() {
                        row.turn_ms += n as i64;
                    }
                }
                if js::text(&e, "subtype") == Some("compact_boundary") {
                    row.compactions += 1;
                }
            }
            _ => {}
        }
    }

    // One failed script, one failure: a companion is dropped when a repl-eval error event lands
    // beside it, and each event answers for one companion at most.
    let mut dupes = vec![false; failed.len()];
    let mut events: Vec<usize> = (0..failed.len())
        .filter(|&i| failed[i].via == Via::Event)
        .collect();
    for c in (0..failed.len()).filter(|&i| failed[i].via == Via::Companion) {
        if let Some(at) = events
            .iter()
            .position(|&e| near(failed[e].ms, failed[c].ms))
        {
            events.remove(at);
            dupes[c] = true;
        }
    }
    let verdicts: Vec<Verdict> = failed
        .iter()
        .map(|f| {
            let ctx = Context {
                stopped: f.ms.is_some() && stops.iter().any(|&s| near(Some(s), f.ms)),
                exists_probe: is_exists_probe(f),
            };
            classify(&f.msg, f.input.as_ref(), ctx)
        })
        .collect();
    // A script that threw because a call it made failed is told by that call's own failure
    // too; the call's is the one kept. Each nested failure answers for one script failure. An
    // `exists()` that found no file threw nothing, and a command's "no" only its exit code.
    let explains = |cause: usize, script: usize| match verdicts[cause].cls {
        "exists-probe" => false,
        "answered-no" => EXIT_1.is_match(&failed[script].msg),
        _ => true,
    };
    let mut causes: Vec<usize> = (0..failed.len())
        .filter(|&i| failed[i].via == Via::Nested)
        .collect();
    let scripts: Vec<usize> = (0..failed.len())
        .filter(|&i| matches!(failed[i].via, Via::Event | Via::Companion) && !dupes[i])
        .collect();
    for s in scripts {
        if let Some(at) = causes
            .iter()
            .position(|&c| near(failed[c].ms, failed[s].ms) && explains(c, s))
        {
            causes.remove(at);
            dupes[s] = true;
        }
    }
    for (f, _) in failed.iter().zip(&dupes).filter(|(_, d)| **d) {
        parsed.tool(&f.name).errors -= 1;
    }
    for ((f, v), _) in failed
        .iter()
        .zip(&verdicts)
        .zip(&dupes)
        .filter(|(_, d)| !**d)
    {
        if v.cls == "user-rejected" {
            parsed.row.rejections += 1;
        }
        parsed.error(f.ts, &f.name, v.cls, v.kind, &f.msg);
    }

    let row = &mut parsed.row;
    if meta.parent.is_none() {
        if entrypoint
            .as_deref()
            .is_some_and(|e| !e.is_empty() && e != "cli")
        {
            row.kind = "headless".to_owned();
        } else if row.branch.as_deref().unwrap_or("").starts_with("factory/")
            || WORKTREE.is_match(row.cwd.as_deref().unwrap_or(""))
        {
            row.kind = "lead".to_owned();
        }
    }
    row.skills = serde_json::to_string(&skills).unwrap_or_else(|_| "[]".to_owned());
    row.reviews = serde_json::to_string(&reviews).unwrap_or_else(|_| "[]".to_owned());
    row.usage = serde_json::to_string(&usage).ok();
    parsed
}

/// The ticket a subagent's `brief` names for its trial.
fn trial_key(brief: &str) -> Option<String> {
    let named = brief
        .lines()
        .find_map(|line| line.strip_prefix("Trial key:"))?;
    Ticket::parse(named.trim()).ok().map(|ticket| ticket.key)
}

/// A user's text: a prompt, a slash command, an interrupt, or nothing the session counts.
fn prompt(
    s: &str,
    quiet: bool,
    ms: Option<i64>,
    row: &mut SessionRow,
    stops: &mut Vec<i64>,
    skills: &mut BTreeSet<String>,
) {
    let prompt = prompt_of(js::trim(s));
    if prompt == Prompt::Interrupt {
        stops.extend(ms);
    }
    if quiet {
        return;
    }
    match prompt {
        Prompt::Interrupt => row.interrupts += 1,
        Prompt::Command(name) => {
            if !NOT_SKILLS.contains(&name) {
                skills.insert(name.to_owned());
            }
            row.prompts += 1;
        }
        Prompt::Typed => row.prompts += 1,
        Prompt::Harness => {}
    }
}

/// What a user's text is, by its start.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Prompt<'a> {
    Interrupt,
    /// A slash command, by its name.
    Command(&'a str),
    Typed,
    /// Empty, or text the harness wrote.
    Harness,
}

/// Reads a user's trimmed text.
pub(super) fn prompt_of(s: &str) -> Prompt<'_> {
    if s.starts_with("[Request interrupted by user") {
        Prompt::Interrupt
    } else if let Some(name) = COMMAND_NAME.captures(s).and_then(|m| m.get(1)) {
        Prompt::Command(name.as_str())
    } else if s.is_empty() || s.starts_with('<') || s.starts_with("Base directory for this skill") {
        Prompt::Harness
    } else {
        Prompt::Typed
    }
}

fn fail(
    parsed: &mut Parsed,
    failed: &mut Vec<Failed>,
    refused_in: &mut Option<(u64, Option<i64>)>,
    batch: u64,
    f: Failed,
) {
    if f.via == Via::Nested && f.msg.starts_with("Permission denied for ") {
        let key = (batch, f.ms);
        if *refused_in == Some(key) {
            return;
        }
        *refused_in = Some(key);
    }
    parsed.tool(&f.name).errors += 1;
    failed.push(f);
}
