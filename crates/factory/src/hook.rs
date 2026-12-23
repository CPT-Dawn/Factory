//! `factory hook pre-tool|permission-request|post-tool|subagent-stop|stop-failure`: Claude Code's
//! hook JSON on stdin, answered in its hook protocol on stdout. `factory hook statusline` is the
//! status line's hand-off, not a hook call: see [`crate::claude::statusline_hook`]. `factory hook
//! after-compact` answers in plain text: see [`crate::recall::hook`].
//!
//! A hook runs on every tool call, so it never talks to the daemon and reads no more than it
//! must. Two rare ones tell the daemon: stop-failure, when a turn ends on an API error, and
//! permission-request, when a command would open an approval dialog. A hook prints nothing and
//! exits 0 to let a call through, and one JSON line to refuse it, or (post-tool) to add a note
//! beside the result.
//! A hook that cannot read its input exits 3: Claude Code shows that line and carries on, where
//! exit 2 would block the call. A commit or push in a repository the hook cannot work out exits
//! 2: it cannot be checked, so it must not run. Only a REPL script's commit runs there, once its
//! words are checked: the push checks the rest.

use std::cell::LazyCell;
use std::env;
use std::fs::{self, DirBuilder};
use std::io::{self, Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use factory_adapters::git::{GitDir, GitRepo, Repo, TOO_MUCH};
use factory_adapters::procfs::ProcFs;
use factory_core::exit::Exit;
use factory_core::hook::{self, Commit, GitAction, PreTool, Staged};
use serde_json::{Value, json};

use crate::cli::HookCommand;
use crate::client;
use crate::config;
use crate::log;
use crate::output::{self, Failure};
use crate::paths::{self, Paths, expand_home, file_name};

pub fn run(command: &HookCommand, json: bool) -> ExitCode {
    // Its input is the status line's, not a hook call's, and it fails in silence.
    if matches!(command, HookCommand::Statusline) {
        return crate::claude::statusline_hook();
    }
    // Plain text for the session, and silence when the log can't be read.
    if matches!(command, HookCommand::AfterCompact) {
        return crate::recall::hook();
    }
    match answer(command) {
        Ok(Some(line)) => {
            let _ = writeln!(io::stdout().lock(), "{line}");
            ExitCode::SUCCESS
        }
        Ok(None) => ExitCode::SUCCESS,
        Err(failure) => output::finish(Err(failure), json),
    }
}

/// The JSON line the hook prints, or none to let the call through.
fn answer(command: &HookCommand) -> Result<Option<Value>, Failure> {
    let input = read_input()?;
    // A kill that would end a CI job is refused before the other rules, so the refusal says why.
    if matches!(command, HookCommand::PreTool)
        && let Some(reason) = hook::guarded_kill(
            &input,
            &ProcFs::at(paths::proc_dir()),
            &crate::lab::ci_slice(),
        )
    {
        return Ok(Some(deny(&reason)));
    }
    if matches!(command, HookCommand::PreTool) {
        let machine = Machine {
            config_dir: paths::config_dir(),
        };
        if let Some(reason) = hook::harness_write(&input, &machine)
            .or_else(|| hook::worktree_ssh(&input, &machine))
            .or_else(|| hook::unattended_op(&input, &machine))
        {
            return Ok(Some(deny(&reason)));
        }
    }
    Ok(match command {
        HookCommand::PreTool => match hook::pre_tool(&input, escape_set(), || {
            config::push_timeout_ms(&paths::config_dir())
        }) {
            PreTool::Allow => (hook::run_jobs_loop(&input) && first_time(&input, "run-jobs"))
                .then(|| hint(hook::RUN_JOBS)),
            PreTool::Block(reason) => Some(deny(&reason)),
            PreTool::Check(actions, line) => {
                // A config that can't be read refuses the call: a leak must not slip by on a typo.
                match leak(&input, &actions) {
                    Ok(None) => line.as_deref().map(hint),
                    Ok(Some(reason)) => Some(deny(&reason)),
                    // A call the hook cannot place is blocked outright, with the line that says why.
                    Err(failure) if failure.exit == Exit::Usage => return Err(failure),
                    Err(failure) => Some(deny(&failure.message)),
                }
            }
        },
        HookCommand::PermissionRequest => hook::dialog(&input).map(|dialog| {
            if let Err(failure) = log_dialog(&input, dialog) {
                let _ = writeln!(
                    io::stderr(),
                    "factory: dialog event not logged: {}",
                    failure.message
                );
            }
            json!({"hookSpecificOutput": {
                "hookEventName": "PermissionRequest",
                "decision": {"behavior": "deny", "message": hook::UNCHECKED},
            }})
        }),
        // Context for the model beside the result. A "block" decision would show the user a
        // "PostToolUse hook blocking error" on every large but legitimate read.
        HookCommand::PostTool => hook::post_tool(&input).map(|line| {
            json!({"hookSpecificOutput": {"hookEventName": "PostToolUse", "additionalContext": line}})
        }),
        HookCommand::StopFailure => {
            crate::claude::stop_failure(&input)?;
            None
        }
        HookCommand::AfterCompact | HookCommand::Statusline => None,
        HookCommand::SubagentStop => {
            let settings = config::hook_settings(&paths::config_dir())?;
            subagent_stop(&input, &settings.templates)
                .map(|line| json!({"decision": "block", "reason": line}))
        }
    })
}

/// How long the permission-request hook gives the daemon to log the event: past its own timeout
/// Claude Code drops a hook's answer, and the dialog would open.
const LOG_PATIENCE: Duration = Duration::from_secs(3);

/// Lands the `dialog` event of a denied command in the ledger.
fn log_dialog(input: &Value, dialog: hook::Dialog) -> Result<(), Failure> {
    let paths = Paths::from_env()?;
    let repo = call_dir(input).map_or_else(String::new, |dir| repo_name(&dir));
    let pairs = [
        format!("repo={repo}"),
        format!("session={}", dialog.session),
        format!("agent_type={}", dialog.agent_type),
        format!("command={}", dialog.command),
    ];
    client::within(LOG_PATIENCE, move || log::land(&paths, "dialog", &pairs)).unwrap_or_else(
        || {
            Err(Failure::precondition(format!(
                "the daemon did not answer within {}s",
                LOG_PATIENCE.as_secs()
            )))
        },
    )?;
    Ok(())
}

/// The repo a directory belongs to, a worktree's its main repo; the folder's name outside one.
pub(crate) fn repo_name(dir: &Path) -> String {
    let main = dir.ancestors().find_map(|top| {
        let git = GitDir::of(top)?;
        if !git.linked {
            return Some(top.to_path_buf());
        }
        fs::canonicalize(git.path)
            .ok()?
            .parent()
            .map(Path::to_path_buf)
    });
    file_name(main.as_deref().unwrap_or(dir))
}

/// The directory a call runs in: the one its input names, or else the hook's own.
fn call_dir(input: &Value) -> Option<PathBuf> {
    match input.get("cwd").and_then(Value::as_str) {
        Some(cwd) => Some(PathBuf::from(cwd)),
        None => env::current_dir().ok(),
    }
}

/// The subagent-stop rule, with a mark in the runtime dir for each agent this hook sent back, so
/// it lets go only of an agent it kept going itself. Without a place for the mark, an agent kept
/// going by any hook is let go, as nothing could tell this hook's send-back from another's.
fn subagent_stop(input: &Value, templates: &hook::Templates) -> Option<String> {
    let Some(mark) = sent_back_mark(input) else {
        return hook::subagent_stop(input, templates, true);
    };
    let said = hook::subagent_stop(input, templates, mark.exists());
    if said.is_none() {
        let _ = fs::remove_file(&mark);
        return None;
    }
    // A send-back this hook cannot remember could send the agent back forever.
    said.filter(|_| make_mark(&mark))
}

/// Where the mark for the subagent the input names goes; none for a main session.
fn sent_back_mark(input: &Value) -> Option<PathBuf> {
    input["agent_id"].as_str().filter(|id| !id.is_empty())?;
    mark(input, "sent-back")
}

/// Whether the agent the input names was not told of `what` yet; it counts as told from now on.
/// An agent this hook cannot mark is told nothing, or it would be told each time.
fn first_time(input: &Value, what: &str) -> bool {
    mark(input, what).is_some_and(|mark| !mark.exists() && make_mark(&mark))
}

/// The mark of the agent the input names, a session or a subagent of one:
/// `$XDG_RUNTIME_DIR/factory/<what>/`, under the session and agent ids in hex. None without an
/// id or a runtime dir.
fn mark(input: &Value, what: &str) -> Option<PathBuf> {
    let id = |key: &str| input.get(key).and_then(Value::as_str).unwrap_or("");
    let key = format!("{}\0{}", id("session_id"), id("agent_id"));
    // A file name holds 255 bytes, two hex digits a byte.
    if key.len() == 1 || key.len() > 120 {
        return None;
    }
    let name: String = key.bytes().map(|b| format!("{b:02x}")).collect();
    Some(paths::runtime_dir()?.join(what).join(name))
}

/// Whether `mark` is there now.
fn make_mark(mark: &Path) -> bool {
    mark.parent().is_some_and(|dir| {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .is_ok()
    }) && fs::write(mark, "").is_ok()
}

/// Where the harness and the sessions are on this machine, for the harness guards: the home
/// directory, the config's harness checkout (read only when a rule asks), and the file system's
/// symlinks.
struct Machine {
    config_dir: PathBuf,
}

impl hook::Places for Machine {
    fn home(&self) -> Option<PathBuf> {
        env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .map(PathBuf::from)
    }

    fn harness(&self) -> PathBuf {
        config::harness_checkout(&self.config_dir)
    }

    fn worktrees(&self) -> Option<PathBuf> {
        Some(self.home()?.join(paths::WORKTREES))
    }

    fn resolve(&self, path: &Path) -> Option<PathBuf> {
        resolve(path)
    }
}

/// An absolute `path` with every symlink on it resolved: the deepest ancestor that exists (that
/// the kernel can resolve), resolved, then the rest of the path, each `..` in it taking the name
/// before it. A path that does not exist yet resolves as where it would be made, and a dangling
/// link as where it points, since a write through it makes that file. None for a relative path.
fn resolve(path: &Path) -> Option<PathBuf> {
    resolve_within(path, MAX_LINK_HOPS)
}

/// How many dangling links [`resolve`] follows one after another, as the kernel's own limit on
/// links in a path: a loop ends there, and the path resolves as if the last link were a file.
const MAX_LINK_HOPS: u32 = 40;

fn resolve_within(path: &Path, hops: u32) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let parts: Vec<Component> = path.components().collect();
    (1..=parts.len()).rev().find_map(|keep| {
        let head: PathBuf = parts[..keep].iter().collect();
        let mut real = match fs::canonicalize(&head) {
            Ok(real) => real,
            // A link whose target is missing: judged where it points, read against its folder.
            Err(_) if hops > 0 => {
                let to = fs::read_link(&head).ok()?;
                resolve_within(&head.parent()?.join(to), hops - 1)?
            }
            Err(_) => return None,
        };
        for part in &parts[keep..] {
            match part {
                Component::ParentDir => {
                    real.pop();
                }
                Component::Normal(name) => real.push(name),
                _ => {}
            }
        }
        Some(real)
    })
}

