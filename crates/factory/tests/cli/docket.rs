//! The Docket (#265) at the binary seam: the daemon reads the owner's repos and their issues on
//! the fake GitHub, and `factory cockpit --json` shows their counts, checked against the pinned
//! v3 schema. Reads land every 5 minutes on the lab's clock, each conditional, and a cockpit run
//! never reads GitHub.

use serde_json::{Value, json};

use crate::cockpit::{feed, feed_until, section};
use crate::support::Sandbox;
use crate::support::github::{FORBIDDEN, FakeGitHub};
use crate::support::herdr::FakeHerdr;
use crate::support::world::poll_until;

/// A sandbox whose daemon reads for the Docket, on a clock a test moves with [`move_clock`].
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

/// Long before today's midnight in any zone.
const LONG_AGO: &str = "2020-01-01T00:00:00Z";

/// An issue as GitHub's issues listing gives it, with a title and an author the Docket must drop.
fn issue(number: u64, labels: &[&str]) -> Value {
    json!({
        "number": number,
        "title": "Secret plans for the shop",
        "user": {"login": "somebody-else"},
        "created_at": LONG_AGO,
        "closed_at": null,
        "labels": labels.iter().map(|name| json!({"name": name})).collect::<Vec<_>>(),
    })
}

fn pull(number: u64, draft: bool) -> Value {
    let mut pull = issue(number, &[]);
    pull["pull_request"] =
        json!({"url": format!("https://api.github.com/repos/CPT-Dawn/shop/pulls/{number}")});
    pull["draft"] = json!(draft);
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
    // notes is a repo no config names, counted all the same.
    github.owned_repos(&[
        ("shop", false, false),
        ("notes", false, false),
        ("old", true, false),
        ("forked", false, true),
    ]);
    github.issues_open(
        "shop",
        None,
        &[
            issue(1, &["needs-triage"]),
            issue(2, &[]),
            issue(4, &["ready-for-agent"]),
            issue(5, &["needs-info"]),
            issue(6, &["wontfix"]),
            pull(7, false),
            pull(8, true),
        ],
    );
    github.pulls(&[(7, "fix-typo"), (8, "wip")]);
    github.issues_open("notes", None, &[issue(3, &["ready-for-human"])]);
    github.issues_open("old", None, &[issue(9, &[])]);
    github.issues_open("forked", None, &[issue(10, &[])]);
    let mut opened = issue(1, &["needs-triage"]);
    opened["created_at"] = json!(now());
    let mut closed = issue(11, &["ready-for-agent"]);
    closed["closed_at"] = json!(now());
    github.issues_today("shop", &[opened, closed]);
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
    let reads = github.docket_reads(&sandbox);
    assert!(
        reads
            .iter()
            .flatten()
            .all(|arg| !arg.contains("/old/") && !arg.contains("/forked/")),
        "archived repos and forks are never read: {reads:?}"
    );
}

#[test]
fn a_list_on_more_than_one_page_counts_every_page() {
    let sandbox = sandbox();
    let github = FakeGitHub::install(&sandbox);
    github.owned_repos(&[("shop", false, false)]);
    let first: Vec<Value> = (1..=100).map(|number| issue(number, &[])).collect();
    github.issues_open("shop", None, &first);
    github.issues_open("shop", Some(2), &[issue(101, &[])]);
    start(&sandbox);

    let document = read_docket(&sandbox);

    assert_eq!(
        section(&document, "docket")["yours"]["triage"],
        101,
        "{document}"
    );
}

#[test]
fn a_lead_holding_an_issue_moves_it_from_waiting_to_in_progress() {
    let sandbox = sandbox();
    let github = FakeGitHub::install(&sandbox);
    github.owned_repos(&[("shop", false, false)]);
    github.issues_open(
        "shop",
        None,
        &[
            issue(12, &["ready-for-agent"]),
            issue(13, &["ready-for-agent"]),
        ],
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
    let reads = github.docket_reads(&sandbox).len();

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);
    assert_eq!(out.code, 0, "{out:?}");
    herdr.await_watch("w1:p1");

    // The lead's hold counts as soon as the leads change: no new read of GitHub is needed.
    let (moved, after) = feed_until(&sandbox, |f| {
        section(f, "docket")["agents"]["in_progress"] == 1
    });
    assert!(moved, "{after}");
    assert_eq!(section(&after, "docket")["agents"]["waiting"], 1, "{after}");
    assert!(
        !after.to_string().contains("cart"),
        "names no holder: {after}"
    );
    assert_eq!(github.docket_reads(&sandbox).len(), reads);
}

#[test]
fn a_pr_on_a_leads_ticket_branch_leaves_the_owners_review_pile() {
    let sandbox = sandbox();
    let github = FakeGitHub::install(&sandbox);
    github.owned_repos(&[("shop", false, false)]);
    github.issues_open("shop", None, &[pull(20, false)]);
    // The issues listing names no head: the Docket joins it to the pulls listing for that.
    github.pulls(&[(20, "factory/cart-t12")]);
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    sandbox.git(
        &repo,
        &[
            "remote",
            "add",
            "github",
            "git@github.com:CPT-Dawn/shop.git",
        ],
    );
    start(&sandbox);
    let before = read_docket(&sandbox);
    assert_eq!(section(&before, "docket")["yours"]["review"], 1, "{before}");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);
    assert_eq!(out.code, 0, "{out:?}");
    herdr.await_watch("w1:p1");

    let (left, after) = feed_until(&sandbox, |f| section(f, "docket")["yours"]["review"] == 0);
    assert!(left, "{after}");
}

