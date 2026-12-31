//! The watched CI as the cockpit feed and the status screen show it: the CI section's rows and
//! chip, the runners and GitHub in Systems, how a failed read shows, and the rules that sort
//! runners, jobs and checks.

use gantry_core::ci::{CheckRun, WorkflowRun};
use gantry_core::cockpit::{self, Snapshot};
use gantry_core::fleet::{
    Ci, Job, Main, MainState, RepoCi, Runner, RunnerState, github_repo, is_repo,
};
use gantry_core::status::{self, Claude, Status};
use gantry_core::timestamp::Timestamp;
use serde_json::{Value, json};

/// 2026-11-23 04:13:00 UTC, in milliseconds.
fn now() -> i64 {
    Timestamp::parse("2026-11-23T04:13:00Z").map_or(0, Timestamp::unix_millis)
}

fn minutes_ago(minutes: i64) -> i64 {
    now() - minutes * 60_000
}

fn run(name: &str, status: &str, conclusion: Option<&str>) -> CheckRun {
    CheckRun {
        id: 1,
        name: name.to_owned(),
        status: status.to_owned(),
        conclusion: conclusion.map(str::to_owned),
        url: String::new(),
        app: Some("github-actions".to_owned()),
        suite: None,
    }
}

fn runner(id: u64, state: RunnerState) -> Runner {
    Runner {
        id,
        name: format!("ci-{id}"),
        state,
    }
}

fn job(id: u64, status: &str, queued: i64) -> Job {
    Job {
        id,
        run_id: 7,
        name: "test".to_owned(),
        status: status.to_owned(),
        conclusion: None,
        runner: None,
        queued: Some(queued),
        started: None,
        finished: None,
        labels: Vec::new(),
    }
}

/// acme/shop, read a minute ago: 2 of 3 runners busy, one offline, against 4 expected.
fn shop() -> RepoCi {
    RepoCi {
        repo: "acme/shop".to_owned(),
        seen: Some(minutes_ago(1)),
        error: None,
        runners: vec![
            runner(1, RunnerState::Busy),
            runner(2, RunnerState::Busy),
            runner(3, RunnerState::Offline),
        ],
        jobs: Vec::new(),
        finished: Vec::new(),
        main: None,
    }
}

fn ci(repo: RepoCi) -> Ci {
    Ci {
        expected: 4,
        vps_runners: Vec::new(),
        slots: Default::default(),
        error: None,
        repos: vec![repo],
        next: None,
        no_slice: false,
        hold: None,
    }
}

fn snapshot(ci: Ci) -> Snapshot {
    Snapshot {
        now: now(),
        claude: Claude::default(),
        codex: Default::default(),
        agy: Default::default(),
        agy_hold_at: gantry_core::quota::AGY_HOLD_AT_PERCENT,
        ci,
        vps_runners: Vec::new(),
        lab: Default::default(),
        docket: Default::default(),
    }
}

fn feed(ci: Ci) -> Value {
    serde_json::to_value(cockpit::feed(&snapshot(ci))).unwrap_or(Value::Null)
}

/// The rows of section `id`.
fn rows(feed: &Value, id: &str) -> Value {
    find(feed, "sections", id)["rows"].clone()
}

/// The Systems row labelled `label`.
fn system(feed: &Value, label: &str) -> Value {
    rows(feed, "systems")
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["label"] == label))
        .cloned()
        .unwrap_or(Value::Null)
}

fn find<'a>(feed: &'a Value, list: &str, id: &str) -> &'a Value {
    feed[list]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["id"] == id))
        .unwrap_or(&Value::Null)
}

#[test]
fn main_fails_as_soon_as_one_check_failed_even_while_others_run() {
    let cases: [(&[CheckRun], MainState); 5] = [
        (&[], MainState::Pending),
        (&[run("lint", "in_progress", None)], MainState::Pending),
        (
            &[
                run("lint", "in_progress", None),
                run("test", "completed", Some("failure")),
            ],
            MainState::Failing,
        ),
        (
            &[
                run("lint", "completed", Some("success")),
                run("docs", "completed", Some("skipped")),
            ],
            MainState::Passing,
        ),
        (
            &[run("test", "completed", Some("cancelled"))],
            MainState::Failing,
        ),
    ];
    for (runs, state) in cases {
        assert_eq!(MainState::of(runs, &[]), state, "{runs:?}");
    }
}

/// Workflow run 7, whose check suite is 70.
fn workflow(name: &str, status: &str) -> WorkflowRun {
    WorkflowRun {
        id: 7,
        name: name.to_owned(),
        status: status.to_owned(),
        suite: Some(70),
        started: None,
    }
}

