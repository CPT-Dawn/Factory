//! The daemon's CI watcher (spec #67, stories 25 to 29 and 42): it reads each `[ci]` repo's
//! self-hosted runners, its queued and running workflow jobs, the checks of its open
//! `factory/*` pull requests, and the checks and workflow runs of its main's latest head, for
//! the status screen and the cockpit. Main is read with the rest of the repo, so it adds no read
//! while nothing needs watching.
//!
//! It reads every repo once as the daemon starts, main included, so the runner fleet and a red
//! main show even when nothing needs watching (#79), and once each repo it finds later: it looks for the repos to watch
//! again each time it looks for live work, so one cloned into `~/Kode` shows up without a
//! restart. After that it reads only while something needs watching: a
//! `factory wait ci` on one of the repos'
//! pull requests wakes it, and it reads a repo every minute while the last answer shows an open
//! factory pull request, a job not yet completed or an unfinished workflow run on main's head,
//! or while the factory has live work in it: a
//! lead herdr shows at work in a checkout of the repo (its `origin` on github.com), while one of
//! the repo's worktrees is on a `factory/*` branch. Reviews and waits count through the lead
//! they run under. Live work is looked at again on each change to the leads and every minute,
//! with git and herdr's picture only, so an idle factory costs GitHub nothing past that first
//! read. A read that fails keeps the last good answer, marked with why, and every answer is kept in the database, so a restarted daemon resumes the watch.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use factory_adapters::gh::{Actions, GhActions, GhError, HOST};
use factory_adapters::git::Repos;
use factory_core::ci::{Watched, WorkflowRun};
use factory_core::fleet::{
    Ci, Job, MAIN, Main, OWNER, Pull, PullState, RepoCi, github_repo, is_factory_branch,
};
use tokio::sync::broadcast::{
    self,
    error::{RecvError, TryRecvError},
};
use tokio::sync::watch;

use crate::clock;
use crate::config::CiWatch;
use crate::output::Failure;
use crate::store::Store;

/// How long the watcher leaves between reads, on the lab's clock.
const INTERVAL_MS: i64 = 60_000;
/// How often a watcher with something to watch looks at the clock.
const TICK: Duration = Duration::from_secs(1);
/// How far before the last good answer a read looks for runs updated since, for the clocks of
/// GitHub and of this machine to disagree.
const OVERLAP_MS: i64 = 120_000;
/// What names the repos, of those it is given, that the factory has live work in.
pub type LiveWork = Arc<dyn Fn(&[String]) -> Vec<String> + Send + Sync>;
/// What finds the repos to watch as `~/Kode` and the config show them now
/// ([`crate::config::ci_watch`]).
pub type Discover = Arc<dyn Fn() -> Result<CiWatch, Failure> + Send + Sync>;

/// How often an idle watcher looks again for live work, on top of each change to the leads.
const LIVE_LOOK: Duration = Duration::from_secs(60);
/// How far back the first read of a repo looks for runs updated since.
const LOOKBACK_MS: i64 = 3_600_000;
/// What a failed GitHub read tells the owner to do.
const RETRY: &str =
    "the last good answer stays shown; check `gh auth status`, or leave the repo out in [ci] repos";

pub struct Fleet<A: Actions = GhActions> {
    actions: Arc<A>,
    store: Mutex<Store>,
    ci: Mutex<Ci>,
}

impl<A: Actions> Fleet<A> {
    /// The watcher of `watch`'s repos, from the answers the database kept; when the config
    /// can't be read (`watch` is that failure), one that watches nothing and says why.
    pub fn open(watch: Result<CiWatch, Failure>, store: Store, actions: A) -> Fleet<A> {
        let fleet = Fleet {
            actions: Arc::new(actions),
            store: Mutex::new(store),
            ci: Mutex::new(Ci::default()),
        };
        fleet.rewatch(watch);
        fleet
    }

    /// Watches `watch`'s repos from now on, in its order: a repo watched already keeps its
    /// answer, a new one starts from the answer the database kept; when the config can't be
    /// read (`watch` is that failure), it watches nothing and says why. Names the repos it
    /// watches now that it didn't.
    fn rewatch(&self, watch: Result<CiWatch, Failure>) -> Vec<String> {
        let watch = match watch {
            Ok(watch) => watch,
            Err(failure) => {
                *self.ci() = Ci {
                    error: Some(failure.message),
                    ..Ci::default()
                };
                return Vec::new();
            }
        };
        let before = self.ci().repos.clone();
        let mut added = Vec::new();
        let repos = watch
            .repos
            .iter()
            .map(|repo| {
                if let Some(kept) = before.iter().find(|r| r.repo.eq_ignore_ascii_case(repo)) {
                    return kept.clone();
                }
                added.push(repo.clone());
                self.kept(repo)
            })
            .collect();
        let mut ci = self.ci();
        ci.expected = watch.expected;
        ci.error = None;
        ci.repos = repos;
        added
    }

