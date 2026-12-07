//! `factory init`: readies the repo it runs in for the factory. It keeps a marked factory
//! section in the repo's CLAUDE.md and AGENTS.md, writes a `devlab.json` only when asked to
//! declare a stack or devices, and makes the repo's wiki folder. Run twice, it changes nothing.

use std::fs;
use std::io::ErrorKind;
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

/// `factory init`, in the repo holding `dir`.
pub fn run(dir: &Path, args: &Args) -> Result<Done, Failure> {
    for (flag, value) in [("--gate", &args.gate), ("--verify", &args.verify)] {
        if value
            .as_deref()
            .is_some_and(|v| v.contains(['`', '\n', '\r']))
        {
            return Err(Failure::usage(format!(
                "{flag} takes one line with no backtick; see factory --help"
            )));
        }
    }
    let not_repo = |why: &dyn std::fmt::Display| {
        Failure::precondition(format!(
            "{} is not in a git repo ({why}); run factory init inside the repo to ready",
            dir.display()
        ))
    };
    let git = GitRepo::at(dir).found_from_dir();
    let root = git.toplevel().map_err(|e| not_repo(&e))?;
    let repo = git.name().map_err(|e| not_repo(&e))?;
    let mut changed: Vec<String> = Vec::new();

    let devlab = root.join(DEVLAB);
    let devlab_state = if devlab.exists() {
        "kept"
    } else if args.stack.is_some() || args.devices.is_some() {
        write_devlab(&devlab, &repo, args)?;
        changed.push(DEVLAB.to_owned());
        "written"
    } else {
        "none"
    };

    let guides: Vec<(PathBuf, String)> = GUIDES
        .iter()
        .map(|name| {
            let path = root.join(name);
            read(&path).map(|text| (path, text))
        })
        .collect::<Result<_, _>>()?;
    let recorded =
        |pick: fn(&str) -> Option<String>| guides.iter().find_map(|(_, text)| pick(text));
    let section = Section {
        gate: args.gate.clone().or_else(|| recorded(init::recorded_gate)),
        verify: args
            .verify
            .clone()
            .or_else(|| recorded(init::recorded_verify)),
        pre_push_hook: root.join(".githooks/pre-push").is_file(),
        lab: devlab.exists(),
    }
    .render();
    for (path, _) in &guides {
        // Read again: AGENTS.md may be a link to CLAUDE.md, written a moment ago.
        let text = read(path)?;
        let next = init::splice(&text, &section).map_err(|why| {
            Failure::precondition(format!(
                "{} was left as it was: {}; mend its markers and rerun",
                path.display(),
                why.0
            ))
        })?;
        if next != text {
            fs::write(path, next).map_err(|e| {
                Failure::precondition(format!("cannot write {}: {e}", path.display()))
            })?;
            changed.push(file_name(path));
        }
    }

    let wiki = paths::wiki_dir(&repo);
    if !wiki.is_dir() {
        fs::create_dir_all(&wiki).map_err(|e| {
            Failure::precondition(format!("cannot make the wiki {}: {e}", wiki.display()))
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

/// `path`'s text, or none when it doesn't exist yet.
fn read(path: &Path) -> Result<String, Failure> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(Failure::precondition(format!(
            "cannot read {}: {e}",
            path.display()
        ))),
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Writes a `devlab.json` at `path` declaring what `args` asks for, checked as the lab reads it.
fn write_devlab(path: &Path, repo: &str, args: &Args) -> Result<(), Failure> {
    let mut doc = Map::new();
    doc.insert("name".to_owned(), Value::from(init::project_name(repo)));
    if let Some(dir) = &args.stack {
        doc.insert("supabase".to_owned(), Value::from(dir.as_str()));
    }
    if let Some(devices) = args.devices {
        doc.insert("maxDevicesPerOwner".to_owned(), Value::from(devices));
    }
    let mut text = serde_json::to_string_pretty(&Value::Object(doc))
        .map_err(|e| Failure::precondition(format!("cannot render {DEVLAB}: {e}")))?;
    text.push('\n');
    let shown = path.display().to_string();
    project_config(&shown, &text).map_err(|e| Failure::usage(e.0))?;
    fs::write(path, text).map_err(|e| Failure::precondition(format!("cannot write {shown}: {e}")))
}
