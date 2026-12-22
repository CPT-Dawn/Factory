//! The daemon's Docket (CPT-Dawn/CockPit#52, #265): it reads the owner's repos on GitHub as the
//! daemon starts and every 5 minutes after, on the lab's clock: which repos are neither archived
//! nor forks, and, in one list each for all repos, the open issues and PRs and those changed since
//! local midnight. Every read is conditional, so an unchanged list costs no rate limit. A cockpit
//! run reads what the keeper holds and never reads GitHub; a read that fails keeps the last good
//! lists, marked with why and since when.
//!
//! The counts are worked out from those lists as each cockpit run asks.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use factory_adapters::gh::{DocketReads, GhError, Meter};
use factory_core::docket::{self, Found, Reading};
use factory_core::fleet::OWNER;

use crate::clock;
use crate::lock;
use crate::paths::look_every;

/// How often the keeper looks at the clock.
const TICK: Duration = Duration::from_secs(1);

pub struct DocketKeeper {
    meter: Arc<Meter>,
    reads: DocketReads,
    kept: Mutex<Kept>,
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

impl DocketKeeper {
    pub fn new(meter: Arc<Meter>) -> DocketKeeper {
        DocketKeeper {
            reads: DocketReads::new(Arc::clone(&meter)),
            meter,
            kept: Mutex::default(),
        }
    }

    /// The Docket from the last good read's lists.
    pub fn snapshot(&self) -> Reading {
        let kept = lock(&self.kept);
        Reading {
            docket: kept
                .lists
                .as_ref()
                .map(|(open, today, midnight)| docket::count(open, today, *midnight)),
            seen: kept.seen,
            error: kept.error.clone(),
        }
    }

    /// Reads as the daemon starts and every [`docket::REFRESH_MS`] after, until the daemon stops:
    /// more rarely on the reserve of the waits on CI ([`Meter::pace`]), and once a hold on GitHub's
    /// calls is over.
    pub async fn run(self: Arc<Self>) {
        let mut last: Option<i64> = None;
        loop {
            let now = clock::lab_now_ms();
            let every = self.meter.pace(docket::REFRESH_MS);
            if let Some(hold) = self.meter.held() {
                lock(&self.kept).error = Some(crate::github::why(&hold));
                last = None;
            } else if docket::due(last, now, every) {
                last = Some(now);
                let keeper = Arc::clone(&self);
                let _ = tokio::task::spawn_blocking(move || keeper.read()).await;
            }
            tokio::time::sleep(look_every(TICK)).await;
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
        let repos = self.reads.owned_repos(OWNER)?;
        // The owner has repos: none means gh is signed in as someone else, whose empty Docket
        // must not pass for the owner's (#272).
        if repos.is_empty() {
            return Err(GhError(format!(
                "gh lists no repo of {OWNER}'s; check gh auth status names {OWNER}"
            )));
        }
        let counted: HashSet<&str> = repos
            .iter()
            .filter(|repo| !repo.archived && !repo.fork)
            .map(|repo| repo.name.as_str())
            .collect();
        // The lists hold every repo the owner works in: other people's too.
        let of_counted = |mut found: Vec<Found>| {
            found.retain(|item| counted.contains(item.repo.as_str()));
            found
        };
        Ok((
            of_counted(self.reads.open_issues()?),
            of_counted(self.reads.issues_since(midnight)?),
        ))
    }
}
