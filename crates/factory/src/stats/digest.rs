//! `factory stats digest`: one Claude Code session log and its subagents' boiled down for a
//! retro, as the bun tool's `factory-stats digest` did (#255). The digest goes to
//! `<state>/stats/`, named by [`file_name`], and the line names it; `--json` prints the bun tool's JSON. The
//! name carries what selects the digest, so digests of one session that agents run in parallel
//! never write over each other (#312).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use factory_core::exit::Exit;
use factory_core::stats::digest::{self, Mode, Options, Session, Subagent};
use sha2::{Digest, Sha256};

use super::report::{Folder, name_part};
use crate::output::{Done, Failure};
use crate::paths::Paths;

/// `factory stats digest`.
pub fn run(opts: Options) -> Result<Done, Failure> {
    let paths = Paths::from_env()?;
    let arg = opts.arg.clone();
    let selectors = opts.clone();
    let query = opts.query().map_err(Failure::usage)?;
    let cwd = std::env::current_dir()
        .map_err(|e| Failure::precondition(format!("cannot read the working directory: {e}")))?;
    let projects = paths.claude_projects();
    let file = resolve(arg.as_deref(), &projects, &cwd).ok_or_else(|| {
        let looked = match arg.as_deref() {
            Some(arg) => format!("named {arg} under {}", projects.display()),
            None => format!(
                "in {}",
                projects.join(project(&cwd.to_string_lossy())).display()
            ),
        };
        Failure::new(
            Exit::Precondition,
            format!("no session log found {looked}; name one by its id, an id prefix or its path"),
        )
    })?;
    let session = read(&file)?;
    let d = digest::digest(&query, &session).map_err(Failure::usage)?;
    let stem = file
        .file_name()
        .map(|n| n.to_string_lossy().trim_end_matches(".jsonl").to_owned())
        .unwrap_or_default();
    let dir = Folder::open(&paths.state, &["stats"])?;
    let name = file_name(&stem, d.mode, &selectors);
    dir.write(&name, &format!("{}\n", d.text))?;
    let path = dir.path.join(&name);
    let json_text = d.json();
    let mut done = Done::new(
        format!("stats digest {stem}: {} → {}", d.headline, path.display()),
        d.data,
    );
    done.json_text = Some(json_text);
    done.whole = true;
    Ok(done)
}

/// A digest's file name, `digest_<session>_<mode>[+<agent>][~<hash>].txt`: the same query names
/// the same file, and two queries share one only when their hashes collide. [`name_part`] never
/// writes `+` or `~`, so neither mark comes from a session or agent name. The hash, 24 hex digits
/// of a SHA-256 of the whole query, shows when a grep pattern or time range is given, or when a
/// session part over 120 bytes or an agent part over 64 is cut to keep the name within 255 bytes.
fn file_name(stem: &str, mode: Mode, opts: &Options) -> String {
    let (session, mut hashed) = cut(name_part(stem), 120);
    hashed |= opts.grep.is_some() || opts.from.is_some() || opts.to.is_some();
    let mut name = format!("digest_{session}_{}", mode.as_str());
    if let Some(agent) = &opts.agent {
        let (agent, agent_cut) = cut(name_part(agent), 64);
        hashed |= agent_cut;
        name.push('+');
        name.push_str(&agent);
    }
    if hashed {
        let mut hasher = Sha256::new();
        for (key, value) in [
            ("session", Some(stem)),
            ("mode", Some(mode.as_str())),
            ("agent", opts.agent.as_deref()),
            ("grep", opts.grep.as_deref()),
            ("from", opts.from.as_deref()),
            ("to", opts.to.as_deref()),
        ] {
            if let Some(value) = value {
                hasher.update(format!("{key}={value}\0"));
            }
        }
        name.push('~');
        name.extend(hasher.finalize()[..12].iter().map(|b| format!("{b:02x}")));
    }
    name.push_str(".txt");
    name
}

/// `part` cut to at most `max` bytes on a character boundary, and whether it was cut.
fn cut(mut part: String, max: usize) -> (String, bool) {
    if part.len() <= max {
        return (part, false);
    }
    let mut end = max;
    while !part.is_char_boundary(end) {
        end -= 1;
    }
    part.truncate(end);
    (part, true)
}

/// The session log an argument names: a path, a session id or id prefix, or (none) the newest
/// log of the project Claude Code names after `cwd`.
fn resolve(arg: Option<&str>, projects: &Path, cwd: &Path) -> Option<PathBuf> {
    match arg {
        None => newest(logs(&projects.join(project(&cwd.to_string_lossy())), "")),
        Some(arg) if Path::new(arg).is_file() => Some(PathBuf::from(arg)),
        Some(arg) => {
            let mut dirs: Vec<PathBuf> = fs::read_dir(projects)
                .ok()?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .collect();
            dirs.sort();
            newest(dirs.iter().flat_map(|d| logs(d, arg)).collect())
        }
    }
}

/// The `.jsonl` files in `dir` whose names start with `prefix`, in name order.
fn logs(dir: &Path, prefix: &str) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            name.ends_with(".jsonl") && name.starts_with(prefix) && e.path().is_file()
        })
        .map(|e| e.path())
        .collect();
    found.sort();
    found
}

/// The most recently changed of `files`; the first of those changed at the same moment.
pub(crate) fn newest(files: Vec<PathBuf>) -> Option<PathBuf> {
    let changed = |f: &PathBuf| {
        fs::metadata(f)
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH)
    };
    let mut best: Option<(SystemTime, PathBuf)> = None;
    for f in files {
        let at = changed(&f);
        if best.as_ref().is_none_or(|(b, _)| at > *b) {
            best = Some((at, f));
        }
    }
    best.map(|(_, f)| f)
}

fn read_text(path: &Path) -> std::io::Result<String> {
    fs::read(path).map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// A log and its subagents' logs, from `<log less .jsonl>/subagents`.
fn read(file: &Path) -> Result<Session, Failure> {
    let cannot =
        |e: std::io::Error| Failure::precondition(format!("cannot read {}: {e}", file.display()));
    let shown = file.to_string_lossy().into_owned();
    let log = read_text(file).map_err(cannot)?;
    let size = fs::metadata(file).map_err(cannot)?.len();
    let dir = PathBuf::from(format!(
        "{}/subagents",
        shown.strip_suffix(".jsonl").unwrap_or(&shown)
    ));
    let mut subagents = Vec::new();
    if let Ok(entries) = fs::read_dir(&dir) {
        for e in entries.filter_map(Result::ok) {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(stem) = name.strip_suffix(".jsonl") else {
                continue;
            };
            if !e.path().is_file() {
                continue;
            }
            subagents.push(Subagent {
                log: read_text(&e.path()).unwrap_or_default(),
                meta: read_text(&dir.join(format!("{stem}.meta.json"))).ok(),
                name,
            });
        }
    }
    Ok(Session {
        file: shown,
        size,
        log,
        subagents,
    })
}

/// The project directory Claude Code names after `cwd`: every character but ASCII letters and
/// digits as `-`.
fn project(cwd: &str) -> String {
    cwd.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}
