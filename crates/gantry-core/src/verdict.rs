//! A trial's verdict (spec #378): what its tickets' outcomes say of the two settings, by intervals
//! that hold however often they are read.
//!
//! Each ticket gives one score whose mean is the difference between the settings: how far its
//! outcome was from what the tickets before it lead one to expect at its size, over the probability
//! it had to draw its setting. The expectation is fixed before the ticket counts and the
//! probability is the one it was drawn with, so the mean stays right while the shares move. The
//! interval around it is a normal-mixture confidence sequence, which a report may be read from
//! every day (Waudby-Smith et al., "Time-uniform central limit theory and asymptotic confidence
//! sequences").

use crate::trial::{NO_EVIDENCE, Proof};

/// How much smaller the share of good tickets may be before a setting counts as worse: the
/// 20 points of the spec.
pub const MARGIN: f64 = 0.2;

/// The fewest tickets of each setting that say anything: the intervals come from large samples.
pub const FEWEST: usize = 10;

/// How much of the chance to be wrong the quality's interval gets. The cost's gets the rest: costs
/// differ by more, and so need less.
const QUALITY_PART: f64 = 0.8;

/// How many tickets the intervals are tightest at.
const TIGHTEST: f64 = 200.0;

/// How many tickets of the widest spread the quality's spread starts with: a run of good tickets
/// alone would leave it none.
const WIDE: f64 = 5.0;

/// The most tickets a forecast looks ahead to.
const FURTHEST: usize = 5_000;

/// A ticket whose outcome is known.
#[derive(Clone, Copy, Debug)]
pub struct Case {
    /// Whether it drew the challenger.
    pub challenger: bool,
    /// The probability it had to draw the setting it drew.
    pub probability: f64,
    /// How big its change was, in any unit above 0.
    pub size: Option<f64>,
    pub good: bool,
    /// What it cost, above 0.
    pub cost: Option<f64>,
}

/// One of a trial's settings over its tickets, each weighed for its probability.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Side {
    pub tickets: usize,
    /// The share of its tickets that were good, 0 to 1.
    pub good: Option<f64>,
    /// What a ticket typically cost: the geometric mean.
    pub cost: Option<f64>,
}

/// How far the challenger is from the default, and the interval that holds it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Difference {
    pub estimate: f64,
    pub low: f64,
    pub high: f64,
}

/// How many standard errors a paired difference has to be from 0 to be clear: one-sided 95%.
const PAIRED_CLEAR: f64 = 1.645;

impl Difference {
    /// The difference in the share of `cases` two settings were right about, both having had each
    /// of them: only the default was right about `lost`, and only the other about `won`. The spread
    /// starts with one case that moved, since cases that all moved one way would leave it none.
    pub fn paired(lost: usize, won: usize, cases: usize) -> Difference {
        let (lost, won, cases) = (lost as f64, won as f64, cases as f64);
        let estimate = (won - lost) / cases;
        let squares = lost + won - cases * estimate.powi(2);
        let error = ((squares + 1.0) / (cases + 1.0) / cases).sqrt();
        Difference {
            estimate,
            low: estimate - PAIRED_CLEAR * error,
            high: estimate + PAIRED_CLEAR * error,
        }
    }

    pub fn clearly_less(&self) -> bool {
        self.high < 0.0
    }

    fn clearly_more(&self) -> bool {
        self.low > 0.0
    }

    /// The default's difference from the challenger.
    fn turned(&self) -> Difference {
        Difference {
            estimate: -self.estimate,
            low: -self.high,
            high: -self.low,
        }
    }

    /// Whether a difference in the share of good tickets rules out a loss of [`MARGIN`].
    pub fn not_clearly_worse(&self) -> bool {
        self.low > -MARGIN
    }
}

/// Which of a trial's settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Which {
    Default,
    Challenger,
}

/// What a trial says of its settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// This one costs less, and is not clearly worse than the other.
    Cheaper(Which),
    /// The challenger is.
    ClearlyWorse,
    /// The challenger is.
    ClearlyBetter,
    NotYet,
}

impl Verdict {
    /// The verdict in the spec's words.
    pub fn as_str(self) -> &'static str {
        match self {
            Verdict::Cheaper(_) => "cheaper and not clearly worse",
            Verdict::ClearlyWorse => "clearly worse",
            Verdict::ClearlyBetter => "clearly better",
            Verdict::NotYet => "not yet",
        }
    }

    /// The setting to run by it: the cheaper one, unless it is clearly worse.
    pub fn recommends(self) -> Option<Which> {
        match self {
            Verdict::Cheaper(which) => Some(which),
            Verdict::ClearlyWorse => Some(Which::Default),
            Verdict::ClearlyBetter => Some(Which::Challenger),
            Verdict::NotYet => None,
        }
    }
}

