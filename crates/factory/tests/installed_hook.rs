//! The installed hook reads /proc whatever its environment says (#145). The tests' fake
//! process table, `$FACTORY_PROC_DIR`, is the `fake-proc` feature's, which only `cargo test`
//! turns on; a build without it, as `cargo install` makes, must not read the fake.
//!
//! A test target of its own, so cargo runs it in a process by itself: it builds that binary
//! first, into a target dir of its own, which would otherwise run beside the busy `tests/cli`.

// The sandbox the cli tests run in; this target uses a few of its helpers.
#[cfg(test)]
#[allow(dead_code, unused_imports)]
#[path = "cli/support/mod.rs"]
mod support;

#[cfg(test)]
mod installed {
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    use serde_json::json;

    use crate::support::{Run, Sandbox, finish, spawn};

    /// A PID past the kernel's limit (2^22), which no real process has.
    const FAKE_PID: u32 = 4_194_305;

    /// The factory binary built as `cargo install` builds it: without the test build's features.
    fn featureless_build() -> PathBuf {
        let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("featureless");
        let out = Command::new(env!("CARGO"))
            .args(["build", "--quiet", "--offline", "--locked", "-p", "factory"])
            .arg("--target-dir")
            .arg(&target)
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        target.join("debug/factory")
    }

    /// A fake /proc whose one process is a CI job's.
    fn fake_proc(sandbox: &Sandbox) -> PathBuf {
        let root = sandbox.path("proc");
        let dir = root.join(FAKE_PID.to_string());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("stat"),
            format!("{FAKE_PID} (job) S 1999 2000 2000"),
        )
        .unwrap();
        std::fs::write(dir.join("comm"), "job\n").unwrap();
        std::fs::write(dir.join("cmdline"), "job\0").unwrap();
        std::fs::write(
            dir.join("cgroup"),
            "0::/user.slice/user@1000.service/peekabus-ci.slice/job-710.scope\n",
        )
        .unwrap();
        root
    }

    fn kill_the_fake_job(sandbox: &Sandbox, factory: &Path) -> Run {
        let call = json!({
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": {"command": format!("kill -9 {FAKE_PID}")},
        });
        let mut cmd = sandbox.command(factory, &["hook", "pre-tool"]);
        cmd.stdin(Stdio::piped());
        let mut child = spawn(cmd);
        child
            .stdin
            .take()
            .unwrap()
            .write_all(call.to_string().as_bytes())
            .unwrap();
        finish(child)
    }

    #[test]
    fn a_build_without_the_test_feature_reads_only_the_real_proc() {
        let sandbox = Sandbox::new();
        let proc = fake_proc(&sandbox);
        let sandbox = sandbox.env("FACTORY_PROC_DIR", &proc);

        // The test build reads the fake, so the kill reaches its CI job.
        let tested = kill_the_fake_job(&sandbox, Path::new(env!("CARGO_BIN_EXE_factory")));
        assert!(tested.stdout.contains("\"deny\""), "{tested:?}");
        // The installable build reads /proc, where no process has that PID.
        let installed = kill_the_fake_job(&sandbox, &featureless_build());
        assert_eq!(
            (
                installed.code,
                installed.stdout.as_str(),
                installed.stderr.as_str()
            ),
            (0, "", ""),
        );
    }
}
