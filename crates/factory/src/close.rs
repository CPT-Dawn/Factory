//! Closing a finished lead whose branch is merged (#101): its herdr workspace, then its worktree,
//! then the merged branches of its tickets, then its branch on `origin` and here. The report, the
//! transcript and the stats stay.
//!
//! The branches of its tickets (#111) are those named `factory/<slug>-…` and those its worktree
//! checked out. A pull request from any of them still open, or one with commits not landed, keeps
//! the lead whole; a landed one counts as its work, though its own branch has none.
//!
//! Each step asks again before it removes, and git is left to refuse a removal of what has
//! changed since: whatever can't be proven safe is kept, and why goes to the daemon's log. A lead
//! not closed at all says why in its `lead-end`, as `kept=workspace`.
//!
//! Before it removes a part (workspace, worktree, branch) the daemon keeps that it is about to,
//! and removes nothing it cannot keep so. A daemon that runs this again after one that stopped
//! halfway finishes what is left, and every run ends by asking after each part kept so: what the
//! `lead-end` lists is what this daemon saw go, and what of the rest is verifiably gone.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use factory_adapters::gh::{BranchPulls, Gh};
use factory_adapters::git::{Cleanup, GitError, GitRepo, kept_tip_ref, ticket_note};
use factory_adapters::herdr::{Agent, HerdrApi};
use factory_core::close::{
    BranchPull, Closed, Evidence, Standing, Ticket, base_branch, branch_standing, judged_base,
    merged, ticket_branches,
};
use factory_core::lead::{self, AgentStatus};
use serde::{Deserialize, Serialize};

/// What a spawn made of a repository, which a finished lead may leave behind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkout {
    /// The top of the repository the worktree was cut from.
    pub repo: PathBuf,
    /// The base the spawn named.
    pub base: String,
    pub branch: String,
    pub worktree: PathBuf,
    /// The id of the herdr workspace the spawn opened on the worktree.
    pub workspace: String,
    /// The commit the branch was cut at.
    pub start: String,
}

/// A branch proven merged: the commits it was judged at, which it must still be at to be deleted.
struct Merged {
    local: String,
    remote: Option<String>,
    /// The branches of the lead's tickets, each landed, and the commits each was judged at.
    tickets: Vec<Tips>,
    /// Some of them hold work of the lead's, or an earlier close judged so.
    ticket_work: bool,
}

/// A branch of the lead's tickets, and the commits it was judged at, here and on `origin`.
struct Tips {
    branch: String,
    local: Option<String>,
    remote: Option<String>,
    /// Another worktree has it checked out: never deleted with the lead.
    taken: bool,
}

/// A part kept, and why: for the `lead-end` to say.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Kept {
    pub part: &'static str,
    pub why: String,
}

/// What came of closing a lead, for its `lead-end`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ended {
    /// Each part seen to go or verifiably gone.
    pub closed: Closed,
    /// The branch is gone here, and `origin` could not be asked whether it is there too: not
    /// listed as closed until it can be: the daemon asks again, and writes a `lead-settled`
    /// when `origin` answers.
    pub pending: bool,
    /// The part git refused to remove, or that changed since it was judged, and why; the
    /// workspace, when the lead was judged not to be closed at all.
    pub kept: Option<Kept>,
    /// The branches of its tickets deleted with it, here and on `origin`.
    pub tickets: Vec<String>,
}

/// Keeps, where a restarted daemon finds them, the parts about to have been removed.
pub type Keep = Arc<dyn Fn(Closed) -> Result<(), String> + Send + Sync>;

/// How far closing a lead has come.
#[derive(Clone)]
struct Progress {
    /// The parts this daemon, or an earlier one, set out to remove.
    intended: Closed,
    /// The parts this daemon saw go.
    seen: Closed,
    keep: Keep,
    kept: Option<Kept>,
    /// The branches of its tickets this daemon deleted.
    tickets: Vec<String>,
}

