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
    /// The branches of the lead's tickets.
    pub tickets: &'a [Ticket<'a>],
    /// An earlier close judged landed branches of its tickets the lead's work, and set out to
    /// delete them: that work counts, though none of them is left to tell it.
    pub ticket_work: bool,
}

/// What git and GitHub say of a branch of a lead's tickets: one the lead's worktree checked out,
/// or one named for the lead's tickets (`factory/<slug>-…`).
#[derive(Clone, Copy, Debug)]
pub struct Ticket<'a> {
    pub branch: &'a str,
    /// The local branch's commit; none when there is no such branch.
    pub local: Option<&'a str>,
    /// The commit of the branch on `origin`; none when `origin` has no such branch.
    pub remote: Option<&'a str>,
    /// The pull requests whose head branch has its name.
    pub pulls: &'a [BranchPull],
    /// Another worktree has it checked out: it is that one's, and keeps the lead only by an open
    /// pull request of its own.
    pub taken: bool,
}

impl<'a> Ticket<'a> {
    /// Its commits, here and on `origin`.
    fn tips(&self) -> impl Iterator<Item = &'a str> + use<'a> {
        [self.local, self.remote].into_iter().flatten()
    }

    fn own_pulls(&self) -> impl Iterator<Item = &BranchPull> {
        self.pulls.iter().filter(|pull| !pull.fork)
    }
}

/// Why a lead's branch does not count as merged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kept {
    NoBranch,
    /// The branch is where it was cut: nothing of the lead's was merged.
    NoCommits,
    OpenPull,
    Unmerged,
    /// A spec branch whose pull request into main has not merged.
    SpecUnmerged,
    /// A pull request from the named branch of its tickets is open.
    TicketPull(String),
    /// The named branch of its tickets has commits that have not landed.
    TicketUnmerged(String),
}

impl fmt::Display for Kept {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Kept::NoBranch => "its branch is gone",
            Kept::NoCommits => "its branch has no commit of its own",
            Kept::OpenPull => "its pull request is open",
            Kept::Unmerged => "its branch has commits the base lacks",
            Kept::SpecUnmerged => "it is a spec branch whose pull request into main has not merged",
            Kept::TicketPull(branch) => {
                return write!(f, "the pull request from {branch} is open");
            }
            Kept::TicketUnmerged(branch) => {
                return write!(
                    f,
                    "{branch}, a branch of its tickets, has commits the base lacks"
                );
            }
        })
    }
}

/// Whether every commit of the lead's branch, here and on `origin`, is merged into its base: in
/// a ref that counts as the base, or in the head of a pull request merged into the base's branch.
/// A base named as a remote-tracking ref (`origin/main`) counts as that ref alone, one named as a
/// local ref (`refs/heads/main`) as that alone; a bare name counts as the branch here and on
/// `origin`. `holds(rev, commit)` says whether the history
/// of `rev` has `commit`; one that can't tell says no. An open pull request from the branch keeps
/// it whatever git says, as does one open from a branch of its tickets, or such a branch with
/// commits that have not landed in the base nor in the head of a merged pull request of its own.
/// A landed branch of its tickets with something the lead's start lacks is the lead's work, so
/// that a lead whose own branch is where it was cut is not kept for that. A spec branch (any under `spec/`) is judged against main whatever its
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
    if let Some(open) = evidence
        .tickets
        .iter()
        .find(|ticket| ticket.own_pulls().any(|pull| pull.state == PullState::Open))
    {
        return Err(Kept::TicketPull(open.branch.to_owned()));
    }
    let judged = judged_base(evidence.branch, evidence.base);
    let base = base_branch(judged);
    if let Some(unmerged) = evidence
        .tickets
        .iter()
        .find(|ticket| !ticket.taken && !ticket_landed(evidence, &holds, ticket))
    {
        return Err(Kept::TicketUnmerged(unmerged.branch.to_owned()));
    }
    if local == evidence.start && !ticket_work(evidence, &holds) {
        return Err(Kept::NoCommits);
    }
    let landed_by_pull = || own().any(|pull| pull.state == PullState::Merged && pull.base == base);
    if crate::lead::is_spec_branch(evidence.branch) && !landed_by_pull() {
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

/// Whether the branches of the lead's tickets hold work of the lead's: one landed with something
/// the lead's start had not, in its tips or in the head of a pull request of its own that merged
/// (which tells it once the branch is gone everywhere); or an earlier close judged so.
pub fn ticket_work(evidence: &Evidence, holds: &impl Fn(&str, &str) -> bool) -> bool {
    evidence.ticket_work
        || evidence.tickets.iter().any(|ticket| {
            let merged_heads = ticket
                .own_pulls()
                .filter(|pull| pull.state == PullState::Merged)
                .map(|pull| pull.head.as_str());
            !ticket.taken
                && ticket_landed(evidence, holds, ticket)
                && ticket
                    .tips()
                    .chain(merged_heads)
                    .any(|commit| !holds(evidence.start, commit))
        })
}

/// Whether a branch of the lead's tickets has landed: every commit of it is in the base, or in the
/// head of a pull request of its own that merged, into whichever branch.
fn ticket_landed(
    evidence: &Evidence,
    holds: &impl Fn(&str, &str) -> bool,
    ticket: &Ticket,
) -> bool {
    let targets = base_refs(judged_base(evidence.branch, evidence.base));
    ticket.tips().all(|commit| {
        targets.iter().any(|target| holds(target, commit))
            || ticket
                .own_pulls()
                .filter(|pull| pull.state == PullState::Merged)
                .any(|pull| holds(&pull.head, commit))
    })
}

/// The branches a lead on `branch`, cut from `base`, may have its tickets on: those of `named`
/// that are `prefix` and `t<number>`, then `visited`, those its worktree checked out, each once.
/// Neither its own branch, its base, main nor a commit named by its id is one.
pub fn ticket_branches(
    branch: &str,
    base: &str,
    prefix: &str,
    named: &[String],
    visited: &[String],
) -> Vec<String> {
    let numbered = |name: &&String| {
        name.strip_prefix(prefix)
            .and_then(|rest| rest.strip_prefix('t'))
            .is_some_and(|number| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
    };
    let not_tickets = [
        branch,
        base_branch(base),
        base_branch(judged_base(branch, base)),
        crate::lead::SPEC_TARGET,
    ];
    let commit_id = |name: &str| name.len() == 40 && name.bytes().all(|b| b.is_ascii_hexdigit());
    let mut tickets: Vec<String> = Vec::new();
    for name in named.iter().filter(numbered).chain(visited) {
        if !name.is_empty()
            && !commit_id(name)
            && !not_tickets.contains(&name.as_str())
            && !tickets.contains(name)
        {
            tickets.push(name.clone());
        }
    }
    tickets
}

/// The base a lead's `branch` is judged merged into: main for a spec branch, else the spawn's.
pub fn judged_base<'a>(branch: &str, base: &'a str) -> &'a str {
    if crate::lead::is_spec_branch(branch) {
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
    /// Kept only, never listed as closed: landed branches of its tickets, the lead's work, were
    /// about to be deleted, so that a restart that finds none of them still counts that work.
    pub tickets: bool,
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
            tickets: has("tickets"),
        }
    }

    /// The `lead-end`'s `closed` field; none when nothing was closed.
    pub fn list(self) -> Option<String> {
        Closed {
            origin: false,
            tickets: false,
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
            (self.tickets, "tickets"),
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