#[test]
fn a_failed_read_forgets_no_etag_so_the_read_after_it_is_still_conditional() {
    let sandbox = sandbox();
    let github = FakeGitHub::install(&sandbox);
    github.owned_repos(&[("shop", false, false)]);
    github.issues_open("shop", None, &[issue(1, &[])]);
    start(&sandbox);
    read_docket(&sandbox);

    github.fail_docket(FORBIDDEN);
    move_clock(&sandbox, 301);
    let (failed, document) = feed_until(&sandbox, |f| {
        section(f, "docket")["error"] == "github unreachable"
    });
    assert!(failed, "{document}");
    github.heal_docket();
    let reads = github.docket_reads(&sandbox).len();
    move_clock(&sandbox, 602);

    assert!(
        poll_until(|| github.docket_reads(&sandbox).len() == reads + 3),
        "{:?}",
        github.docket_reads(&sandbox)
    );
    let again = &github.docket_reads(&sandbox)[reads..];
    assert!(
        again
            .iter()
            .all(|call| call.iter().any(|arg| arg.starts_with("If-None-Match: "))),
        "each read sends back the ETag the failed round never reached: {again:?}"
    );
}

#[test]
fn gh_signed_in_as_someone_else_is_an_error_not_an_empty_docket() {
    let sandbox = sandbox();
    let github = FakeGitHub::install(&sandbox);
    github.signed_in_as("somebody-else");
    start(&sandbox);

    let (failed, document) = feed_until(&sandbox, |f| {
        section(f, "docket")["error"] == "github unreachable"
    });
    assert!(failed, "{document}");
    assert!(
        section(&document, "docket")["yours"].is_null(),
        "{document}"
    );
}

#[test]
fn a_lead_whose_git_cannot_be_read_is_said_once_in_the_daemons_log() {
    let sandbox = sandbox();
    let github = FakeGitHub::install(&sandbox);
    github.owned_repos(&[("shop", false, false)]);
    github.issues_open("shop", None, &[issue(12, &["ready-for-agent"])]);
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    sandbox.git(
        &repo,
        &[
            "remote",
            "add",
            "github",
            "git@github.com:CPT-Dawn/shop.git",
        ],
    );
    start(&sandbox);
    read_docket(&sandbox);
    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);
    assert_eq!(out.code, 0, "{out:?}");
    herdr.await_watch("w1:p1");
    let (held, document) = feed_until(&sandbox, |f| {
        section(f, "docket")["agents"]["in_progress"] == 1
    });
    assert!(held, "{document}");

    std::fs::rename(repo.join(".git"), repo.join("git-away")).expect("hide the repo's git");
    move_clock(&sandbox, 301);
    let log =
        || std::fs::read_to_string(sandbox.path("run/factory/daemon.log")).unwrap_or_default();
    let said = "factory: docket: cannot read the remotes of lead cart";
    assert!(poll_until(|| log().contains(said)), "{}", log());
    move_clock(&sandbox, 602);
    let reads = github.docket_reads(&sandbox).len();
    assert!(
        poll_until(|| github.docket_reads(&sandbox).len() > reads),
        "no read after the first that said so"
    );

    assert_eq!(log().matches(said).count(), 1, "{}", log());
}

#[test]
fn cockpit_runs_do_not_read_github_and_the_next_read_is_conditional() {
    let sandbox = sandbox();
    let github = FakeGitHub::install(&sandbox);
    github.owned_repos(&[("shop", false, false)]);
    github.issues_open("shop", None, &[issue(1, &[])]);
    start(&sandbox);
    read_docket(&sandbox);
    let first = github.docket_reads(&sandbox);
    // The repos, shop's open issues and what changed in it today.
    assert_eq!(first.len(), 3, "{first:?}");

    for _ in 0..3 {
        feed(&sandbox);
    }
    assert_eq!(github.docket_reads(&sandbox), first);

    move_clock(&sandbox, 301);
    assert!(
        poll_until(|| github.docket_reads(&sandbox).len() == 6),
        "{:?}",
        github.docket_reads(&sandbox)
    );
    let again = &github.docket_reads(&sandbox)[3..];
    assert!(
        again
            .iter()
            .all(|call| call.iter().any(|arg| arg.starts_with("If-None-Match: "))),
        "each read sends back the last answer's ETag: {again:?}"
    );
}

#[test]
fn an_unreadable_github_gives_a_stale_docket_that_keeps_its_last_counts() {
    let sandbox = sandbox();
    let github = FakeGitHub::install(&sandbox);
    github.owned_repos(&[("shop", false, false)]);
    github.issues_open("shop", None, &[issue(1, &["needs-info"])]);
    start(&sandbox);
    let good = section(&read_docket(&sandbox), "docket").clone();

    github.fail_docket(FORBIDDEN);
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
    github.fail_docket(FORBIDDEN);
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