    /// `repo`'s CI as the database kept it.
    fn kept(&self, repo: &str) -> RepoCi {
        let store = self
            .store
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // The next good read replaces what couldn't be read.
        store.ci(repo).unwrap_or_else(|e| RepoCi {
            repo: repo.to_owned(),
            error: Some(format!(
                "cannot read the CI the database keeps: {e}; check FACTORY_STATE, or move \
                 factory.db aside"
            )),
            ..RepoCi::default()
        })
    }

    /// The names of the watched repos.
    fn repos(&self) -> Vec<String> {
        self.ci().repos.iter().map(|r| r.repo.clone()).collect()
    }

    /// The configured repos' CI as GitHub last answered it.
    pub fn snapshot(&self) -> Ci {
        let mut ci = self.ci().clone();
        ci.no_slice = crate::lab::ci_slice().is_empty();
        ci
    }

    fn ci(&self) -> MutexGuard<'_, Ci> {
        self.ci
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Whether `pr` is in one of the watched repos.
    fn watches(&self, pr: &Watched) -> bool {
        let name = format!("{}/{}", pr.owner(), pr.repo());
        pr.host().eq_ignore_ascii_case(HOST)
            && self
                .ci()
                .repos
                .iter()
                .any(|repo| repo.repo.eq_ignore_ascii_case(&name))
    }

    fn needs_watching(&self) -> bool {
        self.ci().repos.iter().any(RepoCi::needs_watching)
    }

