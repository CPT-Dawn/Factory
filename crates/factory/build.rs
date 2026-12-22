//! Names the build by its commit, so `factory --version` and the events it writes say which
//! binary they came from: the short sha, with `-dirty` after it when a file the binary is built
//! from has uncommitted edits, or `unknown` when there is no git to ask (a source tarball, or a
//! tree unpacked inside some other repository).
//!
//! The name must not go stale, in a worktree too (there `.git` is a file). The build reruns when
//! a watched source path changes, the worktree's HEAD, index or reflog changes, or a branch ref
//! is written (the common git dir keeps them, loose or packed).

//!
//! It runs git with std alone. A build dependency on another crate of the workspace would have
//! cargo build that crate, and all it depends on, a second time: what a build script needs is
//! built with features of its own.

use std::path::Path;
use std::process::Command;

#[path = "../factory-core/src/git_env.rs"]
mod git_env;

/// What the binary is built from, relative to this crate: the dirty flag reads these, and the
/// build reruns when any of them changes.
const SOURCES: [&str; 9] = [
    "build.rs",
    "Cargo.toml",
    "src",
    "../factory-core/Cargo.toml",
    "../factory-core/src",
    "../factory-adapters/Cargo.toml",
    "../factory-adapters/src",
    "../../Cargo.toml",
    "../../Cargo.lock",
];

fn main() {
    println!("cargo:rustc-env=FACTORY_BUILD={}", build());
    for source in SOURCES {
        println!("cargo:rerun-if-changed={source}");
    }
    watch_git();
}

/// `ed05528`, `ed05528-dirty` or `unknown`.
fn build() -> String {
    // The repository must be this workspace's own, not one the tree happens to sit inside.
    if git(&["rev-parse", "--show-prefix"]).as_deref() != Some("crates/factory/") {
        return "unknown".to_owned();
    }
    let Some(sha) = git(&["rev-parse", "--short=7", "HEAD"]) else {
        return "unknown".to_owned();
    };
    let status = [&["status", "--porcelain", "--"][..], &SOURCES].concat();
    match git(&status) {
        Some(edits) if !edits.is_empty() => format!("{sha}-dirty"),
        _ => sha,
    }
}

/// What git says to `args` in this crate's checkout, trimmed; none when it fails. The checkout
/// is found from the crate's directory, since a build run from a git hook (the pre-push verify)
/// inherits GIT_DIR and its kin.
fn git(args: &[&str]) -> Option<String> {
    let mut cmd = Command::new("git");
    for name in git_env::REPO_LOCATION {
        cmd.env_remove(name);
    }
    let out = cmd
        .args(args)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        // The status is only read: it must not take the index lock to refresh stat info.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Tells cargo to rerun when the commit moves. A path that does not exist is left out: cargo
/// reads a missing one as always changed.
fn watch_git() {
    let (Some(git_dir), Some(common)) = (
        git(&["rev-parse", "--absolute-git-dir"]),
        git(&["rev-parse", "--path-format=absolute", "--git-common-dir"]),
    ) else {
        return;
    };
    let (git_dir, common) = (Path::new(&git_dir), Path::new(&common));
    for path in [
        git_dir.join("HEAD"),
        git_dir.join("index"),
        git_dir.join("logs/HEAD"),
        common.join("packed-refs"),
        // A directory is watched whole: a branch that was packed gets a loose ref again when
        // it moves, and that file did not exist to be watched when the build ran.
        common.join("refs/heads"),
    ] {
        if path.exists() {
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }
}
