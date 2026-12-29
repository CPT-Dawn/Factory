//! Readying a new worktree before work starts in it: the setup command its repo's config names,
//! else `bun install` for a worktree with a `bun.lock`.

use std::time::Duration;

/// What readies a new worktree of a repo with a `bun.lock` when its config names no setup.
pub const BUN_SETUP: &str = "bun install --frozen-lockfile";
/// How long a new worktree's setup may run before it is killed.
pub const SETUP_TIMEOUT: Duration = Duration::from_secs(600);

/// The command that readies a new worktree: the one its repo's config names (an empty one turns
/// setup off), else [`BUN_SETUP`] when the worktree has a `bun.lock`; none otherwise.
pub fn setup_command(configured: Option<&str>, bun_lock: bool) -> Option<String> {
    match configured {
        Some(command) => (!command.trim().is_empty()).then(|| command.to_owned()),
        None => bun_lock.then(|| BUN_SETUP.to_owned()),
    }
}