/// What the tickets of a trial say.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Judged {
    pub default: Side,
    pub challenger: Side,
    /// In the share of good tickets, at equal size. None under [`FEWEST`] tickets a setting.
    pub quality: Option<Difference>,
    /// In what a ticket costs, at equal size, as a part of the default's: -0.3 is 30% less. None
    /// under [`FEWEST`] tickets a setting with a known cost.
    pub cost: Option<Difference>,
    pub verdict: Verdict,
    /// About how many more tickets the verdict takes if they go on as they went. None when it
    /// is reached, or further off than a forecast looks.
    pub needed: Option<usize>,
    /// The chance that the challenger has the more good tickets, which [`crate::trial::Trial::draw`]
    /// takes.
    pub better: f64,
}

/// What `cases`, in the order they were drawn, say at the certainty `proof` asks for.
pub fn judge(cases: &[Case], proof: Proof) -> Judged {
    let wrong = 1.0 - proof.share();
    let (wrong_quality, wrong_cost) = (wrong * QUALITY_PART, wrong * (1.0 - QUALITY_PART));
    let good = |case: &Case| Some(f64::from(u8::from(case.good)));
    let ln_cost = |case: &Case| case.cost.filter(|cost| *cost > 0.0).map(f64::ln);
    let quality_scores = Scores::of(cases, good, WIDE);
    let cost_scores = Scores::of(cases, ln_cost, 0.0);
    let quality = quality_scores.map(|scores| scores.interval(wrong_quality));
    let ln_ratio = cost_scores.map(|scores| scores.interval(wrong_cost));
    let verdict = verdict(quality, ln_ratio);
    Judged {
        default: side(cases, false, good, ln_cost),
        challenger: side(cases, true, good, ln_cost),
        quality,
        cost: ln_ratio.map(|d| Difference {
            estimate: d.estimate.exp_m1(),
            low: d.low.exp_m1(),
            high: d.high.exp_m1(),
        }),
        verdict,
        needed: (verdict == Verdict::NotYet)
            .then(|| {
                let quality = quality_scores.unwrap_or(Scores {
                    count: cases.len(),
                    mean: 0.0,
                    spread: 1.0,
                });
                needed(cases.len(), quality, cost_scores, wrong_quality, wrong_cost)
            })
            .flatten(),
        better: quality_scores.map_or(NO_EVIDENCE, |scores| normal(scores.mean / scores.error())),
    }
}

fn verdict(quality: Option<Difference>, ln_ratio: Option<Difference>) -> Verdict {
    let Some(quality) = quality else {
        return Verdict::NotYet;
    };
    if quality.clearly_less() {
        return Verdict::ClearlyWorse;
    }
    if quality.clearly_more() {
        return Verdict::ClearlyBetter;
    }
    match ln_ratio {
        Some(cost) if cost.clearly_less() && quality.not_clearly_worse() => {
            Verdict::Cheaper(Which::Challenger)
        }
        Some(cost) if cost.clearly_more() && quality.turned().not_clearly_worse() => {
            Verdict::Cheaper(Which::Default)
        }
        _ => Verdict::NotYet,
    }
}

/// How many tickets after the first `now` bring a verdict when the means and the spreads stay as
/// they are.
fn needed(
    now: usize,
    quality: Scores,
    cost: Option<Scores>,
    wrong_quality: f64,
    wrong_cost: f64,
) -> Option<usize> {
    // Tickets without a known cost go on being as many as they were.
    let costed = cost.map_or(0.0, |cost| cost.count as f64 / now as f64);
    let reached = |more: usize| {
        let all = now + more;
        let then = Scores {
            count: all,
            ..quality
        };
        // Before any cost is known, the challenger is taken for the cheaper one.
        let ln_ratio = cost.map_or(CHEAPER, |cost| {
            let count = (costed * all as f64) as usize;
            Scores { count, ..cost }.interval(wrong_cost)
        });
        all >= 2 * FEWEST
            && verdict(Some(then.interval(wrong_quality)), Some(ln_ratio)) != Verdict::NotYet
    };
    if !reached(FURTHEST) {
        return None;
    }
    // The intervals only shrink, so a verdict once reached stays.
    let (mut short, mut enough) = (0, FURTHEST);
    while enough - short > 1 {
        let middle = usize::midpoint(short, enough);
        if reached(middle) {
            enough = middle;
        } else {
            short = middle;
        }
    }
    Some(enough)
}

/// A cost that is clearly the challenger's to win.
const CHEAPER: Difference = Difference {
    estimate: -1.0,
    low: -1.0,
    high: -1.0,
};

