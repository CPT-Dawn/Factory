//! The daemon's waits on CI: one poller per pull request, shared by every wait on it.
//!
//! A poller first starts `gh event listen` on its pull request and reads the checks each time
//! the event stream attaches and after each event, so it never polls while the stream runs.
//! Where events can't be had (the feature is in preview, capped per account, and refused on
//! accounts without it), or once the listener ends, it polls GitHub every interval instead,
//! with conditional requests: each read sends back the ETag of the last answer, and GitHub
//! answers an unchanged pull request or check list with `304 Not Modified`. A read is the pull
//! request (for its head), then the head's workflow runs, its check runs and its commit statuses:
//! the workflow runs come first, because a run seen completed has already created all its check
//! runs, and one queued behind its workflow's concurrency group has none yet, and keeps the
//! head unfinished until it completes. While a
//! listener is attached, a poller still reads every two minutes, in case the stream stalled.
//!
//! While GitHub's rate limit holds, a poller asks nothing and its waits go on: it reads again
//! once the hold is over.
//!
//! Waits hold the poller; when the last one ends, the poller stops and its listener is killed.
//!
//! A wait on CI is kept in the database while its CLI waits, like every blocking wait (see
//! [`crate::waits`]): a restarted daemon starts the poller again when the CLI comes back for
//! it.

use std::collections::HashMap;
use std::future::pending;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use factory_adapters::gh::{CiReads, Gh, GhError, HOST, Heard, Listener, Meter};
use factory_core::ci::{self, Branch, CheckRun, PullRequest, Tally, Verdict, Watched, WorkflowRun};
use factory_core::duration;
use factory_core::exit::Exit;
use factory_core::github::is_limit;
use tokio::sync::{Notify, watch};
use tokio::task::AbortHandle;
use tokio::time::Instant;

use crate::github;
use crate::lock;
use crate::output::Failure;
use crate::paths::{Paths, look_every};
use crate::protocol::WaitCiResult;

/// How many lines of a failed job's log the file keeps.
const TAIL_LINES: usize = 40;
/// How often a poller with an attached listener reads anyway.
const ATTACHED_CHECK: Duration = Duration::from_secs(120);
/// How many reads in a row may fail before the waits on a pull request fail with them.
const READ_FAILURES: u32 = 3;
/// How long a lookup that a rate limit refused waits before it asks again. It asks GitHub's
/// GraphQL API, whose budget the [`Meter`] doesn't know.
const LOOKUP_RETRY: Duration = Duration::from_secs(60);

pub struct Pollers {
    paths: Paths,
    /// The budget of github.com.
    meter: Arc<Meter>,
    running: Mutex<HashMap<Watched, Weak<Poller>>>,
    /// What each wait begun since the CI watcher last asked waits on, ended or not.
    begun: Mutex<Vec<Watched>>,
    /// Wakes the CI watcher as a wait begins.
    begins: Notify,
}

/// One pull request's poller; it stops when the last wait holding it drops it.
struct Poller {
    /// The budget of its host.
    meter: Arc<Meter>,
    seen: watch::Receiver<Seen>,
    task: AbortHandle,
}

impl Drop for Poller {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// What a poller has seen of its pull request's checks.
#[derive(Clone, Debug)]
enum Seen {
    Nothing,
    Pending {
        pending: usize,
    },
    /// A workflow run waits between jobs: no check runs, though the head has checks.
    Between,
    Finished(Arc<WaitCiResult>),
    Broken(String),
}

/// A wait's hold on its pull request's or branch's poller.
pub struct Watch {
    pr: Watched,
    poller: Arc<Poller>,
}

impl Pollers {
    pub fn new(paths: Paths, meter: Arc<Meter>) -> Pollers {
        Pollers {
            paths,
            meter,
            running: Mutex::new(HashMap::new()),
            begun: Mutex::default(),
            begins: Notify::new(),
        }
    }

    /// Answers once a wait began since the last answer.
    pub async fn wait_begins(&self) {
        self.begins.notified().await;
    }

    /// What each wait begun since the last call waits on, ended or not.
    pub fn begun(&self) -> Vec<Watched> {
        std::mem::take(&mut *lock(&self.begun))
    }

