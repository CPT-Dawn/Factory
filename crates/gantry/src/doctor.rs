//! `gantry doctor`: the checks of the setup agents run on, and the daemon's daily run of them.
//!
//! [`facts`] reads the machine for them without changing it and without the network: what CI and the Claude
//! plan last said comes from the stores the daemon keeps. The core judges the facts. A run writes
//! its report and its JSON into the state folder, whoever ran it.

use std::sync::Arc;
use std::time::Duration;

use gantry_adapters::desktop::{NotifySend, PostError};
use gantry_core::doctor::{self, Diagnosis, Tally};
use gantry_core::event::{Event, Fields};
use gantry_core::exit::Exit;
use jiff::tz::TimeZone;
use serde_json::{Value, json};

use crate::clock;
use crate::ledger::Ledger;
use crate::output::{Done, Failure};
use crate::paths::{Paths, look_every};
use crate::stats::trials;
use crate::store::Store;
use crate::whole;

mod facts;

pub use facts::{catalog, each};

/// `gantry doctor`.
pub fn run() -> Result<Done, Failure> {
    let paths = Paths::from_env()?;
    let (diagnosis, tally) = examine(&paths)?;
    let report = paths.doctor_report();
    let guard = diagnosis
        .guard()
        .map_or_else(String::new, |guard| format!(", {guard}"));
    let news = trials::news(&paths, "doctor");
    let mut json = diagnosis.json(&tally, &report.to_string_lossy());
    json["trials"] = json!(news);
    let mut done = Done::new(
        format!("{}{guard} → {}", tally.counts(), report.display()),
        json,
    );
    done.more = news.iter().map(|says| format!("trial: {says}")).collect();
    done.whole = true;
    if tally.failures > 0 {
        done.exit = Exit::NeedsAttention;
    }
    Ok(done)
}

/// Runs every check, and writes the report and its JSON.
fn examine(paths: &Paths) -> Result<(Diagnosis, Tally), Failure> {
    let now = clock::now().unix_millis();
    let diagnosis = facts::diagnose(paths, now);
    let tally = diagnosis.tally(now);
    let when = jiff::Timestamp::from_millisecond(now)
        .map(|at| {
            TimeZone::system()
                .to_datetime(at)
                .strftime("%F %H:%M")
                .to_string()
        })
        .unwrap_or_default();
    let (report, json) = (paths.doctor_report(), paths.doctor_json());
    std::fs::create_dir_all(&paths.state)
        .and_then(|()| whole::write(&report, diagnosis.report(&tally, &when).as_bytes()))
        .and_then(|()| {
            let object = diagnosis.json(&tally, &report.to_string_lossy());
            whole::write(&json, object.to_string().as_bytes())
        })
        .map_err(|e| {
            Failure::precondition(format!(
                "cannot write {}: {e}; check the disk and GANTRY_STATE",
                report.display()
            ))
        })?;
    Ok((diagnosis, tally))
}

/// The last run's tally; none before the first, or when its file can't be read.
pub fn last(paths: &Paths) -> Option<Tally> {
    serde_json::from_slice(&std::fs::read(paths.doctor_json()).ok()?).ok()
}

/// How often the keeper looks whether the daily run is due.
const LOOK: Duration = Duration::from_secs(1);

/// Starts the daemon's keeper of the daily run on a thread of its own: one run a day, once it is
/// past 09:00 local time. A run starts only once that is recorded, so a restart never runs a
/// second one the same day.
pub fn keep(paths: Paths, ledger: Arc<Ledger>, store: Store) {
    std::thread::spawn(move || {
        let mut said = false;
        loop {
            match daily(&paths, &ledger, &store) {
                Ok(()) => said = false,
                Err(e) => {
                    if !said {
                        eprintln!("gantry: doctor: {e}");
                    }
                    said = true;
                }
            }
            std::thread::sleep(look_every(LOOK));
        }
    });
}

/// The daily run, if it is due: its event, and one notification for the checks that failed today
/// and not the day before.
fn daily(paths: &Paths, ledger: &Ledger, store: &Store) -> Result<(), String> {
    let now = clock::now();
    let last = store
        .last_doctor()
        .map_err(|e| format!("cannot read when it last ran: {e}"))?;
    let began = last.as_ref().map(|(began, _)| *began);
    if !doctor::is_due(began, now.unix_millis(), clock::utc_offset(now)) {
        return Ok(());
    }
    store
        .doctor_began(now.unix_millis())
        .map_err(|e| format!("cannot record the run, so none starts: {e}"))?;
    let (diagnosis, tally) = examine(paths).map_err(|failure| failure.message)?;
    let failed = diagnosis.failed();
    store
        .doctor_failed(&failed)
        .map_err(|e| format!("cannot record what failed: {e}"))?;

    let mut fields = Fields::new();
    for (key, count) in [
        ("ok", tally.ok),
        ("warnings", tally.warnings),
        ("failures", tally.failures),
    ] {
        fields.insert(key.to_owned(), json!(count));
    }
    let names = failed.iter().cloned().map(Value::String).collect();
    fields.insert("failed".to_owned(), Value::Array(names));
    Event::new("doctor", fields)
        .map_err(|e| e.to_string())
        .and_then(|event| ledger.append(&event).map_err(|e| e.to_string()))
        .map_err(|e| format!("cannot log the run: {e}"))?;

    let before = last.and_then(|(_, failed)| failed);
    let fresh = doctor::newly_failed(before.as_deref(), &failed);
    if fresh.is_empty() {
        return Ok(());
    }
    let summary = format!("gantry doctor: {} failed", fresh.join(", "));
    let body = format!(
        "Each finding's fix is in {}",
        paths.doctor_report().display()
    );
    match NotifySend.post("gantry", "normal", &summary, &body) {
        // A machine without notify-send still has the report and the event.
        Ok(()) | Err(PostError::Missing) => Ok(()),
        Err(PostError::Failed(e)) => Err(format!("cannot notify: {e}")),
    }
}