/// The tickets' scores for one outcome: how many, their mean, and their variance.
#[derive(Clone, Copy, Debug)]
struct Scores {
    count: usize,
    mean: f64,
    spread: f64,
}

impl Scores {
    /// The scores of the cases that have an `outcome`, their variance started off with `wide`
    /// scores of variance 1, the most a yes or no has at even shares. None under [`FEWEST`] cases
    /// a setting.
    fn of(cases: &[Case], outcome: impl Fn(&Case) -> Option<f64>, wide: f64) -> Option<Scores> {
        let mut before = Expected::default();
        let mut scores = Vec::with_capacity(cases.len());
        let mut challenged = 0;
        for case in cases {
            let Some(y) = outcome(case) else {
                continue;
            };
            let x = case.size.filter(|size| *size > 0.0).map(f64::ln);
            // The first has nothing to be compared with.
            if before.count > 0.0 {
                let score = (y - before.at(x)) / case.probability;
                scores.push(if case.challenger { score } else { -score });
            }
            challenged += usize::from(case.challenger);
            before.add(x, y);
        }
        let known = before.count as usize;
        if challenged < FEWEST || known - challenged < FEWEST {
            return None;
        }
        let count = scores.len() as f64;
        let mean = scores.iter().sum::<f64>() / count;
        let squares: f64 = scores.iter().map(|score| (score - mean).powi(2)).sum();
        Some(Scores {
            count: scores.len(),
            mean,
            spread: (squares + wide) / (count + wide),
        })
    }

    /// The standard error of the mean.
    fn error(&self) -> f64 {
        (self.spread / self.count as f64).sqrt()
    }

    /// The interval that holds the true mean at every reading, but for a chance of `wrong`.
    fn interval(&self, wrong: f64) -> Difference {
        let count = self.count as f64;
        let odds = -2.0 * wrong.ln();
        let mixed = count * (odds + (odds + 1.0).ln()) / TIGHTEST;
        let factor = 2.0 * (mixed + 1.0) / mixed * ((mixed + 1.0).sqrt() / wrong).ln();
        let radius = self.error() * factor.sqrt();
        Difference {
            estimate: self.mean,
            low: self.mean - radius,
            high: self.mean + radius,
        }
    }
}

/// What the cases so far lead one to expect of the next: their mean outcome, moved along the line
/// that fits the outcomes to the sizes.
#[derive(Default)]
struct Expected {
    count: f64,
    /// How many of them have a size.
    sized: f64,
    x: f64,
    y: f64,
    xx: f64,
    xy: f64,
}

impl Expected {
    fn at(&self, x: Option<f64>) -> f64 {
        // A line through fewer points says more about chance than about size.
        let fits = self.sized >= FEWEST as f64 && self.xx > 0.0;
        match x {
            Some(x) if fits => self.y + self.xy / self.xx * (x - self.x),
            _ => self.y,
        }
    }

    fn add(&mut self, x: Option<f64>, y: f64) {
        self.count += 1.0;
        self.y += (y - self.y) / self.count;
        if let Some(x) = x {
            self.sized += 1.0;
            let off = x - self.x;
            self.x += off / self.sized;
            self.xx += off * (x - self.x);
            self.xy += off * (y - self.y);
        }
    }
}

fn side(
    cases: &[Case],
    challenger: bool,
    good: impl Fn(&Case) -> Option<f64>,
    ln_cost: impl Fn(&Case) -> Option<f64>,
) -> Side {
    let own = || cases.iter().filter(move |c| c.challenger == challenger);
    let mean = |outcome: &dyn Fn(&Case) -> Option<f64>| {
        let (mut sum, mut weight) = (0.0, 0.0);
        for (case, y) in own().filter_map(|case| Some((case, outcome(case)?))) {
            sum += y / case.probability;
            weight += 1.0 / case.probability;
        }
        (weight > 0.0).then_some(sum / weight)
    };
    Side {
        tickets: own().count(),
        good: mean(&good),
        cost: mean(&ln_cost).map(f64::exp),
    }
}

/// The share of a standard normal below `z` (Abramowitz and Stegun, 26.2.17).
fn normal(z: f64) -> f64 {
    let t = 1.0 / (1.0 + 0.231_641_9 * z.abs());
    let terms = [
        0.319_381_530,
        -0.356_563_782,
        1.781_477_937,
        -1.821_255_978,
        1.330_274_429,
    ];
    let sum = terms.iter().rev().fold(0.0, |sum, term| (sum + term) * t);
    let above = (-z * z / 2.0).exp() / std::f64::consts::TAU.sqrt() * sum;
    if z < 0.0 { above } else { 1.0 - above }
}
