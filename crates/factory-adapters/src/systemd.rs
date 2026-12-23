//! The user's systemd manager, through `systemctl --user`, and the scopes a job's command runs in.

use std::fmt;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::cgroup::manager_cgroup;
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

/// The slice the scopes are in: `factory install` gives it less CPU weight than the desktop.
const SLICE: &str = "factory.slice";

/// A scope unit of the user's manager: a command and every process it starts, in one cgroup that
/// none of them leaves by starting a session of its own.
pub struct Scope(pub String);

impl Scope {
    /// The command line that runs `argv` in the scope as a child of its caller, with its stdio,
    /// environment and exit code: `systemd-run` makes the scope and then becomes `argv`. `env`
    /// gives a program that is not there the shell's exit code, 127, where systemd-run says 1.
    pub fn command(&self, description: &str, argv: &[String]) -> Vec<String> {
        let mut line: Vec<String> = [
            "systemd-run",
            "--user",
            "--scope",
            "--quiet",
            "--collect",
            "--expand-environment=no",
        ]
        .map(str::to_owned)
        .into();
        line.extend([
            format!("--slice={SLICE}"),
            format!("--unit={}", self.0),
            format!("--description={description}"),
        ]);
        line.extend(["--", "env", "--"].map(str::to_owned));
        line.extend_from_slice(argv);
        line
    }

    fn cgroup(&self) -> PathBuf {
        manager_cgroup().join(SLICE).join(&self.0)
    }

    /// Whether a process of it runs: systemd removes a scope as its last one exits.
    pub fn runs(&self) -> bool {
        self.cgroup().exists()
    }

    /// Its cgroup's `memory.stat`, over all its processes; none when it doesn't run.
    pub fn memory_stat(&self) -> Option<String> {
        fs::read_to_string(self.cgroup().join("memory.stat")).ok()
    }

    /// Kills every process of it.
    pub fn kill(&self) -> Result<(), SystemdError> {
        Systemctl::run(&["kill", "--signal=SIGKILL", &self.0])
    }
}
