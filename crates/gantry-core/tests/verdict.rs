//! Trials' verdicts (spec #378, "Verdict"): simulated trials whose truth is known, read every day,
//! and small ones worked out by hand.

use gantry_core::tier::Tier;
use gantry_core::trial::{LowestShare, NO_EVIDENCE, Proof, Role, Setting, Trial};
use gantry_core::verdict::{Case, Judged, Verdict, Which, judge};

/// SplitMix64: the same trials on every run.
struct Dice(u64);

impl Dice {
    /// From 0 up to 1.
    fn roll(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) >> 11) as f64 / 2_f64.powi(53)
    }

    fn normal(&mut self) -> f64 {
        let (a, b) = (1.0 - self.roll(), self.roll());
        (-2.0 * a.ln()).sqrt() * (std::f64::consts::TAU * b).cos()
    }
}

/// What is true of a simulated trial's settings.
#[derive(Clone, Copy)]
struct Truth {
    /// The share of good tickets, the default's and the challenger's.
    good: [f64; 2],
    /// What the challenger costs, as a multiple of the default.
    cost: f64,
}

const DAYS: usize = 60;

fn trial() -> Trial {
    let setting = |text| Setting::parse(text).unwrap_or_else(|why| panic!("{why}"));
    Trial::new(
        Role::Builder,
        Tier::Standard,
        setting("claude:opus:medium"),
        setting("claude:sonnet:high"),
        LowestShare::default(),
    )
    .unwrap_or_else(|why| panic!("{why}"))
}

/// A trial of `a_day` tickets a day whose share moves with each day's reading: the first reading
/// with a verdict, and the tickets it had. Bigger tickets go wrong more often and cost more.
fn first_verdict(
    truth: Truth,
    days: usize,
    a_day: usize,
    dice: &mut Dice,
) -> Option<(Judged, usize)> {
    let trial = trial();
    let (mut cases, mut better) = (Vec::new(), NO_EVIDENCE);
    for _ in 0..days {
        let share = trial.share(better);
        for _ in 0..a_day {
            let challenger = dice.roll() < share;
            let size = dice.normal();
            let good = truth.good[usize::from(challenger)] - 0.1 * size.clamp(-2.0, 2.0);
            let more = if challenger { truth.cost } else { 1.0 };
            cases.push(Case {
                challenger,
                probability: if challenger { share } else { 1.0 - share },
                size: Some(size.exp()),
                good: dice.roll() < good,
                cost: Some(more * (0.5 * size + 0.6 * dice.normal()).exp()),
            });
        }
        let judged = judge(&cases, trial.proof);
        if judged.verdict != Verdict::NotYet {
            return Some((judged, cases.len()));
        }
        better = judged.better;
    }
    None
}

#[test]
fn sixty_daily_readings_call_equal_settings_different_in_at_most_5_percent_of_trials() {
    const TRIALS: usize = 1000;
    for (good, a_day) in [(0.5, 5), (0.3, 5), (0.75, 2), (0.5, 20)] {
        let mut dice = Dice(378);
        let truth = Truth {
            good: [good; 2],
            cost: 1.0,
        };
        let called = (0..TRIALS)
            .filter(|_| first_verdict(truth, DAYS, a_day, &mut dice).is_some())
            .count();
        println!("{called} of {TRIALS} false calls: {good} good, {a_day} a day");
        assert!(
            called * 20 <= TRIALS,
            "{called} of {TRIALS} at {good}, {a_day} a day"
        );
    }
}

/// How many tickets half and nine tenths of 200 trials take to a verdict, each of them `right`.
#[track_caller]
fn takes(good: [f64; 2], cost: f64, right: Verdict) -> [usize; 2] {
    let mut dice = Dice(385);
    let mut took: Vec<usize> = (0..200)
        .map(|_| {
            let found = first_verdict(Truth { good, cost }, 300, 5, &mut dice);
            match found {
                Some((judged, tickets)) if judged.verdict == right => tickets,
                _ => usize::MAX,
            }
        })
        .collect();
    took.sort_unstable();
    println!(
        "{good:?} good at {cost} of the cost: {} tickets, {} in 9 of 10 trials",
        took[100], took[180]
    );
    [took[100], took[180]]
}

#[test]
fn a_20_point_difference_takes_about_300_tickets() {
    for (good, right) in [
        ([0.6, 0.4], Verdict::ClearlyWorse),
        ([0.4, 0.6], Verdict::ClearlyBetter),
    ] {
        let [half, most] = takes(good, 1.0, right);
        assert!((200..=350).contains(&half), "{half}");
        assert!(most <= 750, "{most}");
    }
}

#[test]
fn a_cheaper_setting_that_is_as_good_is_told_from_the_other_in_about_300_tickets() {
    let [half, most] = takes([0.5, 0.5], 0.6, Verdict::Cheaper(Which::Challenger));
    assert!(half <= 350 && most <= 750, "{half}, {most}");
}

