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
use crate::output::{Done, Failure};
use crate::paths::Paths;
use crate::protocol::SetupReport;

/// `factory worktree setup PATH`: readies the worktree at `path` as a lead's spawn readies its
/// own, with its output in the state dir's `worktrees/<repo>/<worktree>.setup.log`.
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
    let name = worktree
        .file_name()
        .map_or_else(|| repo.clone(), |name| name.to_string_lossy().into_owned());
    let configured = config::lead_setup(&paths)?.setup.get(&repo).cloned();
    let log = paths.worktree_setup_log(&repo, &name);
    if let Some(dir) = log.parent() {
        fs::create_dir_all(dir).map_err(|e| {
            Failure::precondition(format!(
                "cannot create {}: {e}; check the state dir",
                dir.display()
            ))
        })?;
    }
    let report = ready(&Sh, &worktree, configured.as_deref(), &log);
    let shown = worktree.display();
    let body = json!({"worktree": shown.to_string(), "repo": repo, "setup": report});
    let Some(report) = report else {
        return Ok(Done::new(
            format!("{shown}: nothing to set up (no [lead.setup] for {repo}, no bun.lock)"),
            body,
        ));
    };
    let mut done = match &report.reason {
        None => Done::new(
            format!("{shown}: `{}` ok; log {}", report.command, report.log),
            body,
        ),
        Some(reason) => Done {
            exit: Exit::NeedsAttention,
            ..Done::new(
                format!(
                    "{shown}: setup `{}` failed ({reason}); read {}, mend it and run factory \
                     worktree setup again",
                    report.command, report.log
                ),
                body,
            )
        },
    };
    // The line's point is the log it names; a cut would lose it.
    done.whole = true;
    Ok(done)
}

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
