//! Learned needs (ADR 0006, #226): what a stack or a CI job of each class needs, from the peaks
//! their measured claims left in the ledger. A stack's peak lands with a `stack-end` once the
//! stack sweep sees it stop, a CI job's with a `ci-job-end` once the CI meter saw it run alone
//! ([`factory_core::ci_meter`]). The `lead-end`s an earlier factory logged teach nothing (ADR 0008).

use std::os::unix::fs::MetadataExt;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use factory_core::admission::Peaks;
use factory_core::ci_meter::Running;

use crate::ledger::Ledger;

/// The ledger event a stopped stack's peak lands with: `project`, `slot`, `peak_mb`.
pub const STACK_END: &str = "stack-end";

/// The ledger event a measured CI job lands with: `repo`, `class`, `job`, `held_mb`.
pub const CI_JOB_END: &str = "ci-job-end";

/// The ledger file as last read.
struct Read {
    /// Which file it was, its length and when it last changed.
    stamp: (u64, u64, Option<SystemTime>),
    /// Where its last whole line ended.
    end: u64,
    peaks: Arc<Peaks>,
}

/// The peaks the ledger holds. Once it has grown, only its new lines are read: a grant asks for
/// the peaks while it holds the lab, and the ledger runs to tens of megabytes.
pub struct Needs {
    ledger: Arc<Ledger>,
    read: Mutex<Option<Read>>,
    /// The CI job the CI meter is measuring now ([`crate::ci_meter`]).
    measuring: Mutex<Option<Running>>,
}

impl Needs {
    pub fn new(ledger: Arc<Ledger>) -> Needs {
        Needs {
            ledger,
            read: Mutex::new(None),
            measuring: Mutex::new(None),
        }
    }

    /// The CI job being measured now, as the CI meter last said.
    pub fn measuring(&self) -> Option<Running> {
        self.measuring
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Keeps which CI job the CI meter is measuring now, for `factory status`.
    pub fn set_measuring(&self, run: Option<Running>) {
        *self
            .measuring
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = run;
    }

    /// The peaks now. A ledger that can't be read gives those read before, so a claim never
    /// measured takes its default need, and says why on the daemon's log.
    pub fn peaks(&self) -> Arc<Peaks> {
        // Only a plain file is read: a ledger linked to a device (`/dev/full` never ends) or
        // made a dir holds no peaks.
        let Some(meta) = std::fs::metadata(&self.ledger.path)
            .ok()
            .filter(std::fs::Metadata::is_file)
        else {
            return Arc::default();
        };
        let stamp = (meta.ino(), meta.len(), meta.modified().ok());
        let mut read = self
            .read
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (from, before) = match read.as_ref() {
            Some(last) if last.stamp == stamp => return Arc::clone(&last.peaks),
            Some(last) if last.stamp.0 == stamp.0 && last.end <= stamp.1 => {
                (last.end, Peaks::clone(&last.peaks))
            }
            _ => (0, Peaks::default()),
        };
        let mut peaks = before.clone();
        let end = self.ledger.peaks_past(from, &mut peaks).unwrap_or_else(|e| {
            eprintln!(
                "factory: cannot read the measured peaks from {}: {e}; every claim measured past byte {from} is left out until it can: check FACTORY_STATE",
                self.ledger.path.display()
            );
            peaks = before;
            from
        });
        let peaks = Arc::new(peaks);
        *read = Some(Read {
            stamp,
            end,
            peaks: Arc::clone(&peaks),
        });
        peaks
    }
}