#[test]
fn main_is_an_audit_only_while_nothing_but_security_checks_failed() {
    let failed = |name| run(name, "completed", Some("failure"));
    let cancelled = |name| run(name, "completed", Some("cancelled"));
    let green = run("test", "completed", Some("success"));
    let going = run("test", "in_progress", None);
    for name in ["audit", "bun audit", "cargo-deny advisories"] {
        for runs in [
            vec![failed(name), green.clone()],
            vec![failed(name), going.clone()],
            vec![cancelled(name), green.clone()],
        ] {
            assert_eq!(MainState::of(&runs, &[]), MainState::Audit, "{runs:?}");
        }
        for runs in [
            vec![failed(name), failed("test")],
            vec![failed(name), failed("test"), run("lint", "queued", None)],
            vec![failed(name), cancelled("test")],
        ] {
            assert_eq!(MainState::of(&runs, &[]), MainState::Failing, "{runs:?}");
        }
        assert_eq!(
            MainState::of(&[cancelled(name), going.clone()], &[]),
            MainState::Pending,
            "a cancelled run alone may yet be superseded"
        );
    }
    // Close is not enough: a name this build does not know is a build or a test.
    for name in [
        "Audit",
        "a11y audit",
        "audit / build",
        "cargo-deny bans licenses sources",
        "gitleaks",
    ] {
        assert_eq!(
            MainState::of(&[failed(name)], &[]),
            MainState::Failing,
            "{name}"
        );
    }
    let status = CheckRun {
        app: None,
        ..failed("audit")
    };
    assert_eq!(MainState::of(&[status], &[]), MainState::Failing);
}

#[test]
fn every_job_of_the_bun_audit_workflow_is_a_security_check() {
    let fix = CheckRun {
        suite: Some(70),
        ..run("Open the fix PR", "completed", Some("failure"))
    };
    let of = |check: &CheckRun, name| {
        MainState::of(std::slice::from_ref(check), &[workflow(name, "completed")])
    };
    assert_eq!(of(&fix, "bun audit"), MainState::Audit);
    // A workflow named audit may hold a build, so there only the job's own name counts.
    assert_eq!(of(&fix, "audit"), MainState::Failing);
    let elsewhere = CheckRun {
        suite: Some(80),
        ..fix.clone()
    };
    assert_eq!(of(&elsewhere, "bun audit"), MainState::Failing);
    let unlinked = CheckRun { suite: None, ..fix };
    assert_eq!(of(&unlinked, "bun audit"), MainState::Failing);
}

#[test]
fn a_main_still_checked_keeps_how_the_last_finished_one_ended() {
    let queued = WorkflowRun {
        started: Some(2_000),
        ..workflow("check", "queued")
    };
    let earlier = WorkflowRun {
        started: Some(1_000),
        ..workflow("check", "in_progress")
    };
    let read = |checks: &[CheckRun], workflows: &[WorkflowRun], before: Option<&Main>| {
        Main::read("42fdcd8".to_owned(), checks, workflows, before)
    };
    let going = [run("test", "in_progress", None)];
    let red = read(&[run("test", "completed", Some("failure"))], &[], None);
    assert_eq!(
        (red.state, red.since, red.last),
        (MainState::Failing, None, None)
    );

    let running = read(&going, &[queued.clone(), earlier], Some(&red));
    assert_eq!(
        (
            running.state,
            running.unfinished,
            running.since,
            running.last
        ),
        (
            MainState::Pending,
            true,
            Some(1_000),
            Some(MainState::Failing)
        )
    );
    // An audit that failed before the builds ended says nothing of them.
    let audit = read(
        &[going[0].clone(), run("audit", "completed", Some("failure"))],
        std::slice::from_ref(&queued),
        Some(&running),
    );
    assert_eq!(audit.state, MainState::Audit);
    let next = read(&going, std::slice::from_ref(&queued), Some(&audit));
    assert_eq!(next.last, Some(MainState::Failing));

    let green = read(
        &[run("test", "completed", Some("success"))],
        &[],
        Some(&next),
    );
    assert_eq!((green.state, green.last), (MainState::Passing, None));
    let again = read(&going, &[queued], Some(&green));
    assert_eq!(again.last, Some(MainState::Passing));
    assert_eq!(read(&going, &[], None).last, None, "never seen finished");
}

