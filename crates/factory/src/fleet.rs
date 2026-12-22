//! The daemon's CI watcher (spec #67, stories 25 to 29 and 42): it reads each `[ci]` repo's
//! self-hosted runners, its queued and running workflow jobs, and the checks and workflow
//! runs of its main's latest head, for the status screen and the cockpit. Main is read with the
//! rest of the repo, so it adds no read while nothing needs watching.
//!
//! It reads every repo once as the daemon starts, main included, so the runner fleet and a red
//! main show even when nothing needs watching (#79), and once each repo it finds later: it looks for the repos to watch
//! again every minute and whenever a wait wakes it, so one cloned into `~/Kode` shows up without a
//! restart. After that it reads only while something needs watching: a
//! `factory wait ci` on one of the repos'
//! pull requests wakes it, and it reads a repo every minute while the last answer shows a job
//! not yet completed or an unfinished workflow run on main's head.
//! The repos to watch are looked for again every minute, with git only, so an idle factory
//! costs GitHub nothing past that first read.
//!
//! Once GitHub's budget is down to the reserve of the waits on CI, it leaves longer between two
//! reads ([`Meter::pace`]). While a rate limit holds it reads nothing, and what the hold kept it
//! from reading it reads after.
//!
//! A read that fails keeps the last good answer, marked with why, and every answer is kept in the
//! database, so a restarted daemon resumes the watch.

use std::collections::HashMap;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use factory_adapters::gh::{CiReads, GhError, HOST, Meter};
use factory_adapters::git::{GitDir, GitRepo, Repo};
use factory_core::ci::{Watched, WorkflowRun};
use factory_core::fleet::{Ci, Job, MAIN, Main, MainState, OWNER, RepoCi, github_repo};
use factory_core::github::Budget;
use tokio::sync::broadcast::{
    self,
    error::{RecvError, TryRecvError},
};

use crate::clock;
use crate::config::CiWatch;
use crate::lock;
use crate::output::Failure;
use crate::paths::look_every;
use crate::store::Store;

/// How long the watcher leaves between reads, on the lab's clock.
const INTERVAL_MS: i64 = 60_000;
/// How often a watcher with something to watch looks at the clock.
const TICK: Duration = Duration::from_secs(1);
/// How far before the last good answer a read looks for runs updated since, for the clocks of
/// GitHub and of this machine to disagree.
const OVERLAP_MS: i64 = 120_000;
/// What finds the repos to watch as `~/Kode` and the config show them now
/// ([`crate::config::ci_watch`]).
pub type Discover = Arc<dyn Fn() -> Result<CiWatch, Failure> + Send + Sync>;

/// How often the watcher looks again for repos to watch.
const LOOK_EVERY: Duration = Duration::from_secs(60);
/// How far back the first read of a repo looks for runs updated since.
const LOOKBACK_MS: i64 = 3_600_000;
/// What a failed GitHub read tells the owner to do.
const RETRY: &str =
    "the last good answer stays shown; check `gh auth status`, or leave the repo out in [ci] repos";

pub struct Fleet {
    meter: Arc<Meter>,
    reads: CiReads,
    store: Mutex<Store>,
    ci: Mutex<Ci>,
}

