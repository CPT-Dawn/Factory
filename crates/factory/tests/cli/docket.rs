//! The Docket (#265) at the binary seam: the daemon searches the fake GitHub for the owner's
//! issues and PRs, and `factory cockpit --json` shows their counts, checked against the pinned
//! v3 schema. Searches land every 5 minutes on the lab's clock, and a cockpit run never searches.

use serde_json::{Value, json};

use crate::cockpit::{feed, feed_until, section};
use crate::support::Sandbox;
use crate::support::github::{FORBIDDEN, FakeGitHub};
use crate::support::herdr::FakeHerdr;
use crate::support::world::poll_until;

/// A sandbox whose daemon searches for the Docket, on a clock a test moves with [`move_clock`].
fn sandbox() -> Sandbox {
    let sandbox = Sandbox::new();
    let skew = sandbox.path("clock-skew");
    sandbox
        .env("FACTORY_CLOCK_SKEW_FILE", &skew)
        .env("FACTORY_DOCKET_SEARCHES", "on")
}

/// Moves the lab's clock `secs` past the real one.
// cfg(test), as the harness is, so clippy lets it unwrap.
#[cfg(test)]
fn move_clock(sandbox: &Sandbox, secs: u64) {
    std::fs::write(sandbox.path("clock-skew"), secs.to_string()).unwrap();
}

/// Now, as GitHub writes a moment.
fn now() -> String {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or_default();
    factory_core::timestamp::Timestamp::from_unix_millis(millis).to_string()
}

/// Three days ago: before today's midnight in any zone.
const LONG_AGO: &str = "2020-01-01T00:00:00Z";

/// An issue as GitHub's search answers it, with a title and an author the Docket must drop.
fn issue(repo: &str, number: u64, labels: &[&str]) -> Value {
    json!({
        "number": number,
        "title": "Secret plans for the shop",
        "author": {"login": "somebody-else"},
        "createdAt": LONG_AGO,
        "closedAt": null,
        "labels": {"nodes": labels.iter().map(|name| json!({"name": name})).collect::<Vec<_>>()},
        "repository": {"nameWithOwner": repo, "isArchived": false, "isFork": false},
    })
}

fn pull(repo: &str, number: u64, head: &str, draft: bool) -> Value {
    let mut pull = issue(repo, number, &[]);
    pull["isDraft"] = json!(draft);
    pull["headRefName"] = json!(head);
    pull
}

fn start(sandbox: &Sandbox) {
    assert_eq!(sandbox.factory(&["monitor", "status"]).code, 0);
}

/// The feed once the Docket has counts with no error.
fn read_docket(sandbox: &Sandbox) -> Value {
    let (read, document) = feed_until(sandbox, |f| {
        section(f, "docket")["yours"].is_object() && section(f, "docket")["error"].is_null()
    });
    assert!(read, "{document}");
    document
}

#[test]
fn the_docket_counts_the_owners_open_work_by_the_rules_and_names_no_title_or_author() {
    let sandbox = sandbox();
    let github = FakeGitHub::install(&sandbox);
    let mut archived = issue("CPT-Dawn/old", 9, &[]);
    archived["repository"]["isArchived"] = json!(true);
    let mut forked = issue("CPT-Dawn/forked", 10, &[]);
    forked["repository"]["isFork"] = json!(true);
    github.search_open(
        None,
        &[
            issue("CPT-Dawn/shop", 1, &["needs-triage"]),
            issue("CPT-Dawn/shop", 2, &[]),
            // A repo no config names is counted all the same.
            issue("CPT-Dawn/notes", 3, &["ready-for-human"]),
            issue("CPT-Dawn/shop", 4, &["ready-for-agent"]),
            issue("CPT-Dawn/shop", 5, &["needs-info"]),
            issue("CPT-Dawn/shop", 6, &["wontfix"]),
            pull("CPT-Dawn/shop", 7, "fix-typo", false),
            pull("CPT-Dawn/shop", 8, "wip", true),
            archived,
            forked,
        ],
        None,
    );
    let mut opened = issue("CPT-Dawn/shop", 1, &["needs-triage"]);
    opened["createdAt"] = json!(now());
    let mut closed = issue("CPT-Dawn/shop", 11, &["ready-for-agent"]);
    closed["closedAt"] = json!(now());
    github.search_today(&[opened, closed]);
    start(&sandbox);

    let document = read_docket(&sandbox);

    assert_eq!(
        section(&document, "docket"),
        &json!({
            "id": "docket",
            "title": "Docket",
            "yours": {"triage": 2, "build": 1, "review": 1, "opened_today": 1, "closed_today": 0},
            "agents": {"waiting": 1, "in_progress": 0, "opened_today": 0, "closed_today": 1},
            "parked": 1,
            "repos": [
                {"repo": "CPT-Dawn/shop", "yours": 3, "agents": 1},
                {"repo": "CPT-Dawn/notes", "yours": 1, "agents": 0},
            ]
        }),
        "{document}"
    );
    let text = document.to_string();
    assert!(
        !text.contains("Secret") && !text.contains("somebody"),
        "{document}"
    );
    assert_eq!(
        github.searches()[..2],
        [
            "user:CPT-Dawn is:open archived:false".to_owned(),
            github.searches()[1].clone()
        ]
    );
    assert!(
        github.searches()[1].starts_with("user:CPT-Dawn archived:false updated:>="),
        "{:?}",
        github.searches()
    );
}

