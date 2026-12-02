//! A fake /proc for the hook's kill guard: the test build reads it from `$FACTORY_PROC_DIR`.

use std::path::{Path, PathBuf};

use super::Sandbox;

/// The cgroup of a PeekaBus CI job's process.
pub const CI_JOB_CGROUP: &str =
    "0::/user.slice/user@1000.service/peekabus-ci.slice/job-710.scope\n";

/// The cgroup of one of the agent's own processes.
pub const AGENT_CGROUP: &str = "0::/user.slice/user@1000.service/app.slice/agent.scope\n";

/// A process table under the sandbox's `proc` directory, empty until `process` adds to it.
pub struct FakeProc {
    root: PathBuf,
}

impl FakeProc {
    pub fn new(sandbox: &Sandbox) -> FakeProc {
        let root = sandbox.path("proc");
        std::fs::create_dir_all(&root).unwrap();
        FakeProc { root }
    }

    /// The directory `FACTORY_PROC_DIR` names.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Adds a process with its `stat` line and cgroup, and returns its directory.
    pub fn process(&self, pid: u32, stat: &[u8], cgroup: &str) -> PathBuf {
        let dir = self.root.join(pid.to_string());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("stat"), stat).unwrap();
        std::fs::write(dir.join("comm"), b"x\n").unwrap();
        std::fs::write(dir.join("cmdline"), b"x\0").unwrap();
        std::fs::write(dir.join("cgroup"), cgroup).unwrap();
        dir
    }
}
