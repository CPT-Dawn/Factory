//! The installed hook reads /proc whatever its environment says (#145). The tests' fake
//! process table, `$FACTORY_PROC_DIR`, is the `fake-proc` feature's, which only `cargo test`
//! turns on; a build without it, as `cargo install` makes, must not read the fake.
//!
//! A test target of its own, so cargo runs it in a process by itself: the test CI alone runs
//! builds that binary first, into a target dir of its own, which would otherwise run beside the
//! busy `tests/cli`.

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
    use std::time::Duration;

    use serde_json::json;

    use crate::support::proc::{CI_JOB_CGROUP, FakeProc, configure_ci_slice};
    use crate::support::{Run, Sandbox, finish, finish_within, spawn};

    /// A PID past the kernel's limit (2^22), which no real process has.
    const FAKE_PID: u32 = 4_194_305;

    /// A cold build of the binary and its dependencies, on a CI runner, takes minutes.
    const BUILD_DEADLINE: Duration = Duration::from_secs(20 * 60);

    /// The factory binary built as `cargo install` builds it: without the test build's features.
    fn featureless_build() -> PathBuf {
        let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("featureless");
        let mut cargo = Command::new(env!("CARGO"));
        cargo
            .args(["build", "--quiet", "--offline", "--locked", "-p", "factory"])
            .arg("--target-dir")
            .arg(&target)
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .stdin(Stdio::null());
        let built = finish_within(spawn(cargo), BUILD_DEADLINE);
        assert_eq!(built.code, 0, "{}", built.stderr);
        target.join("debug/factory")
    }

    /// A fake /proc whose one process is a CI job's, in a sandbox whose machine config names the
    /// CI slice.
    fn fake_proc(sandbox: &Sandbox) -> PathBuf {
        configure_ci_slice(sandbox, "ci.slice");
        let proc = FakeProc::new(sandbox);
        let stat = format!("{FAKE_PID} (job) S 1999 2000 2000");
        proc.process(FAKE_PID, stat.as_bytes(), CI_JOB_CGROUP);
        proc.root().to_path_buf()
    }

    fn kill_the_fake_job(sandbox: &Sandbox, factory: &Path) -> Run {
        kill_the_fake_job_as(sandbox, factory, factory)
    }

    /// The same, the binary told it was started as `arg0`.
    fn kill_the_fake_job_as(sandbox: &Sandbox, factory: &Path, arg0: &Path) -> Run {
        let call = json!({
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": {"command": format!("kill -9 {FAKE_PID}")},
        });
        let mut cmd = sandbox.command(factory, &["hook", "pre-tool"]);
        std::os::unix::process::CommandExt::arg0(&mut cmd, arg0);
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
    fn the_test_build_copied_out_of_its_target_dir_reads_only_the_real_proc() {
        let sandbox = Sandbox::new();
        let proc = fake_proc(&sandbox);
        // Installed as `cargo install` installs it: the binary copied to a bin dir of its own.
        let installed = sandbox.path("installed/factory");
        std::fs::create_dir_all(installed.parent().unwrap()).unwrap();
        std::fs::copy(env!("CARGO_BIN_EXE_factory"), &installed).unwrap();
        let sandbox = sandbox.env("FACTORY_PROC_DIR", &proc);

        let out = kill_the_fake_job(&sandbox, &installed);

        assert_eq!(
            (out.code, out.stdout.as_str(), out.stderr.as_str()),
            (0, "", "")
        );
    }

    #[test]
    fn a_symlink_to_the_test_build_reads_only_the_real_proc() {
        let sandbox = Sandbox::new();
        let proc = fake_proc(&sandbox);
        // A hook installed as a link to the test build, or run from a linked bin dir.
        let target = Path::new(env!("CARGO_BIN_EXE_factory"));
        let linked = sandbox.path("bin/factory");
        let linked_dir = sandbox.path("linked-bin");
        std::fs::create_dir_all(linked.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(target, &linked).unwrap();
        std::os::unix::fs::symlink(target.parent().unwrap(), &linked_dir).unwrap();
        let sandbox = sandbox.env("FACTORY_PROC_DIR", &proc);

        for hook in [linked, linked_dir.join("factory")] {
            // Even told it was started by the path cargo built it at.
            let out = kill_the_fake_job_as(&sandbox, &hook, target);
            assert_eq!(
                (out.code, out.stdout.as_str(), out.stderr.as_str()),
                (0, "", ""),
                "{}",
                hook.display()
            );
        }
    }

    #[test]
    #[ignore = "builds the binary a second time; CI runs it: cargo test --test installed_hook -- --ignored"]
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
