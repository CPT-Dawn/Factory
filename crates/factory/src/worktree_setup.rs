//! Readying a new worktree before work starts in it: its dependencies installed by the setup
//! command its repo's config names or, for a repo with a `bun.lock`, by `bun install`. A lead's
//! is readied by its spawn, which reports a failed setup and starts the lead all the same; a
//! ticket's by `factory worktree setup`, which exits 10 naming the log.

use std::fs;
use std::path::{Path, PathBuf};

use factory_adapters::git::{GitRepo, Repo};
use factory_adapters::setup::{SetupShell, Sh};
use factory_core::exit::Exit;
use factory_core::lead::{self, SETUP_TIMEOUT};
use serde_json::json;

use crate::config;
use crate::output::{Done, Failure, LINE_LIMIT};
use crate::paths::Paths;
use crate::protocol::SetupReport;

/// `factory worktree setup PATH`: readies the worktree at `path` as a lead's spawn readies its
/// own, with its output in `factory-setup.log` in the worktree's own git dir, which no other
/// worktree shares and which goes when the worktree does.
pub fn setup(path: &Path) -> Result<Done, Failure> {
    let paths = Paths::from_env()?;
    let not_worktree = |why: &dyn std::fmt::Display| {
        Failure::precondition(format!(
            "{} is not a git worktree ({why}); pass the path of the worktree to set up",
            path.display()
        ))
    };
    if !path.is_dir() {
        return Err(not_worktree(&"no such directory"));
    }
    // A git hook's GIT_DIR must not stand in for the worktree named.
    let git = GitRepo::at(path).found_from_dir();
    let worktree = git.toplevel().map_err(|e| not_worktree(&e))?;
    let repo = git.name().map_err(|e| not_worktree(&e))?;
    let log = git.git_dir().map_err(|e| not_worktree(&e))?.join(SETUP_LOG);
    let configured = config::lead_setup(&paths)?.setup.get(&repo).cloned();
    let report = ready(&Sh, &worktree, configured.as_deref(), &log);
    let shown = worktree.display();
    let body = json!({"worktree": shown.to_string(), "repo": repo, "setup": report});
    let Some(report) = report else {
        let why = if configured.is_some() {
            format!("[lead.setup] disables setup for {repo}")
        } else {
            format!("no [lead.setup] for {repo}, no bun.lock")
        };
        return Ok(Done::new(
            format!("{shown}: nothing to set up ({why})"),
            body,
        ));
    };
    let log = &report.log;
    // The line, from its worktree and command, if it has them, and its advice on a failure.
    let say = |at: Option<&str>, command: Option<&str>, advise: bool| {
        let at = at.map(|at| format!("{at}: ")).unwrap_or_default();
        let command = command.map(|c| format!(" `{c}`")).unwrap_or_default();
        match &report.reason {
            None => format!("{at}setup{command} ok; log {log}"),
            Some(reason) if advise => {
                format!("{at}setup{command} failed ({reason}); read {log}, mend it, rerun")
            }
            Some(reason) => format!("{at}setup{command} failed ({reason}); read {log}"),
        }
    };
    let worktree = shown.to_string();
    let least = say(None, None, false);
    // What gives way to the limit, in turn: the command, the worktree, the advice. The log
    // stays, as the contract's file named when there is more.
    let line = fitted(&report.command, |c| say(Some(&worktree), Some(c), true))
        .or_else(|| fitted(&report.command, |c| say(None, Some(c), true)))
        .or_else(|| Some(say(None, None, true)).filter(|l| l.chars().count() <= LINE_LIMIT))
        .unwrap_or(least);
    let mut done = Done::new(line, body);
    if report.reason.is_some() {
        done.exit = Exit::NeedsAttention;
    }
    // The line's point is the log it names; a cut would lose it.
    done.whole = true;
    Ok(done)
}

/// The line `line` makes of `command` within [`LINE_LIMIT`], the command cut short (ending in
/// `…`) to fit; none when the rest of the line leaves no room for a character of it.
fn fitted(command: &str, line: impl Fn(&str) -> String) -> Option<String> {
    let command = command.trim().replace('\n', " ");
    let room = LINE_LIMIT.checked_sub(line("").chars().count())?;
    if command.chars().count() <= room {
        return Some(line(&command));
    }
    if room < 2 {
        return None;
    }
    let mut cut: String = command.chars().take(room - 1).collect();
    cut.push('…');
    Some(line(&cut))
}

/// What `factory worktree setup` names its log in the worktree's git dir.
const SETUP_LOG: &str = "factory-setup.log";

/// Runs the setup `worktree` needs, if any, with `sh`, its output in `log`.
pub async fn run(
    worktree: PathBuf,
    configured: Option<String>,
    log: PathBuf,
) -> Option<SetupReport> {
    let named = log.to_string_lossy().into_owned();
    tokio::task::spawn_blocking(move || ready(&Sh, &worktree, configured.as_deref(), &log))
        .await
        .unwrap_or_else(|e| {
            Some(SetupReport {
                command: String::from("setup"),
                outcome: String::from("failed"),
                reason: Some(format!("its runner was lost: {e}")),
                log: named,
            })
        })
}

/// Runs the setup `worktree` needs through `shell`; none when it needs none.
fn ready(
    shell: &impl SetupShell,
    worktree: &Path,
    configured: Option<&str>,
    log: &Path,
) -> Option<SetupReport> {
    let Some(command) = lead::setup_command(configured, worktree.join("bun.lock").is_file()) else {
        // A log left by an earlier lead of this name would read as this one's.
        let _ = fs::remove_file(log);
        return None;
    };
    let ran = shell.run(worktree, &command, log, SETUP_TIMEOUT);
    Some(SetupReport {
        command,
        outcome: String::from(if ran.is_ok() { "ok" } else { "failed" }),
        reason: ran.err(),
        log: log.to_string_lossy().into_owned(),
    })
}