    /// What the waits open now wait on.
    pub fn open(&self) -> Vec<Watched> {
        lock(&self.running)
            .iter()
            .filter(|(_, poller)| poller.strong_count() > 0)
            .map(|(pr, _)| pr.clone())
            .collect()
    }

    /// Finds the pull request `pr` names from `cwd`, the branch it names with
    /// [`ci::BRANCH_TARGET`] in the repo of `cwd`, or the branch its URL names (asking gh
    /// nothing, wherever `cwd` is), and joins its poller, starting one that
    /// polls every `interval` when none runs.
    pub async fn watch(
        &self,
        pr: &str,
        cwd: PathBuf,
        interval: Duration,
    ) -> Result<Watch, Failure> {
        let pr = match (Branch::from_url(pr), ci::branch_target(pr)) {
            (Some(branch), _) => Watched::Branch(branch),
            (None, Some(name)) => Watched::Branch(self.branch(name, cwd).await?),
            (None, None) => Watched::Pull(self.pull(pr, cwd).await?),
        };
        lock(&self.begun).push(pr.clone());
        self.begins.notify_one();
        let mut running = lock(&self.running);
        running.retain(|_, poller| poller.strong_count() > 0);
        if let Some(poller) = running.get(&pr).and_then(Weak::upgrade) {
            return Ok(Watch { pr, poller });
        }
        let meter = if pr.host().eq_ignore_ascii_case(HOST) {
            Arc::clone(&self.meter)
        } else {
            github::own_meter()
        };
        let (tx, seen) = watch::channel(Seen::Nothing);
        let reader = Reader::new(self.paths.clone(), pr.clone(), Arc::clone(&meter));
        let task = tokio::spawn(run(reader, interval, tx));
        let poller = Arc::new(Poller {
            meter,
            seen,
            task: task.abort_handle(),
        });
        running.insert(pr.clone(), Arc::downgrade(&poller));
        Ok(Watch { pr, poller })
    }

    /// The pull request `pr` names from `cwd`.
    async fn pull(&self, pr: &str, cwd: PathBuf) -> Result<PullRequest, Failure> {
        let named = pr.to_owned();
        let url = looked_up(move || Gh.url(&named, &cwd))
            .await?
            .map_err(|e| {
                Failure::precondition(format!(
                    "cannot find pull request {pr}: {e}; name it by number from its repo's checkout, or by URL"
                ))
            })?;
        PullRequest::from_url(&url).map_err(|e| {
            Failure::precondition(format!("gh pr view answered {e}; check gh's version"))
        })
    }

    /// The branch `name` of the repo whose checkout is `cwd`.
    async fn branch(&self, name: &str, cwd: PathBuf) -> Result<Branch, Failure> {
        let url = looked_up(move || Gh.repo_url(&cwd)).await?.map_err(|e| {
            Failure::precondition(format!(
                "cannot find the repo of branch {name}: {e}; wait on it from the repo's checkout"
            ))
        })?;
        Branch::of_repo(&url, name).map_err(|e| {
            Failure::precondition(format!("gh repo view answered {e}; check gh's version"))
        })
    }
}

impl Watch {
    /// The pull request or branch it watches.
    pub fn pr(&self) -> &Watched {
        &self.pr
    }