#[test]
fn main_whose_failed_runs_were_rerun_is_read_by_the_reruns() {
    let numbered = |id, conclusion| CheckRun {
        id,
        ..run("test", "completed", Some(conclusion))
    };
    let rerun = [numbered(1, "failure"), numbered(2, "success")];
    assert_eq!(MainState::of(&rerun, &[]), MainState::Passing);
    let superseded = [numbered(3, "cancelled"), numbered(4, "success")];
    assert_eq!(MainState::of(&superseded, &[]), MainState::Passing);
}

#[test]
fn runners_are_busy_idle_or_offline() {
    assert_eq!(RunnerState::of("online", true), RunnerState::Busy);
    assert_eq!(RunnerState::of("online", false), RunnerState::Idle);
    assert_eq!(RunnerState::of("offline", true), RunnerState::Offline);
}

#[test]
fn only_an_owner_and_a_name_make_a_repo() {
    assert!(is_repo("acme/shop.rs"));
    for bad in ["acme", "acme/", "/shop", "acme/shop/x", "acme/sh op"] {
        assert!(!is_repo(bad), "{bad}");
    }
}

#[test]
fn each_watched_repo_with_ci_on_main_is_a_row_or_a_green_count() {
    let repos = vec![
        RepoCi {
            repo: "acme/web".to_owned(),
            ..shop_main(MainState::Passing)
        },
        shop_main(MainState::Failing),
        RepoCi {
            repo: "acme/api".to_owned(),
            ..shop_main(MainState::Pending)
        },
        RepoCi {
            repo: "acme/docs".to_owned(),
            ..shop()
        },
    ];
    let feed = feed(Ci {
        repos,
        ..ci(shop())
    });

    assert_eq!(
        rows(&feed, "ci"),
        json!([
            {"kind": "text", "label": "acme/shop", "text": "red", "tone": "critical"},
            {"kind": "text", "label": "acme/api", "text": "running", "tone": "busy"},
        ]),
        "acme/docs answered with no CI on main, and is fine: {feed}"
    );
    assert_eq!(
        find(&feed, "sections", "ci")["green"],
        1,
        "acme/web is green, and only a count: {feed}"
    );
    let chip = find(&feed, "glance", "ci");
    assert_eq!(
        (&chip["text"], &chip["tone"]),
        (&json!("1 red"), &json!("critical"))
    );
    assert_eq!(chip["label"], cockpit::glyph::CI.to_string());
}

#[test]
fn the_chip_is_all_green_once_every_main_is() {
    let snapshot = snapshot(ci(shop_main(MainState::Passing)));
    let feed = cockpit::feed(&snapshot);
    let chip = feed.glance.iter().find(|chip| chip.id == "ci");
    assert_eq!(chip.map(|chip| chip.text.as_str()), Some("all green"));
    assert!(
        cockpit::line(&feed).ends_with(" · ci all green"),
        "{feed:?}"
    );
}

#[test]
fn without_watched_repos_the_ci_section_is_empty_and_has_no_chip() {
    let snapshot = snapshot(Ci::default());
    let feed = cockpit::feed(&snapshot);
    assert!(feed.glance.iter().all(|chip| chip.id != "ci"));
    let ci = feed.sections.iter().find(|section| section.id == "ci");
    assert_eq!(ci.map(|ci| ci.rows().len()), Some(0));
    assert!(!cockpit::line(&feed).contains(" ci "), "{feed:?}");
}

#[test]
fn a_failed_read_keeps_the_last_counts_stale_since_the_last_good_answer_and_github_unreachable() {
    let mut repo = shop_main(MainState::Passing);
    repo.error = Some("gh: API rate limit exceeded (HTTP 403)".to_owned());
    let feed = feed(ci(repo));
    let card = find(&feed, "sections", "ci");
    assert_eq!(card["error"], "github unreachable");
    assert_eq!(
        card["stale_since"],
        Timestamp::from_unix_millis(minutes_ago(1)).to_string()
    );
    // Its last known main was green: a count, not a row, stale with it.
    assert_eq!((&card["rows"], &card["green"]), (&json!([]), &json!(1)));
    assert_eq!(
        system(&feed, "github"),
        json!({"kind": "text", "label": "github", "text": "down", "tone": "critical"})
    );
}

#[test]
fn a_repo_that_never_answered_has_no_rows_to_be_stale() {
    let repo = RepoCi {
        repo: "acme/shop".to_owned(),
        error: Some("gh: Bad credentials (HTTP 401)".to_owned()),
        ..RepoCi::default()
    };
    let feed = feed(ci(repo));
    let card = find(&feed, "sections", "ci");
    assert_eq!(card["error"], "github unreachable");
    assert_eq!(card["rows"], json!([]));
    assert!(card.get("stale_since").is_none(), "{card}");
    assert_eq!(find(&feed, "glance", "ci")["text"], "unknown");
}

