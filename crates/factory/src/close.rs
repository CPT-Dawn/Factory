//! Closing a finished lead whose branch is merged (#101): its herdr workspace, then its worktree,
//! then its branch on `origin` and here. The report, the transcript and the stats stay.
//!
//! Each step asks again before it removes: whatever can't be proven safe is kept, and why goes to
//! the daemon's log. Run again after a daemon stopped halfway, it finishes what is left.

use std::fs;
use std::path::{Path, PathBuf};

use factory_adapters::gh::{BranchPulls, Gh};
use factory_adapters::git::{Cleanup, GitError, GitRepo};
use factory_adapters::herdr::{Agent, HerdrApi};
use factory_core::close::{Closed, Evidence, base_branch, merged};
use factory_core::lead::AgentStatus;
use serde::{Deserialize, Serialize};

/// What a spawn made of a repository, which a finished lead may leave behind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkout {
    /// The top of the repository the worktree was cut from.
    pub repo: PathBuf,
    /// The spawn's `--base`.
    pub base: String,
    pub branch: String,
    pub worktree: PathBuf,
    /// The commit the branch was cut at.
    pub start: String,
}

/// A branch proven merged: the commits it was judged at, which it must still be at to be deleted.
struct Merged {
    local: String,
    remote: Option<String>,
}

/// Closes what the finished lead `name` left of `checkout`, as far as is safe, and says what went.
pub async fn close<H: HerdrApi>(herdr: &H, name: &str, checkout: &Checkout) -> Closed {
    let mut closed = Closed::default();
    if let Err(kept) = steps(herdr, name, checkout, &mut closed).await {
        eprintln!("factory: kept what is left of {name}: {kept}");
    }
    closed
}

async fn steps<H: HerdrApi>(
    herdr: &H,
    name: &str,
    checkout: &Checkout,
    closed: &mut Closed,
) -> Result<(), String> {
    let judged = {
        let checkout = checkout.clone();
        blocking(move || judge(&GitRepo::at(&checkout.repo), &Gh, &checkout)).await?
    };
    close_workspaces(herdr, name, &checkout.worktree, closed).await?;
    let checkout = checkout.clone();
    let (tidied, went) = tokio::task::spawn_blocking(move || {
        let mut went = Closed::default();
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
    closed.worktree = went.worktree;
    closed.branch = went.branch;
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

/// Whether the lead's branch is merged into its base, and the commits that says it of.
fn judge(
    repo: &impl Cleanup,
    gh: &impl BranchPulls,
    checkout: &Checkout,
) -> Result<Merged, String> {
    let said = |e: GitError| e.to_string();
    let base = base_branch(&checkout.base);
    let local = repo
        .commit(&format!("refs/heads/{}", checkout.branch))
        .map_err(said)?;
    let (mut remote, mut pulls) = (None, Vec::new());
    if repo.has_origin().map_err(said)? {
        // A base `origin` lacks, or can't send now, leaves the refs here to judge by.
        if let Err(e) = repo.fetch(base) {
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
    let evidence = Evidence {
        base,
        start: &checkout.start,
        local: local.as_deref(),
        remote: remote.as_deref(),
        pulls: &pulls,
    };
    merged(&evidence, |rev, commit| {
        repo.holds(rev, commit).unwrap_or(false)
    })
    .map_err(|kept| kept.to_string())?;
    let local = local.ok_or("its branch is gone")?;
    Ok(Merged { local, remote })
}

/// Closes the workspaces open on the lead's worktree, unless an agent is still busy there.
async fn close_workspaces<H: HerdrApi>(
    herdr: &H,
    name: &str,
    worktree: &Path,
    closed: &mut Closed,
) -> Result<(), String> {
    let said = |e| format!("herdr: {e}");
    let workspaces: Vec<String> = herdr
        .workspaces()
        .await
        .map_err(said)?
        .into_iter()
        .filter(|workspace| {
            workspace
                .worktree
                .as_ref()
                .is_some_and(|on| Path::new(&on.checkout_path) == worktree)
        })
        .map(|workspace| workspace.workspace_id)
        .collect();
    let agents = herdr.agents().await.map_err(said)?;
    for agent in agents.iter().filter(|agent| agent.agent.is_some()) {
        let inside = workspaces.contains(&agent.workspace_id);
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
    for workspace in workspaces {
        herdr.close_workspace(&workspace).await.map_err(said)?;
        closed.workspace = true;
    }
    Ok(())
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

/// Removes the worktree, if it is clean and still on the lead's branch, then the branch.
fn tidy(
    repo: &impl Cleanup,
    worktree: &impl Cleanup,
    checkout: &Checkout,
    judged: &Merged,
    went: &mut Closed,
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
    if let Some(own) = worktrees.iter().find(|own| own.path == *here) {
        if own.branch.as_deref() != branch {
            return Err(format!("{} is no longer on its branch", here.display()));
        }
        if worktrees
            .iter()
            .any(|other| other.path != *here && other.path.starts_with(here))
        {
            return Err(format!("{} holds another worktree", here.display()));
        }
        if worktree.tracked_changes().map_err(said)? {
            return Err(format!("{} has uncommitted changes", here.display()));
        }
        repo.remove_checkout(here).map_err(said)?;
        went.worktree = true;
    }
    let name = format!("refs/heads/{}", checkout.branch);
    if repo.commit(&name).map_err(said)?.as_ref() != Some(&judged.local) {
        return Err("its branch moved while it was being closed".to_owned());
    }
    // `origin` may have deleted it by itself, as GitHub does on a merge when asked to.
    if repo.has_origin().map_err(said)?
        && let Some(commit) = repo.remote_commit(&checkout.branch).map_err(said)?
    {
        if judged.remote.as_ref() != Some(&commit) {
            return Err("its branch on origin moved while it was being closed".to_owned());
        }
        repo.delete_remote_branch(&checkout.branch, &commit)
            .map_err(said)?;
    }
    repo.delete_branch(&checkout.branch).map_err(said)?;
    went.branch = true;
    Ok(())
}
