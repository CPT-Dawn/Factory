//! Readying a lead's new worktree before Claude starts in it: its dependencies installed by the
//! setup command its repo's config names or, for a repo with a `bun.lock`, by `bun install`.
//! A setup that fails is reported, and the lead starts all the same.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use factory_adapters::process;
use factory_core::lead::{self, SETUP_TIMEOUT};

use crate::protocol::SetupReport;

/// Runs the setup `worktree` needs, if any, with its output in `log`.
pub async fn run(
    worktree: PathBuf,
    configured: Option<String>,
    log: PathBuf,
) -> Option<SetupReport> {
    let named = log_name(&log);
    tokio::task::spawn_blocking(move || ready(&worktree, configured.as_deref(), &log))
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

fn ready(worktree: &Path, configured: Option<&str>, log: &Path) -> Option<SetupReport> {
    let Some(command) = lead::setup_command(configured, worktree.join("bun.lock").is_file()) else {
        // A log left by an earlier lead of this name would read as this one's.
        let _ = fs::remove_file(log);
        return None;
    };
    let ran = attempt(worktree, &command, log);
    Some(SetupReport {
        command,
        outcome: String::from(if ran.is_ok() { "ok" } else { "failed" }),
        reason: ran.err(),
        log: log_name(log),
    })
}

fn log_name(log: &Path) -> String {
    log.to_string_lossy().into_owned()
}

/// Runs `command` with `sh` in `worktree`, in a process group that is killed whole if it
/// outlives [`SETUP_TIMEOUT`]; why it failed, in one line.
fn attempt(worktree: &Path, command: &str, log: &Path) -> Result<(), String> {
    let unwritable = |e: std::io::Error| format!("cannot write {}: {e}", log.display());
    let out = File::create(log).map_err(unwritable)?;
    let err = out.try_clone().map_err(unwritable)?;
    let mut cmd = Command::new("sh");
    cmd.arg("-c")
        .arg(command)
        .current_dir(worktree)
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err);
    let output = process::run(cmd, SETUP_TIMEOUT).map_err(|e| e.to_string())?;
    match output.status.code() {
        Some(0) => Ok(()),
        Some(code) => Err(format!("exit {code}")),
        None => Err(String::from("killed by a signal")),
    }
}
