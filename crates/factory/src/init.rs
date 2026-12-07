//! `factory init`: readies the repo it runs in for the factory. It keeps a marked factory
//! section in the repo's CLAUDE.md and AGENTS.md, writes a `devlab.json` only when asked to
//! declare a stack or devices, and makes the repo's wiki folder. Run twice, it changes nothing.

use std::ffi::OsString;
use std::fs;
use std::io::{ErrorKind, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use factory_adapters::git::{GitRepo, Repo};
use factory_core::init::{self, Section};
use factory_core::lab::config::project_config;
use rustix::fs::{AtFlags, CWD, FileType, Mode, OFlags, openat, renameat, statat, unlinkat};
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
    let devlab_real = inside(&real_root, &devlab)?;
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
    // A CLAUDE.md that imports AGENTS.md (a distinct file) shows Claude Code the section there:
    // its own copy would be read twice.
    let imported = match guides.as_slice() {
        [(_, claude, text), (_, agents, _)] => claude != agents && init::imports_agents(text),
        _ => false,
    };
    for (n, (path, real, text)) in guides.iter().enumerate() {
        if writes.iter().any(|(seen, _)| seen == real) {
            continue;
        }
        let edited = if imported && n == 0 {
            init::strip(text)
        } else {
            init::splice(text, &section)
        };
        let next = edited.map_err(|why| {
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

    hold();
    let mut changed: Vec<String> = Vec::new();
    if let Some(text) = devlab_text {
        create(&real_root, &devlab_real, &text)?;
        changed.push(DEVLAB.to_owned());
    }
    for (path, text) in &writes {
        replace(&real_root, path, text)?;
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

/// The folder `dir` of the repo at `real_root` (both resolved, `dir` at or under the root),
/// opened by walking down from the root one name at a time and following no link: a folder
/// swapped for a link after the checks is refused, never followed out of the repo.
fn open_dir(real_root: &Path, dir: &Path) -> std::io::Result<OwnedFd> {
    let flags = OFlags::DIRECTORY | OFlags::RDONLY | OFlags::CLOEXEC;
    let mut at = openat(CWD, real_root, flags, Mode::empty())?;
    let below = dir
        .strip_prefix(real_root)
        .map_err(|_| std::io::Error::other("it is outside the repo"))?;
    for part in below.components() {
        let Component::Normal(name) = part else {
            return Err(std::io::Error::other("its path is not plain"));
        };
        at = openat(&at, name, flags | OFlags::NOFOLLOW, Mode::empty())?;
    }
    Ok(at)
}

/// Writes `text` as a new file at `path` (resolved, inside the repo at `real_root`), refusing
/// one there already, a link included, and a folder on the way swapped for a link, so a link
/// planted after the checks is never followed.
fn create(real_root: &Path, path: &Path, text: &str) -> Result<(), Failure> {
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
    let (dir, name) = parent_and_name(real_root, path).map_err(cannot)?;
    let made = openat(
        &dir,
        name,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o666),
    )
    .map_err(|e| cannot(e.into()))?;
    fs::File::from(made)
        .write_all(text.as_bytes())
        .map_err(cannot)
}

/// The open folder `path` is in, inside the repo at `real_root` ([`open_dir`]), and its name.
fn parent_and_name<'a>(
    real_root: &Path,
    path: &'a Path,
) -> std::io::Result<(OwnedFd, &'a std::ffi::OsStr)> {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(std::io::Error::other("it names no file"));
    };
    Ok((open_dir(real_root, dir)?, name))
}

/// Replaces the file at `path` (resolved, inside the repo at `real_root`) with `text`: written
/// beside it, then renamed over it, both through its folder opened as [`open_dir`] opens it, so a
/// link planted at `path` or swapped in for a folder on the way after the checks is replaced or
/// refused, never followed. A file that was there keeps its mode; a new one gets the umask's.
fn replace(real_root: &Path, path: &Path, text: &str) -> Result<(), Failure> {
    let failed = |e: std::io::Error| {
        Failure::precondition(format!(
            "cannot write {}: {e}; make it and its folder writable and rerun factory init",
            path.display()
        ))
    };
    let (dir, name) = parent_and_name(real_root, path).map_err(failed)?;
    let mut temp = OsString::from(".");
    temp.push(name);
    temp.push(format!(".factory-init-{}", std::process::id()));
    let made = openat(
        &dir,
        &temp,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o666),
    )
    .map_err(|e| {
        let e = std::io::Error::from(e);
        let todo = if e.kind() == ErrorKind::AlreadyExists {
            "move it aside"
        } else {
            "make its folder writable"
        };
        Failure::precondition(format!(
            "cannot make {}: {e}; {todo} and rerun factory init",
            path.with_file_name(&temp).display()
        ))
    })?;
    let mut file = fs::File::from(made);
    // Only the file made here is set and renamed, through its own handle where it can be.
    let mode = statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW)
        .ok()
        .filter(|stat| FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile)
        .map(|stat| stat.st_mode & 0o7777);
    let written = file
        .write_all(text.as_bytes())
        .and_then(|()| match mode {
            Some(mode) => file.set_permissions(fs::Permissions::from_mode(mode)),
            None => Ok(()),
        })
        .and_then(|()| renameat(&dir, &temp, &dir, name).map_err(std::io::Error::from));
    if let Err(e) = written {
        let _ = unlinkat(&dir, &temp, AtFlags::empty());
        return Err(failed(e));
    }
    Ok(())
}

/// Where the test build waits once every check has passed and before the first write, so a test
/// can swap a folder in that moment ([`paths::init_hold`]). Every other build goes on at once.
fn hold() {
    if let Some(fifo) = paths::init_hold() {
        let waited =
            fs::File::open(fifo).and_then(|mut f| std::io::copy(&mut f, &mut std::io::sink()));
        if let Err(e) = waited {
            eprintln!("factory: init: cannot wait at the test hold: {e}");
        }
    }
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