    /// Answers once every check on the head has finished, or fails at `deadline`, `limit`
    /// after the wait began.
    pub async fn finished(
        self,
        deadline: Instant,
        limit: Duration,
    ) -> Result<WaitCiResult, Failure> {
        let mut seen = self.poller.seen.clone();
        loop {
            let now = seen.borrow_and_update().clone();
            match now {
                Seen::Finished(answer) => return Ok((*answer).clone()),
                Seen::Broken(why) => return Err(Failure::precondition(why)),
                Seen::Nothing | Seen::Pending { .. } | Seen::Between => {}
            }
            tokio::select! {
                changed = seen.changed() => {
                    if changed.is_err() {
                        return Err(Failure::precondition(format!(
                            "the poller of {} stopped; wait again", self.pr
                        )));
                    }
                }
                () = tokio::time::sleep_until(deadline) => {
                    let said = match self.poller.meter.held() {
                        Some(hold) => format!(
                            "{}'s checks are not known after {}: {}; wait again",
                            self.pr,
                            duration::show(limit),
                            github::why(&hold)
                        ),
                        None => still(&self.pr, &now, limit),
                    };
                    return Err(Failure::new(Exit::Timeout, said));
                }
            }
        }
    }
}

/// What a wait that ran out of time says.
fn still(pr: &Watched, seen: &Seen, limit: Duration) -> String {
    let after = duration::show(limit);
    match seen {
        Seen::Pending { pending: 0 } => {
            format!("{pr} has no checks after {after}; wait again, or see whether CI runs on it")
        }
        Seen::Between => format!(
            "{pr} has 0 checks running after {after}, a workflow run between jobs; wait again"
        ),
        Seen::Pending { pending: 1 } => {
            format!("{pr} still has 1 check running after {after}; wait again")
        }
        Seen::Pending { pending } => {
            format!("{pr} still has {pending} checks running after {after}; wait again")
        }
        _ => format!("{pr}'s checks were not read within {after}; wait again"),
    }
}

/// A poller's life: listen when it can, poll when it can't, and publish what each read saw.
async fn run(mut reader: Reader, interval: Duration, seen: watch::Sender<Seen>) {
    let pr = reader.pr.clone();
    // Events come for a pull request only: a branch is polled.
    let listening = match &pr {
        Watched::Pull(pull) => Some(Gh.listen(pull)),
        Watched::Branch(_) => None,
    };
    let mut listener = match listening {
        None => None,
        Some(Ok(listener)) => Some(listener),
        Some(Err(e)) => {
            eprintln!(
                "factory: cannot listen for {pr}'s events: {e}; polling it every {}",
                duration::show(interval)
            );
            None
        }
    };
    let mut attached = false;
    let mut last_read: Option<Instant> = None;
    // A listener gets one interval to attach before the first poll.
    let mut next_poll = Some(if listener.is_some() {
        Instant::now() + interval
    } else {
        Instant::now()
    });
    let mut failures = 0;
    loop {
        let heard = tokio::select! {
            heard = hear(&mut listener) => Some(heard),
            () = sleep_until(next_poll) => None,
        };
        if let Some(first) = heard {
            let mut heard = vec![first];
            if let Some(listener) = &mut listener {
                heard.extend(listener.ready());
            }
            let ended = heard.iter().find_map(|heard| match heard {
                Heard::Ended(why) => Some(why.clone()),
                Heard::Attached | Heard::Changed => None,
            });
            if let Some(why) = ended {
                eprintln!(
                    "factory: {why}; polling {pr} every {}",
                    duration::show(interval)
                );
                listener = None;
                attached = false;
                let now = Instant::now();
                next_poll = Some(last_read.map_or(now, |at| (at + interval).max(now)));
                continue;
            }
            attached |= heard.contains(&Heard::Attached);
        }
        if reader.meter.held().is_some() {
            next_poll = Some(Instant::now() + interval);
            continue;
        }
        let (back, read) = match tokio::task::spawn_blocking(move || {
            let read = reader.read();
            (reader, read)
        })
        .await
        {
            Ok(done) => done,
            Err(e) => {
                seen.send_replace(Seen::Broken(format!(
                    "reading {pr}'s checks failed in the daemon: {e}; wait again"
                )));
                return;
            }
        };
        reader = back;
        let now = Instant::now();
        last_read = Some(now);
        // An attached listener reads on each event, and now and then besides, in case it
        // stalled without a word.
        next_poll = Some(
            now + if attached {
                interval.max(ATTACHED_CHECK)
            } else {
                interval
            },
        );
        match read {
            Ok(Some(fresh)) => {
                failures = 0;
                seen.send_replace(fresh);
            }
            Ok(None) => failures = 0,
            // The meter has said why, and the read is made again once the hold is over.
            Err(_) if reader.meter.held().is_some() => next_poll = Some(now + interval),
            Err(e) => {
                failures += 1;
                eprintln!("factory: reading {pr}'s checks failed: {e}");
                next_poll = Some(now + interval);
                if failures >= READ_FAILURES {
                    // The next read that works is published, unchanged or not.
                    reader.last = None;
                    seen.send_replace(Seen::Broken(format!(
                        "cannot read {pr}'s checks: {e}; check gh auth status, then wait again"
                    )));
                }
            }
        }
    }
}

/// What the listener says next; never, without one. A listener that stops without a word has
/// ended.
async fn hear(listener: &mut Option<Listener>) -> Heard {
    match listener {
        Some(listener) => listener
            .next()
            .await
            .unwrap_or_else(|| Heard::Ended("gh event listen stopped".to_owned())),
        None => pending().await,
    }
}

async fn sleep_until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => pending().await,
    }
}

