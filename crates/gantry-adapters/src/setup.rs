//! A new worktree's setup command, run with `sh` in the worktree: installing its dependencies
//! before a lead starts in it.

use std::fs::File;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::process;

/// The `sh` on PATH, which runs a worktree's setup.
pub struct Sh;

impl Sh {
    /// Runs `command` in `dir`, its stdout and stderr in `log`. It and all it started are
    /// killed once `timeout` has gone by, and whatever it left running when it exited is killed
    /// then. Why it failed, in one line.
    pub fn run(
        &self,
        dir: &Path,
        command: &str,
        log: &Path,
        timeout: Duration,
    ) -> Result<(), String> {
        let unwritable = |e: std::io::Error| format!("cannot write {}: {e}", log.display());
        let out = File::create(log).map_err(unwritable)?;
        let err = out.try_clone().map_err(unwritable)?;
        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg(command)
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err);
        let output = process::run_swept(cmd, timeout).map_err(|e| e.to_string())?;
        match output.status.code() {
            Some(0) => Ok(()),
            Some(code) => Err(format!("exit {code}")),
            None => Err(String::from("killed by a signal")),
        }
    }
}
