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
    /// The lead's branch.
    pub branch: &'a str,
    /// The base the lead's branch was cut from, as the spawn named it.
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
    /// A spec branch whose pull request into main has not merged.
    SpecUnmerged,
}

impl fmt::Display for Kept {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Kept::NoBranch => "its branch is gone",
            Kept::NoCommits => "its branch has no commit of its own",
            Kept::OpenPull => "its pull request is open",
            Kept::Unmerged => "its branch has commits the base lacks",
            Kept::SpecUnmerged => "it is a spec branch whose pull request into main has not merged",
        })
    }
}

/// Whether every commit of the lead's branch, here and on `origin`, is merged into its base: in
/// a ref that counts as the base, or in the head of a pull request merged into the base's branch.
/// A base named as a remote-tracking ref (`origin/main`) counts as that ref alone, one named as a
/// local ref (`refs/heads/main`) as that alone; a bare name counts as the branch here and on
/// `origin`. `holds(rev, commit)` says whether the history
/// of `rev` has `commit`; one that can't tell says no. An open pull request from the branch keeps
/// it whatever git says. A spec branch (`spec/<n>-<slug>`) is judged against main whatever its
/// spawn's base, and stays until a pull request of its own into main has merged: its tickets land
/// in it, and it lands in main once.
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
    let judged = judged_base(evidence.branch, evidence.base);
    let base = base_branch(judged);
    let landed_by_pull = || own().any(|pull| pull.state == PullState::Merged && pull.base == base);
    if crate::lead::spec_of(evidence.branch).is_some() && !landed_by_pull() {
        return Err(Kept::SpecUnmerged);
    }
    let mut targets = base_refs(judged);
    targets.extend(
        own()
            .filter(|pull| pull.state == PullState::Merged && pull.base == base)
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

/// The base a lead's `branch` is judged merged into: main for a spec branch, else the spawn's.
pub fn judged_base<'a>(branch: &str, base: &'a str) -> &'a str {
    if crate::lead::spec_of(branch).is_some() {
        crate::lead::SPEC_TARGET
    } else {
        base
    }
}

/// How a base names a remote-tracking ref of `origin`.
const ON_ORIGIN: [&str; 2] = ["refs/remotes/origin/", "origin/"];

/// The branch a spawn's base names: `origin/main` and `refs/heads/main` are `main`.
pub fn base_branch(base: &str) -> &str {
    ON_ORIGIN
        .iter()
        .chain(&["refs/heads/"])
        .find_map(|prefix| base.strip_prefix(prefix))
        .unwrap_or(base)
}

/// The refs whose history counts as the base's.
fn base_refs(base: &str) -> Vec<String> {
    let branch = base_branch(base);
    let on_origin = format!("refs/remotes/origin/{branch}");
    if ON_ORIGIN.iter().any(|prefix| base.starts_with(prefix)) {
        vec![on_origin]
    } else if base.starts_with("refs/heads/") {
        vec![format!("refs/heads/{branch}")]
    } else {
        vec![format!("refs/heads/{branch}"), on_origin]
    }
}

/// Parts of a finished lead: those closed, or about to be.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Closed {
    pub workspace: bool,
    pub worktree: bool,
    /// The branch, gone here and on `origin`.
    pub branch: bool,
    /// Kept only, never listed as closed: `origin` has dropped the branch, as of when the local
    /// ref was about to go, so that a restart need not ask `origin` again.
    pub origin: bool,
}

impl Closed {
    /// Reads back what [`Closed::keep_list`] wrote.
    pub fn parse(list: &str) -> Closed {
        let has = |part| list.split(',').any(|listed| listed == part);
        Closed {
            workspace: has("workspace"),
            worktree: has("worktree"),
            branch: has("branch"),
            origin: has("origin"),
        }
    }

    /// The `lead-end`'s `closed` field; none when nothing was closed.
    pub fn list(self) -> Option<String> {
        Closed {
            origin: false,
            ..self
        }
        .keep_list()
    }

    /// Every part, for a daemon to keep for the next one; none when there is none.
    pub fn keep_list(self) -> Option<String> {
        let parts: Vec<&str> = [
            (self.workspace, "workspace"),
            (self.worktree, "worktree"),
            (self.origin, "origin"),
            (self.branch, "branch"),
        ]
        .into_iter()
        .filter_map(|(gone, part)| gone.then_some(part))
        .collect();
        (!parts.is_empty()).then(|| parts.join(","))
    }
}

/// Whether a branch is still anywhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// Still here, or on `origin`, or here could not be asked: not known gone.
    Here,
    Gone,
    /// Gone here, and `origin` could not be asked, nor was it kept to have dropped it.
    Unknown,
}

/// Where the branch stands. `here`: whether the local ref exists; `dropped`: `origin` was kept
/// to have dropped it already, which counts when `origin` cannot say otherwise; `on_origin`:
/// whether `origin` has it now, false with no `origin`. Each is none when it could not be asked.
pub fn branch_standing(here: Option<bool>, dropped: bool, on_origin: Option<bool>) -> Standing {
    match (here, dropped, on_origin) {
        (None | Some(true), ..) | (Some(false), _, Some(true)) => Standing::Here,
        (Some(false), true, None) | (Some(false), _, Some(false)) => Standing::Gone,
        (Some(false), false, None) => Standing::Unknown,
    }
}
