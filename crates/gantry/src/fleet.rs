//! The daemon's CI watcher (spec #67, stories 25 to 29 and 42): it reads each `[ci]` repo's
//! self-hosted runners, its queued and running workflow jobs, and the checks and workflow
//! runs of its main's latest head, for the status screen and the cockpit.
//!
//! It reads every repo once as the daemon starts, so the runner fleet and a red main show even
//! when nothing needs watching (#79), and once each repo it finds later: it looks for the repos to
//! watch again every minute and whenever a wait wakes it, with git only, so one cloned into
//! `~/Kode` shows up without a restart. After that it reads a repo when a `gantry wait ci` on
//! one of its pull requests or branches starts, and every minute while that wait is open (GitHub may
//! not have made its runs yet), or while its last answer shows a job not yet completed or an
//! unfinished workflow run on main's head. A wait on one repo reads no
//! other. A repo nothing watches is read again once it was not for an hour, one of them a minute
//! at most, so `gantry doctor` can tell how its main is.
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

use crate::clock;
use crate::config::CiWatch;
use crate::lock;
use crate::output::Failure;
use crate::paths::look_every;
use crate::pollers::Pollers;
use crate::store::Store;
use gantry_adapters::gh::{CiReads, GhError, HOST, Meter};
use gantry_adapters::git::{GitDir, GitRepo, Repo};
use gantry_core::ci::Watched;
use gantry_core::fleet::{Ci, Job, MAIN, Main, OWNER, RepoCi, github_repo};
use gantry_core::github::Budget;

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

