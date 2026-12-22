//! Measuring what a CI job class needs (#226, ADR 0006): the CI slice holds every job the
//! owner's runners run on this PC, so a job's need is read from it only while that job runs alone
//! there: the most the slice held then of what it can't give back
//! ([`crate::lab::memory::held_mb`]). A job seen beside another, or already running at the
//! meter's first look, is not measured.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::fleet::JobClass;

/// A job running on the owner's runners.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Running {
    /// `owner/name`.
    pub repo: String,
    pub job: u64,
    pub class: JobClass,
}

/// A job that ran alone, and the most it was seen to hold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Measured {
    pub repo: String,
    pub job: u64,
    pub class: JobClass,
    pub held_mb: i64,
}

#[derive(Clone, Debug)]
struct Solo {
    run: Running,
    most_mb: i64,
}

/// Follows the jobs running on the owner's runners, look by look.
#[derive(Clone, Debug, Default)]
pub struct CiMeter {
    looked: bool,
    /// The jobs still running that were seen beside another, or at the first look.
    crowded: BTreeSet<u64>,
    solo: Option<Solo>,
}

impl CiMeter {
    /// The job being measured now: one running alone since it began.
    pub fn measuring(&self) -> Option<&Running> {
        self.solo.as_ref().map(|solo| &solo.run)
    }

    /// One look: the jobs running now on this PC's runners, and what the CI slice holds, in MB
    /// (none when it can't be read; read it while a job runs or is being measured). The job that
    /// ran alone and has just ended, with the most it held.
    pub fn look(&mut self, running: &[Running], held_mb: Option<i64>) -> Option<Measured> {
        let ids: BTreeSet<u64> = running.iter().map(|r| r.job).collect();
        self.crowded.retain(|id| ids.contains(id));
        if !self.looked || running.len() > 1 {
            self.crowded.extend(ids.iter().copied());
        }
        self.looked = true;
        let mut ended = None;
        if let Some(solo) = self.solo.take() {
            // GitHub says late that a job ended, so what the slice holds as it does is still the
            // job's, unless another runs since.
            let most_mb = match held_mb {
                Some(held) if ids.contains(&solo.run.job) || running.is_empty() => {
                    solo.most_mb.max(held)
                }
                _ => solo.most_mb,
            };
            if !ids.contains(&solo.run.job) {
                ended = (most_mb > 0).then_some(Measured {
                    repo: solo.run.repo,
                    job: solo.run.job,
                    class: solo.run.class,
                    held_mb: most_mb,
                });
            } else if !self.crowded.contains(&solo.run.job) {
                self.solo = Some(Solo { most_mb, ..solo });
            }
        }
        if self.solo.is_none()
            && let ([run], Some(held)) = (running, held_mb)
            && !self.crowded.contains(&run.job)
        {
            self.solo = Some(Solo {
                run: run.clone(),
                most_mb: held,
            });
        }
        ended
    }
}