impl Progress {
    /// Keeps that `part` is about to be removed; an error leaves it to stay.
    fn intend(&mut self, part: impl FnOnce(&mut Closed)) -> Result<(), String> {
        part(&mut self.intended);
        (self.keep)(self.intended).map_err(|e| format!("cannot keep what is to be removed: {e}"))
    }
}

/// Closes what the finished lead `name` left of `checkout`, as far as is safe, if `remove`; then
/// says what went. `intended` is what an earlier daemon set out to remove, and `keep` is handed
/// what is about to be, before each removal.
pub async fn close<H: HerdrApi>(
    herdr: &H,
    name: &str,
    checkout: &Checkout,
    remove: bool,
    intended: Closed,
    keep: Keep,
) -> Ended {
    let mut progress = Progress {
        intended,
        seen: Closed::default(),
        keep,
        kept: None,
        tickets: Vec::new(),
    };
    if remove && let Err(kept) = steps(herdr, name, checkout, &mut progress).await {
        eprintln!(
            "factory: kept what is left of {name}: {kept}; close it by hand once that is settled"
        );
    }
    reconcile(herdr, checkout, &progress).await
}

/// What of the lead went: each part seen to go, and each other one set out to be removed that is
/// gone now. One that can't be asked after is not listed; a branch gone here, and not known gone
/// from `origin`, which can't be asked, is pending.
async fn reconcile<H: HerdrApi>(herdr: &H, checkout: &Checkout, progress: &Progress) -> Ended {
    let Progress {
        intended,
        seen,
        ref kept,
        ref tickets,
        ..
    } = *progress;
    let mut closed = seen;
    if intended.workspace && !seen.workspace {
        // Asked by its id: one herdr lists without a worktree is still open.
        closed.workspace = herdr.workspaces().await.is_ok_and(|open| {
            open.iter()
                .all(|workspace| workspace.workspace_id != checkout.workspace)
        });
    }
    let checkout = checkout.clone();
    let asked = tokio::task::spawn_blocking(move || {
        let repo = GitRepo::at(&checkout.repo);
        if intended.worktree && !seen.worktree {
            closed.worktree = worktree_gone(&repo, &checkout.worktree);
        }
        let mut pending = false;
        if intended.branch && !seen.branch {
            // A tip still kept is let go, or its branch put back, by a later look: pending till then.
            if recover(&repo, &checkout.branch) {
                let here = local_standing(&repo, &checkout.branch);
                match branch_standing_of(&repo, &checkout.branch, here, intended.origin) {
                    Standing::Gone => closed.branch = true,
                    Standing::Unknown => pending = true,
                    Standing::Here => {}
                }
            } else {
                pending = true;
            }
        }
        (closed, pending)
    })
    .await;
    let (closed, pending) = asked.unwrap_or((seen, false));
    Ended {
        closed,
        pending,
        kept: kept.clone(),
        tickets: tickets.clone(),
    }
}

/// What a branch a `lead-end` left `pending=branch` came to, once `origin` was asked again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Settled {
    /// `origin` still can't say, or the branch here can't be read: asked again later.
    Still,
    /// The branch is here again, and stays.
    Here,
    /// Gone here, and `origin` has no such branch either.
    Closed,
    /// The branch is there, here or on `origin`, and stays.
    Kept(Kept),
}

/// Asks again whether the branch of `checkout` is gone, for a lead whose end said it was pending.
/// Gone takes the local ref confirmed absent, `origin` answering that it has none, whatever an
/// earlier daemon kept of it, and no tip of it kept: one is put back or let go first. Each git
/// call is given at most `patience`: one that hangs is given up as `Still`.
pub async fn settle(checkout: Checkout, patience: Duration) -> Settled {
    let asked = tokio::task::spawn_blocking(move || {
        settled(
            &GitRepo::at(&checkout.repo).within(patience),
            &checkout.branch,
        )
    })
    .await;
    asked.unwrap_or(Settled::Still)
}