impl Fleet {
    /// The watcher of `watch`'s repos, from the answers the database kept; when the config
    /// can't be read (`watch` is that failure), one that watches nothing and says why.
    pub fn open(watch: Result<CiWatch, Failure>, store: Store, meter: Arc<Meter>) -> Fleet {
        let fleet = Fleet {
            reads: CiReads::on(HOST, Arc::clone(&meter)),
            meter,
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
        ci.vps_runners = watch.vps_runners;
        ci.error = None;
        ci.repos = repos;
        added
    }

    /// `repo`'s CI as the database kept it.
    fn kept(&self, repo: &str) -> RepoCi {
        let store = lock(&self.store);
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
        ci.hold = self.meter.held();
        if let (Some(next), Some(hold)) = (&mut ci.next, &ci.hold) {
            *next = hold.until.max(*next);
        }
        ci
    }

    /// What GitHub last said may still be asked.
    pub fn github(&self) -> Budget {
        self.meter.budget()
    }

    fn ci(&self) -> MutexGuard<'_, Ci> {
        lock(&self.ci)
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
    /// watches, and `discover` finds the repos to watch, looked at again every minute: a repo
    /// cloned into `~/Kode` is watched from then on, and read once, as every repo is at start.
    pub async fn run(
        self: Arc<Self>,
        mut watched: broadcast::Receiver<Watched>,
        discover: Discover,
    ) {
        // The repos found since the last read, to read once as the rest were at start.
        let mut fresh: Vec<String> = Vec::new();
        // Every repo is read once as the daemon starts, so its runner fleet shows even on a
        // night with nothing to watch (#79); after that, only what needs watching is read.
        let mut asked = true;
        // That first read reads every repo's main too, so a red main shows from the start,
        // not once a wait wakes a read of it. Idle reads after that leave main be.
        let mut start = true;
        // The repos a wait woke the read for: their main is read too, as it is while a repo
        // needs watching, but not on an idle read after the one at start, nor for
        // a repo nothing watches.
        let mut woken: Vec<String> = Vec::new();
        let mut last: Option<i64> = None;
        let mut looked: Option<Instant> = None;
        loop {
            if looked.is_none_or(|at| at.elapsed() >= LOOK_EVERY) {
                looked = Some(Instant::now());
                let discover = Arc::clone(&discover);
                if let Ok(found) = tokio::task::spawn_blocking(move || discover()).await {
                    for repo in self.rewatch(found) {
                        if !fresh.contains(&repo) {
                            fresh.push(repo);
                        }
                    }
                }
            }
            let wanted = asked || !fresh.is_empty() || self.needs_watching();
            let every = self.meter.pace(INTERVAL_MS);
            let due = last.is_none_or(|at| clock::lab_now_ms().saturating_sub(at) >= every);
            if wanted && due && self.meter.held().is_none() {
                let all = std::mem::take(&mut asked);
                let first = std::mem::take(&mut start);
                let (new, woke) = (std::mem::take(&mut fresh), std::mem::take(&mut woken));
                last = Some(clock::lab_now_ms());
                let fleet = Arc::clone(&self);
                let (new, woke) = tokio::task::spawn_blocking(move || {
                    fleet.read_all(all, first, &new, &woke);
                    (new, woke)
                })
                .await
                .unwrap_or_default();
                if self.meter.held().is_some() {
                    // The hold may have cut it short: it is made again, whole, after the hold,
                    // when what it did read costs nothing.
                    (asked, start, fresh, woken) = (all, first, new, woke);
                }
                let next = self.needs_watching().then(|| last.map(|at| at + every));
                self.ci().next = next.flatten();
                continue;
            }
            let wait = if wanted { look_every(TICK) } else { LOOK_EVERY };
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                mut heard = watched.recv() => loop {
                    // A wait is work going on: the repos to watch are looked for again with it.
                    looked = None;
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
    /// repo with `all`, else each one named in `fresh` or that needs watching.
    /// Main is read for every repo on the read at `start`, and after that only for a repo named
    /// in `woken` (a wait woke the read for it) or needing watching.
    fn read_all(&self, all: bool, start: bool, fresh: &[String], woken: &[String]) {
        let count = self.ci().repos.len();
        for index in 0..count {
            let Some(before) = self.ci().repos.get(index).cloned() else {
                return;
            };
            let watched = before.needs_watching();
            let new = fresh
                .iter()
                .any(|repo| repo.eq_ignore_ascii_case(&before.repo));
            if !all && !watched && !new {
                continue;
            }
            let woke = woken
                .iter()
                .any(|repo| repo.eq_ignore_ascii_case(&before.repo));
            let read = read(&self.reads, &before, start || woke || watched);
            let after = match read {
                Ok((mut after, jobs)) => {
                    after.seen = Some(clock::now().unix_millis());
                    let mut store = lock(&self.store);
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
                    self.reads.sweep(&after.repo);
                    after
                }
                // The hold says why, for every repo at once.
                Err(_) if self.meter.held().is_some() => return,
                Err(GhError(why)) => RepoCi {
                    error: Some(format!("{why}; {RETRY}")),
                    ..before
                },
            };
            if let Some(slot) = self.ci().repos.get_mut(index) {
                *slot = after;
            }
        }
    }
}

/// The state of commit `head`'s checks, the workflow runs on it, and whether any check or
/// workflow ran on it at all. The workflow runs are read first: a run seen completed has made
/// all its check runs, so the checks read after it hold them.
fn head_state(
    reads: &CiReads,
    repo: &str,
    head: &str,
) -> Result<(MainState, Vec<WorkflowRun>, bool), GhError> {
    let workflows = reads.head_runs(repo, head)?;
    let checks = reads.checks(repo, head)?;
    let state = MainState::of(&checks, &workflows);
    let ran = !checks.is_empty() || !workflows.is_empty();
    Ok((state, workflows, ran))
}

/// One read of `before`'s repo: its runners, the jobs of its active runs, of the latest runs
/// updated since the last good answer (one that queued and completed between two reads, or a
/// re-run, among them) and of the runs whose jobs `before` still waited on, and its main's
/// latest head's checks and workflow runs when the repo is `watched` or the read finds it needs
/// watching (else main
/// stays as `before` saw it, so an idle factory asks nothing of main past its first read).
/// Also every job read, completed ones too, for the times the database keeps.
fn read(reads: &CiReads, before: &RepoCi, watched: bool) -> Result<(RepoCi, Vec<Job>), GhError> {
    let repo = before.repo.as_str();
    let runners = reads.runners(repo)?;
    let now = clock::now().unix_millis();
    let since = before
        .seen
        .map_or(now - LOOKBACK_MS, |seen| seen - OVERLAP_MS);
    let mut runs = reads.active_runs(repo)?;
    runs.extend(reads.runs_since(repo, since)?);
    runs.extend(before.jobs.iter().map(|job| job.run_id));
    runs.sort_unstable();
    runs.dedup();
    let mut read = Vec::new();
    for run in runs {
        read.extend(reads.jobs(repo, run)?);
    }
    let mut jobs: Vec<Job> = read
        .iter()
        .filter(|job| !job.completed())
        .cloned()
        .collect();
    jobs.sort_by_key(|job| job.id);
    let main = if watched || !jobs.is_empty() {
        // A repo without main, or with no CI run on its head, shows no main, and keeps the rest
        // of its read.
        match reads.branch_head(repo, MAIN)? {
            Some(sha) => {
                let (state, workflows, ran) = head_state(reads, repo, &sha)?;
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
            finished: Vec::new(),
            main,
        },
        read,
    ))
}

/// How long a checkout's remotes are kept while its own config stays as it was: a change to
/// the user's git config, or to a file a config includes, shows by then.
const REMOTES_KEPT: Duration = Duration::from_secs(3600);

/// What tells a checkout's git config from the one read before: its inode, length and time of
/// last change.
type ConfigStamp = (u64, u64, i64, i64);

/// Finds the checkouts of [`OWNER`]'s repos, asking git for a checkout's remotes only when its
/// config changed since the last look, or an hour after.
#[derive(Default)]
pub struct Checkouts {
    kept: Mutex<Remotes>,
}

/// Each checkout's config and remote URLs as last read.
#[derive(Default)]
struct Remotes {
    since: Option<Instant>,
    of: HashMap<PathBuf, (ConfigStamp, Vec<String>)>,
}

/// The stamp of the config git reads for the checkout at `dir`. None when it can't be found.
fn config_stamp(dir: &Path) -> Option<ConfigStamp> {
    let config = std::fs::metadata(GitDir::of(dir)?.path.join("config")).ok()?;
    Some((
        config.ino(),
        config.len(),
        config.ctime(),
        config.ctime_nsec(),
    ))
}

impl Checkouts {
    /// The git checkouts directly in `kode` that have a remote on one of [`OWNER`]'s repos on
    /// github.com: each repo (`owner/name`, as the remote names it) with its folder, in the order
    /// of their folder names, each repo once. Asks git only; none when `kode` can't be listed.
    pub fn find(&self, kode: &Path) -> Vec<(String, PathBuf)> {
        let Ok(entries) = std::fs::read_dir(kode) else {
            return Vec::new();
        };
        let mut checkouts: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|dir| dir.join(".git").exists())
            .collect();
        checkouts.sort();
        let mut kept = lock(&self.kept);
        if kept.since.is_none_or(|at| at.elapsed() >= REMOTES_KEPT) {
            *kept = Remotes {
                since: Some(Instant::now()),
                of: HashMap::new(),
            };
        }
        kept.of.retain(|dir, _| checkouts.contains(dir));
        let mut repos: Vec<(String, PathBuf)> = Vec::new();
        for dir in checkouts {
            // Taken before git reads the config: a change meanwhile shows at the next look.
            let stamp = config_stamp(&dir);
            let known = kept
                .of
                .get(&dir)
                .filter(|(at, _)| Some(*at) == stamp)
                .map(|(_, urls)| urls.clone());
            let urls = known.unwrap_or_else(|| {
                // The daemon may have inherited a git hook's GIT_DIR.
                let read = GitRepo::at(&dir).found_from_dir().remote_urls();
                if let (Some(stamp), Ok(urls)) = (stamp, &read) {
                    kept.of.insert(dir.clone(), (stamp, urls.clone()));
                }
                read.unwrap_or_default()
            });
            for repo in urls.iter().filter_map(|url| github_repo(url)) {
                let of_owner = repo
                    .split_once('/')
                    .is_some_and(|(owner, _)| owner.eq_ignore_ascii_case(OWNER));
                if of_owner && !repos.iter().any(|(r, _)| r.eq_ignore_ascii_case(&repo)) {
                    repos.push((repo, dir.clone()));
                }
            }
        }
        repos
    }
}
