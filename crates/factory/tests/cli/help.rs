//! `factory --help` stays short, and the command line refuses in one line.

use crate::support::{Sandbox, run};

#[test]
fn help_fits_in_about_thirty_lines_and_names_the_exit_codes() {
    let sandbox = Sandbox::new();

    let out = sandbox.factory(&["--help"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert!(out.stdout_lines().len() <= 30, "{}", out.stdout);
    assert!(out.stdout.contains("log"), "{}", out.stdout);
    assert!(out.stdout.contains("--json"), "{}", out.stdout);
    assert!(
        out.stdout
            .contains("0 ok, 1 no match, 2 usage, 3 precondition"),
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

/// git asked about the checkout the tests were built in, as a command with the sandbox's
/// environment: none of a hook's `GIT_DIR` and kin reaches it. Its stdout, or none when it
/// fails.
fn git_on_checkout(sandbox: &Sandbox, args: &[&str]) -> Option<String> {
    let mut cmd = sandbox.command("git", args);
    cmd.current_dir(env!("CARGO_MANIFEST_DIR"));
    let out = run(cmd);
    (out.code == 0).then_some(out.stdout)
}

/// The build's commit: its short sha, or `unknown` when there is no git to ask, as in a source
/// tarball.
fn checkout_sha(sandbox: &Sandbox) -> String {
    git_on_checkout(sandbox, &["rev-parse", "--short=7", "HEAD"])
        .map_or_else(|| "unknown".to_owned(), |sha| sha.trim().to_owned())
}

/// Whether anything tracked or new under the workspace's source differs from its commit.
fn edited_since_commit(sandbox: &Sandbox) -> bool {
    git_on_checkout(
        sandbox,
        &[
            "status",
            "--porcelain",
            "--",
            "../../crates",
            "../../Cargo.toml",
            "../../Cargo.lock",
        ],
    )
    .is_none_or(|out| !out.trim().is_empty())
}

#[test]
fn version_names_the_build_by_its_commit() {
    let sandbox = Sandbox::new();

    let out = sandbox.factory(&["--version"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(out.stderr, "");
    let sha = checkout_sha(&sandbox);
    let prefix = format!("factory {} (", env!("CARGO_PKG_VERSION"));
    let build = out
        .stdout
        .trim_end()
        .strip_prefix(&prefix)
        .and_then(|rest| rest.strip_suffix(')'))
        .unwrap_or_default()
        .to_owned();
    // A tree with edits since its commit may say so; a tree without any must not.
    let accepted = if edited_since_commit(&sandbox) {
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