fn settled(repo: &impl Cleanup, branch: &str) -> Settled {
    if !recover(repo, branch) {
        return Settled::Still;
    }
    match local_standing(repo, branch) {
        None => Settled::Still,
        Some(true) => Settled::Here,
        Some(false) => match branch_standing_of(repo, branch, Some(false), false) {
            Standing::Gone => Settled::Closed,
            Standing::Unknown => Settled::Still,
            Standing::Here => Settled::Kept(kept_back("origin has it again")),
        },
    }
}

/// The branch kept because it is there again, as `why` says, which is to be deleted by hand.
pub fn kept_back(why: &str) -> Kept {
    Kept {
        part: "branch",
        why: format!("{why}; delete it by hand if it is not wanted"),
    }
}

/// Whether the repository lists no worktree at `path` and nothing is there on disk.
fn worktree_gone(repo: &impl Cleanup, path: &Path) -> bool {
    let here = resolved(path);
    repo.worktrees()
        .is_ok_and(|listed| listed.iter().all(|worktree| worktree.path != here))
        && path.try_exists().is_ok_and(|there| !there)
}

/// Whether the local `branch` is there; none when its ref can't be read.
fn local_standing(repo: &impl Cleanup, branch: &str) -> Option<bool> {
    repo.commit(&format!("refs/heads/{branch}"))
        .ok()
        .map(|commit| commit.is_some())
}

/// Whether `branch`, which `here` says is there or not here (none: unread), is neither here nor
/// on `origin`, where there is one. `dropped`: `origin` was kept to have dropped it, so it is
/// not asked. The ref here is read once, by the caller: a second read could say otherwise.
fn branch_standing_of(
    repo: &impl Cleanup,
    branch: &str,
    here: Option<bool>,
    dropped: bool,
) -> Standing {
    let on_origin = || match repo.has_origin() {
        Ok(true) => repo
            .remote_commit(branch)
            .ok()
            .map(|commit| commit.is_some()),
        Ok(false) => Some(false),
        Err(_) => None,
    };
    let on_origin = if here == Some(false) {
        on_origin()
    } else {
        None
    };
    branch_standing(here, dropped, on_origin)
}

/// `path` as git names a worktree, with symlinks resolved, though the folder itself may be gone.
fn resolved(path: &Path) -> PathBuf {
    let from_parent = || {
        let parent = fs::canonicalize(path.parent()?).ok()?;
        Some(parent.join(path.file_name()?))
    };
    fs::canonicalize(path)
        .ok()
        .or_else(from_parent)
        .unwrap_or_else(|| path.to_owned())
}

/// The ids of the workspaces herdr has open on the worktree at `path`.
async fn workspaces_on<H: HerdrApi>(herdr: &H, path: &Path) -> Result<Vec<String>, String> {
    let open = herdr
        .workspaces()
        .await
        .map_err(|e| format!("herdr: {e}"))?;
    Ok(open
        .into_iter()
        .filter(|workspace| {
            workspace
                .worktree
                .as_ref()
                .is_some_and(|on| Path::new(&on.checkout_path) == path)
        })
        .map(|workspace| workspace.workspace_id)
        .collect())
}

async fn steps<H: HerdrApi>(
    herdr: &H,
    name: &str,
    checkout: &Checkout,
    progress: &mut Progress,
) -> Result<(), String> {
    let judged = {
        let (checkout, slug) = (checkout.clone(), lead::slug(name).to_owned());
        let worktree = GitRepo::at(&checkout.worktree);
        let ticket_work = progress.intended.tickets;
        let judging = blocking(move || {
            judge(
                &GitRepo::at(&checkout.repo),
                &worktree,
                &Gh,
                &checkout,
                &slug,
                ticket_work,
            )
        });
        // Not closed at all: the end says why, for whoever reads it to settle.
        judging.await.inspect_err(|why| {
            progress.kept = Some(Kept {
                part: "workspace",
                why: why.clone(),
            });
        })?
    };
    close_workspace(herdr, name, checkout, progress).await?;
    let checkout = checkout.clone();
    let mut went = progress.clone();
    let (tidied, went) = tokio::task::spawn_blocking(move || {
        let tidied = tidy(
            &GitRepo::at(&checkout.repo),
            &GitRepo::at(&checkout.worktree),
            &checkout,
            &judged,
            &mut went,
        );
        (tidied, went)
    })
    .await
    .map_err(|e| e.to_string())?;
    *progress = went;
    tidied
}