/// What a read last saw of a head: the commit, its check runs and commit statuses, and its
/// workflow runs.
#[derive(PartialEq)]
struct Head {
    sha: String,
    checks: Vec<CheckRun>,
    workflows: Vec<WorkflowRun>,
}

/// Reads one pull request's or branch's head and checks, each read on the ETag of the last.
struct Reader {
    paths: Paths,
    pr: Watched,
    meter: Arc<Meter>,
    reads: CiReads,
    /// What the last read that worked in full saw; none before it, and none to have the next
    /// read published whatever it sees.
    last: Option<Head>,
}

impl Reader {
    fn new(paths: Paths, pr: Watched, meter: Arc<Meter>) -> Reader {
        Reader {
            paths,
            reads: CiReads::on(pr.host(), Arc::clone(&meter)),
            meter,
            pr,
            last: None,
        }
    }

    /// Reads the head and its checks: what they show now, or none when nothing changed since the
    /// last read that worked in full, failures' file and all, so what a failed read saw is
    /// still news to the next.
    fn read(&mut self) -> Result<Option<Seen>, String> {
        let sha = self.reads.head(&self.pr).map_err(|e| e.0)?;
        let repo = format!("{}/{}", self.pr.owner(), self.pr.repo());
        // The workflow runs are read first: a run seen completed has already created all its
        // check runs, so the reads after it see them final. A run queued behind its concurrency
        // group has no check runs yet: only the run itself says the head is not done.
        let workflows = self.reads.head_runs(&repo, &sha).map_err(|e| e.0)?;
        let checks = self.reads.checks(&repo, &sha).map_err(|e| e.0)?;
        let head = Head {
            sha,
            checks,
            workflows,
        };
        let mut seen = None;
        if self.last.as_ref() != Some(&head) {
            seen = self.show(&head)?;
            // A head that moved on is read whole at the next poll.
            self.last = seen.is_some().then_some(head);
        }
        self.reads.sweep(&repo);
        Ok(seen)
    }

    /// What `head` shows; none when a branch moved on from it before its verdict.
    fn show(&self, head: &Head) -> Result<Option<Seen>, String> {
        let tally = match ci::head_verdict(&head.checks, &head.workflows) {
            Verdict::Pending { pending } => return Ok(Some(Seen::Pending { pending })),
            Verdict::Between => return Ok(Some(Seen::Between)),
            Verdict::Finished(tally) => tally,
        };
        let report = (tally.exit() != Exit::Ok).then(|| self.failures(&head.sha, &tally));
        // A branch can move on while its checks and logs are read: a verdict is the latest
        // head's, so the head is read again last, just before the verdict and its failures' file
        // are published, and a head that moved is polled again instead, leaving no file behind.
        // A pull request's head, which the checks were read for, stays its head until the next
        // read. The read costs no rate limit while the head stays put.
        if matches!(self.pr, Watched::Branch(_))
            && self.reads.head(&self.pr).map_err(|e| e.0)? != head.sha
        {
            return Ok(None);
        }
        let answer = self.finished(&head.sha, &tally, report)?;
        Ok(Some(Seen::Finished(Arc::new(answer))))
    }