/// `tickets` that take turns at even odds, every one of size 1 and good but for each `bad`th of
/// the challenger's and each 4th of the default's, and cost 2 and the default's 1.
fn turns(tickets: usize, bad: usize) -> Vec<Case> {
    (0..tickets)
        .map(|n| {
            let challenger = n % 2 == 0;
            let every = if challenger { bad } else { 4 };
            Case {
                challenger,
                probability: 0.5,
                size: Some(1.0),
                good: (n / 2) % every != 0,
                cost: Some(if challenger { 2.0 } else { 1.0 } * (1.0 + (n % 7) as f64 / 10.0)),
            }
        })
        .collect()
}

#[test]
fn the_dearer_setting_that_is_no_better_leaves_the_cheaper_default_recommended() {
    let judged = judge(&turns(600, 4), Proof::of(Tier::Standard));

    assert_eq!(judged.verdict, Verdict::Cheaper(Which::Default));
    assert_eq!(judged.verdict.as_str(), "cheaper and not clearly worse");
    assert_eq!(judged.verdict.recommends(), Some(Which::Default));
    assert_eq!(judged.needed, None);
    assert_eq!(
        (judged.default.tickets, judged.challenger.tickets),
        (300, 300)
    );
    let good = judged.challenger.good.unwrap();
    assert!((good - 0.75).abs() < 1e-9, "{good}");
    let cost = judged.cost.unwrap();
    assert!(
        cost.low < 1.0 && 1.0 < cost.high && cost.low > 0.8,
        "{cost:?}"
    );
}

#[test]
fn a_hard_tier_asks_for_more_tickets_before_it_says_the_same() {
    let first = |proof| {
        (20..2000)
            .step_by(4)
            .find(|n| judge(&turns(*n, 2), proof).verdict == Verdict::ClearlyWorse)
            .unwrap()
    };

    let (standard, hard) = (
        first(Proof::of(Tier::Standard)),
        first(Proof::of(Tier::Hard)),
    );

    assert!(hard > standard + 20, "{standard} and {hard}");
}

#[test]
fn too_few_tickets_of_one_setting_say_nothing_but_how_many_are_needed() {
    let mut few = turns(18, 1);
    few.extend(turns(80, 4).into_iter().filter(|case| !case.challenger));

    let judged = judge(&few, Proof::of(Tier::Standard));

    assert_eq!((judged.verdict, judged.quality), (Verdict::NotYet, None));
    assert_eq!(judged.better, NO_EVIDENCE);
    let none = judge(&[], Proof::of(Tier::Standard));
    assert_eq!((none.verdict, none.better), (Verdict::NotYet, NO_EVIDENCE));
    assert!((150..=350).contains(&none.needed.unwrap()), "{none:?}");
}

#[test]
fn a_change_of_the_share_between_good_and_bad_days_is_no_difference() {
    // 400 tickets of days when 9 of 10 are good, 1 in 5 the challenger's, then 400 of days when
    // 1 of 10 is, 4 in 5 the challenger's: its own tickets are 26% good, the default's 74%.
    let mut dice = Dice(1);
    let mut cases = Vec::new();
    for (share, good) in [(0.2, 0.9), (0.8, 0.1)] {
        for _ in 0..400 {
            let challenger = dice.roll() < share;
            cases.push(Case {
                challenger,
                probability: if challenger { share } else { 1.0 - share },
                size: None,
                good: dice.roll() < good,
                cost: None,
            });
        }
    }

    let judged = judge(&cases, Proof::of(Tier::Standard));

    let quality = judged.quality.unwrap();
    assert!(quality.estimate.abs() < 0.12, "{quality:?}");
    assert!(quality.low < 0.0 && quality.high > 0.0, "{quality:?}");
    assert_eq!(judged.cost, None);
}

#[test]
fn a_difference_that_the_tickets_sizes_explain_is_taken_off() {
    // Big tickets cost 10 times what small ones do on either setting, and the challenger's are
    // big 3 times in 4, the default's 1 in 4.
    let cases: Vec<Case> = (0..400)
        .map(|n| {
            let challenger = n % 2 == 0;
            let big = ((n / 2) % 4 != 0) == challenger;
            let noise = 1.0 + (n % 5) as f64 / 10.0;
            Case {
                challenger,
                probability: 0.5,
                size: Some(if big { 1000.0 } else { 100.0 }),
                good: true,
                cost: Some(noise * if big { 10.0 } else { 1.0 }),
            }
        })
        .collect();

    let judged = judge(&cases, Proof::of(Tier::Standard));

    let typical = judged.challenger.cost.unwrap() / judged.default.cost.unwrap();
    assert!(typical > 2.5, "{typical}");
    let cost = judged.cost.unwrap();
    assert!(cost.low < 0.0 && cost.high > 0.0, "{cost:?}");
}