/// Runs the git and gh calls of `work` off the daemon's runtime.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

/// Whether the lead's branch, and every branch of its tickets, is merged into its base, and the
/// commits that says it of. `worktree` is the lead's, whose checkouts name branches of its
/// tickets as `slug`'s ticket prefix does; a branch another worktree has checked out is that one's.
/// `ticket_work`: an earlier daemon judged landed branches of its tickets its work, and set out to
/// delete them.
fn judge(
    repo: &impl Cleanup,
    worktree: &impl Cleanup,
    gh: &impl BranchPulls,
    checkout: &Checkout,
    slug: &str,
    ticket_work: bool,
) -> Result<Merged, String> {
    let said = |e: GitError| e.to_string();
    let local = repo
        .commit(&format!("refs/heads/{}", checkout.branch))
        .map_err(said)?;
    let origin = repo.has_origin().map_err(said)?;
    let (mut remote, mut pulls) = (None, Vec::new());
    if origin {
        // A base `origin` lacks, or can't send now, leaves the refs here to judge by.
        if let Err(e) = repo.fetch(base_branch(judged_base(&checkout.branch, &checkout.base))) {
            eprintln!("factory: {e}");
        }
        remote = repo.remote_commit(&checkout.branch).map_err(said)?;
        // Its commits may be new here, as after GitHub's "Update branch": fetched, to be read.
        if remote.is_some()
            && let Err(e) = repo.fetch(&checkout.branch)
        {
            eprintln!("factory: {e}");
        }
        pulls = gh
            .branch_pulls(&checkout.branch, &checkout.repo)
            .map_err(|e| format!("cannot list its pull requests: {e}"))?;
    }
    let found = tickets_of(repo, worktree, gh, checkout, slug, origin)?;
    let tickets: Vec<Ticket> = found
        .iter()
        .map(|(tips, pulls)| Ticket {
            branch: &tips.branch,
            local: tips.local.as_deref(),
            remote: tips.remote.as_deref(),
            pulls,
            taken: tips.taken,
        })
        .collect();
    let evidence = Evidence {
        branch: &checkout.branch,
        base: &checkout.base,
        start: &checkout.start,
        local: local.as_deref(),
        remote: remote.as_deref(),
        pulls: &pulls,
        tickets: &tickets,
        ticket_work,
    };
    let holds = |rev: &str, commit: &str| repo.holds(rev, commit).unwrap_or(false);
    merged(&evidence, holds).map_err(|kept| kept.to_string())?;
    let ticket_work = factory_core::close::ticket_work(&evidence, &holds);
    let local = local.ok_or("its branch is gone")?;
    let tickets = found.into_iter().map(|(tips, _)| tips).collect();
    Ok(Merged {
        local,
        remote,
        tickets,
        ticket_work,
    })
}

