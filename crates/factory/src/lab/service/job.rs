//! `lab.job`: memory booked for one heavy command (ADR 0009).
//!
//! A job queues like an acquire, in the same FIFO, and keeps its place across a daemon restart. Its
//! booking belongs to its devlab call, not to the connection: a thread looks at each running job
//! every second, keeps the most it held, and stops what is left of one whose devlab or agent is
//! gone.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use factory_core::admission::Peaks;
use factory_core::event::Fields;
use factory_core::exit::Exit;
use factory_core::lab::args::wait_span;
use factory_core::lab::base_name;
use factory_core::lab::grant::{self, Ask, Decision, JobAsk, decide};
use factory_core::lab::js_number;
use factory_core::lab::run::End;
use factory_core::status;
use rusqlite::Connection;
use tokio::io::{AsyncBufRead, AsyncWrite, Lines};
use tokio::time::Instant;

use super::keeper::on_thread;
use super::{
    Answer, Lab, Present, RECEIVED_TIMEOUT, blocking, holdings, now_ms, parse, queue_entries, room,
};
use crate::lab::jobs::{self, JobRow};
use crate::lab::store;
use crate::lab::wire::{JobEnd, JobGranted, JobParams, RECEIVED, Waiter};
use crate::lab::{context, events};
use crate::lock;
use crate::needs::JOB_END;
use crate::paths::{look_every, recheck};
use crate::protocol::{ErrorBody, Outcome, Request, send};

/// How often a running job is looked at.
const LOOK: Duration = Duration::from_secs(1);
/// How long a job waits for the older requests to look at the lab before it takes its own look.
const OLDER_LOOKS: Duration = Duration::from_secs(2);
/// How long a scope whose processes were killed may take to go.
const GONE_WITHIN: Duration = Duration::from_secs(2);

/// Where a job stands once it asked.
enum Asked {
    /// In the queue at `id`, giving up at `deadline_ms`; `resumed`: a place it had before.
    Waiting {
        id: i64,
        deadline_ms: i64,
        resumed: bool,
    },
    /// Granted before the daemon could answer it.
    Granted(JobGranted),
}

/// What the job `row` is told: the scope its command is to run in.
fn granted(row: &JobRow) -> JobGranted {
    JobGranted {
        scope: row.scope().0,
    }
}

/// Queues the job, or finds what its devlab call has already: its booking or its place.
fn enqueue(lab: &Lab, p: &JobParams) -> Answer<Asked> {
    lab.write(|c, now| {
        if let Some(row) = jobs::of_client(c, &p.client)? {
            return Ok(Asked::Granted(granted(&row)));
        }
        let kept = store::waiters(c)?.into_iter().find(|w| {
            w.client_pid == Some(p.client.pid) && w.client_start.as_ref() == Some(&p.client.start)
        });
        let resumed = kept.is_some();
        let wait_ms = i64::try_from(wait_span(p.wait_sec).as_millis()).unwrap_or(i64::MAX);
        let deadline_ms = kept
            .as_ref()
            .and_then(|w| w.deadline_ms)
            .unwrap_or_else(|| now_ms().saturating_add(wait_ms));
        let id = match kept {
            Some(waiter) => waiter.id,
            None => {
                let id = store::insert_waiter(
                    c,
                    &Waiter {
                        id: 0,
                        created: now,
                        label: format!(
                            "{} @ {} job {}",
                            p.owner.label,
                            base_name(&p.worktree),
                            p.name
                        ),
                        owner: p.owner.key(),
                        owner_label: p.owner.label.clone(),
                        worktree: p.worktree.clone(),
                        lease: None,
                        project: None,
                        slot_cap: None,
                        max_slots: 0,
                        deadline_ms: Some(deadline_ms),
                        client_pid: Some(p.client.pid),
                        client_start: Some(p.client.start.clone()),
                        reservation: None,
                        reserve_slots: None,
                        own: false,
                    },
                )?;
                jobs::queue(c, id, &p.repo, &p.name)?;
                id
            }
        };
        lab.callers().insert(id);
        Ok(Asked::Waiting {
            id,
            deadline_ms,
            resumed,
        })
    })
}

