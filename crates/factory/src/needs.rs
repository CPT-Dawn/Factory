//! Learned needs (ADR 0006, #226): what a stack, a CI job or a `devlab job` needs, from the peaks
//! their measured claims left in the ledger. A stack's peak lands with a `stack-end` once the stack
//! sweep sees it stop, a CI job's with a `ci-job-end`, which the CI runner logs as the job's
//! container exits, and a `devlab job`'s with a `job-end` once its last process is gone (ADR 0009).
//! The `lead-end`s an earlier factory logged teach nothing (ADR 0008).

use std::os::unix::fs::MetadataExt;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use factory_core::admission::Peaks;

use crate::ledger::Ledger;
use crate::lock;

/// The ledger event a stopped stack's peak lands with: `project`, `slot`, `peak_mb`.
pub const STACK_END: &str = "stack-end";

/// The ledger event a measured CI job lands with: `repo` (GitHub `owner/name`), `job` (its name on
/// GitHub) and `held_mb`, the most anonymous and shared memory it held.
pub const CI_JOB_END: &str = "ci-job-end";

/// The ledger event a `devlab job` ends with: `repo` (its folder's name), `job` and `held_mb`, the
/// most anonymous and shared memory its processes were seen to hold.
pub const JOB_END: &str = "job-end";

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
    last: Mutex<Last>,
}

#[derive(Default)]
struct Last {
    read: Option<Read>,
    /// Why the ledger can't be read, as the daemon's log last said it; none once it can.
    failure: Option<String>,
}

impl Needs {
    pub fn new(ledger: Arc<Ledger>) -> Needs {
        Needs {
            ledger,
            last: Mutex::default(),
        }
    }

    /// The peaks now. A ledger that can't be read gives those read before, so a claim never
    /// measured takes its default need, and says why on the daemon's log, once per reason. Each
    /// call tries it again until it can.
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
        let mut last = lock(&self.last);
        let (from, before) = match last.read.as_ref() {
            Some(read) if read.stamp == stamp => return Arc::clone(&read.peaks),
            Some(read) if read.stamp.0 == stamp.0 && read.end <= stamp.1 => {
                (read.end, Peaks::clone(&read.peaks))
            }
            _ => (0, Peaks::default()),
        };
        let mut peaks = before.clone();
        let end = match self.ledger.peaks_past(from, &mut peaks) {
            Ok(end) => end,
            Err(e) => {
                let why = format!(
                    "cannot read the measured peaks from {}: {e}; every claim measured past byte {from} is left out until it can: check FACTORY_STATE",
                    self.ledger.path.display()
                );
                if last.failure.as_ref() != Some(&why) {
                    eprintln!("factory: {why}");
                    last.failure = Some(why);
                }
                return Arc::new(before);
            }
        };
        let peaks = Arc::new(peaks);
        *last = Last {
            read: Some(Read {
                stamp,
                end,
                peaks: Arc::clone(&peaks),
            }),
            failure: None,
        };
        peaks
    }
}
