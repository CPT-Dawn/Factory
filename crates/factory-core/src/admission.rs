//! **Admission on learned needs** (ADR 0006): the factory, not skill text, decides whether a
//! claim on memory may go ahead. A claim is admitted while room less its learned need stays at
//! or above the host floor. A lead's learned need is the 90th-percentile peak of the last
//! [`NEED_WINDOW`] measured leads of its repo, [`LEAD_NEED_MB`] while there are none, and a lead
//! admitted in the last [`PROMISE_FOR`] is still owed its need: its memory may not show yet.

use std::time::Duration;

/// What a lead needs, in MB, while its repo has no measured lead: 4 GB.
pub const LEAD_NEED_MB: i64 = 4096;

/// How many of the latest measured peaks a learned need is read from.
pub const NEED_WINDOW: usize = 20;

/// How long an admitted lead stays promised at its learned need: what it will use may not be
/// out of `MemAvailable` yet.
pub const PROMISE_FOR: Duration = Duration::from_secs(5 * 60);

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

/// A lead's learned need, in MB, from the peaks of its repo's measured leads, oldest first.
pub fn lead_need_mb(peaks: &[u64]) -> i64 {
    learned_need_mb(peaks, LEAD_NEED_MB)
}

/// The leads room still owes, from how long ago each was admitted and its need in MB: how many
/// were admitted less than [`PROMISE_FOR`] ago, and their needs together. A sum past the range
/// stops at its most.
pub fn promised(leads: impl IntoIterator<Item = (Duration, i64)>) -> (u32, i64) {
    leads
        .into_iter()
        .filter(|(age, _)| *age < PROMISE_FOR)
        .fold((0, 0), |(count, mb), (_, need)| {
            (count.saturating_add(1), mb.saturating_add(need.max(0)))
        })
}

/// Whether a claim needing `need_mb` is admitted with `room_mb` of room: room less its need
/// stays at or above the host floor `floor_mb`.
pub fn admits(room_mb: i64, need_mb: i64, floor_mb: i64) -> bool {
    room_mb.saturating_sub(need_mb) >= floor_mb
}