/// Books the job's memory when it is its turn and room covers its need, or says why it waits.
fn try_book(lab: &Lab, p: &JobParams, waiter: i64) -> Answer<Result<JobRow, String>> {
    let cfg = context::machine_config().unwrap_or_default();
    let peaks = lab.needs.peaks();
    let stacks = lock(&lab.stacks).clone();
    // Before the memory, as in [`super::gather`].
    let held = lab.jobs_held();
    let memory = lab.memory(&cfg.ci_slice);
    lab.write(|c, now| {
        let room = room::granted(c, memory, &cfg, &stacks, &held, &peaks)?;
        let need_mb = peaks.job_need_mb(&p.repo, &p.name, cfg.job_ram_mb);
        let mut board = grant::Board {
            leases: holdings(c)?,
            queue: queue_entries(c)?,
            room_mb: room.free_mb,
            floor_mb: cfg.host_floor_mb,
            ci_headroom_mb: room.ci_headroom_mb,
            ..grant::Board::default()
        };
        lab.set_aside(&mut board.queue, true);
        let ask = Ask {
            waiter,
            project: None,
            existing: None,
            devices: None,
            most_phones: 0,
            devices_wait: None,
            redeems: false,
            on_phones: false,
            takes_owed: false,
            job: Some(JobAsk {
                name: p.name.clone(),
                need_mb,
            }),
        };
        Ok(match decide(&ask, &board, now) {
            Decision::Grant { .. } => {
                store::delete_waiter(c, waiter)?;
                Ok(jobs::insert(c, p, need_mb, now)?)
            }
            Decision::Wait(why) | Decision::Refuse(why) => {
                if events::waiting(c, waiter, &why)? {
                    lab.notify_waiters();
                }
                Err(why)
            }
        })
    })
}

/// Returns once each older request that claims memory has seen the lab as it is now, so that the job
/// knows which of them wait for a slot or a device first. One that takes longer than
/// [`OLDER_LOOKS`] is not waited for: it then holds the job up.
async fn older_have_looked(lab: &Lab, waiter: i64) {
    let by = Instant::now() + OLDER_LOOKS;
    let (mut looks, mut changed) = (lab.looks.subscribe(), lab.changed.subscribe());
    loop {
        let change = *changed.borrow_and_update();
        let claiming = lab.read(jobs::claiming).unwrap_or_default();
        let settled = {
            let looks = looks.borrow_and_update();
            let callers = lab.callers();
            claiming
                .range(..waiter)
                .filter(|id| callers.contains(id))
                .all(|id| looks.get(id).is_some_and(|look| look.change == change))
        };
        if settled {
            return;
        }
        tokio::select! {
            _ = looks.changed() => {}
            _ = changed.changed() => {}
            () = tokio::time::sleep_until(by) => return,
        }
    }
}

