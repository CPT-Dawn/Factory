//! Trials: which of a role and tier's two settings a ticket runs on (spec #378, "Draw").

use gantry_core::tier::Tier;
use gantry_core::trial::{Clause, Draw, Effort, LowestShare, Role, Setting, Trial};
use proptest::prelude::{prop_assert, prop_assert_eq};

/// The evidence before a trial has any: the challenger is as likely better as not.
const NONE_YET: f64 = 0.5;

#[track_caller]
fn setting(text: &str) -> Setting {
    Setting::parse(text).unwrap_or_else(|why| panic!("{why}"))
}

fn trial(role: Role, lowest: LowestShare) -> Trial {
    let (default, challenger) = (setting("claude:opus:medium"), setting("claude:sonnet:high"));
    Trial::new(role, Tier::Standard, default, challenger, lowest)
        .unwrap_or_else(|why| panic!("{why}"))
}

fn builders() -> Trial {
    trial(Role::Builder, LowestShare::default())
}

fn step(default: &str, challenger: &str) -> Result<Trial, String> {
    Trial::new(
        Role::Reviewer,
        Tier::Hard,
        setting(default),
        setting(challenger),
        LowestShare::default(),
    )
}

/// Whether `ticket` draws the challenger.
fn challenged(trial: &Trial, ticket: &str, better: f64) -> bool {
    match trial.draw(ticket, None, better) {
        Draw::Drawn { setting, .. } => *setting == trial.challenger,
        Draw::KeptOut(clause) => panic!("{ticket} was kept out: {clause}"),
    }
}

#[test]
fn a_ticket_draws_the_same_setting_in_every_build() {
    // From `printf 'builder\nstandard\nclaude:opus:medium\nclaude:sonnet:high\nacme/app#1' |
    // sha256sum`: a first half byte under 8 is the lower half, the challenger's.
    for (ticket, challenger) in [
        ("acme/app#1", false),
        ("acme/app#2", true),
        ("acme/app#3", false),
        ("acme/app#4", false),
        ("acme/app#5", true),
        ("acme/app#6", true),
    ] {
        assert_eq!(
            challenged(&builders(), ticket, NONE_YET),
            challenger,
            "{ticket}"
        );
    }
}

#[test]
fn ten_thousand_tickets_land_within_2_points_of_the_share() {
    let trial = builders();
    for (better, share) in [(0.0, 0.2), (0.35, 0.35), (NONE_YET, 0.5), (1.0, 0.8)] {
        let drawn = (0..10_000)
            .filter(|n| challenged(&trial, &format!("acme/app#{n}"), better))
            .count();
        let off = drawn.abs_diff((share * 10_000.0) as usize);
        assert!(off <= 200, "{drawn} of 10000 at a share of {share}");
    }
}

#[test]
fn a_builder_and_a_reviewer_trial_draw_apart() {
    let reviewers = trial(Role::Reviewer, LowestShare::default());
    let same = (0..10_000)
        .map(|n| format!("acme/app#{n}"))
        .filter(|ticket| {
            challenged(&builders(), ticket, NONE_YET) == challenged(&reviewers, ticket, NONE_YET)
        })
        .count();
    assert!(same.abs_diff(5_000) <= 200, "{same} of 10000 agree");
}

/// A ticket tagged with `tag` draws nothing and is told `why`.
#[track_caller]
fn kept_out(tag: &str, why: &str) {
    let clause = Clause::parse(tag).unwrap_or_else(|| panic!("{tag} is no clause"));
    let trial = builders();
    let draw = trial.draw("acme/app#1", Some(clause), NONE_YET);
    assert_eq!(draw, Draw::KeptOut(clause));
    assert_eq!(clause.to_string(), why);
}

#[test]
fn a_ticket_on_access_rules_draws_nothing() {
    kept_out("access", "sign-in and access rules");
}

#[test]
fn a_ticket_on_money_draws_nothing() {
    kept_out("money", "money");
}