/// A line of context for the model beside a call that runs.
fn hint(line: &str) -> Value {
    json!({"hookSpecificOutput": {
        "hookEventName": "PreToolUse",
        "additionalContext": line,
    }})
}

fn deny(reason: &str) -> Value {
    json!({"hookSpecificOutput": {
        "hookEventName": "PreToolUse",
        "permissionDecision": "deny",
        "permissionDecisionReason": reason,
    }})
}

/// The refusal for a commit, in any of its repositories, whose staged diff adds a private
/// address from the owner's list, or a push whose commits do. A diff that cannot be read is refused
/// too: the hook cannot say it is clean, and the line says how to look. A call in a repository
/// the hook cannot work out fails with exit 2, which blocks it, but for a REPL script's commit: that
/// is checked for its words alone, and the push checks the rest.
fn leak(input: &Value, actions: &[GitAction]) -> Result<Option<String>, Failure> {
    // Read for its refusal of a config that still holds the list.
    config::hook_settings(&paths::config_dir())?;
    let addresses = private_addresses()?;
    if addresses.is_empty() {
        return Ok(None);
    }
    // A script's folders can be in variables that this script or an earlier one of its session set.
    let script = input["tool_name"] == "REPL";
    let filled;
    let actions = if script {
        let earlier = LazyCell::new(|| earlier_scripts(input));
        let code = input["tool_input"]["code"].as_str().unwrap_or_default();
        filled = hook::script_actions(code, &|name| hook::given(&earlier, name));
        &filled
    } else {
        actions
    };
    let cwd = call_dir(input);
    for action in actions {
        // What a script commits where the hook cannot look is left to the push, but for its words.
        let leaves = script && action.push.is_none();
        if leaves {
            let words = &action.commit.words;
            let said = hook::private_address("this script", &Staged::default(), words, &addresses);
            if said.is_some() {
                return Ok(said);
            }
        }
        let verb = if action.push.is_some() {
            "push"
        } else {
            "commit"
        };
        if let Some(path) = action.unresolved() {
            if leaves {
                continue;
            }
            let path = redacted(path, &addresses);
            let path = if path.is_empty() { "its path" } else { &path };
            return Err(Failure::usage(format!(
                "the hook cannot tell which repository this git {verb} is in, as {path} is only known when it runs: name it as it is, as in git -C <path> {verb}, then run it again."
            )));
        }
        let Some(cwd) = &cwd else {
            return Err(Failure::usage(format!(
                "the hook cannot tell which repository this git {verb} is in, as the call has no working directory: name it, as in git -C <path> {verb}, then run it again."
            )));
        };
        let dir = match &action.dir {
            Some(dir) => cwd.join(expand_home(dir)),
            None => cwd.clone(),
        };
        let at = |path: &Option<String>| path.as_deref().map(|p| cwd.join(expand_home(p)));
        let repo = GitRepo::at(&dir).pointed_at(at(&action.git_dir), at(&action.work_tree));
        // Pointed elsewhere, only git knows which repository that is.
        let name = if action.git_dir.is_some() || action.work_tree.is_some() {
            repo.name().unwrap_or_else(|_| repo_name(&dir))
        } else {
            repo_name(&dir)
        };
        let reason = match &action.push {
            Some(push) => repo
                .sent(push)
                .map(|sent| hook::pushed_address(&name, &sent, &addresses)),
            None => repo.staged(action).map(|staged| {
                let words = commit_words(&dir, &action.commit);
                hook::private_address(&name, &staged, &words, &addresses)
            }),
        };
        if leaves && reason.is_err() && repo.git_dir().is_err() {
            continue;
        }
        let reason = reason.map_err(|e| {
            // Only once git has failed: the check costs a call that a clean commit need not make.
            if repo.git_dir().is_err() {
                let place = redacted(&dir.display().to_string(), &addresses);
                return Failure::usage(format!(
                    "the hook found no repository for this git {verb} at {place}: run it in the repository, or name it, as in git -C <path> {verb}."
                ));
            }
            if e.0.starts_with(TOO_MUCH) {
                return Failure::precondition(format!(
                    "The hook can't check so much at once ({}): run git add in a command of its own, then commit.",
                    redacted(&e.0, &addresses)
                ));
            }
            // What git said goes along unless it carries an address.
            let why = e.to_string();
            let why = format!(" ({})", why.lines().next().unwrap_or_default());
            let why = redacted(&why, &addresses);
            let what = if action.push.is_some() {
                "this push would send"
            } else {
                "would be committed"
            };
            Failure::precondition(format!(
                "The hook could not read what {what}{why}: run git -C <the repository> status to see why, then {verb} again."
            ))
        })?;
        if reason.is_some() {
            return Ok(reason);
        }
    }
    Ok(None)
}