#[test]
fn a_search_on_more_than_one_page_counts_every_page() {
    let sandbox = sandbox();
    let github = FakeGitHub::install(&sandbox);
    github.search_open(None, &[issue("CPT-Dawn/shop", 1, &[])], Some("page-2"));
    github.search_open(Some("page-2"), &[issue("CPT-Dawn/shop", 2, &[])], None);
    start(&sandbox);

    let document = read_docket(&sandbox);

    assert_eq!(
        section(&document, "docket")["yours"]["triage"],
        2,
        "{document}"
    );
}

#[test]
fn a_lead_holding_an_issue_moves_it_from_waiting_to_in_progress() {
    let sandbox = sandbox();
    let github = FakeGitHub::install(&sandbox);
    github.search_open(
        None,
        &[
            issue("CPT-Dawn/shop", 12, &["ready-for-agent"]),
            issue("CPT-Dawn/shop", 13, &["ready-for-agent"]),
        ],
        None,
    );
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    sandbox.git(
        &repo,
        // Not origin, which a spawn on a spec asks for its spec branches.
        &[
            "remote",
            "add",
            "github",
            "git@github.com:CPT-Dawn/shop.git",
        ],
    );
    start(&sandbox);
    let before = read_docket(&sandbox);
    assert_eq!(
        section(&before, "docket")["agents"],
        json!({"waiting": 2, "in_progress": 0, "opened_today": 0, "closed_today": 0}),
        "{before}"
    );

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);
    assert_eq!(out.code, 0, "{out:?}");
    herdr.await_watch("w1:p1");
    move_clock(&sandbox, 301);

    let (moved, after) = feed_until(&sandbox, |f| {
        section(f, "docket")["agents"]["in_progress"] == 1
    });
    assert!(moved, "{after}");
    assert_eq!(section(&after, "docket")["agents"]["waiting"], 1, "{after}");
    assert!(
        !after.to_string().contains("cart"),
        "names no holder: {after}"
    );
}

#[test]
fn cockpit_runs_within_5_minutes_do_not_search_github_again() {
    let sandbox = sandbox();
    let github = FakeGitHub::install(&sandbox);
    start(&sandbox);
    read_docket(&sandbox);
    assert_eq!(github.searches().len(), 2, "{:?}", github.searches());

    for _ in 0..3 {
        feed(&sandbox);
    }
    move_clock(&sandbox, 240);
    std::thread::sleep(std::time::Duration::from_millis(1500));
    feed(&sandbox);
    assert_eq!(github.searches().len(), 2, "{:?}", github.searches());

    move_clock(&sandbox, 301);
    assert!(
        poll_until(|| github.searches().len() == 4),
        "{:?}",
        github.searches()
    );
}

#[test]
fn an_unreadable_github_gives_a_stale_docket_that_keeps_its_last_counts() {
    let sandbox = sandbox();
    let github = FakeGitHub::install(&sandbox);
    github.search_open(None, &[issue("CPT-Dawn/shop", 1, &["needs-info"])], None);
    start(&sandbox);
    let good = section(&read_docket(&sandbox), "docket").clone();

    github.fail_search(FORBIDDEN);
    move_clock(&sandbox, 301);

    let (stale, document) = feed_until(&sandbox, |f| {
        section(f, "docket")["error"] == "github unreachable"
    });
    assert!(stale, "{document}");
    let docket = section(&document, "docket");
    for key in ["yours", "agents", "parked", "repos"] {
        assert_eq!(docket[key], good[key], "{document}");
    }
    assert!(
        docket["stale_since"]
            .as_str()
            .is_some_and(|since| since.ends_with('Z')),
        "{document}"
    );
}

#[test]
fn a_github_that_never_answered_gives_a_docket_with_an_error_and_no_counts() {
    let sandbox = sandbox();
    let github = FakeGitHub::install(&sandbox);
    github.fail_search(FORBIDDEN);
    start(&sandbox);

    let (failed, document) = feed_until(&sandbox, |f| {
        section(f, "docket")["error"] == "github unreachable"
    });

    assert!(failed, "{document}");
    assert_eq!(
        section(&document, "docket"),
        &json!({"id": "docket", "title": "Docket", "error": "github unreachable"}),
        "{document}"
    );
}
