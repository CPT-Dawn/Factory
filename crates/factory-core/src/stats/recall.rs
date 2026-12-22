//! A search over one session log, a line at a time, for what a compaction's summary dropped:
//! what the agent said, what it ran, what came back and what the person typed (`factory recall`
//! and `factory hook after-compact`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::LazyLock;

use regex::{Regex, RegexBuilder};
use serde_json::Value;

use super::classify::js_regex;
use super::js;
use super::session::{
    COMMAND_NAME, EVAL_ID, NOT_SKILLS, Prompt, REPL_ERROR_ID, REPL_EVAL, REPL_EVENT, content,
    prompt_of, text_of,
};

/// A command that runs `factory recall`, as a shell line or a REPL script has it: its hits quote
/// the log, so the call and its result are no hits themselves.
static RECALL: LazyLock<Regex> = LazyLock::new(|| {
    js_regex(
        "(?:^|[;&|\\n]|\\$`|\\$\\(\\s*[\"'`]?|command:\\s*[\"'`])\\s*(?:[\\w./~$-]*/)?factory\\s+(?:--json\\s+)?recall\\b",
        "",
    )
});
static REMINDER: LazyLock<Regex> =
    LazyLock::new(|| js_regex(r"<system-reminder>[\s\S]*?<\/system-reminder>", "g"));
static ARGS: LazyLock<Regex> =
    LazyLock::new(|| js_regex(r"<command-args>([\s\S]*?)<\/command-args>", ""));
static TOOL_USE_ID: LazyLock<Regex> =
    LazyLock::new(|| js_regex(r"<tool-use-id>([^<]*)<\/tool-use-id>", ""));

/// What `factory hook after-compact` may print: Claude Code cuts a hook's output at 10,000.
const HOOK_LIMIT: usize = 9000;
/// What an older message keeps of its text when not all fit whole.
const CUT: usize = 500;
const HOOK_HEADER: &str = "The compaction's summary may be older than the owner's messages below, which are word for word.";
const HOOK_FOOTER: &str = "Everything else is in the session's log: run factory recall '<regex>' before you state a number, a name or a result from before this point.";

/// One message, call or result that matched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    /// The log's line, from 1.
    pub line: usize,
    pub ms: Option<i64>,
    /// `said`, `ran "…"`, `result of "…"` or `owner`.
    pub who: String,
    /// The match with its surroundings on one line, or an owner message whole.
    pub text: String,
}

/// What a search found.
#[derive(Debug)]
pub struct Found {
    pub total: usize,
    /// Newest first; the owner's messages alone, oldest first.
    pub hits: Vec<Hit>,
}

/// A tool call, as its results are labelled.
#[derive(Clone)]
struct Call {
    label: String,
    recall: bool,
}

/// A search fed a log's lines in order.
pub struct Recall {
    pattern: Option<Regex>,
    around: usize,
    owner_only: bool,
    limit: Option<usize>,
    line: usize,
    total: usize,
    hits: VecDeque<Hit>,
    calls: HashMap<String, Call>,
    /// The call that dispatched each REPL script, by its number.
    scripts: HashMap<String, Call>,
    seen: HashSet<u64>,
}

impl Recall {
    /// A search for `pattern` without regard to case, keeping the newest `limit` hits; with
    /// `owner_only`, over the person's messages, each whole. Err says why the pattern is no regex.
    pub fn new(
        pattern: Option<&str>,
        around: usize,
        owner_only: bool,
        limit: Option<usize>,
    ) -> Result<Recall, String> {
        let pattern = pattern
            .map(|p| RegexBuilder::new(p).case_insensitive(true).build())
            .transpose()
            .map_err(|e| {
                let said = e.to_string();
                let why = said.lines().last().unwrap_or_default();
                why.trim_start_matches("error: ").to_owned()
            })?;
        Ok(Recall {
            pattern,
            around,
            owner_only,
            limit,
            line: 0,
            total: 0,
            hits: VecDeque::new(),
            calls: HashMap::new(),
            scripts: HashMap::new(),
            seen: HashSet::new(),
        })
    }

