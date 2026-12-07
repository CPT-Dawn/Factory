//! `factory init`: readies the repo it runs in for the factory. It keeps a marked factory
//! section in the repo's CLAUDE.md and AGENTS.md, writes a `devlab.json` only when asked to
//! declare a stack or devices, and makes the repo's wiki folder. Run twice, it changes nothing.

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use factory_adapters::git::{GitRepo, Repo};
use factory_core::init::{self, Section};
use factory_core::lab::config::project_config;
use serde_json::{Map, Value, json};

use crate::output::{Done, Failure};
use crate::paths;

/// What `factory init` was asked to write.
#[derive(Debug, Default)]
pub struct Args {
    pub gate: Option<String>,
    pub verify: Option<String>,
    /// A Supabase stack's directory, to declare in `devlab.json`.
    pub stack: Option<String>,
    /// How many devices one owner may hold, to declare in `devlab.json`.
    pub devices: Option<u32>,
}

/// The files that carry the factory section, in the order they are written.
const GUIDES: [&str; 2] = ["CLAUDE.md", "AGENTS.md"];
const DEVLAB: &str = "devlab.json";

/// `factory init`, in the repo holding `dir`. It checks everything it would write before it
/// writes anything, so a refusal leaves the repo as it was.
pub fn run(dir: &Path, args: &Args) -> Result<Done, Failure> {
    let gate = one_line("--gate", args.gate.as_deref())?;
    let verify = one_line("--verify", args.verify.as_deref())?;
    let not_repo = |why: &dyn std::fmt::Display| {
        Failure::precondition(format!(
            "{} is not in a git repo ({why}); cd into the repo to ready and rerun factory init",
            dir.display()
        ))
    };
    let git = GitRepo::at(dir).found_from_dir();
    let root = git.toplevel().map_err(|e| not_repo(&e))?;
    let repo = git.name().map_err(|e| not_repo(&e))?;
    let real_root = fs::canonicalize(&root).map_err(|e| {
        Failure::precondition(format!(
            "cannot resolve {}: {e}; check the repo is reachable and rerun",
            root.display()
        ))
    })?;

    // devlab.json: the one there is, read as the lab reads it, or the one asked for.
    let devlab = root.join(DEVLAB);
    inside(&real_root, &devlab)?;
    let (devlab_state, devlab_text, lab) = match read(&devlab)? {
        Some(text) => {
            let project = project_config(&devlab.display().to_string(), &text).map_err(|e| {
                Failure::precondition(format!("{}; mend it and rerun factory init", e.0))
            })?;
            ("kept", None, init::declares_lab(&project))
        }
        None if args.stack.is_some() || args.devices.is_some() => {
            ("written", Some(devlab_json(&devlab, &repo, args)?), true)
        }
        None => ("none", None, false),
    };

    let guides: Vec<(PathBuf, PathBuf, String)> = GUIDES
        .iter()
        .map(|name| {
            let path = root.join(name);
            let real = inside(&real_root, &path)?;
            Ok((path.clone(), real, read(&path)?.unwrap_or_default()))
        })
        .collect::<Result<_, Failure>>()?;
    let recorded =
        |pick: fn(&str) -> Option<String>| guides.iter().find_map(|(_, _, text)| pick(text));
    let section = Section {
        gate: gate.or_else(|| recorded(init::recorded_gate)),
        verify: verify.or_else(|| recorded(init::recorded_verify)),
        pre_push_hook: root.join(".githooks/pre-push").is_file(),
        lab,
    }
    .render();
    // Each guide's new text, checked before any is written. AGENTS.md may be a link to
    // CLAUDE.md: the same file, written once.
    let mut writes: Vec<(PathBuf, String)> = Vec::new();
    for (path, real, text) in &guides {
        if writes.iter().any(|(seen, _)| seen == real) {
            continue;
        }
        let next = init::splice(text, &section).map_err(|why| {
            Failure::precondition(format!(
                "{} was left as it was: {}; mend its markers and rerun factory init",
                path.display(),
                why.0
            ))
        })?;
        if next != *text {
            writes.push((real.clone(), next));
        }
    }

    let wiki = paths::wiki_dir(&repo);
    // The nearest of the wiki and the folders above it that exists must be a folder.
    if let Some(blocker) = wiki
        .ancestors()
        .find(|at| fs::symlink_metadata(at).is_ok())
        .filter(|at| !at.is_dir())
    {
        return Err(Failure::precondition(format!(
            "{} stands where the wiki {} goes, and it is not a folder: move it aside and rerun factory init",
            blocker.display(),
            wiki.display()
        )));
    }

    let mut changed: Vec<String> = Vec::new();
    if let Some(text) = devlab_text {
        create(&devlab, &text)?;
        changed.push(DEVLAB.to_owned());
    }
    for (path, text) in &writes {
        replace(path, text)?;
    }
    for (path, real, text) in &guides {
        if writes
            .iter()
            .any(|(written, next)| written == real && next != text)
        {
            changed.push(file_name(path));
        }
    }
    if !wiki.is_dir() {
        fs::create_dir_all(&wiki).map_err(|e| {
            Failure::precondition(format!(
                "cannot make the wiki {}: {e}; make that folder writable and rerun factory init",
                wiki.display()
            ))
        })?;
        changed.push("wiki".to_owned());
    }

    let line = if changed.is_empty() {
        format!("init {repo}: already ready, nothing changed")
    } else {
        format!(
            "init {repo}: wrote {}; wiki {}",
            changed.join(", "),
            wiki.display()
        )
    };
    let body = json!({
        "repo": repo,
        "root": root.display().to_string(),
        "changed": changed,
        "devlab": devlab_state,
        "wiki": wiki.display().to_string(),
    });
    Ok(Done::new(line, body))
}