/// The branches of the lead's tickets that are still somewhere, with their pull requests: those
/// named for them, here and on `origin`, and those its worktree checked out; one another worktree
/// has checked out is that one's, and marked taken.
fn tickets_of(
    repo: &impl Cleanup,
    worktree: &impl Cleanup,
    gh: &impl BranchPulls,
    checkout: &Checkout,
    slug: &str,
    origin: bool,
) -> Result<Vec<(Tips, Vec<BranchPull>)>, String> {
    let said = |e: GitError| e.to_string();
    let prefix = lead::ticket_prefix(slug);
    let mut named = repo.branches_starting(&prefix).map_err(said)?;
    if origin {
        named.extend(repo.remote_branches_starting(&prefix).map_err(said)?);
    }
    // A worktree removed by an earlier daemon has no checkouts left to tell: the one it was on
    // was noted before it went.
    let mut visited = repo.noted_tickets(&checkout.branch).map_err(said)?;
    if checkout.worktree.is_dir() {
        visited.extend(worktree.visited_branches().map_err(said)?);
    }
    let here = resolved(&checkout.worktree);
    let elsewhere: Vec<String> = repo
        .worktrees()
        .map_err(said)?
        .into_iter()
        .filter(|other| other.path != here)
        .filter_map(|other| other.branch)
        .collect();
    let mut found = Vec::new();
    for branch in ticket_branches(&checkout.branch, &checkout.base, &prefix, &named, &visited) {
        let taken = elsewhere.contains(&branch);
        let local = repo.commit(&format!("refs/heads/{branch}")).map_err(said)?;
        let remote = if origin {
            repo.remote_commit(&branch).map_err(said)?
        } else {
            None
        };
        // One gone everywhere still tells, by a pull request merged from it, that it was work.
        if local.is_none() && remote.is_none() && (taken || !origin) {
            continue;
        }
        if remote.is_some()
            && let Err(e) = repo.fetch(&branch)
        {
            eprintln!("factory: {e}");
        }
        let pulls = if origin {
            gh.branch_pulls(&branch, &checkout.repo)
                .map_err(|e| format!("cannot list the pull requests of {branch}: {e}"))?
        } else {
            Vec::new()
        };
        if local.is_none() && remote.is_none() && pulls.is_empty() {
            continue;
        }
        found.push((
            Tips {
                branch,
                local,
                remote,
                taken,
            },
            pulls,
        ));
    }
    Ok(found)
}

/// Closes the workspace the spawn opened, if it is still on the lead's worktree, unless an agent
/// is busy on that worktree. Fails, so that the worktree and the branch stay, when another
/// workspace is open there; that one is left alone.
async fn close_workspace<H: HerdrApi>(
    herdr: &H,
    name: &str,
    checkout: &Checkout,
    progress: &mut Progress,
) -> Result<(), String> {
    let said = |e| format!("herdr: {e}");
    let worktree = &checkout.worktree;
    let on_worktree = workspaces_on(herdr, worktree).await?;
    let agents = herdr.agents().await.map_err(said)?;
    for agent in agents.iter().filter(|agent| agent.agent.is_some()) {
        let inside = on_worktree.contains(&agent.workspace_id);
        let ours = agent.name.as_deref() == Some(name) || works_in(agent, worktree);
        if inside && busy(agent) {
            return Err(format!("an agent is busy in pane {}", agent.pane_id));
        }
        if !inside && ours {
            return Err(format!(
                "an agent of its worktree runs in pane {}",
                agent.pane_id
            ));
        }
    }
    let (own, others): (Vec<String>, Vec<String>) = on_worktree
        .into_iter()
        .partition(|id| *id == checkout.workspace);
    for workspace in own {
        progress.intend(|part| part.workspace = true)?;
        herdr.close_workspace(&workspace).await.map_err(said)?;
        progress.seen.workspace = true;
    }
    match others.first() {
        Some(other) => Err(format!("workspace {other} is open on its worktree too")),
        None => Ok(()),
    }
}

/// Whether an agent is in a turn, at a dialog, or in a state herdr has not settled on.
fn busy(agent: &Agent) -> bool {
    !matches!(
        AgentStatus::parse(&agent.agent_status),
        AgentStatus::Idle | AgentStatus::Done
    )
}

fn works_in(agent: &Agent, worktree: &Path) -> bool {
    agent
        .cwd
        .as_ref()
        .is_some_and(|cwd| Path::new(cwd).starts_with(worktree))
}

/// Keeps the worktree at `here`, and says why, for the `lead-end`; the error that stops the
/// closing, which says what to do next.
fn keep_worktree(progress: &mut Progress, here: &Path, why: String) -> String {
    let error = format!(
        "{}: {why}; settle it, then remove it with `git worktree remove` and delete its branch by hand",
        here.display()
    );
    progress.kept = Some(Kept {
        part: "worktree",
        why,
    });
    error
}

