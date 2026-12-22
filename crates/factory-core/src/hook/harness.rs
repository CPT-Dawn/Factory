//! The live harness guards (#276). Sessions run with permission prompts off, so these rules
//! are what stand between an unattended session and the harness every session runs on:
//!
//! - a session in a worktree, one whose `cwd` lies under the herdr worktrees root, may not `Edit`,
//!   `Write` or `NotebookEdit` a file under a protected root: the harness checkout, or one of
//!   [`HOME_ROOTS`];
//! - a session in a worktree may not run `ssh`, `scp` or `sftp`;
//! - neither it nor a subagent may run `op`, whose approval prompt only the owner can answer.
//!
//! An attended session anywhere else passes all three: the owner edits the harness on purpose,
//! from any repo.
//!
//! The rules read the call; where a path leads comes from [`Places`], which the caller fills from
//! the file system and the config, so the rules stay pure.

use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use super::shell::{self, Part};
use super::{commands, js};

/// The protected roots under the home directory, beside the harness checkout. The rest of
/// `~/.claude` stays writable: agents keep memory files under `~/.claude/projects`.
pub const HOME_ROOTS: &[&str] = &[
    ".claude/settings.json",
    ".claude/settings.local.json",
    ".claude/CLAUDE.md",
    ".claude/hooks",
    ".claude/agents",
    ".claude/skills",
    ".codex",
    ".agents",
    ".gemini/config",
    ".ssh",
    ".gitconfig",
    ".config/git",
    ".config/gh",
    ".config/factory",
    ".config/systemd/user",
    ".config/environment.d",
    ".local/bin",
];

/// Where the harness and the sessions are, as the machine says.
pub trait Places {
    /// The home directory, if known.
    fn home(&self) -> Option<PathBuf>;
    /// The harness checkout as configured (`[stats] dotfiles`), not yet resolved.
    fn harness(&self) -> PathBuf;
    /// The root herdr makes worktrees under, an agent's session in each, not yet resolved.
    fn worktrees(&self) -> Option<PathBuf>;
    /// An absolute `path` with every symlink on it resolved: the deepest ancestor that exists,
    /// resolved, then the rest. None when it cannot be resolved.
    fn resolve(&self, path: &Path) -> Option<PathBuf>;
}

/// The tools that write a file, and the fields that name it.
const WRITE_TOOLS: &[&str] = &["Edit", "Write", "NotebookEdit"];
const TARGET_FIELDS: &[&str] = &["file_path", "notebook_path"];

/// A protected root: where it is, before links are resolved, and how a refusal names it.
struct Root {
    path: PathBuf,
    shown: String,
}

/// The refusal for an `Edit`, `Write` or `NotebookEdit` from a session in a worktree (see
/// [`worktree_session`]) whose target lies under a protected root. The target is judged every way
/// it can land: resolved through [`Places::resolve`], and by its text with `.` and `..` tidied
/// away, as written and as resolved, against each root as configured and as resolved, since the
/// write tools tidy `.` and `..` away by text. A call from any other session passes, and so does
/// one the hook cannot place.
pub fn harness_write(input: &Value, places: &impl Places) -> Option<String> {
    let tool = input.get("tool_name")?.as_str()?;
    if !WRITE_TOOLS.contains(&tool) {
        return None;
    }
    let params = input.get("tool_input")?;
    let text = TARGET_FIELDS
        .iter()
        .find_map(|field| params.get(field)?.as_str())?;
    let cwd = worktree_session(input, places)?;
    let home = places.home();
    let roots = roots(&places.harness(), home.as_deref());
    let joined = cwd.join(expand_tilde(text, home.as_deref()));
    let resolved = places.resolve(&joined);
    let tidied = lexical(&joined);
    let tidied_resolved = places.resolve(&tidied);
    let root = roots.iter().find(|root| {
        let configured = lexical(&root.path);
        let real = places
            .resolve(&root.path)
            .unwrap_or_else(|| configured.clone());
        [&resolved, &tidied_resolved]
            .into_iter()
            .flatten()
            .any(|path| path.starts_with(&real))
            || tidied.starts_with(&configured)
            || tidied.starts_with(&real)
    })?;
    Some(format!(
        "{tool} on {text} is refused: it lies under {}, the live harness, which a session in a worktree does not change. Name the change in your report for the owner instead.",
        root.shown
    ))
}

/// The programs that reach another host. git starts ssh itself and is not one of them.
const REMOTE_SHELLS: &[&str] = &["ssh", "scp", "sftp"];

/// The refusal for a `Bash` call, or a REPL `$` call, that runs `ssh`, `scp` or `sftp` from a
/// session whose resolved `cwd` lies under the herdr worktrees root. A call the hook cannot
/// place, with no `cwd` or one that does not resolve, passes.
pub fn worktree_ssh(input: &Value, places: &impl Places) -> Option<String> {
    let (program, line) = in_shell_text(input, remote_shell)?;
    worktree_session(input, places)?;
    let reason = format!(
        "{program} is refused: a session in a worktree reaches no other host. git push and fetch still work, as git runs ssh itself; leave any other remote step to the owner in your report."
    );
    Some(at_line(line, reason))
}

