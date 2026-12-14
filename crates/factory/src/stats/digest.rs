//! `factory stats digest`: one Claude Code session log and its subagents' boiled down for a
//! retro, as the bun tool's `factory-stats digest` did (#255). The digest goes to
//! `<state>/stats/digest_<session>_<mode>[_<agent>][_<hash>].txt` and the line names it;
//! `--json` prints the bun tool's JSON. The name carries what selects the digest, so digests of
//! one session that agents run in parallel never write over each other (#312).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use factory_core::exit::Exit;
use factory_core::stats::digest::{self, Options, Session, Subagent};
use sha2::{Digest, Sha256};

use super::report::{Folder, name_part};
use crate::output::{Done, Failure};
use crate::paths::Paths;

/// `factory stats digest`.
pub fn run(opts: Options) -> Result<Done, Failure> {
    let paths = Paths::from_env()?;
    let arg = opts.arg.clone();
    let selects = selects(&opts);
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
    let name = format!(
        "digest_{}_{}{selects}.txt",
        name_part(&stem),
        d.mode.as_str()
    );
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

/// The file name's part after the mode: `_<agent>` when one is named, then `_<hash>`, the first
/// 8 hex digits of a SHA-256 of the grep pattern and time range, when any is given.
fn selects(opts: &Options) -> String {
    let mut part = String::new();
    if let Some(agent) = &opts.agent {
        part.push('_');
        part.push_str(&name_part(agent));
    }
    let picked = [("grep", &opts.grep), ("from", &opts.from), ("to", &opts.to)];
    if picked.iter().any(|(_, v)| v.is_some()) {
        let mut hasher = Sha256::new();
        for (key, value) in picked {
            if let Some(value) = value {
                hasher.update(format!("{key}={value}\n"));
            }
        }
        let hash = hasher.finalize();
        part.push('_');
        part.extend(hash[..4].iter().map(|b| format!("{b:02x}")));
    }
    part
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
fn newest(files: Vec<PathBuf>) -> Option<PathBuf> {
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
