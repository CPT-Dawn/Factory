//! The live harness guards (#276). Sessions run with permission prompts off, so these two rules
//! are what stand between a lead and the harness every session runs on:
//!
//! - a session outside the harness checkout may not `Edit`, `Write` or `NotebookEdit` a file
//!   under a protected root: the checkout itself, or one of [`HOME_ROOTS`];
//! - a session in a herdr worktree, a lead's, may not run `ssh`, `scp` or `sftp`.
//!
//! The rules read the call; where a path leads comes from [`Places`], which the caller fills from
//! the file system and the config, so the rules stay pure.

use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use super::{commands, js, shell};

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
    /// The root herdr makes worktrees under, a lead's session in each, not yet resolved.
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
    /// For a root under the home directory, its path relative to home.
    under_home: Option<&'static str>,
}

/// The refusal for an `Edit`, `Write` or `NotebookEdit` whose target lies under a protected
/// root, from a session whose `cwd` lies outside the harness checkout. Both are resolved through
/// [`Places::resolve`], and the target is judged by its tidied text too, as written and as
/// resolved, against each root as configured and as resolved: the write tools tidy `.` and `..`
/// away by text. A call the hook cannot place, with no `cwd` or a target that does not
/// resolve, is refused only when the target's own text names a protected root.
pub fn harness_write(input: &Value, places: &impl Places) -> Option<String> {
    let tool = input.get("tool_name")?.as_str()?;
    if !WRITE_TOOLS.contains(&tool) {
        return None;
    }
    let params = input.get("tool_input")?;
    let text = TARGET_FIELDS
        .iter()
        .find_map(|field| params.get(field)?.as_str())?;
    let home = places.home();
    let checkout = places.harness();
    let roots = roots(&checkout, home.as_deref());
    let target = expand_tilde(text, home.as_deref());
    let cwd = cwd(input);
    // Judged both ways: where the disk takes it, and where its text lands once `.` and `..` are
    // tidied away, as the Edit and Write tools tidy it before they write. A `..` after a folder
    // that does not exist, or after a symlinked one, goes where the text says, and that place is
    // followed through its own symlinks too.
    let joined = cwd.map(|cwd| cwd.join(&target));
    let resolved = joined.as_deref().and_then(|path| places.resolve(path));
    let tidied = joined.as_deref().map(lexical);
    let tidied_resolved = tidied.as_deref().and_then(|path| places.resolve(path));
    let lands = |root: &Root| {
        let configured = lexical(&root.path);
        let real = places
            .resolve(&root.path)
            .unwrap_or_else(|| configured.clone());
        let under = |path: &Option<PathBuf>, roots: &[&PathBuf]| {
            path.as_ref()
                .is_some_and(|path| roots.iter().any(|root| path.starts_with(root)))
        };
        under(&resolved, &[&real])
            || under(&tidied_resolved, &[&real])
            || under(&tidied, &[&configured, &real])
    };
    let root = roots
        .iter()
        .find(|root| lands(root))
        .or_else(|| resolved.is_none().then(|| named(&target, &roots)).flatten())?;
    let inside = cwd
        .and_then(|cwd| places.resolve(cwd))
        .zip(places.resolve(&checkout))
        .is_some_and(|(cwd, checkout)| cwd.starts_with(checkout));
    (!inside).then(|| {
        format!(
            "{tool} on {text} is refused: it lies under {}, the live harness, which only a session in {} changes. Make the change in a worktree of the harness repo, or leave it to the owner in your report.",
            root.shown,
            checkout.display()
        )
    })
}

/// The programs that reach another host. git starts ssh itself and is not one of them.
const REMOTE_SHELLS: &[&str] = &["ssh", "scp", "sftp"];

/// The refusal for a `Bash` call, or a REPL `$` call, that runs `ssh`, `scp` or `sftp` from a
/// session whose resolved `cwd` lies under the herdr worktrees root: a lead's. A call the hook
/// cannot place, with no `cwd` or one that does not resolve, passes.
pub fn lead_ssh(input: &Value, places: &impl Places) -> Option<String> {
    let params = input.get("tool_input")?;
    let text = |key: &str| params.get(key)?.as_str();
    let (program, line) = match input.get("tool_name")?.as_str()? {
        "Bash" => (remote_shell(text("command")?)?, None),
        "REPL" => js::shell_calls(text("code")?)
            .iter()
            .find_map(|call| Some((remote_shell(&call.text)?, Some(call.line))))?,
        _ => return None,
    };
    let cwd = places.resolve(cwd(input)?)?;
    let root = places.resolve(&places.worktrees()?)?;
    if !cwd.starts_with(root) {
        return None;
    }
    let reason = format!(
        "{program} is refused in a lead's worktree: a lead reaches no other host. git push and fetch still work, as git runs ssh itself; leave any other remote step to the owner in your report."
    );
    Some(match line {
        Some(line) => format!("REPL line {line}: {reason}"),
        None => reason,
    })
}

/// The first of [`REMOTE_SHELLS`] a command line runs as a program, not as an argument.
fn remote_shell(command: &str) -> Option<&'static str> {
    commands(command).iter().find_map(|words| {
        let call = shell::invocation(words)?;
        REMOTE_SHELLS.iter().find(|p| **p == call.program).copied()
    })
}

/// The call's working directory, if it gives one.
fn cwd(input: &Value) -> Option<&Path> {
    input
        .get("cwd")
        .and_then(Value::as_str)
        .filter(|cwd| !cwd.is_empty())
        .map(Path::new)
}

/// The protected roots, as configured: the harness checkout, then [`HOME_ROOTS`] when the home
/// directory is known.
fn roots(checkout: &Path, home: Option<&Path>) -> Vec<Root> {
    let checkout = Root {
        path: checkout.to_path_buf(),
        shown: checkout.display().to_string(),
        under_home: None,
    };
    let home_roots = HOME_ROOTS.iter().map(|rel| Root {
        path: home.map_or_else(|| PathBuf::from("~").join(rel), |home| home.join(rel)),
        shown: format!("~/{rel}"),
        under_home: Some(rel),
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

/// The root a target's own text names, read without the file system: an absolute path under a
/// root as configured, or a relative one that holds a home root's path whole, as
/// `.claude/settings.json` or `../.ssh/config` do.
fn named<'a>(target: &Path, roots: &'a [Root]) -> Option<&'a Root> {
    let target = lexical(target);
    if target.is_absolute() {
        return roots
            .iter()
            .find(|root| root.path.is_absolute() && target.starts_with(lexical(&root.path)));
    }
    let parts: Vec<Component> = target.components().collect();
    roots.iter().find(|root| {
        root.under_home.is_some_and(|rel| {
            let wanted: Vec<Component> = Path::new(rel).components().collect();
            parts
                .windows(wanted.len())
                .any(|run| run == wanted.as_slice())
        })
    })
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