#[test]
fn a_config_the_watcher_cannot_read_is_a_read_failed() {
    let feed = feed(Ci {
        error: Some("config.toml: bad".to_owned()),
        ..Ci::default()
    });
    assert_eq!(find(&feed, "sections", "ci")["error"], "read failed");
}

#[test]
fn runners_online_on_a_host_have_no_row_and_none_online_is_down() {
    // Two of three online: the PC's runners are up.
    let up = feed(ci(shop()));
    assert!(system(&up, "pc runners").is_null(), "{up}");
    assert!(
        system(&up, "vps runners").is_null(),
        "none expected there: {up}"
    );
    assert!(system(&up, "github").is_null(), "{up}");

    let mut offline = shop();
    offline.runners = vec![runner(1, RunnerState::Offline)];
    let down = feed(ci(offline));
    assert_eq!(system(&down, "pc runners")["text"], "down", "{down}");
    assert_eq!(find(&down, "glance", "systems")["text"], "1 down", "{down}");

    // Before GitHub has answered, they are unknown, and the chip says so by its tone.
    let unread = feed(ci(RepoCi {
        repo: "acme/shop".to_owned(),
        ..RepoCi::default()
    }));
    assert_eq!(system(&unread, "pc runners")["text"], "unknown", "{unread}");
    assert_eq!(system(&unread, "github")["text"], "unknown", "{unread}");
    let chip = find(&unread, "glance", "systems");
    assert_eq!(
        (&chip["text"], &chip["tone"]),
        (&json!("all up"), &json!("muted"))
    );
}

#[test]
fn the_vps_runners_are_told_from_the_pcs_by_their_name_prefix() {
    let mut repo = shop();
    repo.runners = vec![
        runner(1, RunnerState::Busy),
        Runner {
            id: 9,
            name: "ci-v1-20261123".to_owned(),
            state: RunnerState::Offline,
        },
    ];
    let mut snapshot = snapshot(ci(repo));
    snapshot.vps_runners = vec!["ci-v".to_owned()];
    let feed = serde_json::to_value(cockpit::feed(&snapshot)).unwrap_or(Value::Null);

    assert!(system(&feed, "pc runners").is_null(), "{feed}");
    assert_eq!(
        system(&feed, "vps runners"),
        json!({"kind": "text", "label": "vps runners", "text": "down", "tone": "critical"})
    );

    // A VPS that lists no runner at all is down too, once one is expected there.
    snapshot.ci = ci(shop());
    let feed = serde_json::to_value(cockpit::feed(&snapshot)).unwrap_or(Value::Null);
    assert_eq!(system(&feed, "vps runners")["text"], "down", "{feed}");
}

#[test]
fn jobs_on_the_vps_alone_miss_no_ci_slice_here() {
    let on = |runner: &str| Job {
        runner: Some(runner.to_owned()),
        labels: vec!["self-hosted".to_owned()],
        ..job(70, "in_progress", minutes_ago(12))
    };
    let mut repo = shop();
    repo.jobs = vec![on("ci-v1-7")];
    repo.finished = vec![on("ci-v2-6")];
    let mut ci = Ci {
        expected: 0,
        vps_runners: vec!["ci-v".to_owned()],
        no_slice: true,
        ..ci(repo)
    };
    assert!(!ci.slice_missing());

    ci.repos[0].finished.push(on("ci-2"));
    assert!(ci.slice_missing());
}

#[test]
fn the_status_screen_sums_the_ci_in_one_line() {
    let mut repo = shop();
    repo.jobs = vec![job(70, "queued", minutes_ago(12))];
    repo.error = Some("timeout".to_owned());
    let status = Status {
        doctor: None,
        trials: Vec::new(),
        host: Default::default(),
        now: now(),
        lab: status::Lab::default(),
        review: Vec::new(),
        review_queue: Vec::new(),
        claude: Claude::default(),
        codex: Default::default(),
        agy: Default::default(),
        waits: Vec::new(),
        ci: ci(repo),
        github: Default::default(),
    };
    let screen = status::screen(&status);
    let at = screen
        .iter()
        .position(|row| row.starts_with("ci: "))
        .unwrap_or(0);
    let row = &screen[at];
    assert!(
        row.starts_with("ci: stale 1m · 2/4 busy, 1 offline, 1 missing"),
        "the runners before the queue the screen cuts: {screen:#?}"
    );
    assert!(row.chars().count() <= 80, "{row}");
    assert!(
        !screen[at + 1..].iter().any(|row| row.starts_with("  ")),
        "one row: {screen:#?}"
    );
}

