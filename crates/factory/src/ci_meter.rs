//! The CI meter, the daemon's side (#226): each second while a job runs on the owner's runners,
//! it reads the CI slice's `memory.current` and `memory.peak`, and when a job that ran alone
//! there ends ([`factory_core::ci_meter`]), writes a `ci-job-end` with its peak: a measured job
//! its repo's class need is learned from.

use std::fs;
use std::sync::Arc;
use std::time::Duration;

use factory_core::ci_meter::{CiMeter, Running, Slice};
use factory_core::event::{Event, Fields};
use factory_core::fleet::Ci;
use factory_core::lab::memory::peak_mb;
use factory_core::lab::memory::slice_path;

use crate::fleet::Fleet;
use crate::ledger::Ledger;
use crate::needs::{CI_JOB_END, Needs};
use crate::paths::look_every;

/// How often the meter looks.
const LOOK_EVERY: Duration = Duration::from_secs(1);

/// Meters the CI `fleet` watches until the daemon stops, writing each measured job to `ledger`
/// and telling `needs` which job it is measuring.
pub async fn run(fleet: Arc<Fleet>, ledger: Arc<Ledger>, needs: Arc<Needs>) {
    let mut meter = CiMeter::default();
    let mut every = tokio::time::interval(look_every(LOOK_EVERY));
    every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        every.tick().await;
        let running = running(&fleet.snapshot());
        // Read only while a job runs or one is being measured, whose end may have set a new
        // high: an idle meter touches nothing.
        let slice = if running.is_empty() && meter.measuring().is_none() {
            None
        } else {
            slice(&crate::lab::ci_slice())
        };
        let ended = meter.look(&running, slice);
        needs.set_measuring(meter.measuring().cloned());
        let Some(measured) = ended else {
            continue;
        };
        let mut fields = Fields::new();
        fields.insert("repo".to_owned(), measured.repo.clone().into());
        fields.insert("class".to_owned(), measured.class.word().into());
        fields.insert("job".to_owned(), measured.job.to_string().into());
        fields.insert("peak_mb".to_owned(), measured.peak_mb.into());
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

/// The jobs running on the owner's runners, as the watcher last saw them.
fn running(ci: &Ci) -> Vec<Running> {
    ci.repos
        .iter()
        .flat_map(|repo| repo.jobs.iter().map(move |job| (repo, job)))
        .filter(|(_, job)| job.status == "in_progress")
        .filter_map(|(repo, job)| {
            Some(Running {
                repo: repo.repo.clone(),
                job: job.id,
                class: job.class()?,
            })
        })
        .collect()
}

/// The CI slice `ci_slice`'s memory, from its cgroup under this user's manager (nested under the
/// slices its dashes name, or directly under the manager); none without a slice, or when its
/// `memory.current` can't be read.
fn slice(ci_slice: &str) -> Option<Slice> {
    if ci_slice.is_empty() {
        return None;
    }
    let manager = factory_adapters::cgroup::manager_cgroup();
    [slice_path(ci_slice), ci_slice.to_owned()]
        .iter()
        .find_map(|path| {
            let dir = manager.join(path);
            let read = |name: &str| {
                fs::read_to_string(dir.join(name))
                    .ok()
                    .and_then(|text| peak_mb(&text))
            };
            Some(Slice {
                current_mb: read("memory.current")?,
                peak_mb: read("memory.peak"),
            })
        })
}
