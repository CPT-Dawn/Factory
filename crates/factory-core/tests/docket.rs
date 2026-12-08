//! The Docket's counts from what GitHub's search found and what the leads hold: the rules of
//! CockPit#52 (#265), each against a hand-counted answer.

use factory_core::cockpit::{Agents, Docket, DocketRepo, Yours};
use factory_core::docket::{self, Found, FoundPull, Hold};

/// 2026-12-08T00:00:00Z, the day's midnight in these tests.
const MIDNIGHT: i64 = 1_796_688_000_000;
const HOUR: i64 = 3_600_000;

fn issue(repo: &str, number: u64, labels: &[&str]) -> Found {
    Found {
        repo: repo.to_owned(),
        number,
        archived: false,
        fork: false,
        pull: None,
        labels: labels.iter().map(|l| (*l).to_owned()).collect(),
        created: MIDNIGHT - 48 * HOUR,
        closed: None,
    }
}

fn pull(repo: &str, number: u64, head: &str, draft: bool) -> Found {
    Found {
        pull: Some(FoundPull {
            draft,
            head: head.to_owned(),
        }),
        ..issue(repo, number, &[])
    }
}

fn hold(repo: &str, slug: &str, spec: Option<u64>) -> Hold {
    Hold {
        repo: repo.to_owned(),
        spec: spec.map(|n| (repo.to_owned(), n)),
        branch: Some(format!("factory/{slug}")),
        prefix: format!("factory/{slug}-"),
        branches: Vec::new(),
    }
}

#[test]
fn open_issues_and_prs_count_by_their_triage_label_and_whether_a_lead_holds_them() {
    let open = vec![
        issue("CPT-Dawn/shop", 1, &["needs-triage"]),
        issue("CPT-Dawn/shop", 2, &[]),
        issue("CPT-Dawn/shop", 3, &["bug"]),
        issue("CPT-Dawn/shop", 4, &["ready-for-human"]),
        issue("CPT-Dawn/shop", 5, &["ready-for-agent"]),
        issue("CPT-Dawn/shop", 6, &["ready-for-agent"]),
        issue("CPT-Dawn/shop", 7, &["needs-info"]),
        issue("CPT-Dawn/shop", 8, &["wontfix"]),
        pull("CPT-Dawn/shop", 9, "fix-typo", false),
        pull("CPT-Dawn/shop", 10, "wip", true),
        pull("CPT-Dawn/shop", 11, "factory/cart", false),
    ];
    let holds = [hold("CPT-Dawn/shop", "cart", Some(6))];

    let counted = docket::count(&open, &[], &holds, MIDNIGHT);

    assert_eq!(
        counted.yours,
        Yours {
            triage: 3,
            build: 1,
            review: 1,
            ..Yours::default()
        }
    );
    assert_eq!(
        counted.agents,
        Agents {
            waiting: 1,
            in_progress: 1,
            ..Agents::default()
        }
    );
    assert_eq!(counted.parked, 1);
}

#[test]
fn a_lead_holding_an_issue_moves_it_from_waiting_to_in_progress() {
    let open = vec![issue("CPT-Dawn/shop", 12, &["ready-for-agent"])];

    let free = docket::count(&open, &[], &[], MIDNIGHT);
    let held = docket::count(
        &open,
        &[],
        &[hold("CPT-Dawn/shop", "cart", Some(12))],
        MIDNIGHT,
    );

    assert_eq!((free.agents.waiting, free.agents.in_progress), (1, 0));
    assert_eq!((held.agents.waiting, held.agents.in_progress), (0, 1));
}

#[test]
fn a_lead_holds_the_tickets_its_branches_and_pull_requests_name_in_its_own_repo() {
    let open = vec![
        issue("CPT-Dawn/shop", 13, &["ready-for-agent"]),
        issue("CPT-Dawn/shop", 14, &["ready-for-agent"]),
        issue("CPT-Dawn/shop", 15, &["ready-for-agent"]),
        issue("CPT-Dawn/notes", 13, &["ready-for-agent"]),
        pull("CPT-Dawn/shop", 20, "factory/cart-t14", false),
    ];
    let mut lead = hold("CPT-Dawn/shop", "cart", Some(12));
    lead.branches = vec!["factory/cart-t13".to_owned()];

    let counted = docket::count(&open, &[], &[lead], MIDNIGHT);

    // 13 and 14 are the lead's tickets in shop; 15 and notes' 13 are no one's.
    assert_eq!((counted.agents.waiting, counted.agents.in_progress), (2, 2));
    // The lead's ticket PR is its own, not the owner's to review.
    assert_eq!(counted.yours.review, 0);
}

#[test]
fn a_spec_in_another_repo_is_held_there() {
    let open = vec![issue("CPT-Dawn/CockPit", 52, &["ready-for-agent"])];
    let mut lead = hold("CPT-Dawn/Factory", "cockpit-feed", None);
    lead.spec = docket::spec_issue("CPT-Dawn/CockPit#52", "CPT-Dawn/Factory");

    let counted = docket::count(&open, &[], &[lead], MIDNIGHT);

    assert_eq!(counted.agents.in_progress, 1);
}

#[test]
fn a_spec_ref_names_its_issue_in_any_of_its_forms() {
    let repo = "CPT-Dawn/shop";
    let cases = [
        ("#12", Some(("CPT-Dawn/shop", 12))),
        ("12", Some(("CPT-Dawn/shop", 12))),
        ("CPT-Dawn/CockPit#52", Some(("CPT-Dawn/CockPit", 52))),
        (
            "https://github.com/CPT-Dawn/CockPit/issues/52",
            Some(("CPT-Dawn/CockPit", 52)),
        ),
        ("docs/spec.md", None),
        ("#0", None),
    ];
    for (spec, want) in cases {
        let want = want.map(|(r, n)| (r.to_owned(), n));
        assert_eq!(docket::spec_issue(spec, repo), want, "{spec}");
    }
}

#[test]
fn archived_repos_and_forks_are_never_counted() {
    let mut archived = issue("CPT-Dawn/old", 1, &[]);
    archived.archived = true;
    let mut fork = issue("CPT-Dawn/forked", 1, &[]);
    fork.fork = true;
    let mut fork_pull = pull("CPT-Dawn/forked", 2, "patch", false);
    fork_pull.fork = true;

    let counted = docket::count(&[archived, fork, fork_pull], &[], &[], MIDNIGHT);

    assert_eq!(counted, Docket::default());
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
            pull("CPT-Dawn/shop", 2, "fix", false),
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

    let counted = docket::count(&[], &today, &[], MIDNIGHT);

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

    let counted = docket::count(&open, &[], &[], MIDNIGHT);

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

    assert_eq!(docket::count(&open, &[], &[], MIDNIGHT), Docket::default());
}

#[test]
fn every_count_stops_at_9999() {
    let open: Vec<Found> = (0..10_050)
        .map(|n| issue("CPT-Dawn/shop", n, &[]))
        .collect();

    let counted = docket::count(&open, &[], &[], MIDNIGHT);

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
    assert!(docket::due(None, MIDNIGHT));
    assert!(!docket::due(Some(MIDNIGHT), MIDNIGHT + 5 * 60_000 - 1));
    assert!(docket::due(Some(MIDNIGHT), MIDNIGHT + 5 * 60_000));
    // A clock that went back reads no sooner.
    assert!(!docket::due(Some(MIDNIGHT), MIDNIGHT - HOUR));
}