/// The first line git said when it refused, without the command or the worktree's path.
fn refusal(said: &GitError, worktree: &Path) -> String {
    let said = said.to_string();
    let said = said
        .split_once(" failed: ")
        .map_or(said.as_str(), |(_, said)| said);
    let said = said.replace(&worktree.display().to_string(), "<worktree>");
    format!(
        "git refused: {}",
        said.chars().take(160).collect::<String>()
    )
}

/// Removes the worktree, if git finds nothing in it that is not in the branch and it is still on
/// the lead's branch, then the branch. What git refuses is kept whole: the worktree and both
/// branches, with the reason for the `lead-end`.
fn tidy(
    repo: &impl Cleanup,
    worktree: &impl Cleanup,
    checkout: &Checkout,
    judged: &Merged,
    progress: &mut Progress,
) -> Result<(), String> {
    let said = |e: GitError| e.to_string();
    let worktrees = repo.worktrees().map_err(said)?;
    // git names its worktrees with symlinks resolved.
    let here = &fs::canonicalize(&checkout.worktree).unwrap_or_else(|_| checkout.worktree.clone());
    let branch = Some(checkout.branch.as_str());
    if let Some(other) = worktrees
        .iter()
        .find(|other| other.path != *here && other.branch.as_deref() == branch)
    {
        return Err(format!(
            "{} has its branch checked out",
            other.path.display()
        ));
    }
    let own = worktrees.iter().find(|own| own.path == *here);
    let on = own.and_then(|own| own.branch.clone());
    // Each before the worktree, whose checkouts named some, goes: a restart still finds them.
    drop_tickets(repo, &checkout.branch, judged, progress, |ticket| {
        on.as_deref() != Some(ticket)
    })?;
    if let Some(own) = own {
        // Left on a landed branch of its tickets, it is as done as on its own.
        let landed_ticket = judged
            .tickets
            .iter()
            .any(|ticket| !ticket.taken && own.branch.as_deref() == Some(ticket.branch.as_str()));
        if own.branch.as_deref() != branch && !landed_ticket {
            let why = "it is no longer on its branch".to_owned();
            return Err(keep_worktree(progress, here, why));
        }
        if worktrees
            .iter()
            .any(|other| other.path != *here && other.path.starts_with(here))
        {
            let why = "it holds another worktree".to_owned();
            return Err(keep_worktree(progress, here, why));
        }
        if worktree.tracked_changes().map_err(said)? {
            let why = "it has uncommitted changes".to_owned();
            return Err(keep_worktree(progress, here, why));
        }
        progress.intend(|part| part.worktree = true)?;
        // A restart finds the landed ticket it is on by this note, once its reflog has gone.
        if landed_ticket
            && let Some((ticket, Some(local))) = own.branch.as_deref().and_then(|on| {
                judged
                    .tickets
                    .iter()
                    .find(|ticket| ticket.branch == on)
                    .map(|ticket| (on, ticket.local.as_deref()))
            })
        {
            repo.note_ticket(&checkout.branch, ticket, local)
                .map_err(said)?;
        }
        // git removes ignored files with the worktree, a repository among them, without a word:
        // asked last, right before git is. One made after this look goes with it (ADR 0003).
        if let Some(nested) = worktree.ignored_repositories().map_err(said)?.first() {
            let why = format!(
                "it holds a repository in an ignored folder, {}",
                nested.display()
            );
            return Err(keep_worktree(progress, here, why));
        }
        // No `--force`, and nothing cleaned first: git itself refuses a worktree with untracked
        // files, a lock, a submodule or a nested repository, and all of it stays.
        if let Err(refused) = repo.remove_checkout(here) {
            return Err(keep_worktree(progress, here, refusal(&refused, here)));
        }
        progress.seen.worktree = true;
    }
    // The one its worktree is on goes once the worktree has.
    drop_tickets(repo, &checkout.branch, judged, progress, |_| true)?;
    let name = format!("refs/heads/{}", checkout.branch);
    if repo.commit(&name).map_err(said)?.as_ref() != Some(&judged.local) {
        return Err("its branch moved while it was being closed".to_owned());
    }
    // `origin` may have deleted it by itself, as GitHub does on a merge when asked to.
    let origin = repo.has_origin().map_err(said)?;
    if origin && let Some(commit) = repo.remote_commit(&checkout.branch).map_err(said)? {
        if judged.remote.as_ref() != Some(&commit) {
            return Err("its branch on origin moved while it was being closed".to_owned());
        }
        progress.intend(|part| part.branch = true)?;
        repo.delete_remote_branch(&checkout.branch, &commit)
            .map_err(said)?;
    }
    // Kept before the local ref goes, so that a restart that cannot reach `origin` still knows.
    if origin {
        progress.intend(|part| part.origin = true)?;
    }
    progress.intend(|part| part.branch = true)?;
    // git deletes a ref a worktree has checked out: asked while git holds the ref's lock to
    // delete it, so a daemon that stops before it has heard the answer deletes nothing.
    let mut taken = None;
    let deleted = repo
        .delete_branch(&checkout.branch, &judged.local, &mut || {
            taken = repo
                .worktrees()?
                .into_iter()
                .find(|on| on.branch.as_deref() == branch)
                .map(|on| on.path);
            Ok(taken.is_some())
        })
        .map_err(said)?;
    if !deleted {
        let on = taken.unwrap_or_default();
        return Err(format!("{} has its branch checked out", on.display()));
    }
    // One checked out between that look and the commit is on a branch that is gone: put back,
    // as it is when the worktrees can't be listed to tell.
    let on = repo
        .worktrees()
        .map(|on| on.into_iter().find(|on| on.branch.as_deref() == branch));
    if !matches!(on, Ok(None)) {
        let put_back = match repo.restore_branch(&checkout.branch, &judged.local) {
            Ok(()) => format!("put back at {}", judged.local),
            Err(e) => format!("not put back: {e}"),
        };
        return Err(match on {
            Ok(Some(on)) => format!(
                "{} checked out its branch as it was deleted; {put_back}",
                on.path.display()
            ),
            _ => format!("cannot list the worktrees after its branch was deleted; {put_back}"),
        });
    }
    // A tip that can't be let go now is not seen to go: the look after asks again, and keeps
    // the branch pending until one lets it go.
    repo.forget_tip(&checkout.branch, &judged.local)
        .map_err(|e| format!("its branch is deleted, but not the tip kept of it: {e}"))?;
    repo.forget_branch(&checkout.branch);
    progress.seen.branch = true;
    Ok(())
}

