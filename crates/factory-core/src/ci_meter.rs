//! Measuring what a CI job class needs (#226, ADR 0006): the CI slice holds every job the
//! owner's runners run, so a job's peak is read from it only while that job runs alone there.
//! The slice's `memory.peak` never goes down: when it rose past what it was as the job began, the
//! job set the new high and that is its peak. Otherwise the job stayed under an older high, and
//! the most `memory.current` showed while it ran is its peak. A job seen beside another, or
//! already running at the meter's first look, is not measured.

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

/// The CI slice's memory at one look, in MB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slice {
    pub current_mb: u64,
    /// The most it has held; none when the kernel doesn't keep it.
    pub peak_mb: Option<u64>,
}

/// A job that ran alone, and the peak it was measured at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Measured {
    pub repo: String,
    pub job: u64,
    pub class: JobClass,
    pub peak_mb: u64,
}

#[derive(Clone, Debug)]
struct Solo {
    run: Running,
    began_peak_mb: Option<u64>,
    last_peak_mb: Option<u64>,
    most_mb: u64,
}

impl Solo {
    fn measured(self) -> Option<Measured> {
        let peak_mb = match (self.began_peak_mb, self.last_peak_mb) {
            (Some(began), Some(last)) if last > began => last,
            _ => self.most_mb,
        };
        (peak_mb > 0).then_some(Measured {
            repo: self.run.repo,
            job: self.run.job,
            class: self.run.class,
            peak_mb,
        })
    }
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

    /// One look: the jobs running now on the owner's runners, and the CI slice's memory (none
    /// when it can't be read; read it while a job runs or is being measured). The job that ran alone and has just ended, with its peak.
    pub fn look(&mut self, running: &[Running], slice: Option<Slice>) -> Option<Measured> {
        let ids: BTreeSet<u64> = running.iter().map(|r| r.job).collect();
        self.crowded.retain(|id| ids.contains(id));
        if !self.looked || running.len() > 1 {
            self.crowded.extend(ids.iter().copied());
        }
        self.looked = true;
        let mut ended = None;
        if let Some(solo) = self.solo.take() {
            if !ids.contains(&solo.run.job) {
                // The slice's high now still holds what the job reached after the last look it
                // ran at, unless another job runs since and may have set it.
                let last_peak_mb = match slice {
                    Some(slice) if running.is_empty() => slice.peak_mb.or(solo.last_peak_mb),
                    _ => solo.last_peak_mb,
                };
                ended = Solo {
                    last_peak_mb,
                    ..solo
                }
                .measured();
            } else if !self.crowded.contains(&solo.run.job) {
                self.solo = Some(match slice {
                    Some(slice) => Solo {
                        last_peak_mb: slice.peak_mb.or(solo.last_peak_mb),
                        most_mb: solo.most_mb.max(slice.current_mb),
                        ..solo
                    },
                    None => solo,
                });
            }
        }
        if self.solo.is_none()
            && let ([run], Some(slice)) = (running, slice)
            && !self.crowded.contains(&run.job)
        {
            self.solo = Some(Solo {
                run: run.clone(),
                began_peak_mb: slice.peak_mb,
                last_peak_mb: slice.peak_mb,
                most_mb: slice.current_mb,
            });
        }
        ended
    }
}