    /// Reads the next line of the log.
    pub fn feed(&mut self, line: &str) {
        self.line += 1;
        let Ok(e) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let ms = js::text(&e, "timestamp").and_then(js::date_ms);
        match js::text(&e, "type") {
            Some("assistant") => self.assistant(&e, ms),
            Some("user") if !js::truthy(e.get("isCompactSummary")) => self.user(&e, ms),
            Some("attachment") => self.attachment(&e, ms),
            _ => {}
        }
    }

    pub fn finish(self) -> Found {
        let mut hits: Vec<Hit> = self.hits.into();
        if !self.owner_only {
            hits.reverse();
        }
        Found {
            total: self.total,
            hits,
        }
    }

    fn assistant(&mut self, e: &Value, ms: Option<i64>) {
        for block in content(e) {
            match js::text(block, "type") {
                Some("text") => {
                    let text = js::text(block, "text").unwrap_or_default();
                    self.hit(("said", ms, text), ms, "said", text);
                }
                Some("tool_use") => {
                    let id = js::text(block, "id").unwrap_or_default();
                    let input = block.get("input").unwrap_or(&Value::Null);
                    let label = js::text(input, "description")
                        .or_else(|| js::text(block, "name"))
                        .unwrap_or("?")
                        .to_owned();
                    let recall = ["command", "code"]
                        .iter()
                        .any(|key| js::text(input, key).is_some_and(|c| RECALL.is_match(c)));
                    let call = Call { label, recall };
                    if !recall {
                        let mut text = Vec::new();
                        leaves(input, &mut text);
                        let who = format!("ran \"{}\"", call.label);
                        self.hit(("ran", id), ms, &who, &text.join("\n"));
                    }
                    self.calls.insert(id.to_owned(), call);
                }
                _ => {}
            }
        }
    }

    fn user(&mut self, e: &Value, ms: Option<i64>) {
        let message = e.get("message").and_then(|m| m.get("content"));
        let mut typed = message
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        for block in content(e) {
            match js::text(block, "type") {
                Some("text") => {
                    typed.push_str(js::text(block, "text").unwrap_or_default());
                    typed.push('\n');
                }
                Some("tool_result") => {
                    let id = js::text(block, "tool_use_id").unwrap_or_default();
                    // A failed script's virtual copy of its own error.
                    if id.starts_with(REPL_ERROR_ID) {
                        continue;
                    }
                    let call = self.calls.get(id).cloned();
                    let body = text_of(block.get("content"));
                    if let Some(script) = body
                        .strip_prefix("(dispatched #")
                        .and_then(|rest| rest.split_once(')'))
                        && let Some(call) = &call
                    {
                        self.scripts.insert(script.0.to_owned(), call.clone());
                    }
                    self.result(id, call.as_ref(), &body, ms);
                }
                _ => {}
            }
        }
        if typed.starts_with("<task-notification>") {
            self.notification(&typed, ms);
            return;
        }
        if js::truthy(e.get("isMeta")) || js::truthy(e.get("isSidechain")) {
            return;
        }
        match e.get("origin").and_then(|o| js::text(o, "kind")) {
            Some("human") => self.owner(&typed, true, ms),
            Some(_) => {}
            None => self.owner(&typed, false, ms),
        }
    }

