//! `factory wait review`: blocks, silent, until the review of a label has ended, and prints
//! its one-line result.
//!
//! The ledger's `review` event is the end of a review. The daemon also keeps, in its database,
//! when the latest run of each label began (its `review.begin`, sent before any step that can
//! take long), so a wait on a label that is being run again waits for that run's event instead
//! of answering from an earlier run's, across a daemon restart too.

use std::env;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use factory_adapters::git::{GitRepo, Repo};
use factory_core::duration;
use factory_core::exit::Exit;
use factory_core::finished;
use factory_core::review::check_label;
use factory_core::timestamp::Timestamp;
use serde_json::Value;
use tokio::sync::Notify;

use crate::client;
use crate::clock;
use crate::ledger::Ledger;
use crate::output::{Done, Failure};
use crate::paths::Paths;
use crate::protocol::{ReviewRef, WAIT_REVIEW, WaitReviewParams};
use crate::store::Store;
use factory_core::event::Fields;

pub fn wait(label: &str, timeout: Duration) -> Result<Done, Failure> {
    check_label(label).map_err(|e| Failure::usage(e.to_string()))?;
    let paths = Paths::from_env()?;
    // The repo the review ran in, as the review named it; a directory that is no repo waits
    // for the label in any.
    let repo = env::current_dir()
        .ok()
        .and_then(|cwd| GitRepo::at(&cwd).name().ok());
    let waiter = client::waiter();
    let params = |resume, timeout_secs| WaitReviewParams {
        label: label.to_owned(),
        repo: repo.clone(),
        waiter: waiter.clone(),
        timeout_secs,
        resume,
    };
    let event: Fields = client::hold(&paths, WAIT_REVIEW, params, timeout)?;
    let ended = finished::of(&event);
    let mut json = event;
    json.insert("exit".to_owned(), Value::from(ended.exit.code()));
    let mut done = Done::new(ended.line, Value::Object(json));
    done.exit = ended.exit;
    // Whole, as `factory review`'s line is: it ends in the report's path.
    done.whole = true;
    Ok(done)
}

/// When each review last began, and the waits that watch for one to end.
pub struct Reviews {
    store: Mutex<Store>,
    changed: Notify,
}

impl Reviews {
    pub fn new(store: Store) -> Reviews {
        Reviews {
            store: Mutex::new(store),
            changed: Notify::new(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Store> {
        self.store
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Notes that `review` is under way now, and returns the moment, after every start of its
    /// label noted before: an event of its label from a run that began earlier is the end of
    /// that run, not of this one.
    pub fn started(&self, review: &ReviewRef) -> Result<Timestamp, Failure> {
        let began = self
            .lock()
            .review_began(&review.repo, &review.label, clock::now().unix_millis())
            .map_err(unnoted_start)?;
        Ok(Timestamp::from_unix_millis(began))
    }

    /// Wakes the waits: a `review` event landed.
    pub fn landed(&self) {
        self.changed.notify_waiters();
    }

    /// Names in `event`, a logged `review` event that names no moment as `began` (one logged by
    /// hand), the start of its label's latest run, or a start noted now when none of its label
    /// was: the event ends that run, and none begun after, by the starts' own order, whatever the
    /// wall clock did. No run begins until the returned hold is dropped, so the caller lands the
    /// event in the ledger first.
    pub fn stamp_began(&self, event: &mut Fields) -> Result<StartsHeld<'_>, Failure> {
        let store = self.lock();
        let unstamped = event
            .get("began")
            .and_then(Value::as_str)
            .and_then(Timestamp::parse)
            .is_none();
        if let (true, Some(label)) = (unstamped, event.get("label").and_then(Value::as_str)) {
            let repo = event.get("repo").and_then(Value::as_str);
            let began = match store.review_start(repo, label).map_err(unreadable_starts)? {
                Some(began) => began,
                None => store
                    .review_began(repo.unwrap_or_default(), label, clock::now().unix_millis())
                    .map_err(unnoted_start)?,
            };
            event.insert(
                "began".to_owned(),
                Value::from(Timestamp::from_unix_millis(began).to_string()),
            );
        }
        Ok(StartsHeld { _store: store })
    }

    /// When the latest run of `label` (in `repo`, when one is named) began, if one was noted.
    pub fn began(&self, repo: Option<&str>, label: &str) -> Result<Option<Timestamp>, Failure> {
        let began = self
            .lock()
            .review_start(repo, label)
            .map_err(unreadable_starts)?;
        Ok(began.map(Timestamp::from_unix_millis))
    }

    /// The latest `review` event of `label` that ends a run begun at `since` or later: `since` is
    /// when the latest run began as the wait began (as this daemon or an earlier one saw it), so
    /// that run's end answers, or a later run's, never an earlier run's. Fails with exit 124 when
    /// none lands by `deadline`, `limit` after the wait began.
    pub async fn wait(
        &self,
        ledger: &Arc<Ledger>,
        params: &WaitReviewParams,
        since: Option<Timestamp>,
        deadline: tokio::time::Instant,
        limit: Duration,
    ) -> Result<Fields, Failure> {
        loop {
            // Enabled before the look, so an end that lands during it is not missed.
            let mut changed = std::pin::pin!(self.changed.notified());
            changed.as_mut().enable();
            let found = {
                let ledger = Arc::clone(ledger);
                let (repo, label) = (params.repo.clone(), params.label.clone());
                tokio::task::spawn_blocking(move || {
                    ledger.last_review(repo.as_deref(), &label, |event| ended_since(event, since))
                })
                .await
                .map_err(|e| {
                    Failure::precondition(format!(
                        "reading the ledger failed in the daemon: {e}; retry"
                    ))
                })?
                .map_err(|e| {
                    Failure::precondition(format!(
                        "cannot read the ledger: {e}; check FACTORY_STATE and XDG_STATE_HOME"
                    ))
                })?
            };
            if let Some(event) = found {
                return Ok(event);
            }
            if tokio::time::timeout_at(deadline, changed).await.is_err() {
                return Err(Failure::new(
                    Exit::Timeout,
                    format!(
                        "no review {} ended within {}; wait again",
                        params.label,
                        duration::show(limit)
                    ),
                ));
            }
        }
    }
}

/// Holds off every start of a review while it lives.
#[must_use]
pub struct StartsHeld<'a> {
    _store: std::sync::MutexGuard<'a, Store>,
}

fn unnoted_start(e: rusqlite::Error) -> Failure {
    Failure::precondition(format!(
        "cannot note the review's start in the database: {e}; check FACTORY_STATE"
    ))
}

fn unreadable_starts(e: rusqlite::Error) -> Failure {
    Failure::precondition(format!(
        "cannot read the reviews' starts from the database: {e}; check FACTORY_STATE"
    ))
}

/// Whether `event` ends the run that began at `began`: one that names when its run began ends
/// that run or a later one, and one that does not (logged by an older factory) ends whatever run
/// it landed after on the wall clock. Any event ends a run no one saw begin.
fn ended_since(event: &Fields, began: Option<Timestamp>) -> bool {
    let at = |key| {
        event
            .get(key)
            .and_then(Value::as_str)
            .and_then(Timestamp::parse)
    };
    match (began, at("began").or_else(|| at("ts"))) {
        (Some(began), Some(ended)) => ended >= began,
        _ => true,
    }
}
