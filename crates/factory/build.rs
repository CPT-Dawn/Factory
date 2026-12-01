//! Names the build by its commit, so `factory --version` and the events it writes say which
//! binary they came from: the short sha, with `-dirty` after it when a file the binary is built
//! from has uncommitted edits, or `unknown` when there is no git to ask (a source tarball, or a
//! tree unpacked inside some other repository).
//!
//! The name must not go stale, in a worktree too (there `.git` is a file). The build reruns when
//! a watched source path changes, the worktree's HEAD, index or reflog changes, or a branch ref
//! is written (the common git dir keeps them, loose or packed).

use std::path::Path;

use factory_adapters::git::{Build, GitRepo, Repo};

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
    let repo = checkout();
    // The repository must be this workspace's own, not one the tree happens to sit inside.
    if repo.prefix().ok().as_deref() != Some("crates/factory/") {
        return "unknown".to_owned();
    }
    let Ok(sha) = repo.short_head() else {
        return "unknown".to_owned();
    };
    match repo.edited(&SOURCES) {
        Ok(true) => format!("{sha}-dirty"),
        _ => sha,
    }
}

/// This crate's checkout, through git: found from the crate's directory, since a build run from
/// a git hook (the pre-push verify) inherits GIT_DIR and its kin.
fn checkout() -> GitRepo {
    GitRepo::at(Path::new(env!("CARGO_MANIFEST_DIR"))).found_from_dir()
}

/// Tells cargo to rerun when the commit moves. A path that does not exist is left out: cargo
/// reads a missing one as always changed.
fn watch_git() {
    let repo = checkout();
    let (Ok(git_dir), Ok(common)) = (repo.git_dir(), repo.common_dir()) else {
        return;
    };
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
