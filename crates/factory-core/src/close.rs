//! Closing a finished lead: what its branch must show before its workspace, worktree and branch
//! go, and what the `lead-end` says went.
//!
//! In doubt the lead is kept: an idle lead costs memory, a lost commit costs its work.

use std::fmt;

/// Where a pull request stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PullState {
    Open,
    Merged,
    /// Closed without merging.
    Closed,
}

/// A pull request whose head branch has the name of a lead's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchPull {
    pub state: PullState,
    /// The branch it merges into.
    pub base: String,
    /// The commit its head was last at.
    pub head: String,
    /// Whether its head is in a fork: another repository's branch of the same name.
    pub fork: bool,
}

/// What git and GitHub say of a finished lead's branch.
#[derive(Clone, Copy, Debug)]
pub struct Evidence<'a> {
    /// The branch the lead's was cut from, as [`base_branch`] names it.
    pub base: &'a str,
    /// The commit the lead's branch was cut at.
    pub start: &'a str,
    /// The local branch's commit; none when there is no such branch.
    pub local: Option<&'a str>,
    /// The commit of the branch on `origin`; none when `origin` has no such branch.
    pub remote: Option<&'a str>,
    pub pulls: &'a [BranchPull],
}

/// Why a lead's branch does not count as merged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kept {
    NoBranch,
    /// The branch is where it was cut: nothing of the lead's was merged.
    NoCommits,
    OpenPull,
    Unmerged,
}

impl fmt::Display for Kept {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Kept::NoBranch => "its branch is gone",
            Kept::NoCommits => "its branch has no commit of its own",
            Kept::OpenPull => "its pull request is open",
            Kept::Unmerged => "its branch has commits the base lacks",
        })
    }
}

/// Whether every commit of the lead's branch, here and on `origin`, is merged into its base: in
/// the base, here or on `origin`, or in the head of a pull request merged into it. `holds(rev,
/// commit)` says whether the history of `rev` has `commit`; one that can't tell says no. An open
/// pull request from the branch keeps it whatever git says.
pub fn merged(evidence: &Evidence, holds: impl Fn(&str, &str) -> bool) -> Result<(), Kept> {
    let Some(local) = evidence.local else {
        return Err(Kept::NoBranch);
    };
    let own = || evidence.pulls.iter().filter(|pull| !pull.fork);
    if own().any(|pull| pull.state == PullState::Open) {
        return Err(Kept::OpenPull);
    }
    if local == evidence.start {
        return Err(Kept::NoCommits);
    }
    let mut targets = vec![
        format!("refs/heads/{}", evidence.base),
        format!("refs/remotes/origin/{}", evidence.base),
    ];
    targets.extend(
        own()
            .filter(|pull| pull.state == PullState::Merged && pull.base == evidence.base)
            .map(|pull| pull.head.clone()),
    );
    let landed = |commit: &str| targets.iter().any(|target| holds(target, commit));
    if [Some(local), evidence.remote]
        .into_iter()
        .flatten()
        .all(landed)
    {
        Ok(())
    } else {
        Err(Kept::Unmerged)
    }
}

/// The branch a spawn's `--base` names: `origin/main` and `refs/heads/main` are `main`.
pub fn base_branch(base: &str) -> &str {
    ["refs/remotes/origin/", "refs/heads/", "origin/"]
        .iter()
        .find_map(|prefix| base.strip_prefix(prefix))
        .unwrap_or(base)
}

/// What of a finished lead was closed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Closed {
    pub workspace: bool,
    pub worktree: bool,
    /// The branch, gone here and on `origin`.
    pub branch: bool,
}

impl Closed {
    /// The `lead-end`'s `closed` field; none when nothing was closed.
    pub fn list(self) -> Option<String> {
        let parts: Vec<&str> = [
            (self.workspace, "workspace"),
            (self.worktree, "worktree"),
            (self.branch, "branch"),
        ]
        .into_iter()
        .filter_map(|(gone, part)| gone.then_some(part))
        .collect();
        (!parts.is_empty()).then(|| parts.join(","))
    }
}