    /// The answer for a head whose checks all finished, writing `report`, its failures, to
    /// their file when there are any.
    fn finished(
        &self,
        head: &str,
        tally: &Tally,
        report: Option<String>,
    ) -> Result<WaitCiResult, String> {
        let file = report
            .map(|text| self.write_failures(head, &text))
            .transpose()?;
        let names = |runs: &[CheckRun]| runs.iter().map(|run| run.name.clone()).collect();
        Ok(WaitCiResult {
            pr: self.pr.to_string(),
            url: self.pr.url(),
            head: head.to_owned(),
            passed: tally.passed,
            skipped: tally.skipped,
            failed: names(&tally.failed),
            cancelled: names(&tally.cancelled),
            file: file.map(|path| path.to_string_lossy().into_owned()),
            exit: tally.exit().code(),
        })
    }

    /// Writes `text`, the [`Reader::failures`] of `head`, to
    /// `<state>/ci/<host>/<owner>/<repo>/<number or branch>-<head>.md`,
    /// readable by its owner only: the logs can be a private repo's.
    fn write_failures(&self, head: &str, text: &str) -> Result<PathBuf, String> {
        let path = self.paths.ci_failures(&self.pr, head);
        private::write(&path, text).map_err(|e| {
            format!(
                "cannot write {}: {e}; check the disk and FACTORY_STATE",
                path.display()
            )
        })?;
        Ok(path)
    }

    /// The failures' file of `head`: each failed or cancelled check, its URL and its log's
    /// tail.
    fn failures(&self, head: &str, tally: &Tally) -> String {
        let repo = format!("{}/{}", self.pr.owner(), self.pr.repo());
        let mut text = format!(
            "# {} at {}: {} failed",
            self.pr,
            head.get(..12).unwrap_or(head),
            tally.failed.len()
        );
        if !tally.cancelled.is_empty() {
            text.push_str(&format!(", {} cancelled", tally.cancelled.len()));
        }
        text.push('\n');
        for run in tally.failed.iter().chain(&tally.cancelled) {
            let conclusion = run.conclusion.as_deref().unwrap_or("unknown");
            text.push_str(&format!(
                "\n## {} ({conclusion})\n\n{}\n\n",
                run.name, run.url
            ));
            match run.app.as_deref() {
                Some(ci::ACTIONS) if !run.has_log() => {
                    text.push_str(&if conclusion == "cancelled" {
                        "No log: GitHub keeps none for a cancelled job; it may have run a while.\n"
                            .to_owned()
                    } else {
                        format!("No log: the job never started ({conclusion}).\n")
                    })
                }
                Some(ci::ACTIONS) => match self.reads.job_log(&repo, run.id) {
                    Ok(log) => {
                        text.push_str("```text\n");
                        for line in ci::tail(&log, TAIL_LINES) {
                            text.push_str(&line);
                            text.push('\n');
                        }
                        text.push_str("```\n");
                    }
                    Err(e) => text.push_str(&format!("No log: {e}\n")),
                },
                Some(app) => text.push_str(&format!("No log here: {app} keeps it at the URL.\n")),
                None => text.push_str("No log here: a commit status keeps it at the URL.\n"),
            }
        }
        text
    }
}

mod private {
    //! Files only their owner reads.

    use std::fs::DirBuilder;
    use std::io;
    use std::os::unix::fs::DirBuilderExt;
    use std::path::Path;

    /// Replaces `path` with `text`, as a file only its owner can read, in dirs only its owner
    /// can open.
    pub fn write(path: &Path, text: &str) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        }
        crate::whole::write_private(path, text.as_bytes())
    }
}

/// What `look` finds, asked again while a rate limit of GitHub's refuses it: the wait's own timeout
/// ends it.
async fn looked_up<T: Send + 'static>(
    look: impl Fn() -> Result<T, GhError> + Send + Sync + 'static,
) -> Result<Result<T, GhError>, Failure> {
    let look = Arc::new(look);
    loop {
        let again = Arc::clone(&look);
        match blocking(move || again()).await? {
            Err(GhError(why)) if is_limit(&why) => {
                tokio::time::sleep(look_every(LOOKUP_RETRY)).await;
            }
            found => return Ok(found),
        }
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Failure> {
    tokio::task::spawn_blocking(work).await.map_err(|e| {
        Failure::precondition(format!("a wait on CI failed in the daemon: {e}; retry"))
    })
}