/// Deletes each landed branch of the lead's tickets that `now` picks and no other worktree has
/// checked out, and not yet gone; one that can't be is kept, and the daemon's log says how to
/// finish it by hand. Before the first goes, or loses its note, that they were judged the lead's
/// work is kept, where they were, so a restart that finds none of them left still counts it; an
/// error leaves them all.
fn drop_tickets(
    repo: &impl Cleanup,
    lead: &str,
    judged: &Merged,
    progress: &mut Progress,
    now: impl Fn(&str) -> bool,
) -> Result<(), String> {
    for ticket in &judged.tickets {
        let branch = &ticket.branch;
        if ticket.taken || !now(branch) || progress.tickets.contains(branch) {
            continue;
        }
        if judged.ticket_work && !progress.intended.tickets {
            progress.intend(|part| part.tickets = true)?;
        }
        if ticket.local.is_none() && ticket.remote.is_none() {
            forget_ticket(repo, lead, branch);
            continue;
        }
        match drop_ticket(repo, ticket) {
            Ok(()) => {
                forget_ticket(repo, lead, branch);
                progress.tickets.push(branch.clone());
            }
            Err(why) => {
                let quoted = quoted(branch);
                eprintln!(
                    "factory: kept {branch}, a branch of a closed lead's tickets: {why}; once it is \
                     settled, delete it by hand with git push origin --delete {quoted} and git branch -D {quoted}"
                );
            }
        }
    }
    Ok(())
}

