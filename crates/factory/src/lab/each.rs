//! `devlab each`: one command, run once per item, as many at once as there are devices for.
//!
//! Each item is a `devlab run --own` of its own: the daemon follows a run by its process, and
//! hands each the next free device and slot as it does any request. This process starts them,
//! hears over [`item`]'s tie where each stands, and says how each ended.

use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use factory_core::exit::Exit;
use factory_core::lab::args::{self, LONGEST_WAIT, parse_each, wait_span};
use factory_core::lab::config::{devices_per_owner, owner_cap};
use factory_core::lab::devices::Mode;
use factory_core::lab::each::{command_for, default_jobs, gives_up_at, item_line, log_name};
use factory_core::lab::ready::Readiness;
use jiff::tz::TimeZone;
use serde::Serialize;
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::iterator::Signals;

use super::cli::note;
use super::context::{Ctx, context};
use super::item::{self, Said};
use super::lease::paths;
use super::run::{exit_code, signal_code};
use super::service::now_ms;
use super::status;
use crate::hook::repo_name;
use crate::output::Failure;

/// One item, and how it went.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    item: String,
    /// None: it never ran to an end.
    exit: Option<u8>,
    /// From its last grant to its end.
    seconds: Option<u64>,
    /// What it ran on; none when it was granted nothing.
    model: Option<String>,
    lease: Option<i64>,
    log: PathBuf,
    /// How often it was started: twice when it lost its device the first time.
    tries: u32,
}

/// An item's run, as far as it said.
struct Worker {
    item: usize,
    tie: UnixStream,
    stands: Stands,
    granted: Option<Instant>,
    /// It was stopped for waiting too long.
    gave_up: bool,
}

enum Stands {
    Starting,
    /// Since when, on the run's clock.
    Waiting(Duration),
    /// Its devices are being readied, or its command runs.
    Holding,
}

/// What the runs and the signals tell the one loop.
enum Event {
    Said(usize, Said),
    Ended(usize, std::io::Result<ExitStatus>),
    Signal(i32),
}

struct Run {
    ask: args::Each,
    exe: PathBuf,
    wait: Duration,
    began: Instant,
    items: Vec<Item>,
    /// The items to start, by index.
    queue: VecDeque<usize>,
    workers: Vec<Option<Worker>>,
    tell: Sender<Event>,
    /// When a lease of the run last ended.
    held_until: Option<Duration>,
    /// Why the first waiting item waits, as it was last said on stderr.
    said: String,
    /// The signal that stopped the run.
    stopped: Option<i32>,
    /// No item can be served any more: none is started.
    over: bool,
}

/// `devlab each`: runs the command once per item and says how each ended. Exit 0 when every item
/// passed, 1 when one didn't, 128 and the signal when one stopped it.
pub fn each(args: &[String]) -> Result<u8, Failure> {
    let ask = parse_each(args).map_err(Failure::usage)?;
    let ctx = context()?;
    let jobs = jobs(&ctx, &ask)?;
    let logs = logs_dir(&ctx)?;
    let exe = std::env::current_exe().map_err(|e| {
        Failure::precondition(format!(
            "cannot find the factory binary: {e}; reinstall factory"
        ))
    })?;
    let (tell, told) = channel();
    watch_signals(tell.clone())?;
    let of = ask.items.len();
    let items = ask.items.iter().enumerate().map(|(i, item)| Item {
        item: item.clone(),
        exit: None,
        seconds: None,
        model: None,
        lease: None,
        log: logs.join(log_name(i + 1, of, item)),
        tries: 0,
    });
    let mut run = Run {
        wait: wait_span(ask.opts.wait_sec.unwrap_or(ctx.cfg.wait_sec)),
        items: items.collect(),
        queue: (0..of).collect(),
        workers: (0..jobs).map(|_| None).collect(),
        began: Instant::now(),
        held_until: None,
        said: String::new(),
        stopped: None,
        over: false,
        ask,
        exe,
        tell,
    };
    run.follow(&told);
    run.say_totals(&logs)
}

