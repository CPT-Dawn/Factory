//! Reviewer runs outside Claude Code: review.sh keeps each one's record beside its report as
//! `<state>/reviews/<repo>/<label><suffix>` (Codex: `.jsonl`, agy: `.agy.json`). Each record
//! becomes one session of its kind, read as factory-stats' `codex.ts` and `agy.ts` read it.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use super::classify::{Kind, classify, js_regex};
use super::js;
use super::session::{Parsed, SessionRow};

/// A reviewer's kind of record and the suffix that names its files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reviewer {
    Codex,
    Agy,
}

impl Reviewer {
    pub fn kind(self) -> &'static str {
        match self {
            Reviewer::Codex => "codex",
            Reviewer::Agy => "agy",
        }
    }

    /// Codex keeps its `codex exec --json` stream as `.jsonl`; agy its `agy -p
    /// --output-format json` result as `.agy.json`.
    pub fn suffix(self) -> &'static str {
        match self {
            Reviewer::Codex => ".jsonl",
            Reviewer::Agy => ".agy.json",
        }
    }

    pub fn parse(self, text: &str, meta: &ReviewMeta) -> Parsed {
        match self {
            Reviewer::Codex => parse_stream(text, meta),
            Reviewer::Agy => parse_agy(text, meta),
        }
    }
}

/// What the collector knows of a review record before it reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewMeta {
    pub id: String,
    pub file: String,
    pub size: i64,
    pub mtime: i64,
    pub repo: String,
    pub started: Option<i64>,
}

/// A reviewer run's row before its record is read: one prompt, the code-review skill, nothing
/// spent yet.
pub fn review_row(reviewer: Reviewer, meta: &ReviewMeta) -> SessionRow {
    let mut row = SessionRow::empty(&meta.id, &meta.file, meta.size, meta.mtime, reviewer.kind());
    row.repo = Some(meta.repo.clone());
    row.started = meta.started;
    row.ended = Some(meta.mtime);
    row.prompts = 1;
    row.skills = r#"["code-review"]"#.to_owned();
    row
}

static BASH: LazyLock<Regex> =
    LazyLock::new(|| js_regex(r#"^\S*\bbash -l?c (['"])([\s\S]*)$"#, ""));
static SEARCH: LazyLock<Regex> = LazyLock::new(|| {
    js_regex(
        r"^\s*(rg|grep|ugrep|egrep|fgrep|git (diff|grep)|diff|test|\[)(\s|$)",
        "",
    )
});

/// "/usr/bin/bash -lc 'rg foo'" → "rg foo", so command rules see the real command.
pub fn unwrap(cmd: &str) -> &str {
    let trimmed = js::trim(cmd);
    // The bun tool's /^\S*\bbash -l?c (['"])([\s\S]*)\1$/: the quote that opens the script
    // closes the line.
    let Some(m) = BASH.captures(trimmed) else {
        return cmd;
    };
    let (quote, rest) = (&m[1], m.get(2).map_or("", |r| r.as_str()));
    rest.strip_suffix(quote).unwrap_or(cmd)
}

/// The line's exit status is its last command's: true when that command is a search (rg,
/// grep, git diff, …).
pub fn ends_in_search(cmd: &str) -> bool {
    // Split on ; && || | outside quotes, so a regex alternation like 'a|b' stays whole.
    let chars: Vec<char> = cmd.chars().collect();
    let mut last = String::new();
    let mut quote: Option<char> = None;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
            last.push(c);
        } else if c == '\'' || c == '"' {
            quote = Some(c);
            last.push(c);
        } else if c == ';' || c == '|' || c == '\n' || (c == '&' && next == Some('&')) {
            last.clear();
            if next == Some(c) {
                i += 1;
            }
        } else {
            last.push(c);
        }
        i += 1;
    }
    SEARCH.is_match(&last)
}

