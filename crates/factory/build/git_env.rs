//! The git variables that say where a repository is, which a git hook (the pre-push verify) hands
//! to every process it starts, and how git is run: the build script and the tests that check
//! its build id share it. A build script can't reach the adapters, so this is their deadline
//! and process-group kill in small.

use std::os::unix::process::CommandExt;
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use rustix::process::{Pid, Signal, kill_process_group};

/// How long one git query may take: a stalled git (a lock, a slow disk) names the build
/// `unknown` rather than holding up the build.
pub const DEADLINE: Duration = Duration::from_secs(30);

/// The variables that point git at a repository, a work tree or their parts: inherited from a
/// hook, they would make git take the crate's directory for the top of the work tree. The
/// configuration ones (`GIT_CONFIG_COUNT` and its keys, `GIT_CONFIG_PARAMETERS`) are not among
/// them, since a checkout may need their `safe.directory` to be read at all, nor are those that
/// change how git reads the objects it finds (`GIT_NO_REPLACE_OBJECTS`, `GIT_REPLACE_REF_BASE`).
pub const REPO_LOCATION: [&str; 10] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_GRAFT_FILE",
    "GIT_SHALLOW_FILE",
    "GIT_PREFIX",
];

/// `command` with none of the repository-location variables, so git finds the repository
/// from its working directory.
pub fn found_from_dir(command: &mut Command) -> &mut Command {
    for name in REPO_LOCATION {
        command.env_remove(name);
    }
    command
}

/// What `command` prints, run in a process group of its own; none when it can't start or has
/// not ended within `deadline`, when its whole group is killed.
pub fn output_within(command: &mut Command, deadline: Duration) -> Option<Output> {
    let child = command
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let group = i32::try_from(child.id()).ok().and_then(Pid::from_raw);
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    match rx.recv_timeout(deadline) {
        Ok(output) => output.ok(),
        Err(_) => {
            if let Some(group) = group {
                let _ = kill_process_group(group, Signal::KILL);
            }
            // The kill closes its pipes, so the reader ends and the child is reaped.
            let _ = rx.recv();
            None
        }
    }
}