#[test]
fn a_remote_on_github_names_its_repo_in_each_way_git_writes_one() {
    for url in [
        "git@github.com:acme/shop.git",
        "git@github.com:acme/shop",
        "https://github.com/acme/shop.git",
        "https://github.com/acme/shop/",
        "ssh://git@github.com/acme/shop.git",
        "https://user@github.com/acme/shop",
    ] {
        assert_eq!(github_repo(url).as_deref(), Some("acme/shop"), "{url}");
    }
    for url in [
        "git@gitlab.com:acme/shop.git",
        "https://github.com/acme",
        "https://github.com/acme/shop/tree/main",
        "/srv/git/shop.git",
        "",
    ] {
        assert_eq!(github_repo(url), None, "{url}");
    }
}

/// acme/shop with main's latest head at `42fdcd84…` in `state`.
fn shop_main(state: MainState) -> RepoCi {
    RepoCi {
        main: Some(Main {
            sha: "42fdcd84aa0b1c2d3e4f5a6b7c8d9e0f1a2b3c4d".to_owned(),
            state,
            unfinished: false,
            since: None,
            last: None,
        }),
        ..shop()
    }
}

#[test]
fn a_red_main_is_loud_on_the_chip_the_row_the_line_and_the_status_screen() {
    let snapshot = snapshot(ci(shop_main(MainState::Failing)));
    let built = cockpit::feed(&snapshot);
    let feed = serde_json::to_value(&built).unwrap_or(Value::Null);

    let chip = find(&feed, "glance", "ci");
    assert_eq!(
        (&chip["text"], &chip["tone"]),
        (&json!("1 red"), &json!("critical"))
    );
    assert_eq!(
        rows(&feed, "ci"),
        json!([{"kind": "text", "label": "acme/shop", "text": "red", "tone": "critical"}])
    );
    assert!(cockpit::line(&built).ends_with(" · ci 1 red"), "{feed}");
}

#[test]
fn a_main_that_is_not_red_shows_its_sha_before_the_runners() {
    let green = ci(shop_main(MainState::Passing));
    assert_eq!(
        green.summary(now()),
        "main green shop@42fdcd8 · 2/4 busy, 1 offline, 1 missing · none queued"
    );
    let mut running = shop_main(MainState::Pending);
    if let Some(main) = running.main.as_mut() {
        main.since = Some(minutes_ago(12));
        main.last = Some(MainState::Failing);
    }
    let audit = RepoCi {
        repo: "acme/web".to_owned(),
        ..shop_main(MainState::Audit)
    };
    let both = Ci {
        repos: vec![running, audit],
        ..Ci::default()
    }
    .summary(now());
    assert!(
        both.starts_with("main audit web@42fdcd8 · main running 12m shop@42fdcd8, was red · "),
        "{both}"
    );
    assert_eq!(
        ci(shop()).summary(now()),
        "2/4 busy, 1 offline, 1 missing · none queued",
        "a repo whose main was never read shows none"
    );
}

#[test]
fn a_head_with_an_unfinished_workflow_run_is_pending_unless_a_check_failed_already() {
    let queued = [workflow("check", "queued")];
    let cases = [
        (
            run("lint", "completed", Some("success")),
            MainState::Pending,
        ),
        // A cancelled run alone may yet be superseded by the queued one.
        (
            run("lint", "completed", Some("cancelled")),
            MainState::Pending,
        ),
        (
            run("lint", "completed", Some("failure")),
            MainState::Failing,
        ),
    ];
    for (check, state) in cases {
        let runs = std::slice::from_ref(&check);
        assert_eq!(MainState::of(runs, &queued), state, "{check:?}");
    }
}

#[test]
fn a_repo_needs_watching_while_mains_head_has_an_unfinished_workflow_run() {
    let quiet = RepoCi {
        jobs: Vec::new(),
        ..shop_main(MainState::Pending)
    };
    // Pending with no run to wait on, as a repo without CI reads, is nothing to watch.
    assert!(!quiet.needs_watching());
    let mut waiting = quiet;
    if let Some(main) = waiting.main.as_mut() {
        main.unfinished = true;
    }
    assert!(waiting.needs_watching());
}