/// The first of [`REMOTE_SHELLS`] a command line runs as a program, not as an argument.
fn remote_shell(command: &str) -> Option<&'static str> {
    commands(command).iter().find_map(|words| {
        let call = shell::invocation(words)?;
        REMOTE_SHELLS.iter().find(|p| **p == call.program).copied()
    })
}

/// The refusal for a `Bash` call, or a REPL `$` call, that runs `op`, 1Password's CLI, where
/// nobody can answer the approval prompt it raises: from a subagent, or from a session under the
/// herdr worktrees root. `op --version`, `op --help` and a command's own `--help` raise none.
pub fn unattended_op(input: &Value, places: &impl Places) -> Option<String> {
    let (_, line) = in_shell_text(input, |command| raises_op_prompt(command).then_some(()))?;
    if !is_subagent(input) {
        worktree_session(input, places)?;
    }
    Some(at_line(line, OP.to_owned()))
}

const OP: &str = "op raises an approval prompt that only the owner can answer, so it is refused here: read the files `dots secrets pull` wrote, or report the missing secret.";

/// Whether a command line runs `op` for more than its version or its help, a `"$(op read …)"` in
/// it included.
fn raises_op_prompt(command: &str) -> bool {
    let line = shell::line(command);
    line.quoted_scripts
        .iter()
        .any(|script| raises_op_prompt(script))
        || line.parts.iter().any(|part| match part {
            Part::Command(words) => runs_op(words),
            _ => false,
        })
}

/// [`raises_op_prompt`] for one simple command.
fn runs_op(words: &[String]) -> bool {
    let Some(call) = shell::invocation(words) else {
        return false;
    };
    if let Some(script) = shell::shell_script(&call) {
        return raises_op_prompt(script);
    }
    let before = &words[..words.len() - call.args.len()];
    // `command -v op` only looks for it.
    let looked_up = before
        .windows(2)
        .any(|pair| pair[0] == "command" && matches!(pair[1].as_str(), "-v" | "-V"));
    // What follows `--` is the command `op run` runs, whose `--help` is not op's.
    let help = call
        .args
        .iter()
        .take_while(|arg| *arg != "--")
        .any(|arg| arg == "--help");
    let version = call.args.first().is_some_and(|arg| arg == "--version");
    call.program == "op" && !(looked_up || help || version)
}

/// Whether a subagent made the call: Claude Code names its agent in the hook's input.
fn is_subagent(input: &Value) -> bool {
    ["agent_id", "agent_type"].iter().any(|field| {
        input
            .get(field)
            .and_then(Value::as_str)
            .is_some_and(|agent| !agent.is_empty())
    })
}

/// What `find` finds in the shell text a `Bash` call or a REPL script's `$` calls run, with the
/// script's line for the latter.
fn in_shell_text<T>(input: &Value, find: impl Fn(&str) -> Option<T>) -> Option<(T, Option<usize>)> {
    let params = input.get("tool_input")?;
    let text = |key: &str| params.get(key)?.as_str();
    match input.get("tool_name")?.as_str()? {
        "Bash" => Some((find(text("command")?)?, None)),
        "REPL" => js::shell_calls(text("code")?)
            .iter()
            .find_map(|call| Some((find(&call.text)?, Some(call.line)))),
        _ => None,
    }
}

/// `reason`, led by the REPL script's line it is about, if any.
fn at_line(line: Option<usize>, reason: String) -> String {
    match line {
        Some(line) => format!("REPL line {line}: {reason}"),
        None => reason,
    }
}

/// The call's `cwd`, resolved, when its session is in a worktree: the `cwd` lies under the herdr
/// worktrees root once both are resolved. None for any other session, and for one the hook cannot
/// place, with no `cwd` or one that does not resolve.
fn worktree_session(input: &Value, places: &impl Places) -> Option<PathBuf> {
    let cwd = input
        .get("cwd")
        .and_then(Value::as_str)
        .filter(|cwd| !cwd.is_empty())?;
    let cwd = places.resolve(Path::new(cwd))?;
    let root = places.resolve(&places.worktrees()?)?;
    cwd.starts_with(root).then_some(cwd)
}

/// The protected roots, as configured: the harness checkout, then [`HOME_ROOTS`] when the home
/// directory is known.
fn roots(checkout: &Path, home: Option<&Path>) -> Vec<Root> {
    let checkout = Root {
        path: checkout.to_path_buf(),
        shown: checkout.display().to_string(),
    };
    let home_roots = home.into_iter().flat_map(|home| {
        HOME_ROOTS.iter().map(move |rel| Root {
            path: home.join(rel),
            shown: format!("~/{rel}"),
        })
    });
    std::iter::once(checkout).chain(home_roots).collect()
}

/// `~` and `~/x` against the home directory; any other path as it is.
fn expand_tilde(path: &str, home: Option<&Path>) -> PathBuf {
    match (path, path.strip_prefix("~/"), home) {
        ("~", _, Some(home)) => home.to_path_buf(),
        (_, Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(path),
    }
}

/// `path` with `.` dropped and each `..` taking the name before it, read as text: `/..` is `/`,
/// and a relative path keeps the `..` it starts with.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match (part, out.components().next_back()) {
            (Component::CurDir, _) | (Component::ParentDir, Some(Component::RootDir)) => {}
            (Component::ParentDir, Some(Component::Normal(_))) => {
                out.pop();
            }
            (other, _) => out.push(other),
        }
    }
    out
}
