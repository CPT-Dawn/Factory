//! Readying a lead's new worktree before Claude starts in it: its dependencies installed by the
//! setup command its repo's config names or, for a repo with a `bun.lock`, by `bun install`.
//! A setup that fails is reported, and the lead starts all the same.

use std::fs;
use std::path::{Path, PathBuf};

use factory_adapters::setup::{SetupShell, Sh};
use factory_core::lead::{self, SETUP_TIMEOUT};

use crate::protocol::SetupReport;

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