    /// Watches until the daemon stops; `watched` hears each pull request or branch a wait
    /// watches,
    /// `leads` ticks on each change to the leads, `live` names the repos, of those it is
    /// given, the factory has live work in, and `discover` finds the repos to watch, looked
    /// at again each time live work is: a repo cloned into `~/Kode` is watched from then on,
    /// and read once, as every repo is at start.
    pub async fn run(
        self: Arc<Self>,
        mut watched: broadcast::Receiver<Watched>,
        leads: watch::Receiver<u64>,
        live: LiveWork,
        discover: Discover,
    ) {
        let mut leads = Some(leads);
        // The repos found since the last read, to read once as the rest were at start.
        let mut fresh: Vec<String> = Vec::new();
        // Every repo is read once as the daemon starts, so its runner fleet shows even on a
        // night with nothing to watch (#79); after that, only what needs watching is read.
        let mut asked = true;
        // That first read reads every repo's main too, as a repo found later has its main
        // read on its first read: a red main shows from the start, not once a wait wakes a
        // read of it. Idle reads after that leave main be.
        let mut start = true;
        // The repos a wait woke the read for: their main is read too, as it is while a repo
        // needs watching or is busy, but not on an idle read after the one at start, nor for
        // a repo nothing watches.
        let mut woken: Vec<String> = Vec::new();
        let mut last: Option<i64> = None;
        // The repos with live work, as last looked; looked at again once `look` is set.
        let mut busy: Vec<String> = Vec::new();
        let mut look = false;
        let mut looked: Option<std::time::Instant> = None;
        loop {
            // A burst of changes to the leads is one look, at most one each tick.
            let stale =
                looked.is_none_or(|at| at.elapsed() >= LIVE_LOOK || (look && at.elapsed() >= TICK));
            if stale {
                look = false;
                looked = Some(std::time::Instant::now());
                let discover = Arc::clone(&discover);
                if let Ok(found) = tokio::task::spawn_blocking(move || discover()).await {
                    for repo in self.rewatch(found) {
                        if !fresh.contains(&repo) {
                            fresh.push(repo);
                        }
                    }
                }
                let repos = self.repos();
                busy = if repos.is_empty() {
                    Vec::new()
                } else {
                    let live = Arc::clone(&live);
                    tokio::task::spawn_blocking(move || live(&repos))
                        .await
                        .unwrap_or_default()
                };
            }
            let wanted = asked || !fresh.is_empty() || self.needs_watching() || !busy.is_empty();
            let due = last.is_none_or(|at| clock::lab_now_ms().saturating_sub(at) >= INTERVAL_MS);
            if wanted && due {
                let all = std::mem::take(&mut asked);
                let start = std::mem::take(&mut start);
                let fresh = std::mem::take(&mut fresh);
                let woken = std::mem::take(&mut woken);
                last = Some(clock::lab_now_ms());
                let (fleet, only) = (Arc::clone(&self), busy.clone());
                let _ = tokio::task::spawn_blocking(move || {
                    fleet.read_all(all, start, &fresh, &woken, &only);
                })
                .await;
                let next = (self.needs_watching() || !busy.is_empty())
                    .then(|| last.map(|at| at + INTERVAL_MS));
                self.ci().next = next.flatten();
                continue;
            }
            let wait = if wanted || look { TICK } else { LIVE_LOOK };
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = changed(&mut leads) => look = true,
                mut heard = watched.recv() => loop {
                    match heard {
                        Ok(pr) => {
                            if self.watches(&pr) {
                                asked = true;
                                woken.push(format!("{}/{}", pr.owner(), pr.repo()));
                            }
                        }
                        // More waits came during one read than the channel keeps: whichever
                        // repos they named are woken.
                        Err(RecvError::Lagged(_)) => {
                            asked = true;
                            woken.extend(self.repos());
                        }
                        // The pollers are gone: the daemon is stopping.
                        Err(RecvError::Closed) => return,
                    }
                    // Every wait heard by now wakes the next read, not only the first of them.
                    heard = match watched.try_recv() {
                        Ok(pr) => Ok(pr),
                        Err(TryRecvError::Lagged(missed)) => Err(RecvError::Lagged(missed)),
                        Err(TryRecvError::Empty | TryRecvError::Closed) => break,
                    };
                },
            }
        }
    }

    /// Reads the repos once, keeping each answer, or the last good one marked with why: every
    /// repo with `all`, else each one named in `fresh` or `busy` or that needs watching.
    /// Main is read on the read at `start`, and only for a repo named in `fresh` or `woken`
    /// (a wait woke the read for it), busy or needing watching after that.
    fn read_all(
        &self,
        all: bool,
        start: bool,
        fresh: &[String],
        woken: &[String],
        busy: &[String],
    ) {
        let count = self.ci().repos.len();
        for index in 0..count {
            let Some(before) = self.ci().repos.get(index).cloned() else {
                return;
            };
            let watched = before.needs_watching()
                || busy
                    .iter()
                    .any(|repo| repo.eq_ignore_ascii_case(&before.repo));
            let new = fresh
                .iter()
                .any(|repo| repo.eq_ignore_ascii_case(&before.repo));
            if !all && !watched && !new {
                continue;
            }
            let woke = woken
                .iter()
                .any(|repo| repo.eq_ignore_ascii_case(&before.repo));
            // A read after one that failed reads main too: the failed one may have been the read
            // meant to.
            let first = start || new || before.error.is_some();
            let read = read(&*self.actions, &before, first || woke || watched);
            let after = match read {
                Ok((mut after, jobs)) => {
                    after.seen = Some(clock::now().unix_millis());
                    let mut store = self
                        .store
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    let kept = store
                        .record_ci(&after, &jobs)
                        .and_then(|()| store.ci(&after.repo));
                    match kept {
                        Ok(kept) => after.finished = kept.finished,
                        Err(e) => {
                            // Until the database keeps their end, the jobs it kept as not
                            // completed stay tracked: the next read reads their runs again.
                            for job in &before.jobs {
                                if after.jobs.iter().all(|read| read.id != job.id) {
                                    after.jobs.push(job.clone());
                                }
                            }
                            after.jobs.sort_by_key(|job| job.id);
                            after.finished.clone_from(&before.finished);
                            after.error = Some(format!(
                                "cannot keep GitHub's answer: {e}; check the disk and \
                                 FACTORY_STATE"
                            ));
                        }
                    }
                    after
                }
                Err(GhError(why)) => RepoCi {
                    error: Some(format!("{why}; {RETRY}")),
                    ..before
                },
            };
            if let Some(slot) = self.ci().repos.get_mut(index) {
                *slot = after;
            }
        }
        self.actions.sweep();
    }
}

/// The state of commit `head`'s checks, the workflow runs on it, and whether any check or
/// workflow ran on it at all. The workflow runs are read first: a run seen completed has made
/// all its check runs, so the checks read after it hold them.
fn head_state<A: Actions>(
    actions: &A,
    repo: &str,
    head: &str,
) -> Result<(PullState, Vec<WorkflowRun>, bool), GhError> {
    let workflows = actions.head_runs(repo, head)?;
    let checks = actions.checks(repo, head)?;
    let state = PullState::of_head(&checks, &workflows);
    let ran = !checks.is_empty() || !workflows.is_empty();
    Ok((state, workflows, ran))
}