/// How many items run at once: `--jobs`, else as many as there are devices for.
fn jobs(ctx: &Ctx, ask: &args::Each) -> Result<usize, Failure> {
    let opts = &ask.opts;
    let jobs = match (ask.jobs, opts.want, opts.mode) {
        (Some(jobs), ..) => jobs,
        (None, 0, _) => ctx.project.as_ref().map_or(1, |p| owner_cap(&ctx.cfg, p)),
        (None, want, Mode::Emulator) => default_jobs(ctx.cfg.max_emulators, want, None),
        (None, want, _) => {
            let ready = status::board()?
                .devices
                .iter()
                .filter(|d| d.kind == "phone" && d.state == "ready")
                .filter(|d| {
                    d.readiness
                        .as_deref()
                        .is_none_or(|word| word == Readiness::Ready.word())
                })
                .filter(|d| {
                    let pick = opts.phone.as_ref();
                    pick.is_none_or(|pick| pick.fits(&d.serial, &d.model))
                })
                .count();
            default_jobs(
                u32::try_from(ready).unwrap_or(u32::MAX),
                want,
                devices_per_owner(&ctx.cfg, ctx.project.as_ref()),
            )
        }
    };
    let jobs = usize::try_from(jobs).unwrap_or(usize::MAX);
    Ok(jobs.clamp(1, ask.items.len().max(1)))
}

/// A folder of its own for this run's logs, in the repo's scratch folder: the daily prune takes
/// it whole once it is old.
fn logs_dir(ctx: &Ctx) -> Result<PathBuf, Failure> {
    let now = jiff::Timestamp::from_millisecond(now_ms()).unwrap_or_default();
    let stamp = TimeZone::system()
        .to_datetime(now)
        .strftime("%Y%m%d-%H%M%S")
        .to_string();
    let dir = paths()?
        .state
        .join("scratch")
        .join(repo_name(Path::new(&ctx.worktree)))
        .join(format!("each-{stamp}-{}", std::process::id()));
    fs::create_dir_all(&dir)
        .map_err(|e| Failure::precondition(format!("cannot create {}: {e}", dir.display())))?;
    Ok(dir)
}

fn watch_signals(tell: Sender<Event>) -> Result<(), Failure> {
    let mut signals = Signals::new([SIGTERM, SIGINT, SIGHUP])
        .map_err(|e| Failure::precondition(format!("cannot watch for signals: {e}; retry")))?;
    thread::spawn(move || {
        for signal in signals.forever() {
            if tell.send(Event::Signal(signal)).is_err() {
                break;
            }
        }
    });
    Ok(())
}

