//! What tokens cost as a share of their plan's week. Vendors count tokens differently and a plan
//! names no token price, so each model's weight is fitted to the plan's own weekly readings: how
//! far the week moved between two readings, against what the sessions between them spent.
//!
//! Within a model the four kinds of token keep their list-price ratios, and one scale a model is
//! fitted. On five weeks of Claude readings that was off by 9% of the held-out readings where
//! one scale for all models was off by 27%, and a scale per kind as well did no better.

use crate::history::HistoryRow;
use crate::usage::WindowKind;

use super::prices::{Harness, Usage};

const HOUR_MS: i64 = 3_600_000;

/// How far apart two readings are compared: readings are whole percents, so a short stretch says
/// more about the rounding than about the tokens.
const STRETCH_MS: i64 = 12 * HOUR_MS;

/// The fewest stretches a scale per model is fitted from.
pub const FEWEST: usize = 10;

/// How many parts the held-out error splits the stretches into, each predicted from the others.
const FOLDS: usize = 5;

/// How hard a model's scale is pulled to the harness's common one, against a stretch of average
/// spending: a model with little use keeps the common scale. On those five weeks the held-out
/// error moved by less than a point from here to 1.
const PULL: f64 = 0.01;

/// What one session spent, spread evenly from its start to its end, in unix milliseconds.
#[derive(Clone, Debug)]
pub struct Spend {
    pub from: i64,
    pub to: i64,
    pub usage: Vec<Usage>,
}

impl Spend {
    /// How much of it fell from `from` up to `to`, 0 to 1.
    fn within(&self, from: i64, to: i64) -> f64 {
        if self.to <= self.from {
            return if (from..to).contains(&self.from) {
                1.0
            } else {
                0.0
            };
        }
        let overlap = self.to.min(to) - self.from.max(from);
        overlap.max(0) as f64 / (self.to - self.from) as f64
    }
}

/// How far the predicted share was from the reading, on stretches left out of the fit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeldOut {
    /// The mean miss, in points of the week.
    pub points: f64,
    /// All misses against all that was read, 0.1 for 10%.
    pub ratio: f64,
}

/// A harness's tokens weighed into a share of its plan's week.
#[derive(Clone, Debug)]
pub struct UsageModel {
    harness: Harness,
    /// Per entry of the harness's prices, the percent of a week a list-price dollar takes; none
    /// before the first stretch.
    scales: Option<Vec<f64>>,
    /// The stretches between readings it was made from.
    pub readings: usize,
    /// None with fewer than [`FEWEST`] stretches: the scale is then one for all models, so they
    /// weigh as their list prices do.
    pub held_out: Option<HeldOut>,
}

/// One stretch between two readings of a week.
struct Stretch {
    /// What was spent in it on each entry of the prices, in list-price dollars.
    dollars: Vec<f64>,
    /// How far the week moved, in percent.
    percent: f64,
}

impl UsageModel {
    /// The model of `harness` from its weekly readings in `history`, oldest first, and all its
    /// sessions' `spends`. A stretch nothing was spent in says nothing and is left out.
    pub fn fit(harness: &Harness, history: &[HistoryRow], spends: &[Spend]) -> UsageModel {
        let stretches: Vec<Stretch> = stretches(harness, history)
            .into_iter()
            .map(|(from, to, percent)| {
                let mut dollars = vec![0.0; harness.prices.len()];
                for spend in spends {
                    let part = spend.within(from, to);
                    if part > 0.0 {
                        for u in &spend.usage {
                            let (at, _) = harness.entry(&u.model);
                            dollars[at] += part * harness.prices[at].cost(u);
                        }
                    }
                }
                Stretch { dollars, percent }
            })
            .filter(|s| s.dollars.iter().sum::<f64>() > 0.0)
            .collect();
        let all: Vec<&Stretch> = stretches.iter().collect();
        let enough = all.len() >= FEWEST;
        let scales = if enough {
            Some(scale_per_model(&all))
        } else {
            common_scale(&all).map(|scale| vec![scale; harness.prices.len()])
        };
        UsageModel {
            harness: *harness,
            scales,
            readings: all.len(),
            held_out: enough.then(|| held_out(&all)),
        }
    }

    /// The percent of a week a list-price dollar takes on the entry `at` of the harness's prices.
    pub(super) fn scale(&self, at: usize) -> Option<f64> {
        self.scales.as_ref().map(|scales| scales[at])
    }

