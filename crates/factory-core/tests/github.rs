//! GitHub's rate limits as its answers tell them: when the daemon may ask again, and when what is
//! left is kept for the waits on CI.

use factory_core::github::{Budget, Limit, Said, State, local_minute};

const NOW: i64 = 1_800_000_000_000;

fn ok(remaining: u32) -> Said<'static> {
    Said {
        status: Some(200),
        limit: Some(5000),
        remaining: Some(remaining),
        reset: Some(NOW / 1000 + 1800),
        ..Said::default()
    }
}

fn refused(message: &str) -> Said<'_> {
    Said {
        status: Some(403),
        message,
        ..Said::default()
    }
}

/// The budget once it heard each answer at its time after [`NOW`].
fn after(answers: &[(i64, Said)]) -> Budget {
    let mut budget = Budget::default();
    for (at, said) in answers {
        budget.heard(said, NOW + at);
    }
    budget
}

const SPENT: &str = "gh: API rate limit exceeded for user ID 1. (HTTP 403)";
const TOO_FAST: &str = "gh: You have exceeded a secondary rate limit. (HTTP 403)";

#[test]
fn a_spent_hour_is_held_until_its_reset() {
    let named = Said {
        remaining: Some(0),
        reset: Some(NOW / 1000 + 1800),
        ..refused(SPENT)
    };
    let known = [(0, ok(40)), (10, refused(SPENT))];
    let last = Said {
        status: Some(304),
        ..ok(0)
    };
    for answers in [&[(0, named)][..], &known, &[(0, last)]] {
        let budget = after(answers);
        let hold = budget.held(NOW + 1_799_999);
        assert_eq!(
            hold.map(|hold| (hold.why, hold.until)),
            Some((Limit::Primary, NOW + 1_800_000)),
            "{answers:?}"
        );
        assert_eq!(budget.held(NOW + 1_800_000), None, "{answers:?}");
    }
}

#[test]
fn a_retry_after_is_held_to_the_second() {
    for status in [403, 429] {
        let said = Said {
            status: Some(status),
            retry_after: Some(90),
            ..ok(3000)
        };
        let hold = after(&[(0, said)]).held(NOW);
        assert_eq!(
            hold.map(|hold| (hold.why, hold.until)),
            Some((Limit::Secondary, NOW + 90_000))
        );
    }
}

#[test]
fn a_limit_that_names_no_time_is_held_a_minute_then_twice_as_long_up_to_an_hour() {
    let mut budget = Budget::default();
    let mut now = NOW;
    let mut waits = Vec::new();
    for _ in 0..8 {
        budget.heard(&refused(TOO_FAST), now);
        let until = budget.held(now).map_or(now, |hold| hold.until);
        waits.push((until - now) / 60_000);
        now = until;
    }
    assert_eq!(waits, [1, 2, 4, 8, 16, 32, 60, 60]);
    assert_eq!(budget.hold.map(|hold| hold.since), Some(NOW));

    budget.heard(&ok(3000), now);
    assert_eq!(budget.hold, None, "GitHub answers again");
}

#[test]
fn only_an_answer_after_the_hold_ends_it_and_other_failures_begin_none() {
    let mut budget = after(&[(0, refused(TOO_FAST)), (5, ok(3000))]);
    assert!(budget.held(NOW + 5).is_some(), "asked before the hold");
    budget.heard(
        &Said {
            message: "net/http: request canceled",
            ..Said::default()
        },
        NOW + 60_000,
    );
    assert!(budget.hold.is_some(), "no answer is no news");
    budget.heard(&refused("gh: Not Found (HTTP 404)"), NOW + 60_001);
    assert_eq!(budget.hold, None);
}

#[test]
fn a_fifth_of_the_limit_is_the_reserve_until_the_reset() {
    assert!(!after(&[(0, ok(1000))]).low(NOW));
    assert!(after(&[(0, ok(999))]).low(NOW));
    assert!(!after(&[(0, ok(999))]).low(NOW + 1_800_000));
    assert!(!Budget::default().low(NOW), "nothing known is no reason");
}

#[test]
fn a_row_shows_only_a_low_or_spent_budget_with_the_local_reset() {
    let row = |answers: &[(i64, Said)]| {
        let shown = after(answers).shown(NOW, 19_800);
        (shown.state, shown.row())
    };
    let until = local_minute(NOW + 1_800_000, 19_800);
    assert_eq!(row(&[]), (State::Ok, None));
    assert_eq!(row(&[(0, ok(1000))]), (State::Ok, None));
    assert_eq!(
        row(&[(0, ok(12))]),
        (
            State::Low,
            Some(format!("github: 12 of 5000 calls left until {until}"))
        )
    );
    assert_eq!(
        row(&[(0, ok(0))]),
        (
            State::UsedUp,
            Some(format!("github: limit used up, no calls until {until}"))
        )
    );
}

#[test]
fn a_local_minute_is_the_first_at_or_after_the_moment() {
    assert_eq!(local_minute(0, 0), "00:00");
    assert_eq!(local_minute(1, 0), "00:01");
    assert_eq!(local_minute(0, 19_800), "05:30");
    assert_eq!(local_minute(-1, -3600), "23:00");
    assert_eq!(local_minute(86_399_000, 0), "00:00");
}
