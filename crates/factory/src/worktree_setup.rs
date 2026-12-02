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

#[cfg(test)]
mod tests {
    use factory_adapters::setup::FakeSetup;

    use super::*;

    #[test]
    fn a_failure_the_shell_reports_is_the_setups_reason() {
        let shell = FakeSetup::answering(Err(String::from("exit 1")));
        let worktree = Path::new("/nowhere/cart");

        let setup = ready(
            &shell,
            worktree,
            Some("make deps"),
            Path::new("/nowhere/cart.log"),
        );

        let setup = setup.expect("a configured setup runs");
        assert_eq!(setup.command, "make deps");
        assert_eq!(setup.outcome, "failed");
        assert_eq!(setup.reason.as_deref(), Some("exit 1"));
        assert_eq!(
            *shell.runs.lock().unwrap(),
            [(worktree.to_path_buf(), String::from("make deps"))]
        );
    }

    #[test]
    fn a_worktree_needing_no_setup_runs_nothing() {
        let shell = FakeSetup::answering(Ok(()));

        let setup = ready(
            &shell,
            Path::new("/nowhere/cart"),
            None,
            Path::new("/nowhere/cart.log"),
        );

        assert!(setup.is_none());
        assert!(shell.runs.lock().unwrap().is_empty());
    }
}
