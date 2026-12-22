//! The Docket's counts from what GitHub's search found: the rules of CockPit#52 (#265), each
//! against a hand-counted answer. No lead holds work since the lead layer retired (ADR 0008), so
//! nothing is in progress.

use factory_core::cockpit::{Agents, Docket, DocketRepo, Yours};
use factory_core::docket::{self, Found, FoundPull};

/// 2026-12-08T00:00:00Z, the day's midnight in these tests.
const MIDNIGHT: i64 = 1_796_688_000_000;
const HOUR: i64 = 3_600_000;

fn issue(repo: &str, number: u64, labels: &[&str]) -> Found {
    Found {
        repo: repo.to_owned(),
        number,
        pull: None,
        labels: labels.iter().map(|l| (*l).to_owned()).collect(),
        created: MIDNIGHT - 48 * HOUR,
        closed: None,
    }
}

fn pull(repo: &str, number: u64, draft: bool) -> Found {
    Found {
        pull: Some(FoundPull { draft }),
        ..issue(repo, number, &[])
    }
}

#[test]
fn open_issues_and_prs_count_by_their_triage_label() {
    let open = vec![
        issue("CPT-Dawn/shop", 1, &["needs-triage"]),
        issue("CPT-Dawn/shop", 2, &[]),
        issue("CPT-Dawn/shop", 3, &["bug"]),
        issue("CPT-Dawn/shop", 4, &["ready-for-human"]),
        issue("CPT-Dawn/shop", 5, &["ready-for-agent"]),
        issue("CPT-Dawn/shop", 6, &["ready-for-agent"]),
        issue("CPT-Dawn/shop", 7, &["needs-info"]),
        issue("CPT-Dawn/shop", 8, &["wontfix"]),
        pull("CPT-Dawn/shop", 9, false),
        pull("CPT-Dawn/shop", 10, true),
        pull("CPT-Dawn/shop", 11, false),
    ];

    let counted = docket::count(&open, &[], MIDNIGHT);

    assert_eq!(
        counted.yours,
        Yours {
            triage: 3,
            build: 1,
            review: 2,
            ..Yours::default()
        }
    );
    assert_eq!(
        counted.agents,
        Agents {
            waiting: 2,
            ..Agents::default()
        }
    );
    assert_eq!(counted.parked, 1);
}

#[test]
fn today_counts_what_opened_and_closed_since_midnight_for_each_group() {
    let at = |mut found: Found, created: i64, closed: Option<i64>| {
        found.created = created;
        found.closed = closed;
        found
    };
    let today = vec![
        at(issue("CPT-Dawn/shop", 1, &[]), MIDNIGHT + HOUR, None),
        at(
            pull("CPT-Dawn/shop", 2, false),
            MIDNIGHT + HOUR,
            Some(MIDNIGHT + 2 * HOUR),
        ),
        at(
            issue("CPT-Dawn/shop", 3, &["ready-for-human"]),
            MIDNIGHT - 30 * HOUR,
            Some(MIDNIGHT + HOUR),
        ),
        at(
            issue("CPT-Dawn/shop", 4, &["ready-for-agent"]),
            MIDNIGHT + HOUR,
            Some(MIDNIGHT + 3 * HOUR),
        ),
        // Opened before midnight and only commented on today: neither.
        at(
            issue("CPT-Dawn/shop", 5, &["ready-for-agent"]),
            MIDNIGHT - HOUR,
            None,
        ),
        // Parked and wontfix are no group's.
        at(
            issue("CPT-Dawn/shop", 6, &["needs-info"]),
            MIDNIGHT + HOUR,
            None,
        ),
        at(
            issue("CPT-Dawn/shop", 7, &["wontfix"]),
            MIDNIGHT + HOUR,
            Some(MIDNIGHT + HOUR),
        ),
    ];

    let counted = docket::count(&[], &today, MIDNIGHT);

    assert_eq!(
        (counted.yours.opened_today, counted.yours.closed_today),
        (2, 2)
    );
    assert_eq!(
        (counted.agents.opened_today, counted.agents.closed_today),
        (1, 1)
    );
}

#[test]
fn the_busiest_repos_are_at_most_three_busiest_first_each_with_work() {
    let mut open = Vec::new();
    for (repo, issues) in [
        ("CPT-Dawn/a", 1),
        ("CPT-Dawn/b", 4),
        ("CPT-Dawn/c", 2),
        ("CPT-Dawn/d", 3),
    ] {
        for number in 0..issues {
            open.push(issue(repo, number, &["ready-for-agent"]));
        }
    }
    open.push(issue("CPT-Dawn/c", 99, &[]));
    open.push(issue("CPT-Dawn/e", 1, &["needs-info"]));

    let counted = docket::count(&open, &[], MIDNIGHT);

    let repo = |name: &str, yours, agents| DocketRepo {
        repo: name.to_owned(),
        yours,
        agents,
    };
    assert_eq!(
        counted.repos,
        [
            repo("CPT-Dawn/b", 0, 4),
            repo("CPT-Dawn/c", 1, 2),
            repo("CPT-Dawn/d", 0, 3),
        ]
    );
}

#[test]
fn a_repo_whose_name_is_no_github_repos_is_not_counted() {
    let open = vec![issue(&format!("CPT-Dawn/{}", "x".repeat(101)), 1, &[])];

    assert_eq!(docket::count(&open, &[], MIDNIGHT), Docket::default());
}

#[test]
fn every_count_stops_at_9999() {
    let open: Vec<Found> = (0..10_050)
        .map(|n| issue("CPT-Dawn/shop", n, &[]))
        .collect();

    let counted = docket::count(&open, &[], MIDNIGHT);

    assert_eq!(counted.yours.triage, 9999);
    assert_eq!(counted.repos[0].yours, 9999);
}

#[test]
fn local_midnight_is_the_start_of_the_day_in_the_zone() {
    let noon = MIDNIGHT + 12 * HOUR;
    assert_eq!(docket::local_midnight(noon, 0), MIDNIGHT);
    // At UTC noon it is 17:30 in UTC+5:30: that day began at 18:30 UTC the day before.
    assert_eq!(
        docket::local_midnight(noon, 5 * 3600 + 1800),
        MIDNIGHT - 5 * HOUR - 30 * 60_000
    );
    // At 01:00 UTC it is 20:00 the day before in UTC-5.
    assert_eq!(
        docket::local_midnight(MIDNIGHT + HOUR, -5 * 3600),
        MIDNIGHT - 24 * HOUR + 5 * HOUR
    );
}

#[test]
fn the_docket_is_due_a_read_at_start_and_every_5_minutes_after() {
    assert!(docket::due(None, MIDNIGHT, docket::REFRESH_MS));
    assert!(!docket::due(
        Some(MIDNIGHT),
        MIDNIGHT + 5 * 60_000 - 1,
        docket::REFRESH_MS
    ));
    assert!(docket::due(
        Some(MIDNIGHT),
        MIDNIGHT + 5 * 60_000,
        docket::REFRESH_MS
    ));
    // A clock that went back reads no sooner.
    assert!(!docket::due(
        Some(MIDNIGHT),
        MIDNIGHT - HOUR,
        docket::REFRESH_MS
    ));
}