    fn attachment(&mut self, e: &Value, ms: Option<i64>) {
        let Some(attachment) = e.get("attachment") else {
            return;
        };
        match js::text(attachment, "type") {
            Some("queued_command") => {
                let prompt = text_of(attachment.get("prompt"));
                let origin = attachment.get("origin").and_then(|o| js::text(o, "kind"));
                match js::text(attachment, "commandMode") {
                    Some("task-notification") => self.notification(&prompt, ms),
                    Some("prompt")
                        if matches!(origin, None | Some("human"))
                            && !js::truthy(attachment.get("isMeta")) =>
                    {
                        self.owner(&prompt, true, ms);
                    }
                    _ => {}
                }
            }
            // Events that woke the session by themselves, with no Poll to return them.
            Some("poll_events") => {
                let envelopes = attachment.get("envelopes").and_then(Value::as_array);
                for envelope in envelopes.into_iter().flatten().filter_map(Value::as_str) {
                    self.result("", None, envelope, ms);
                }
            }
            _ => {}
        }
    }

    /// A background agent's report, which comes back as a notice rather than as its call's result.
    fn notification(&mut self, text: &str, ms: Option<i64>) {
        let label = TOOL_USE_ID
            .captures(text)
            .and_then(|c| self.calls.get(&c[1]))
            .map_or("task notification", |call| &call.label);
        let who = format!("result of \"{label}\"");
        self.hit(("notification", text), ms, &who, text);
    }

    /// A call's result, or events delivered on their own (`call` None). Each event of a script
    /// dispatched earlier is that script's result; the rest is the call's.
    fn result(&mut self, id: &str, call: Option<&Call>, body: &str, ms: Option<i64>) {
        if call.is_some_and(|c| c.recall) {
            return;
        }
        let mut rest = String::new();
        let mut copied = 0;
        if body.contains("<event") {
            for event in REPL_EVENT.captures_iter(body) {
                let (Some(whole), attrs, inner) = (event.get(0), &event[1], &event[2]) else {
                    continue;
                };
                let script = EVAL_ID
                    .captures(attrs)
                    .filter(|_| REPL_EVAL.is_match(attrs))
                    .and_then(|c| self.scripts.get(&c[1]))
                    .cloned();
                let Some(script) = script else {
                    continue;
                };
                rest.push_str(&body[copied..whole.start()]);
                copied = whole.end();
                if !script.recall {
                    let who = format!("result of \"{}\"", script.label);
                    self.hit(("event", whole.as_str()), ms, &who, &unescape(inner.trim()));
                }
            }
        }
        rest.push_str(&body[copied..]);
        let label = call.map_or("Poll", |c| &c.label);
        let who = format!("result of \"{label}\"");
        self.hit(("result", id, &rest), ms, &who, &rest);
    }

    /// A message the person typed. `certain` says the log names them as its writer; else the
    /// text must look like no harness's.
    fn owner(&mut self, text: &str, certain: bool, ms: Option<i64>) {
        let text = REMINDER.replace_all(text, "");
        let text = js::trim(&text);
        let typed = if text.starts_with("<command-name>") || text.starts_with("<command-message>") {
            let Some(name) = COMMAND_NAME.captures(text).map(|c| c[1].to_owned()) else {
                return;
            };
            let args = ARGS.captures(text).map(|c| js::trim(&c[1]).to_owned());
            match args.filter(|a| !a.is_empty()) {
                Some(args) => format!("/{name} {args}"),
                None if NOT_SKILLS.contains(&name.as_str()) => return,
                None => format!("/{name}"),
            }
        } else {
            match prompt_of(text) {
                Prompt::Typed => {}
                Prompt::Harness if certain && !text.is_empty() => {}
                _ => return,
            }
            text.to_owned()
        };
        self.hit(("owner", ms, &typed), ms, "owner", &typed);
    }

    /// Counts and keeps `text` when it matches, once for each `identity`.
    fn hit(&mut self, identity: impl Hash, ms: Option<i64>, who: &str, text: &str) {
        if self.owner_only && who != "owner" {
            return;
        }
        let shown = match &self.pattern {
            None => text.to_owned(),
            Some(pattern) => {
                let Some(found) = pattern.find(text) else {
                    return;
                };
                if self.owner_only {
                    text.to_owned()
                } else {
                    around(text, found.start(), found.end(), self.around)
                }
            }
        };
        let mut hasher = DefaultHasher::new();
        identity.hash(&mut hasher);
        if !self.seen.insert(hasher.finish()) {
            return;
        }
        self.total += 1;
        self.hits.push_back(Hit {
            line: self.line,
            ms,
            who: who.to_owned(),
            text: shown,
        });
        if self.limit.is_some_and(|limit| self.hits.len() > limit) {
            self.hits.pop_front();
        }
    }
}