/// Serves one `lab.job`. A client that hangs up leaves the queue; one whose daemon is `stopping`
/// keeps its place for the next daemon.
pub async fn job<W, R, S>(
    lab: Arc<Lab>,
    request: Request,
    writer: &mut W,
    lines: &mut Lines<R>,
    stopping: S,
) where
    W: AsyncWrite + Unpin,
    R: AsyncBufRead + Unpin,
    S: Future<Output = ()>,
{
    tokio::pin!(stopping);
    let id = Some(request.id);
    let p: Arc<JobParams> = match parse::<JobParams>(request.params) {
        // Its booking, its measured runs and its event all go by these names.
        Ok(p) => Arc::new(JobParams {
            repo: events::public(&p.repo),
            name: events::public(&p.name),
            ..p
        }),
        Err(body) => {
            send(writer, id, Outcome::Error(body)).await;
            return;
        }
    };
    let asked = {
        let (lab, p) = (Arc::clone(&lab), Arc::clone(&p));
        blocking(move || enqueue(&lab, &p)).await
    };
    let (waiter, deadline_ms, resumed) = match asked {
        Ok(Asked::Waiting {
            id,
            deadline_ms,
            resumed,
        }) => (id, deadline_ms, resumed),
        Ok(Asked::Granted(granted)) => {
            answer(&granted, id, writer, lines).await;
            return;
        }
        Err(body) => {
            send(writer, id, Outcome::Error(body)).await;
            return;
        }
    };
    let _attached = Present(Arc::clone(&lab), waiter);
    lab.notify_waiters();
    if !send(writer, id, Outcome::Queued(waiter)).await {
        lab.remove_waiter(waiter);
        return;
    }
    let left = u64::try_from(deadline_ms.saturating_sub(now_ms())).unwrap_or(0);
    let begun = Instant::now();
    let deadline = begun
        .checked_add(Duration::from_millis(left))
        .unwrap_or(begun);
    let mut why = "the wait ran out while the daemon restarted".to_owned();
    let mut said = false;
    // A request looks at least once, but for one whose wait ran out while no daemon ran.
    let mut look = !resumed || left > 0;
    loop {
        let mut changed = lab.changed.subscribe();
        if look {
            tokio::select! {
                () = older_have_looked(&lab, waiter) => {}
                () = stopping.as_mut() => return,
            }
            let tried = {
                let (lab, p) = (Arc::clone(&lab), Arc::clone(&p));
                blocking(move || try_book(&lab, &p, waiter)).await
            };
            match tried {
                Ok(Ok(row)) => {
                    lab.watch_job(row.id);
                    // The next in the queue may fit beside it.
                    lab.notify_waiters();
                    answer(&granted(&row), id, writer, lines).await;
                    return;
                }
                Ok(Err(waits)) => why = waits,
                Err(body) => {
                    lab.remove_waiter(waiter);
                    send(writer, id, Outcome::Error(body)).await;
                    return;
                }
            }
        }
        if Instant::now() >= deadline {
            lab.remove_waiter(waiter);
            let body = ErrorBody {
                code: Exit::Busy.code(),
                message: format!("gave up after {} s: {why}", js_number(p.wait_sec)),
            };
            send(writer, id, Outcome::Error(body)).await;
            return;
        }
        if !said {
            if !send(writer, id, Outcome::Note(format!("waiting: {why}"))).await {
                lab.remove_waiter(waiter);
                return;
            }
            said = true;
        }
        tokio::select! {
            _ = changed.changed() => {}
            () = tokio::time::sleep(recheck()) => {}
            () = tokio::time::sleep_until(deadline) => {}
            () = stopping.as_mut() => return,
            line = lines.next_line() => {
                if !matches!(line, Ok(Some(_))) {
                    lab.remove_waiter(waiter);
                    return;
                }
            }
        }
        look = Instant::now() < deadline;
    }
}

/// Tells the job it is booked, and confirms once it says it knows. One that never hears it asks
/// again and is told the same; one that is gone is ended by its watch.
async fn answer<W, R>(granted: &JobGranted, id: Option<u64>, writer: &mut W, lines: &mut Lines<R>)
where
    W: AsyncWrite + Unpin,
    R: AsyncBufRead + Unpin,
{
    let value = serde_json::to_value(granted).unwrap_or_default();
    if !send(writer, id, Outcome::Result(value)).await {
        return;
    }
    if let Ok(Ok(Some(line))) = tokio::time::timeout(RECEIVED_TIMEOUT, lines.next_line()).await
        && let Ok(said) = serde_json::from_str::<Request>(&line)
        && said.method == RECEIVED
    {
        send(writer, Some(said.id), Outcome::Result(true.into())).await;
    }
}

/// A job's devlab says its command ended.
pub(super) fn end(lab: &Lab, p: &JobEnd) -> Answer<()> {
    let row = lab.write(|c, _| {
        let row = jobs::of_client(c, &p.client)?;
        if let Some(row) = &row {
            jobs::ended(c, row.id, &p.outcome)?;
        }
        Ok(row)
    })?;
    if let Some(row) = row {
        lab.finish_job(&row);
    }
    Ok(())
}

impl Lab {
    /// Takes up the jobs an earlier daemon left running.
    pub(super) fn recover_jobs(self: &Arc<Self>) {
        for row in self.read(jobs::all).unwrap_or_default() {
            self.watch_job(row.id);
        }
    }

