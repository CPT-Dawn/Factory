//! The CI meter, the daemon's side (#226): each second while a job runs on the owner's runners,
//! it reads what the CI slice holds and can't give back, and when a job that ran alone there
//! ends ([`factory_core::ci_meter`]), writes a `ci-job-end` with the most it held: a measured job
//! its repo's class need is learned from.

use std::sync::Arc;
use std::time::Duration;

use factory_core::ci_meter::{CiMeter, Running};
use factory_core::event::{Event, Fields};
use factory_core::fleet::Ci;

use crate::fleet::Fleet;
use crate::ledger::Ledger;
use crate::needs::{CI_JOB_END, Needs};

/// How often the meter looks.
const LOOK_EVERY: Duration = Duration::from_secs(1);

/// Meters the CI `fleet` watches until the daemon stops, writing each measured job to `ledger`
/// and telling `needs` which job it is measuring.
pub async fn run(fleet: Arc<Fleet>, ledger: Arc<Ledger>, needs: Arc<Needs>) {
    let mut meter = CiMeter::default();
    let mut every = tokio::time::interval(LOOK_EVERY);
    every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        every.tick().await;
        let running = running(&fleet.snapshot());
        // Read only while a job runs or one is being measured, whose end may have set a new
        // high: an idle meter touches nothing.
        let held = if running.is_empty() && meter.measuring().is_none() {
            None
        } else {
            crate::lab::host::ci_held_mb(&crate::lab::ci_slice())
        };
        let ended = meter.look(&running, held);
        needs.set_measuring(meter.measuring().cloned());
        let Some(measured) = ended else {
            continue;
        };
        let mut fields = Fields::new();
        fields.insert("repo".to_owned(), measured.repo.clone().into());
        fields.insert("class".to_owned(), measured.class.word().into());
        fields.insert("job".to_owned(), measured.job.to_string().into());
        fields.insert("held_mb".to_owned(), measured.held_mb.into());
        let writer = Arc::clone(&ledger);
        let written = tokio::task::spawn_blocking(move || {
            Event::new(CI_JOB_END, fields)
                .map_err(|e| e.to_string())
                .and_then(|event| writer.append(&event).map_err(|e| e.to_string()))
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
        if let Err(e) = written {
            eprintln!(
                "factory: cannot write the measured CI job {} of {} to {}: {e}; check FACTORY_STATE, or its class keeps its last need",
                measured.job,
                measured.repo,
                ledger.path.display()
            );
        }
    }
}

/// The jobs running on this PC's runners, as the watcher last saw them: one on the VPS takes
/// nothing from the CI slice.
fn running(ci: &Ci) -> Vec<Running> {
    ci.repos
        .iter()
        .flat_map(|repo| repo.jobs.iter().map(move |job| (repo, job)))
        .filter(|(_, job)| job.status == "in_progress" && !ci.on_vps(job))
        .filter_map(|(repo, job)| {
            Some(Running {
                repo: repo.repo.clone(),
                job: job.id,
                class: job.class()?,
            })
        })
        .collect()
}
