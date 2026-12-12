//! **Admission on learned needs** (ADR 0006): the factory, not skill text, decides whether a
//! claim on memory, a stack or a CI job, may go ahead. A claim is admitted while room less its
//! learned need stays at or above the host floor. A learned need is the 90th-percentile peak of
//! the last [`NEED_WINDOW`] measured claims like it.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::fleet::JobClass;

/// How many of the latest measured peaks a learned need is read from.
pub const NEED_WINDOW: usize = 20;

/// The learned need of a claim, in MB: the 90th percentile (nearest rank) of the last
/// [`NEED_WINDOW`] of `peaks`, oldest first, or `default_mb` when there are none. A peak past
/// the range of an MB count is the most it can say.
pub fn learned_need_mb(peaks: &[u64], default_mb: i64) -> i64 {
    let recent = &peaks[peaks.len().saturating_sub(NEED_WINDOW)..];
    let mut sorted = recent.to_vec();
    sorted.sort_unstable();
    // Nearest rank: the smallest peak at or above 90% of them, the ceiling of 0.9 n.
    let rank = (sorted.len() * 9).div_ceil(10);
    match rank.checked_sub(1).and_then(|at| sorted.get(at)) {
        Some(peak) => i64::try_from(*peak).unwrap_or(i64::MAX),
        None => default_mb,
    }
}

/// Whether a claim needing `need_mb` is admitted with `room_mb` of room: room less its need
/// stays at or above the host floor `floor_mb`.
pub fn admits(room_mb: i64, need_mb: i64, floor_mb: i64) -> bool {
    room_mb.saturating_sub(need_mb) >= floor_mb
}

/// The peaks, in MB, the measured claims left, oldest first, by kind and repo: what a learned
/// need is read from. A stack's are kept by the project its `devlab.json` names, a CI job's by
/// its GitHub `owner/name` and class.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Peaks {
    pub stacks: BTreeMap<String, Vec<u64>>,
    pub ci: BTreeMap<(String, JobClass), Vec<u64>>,
}

impl Peaks {
    /// The learned need of a stack of `project`, in MB: `stack_ram_mb` (the machine config's
    /// `stackRamMB`) until one is measured.
    pub fn stack_need_mb(&self, project: &str, stack_ram_mb: i64) -> i64 {
        learned_need_mb(
            self.stacks.get(project).map_or(&[][..], Vec::as_slice),
            stack_ram_mb,
        )
    }

    /// The learned need of a CI job of `repo` and `class`, in MB: the class's booking until one
    /// is measured.
    pub fn ci_need_mb(&self, repo: &str, class: JobClass) -> i64 {
        learned_need_mb(
            self.ci
                .get(&(repo.to_owned(), class))
                .map_or(&[][..], Vec::as_slice),
            class.booking_mb(),
        )
    }

    /// Every learned need these peaks give, with the defaults the rest take and the host floor
    /// `floor_mb`: what `factory status --json` shows.
    pub fn learned(&self, floor_mb: i64, stack_ram_mb: i64) -> LearnedNeeds {
        let need =
            |kind: &str, of: &str, class: Option<JobClass>, peaks: &[u64], default: i64| Need {
                kind: kind.to_owned(),
                of: of.to_owned(),
                class: class.map(|c| c.word().to_owned()),
                need_mb: learned_need_mb(peaks, default),
                measured: peaks.len().min(NEED_WINDOW),
            };
        let stacks = self
            .stacks
            .iter()
            .map(|(project, peaks)| need("stack", project, None, peaks, stack_ram_mb));
        let ci = self.ci.iter().map(|((repo, class), peaks)| {
            need("ci", repo, Some(*class), peaks, class.booking_mb())
        });
        LearnedNeeds {
            floor_mb,
            defaults: NeedDefaults {
                stack_mb: stack_ram_mb,
                ci: JobClass::ALL
                    .into_iter()
                    .map(|class| (class.word().to_owned(), class.booking_mb()))
                    .collect(),
            },
            needs: stacks.chain(ci).collect(),
            measuring: None,
        }
    }
}

/// The learned needs of every kind of claim, and the host floor they are admitted against.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LearnedNeeds {
    pub floor_mb: i64,
    /// What a claim of each kind needs while none like it was measured.
    pub defaults: NeedDefaults,
    /// One per kind and repo (and class, for CI) with a measured claim.
    pub needs: Vec<Need>,
    /// The CI job being measured now: one running alone on the owner's runners since it began.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measuring: Option<crate::ci_meter::Running>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NeedDefaults {
    pub stack_mb: i64,
    /// By CI job class: `kvm`, `web`, `small`.
    pub ci: BTreeMap<String, i64>,
}

/// One learned need.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Need {
    /// `stack` or `ci`.
    pub kind: String,
    /// The repo, or for a stack its project.
    pub of: String,
    /// A CI job's class.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    pub need_mb: i64,
    /// How many measured claims it was learned from, at most [`NEED_WINDOW`].
    pub measured: usize,
}