/// Every value in a call's input, text as it is, so a pattern sees a command as it was written.
fn leaves(value: &Value, into: &mut Vec<String>) {
    match value {
        Value::String(s) => into.push(s.clone()),
        Value::Array(items) => items.iter().for_each(|v| leaves(v, into)),
        Value::Object(map) => map.values().for_each(|v| leaves(v, into)),
        Value::Null => {}
        other => into.push(other.to_string()),
    }
}

/// An event's text as the script wrote it.
fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// `text[start..end]` with `width` characters on each side, its white space collapsed, and `…`
/// where more was.
fn around(text: &str, start: usize, end: usize, width: usize) -> String {
    let from = match width.checked_sub(1) {
        None => start,
        Some(nth) => text[..start]
            .char_indices()
            .rev()
            .nth(nth)
            .map_or(0, |(at, _)| at),
    };
    let to = text[end..]
        .char_indices()
        .nth(width)
        .map_or(text.len(), |(at, _)| end + at);
    let words: Vec<&str> = text[from..to].split_whitespace().collect();
    let mut shown = words.join(" ");
    if from > 0 {
        shown.insert(0, '…');
    }
    if to < text.len() {
        shown.push('…');
    }
    shown
}

/// What the hook prints after a compaction: the owner's `messages`, oldest first, each its prefix
/// and text, between a line that warns of the summary's age and one that names `factory recall`.
/// Over [`HOOK_LIMIT`], the newest stay whole, older ones are cut and the oldest left out.
pub fn after_compact(messages: &[(String, String)]) -> String {
    let room = HOOK_LIMIT - units(HOOK_HEADER) - units(HOOK_FOOTER) - 3;
    let cost = |line: &String| units(line) + 1;
    let whole: Vec<String> = messages.iter().map(|(p, t)| format!("{p}{t}")).collect();
    let mut lines = whole.clone();
    if whole.iter().map(cost).sum::<usize>() > room {
        for (line, (prefix, text)) in lines.iter_mut().zip(messages) {
            *line = cut(prefix, text, CUT);
        }
        // Room for the line that counts the messages left out.
        let room = room - 50;
        let mut used = 0;
        let mut first = lines.len();
        while first > 0 && used + cost(&lines[first - 1]) <= room {
            first -= 1;
            used += cost(&lines[first]);
        }
        for at in (first..lines.len()).rev() {
            let grown = used - cost(&lines[at]) + cost(&whole[at]);
            if grown <= room {
                used = grown;
                lines[at].clone_from(&whole[at]);
                continue;
            }
            if at == lines.len() - 1 {
                let (prefix, text) = &messages[at];
                let keep = CUT + room - used;
                lines[at] = cut(prefix, text, keep);
            }
            break;
        }
        lines.drain(..first);
        if first > 0 {
            lines.insert(0, format!("[{first} older messages left out]"));
        }
    }
    let mut out = vec![HOOK_HEADER.to_owned()];
    out.append(&mut lines);
    out.push(HOOK_FOOTER.to_owned());
    out.join("\n")
}

/// The length Claude Code counts.
fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// A message with at most `keep` of its text, and what was cut said.
fn cut(prefix: &str, text: &str, keep: usize) -> String {
    let kept = js::slice16(text, keep);
    if kept.len() == text.len() {
        return format!("{prefix}{text}");
    }
    let more = text[kept.len()..].chars().count();
    format!("{prefix}{kept} [cut: {more} more characters]")
}
