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

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("factory-setup-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_setup_runs_in_its_dir_with_its_output_in_the_log() {
        let dir = scratch("log");
        let log = dir.join("setup.log");
        let ran = Sh.run(&dir, "pwd; echo oops >&2", &log, Duration::from_secs(10));
        assert_eq!(ran, Ok(()));
        let said = fs::read_to_string(&log).unwrap();
        assert!(said.contains(&dir.display().to_string()), "{said}");
        assert!(said.contains("oops"), "{said}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_failed_setup_says_its_exit_code() {
        let dir = scratch("exit");
        let ran = Sh.run(
            &dir,
            "exit 3",
            &dir.join("setup.log"),
            Duration::from_secs(10),
        );
        assert_eq!(ran, Err(String::from("exit 3")));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn what_a_setup_leaves_running_is_killed_when_it_exits() {
        let dir = scratch("swept");
        let pid = dir.join("pid");
        let ran = Sh.run(
            &dir,
            &format!("sleep 30 & echo $! > '{}'", pid.display()),
            &dir.join("setup.log"),
            Duration::from_secs(10),
        );
        assert_eq!(ran, Ok(()));
        let pid = fs::read_to_string(&pid).unwrap();
        let alive = |pid: &str| {
            Path::new(&format!("/proc/{}/stat", pid.trim())).exists()
                && !fs::read_to_string(format!("/proc/{}/stat", pid.trim()))
                    .unwrap_or_default()
                    .contains(") Z ")
        };
        let gone = (0..50).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            !alive(&pid)
        });
        assert!(gone, "the backgrounded sleep {pid} still runs");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_setup_that_outlives_its_timeout_fails() {
        let dir = scratch("timeout");
        let ran = Sh.run(
            &dir,
            "sleep 30",
            &dir.join("setup.log"),
            Duration::from_millis(200),
        );
        assert!(ran.is_err_and(|why| why.contains("killed")), "timed out");
        fs::remove_dir_all(&dir).unwrap();
    }
}