/// How long a repo nothing watches goes unread, on the lab's clock.
const IDLE_MS: i64 = 3_600_000;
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
        ci.slots = watch.slots;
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
                "cannot read the CI the database keeps: {e}; check GANTRY_STATE, or move \
                 gantry.db aside"
            )),
            ..RepoCi::default()
        })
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

    /// The watched repos that hold what `waits` wait on.
    fn watched(&self, waits: Vec<Watched>) -> Vec<String> {
        let ci = self.ci();
        waits
            .iter()
            .filter(|on| on.host().eq_ignore_ascii_case(HOST))
            .map(|on| format!("{}/{}", on.owner(), on.repo()))
            .filter(|name| {
                let mut repos = ci.repos.iter();
                repos.any(|repo| repo.repo.eq_ignore_ascii_case(name))
            })
            .collect()
    }

    /// Where the watched repo `name` stands in the list, and its CI.
    fn find(&self, name: &str) -> Option<(usize, RepoCi)> {
        let ci = self.ci();
        let index = ci.repos.iter().position(|repo| repo.repo == name)?;
        Some((index, ci.repos.get(index)?.clone()))
    }

    fn needs_watching(&self) -> bool {
        self.ci().repos.iter().any(RepoCi::needs_watching)
    }

    /// Watches until the daemon stops; `pollers` holds the waits on CI, and `discover` finds the
    /// repos to watch, looked at again every minute: a repo cloned into `~/Kode` is watched from
    /// then on, and read once, as every repo is at start.
    pub async fn run(self: Arc<Self>, pollers: Arc<Pollers>, discover: Discover) {
        // Every repo is read as the daemon starts, so its runner fleet and a red main show even
        // on a night with nothing to watch (#79).
        let mut all = true;
        // The repos to read once more: those a wait named, and those found since the last read.
        let mut named: Vec<String> = Vec::new();
        // When each repo was last read, whatever came of it.
        let mut tried: HashMap<String, i64> = HashMap::new();
        let mut last: Option<i64> = None;
        let mut looked: Option<Instant> = None;
        loop {
            if looked.is_none_or(|at| at.elapsed() >= LOOK_EVERY) {
                looked = Some(Instant::now());
                let discover = Arc::clone(&discover);
                if let Ok(found) = tokio::task::spawn_blocking(move || discover()).await {
                    named.extend(self.rewatch(found));
                }
            }
            let now = clock::lab_now_ms();
            named.extend(self.watched(pollers.begun()));
            let open = self.watched(pollers.open());
            let round = self.round(all, &[&named[..], &open].concat(), &tried, now);
            let every = self.meter.pace(INTERVAL_MS);
            let due = last.is_none_or(|at| now.saturating_sub(at) >= every);
            if !round.is_empty() && due && self.meter.held().is_none() {
                last = Some(now);
                let fleet = Arc::clone(&self);
                let read = round.clone();
                let _ = tokio::task::spawn_blocking(move || fleet.read_all(&read)).await;
                // A hold may have cut the round short: it is made again, whole, after the hold,
                // when what it did read costs nothing.
                if self.meter.held().is_none() {
                    all = false;
                    named.clear();
                    tried.extend(round.into_iter().map(|repo| (repo, now)));
                }
                let next = self.needs_watching().then_some(now + every);
                self.ci().next = next;
                continue;
            }
            let wait = look_every(if round.is_empty() { LOOK_EVERY } else { TICK });
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                // A wait is work going on: the repos to watch are looked for again with it.
                () = pollers.wait_begins() => looked = None,
            }
        }
    }

    /// The repos to read at `now`: every one with `all`, else each one in `named` or that needs
    /// watching, and the one longest unread of those not `tried` for [`IDLE_MS`].
    fn round(
        &self,
        all: bool,
        named: &[String],
        tried: &HashMap<String, i64>,
        now: i64,
    ) -> Vec<String> {
        let ci = self.ci();
        let wanted = |repo: &RepoCi| {
            all || repo.needs_watching()
                || named
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(&repo.repo))
        };
        let (mut round, idle): (Vec<&RepoCi>, Vec<&RepoCi>) =
            ci.repos.iter().partition(|repo| wanted(repo));
        let longest = idle
            .into_iter()
            .filter_map(|repo| Some((repo, *tried.get(&repo.repo)?)))
            .filter(|(_, at)| now.saturating_sub(*at) >= IDLE_MS)
            .min_by_key(|(_, at)| *at);
        round.extend(longest.map(|(repo, _)| repo));
        round.into_iter().map(|repo| repo.repo.clone()).collect()
    }

    /// Reads `repos` once, keeping each answer, or the last good one marked with why.
    fn read_all(&self, repos: &[String]) {
        for name in repos {
            let Some((index, before)) = self.find(name) else {
                continue;
            };
            let read = read(&self.reads, &before);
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
                                 GANTRY_STATE"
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

/// Main at commit `head`, after `before`; none when no check or workflow ran on it at all. The
/// workflow runs are read first: a run seen completed has made all its check runs, so the checks
/// read after it hold them.
fn main_at(
    reads: &CiReads,
    repo: &str,
    head: String,
    before: Option<&Main>,
) -> Result<Option<Main>, GhError> {
    let workflows = reads.head_runs(repo, &head)?;
    let checks = reads.checks(repo, &head)?;
    let ran = !checks.is_empty() || !workflows.is_empty();
    Ok(ran.then(|| Main::read(head, &checks, &workflows, before)))
}

/// One read of `before`'s repo: its runners, the jobs of its active runs, of the latest runs
/// updated since the last good answer (one that queued and completed between two reads, or a
/// re-run, among them) and of the runs whose jobs `before` still waited on, and its main's
/// latest head's checks and workflow runs. Also every job read, completed ones too, for the times
/// the database keeps.
fn read(reads: &CiReads, before: &RepoCi) -> Result<(RepoCi, Vec<Job>), GhError> {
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
    // A repo without main, or with no CI run on its head, shows no main, and keeps the rest of its
    // read.
    let main = match reads.branch_head(repo, MAIN)? {
        Some(sha) => main_at(reads, repo, sha, before.main.as_ref())?,
        None => None,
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
        // Taken out, so nobody waits for the lock while git runs: a second caller meanwhile asks
        // git for itself.
        let mut kept = std::mem::take(&mut *lock(&self.kept));
        if kept.since.is_none_or(|at| at.elapsed() >= REMOTES_KEPT) {
            kept = Remotes {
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
        *lock(&self.kept) = kept;
        repos
    }
}