/// The REPL scripts the agent behind a call ran before it, oldest first, from its transcript; none
/// when that cannot be read.
fn earlier_scripts(input: &Value) -> Vec<String> {
    let Some(log) = input["transcript_path"].as_str() else {
        return Vec::new();
    };
    let mut log = PathBuf::from(log);
    if let Some(agent) = input["agent_id"].as_str().filter(|id| !id.is_empty()) {
        log.set_extension("");
        log.push(format!("subagents/agent-{agent}.jsonl"));
    }
    if !log.is_file() {
        return Vec::new();
    }
    let text = fs::read(log).unwrap_or_default();
    let mut scripts = Vec::new();
    for line in String::from_utf8_lossy(&text).lines() {
        // A session's log can be 100 MB, and few of its lines hold a script.
        if !line.contains(r#""name":"REPL""#) {
            continue;
        }
        let entry: Value = serde_json::from_str(line).unwrap_or_default();
        for used in entry["message"]["content"].as_array().into_iter().flatten() {
            if used["name"] == "REPL"
                && let Some(code) = used["input"]["code"].as_str()
            {
                scripts.push(code.to_owned());
            }
        }
    }
    scripts
}

/// What the commit's message and named author are made of: the words on the line, and the files it
/// reads them from. A file the command itself writes is not there yet: the push checks the commit.
fn commit_words(dir: &Path, commit: &Commit) -> Vec<String> {
    let mut words = commit.words.clone();
    words.extend(commit.files.iter().filter_map(|file| {
        let path = dir.join(expand_home(file));
        // Only a file that ends: `-F /dev/zero` never would.
        fs::metadata(&path).ok().filter(fs::Metadata::is_file)?;
        let text = fs::read(path).ok()?;
        Some(String::from_utf8_lossy(&text).into_owned())
    }));
    words
}

