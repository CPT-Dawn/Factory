//! The daemon's Docket (CPT-Dawn/CockPit#52, #265): it searches GitHub for the owner's open
//! issues and PRs, and those changed since local midnight, every 5 minutes on the lab's clock,
//! and keeps the counts for the cockpit. A cockpit run reads what it keeps and never searches.
//! A search that fails keeps the last good counts, marked with why and since when.
//!
//! The leads' holds are looked at as each search lands, with git only: a lead's repo is its
//! checkout's remote on github.com, and its own branches are that repo's worktree branches that
//! start with its ticket prefix.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use factory_adapters::git::Repos;
use factory_adapters::search::{GhSearch, Search};
use factory_core::docket::{self, Hold, REFRESH_MS, Reading};
use factory_core::fleet::{OWNER, github_repo};
use factory_core::lead;

use crate::clock;
use crate::leads::Holder;

/// How often the keeper looks at the clock.
const TICK: Duration = Duration::from_secs(1);

/// What names the holds of the leads that hold work now.
pub type Holds = Arc<dyn Fn() -> Vec<Hold> + Send + Sync>;

pub struct DocketKeeper<S: Search = GhSearch> {
    search: S,
    reading: Mutex<Reading>,
}

impl<S: Search> DocketKeeper<S> {
    pub fn new(search: S) -> DocketKeeper<S> {
        DocketKeeper {
            search,
            reading: Mutex::new(Reading::default()),
        }
    }

    /// The Docket as the last search left it.
    pub fn snapshot(&self) -> Reading {
        self.reading().clone()
    }

    fn reading(&self) -> MutexGuard<'_, Reading> {
        self.reading
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Searches as the daemon starts and every [`REFRESH_MS`] after, until the daemon stops.
    pub async fn run(self: Arc<Self>, holds: Holds) {
        let mut last: Option<i64> = None;
        loop {
            let now = clock::lab_now_ms();
            if last.is_none_or(|at| now.saturating_sub(at) >= REFRESH_MS) {
                last = Some(now);
                let (keeper, holds) = (Arc::clone(&self), Arc::clone(&holds));
                let _ = tokio::task::spawn_blocking(move || keeper.read(&holds())).await;
            }
            tokio::time::sleep(TICK).await;
        }
    }

    /// One search of the owner's issues and PRs, counted with `holds`.
    pub fn read(&self, holds: &[Hold]) {
        let now = clock::now();
        let midnight = docket::local_midnight(now.unix_millis(), clock::utc_offset(now));
        let searched = self
            .search
            .search(&docket::search_open(OWNER))
            .and_then(|open| {
                let today = self.search.search(&docket::search_since(OWNER, midnight))?;
                Ok((open, today))
            });
        let mut reading = self.reading();
        match searched {
            Ok((open, today)) => {
                *reading = Reading {
                    docket: Some(docket::count(&open, &today, holds, midnight)),
                    seen: Some(now.unix_millis()),
                    error: None,
                };
            }
            Err(e) => reading.error = Some(e.0),
        }
    }
}

/// The holds of `holders`, as git shows their repos: one whose repo is no checkout of a repo on
/// github.com holds nothing the Docket counts.
pub fn holds(holders: Vec<Holder>, git: &dyn Repos) -> Vec<Hold> {
    holders
        .into_iter()
        .filter_map(|holder| {
            let at = git.at(holder.dir.as_deref()?);
            let repo = at
                .remote_urls()
                .ok()?
                .iter()
                .find_map(|url| github_repo(url))?;
            let prefix = lead::ticket_prefix(&holder.slug);
            let branches = at
                .worktree_branches()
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
        .collect()
}

#[cfg(test)]
mod tests {
    use factory_adapters::gh::GhError;
    use factory_adapters::search::FakeSearch;
    use factory_core::docket::Found;

    use super::*;

    fn found(number: u64, labels: &[&str]) -> Found {
        Found {
            repo: "CPT-Dawn/shop".to_owned(),
            number,
            archived: false,
            fork: false,
            pull: None,
            labels: labels.iter().map(|l| (*l).to_owned()).collect(),
            created: 0,
            closed: None,
        }
    }

    #[test]
    fn a_failed_search_keeps_the_last_counts_and_says_why() {
        let search = FakeSearch::default();
        *search.answers.lock().unwrap() = vec![(
            docket::search_open(OWNER),
            Ok(vec![found(1, &["ready-for-agent"])]),
        )];
        let keeper = DocketKeeper::new(search);

        keeper.read(&[]);
        let good = keeper.snapshot();
        *keeper.search.answers.lock().unwrap() = vec![(
            docket::search_open(OWNER),
            Err(GhError("gh: HTTP 502".to_owned())),
        )];
        keeper.read(&[]);
        let failed = keeper.snapshot();

        assert_eq!(good.docket.as_ref().map(|d| d.agents.waiting), Some(1));
        assert_eq!(good.error, None);
        assert_eq!(
            (failed.docket, failed.seen, failed.error.as_deref()),
            (good.docket, good.seen, Some("gh: HTTP 502"))
        );
    }
}