/// One `codex exec --json` event stream.
pub fn parse_stream(text: &str, meta: &ReviewMeta) -> Parsed {
    let mut parsed = Parsed {
        row: review_row(Reviewer::Codex, meta),
        tools: Vec::new(),
        errors: Vec::new(),
    };
    let ts = Some(meta.mtime);
    for line in text.split('\n') {
        let Ok(Value::Object(e)) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let kind = e.get("type").and_then(Value::as_str);
        let item = e.get("item").filter(|item| js::truthy(Some(item)));
        if kind == Some("thread.started") && e.get("thread_id").is_some_and(Value::is_string) {
            parsed.row.id = format!("codex/{}", js::show(&e["thread_id"]));
        } else if kind == Some("turn.completed") && js::truthy(e.get("usage")) {
            let u = &e["usage"];
            let row = &mut parsed.row;
            row.requests += 1;
            // Codex's input_tokens includes the cached part; store them apart like Claude's.
            let cached = js::count(u.get("cached_input_tokens"));
            row.cache_read += whole(cached);
            row.input += whole((js::count(u.get("input_tokens")) - cached).max(0.0));
            row.cache_write += whole(js::count(u.get("cache_write_input_tokens")));
            row.output += whole(
                js::count(u.get("output_tokens")) + js::count(u.get("reasoning_output_tokens")),
            );
        } else if let (Some("item.completed"), Some(item)) = (kind, item) {
            let item_type = item.get("type");
            if matches!(
                item_type.and_then(Value::as_str),
                Some("agent_message" | "reasoning")
            ) {
                continue;
            }
            let name = format!(
                "codex:{}",
                item_type.map_or_else(|| "undefined".to_owned(), js::show)
            );
            parsed.tool(&name).calls += 1;
            parsed.row.tool_calls += 1;
            let exit = item.get("exit_code").filter(|x| !x.is_null());
            let exit_number = exit
                .and_then(Value::as_f64)
                .filter(|_| exit.is_some_and(Value::is_number));
            let failed =
                js::text(item, "status") == Some("failed") || exit_number.is_some_and(|x| x != 0.0);
            if !failed {
                continue;
            }
            let cmd = js::text(item, "command").map_or("", unwrap);
            if exit_number == Some(1.0) && ends_in_search(cmd) {
                // A line whose last command is a search exits 1 when it finds nothing, whatever
                // earlier commands printed.
                parsed.tool(&name).errors += 1;
                parsed.error(ts, &name, "no-match", Kind::Noise, js::slice16(cmd, 100));
                continue;
            }
            let output = match item.get("aggregated_output").filter(|o| !o.is_null()) {
                Some(output) => js::show(output),
                None => item
                    .get("error")
                    .and_then(|e| e.get("message"))
                    .filter(|m| !m.is_null())
                    .map_or_else(String::new, js::show),
            };
            let exit_text = exit.map_or_else(|| "?".to_owned(), js::show);
            let body = format!("Exit code {exit_text}\n{}", js::slice16(&output, 400));
            let input = Value::Object(Map::from_iter([(
                "command".to_owned(),
                Value::String(cmd.to_owned()),
            )]));
            let v = classify(&body, Some(&input), Default::default());
            parsed.tool(&name).errors += 1;
            parsed.error(
                ts,
                &name,
                v.cls,
                v.kind,
                &format!("{} → {body}", js::slice16(cmd, 60)),
            );
        } else if matches!(kind, Some("turn.failed" | "error")) {
            let message = e
                .get("error")
                .and_then(|x| x.get("message"))
                .filter(|m| !m.is_null())
                .or_else(|| e.get("message").filter(|m| !m.is_null()));
            let msg = message.map_or_else(|| "codex error".to_owned(), js::show);
            let v = classify(&msg, None, Default::default());
            parsed.tool("codex:turn").errors += 1;
            let cls = if v.cls == "other" {
                "codex-error"
            } else {
                v.cls
            };
            parsed.error(ts, "codex:turn", cls, v.kind, &msg);
        }
    }
    parsed
}

/// One `agy -p --output-format json` result: one JSON object; a run that failed or is still
/// going leaves the file empty, which reads as a run with no tokens until it is written.
pub fn parse_agy(text: &str, meta: &ReviewMeta) -> Parsed {
    let mut parsed = Parsed {
        row: review_row(Reviewer::Agy, meta),
        tools: Vec::new(),
        errors: Vec::new(),
    };
    let Ok(j) = serde_json::from_str::<Value>(text) else {
        return parsed;
    };
    let row = &mut parsed.row;
    if let Some(id) = j.get("conversation_id").and_then(Value::as_str) {
        row.id = format!("agy/{id}");
    }
    if let Some(u) = j.get("usage").filter(|u| u.is_object() || u.is_array()) {
        let or = |value: Option<&Value>, fallback: f64| {
            let n = value.map_or(f64::NAN, js::number);
            if n.is_nan() || n == 0.0 { fallback } else { n }
        };
        row.requests = whole(or(j.get("num_turns"), 1.0));
        // input_tokens leaves out the cached part, and output_tokens holds thinking_tokens:
        // total_tokens = input + output.
        row.input = whole(or(u.get("input_tokens"), 0.0));
        row.cache_read = whole(or(u.get("cache_read_tokens"), 0.0));
        row.output = whole(or(u.get("output_tokens"), 0.0));
    }
    if let Some(seconds) = j
        .get("duration_seconds")
        .and_then(Value::as_f64)
        .filter(|_| j["duration_seconds"].is_number())
    {
        // Math.round: halves go up.
        row.turn_ms = whole((seconds * 1000.0 + 0.5).floor());
    }
    parsed
}

/// A count as the store keeps it.
fn whole(n: f64) -> i64 {
    if n.is_finite() { n as i64 } else { 0 }
}