/// Drops the note of `ticket` as a branch of the lead on `lead`'s tickets; the daemon's log says
/// how to drop one git won't.
fn forget_ticket(repo: &impl Cleanup, lead: &str, ticket: &str) {
    if let Err(e) = repo.forget_ticket(lead, ticket) {
        let note = ticket_note(lead, ticket);
        eprintln!(
            "factory: kept {note}, the note of {ticket} as a branch of a closed lead's tickets: {e}; \
             drop it by hand with git update-ref -d {}",
            quoted(&note)
        );
    }
}

/// `text` as one shell word, in single quotes: a branch name may hold `;`, `$` or `'`.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Deletes a landed branch of the lead's tickets on `origin`, then here, each only while it is
/// where it was judged; one a worktree has checked out stays here.
fn drop_ticket(repo: &impl Cleanup, ticket: &Tips) -> Result<(), String> {
    let said = |e: GitError| e.to_string();
    let branch = ticket.branch.as_str();
    if let Some(judged) = &ticket.remote {
        match repo.remote_commit(branch).map_err(said)? {
            Some(now) if now == *judged => {
                repo.delete_remote_branch(branch, judged).map_err(said)?;
            }
            Some(_) => return Err("it moved on origin while it was being closed".to_owned()),
            None => {}
        }
    }
    let Some(local) = &ticket.local else {
        return Ok(());
    };
    let checked_out = || -> Result<bool, GitError> {
        Ok(repo
            .worktrees()?
            .iter()
            .any(|on| on.branch.as_deref() == Some(branch)))
    };
    if !repo
        .delete_branch(branch, local, &mut || checked_out())
        .map_err(said)?
    {
        return Err("a worktree has it checked out".to_owned());
    }
    // One checked out between that look and the commit is on a branch that is gone: put back.
    if !matches!(checked_out(), Ok(false)) {
        let put_back = match repo.restore_branch(branch, local) {
            Ok(()) => format!("put back at {local}"),
            Err(e) => format!("not put back: {e}"),
        };
        return Err(format!(
            "a worktree checked it out as it was deleted; {put_back}"
        ));
    }
    match repo.forget_tip(branch, local) {
        Ok(()) => repo.forget_branch(branch),
        // Nothing puts back a ticket's branch, so no later look lets go of its tip.
        Err(e) => {
            let kept = kept_tip_ref(branch);
            eprintln!(
                "factory: kept {kept}, the tip of {branch}, a deleted branch of a closed lead's \
                 tickets: {e}; drop it by hand with git update-ref -d {} {local}",
                quoted(&kept)
            );
        }
    }
    Ok(())
}

/// Puts back the branch an earlier daemon deleted while a worktree checked it out, at the tip
/// kept of it, when it stopped before it could; the tip of one no worktree has is let go.
/// Whether no tip of it is kept now: false when one is, or can't be told.
fn recover(repo: &impl Cleanup, branch: &str) -> bool {
    let tip = match repo.kept_tip(branch) {
        Ok(Some(tip)) => tip,
        Ok(None) => return true,
        Err(_) => return false,
    };
    let Ok(worktrees) = repo.worktrees() else {
        return false;
    };
    let taken = worktrees
        .iter()
        .find(|on| on.branch.as_deref() == Some(branch));
    match (local_standing(repo, branch), taken) {
        (Some(false), Some(on)) => match repo.restore_branch(branch, &tip) {
            Ok(()) => true,
            Err(e) => {
                eprintln!(
                    "factory: cannot put back {branch}, which {} has checked out: {e}; make it again with git branch {branch} {tip}",
                    on.path.display()
                );
                false
            }
        },
        (Some(false), None) => {
            let let_go = repo.forget_tip(branch, &tip).is_ok();
            if let_go {
                repo.forget_branch(branch);
            }
            let_go
        }
        // Made again since, so the tip says nothing of it.
        (Some(true), _) => repo.forget_tip(branch, &tip).is_ok(),
        (None, _) => false,
    }
}
