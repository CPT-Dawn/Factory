//! The user's systemd manager, through `systemctl --user`.

use std::fmt;
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::process;

/// How long one systemctl call may take; stopping a unit waits for it to stop.
const TIMEOUT: Duration = Duration::from_secs(90);

/// Why a systemctl call failed: the call and what systemctl said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemdError(pub String);

impl fmt::Display for SystemdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SystemdError {}

/// The manager `systemctl --user` on PATH reaches.
pub struct Systemctl;

impl Systemctl {
    fn run(args: &[&str]) -> Result<(), SystemdError> {
        let call = format!("systemctl --user {}", args.join(" "));
        let mut cmd = Command::new("systemctl");
        cmd.arg("--user")
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let output =
            process::run(cmd, TIMEOUT).map_err(|e| SystemdError(format!("{call}: {e}")))?;
        if output.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        let said = stderr
            .lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("it failed and said nothing");
        Err(SystemdError(format!("{call} failed: {said}")))
    }

    /// Rereads the unit files.
    pub fn reload(&self) -> Result<(), SystemdError> {
        Systemctl::run(&["daemon-reload"])
    }

    /// Enables `unit` and starts it now.
    pub fn enable_now(&self, unit: &str) -> Result<(), SystemdError> {
        Systemctl::run(&["enable", "--now", unit])
    }

    /// Disables `unit`, so it no longer starts with the session.
    pub fn disable(&self, unit: &str) -> Result<(), SystemdError> {
        Systemctl::run(&["disable", unit])
    }

    /// Stops `units`, waiting until they have stopped.
    pub fn stop(&self, units: &[&str]) -> Result<(), SystemdError> {
        let mut args = vec!["stop"];
        args.extend_from_slice(units);
        Systemctl::run(&args)
    }
}