/// `value` trimmed, refused unless it is one line: the section names it on one.
fn one_line(flag: &str, value: Option<&str>) -> Result<Option<String>, Failure> {
    let Some(value) = value.map(str::trim) else {
        return Ok(None);
    };
    if value.is_empty() || value.contains(['\n', '\r']) {
        return Err(Failure::usage(format!(
            "{flag} takes a command on one line; see factory --help"
        )));
    }
    Ok(Some(value.to_owned()))
}

/// Where writing `path` lands, links followed, even to a file not made yet; none for a link
/// that loops or leads into a folder that isn't there.
fn resolve(path: &Path) -> Option<PathBuf> {
    let mut at = path.to_path_buf();
    for _ in 0..40 {
        let linked = fs::symlink_metadata(&at).is_ok_and(|meta| meta.file_type().is_symlink());
        if !linked {
            let real_dir = fs::canonicalize(at.parent()?).ok()?;
            return Some(real_dir.join(at.file_name()?));
        }
        let target = fs::read_link(&at).ok()?;
        at = at.parent()?.join(target);
    }
    None
}

/// Where writing `path` lands, refused when that is outside the repo at `real_root`: init
/// writes only inside the repo it readies.
fn inside(real_root: &Path, path: &Path) -> Result<PathBuf, Failure> {
    let refuse = |why: &str| {
        Failure::precondition(format!(
            "{} leads {why}, and init writes only inside the repo: make it a file of the repo and rerun factory init",
            path.display()
        ))
    };
    let real = resolve(path).ok_or_else(|| refuse("nowhere"))?;
    if !real.starts_with(real_root) {
        return Err(refuse(&format!("to {}", real.display())));
    }
    // A hard link shares its text with a file that may be anywhere.
    if fs::metadata(&real).is_ok_and(|meta| meta.nlink() > 1) {
        return Err(refuse("to a file with other hard links"));
    }
    Ok(real)
}

/// Writes `text` as a new file at `path`, refusing one there already, a link included, so a
/// link planted after the checks is never followed.
fn create(path: &Path, text: &str) -> Result<(), Failure> {
    let cannot = |e: std::io::Error| {
        let todo = if e.kind() == ErrorKind::AlreadyExists {
            "move aside what is there"
        } else {
            "make its folder writable"
        };
        Failure::precondition(format!(
            "cannot write {}: {e}; {todo} and rerun factory init",
            path.display()
        ))
    };
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(cannot)?;
    file.write_all(text.as_bytes()).map_err(cannot)
}

/// Replaces the file at `path` with `text`: written beside it, then renamed over it, so a link
/// planted at `path` after the checks is replaced, never followed. A file that was there keeps
/// its mode; a new one gets the umask's.
fn replace(path: &Path, text: &str) -> Result<(), Failure> {
    let mut temp_name = OsString::from(".");
    temp_name.push(path.file_name().unwrap_or_default());
    temp_name.push(format!(".factory-init-{}", std::process::id()));
    let temp = path.with_file_name(temp_name);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .map_err(|e| {
            let todo = if e.kind() == ErrorKind::AlreadyExists {
                "move it aside"
            } else {
                "make its folder writable"
            };
            Failure::precondition(format!(
                "cannot make {}: {e}; {todo} and rerun factory init",
                temp.display()
            ))
        })?;
    // Only the file made here is set and renamed, through its own handle where it can be.
    let mode = fs::symlink_metadata(path)
        .ok()
        .filter(fs::Metadata::is_file)
        .map(|meta| meta.permissions().mode());
    let written = file
        .write_all(text.as_bytes())
        .and_then(|()| match mode {
            Some(mode) => file.set_permissions(fs::Permissions::from_mode(mode)),
            None => Ok(()),
        })
        .and_then(|()| fs::rename(&temp, path));
    if let Err(e) = written {
        let _ = fs::remove_file(&temp);
        return Err(Failure::precondition(format!(
            "cannot write {}: {e}; make it and its folder writable and rerun factory init",
            path.display()
        )));
    }
    Ok(())
}

/// `path`'s text, or none when it doesn't exist yet.
fn read(path: &Path) -> Result<Option<String>, Failure> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Failure::precondition(format!(
            "cannot read {}: {e}; make it a readable file and rerun factory init",
            path.display()
        ))),
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The `devlab.json` for `path` declaring what `args` asks for, checked as the lab reads it.
fn devlab_json(path: &Path, repo: &str, args: &Args) -> Result<String, Failure> {
    let mut doc = Map::new();
    doc.insert("name".to_owned(), Value::from(init::project_name(repo)));
    if let Some(dir) = &args.stack {
        doc.insert("supabase".to_owned(), Value::from(dir.as_str()));
    }
    if let Some(devices) = args.devices {
        doc.insert("maxDevicesPerOwner".to_owned(), Value::from(devices));
    }
    let mut text = serde_json::to_string_pretty(&Value::Object(doc)).map_err(|e| {
        Failure::precondition(format!("cannot render {DEVLAB}: {e}; report it as a bug"))
    })?;
    text.push('\n');
    project_config(&path.display().to_string(), &text)
        .map_err(|e| Failure::usage(format!("{}; pass another --stack and rerun", e.0)))?;
    Ok(text)
}
