//! Learned needs (ADR 0006, #226): what a stack or a CI job of each class needs, from the peaks
//! their measured claims left in the ledger. A stack's peak lands with a `stack-end` once the
//! stack sweep sees it stop, a CI job's with a `ci-job-end` once the CI meter saw it run alone
//! ([`factory_core::ci_meter`]). The `lead-end`s an earlier factory logged teach nothing (ADR 0008).

use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use factory_core::admission::Peaks;
use factory_core::ci_meter::Running;

use crate::ledger::Ledger;

/// The ledger event a stopped stack's peak lands with: `project`, `slot`, `peak_mb`.
pub const STACK_END: &str = "stack-end";

/// The ledger event a CI job's peak lands with: `repo`, `class`, `job`, `peak_mb`.
pub const CI_JOB_END: &str = "ci-job-end";

/// The ledger file as last read: its length and when it last changed.
type Stamp = (u64, Option<SystemTime>);

/// The peaks the ledger holds, read again only once it has changed: a grant asks for them
/// while it holds the lab, and the ledger grows by a line at a time.
pub struct Needs {
    ledger: Arc<Ledger>,
    read: Mutex<Option<(Stamp, Arc<Peaks>)>>,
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

    /// The peaks now. A ledger that can't be read gives none, so every claim takes its
    /// default need, and says why on the daemon's log.
    pub fn peaks(&self) -> Arc<Peaks> {
        // Only a plain file is read: a ledger linked to a device (`/dev/full` never ends) or
        // made a dir holds no peaks.
        let Some(meta) = std::fs::metadata(&self.ledger.path)
            .ok()
            .filter(std::fs::Metadata::is_file)
        else {
            return Arc::default();
        };
        let stamp = (meta.len(), meta.modified().ok());
        let mut read = self
            .read
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((at, peaks)) = read.as_ref()
            && *at == stamp
        {
            return Arc::clone(peaks);
        }
        let peaks = Arc::new(self.ledger.peaks().unwrap_or_else(|e| {
            eprintln!(
                "factory: cannot read the measured peaks from {}: {e}; every claim takes its default need until it can: check FACTORY_STATE",
                self.ledger.path.display()
            );
            Peaks::default()
        }));
        *read = Some((stamp, Arc::clone(&peaks)));
        peaks
    }
}
