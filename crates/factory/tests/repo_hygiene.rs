//! The checkout itself: what an agent leaves at the repo root stays out of git.

// A test that cannot read the checkout has nothing to say but its panic.
#![allow(clippy::expect_used)]

use std::path::Path;
use std::process::Command;

/// The repo root, two levels above this crate.
fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("the crate sits two levels below the repo root")
}

fn git(args: &[&str]) -> std::process::Output {
    Command::new("git")
        .arg("-C")
        .arg(root())
        .args(args)
        .output()
        .expect("run git")
}

#[test]
fn a_wait_log_left_at_the_repo_root_is_neither_tracked_nor_seen_by_git() {
    // A source tree with no git (a packaged crate) has nothing to keep clean.
    if !git(&["rev-parse", "--git-dir"]).status.success() {
        return;
    }
    let tracked = git(&["ls-files", "--", "*.wait"]);
    assert!(tracked.status.success(), "{tracked:?}");
    assert_eq!(
        String::from_utf8_lossy(&tracked.stdout),
        "",
        "wait logs tracked"
    );
    for name in [".git-ci.wait", "t12-r1.wait"] {
        let ignored = git(&["check-ignore", "--no-index", "-q", name]);
        assert!(
            ignored.status.success(),
            "{name} is not ignored: {ignored:?}"
        );
    }
}
