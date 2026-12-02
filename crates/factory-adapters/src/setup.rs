//! A new worktree's setup command, run with `sh` in the worktree: installing its dependencies
//! before a lead starts in it.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use crate::process;

/// What runs a worktree's setup.
pub trait SetupShell {
    /// Runs `command` in `dir`, its stdout and stderr in `log`. It and all it started are
    /// killed once `timeout` has gone by, and whatever it left running when it exited is killed
    /// then. Why it failed, in one line.
    fn run(&self, dir: &Path, command: &str, log: &Path, timeout: Duration) -> Result<(), String>;
}

/// The `sh` on PATH.
pub struct Sh;

impl SetupShell for Sh {
    fn run(&self, dir: &Path, command: &str, log: &Path, timeout: Duration) -> Result<(), String> {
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

/// A setup that records each run and answers them all alike.
pub struct FakeSetup {
    pub runs: Mutex<Vec<(PathBuf, String)>>,
    pub answer: Result<(), String>,
}

impl FakeSetup {
    pub fn answering(answer: Result<(), String>) -> FakeSetup {
        FakeSetup {
            runs: Mutex::new(Vec::new()),
            answer,
        }
    }
}

impl SetupShell for FakeSetup {
    fn run(
        &self,
        dir: &Path,
        command: &str,
        _log: &Path,
        _timeout: Duration,
    ) -> Result<(), String> {
        if let Ok(mut runs) = self.runs.lock() {
            runs.push((dir.to_path_buf(), command.to_owned()));
        }
        self.answer.clone()
    }
}