    /// The percent of the plan's week `usage` takes; none before the first reading that can
    /// place it.
    pub fn percent(&self, usage: &[Usage]) -> Option<f64> {
        let scales = self.scales.as_ref()?;
        Some(
            usage
                .iter()
                .map(|u| {
                    let (at, _) = self.harness.entry(&u.model);
                    scales[at] * self.harness.prices[at].cost(u)
                })
                .sum(),
        )
    }
}

/// The stretches of `harness`'s weeks: when each began and ended, and how far the week moved.
/// One ends at the first reading [`STRETCH_MS`] after it began, and none runs across a reset.
/// All are of one quota group, as each group has a week of its own.
fn stretches(harness: &Harness, history: &[HistoryRow]) -> Vec<(i64, i64, f64)> {
    let mut found = Vec::new();
    let mut began: Option<&HistoryRow> = None;
    let weekly = || {
        history
            .iter()
            .filter(|r| r.harness == harness.name && r.window == WindowKind::Weekly)
            .filter(|r| r.used_percent.is_finite())
    };
    // The keeper keeps a row for each of agy's quota groups, Claude's too, and once kept one for
    // every group agy listed. The latest row of a group the harness's models draw on names the
    // plan's own.
    let Some(plan) = weekly().rfind(|r| r.group.as_deref().is_none_or(|g| harness.sells(g))) else {
        return found;
    };
    for row in weekly().filter(|r| r.group == plan.group) {
        // The reset a harness names moves by seconds from one reading to the next.
        let same_week = began.filter(|b| {
            (b.resets - row.resets).abs() < HOUR_MS && row.used_percent >= b.used_percent
        });
        match same_week {
            None => began = Some(row),
            Some(b) if row.seen - b.seen >= STRETCH_MS => {
                found.push((b.seen, row.seen, row.used_percent - b.used_percent));
                began = Some(row);
            }
            Some(_) => {}
        }
    }
    found
}

/// The one scale that fits `stretches` best, by least squares.
fn common_scale(stretches: &[&Stretch]) -> Option<f64> {
    let (mut moved, mut square) = (0.0, 0.0);
    for s in stretches {
        let dollars: f64 = s.dollars.iter().sum();
        moved += dollars * s.percent;
        square += dollars * dollars;
    }
    (square > 0.0).then_some(moved / square)
}

/// A scale per model, by least squares pulled to the common scale and never below 0: each in
/// turn is set to its best with the others held, until they stand still.
fn scale_per_model(stretches: &[&Stretch]) -> Vec<f64> {
    let models = stretches.first().map_or(0, |s| s.dollars.len());
    let common = common_scale(stretches).unwrap_or(0.0);
    let square: f64 = stretches
        .iter()
        .map(|s| s.dollars.iter().sum::<f64>().powi(2))
        .sum();
    let pull = PULL * square / stretches.len().max(1) as f64;
    let mut scales = vec![common; models];
    for _ in 0..500 {
        let mut moved: f64 = 0.0;
        for at in 0..models {
            let (mut top, mut bottom) = (pull * common, pull);
            for s in stretches {
                let others = predicted(s, &scales) - s.dollars[at] * scales[at];
                top += s.dollars[at] * (s.percent - others);
                bottom += s.dollars[at] * s.dollars[at];
            }
            let best = (top / bottom).max(0.0);
            moved = moved.max((best - scales[at]).abs());
            scales[at] = best;
        }
        if moved <= common * 1e-9 {
            break;
        }
    }
    scales
}

fn predicted(stretch: &Stretch, scales: &[f64]) -> f64 {
    stretch.dollars.iter().zip(scales).map(|(d, s)| d * s).sum()
}

/// Each stretch predicted by the scales of a fit that left it out.
fn held_out(stretches: &[&Stretch]) -> HeldOut {
    let (mut missed, mut read) = (0.0, 0.0);
    for fold in 0..FOLDS {
        let fitted_on: Vec<&Stretch> = stretches
            .iter()
            .enumerate()
            .filter(|(i, _)| i % FOLDS != fold)
            .map(|(_, s)| *s)
            .collect();
        let scales = scale_per_model(&fitted_on);
        for s in stretches.iter().skip(fold).step_by(FOLDS) {
            missed += (predicted(s, &scales) - s.percent).abs();
            read += s.percent;
        }
    }
    HeldOut {
        points: missed / stretches.len() as f64,
        ratio: if read > 0.0 { missed / read } else { 0.0 },
    }
}