impl Run {
    /// Runs until no item is left to start and every one started has ended.
    fn follow(&mut self, told: &Receiver<Event>) {
        loop {
            self.start_more();
            if self.workers.iter().all(Option::is_none) {
                return;
            }
            let event = match self.gives_up_at() {
                None => told.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(at) => told.recv_timeout(at.saturating_sub(self.began.elapsed())),
            };
            match event {
                Ok(Event::Said(job, said)) => self.hear(job, said),
                Ok(Event::Ended(job, status)) => self.ended(job, status),
                Ok(Event::Signal(signal)) => self.stop(signal),
                Err(RecvTimeoutError::Timeout) => self.give_up(),
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    fn start_more(&mut self) {
        for job in 0..self.workers.len() {
            while self.workers[job].is_none() && self.stopped.is_none() && !self.over {
                let Some(item) = self.queue.pop_front() else {
                    return;
                };
                // What an item says of its device is of its last try.
                let it = &mut self.items[item];
                it.tries += 1;
                (it.seconds, it.model, it.lease) = (None, None, None);
                match self.start(job, item) {
                    Ok(tie) => {
                        self.workers[job] = Some(Worker {
                            item,
                            tie,
                            stands: Stands::Starting,
                            granted: None,
                            gave_up: false,
                        });
                    }
                    Err(e) => {
                        note(&format!("cannot start {}: {e}", self.items[item].item));
                        self.over = true;
                        self.record(item, 1);
                    }
                }
            }
        }
    }

    /// Starts item `item` as worker `job`: a `devlab run` whose words after `--` are its command's,
    /// its output in the item's log. The tie to it.
    fn start(&self, job: usize, item: usize) -> std::io::Result<UnixStream> {
        let (tie, theirs) = UnixStream::pair()?;
        let it = &self.items[item];
        let log = OpenOptions::new().create(true).append(true).open(&it.log)?;
        let mut child = Command::new(&self.exe)
            .arg0("devlab")
            .args(["run", "--own"])
            .args(&self.ask.passed)
            // The item keeps its place in the queue: this process says when it waited enough.
            .args(["--wait", &LONGEST_WAIT.as_secs().to_string()])
            .arg("--")
            .args(command_for(&self.ask.command, &it.item))
            .env(item::MARK, "1")
            .env("DEVLAB_ITEM", &it.item)
            .env("DEVLAB_ITEMS", self.items.len().to_string())
            .env("DEVLAB_JOB", job.to_string())
            .stdin(OwnedFd::from(theirs))
            .stdout(log.try_clone()?)
            .stderr(log)
            .spawn()?;
        let from = tie.try_clone()?;
        let tell = self.tell.clone();
        thread::spawn(move || {
            for line in BufReader::new(from).lines().map_while(Result::ok) {
                if let Ok(said) = serde_json::from_str(&line) {
                    let _ = tell.send(Event::Said(job, said));
                }
            }
            let _ = tell.send(Event::Ended(job, child.wait()));
        });
        Ok(tie)
    }

    fn hear(&mut self, job: usize, said: Said) {
        let now = self.began.elapsed();
        let Some(worker) = self.workers[job].as_mut() else {
            return;
        };
        let held = matches!(worker.stands, Stands::Holding);
        match said {
            Said::Waiting(why) => {
                if held {
                    self.held_until = Some(now);
                }
                if !matches!(worker.stands, Stands::Waiting(_)) {
                    worker.stands = Stands::Waiting(now);
                }
                if !self.holds() && why != self.said {
                    note(&format!("waiting: {why}"));
                    self.said = why;
                }
            }
            Said::Settling => worker.stands = Stands::Holding,
            Said::Granted { lease, models } => {
                worker.stands = Stands::Holding;
                worker.granted = Some(Instant::now());
                let item = &mut self.items[worker.item];
                item.lease = Some(lease);
                item.model = Some(if models.is_empty() {
                    "no device".to_owned()
                } else {
                    models.join(" + ")
                });
            }
        }
    }

    /// Whether an item holds a lease, whose end may serve one that waits.
    fn holds(&self) -> bool {
        self.workers
            .iter()
            .flatten()
            .any(|w| matches!(w.stands, Stands::Holding))
    }

    fn gives_up_at(&self) -> Option<Duration> {
        let waiting = self.workers.iter().flatten().filter(|w| !w.gave_up);
        let since = waiting.filter_map(|w| match w.stands {
            Stands::Waiting(since) => Some(since),
            _ => None,
        });
        // One that has not said yet where it stands may hold a lease.
        let unsaid = |w: &Worker| matches!(w.stands, Stands::Starting);
        let holds = self.holds() || self.workers.iter().flatten().any(unsaid);
        gives_up_at(since.min(), holds, self.held_until, self.wait)
    }

    /// Nothing came free in time: the items that wait leave the queue, and no more are started.
    fn give_up(&mut self) {
        note(&format!(
            "nothing free in {}s: {}",
            self.wait.as_secs(),
            self.said
        ));
        self.over = true;
        for worker in self.workers.iter_mut().flatten() {
            if matches!(worker.stands, Stands::Waiting(_)) {
                worker.gave_up = true;
                item::stop(&worker.tie, SIGTERM);
            }
        }
    }

    fn stop(&mut self, signal: i32) {
        if self.stopped.is_none() {
            self.stopped = Some(signal);
        }
        for worker in self.workers.iter().flatten() {
            item::stop(&worker.tie, signal);
        }
    }

    fn ended(&mut self, job: usize, status: std::io::Result<ExitStatus>) {
        let Some(worker) = self.workers[job].take() else {
            return;
        };
        if matches!(worker.stands, Stands::Holding) {
            self.held_until = Some(self.began.elapsed());
        }
        let exit = match status {
            _ if worker.gave_up => Exit::Busy.code(),
            Ok(status) => exit_code(&status),
            Err(_) => 1,
        };
        let item = &mut self.items[worker.item];
        item.seconds = worker.granted.map(|at| at.elapsed().as_secs());
        let lost = exit == Exit::DeviceLost.code();
        if lost && item.tries == 1 && self.stopped.is_none() && !self.over {
            note(&format!(
                "{} lost its device: it runs again, last",
                item.item
            ));
            if let Ok(mut log) = OpenOptions::new().append(true).open(&item.log) {
                let _ = writeln!(log, "devlab: the device was lost: the item runs again");
            }
            self.queue.push_back(worker.item);
            return;
        }
        // Refused before it was granted anything, by its options, the config or a cap: the
        // other items ask for the same.
        let refused = [Exit::Usage, Exit::Precondition, Exit::Busy].map(Exit::code);
        if worker.granted.is_none() && !worker.gave_up && refused.contains(&exit) {
            if !self.over {
                note(&last_line(&item.log));
            }
            self.over = true;
        }
        self.record(worker.item, exit);
    }

    fn record(&mut self, item: usize, exit: u8) {
        let item = &mut self.items[item];
        item.exit = Some(exit);
        if !self.ask.json {
            let model = item.model.as_deref().unwrap_or("-");
            let log = item.log.to_string_lossy();
            say(&item_line(exit, item.seconds, model, &item.item, &log));
        }
    }

    fn say_totals(&self, logs: &Path) -> Result<u8, Failure> {
        let count = |of: &dyn Fn(&Item) -> bool| self.items.iter().filter(|i| of(i)).count();
        let passed = count(&|i| i.exit == Some(0));
        let not_run = count(&|i| i.exit.is_none());
        let failed = self.items.len() - passed - not_run;
        let seconds = self.began.elapsed().as_secs();
        let jobs = self.workers.len();
        if self.ask.json {
            let report = serde_json::json!({
                "ok": passed == self.items.len(),
                "passed": passed,
                "failed": failed,
                "notRun": not_run,
                "jobs": jobs,
                "seconds": seconds,
                "signal": self.stopped,
                "logs": logs.to_string_lossy(),
                "items": serde_json::to_value(&self.items)
                    .map_err(|e| Failure::precondition(format!("cannot write the report: {e}")))?,
            });
            say(&report.to_string());
        } else {
            let mut parts = vec![format!("{passed} of {} ok", self.items.len())];
            if failed > 0 {
                parts.push(format!("{failed} failed"));
            }
            if not_run > 0 {
                parts.push(format!("{not_run} not run"));
            }
            say(&format!(
                "{} in {seconds}s, {jobs} at once; logs in {}",
                parts.join(", "),
                logs.display()
            ));
        }
        Ok(match self.stopped {
            Some(signal) => signal_code(signal),
            None => u8::from(passed != self.items.len()),
        })
    }
}

/// The last line an item wrote, without devlab's name before it.
fn last_line(log: &Path) -> String {
    let text = fs::read(log).unwrap_or_default();
    let text = String::from_utf8_lossy(&text);
    let last = text.lines().last().unwrap_or("an item was refused");
    last.strip_prefix("devlab: ").unwrap_or(last).to_owned()
}

/// One line on stdout; a reader that is gone doesn't stop the run.
fn say(line: &str) {
    let _ = writeln!(std::io::stdout(), "{line}");
}