/// The owner's private addresses; none without the list, which turns the guard off. A list that
/// is there and cannot be read refuses the call, as a clean commit cannot be told from a leak.
fn private_addresses() -> Result<Vec<String>, Failure> {
    let path = paths::private_addresses();
    let text = private_list(&path).map_err(|e| {
        Failure::precondition(format!(
            "The hook could not read the private-address list {} ({e}): make it a file that you alone can read (chmod 600), then try again.",
            path.display()
        ))
    })?;
    Ok(text.map_or_else(Vec::new, |text| hook::address_list(&text).addresses))
}

/// The text of the private-address list at `path`; none when nothing is there. A link to nothing,
/// at `path` or at a folder it is in, is a list that cannot be read.
pub(crate) fn private_list(path: &Path) -> io::Result<Option<String>> {
    match fs::metadata(path) {
        Ok(meta) if meta.is_file() => fs::read_to_string(path).map(Some),
        // A pipe would block the hook.
        Ok(_) => Err(io::Error::other("not a plain file")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let dangling = path.ancestors().any(|at| at.is_symlink() && !at.exists());
            if dangling {
                Err(io::Error::other("a link to nothing"))
            } else {
                Ok(None)
            }
        }
        Err(e) => Err(e),
    }
}

/// `text`, or nothing in its place when it carries one of the private `addresses`.
fn redacted(text: &str, addresses: &[String]) -> String {
    if hook::mentions_private(text, addresses) {
        String::new()
    } else {
        text.to_owned()
    }
}

fn read_input() -> Result<Value, Failure> {
    let bad = |why: &str| {
        Failure::precondition(format!(
            "hook input is not a JSON object ({why}); Claude Code sends the call on stdin"
        ))
    };
    let mut text = String::new();
    io::stdin()
        .read_to_string(&mut text)
        .map_err(|e| bad(&e.to_string()))?;
    match serde_json::from_str::<Value>(&text) {
        Ok(input @ Value::Object(_)) => Ok(input),
        Ok(_) => Err(bad("another JSON value")),
        Err(e) => Err(bad(&e.to_string())),
    }
}

fn escape_set() -> bool {
    env::var_os(hook::ESCAPE).is_some_and(|value| !value.is_empty() && value != "0")
}
