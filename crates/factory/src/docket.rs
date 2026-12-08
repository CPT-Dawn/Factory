//! The daemon's Docket (CPT-Dawn/CockPit#52, #265): it reads the owner's repos on GitHub as the
//! daemon starts and every 5 minutes after, on the lab's clock: each repo that is neither
//! archived nor a fork, its open issues and PRs, and those changed since local midnight. Every
//! read is conditional, so an unchanged list costs no rate limit. A cockpit run reads what the
//! keeper holds and never reads GitHub; a read that fails keeps the last good lists, marked with
//! why and since when.
//!
//! The counts are worked out from those lists as each cockpit run asks, with the leads' holds as
//! they were last looked at: as each read starts, and on each change to the leads, so a daemon
//! that starts before herdr has listed its leads counts their work as held once it has. The holds
//! come from git only: a lead's repo is its checkout's remote on github.com, and its own branches
//! are that repo's worktree branches that start with its ticket prefix.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use factory_adapters::gh::{DocketReads, GhActions, GhError};
use factory_adapters::git::Repos;
use factory_core::docket::{self, Found, Hold, Reading};
use factory_core::fleet::{OWNER, github_repo};
use factory_core::lead;
use tokio::sync::watch;

use crate::clock;
use crate::leads::Holder;

/// How often the keeper looks at the clock.
const TICK: Duration = Duration::from_secs(1);

/// What names the holds of the leads that hold work now.
pub type Holds = Arc<dyn Fn() -> Vec<Hold> + Send + Sync>;

pub struct DocketKeeper<R: DocketReads = GhActions> {
    reads: R,
    kept: Mutex<Kept>,
    holds: Mutex<Vec<Hold>>,
}

/// The last good read's lists, and why the latest failed.
#[derive(Default)]
struct Kept {
    /// The open issues and PRs, those changed since `midnight`, and `midnight`.
    lists: Option<(Vec<Found>, Vec<Found>, i64)>,
    /// When the last good read was.
    seen: Option<i64>,
    error: Option<String>,
}

impl<R: DocketReads> DocketKeeper<R> {
    pub fn new(reads: R) -> DocketKeeper<R> {
        DocketKeeper {
            reads,
            kept: Mutex::new(Kept::default()),
            holds: Mutex::new(Vec::new()),
        }
    }

    /// The Docket from the last good read's lists and the leads' holds as last looked at.
    pub fn snapshot(&self) -> Reading {
        let holds = lock(&self.holds).clone();
        let kept = lock(&self.kept);
        Reading {
            docket: kept
                .lists
                .as_ref()
                .map(|(open, today, midnight)| docket::count(open, today, &holds, *midnight)),
            seen: kept.seen,
            error: kept.error.clone(),
        }
    }

    /// Reads as the daemon starts and every [`docket::REFRESH_MS`] after, looking at the holds
    /// again on each tick of `leads`, until the daemon stops.
    pub async fn run(self: Arc<Self>, holds: Holds, leads: watch::Receiver<u64>) {
        let mut leads = Some(leads);
        let mut last: Option<i64> = None;
        loop {
            let now = clock::lab_now_ms();
            if docket::due(last, now) {
                last = Some(now);
                let (keeper, holds) = (Arc::clone(&self), Arc::clone(&holds));
                let _ = tokio::task::spawn_blocking(move || {
                    *lock(&keeper.holds) = holds();
                    keeper.read();
                })
                .await;
            }
            tokio::select! {
                () = tokio::time::sleep(TICK) => {}
                () = changed(&mut leads) => {
                    let (keeper, holds) = (Arc::clone(&self), Arc::clone(&holds));
                    let _ = tokio::task::spawn_blocking(move || *lock(&keeper.holds) = holds())
                        .await;
                }
            }
        }
    }

    /// One read of the owner's repos and their issues and PRs.
    fn read(&self) {
        let now = clock::now();
        let midnight = docket::local_midnight(now.unix_millis(), clock::utc_offset(now));
        let read = self.lists(midnight);
        let mut kept = lock(&self.kept);
        match read {
            Ok((open, today)) => {
                // Only a whole round may forget pages: a failed one never reached some (#272).
                self.reads.sweep();
                *kept = Kept {
                    lists: Some((open, today, midnight)),
                    seen: Some(now.unix_millis()),
                    error: None,
                };
            }
            Err(GhError(why)) => kept.error = Some(why),
        }
    }

    /// The open issues and PRs of the owner's repos that are neither archived nor forks, and
    /// those changed since `midnight`.
    fn lists(&self, midnight: i64) -> Result<(Vec<Found>, Vec<Found>), GhError> {
        let mut open = Vec::new();
        let mut today = Vec::new();
        let repos = self.reads.owned_repos(OWNER)?;
        // The owner has repos: none means gh is signed in as someone else, whose empty Docket
        // must not pass for the owner's (#272).
        if repos.is_empty() {
            return Err(GhError(format!(
                "gh lists no repo of {OWNER}'s; check gh auth status names {OWNER}"
            )));
        }
        for repo in repos.iter().filter(|repo| !repo.archived && !repo.fork) {
            if repo.open > 0 {
                open.extend(self.reads.open_issues(&repo.name)?);
            }
            today.extend(self.reads.issues_since(&repo.name, midnight)?);
        }
        Ok((open, today))
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The next tick of `leads`; never, once its sender is gone.
async fn changed(leads: &mut Option<watch::Receiver<u64>>) {
    if let Some(receiver) = leads.as_mut()
        && receiver.changed().await.is_ok()
    {
        return;
    }
    *leads = None;
    std::future::pending::<()>().await;
}

/// The holds of `holders`, as git shows their repos: one whose repo is no checkout of a repo on
/// github.com holds nothing the Docket counts. One whose git can't be read holds what git still
/// shows, and is named in the daemon's log once while it can't, not on every look (#272):
/// `said` keeps what the last look named.
pub fn holds(holders: Vec<Holder>, git: &dyn Repos, said: &Mutex<HashSet<String>>) -> Vec<Hold> {
    let mut failing = HashSet::new();
    let holds = holders
        .into_iter()
        .filter_map(|holder| {
            let dir = holder.dir.as_deref()?;
            let at = git.at(dir);
            let slug = &holder.slug;
            let shown = dir.display();
            let mut cannot = |line: String| {
                failing.insert(line);
            };
            let urls = at
                .remote_urls()
                .map_err(|e| {
                    cannot(format!(
                        "factory: docket: cannot read the remotes of lead {slug} at {shown}: {e}; none of its work counts as held until git -C {shown} remote -v works"
                    ));
                })
                .ok()?;
            let repo = urls.iter().find_map(|url| github_repo(url))?;
            let prefix = lead::ticket_prefix(&holder.slug);
            let branches = at
                .worktree_branches()
                .map_err(|e| {
                    cannot(format!(
                        "factory: docket: cannot list the worktrees of lead {slug} at {shown}: {e}; only its spec and its own branch count as held until git -C {shown} worktree list works"
                    ));
                })
                .unwrap_or_default()
                .into_iter()
                .filter(|branch| branch.starts_with(&prefix))
                .collect();
            Some(Hold {
                spec: holder
                    .spec
                    .as_deref()
                    .and_then(|spec| docket::spec_issue(spec, &repo)),
                repo,
                branch: holder.branch,
                prefix,
                branches,
            })
        })
        .collect();
    let mut said = lock(said);
    for line in failing.difference(&said) {
        eprintln!("{line}");
    }
    *said = failing;
    holds
}
