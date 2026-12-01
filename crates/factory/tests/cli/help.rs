//! `factory --help` stays short, and the command line refuses in one line.

use std::process::{Command, Output};

use crate::support::Sandbox;

#[test]
fn help_fits_in_about_thirty_lines_and_names_the_exit_codes() {
    let sandbox = Sandbox::new();

    let out = sandbox.factory(&["--help"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert!(out.stdout_lines().len() <= 30, "{}", out.stdout);
    assert!(out.stdout.contains("log"), "{}", out.stdout);
    assert!(out.stdout.contains("--json"), "{}", out.stdout);
    assert!(
        out.stdout.contains("0 ok, 2 usage, 3 precondition"),
        "{}",
        out.stdout
    );
}

#[test]
fn a_bad_command_line_is_refused_in_one_line_with_exit_2() {
    let sandbox = Sandbox::new();

    for args in [
        &[][..],
        &["nonsense"],
        &["log"],
        &["log", "review", "--nope"],
    ] {
        let out = sandbox.factory(args);

        assert_eq!(out.code, 2, "{args:?}: {out:?}");
        assert_eq!(out.stdout, "", "{args:?}");
        assert_eq!(out.stderr_lines().len(), 1, "{args:?}: {out:?}");
        assert!(out.stderr.starts_with("factory: "), "{out:?}");
        assert!(out.stderr.ends_with("; see factory --help\n"), "{out:?}");
    }
}

#[test]
fn a_bad_command_line_with_json_is_one_object() {
    let sandbox = Sandbox::new();

    let out = sandbox.factory(&["log", "--json"]);

    assert_eq!(out.code, 2, "{out:?}");
    let shown: serde_json::Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(shown["exit"], 2);
}

#[path = "../../build/git_env.rs"]
mod git_env;

/// What `git <args>` prints in this crate's directory as the build script runs it: with no
/// `GIT_DIR` or kin from a hook the tests may run in, and within the build's deadline. None
/// when it can't run or doesn't end in time.
fn git(args: &[&str]) -> Option<Output> {
    let mut command = Command::new("git");
    command.args(args).current_dir(env!("CARGO_MANIFEST_DIR"));
    git_env::output_within(git_env::found_from_dir(&mut command), git_env::DEADLINE)
}

/// The build's commit, from the checkout the tests were built in: its short sha, or `unknown`
/// when there is no git to ask, as in a source tarball.
fn checkout_sha() -> String {
    git(&["rev-parse", "--short=7", "HEAD"])
        .filter(|out| out.status.success())
        .map_or_else(
            || "unknown".to_owned(),
            |out| String::from_utf8_lossy(&out.stdout).trim().to_owned(),
        )
}

/// Whether anything tracked or new under the workspace's source differs from its commit.
fn edited_since_commit() -> bool {
    git(&[
        "status",
        "--porcelain",
        "--",
        "../../crates",
        "../../Cargo.toml",
        "../../Cargo.lock",
    ])
    .is_none_or(|out| !out.stdout.is_empty())
}

/// A git hook hands git both where the repository is and configuration given on the command
/// line (`git -c`, as `GIT_CONFIG_COUNT` and its keys). The build drops the first, so git finds
/// the repository from its directory, and keeps the second: a checkout may need its
/// `safe.directory` to be read at all.
#[test]
fn the_build_finds_the_repo_from_its_dir_and_keeps_the_hooks_config() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    for args in [
        &["init", "-q", "."][..],
        &["config", "factory.local", "found"][..],
    ] {
        std::fs::create_dir_all(&repo).unwrap();
        let mut setup = Command::new("git");
        setup.args(args).current_dir(&repo);
        let done = git_env::output_within(git_env::found_from_dir(&mut setup), git_env::DEADLINE)
            .expect("git ends");
        assert!(done.status.success(), "{done:?}");
    }
    let mut command = Command::new("git");
    command
        .args(["config", "--get-regexp", "^factory[.]"])
        .current_dir(&repo)
        .env("GIT_DIR", dir.path().join("elsewhere"))
        .env("GIT_WORK_TREE", dir.path())
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "factory.probe")
        .env("GIT_CONFIG_VALUE_0", "kept");

    let out = git_env::output_within(git_env::found_from_dir(&mut command), git_env::DEADLINE)
        .expect("git ends");

    assert!(out.status.success(), "{out:?}");
    // The repo's own config is read, so git found it from the dir; the hook's is kept.
    let mut shown: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::to_owned)
        .collect();
    shown.sort();
    assert_eq!(shown, ["factory.local found", "factory.probe kept"]);
}

#[test]
fn version_names_the_build_by_its_commit() {
    let sandbox = Sandbox::new();

    let out = sandbox.factory(&["--version"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(out.stderr, "");
    let sha = checkout_sha();
    let prefix = format!("factory {} (", env!("CARGO_PKG_VERSION"));
    let build = out
        .stdout
        .trim_end()
        .strip_prefix(&prefix)
        .and_then(|rest| rest.strip_suffix(')'))
        .unwrap_or_default()
        .to_owned();
    // A tree with edits since its commit may say so; a tree without any must not.
    let accepted = if edited_since_commit() {
        vec![sha.clone(), format!("{sha}-dirty")]
    } else {
        vec![sha.clone()]
    };
    assert!(
        accepted.contains(&build),
        "{accepted:?} in {:?}",
        out.stdout
    );
    if sha != "unknown" {
        assert!(
            sha.len() == 7 && sha.bytes().all(|b| b.is_ascii_hexdigit()),
            "{sha}"
        );
    }
}