    /// What each running job holds now, in MB; one with no process yet is left out.
    pub(super) fn jobs_held(&self) -> BTreeMap<i64, i64> {
        self.read(jobs::all)
            .unwrap_or_default()
            .iter()
            .filter_map(|row| Some((row.id, row.holds_mb()?)))
            .collect()
    }

    /// Looks at job `id` until its booking is gone: keeps the most it holds, and ends it once
    /// nothing is left that its command runs for.
    fn watch_job(self: &Arc<Self>, id: i64) {
        let lab = Arc::clone(self);
        on_thread("lab-job", move || {
            let mut unseen = false;
            loop {
                std::thread::sleep(look_every(LOOK));
                let row = match lab.read(|c| jobs::job(c, id)) {
                    Ok(Some(row)) => row,
                    Ok(None) => return,
                    Err(_) => continue,
                };
                let holds = row.holds_mb();
                if let Some(mb) = holds.filter(|mb| row.held_mb.is_none_or(|most| *mb > most)) {
                    let _ = lab.write(|c, _| jobs::held(c, id, mb));
                }
                if !row.over() {
                    continue;
                }
                // A devlab killed as it started its command may leave a scope that is only being
                // made: one not there is looked for once more.
                if row.scope().runs() || unseen {
                    lab.finish_job(&row);
                }
                unseen = true;
            }
        });
    }

    /// Stops what job `row` left running, then ends its booking and logs what it was measured at.
    /// A job that can't be stopped keeps its booking, and its watch tries again.
    fn finish_job(&self, row: &JobRow) {
        let scope = row.scope();
        if scope.runs() {
            let killed = scope.kill();
            let by = Instant::now() + GONE_WITHIN;
            while scope.runs() {
                if Instant::now() >= by {
                    let why = killed.map_or_else(|e| e.to_string(), |()| "it runs on".to_owned());
                    eprintln!("factory: lab: cannot stop {}: {why}", scope.0);
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let ended = self.write(|c, now| {
            let Some(row) = jobs::take(c, row.id)? else {
                return Ok(());
            };
            events::queue(c, JOB_END, &end_fields(&row, now))
        });
        if ended.is_ok() {
            self.notify_waiters();
        }
    }
}

/// The `job-end` event of `row`.
fn end_fields(row: &JobRow, now: i64) -> Fields {
    let mut fields = Fields::new();
    fields.insert("repo".to_owned(), row.repo.clone().into());
    fields.insert("job".to_owned(), row.name.clone().into());
    fields.insert("need_mb".to_owned(), row.need_mb.into());
    if let Some(mb) = row.held_mb {
        fields.insert("held_mb".to_owned(), mb.into());
    }
    let seconds = u64::try_from(now.saturating_sub(row.created)).unwrap_or(0);
    fields.insert("seconds".to_owned(), seconds.into());
    let outcome = row.outcome.clone().unwrap_or_else(|| End::Lost.outcome());
    fields.insert("outcome".to_owned(), outcome.into());
    fields
}

/// The running jobs as status shows them, each with what it holds now (`held`).
pub(super) fn shown(
    c: &Connection,
    held: &BTreeMap<i64, i64>,
) -> rusqlite::Result<Vec<status::Job>> {
    Ok(jobs::all(c)?
        .into_iter()
        .map(|row| status::Job {
            held_mb: held.get(&row.id).copied(),
            peak_mb: row.held_mb,
            id: row.id,
            name: row.name,
            repo: row.repo,
            worktree: row.worktree,
            owner: row.owner_label,
            need_mb: row.need_mb,
            created: row.created,
        })
        .collect())
}

/// What each waiting job books once it runs, in MB, by its waiter.
pub(super) fn needs(
    c: &Connection,
    peaks: &Peaks,
    job_ram_mb: i64,
) -> rusqlite::Result<BTreeMap<i64, i64>> {
    Ok(jobs::queued(c)?
        .into_iter()
        .map(|(waiter, (repo, name))| (waiter, peaks.job_need_mb(&repo, &name, job_ram_mb)))
        .collect())
}