/// One read of `before`'s repo: its runners, the jobs of its active runs, of the latest runs
/// updated since the last good answer (one that queued and completed between two reads, or a
/// re-run, among them) and of the runs whose jobs `before` still waited on, its open factory
/// pull requests' heads' workflow runs and checks, and its main's latest head's checks and
/// workflow runs when the repo is `watched` or the read finds it needs watching (else main
/// stays as `before` saw it, so an idle factory asks nothing of main past its first read).
/// Also every job read, completed ones too, for the times the database keeps.
fn read<A: Actions>(
    actions: &A,
    before: &RepoCi,
    watched: bool,
) -> Result<(RepoCi, Vec<Job>), GhError> {
    let repo = before.repo.as_str();
    let runners = actions.runners(repo)?;
    let now = clock::now().unix_millis();
    let since = before
        .seen
        .map_or(now - LOOKBACK_MS, |seen| seen - OVERLAP_MS);
    let mut runs = actions.active_runs(repo)?;
    runs.extend(actions.runs_since(repo, since)?);
    runs.extend(before.jobs.iter().map(|job| job.run_id));
    runs.sort_unstable();
    runs.dedup();
    let mut read = Vec::new();
    for run in runs {
        read.extend(actions.jobs(repo, run)?);
    }
    let mut pulls = Vec::new();
    for open in actions.open_pulls(repo)? {
        if !is_factory_branch(&open.branch) {
            continue;
        }
        let (state, _, _) = head_state(actions, repo, &open.head)?;
        pulls.push(Pull {
            number: open.number,
            branch: open.branch,
            url: open.url,
            state,
        });
    }
    pulls.sort_by_key(|pull| pull.number);
    let mut jobs: Vec<Job> = read
        .iter()
        .filter(|job| !job.completed())
        .cloned()
        .collect();
    jobs.sort_by_key(|job| job.id);
    let main = if watched || !pulls.is_empty() || !jobs.is_empty() {
        // A repo without main, or with no CI run on its head, shows no main, and keeps the rest
        // of its read.
        match actions.branch_head(repo, MAIN)? {
            Some(sha) => {
                let (state, workflows, ran) = head_state(actions, repo, &sha)?;
                let unfinished = workflows.iter().any(WorkflowRun::active);
                ran.then_some(Main {
                    sha,
                    state,
                    unfinished,
                })
            }
            None => None,
        }
    } else {
        before.main.clone()
    };
    Ok((
        RepoCi {
            repo: before.repo.clone(),
            seen: None,
            error: None,
            runners,
            jobs,
            pulls,
            finished: Vec::new(),
            main,
        },
        read,
    ))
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

/// The repos (`owner/name`, as a remote names it) of the git checkouts directly in `kode`
/// that have a remote on one of [`OWNER`]'s repos on github.com, as `git` opens them: in the
/// order of their folder names, each once. Asks git only; none when `kode` can't be listed.
pub fn kode_repos(git: &dyn Repos, kode: &std::path::Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(kode) else {
        return Vec::new();
    };
    let mut checkouts: Vec<std::path::PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|dir| dir.join(".git").exists())
        .collect();
    checkouts.sort();
    let mut repos: Vec<String> = Vec::new();
    for dir in checkouts {
        let urls = git.at(&dir).remote_urls().unwrap_or_default();
        for repo in urls.iter().filter_map(|url| github_repo(url)) {
            let of_owner = repo
                .split_once('/')
                .is_some_and(|(owner, _)| owner.eq_ignore_ascii_case(OWNER));
            if of_owner && !repos.iter().any(|r| r.eq_ignore_ascii_case(&repo)) {
                repos.push(repo);
            }
        }
    }
    repos
}

/// The repos among `repos` (`owner/name`, any case) that a checkout at one of `cwds` works
/// on, as `git` opens it: one with a remote on the repo on github.com, as discovery
/// ([`kode_repos`]) counts a checkout of it, while one of the repo's worktrees is on a
/// `factory/*` branch. Asks git only.
pub fn live_repos(
    git: &dyn Repos,
    repos: &[String],
    cwds: impl IntoIterator<Item = String>,
) -> Vec<String> {
    let mut live: Vec<String> = Vec::new();
    for cwd in cwds {
        let repo = git.at(std::path::Path::new(&cwd));
        let urls = repo.remote_urls().unwrap_or_default();
        let named: Vec<String> = urls.iter().filter_map(|url| github_repo(url)).collect();
        let Some(configured) = repos
            .iter()
            .find(|r| named.iter().any(|n| r.eq_ignore_ascii_case(n)))
        else {
            continue;
        };
        if live.contains(configured) {
            continue;
        }
        if repo
            .worktree_branches()
            .is_ok_and(|branches| branches.iter().any(|b| is_factory_branch(b)))
        {
            live.push(configured.clone());
        }
    }
    live
}
