//! `factory recall`: a search over a session's own log, and `factory hook after-compact`, which
//! hands a compacted session the owner's messages back word for word.

use std::env;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use factory_core::exit::Exit;
use factory_core::stats::recall::{Found, Hit, Recall, after_compact};
use jiff::tz::TimeZone;
use serde_json::{Value, json};

use crate::output::{Done, Failure};
use crate::paths::Paths;
use crate::stats::digest::newest;

/// The hits shown when `--limit` names no other number.
const LIMIT: usize = 8;

pub struct Args {
    pub pattern: Option<String>,
    pub session: Option<String>,
    pub limit: Option<u32>,
    pub around: usize,
    pub owner: bool,
}

/// `factory recall`.
pub fn run(args: &Args) -> Result<Done, Failure> {
    // The owner's messages are all shown unless a limit is named.
    let limit = args
        .limit
        .map(|n| n as usize)
        .or((!args.owner).then_some(LIMIT));
    let search = Recall::new(args.pattern.as_deref(), args.around, args.owner, limit)
        .map_err(|why| Failure::usage(format!("not a regular expression: {why}")))?;
    let projects = Paths::from_env()?.claude_projects();
    let (log, scope) = match &args.session {
        Some(session) => (find(&projects, session)?, String::new()),
        None => {
            let id = env::var("CLAUDE_CODE_SESSION_ID")
                .ok()
                .filter(|id| !id.is_empty())
                .ok_or_else(|| {
                    Failure::usage("no CLAUDE_CODE_SESSION_ID: pass --session <id|path>")
                })?;
            // A subagent's environment names its lead's session, and nothing tells them apart.
            let scope = format!(
                "; searched the main session's log, {id} (a subagent's own: --session <its id>)"
            );
            (find(&projects, &id)?, scope)
        }
    };
    let found = search_log(&log, search)
        .map_err(|e| Failure::precondition(format!("cannot read {}: {e}", log.display())))?;
    Ok(shown(&found, &log, &scope))
}

fn shown(found: &Found, log: &Path, scope: &str) -> Done {
    let not_shown = found.total - found.hits.len();
    let hits: Vec<Value> = found
        .hits
        .iter()
        .map(|h| json!({"line": h.line, "time": time(h.ms), "who": h.who, "text": h.text}))
        .collect();
    let count = if found.total == 0 {
        "0 hits".to_owned()
    } else {
        format!("{} hits, {not_shown} not shown", found.total)
    };
    let mut done = Done::new(
        format!("{count}{scope}"),
        json!({"total": found.total, "not_shown": not_shown, "log": log, "hits": hits}),
    );
    done.body = found
        .hits
        .iter()
        .map(|h| format!("{}{}", prefix(h), h.text))
        .collect();
    done.whole = true;
    if found.total == 0 {
        done.exit = Exit::NoMatch;
    }
    done
}

fn prefix(hit: &Hit) -> String {
    format!("{} {} {}: ", hit.line, time(hit.ms), hit.who)
}

/// A line's local time, `-` where it has none.
fn time(ms: Option<i64>) -> String {
    ms.and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok())
        .map_or_else(
            || "-".to_owned(),
            |t| {
                TimeZone::system()
                    .to_datetime(t)
                    .strftime("%m-%d %H:%M:%S")
                    .to_string()
            },
        )
}

/// The log an argument names: a path, a session's id or a subagent's.
fn find(projects: &Path, session: &str) -> Result<PathBuf, Failure> {
    if Path::new(session).is_file() {
        return Ok(PathBuf::from(session));
    }
    let dirs = |dir: &Path| -> Vec<PathBuf> {
        let entries = fs::read_dir(dir).into_iter().flatten();
        entries.filter_map(|e| e.ok().map(|e| e.path())).collect()
    };
    let agent = session.strip_prefix("agent-").unwrap_or(session);
    let mut found = Vec::new();
    if !session.is_empty() && !session.contains('/') {
        for project in dirs(projects) {
            found.push(project.join(format!("{session}.jsonl")));
            for lead in dirs(&project) {
                found.push(lead.join(format!("subagents/agent-{agent}.jsonl")));
            }
        }
    }
    found.retain(|f| f.is_file());
    newest(found).ok_or_else(|| {
        Failure::new(
            Exit::NoMatch,
            format!("no session log for {session} under {}", projects.display()),
        )
    })
}

/// Feeds `search` the log, one line in memory at a time.
fn search_log(log: &Path, mut search: Recall) -> io::Result<Found> {
    let mut reader = BufReader::new(File::open(log)?);
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            return Ok(search.finish());
        }
        search.feed(&String::from_utf8_lossy(&line));
    }
}

/// `factory hook after-compact`: a `SessionStart` hook's answer. It prints nothing for another
/// source, nor when the log can't be read.
pub fn hook() -> ExitCode {
    let Ok(input) = serde_json::from_reader::<_, Value>(io::stdin().lock()) else {
        return ExitCode::SUCCESS;
    };
    if input["source"] != "compact" {
        return ExitCode::SUCCESS;
    }
    let Some(log) = input["transcript_path"].as_str() else {
        return ExitCode::SUCCESS;
    };
    let found = Recall::new(None, 0, true, None)
        .ok()
        .and_then(|search| search_log(Path::new(log), search).ok());
    if let Some(found) = found {
        let messages: Vec<(String, String)> = found
            .hits
            .into_iter()
            .map(|h| (prefix(&h), h.text))
            .collect();
        let _ = writeln!(io::stdout().lock(), "{}", after_compact(&messages));
    }
    ExitCode::SUCCESS
}