#[test]
fn a_ticket_on_locking_draws_nothing() {
    kept_out("locking", "locking and concurrent writes");
}

#[test]
fn a_ticket_on_a_row_migration_draws_nothing() {
    kept_out("migration", "migrations that change or delete rows");
}

#[test]
fn a_diagnosis_draws_nothing() {
    kept_out("diagnosis", "diagnoses with no known cause");
}

#[test]
fn a_spec_review_draws_nothing() {
    kept_out("spec", "spec reviews");
}

#[test]
fn a_word_that_is_no_clause_is_none() {
    assert_eq!(Clause::parse("docs"), None);
}

#[test]
fn settings_more_than_one_effort_step_apart_on_one_model_are_refused() {
    for (default, challenger) in [
        ("claude:opus:low", "claude:opus:high"),
        ("claude:opus:xhigh", "claude:opus:medium"),
        // agy's models carry their level in their name, as an ID or a label.
        ("agy:gemini-4-neon-high:high", "agy:gemini-4-neon-low:low"),
        ("agy:Gemini 4 Neon (High):high", "agy:gemini-4-neon:low"),
    ] {
        let why = step(default, challenger).unwrap_err();
        assert!(why.contains("one effort step"), "{why}");
    }
    for (default, challenger) in [
        ("claude:opus:medium", "claude:opus:high"),
        (
            "agy:gemini-4-neon-high:high",
            "agy:gemini-4-neon-medium:medium",
        ),
        ("claude:opus:low", "claude:sonnet:xhigh"),
    ] {
        assert!(step(default, challenger).is_ok(), "{default} {challenger}");
    }
}

#[test]
fn a_setting_that_names_max_is_refused() {
    for text in [
        "claude:opus:max",
        "agy:gemini-4-neon-max:high",
        "agy:Gemini 4 Neon (Max):high",
    ] {
        let why = Setting::parse(text).unwrap_err();
        assert!(why.contains("max"), "{why}");
    }
}

#[test]
fn a_setting_is_a_harness_a_model_and_one_effort() {
    let given = setting("codex:gpt-6.2-sol:xhigh");
    assert_eq!(given.effort, Effort::Xhigh);
    assert_eq!(given.to_string(), "codex:gpt-6.2-sol:xhigh");
    for text in [
        "claude:opus",
        "claude::high",
        "cursor:opus:high",
        "claude:opus:hihg",
        "agy:gemini-4-neon-high:medium",
    ] {
        assert!(Setting::parse(text).is_err(), "{text}");
    }
}

proptest::proptest! {
    /// However the evidence falls, each setting keeps the lowest share, and the ticket is told
    /// the probability of what it drew.
    #[test]
    fn neither_setting_falls_under_the_lowest_share(
        percent in 5.0..=50.0_f64,
        better in proptest::num::f64::ANY,
        ticket in "[a-z]{1,8}/[a-z]{1,8}#[0-9]{1,5}",
    ) {
        let trial = trial(Role::Builder, LowestShare::percent(percent).unwrap());
        let share = trial.share(better);
        let lowest = percent / 100.0;
        prop_assert!(share >= lowest && 1.0 - share >= lowest - 1e-12, "{share} at {percent}%");
        let Draw::Drawn { setting, probability } = trial.draw(&ticket, None, better) else {
            panic!("kept out")
        };
        let drawn = if *setting == trial.challenger { share } else { 1.0 - share };
        prop_assert_eq!(probability, drawn);
    }

    /// Better evidence for the challenger never takes tickets from it, and moves its share
    /// while neither setting is at the lowest.
    #[test]
    fn the_share_moves_with_the_evidence(one in 0.0..=1.0_f64, other in 0.0..=1.0_f64) {
        let trial = builders();
        let (less, more) = (one.min(other), one.max(other));
        prop_assert!(trial.share(less) <= trial.share(more));
        if less < more && more > 0.2 && less < 0.8 {
            prop_assert!(trial.share(less) < trial.share(more));
        }
    }
}
