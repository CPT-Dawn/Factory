//! The CI watcher: the daemon reads each configured repo's self-hosted runner fleet, its queued
//! and running jobs and its main's checks, against a fake GitHub behind
//! the fake `gh`, once as the daemon starts and then only while something needs watching.

use serde_json::{Value, json};

use crate::support::github::{FORBIDDEN, FakeGitHub, HEAD, Job, MAIN_HEAD, TIMED_OUT, TOO_FAST};
use crate::support::seed;
use crate::support::world::poll_until;
use crate::support::{Sandbox, finish, spawn, stop_daemon};

/// A sandbox whose `~/Kode` holds CPT-Dawn/shop, its CI watched with `expected` runners, on a clock a test
/// moves with [`move_clock`].
fn watching(expected: u32) -> Sandbox {
    let sandbox = Sandbox::new();
    let skew = sandbox.path("clock-skew");
    let sandbox = sandbox
        .env("FACTORY_CLOCK_SKEW_FILE", &skew)
        .env("FACTORY_LOOK_MS", "200");
    let config = sandbox.path("config/factory");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("config.toml"),
        format!("[ci]\npoll = \"1s\"\nexpected = {expected}\n"),
    )
    .unwrap();
    sandbox.kode_repo("shop", "https://github.com/CPT-Dawn/shop.git");
    sandbox
}

fn status(sandbox: &Sandbox) -> Value {
    let out = sandbox.factory(&["status", "--json"]);
    assert_eq!(out.code, 0, "{out:?}");
    serde_json::from_str(&out.stdout).unwrap()
}

/// What `factory status --json` shows of CPT-Dawn/shop's CI once the watcher has read it.
fn shop(sandbox: &Sandbox) -> Value {
    let mut seen = Value::Null;
    assert!(
        poll_until(|| {
            seen = status(sandbox)["ci"]["repos"][0].clone();
            !seen["seen"].is_null()
        }),
        "never read: {seen}"
    );
    seen
}

#[test]
fn status_shows_the_fleet_the_watcher_read() {
    let sandbox = watching(4);
    let github = FakeGitHub::install(&sandbox);
    github.runners(&[
        (1, "ci-1", "online", true),
        (2, "ci-2", "online", false),
        (3, "ci-3", "offline", false),
    ]);

    let shop = shop(&sandbox);

    assert_eq!(status(&sandbox)["ci"]["expected"], 4);
    assert_eq!(shop["repo"], "CPT-Dawn/shop");
    assert_eq!(shop["error"], Value::Null, "{shop}");
    assert_eq!(
        shop["runners"],
        json!([
            {"id": 1, "name": "ci-1", "state": "busy"},
            {"id": 2, "name": "ci-2", "state": "idle"},
            {"id": 3, "name": "ci-3", "state": "offline"},
        ]),
        "{shop}"
    );
}

#[test]
fn a_checkouts_remotes_are_its_own_whatever_git_dir_the_daemon_inherited() {
    let sandbox = watching(4);
    FakeGitHub::install(&sandbox);
    let elsewhere = sandbox.repo();
    sandbox.git(
        &elsewhere,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/CPT-Dawn/other.git",
        ],
    );
    // This status starts the daemon, which inherits what a git hook hands on.
    let mut cmd = sandbox.factory_command(&["status", "--json"]);
    cmd.env("GIT_DIR", elsewhere.join(".git"));
    let started = finish(spawn(cmd));
    assert_eq!(started.code, 0, "{started:?}");

    assert_eq!(shop(&sandbox)["repo"], "CPT-Dawn/shop");
}

/// What `factory status --json` shows of CPT-Dawn/shop once `what` holds of it.
fn shop_when(sandbox: &Sandbox, what: impl Fn(&Value) -> bool) -> Value {
    let mut seen = Value::Null;
    assert!(
        poll_until(|| {
            seen = status(sandbox)["ci"]["repos"][0].clone();
            what(&seen)
        }),
        "never so: {seen}"
    );
    seen
}

/// Moves the daemon's clock to `secs` seconds past the system's.
fn move_clock(sandbox: &Sandbox, secs: u64) {
    std::fs::write(sandbox.path("clock-skew"), secs.to_string()).unwrap();
}

/// How many times the watcher has read CPT-Dawn/shop, its runners first.
fn whole_reads(github: &FakeGitHub, sandbox: &Sandbox) -> usize {
    github
        .watcher_reads(sandbox)
        .iter()
        .filter(|path| path.contains("/actions/runners?"))
        .count()
}

/// What `factory status --json` shows of the CI once the watcher has read CPT-Dawn/shop and found
/// nothing left to watch: it reads next when nothing is due, only when a wait wakes it.
fn idle(sandbox: &Sandbox) -> Value {
    let mut ci = Value::Null;
    assert!(
        poll_until(|| {
            ci = status(sandbox)["ci"].clone();
            !ci["repos"][0]["seen"].is_null() && ci["next"].is_null()
        }),
        "never idle: {ci}"
    );
    ci
}

/// Waits until the watcher has read CPT-Dawn/shop and set when it reads next.
fn awaits_next_read(sandbox: &Sandbox) -> Value {
    let mut ci = Value::Null;
    assert!(
        poll_until(|| {
            ci = status(sandbox)["ci"].clone();
            !ci["next"].is_null()
        }),
        "no next read: {ci}"
    );
    ci
}

/// The watcher's reads of CPT-Dawn/shop's runners that sent the ETag of the last answer.
fn conditional_runner_reads(sandbox: &Sandbox) -> usize {
    sandbox
        .calls("gh")
        .iter()
        .filter(|call| call.iter().any(|arg| arg.contains("/actions/runners?")))
        .filter(|call| call.iter().any(|arg| arg.starts_with("If-None-Match: ")))
        .count()
}

/// When the watcher last ended a read of CPT-Dawn/shop, as `factory status --json` shows it.
fn seen(sandbox: &Sandbox) -> Value {
    status(sandbox)["ci"]["repos"][0]["seen"].clone()
}

/// Waits until a read that ended after `before` was seen has ended whole: the repo's `seen`
/// moves only once all of its read is done, main last, while counting paths can stop
/// short of it.
fn await_whole_read(sandbox: &Sandbox, before: &Value) {
    assert!(
        poll_until(|| seen(sandbox) != *before),
        "no read ended after {before}"
    );
}

/// Moves the daemon's clock `secs` seconds past the system's, then waits until the read that
/// wakes has ended whole, the repo read `count` times in all.
fn reads_again_after(github: &FakeGitHub, sandbox: &Sandbox, secs: u64, count: usize) {
    let before = seen(sandbox);
    move_clock(sandbox, secs);
    await_whole_read(sandbox, &before);
    assert_eq!(
        whole_reads(github, sandbox),
        count,
        "{:?}",
        github.watcher_reads(sandbox)
    );
}

/// The cockpit feed's CI chip and section, the feed checked against the pinned schema.
fn bar_ci(sandbox: &Sandbox) -> (Value, Value) {
    let feed = crate::cockpit::feed(sandbox);
    (
        crate::cockpit::chip(&feed, "ci").clone(),
        crate::cockpit::section(&feed, "ci").clone(),
    )
}

/// The cockpit's CI row of CPT-Dawn/shop: `green`, `red` or `unknown`.
fn shop_row(card: &Value) -> Value {
    card["rows"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["label"] == "CPT-Dawn/shop"))
        .cloned()
        .unwrap_or(Value::Null)
}

#[test]
fn an_idle_factory_reads_github_once_at_start_and_then_once_an_hour() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    github.runners(&[(1, "ci-1", "online", false), (2, "ci-2", "online", false)]);
    github.main_checks(&[(801, "ci", "completed", Some("failure"))]);

    // The daemon reads each repo once as it starts, main too, so the fleet and a red main
    // show on an idle night (#79), not only once something wakes a read.
    let first = idle(&sandbox);
    assert_eq!(
        first["repos"][0]["runners"].as_array().map(Vec::len),
        Some(2),
        "{first}"
    );
    assert_eq!(first["repos"][0]["main"]["state"], "failing", "{first}");
    let (chip, card) = bar_ci(&sandbox);
    assert_eq!(
        shop_row(&card),
        json!({"kind": "text", "label": "CPT-Dawn/shop", "text": "red", "tone": "critical"}),
        "{card}"
    );
    assert_eq!(chip["text"], "1 red", "{chip}");
    let at_start = github.watcher_reads(&sandbox);
    assert!(
        at_start.ends_with(&[
            "repos/CPT-Dawn/shop/branches/main".to_owned(),
            format!("repos/CPT-Dawn/shop/actions/runs?head_sha={MAIN_HEAD}&per_page=100"),
        ]),
        "main is read once at start: {at_start:?}"
    );

    // With no wait, no job and no unfinished run on main, no read is due after that.
    for minutes in [1, 3, 10] {
        move_clock(&sandbox, minutes * 60);
        assert!(status(&sandbox)["ci"]["next"].is_null());
    }
    assert_eq!(github.watcher_reads(&sandbox), at_start);

    // A wait on a pull request wakes one read, which finds nothing to watch.
    // The wait's own read of its head runs beside that read, and here ends after it.
    github.checks(&[(1, "test", "completed", Some("success"))]);
    github.hold_pull();
    let wait = spawn(sandbox.factory_command(&["wait", "ci", "12"]));
    // One whole read, main last (its head, then that head's workflow runs): a wait reads
    // main too.
    await_whole_read(&sandbox, &first["repos"][0]["seen"]);
    github.answer_pull();
    assert_eq!(finish(wait).code, 0);
    idle(&sandbox);
    let reads = github.watcher_reads(&sandbox);
    assert_eq!(reads[..at_start.len()], at_start[..], "{reads:?}");
    let woken: Vec<_> = reads[at_start.len()..]
        .iter()
        .filter(|path| !path.contains(HEAD))
        .cloned()
        .collect();
    assert!(
        woken.ends_with(&[
            "repos/CPT-Dawn/shop/branches/main".to_owned(),
            format!("repos/CPT-Dawn/shop/actions/runs?head_sha={MAIN_HEAD}&per_page=100"),
        ]),
        "{reads:?}"
    );
    for minutes in [13, 20, 50] {
        move_clock(&sandbox, minutes * 60);
        assert!(status(&sandbox)["ci"]["next"].is_null());
    }
    assert_eq!(github.watcher_reads(&sandbox), reads);

    // An hour unread, it is read whole once more, so a main that broke since shows.
    github.main_checks(&[(802, "ci", "completed", Some("success"))]);
    move_clock(&sandbox, 75 * 60);
    let shop = shop_when(&sandbox, |shop| shop["main"]["state"] == "passing");
    assert_eq!(shop["error"], Value::Null, "{shop}");
    assert_eq!(whole_reads(&github, &sandbox), 3);
}

#[test]
fn the_watcher_reads_each_minute_while_a_job_runs_and_stops_once_none_does() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    let running = Job {
        id: 70,
        name: "test",
        status: "in_progress",
        conclusion: None,
        created: "2026-01-01T10:00:00Z",
        started: Some("2026-01-01T10:02:00Z"),
        completed: None,
        runner: Some("ci-1"),
        labels: &[],
    };
    github.workflow_runs("in_progress", &[7]);
    github.jobs(7, &[running]);

    let ci = awaits_next_read(&sandbox);
    assert_eq!(
        whole_reads(&github, &sandbox),
        1,
        "a minute has not passed: {ci}"
    );
    assert_eq!(
        conditional_runner_reads(&sandbox),
        0,
        "nothing to send back yet"
    );

    reads_again_after(&github, &sandbox, 61, 2);
    assert_eq!(
        conditional_runner_reads(&sandbox),
        1,
        "the second read sends back the first answer's ETag"
    );

    // A restarted daemon resumes the watch from what it kept, with no wait to wake it.
    stop_daemon(&sandbox);
    github.workflow_runs("in_progress", &[]);
    github.jobs(
        7,
        &[Job {
            status: "completed",
            conclusion: Some("success"),
            completed: Some("2026-01-01T10:07:00Z"),
            ..running
        }],
    );
    shop_when(&sandbox, |shop| shop["jobs"] == json!([]));

    // Nothing is left to watch.
    idle(&sandbox);
    for minutes in [3, 10] {
        move_clock(&sandbox, minutes * 60);
        assert!(status(&sandbox)["ci"]["next"].is_null());
    }
    assert_eq!(whole_reads(&github, &sandbox), 3);
}

#[test]
fn every_page_of_a_long_list_is_asked_again_with_its_own_etag() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    // Main's head has 150 checks, two pages, and a queued run that keeps the watcher reading.
    github.push_main(HEAD);
    github.head_workflow_runs(HEAD, &[(46190337023, "queued")]);
    let names: Vec<String> = (1..=150).map(|id| format!("shard-{id}")).collect();
    let runs: Vec<_> = names
        .iter()
        .zip(1..)
        .map(|(name, id)| {
            (
                id,
                name.as_str(),
                "completed",
                Some("success"),
                "github-actions",
            )
        })
        .collect();
    github.runs(&runs);
    let second_pages = || {
        sandbox
            .calls("gh")
            .iter()
            .filter(|call| {
                call.iter()
                    .any(|arg| arg.contains("/check-runs?per_page=100&page=2"))
            })
            .filter(|call| call.iter().any(|arg| arg.starts_with("If-None-Match: ")))
            .count()
    };

    awaits_next_read(&sandbox);
    let before = second_pages();
    reads_again_after(&github, &sandbox, 61, 2);
    assert!(
        poll_until(|| second_pages() > before),
        "the second page went out with no ETag"
    );
    assert_eq!(shop(&sandbox)["main"]["state"], "pending");
}

/// `factory status --json`'s room, checked to be the available memory less its parts:
/// there is no kvm floor among them (#226).
fn room(sandbox: &Sandbox) -> Value {
    let room = status(sandbox)["lab"]["room"].clone();
    let part = |key: &str| {
        room[key]
            .as_i64()
            .unwrap_or_else(|| panic!("no {key}: {room}"))
    };
    assert_eq!(
        part("free_mb"),
        part("available_mb") - part("ci_headroom_mb") - part("stacks_mb") - part("emulators_mb"),
        "{room}"
    );
    assert!(room.get("kvm_floor_mb").is_none(), "{room}");
    room
}

#[test]
fn a_kvm_job_is_counted_once_at_its_class_booking_with_no_kvm_floor() {
    // The CI slice may grow by 20 GB.
    let sandbox = watching(2);
    crate::lab::ci_slice(&sandbox, 21 * 1024, 0);
    let github = FakeGitHub::install(&sandbox);
    github.checks(&[(1, "test", "completed", Some("success"))]);
    let mobile = Job {
        id: 71,
        name: "e2e-mobile",
        status: "queued",
        conclusion: None,
        created: "2026-01-01T10:00:00Z",
        started: None,
        completed: None,
        runner: None,
        labels: &["self-hosted", "kvm"],
    };
    github.workflow_runs("queued", &[7]);
    github.jobs(7, &[mobile]);

    assert_eq!(sandbox.factory(&["wait", "ci", "12"]).code, 0);
    shop(&sandbox);
    let queued = room(&sandbox);

    // The 8 GB booking alone, where a 9.5 GB kvm floor used to come on top (ADR 0006).
    assert_eq!(queued["ci_headroom_mb"], 8192, "{queued}");
}

#[test]
fn a_ci_job_books_what_the_runner_said_its_namesakes_held() {
    let sandbox = watching(2);
    crate::lab::ci_slice(&sandbox, 21 * 1024, 0);
    let github = FakeGitHub::install(&sandbox);
    github.checks(&[(1, "test", "completed", Some("success"))]);
    let smoke = Job {
        id: 71,
        name: "smoke (driver)",
        status: "queued",
        conclusion: None,
        created: "2026-01-01T10:00:00Z",
        started: None,
        completed: None,
        runner: None,
        labels: &["self-hosted", "kvm"],
    };
    let never_measured = Job {
        id: 72,
        name: "check",
        labels: &["self-hosted", "small"],
        ..smoke
    };
    github.workflow_runs("queued", &[7]);
    github.jobs(7, &[smoke, never_measured]);
    assert_eq!(sandbox.factory(&["wait", "ci", "12"]).code, 0);
    shop(&sandbox);

    // As the runner logs it when the job's container exits.
    let logged = sandbox.factory(&[
        "log",
        "ci-job-end",
        "repo=CPT-Dawn/shop",
        "job=smoke (driver)",
        "held_mb=6144",
    ]);
    assert_eq!(logged.code, 0, "{logged:?}");

    let needs = status(&sandbox)["lab"]["needs"]["needs"].clone();
    assert_eq!(
        needs,
        json!([{"kind": "ci", "of": "CPT-Dawn/shop", "job": "smoke (driver)", "need_mb": 6144, "measured": 1}]),
        "{needs}"
    );
    // The smoke at what was measured and check at its class's default, less what the slice
    // holds already.
    let queued = room(&sandbox);
    assert_eq!(queued["ci_headroom_mb"], 6144 + 2560, "{queued}");
    crate::lab::ci_slice(&sandbox, 21 * 1024, 1024);
    let queued = room(&sandbox);
    assert_eq!(queued["ci_headroom_mb"], 5 * 1024 + 2560, "{queued}");

    // GitHub takes a repo's name in any case, and so may the checkout's remote or the runner.
    let logged = sandbox.factory(&[
        "log",
        "ci-job-end",
        "repo=cpt-dawn/shop",
        "job=smoke (driver)",
        "held_mb=7168",
    ]);
    assert_eq!(logged.code, 0, "{logged:?}");
    let needs = status(&sandbox)["lab"]["needs"]["needs"].clone();
    assert_eq!(
        needs,
        json!([{"kind": "ci", "of": "CPT-Dawn/shop", "job": "smoke (driver)", "need_mb": 7168, "measured": 2}]),
        "{needs}"
    );
    let queued = room(&sandbox);
    assert_eq!(queued["ci_headroom_mb"], 6 * 1024 + 2560, "{queued}");
}

#[test]
fn each_jobs_queued_started_and_finished_times_are_stored() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    github.checks(&[(1, "test", "completed", Some("success"))]);
    let queued = Job {
        id: 70,
        name: "test",
        status: "queued",
        conclusion: None,
        created: "2026-01-01T10:00:00Z",
        // GitHub sets started_at on a job that still waits.
        started: Some("2026-01-01T10:00:00Z"),
        completed: None,
        runner: None,
        labels: &[],
    };
    github.workflow_runs("queued", &[7]);
    github.jobs(7, &[queued]);

    assert_eq!(sandbox.factory(&["wait", "ci", "12"]).code, 0);
    let shop = shop(&sandbox);
    assert_eq!(
        shop["jobs"],
        json!([{
            "id": 70, "run_id": 7, "name": "test", "status": "queued", "conclusion": null,
            "runner": null, "queued": 1_767_261_600_000_i64, "started": null, "finished": null,
        }]),
        "{shop}"
    );

    github.workflow_runs("queued", &[]);
    github.workflow_runs("in_progress", &[7]);
    let running = Job {
        status: "in_progress",
        started: Some("2026-01-01T10:02:00Z"),
        runner: Some("ci-1"),
        ..queued
    };
    github.jobs(7, &[running]);
    reads_again_after(&github, &sandbox, 61, 2);

    // The run is no longer active, but its job was: its end is still read.
    github.workflow_runs("in_progress", &[]);
    github.jobs(
        7,
        &[Job {
            status: "completed",
            conclusion: Some("success"),
            completed: Some("2026-01-01T10:07:00Z"),
            ..running
        }],
    );
    move_clock(&sandbox, 122);
    let finished = json!([{
        "id": 70, "run_id": 7, "name": "test", "status": "completed", "conclusion": "success",
        "runner": "ci-1", "queued": 1_767_261_600_000_i64, "started": 1_767_261_720_000_i64,
        "finished": 1_767_262_020_000_i64,
    }]);
    let shop = shop_when(&sandbox, |shop| shop["finished"] != json!([]));
    assert_eq!(shop["jobs"], json!([]), "{shop}");
    assert_eq!(shop["finished"], finished, "{shop}");

    // The times are kept across a restart.
    stop_daemon(&sandbox);
    assert_eq!(status(&sandbox)["ci"]["repos"][0]["finished"], finished);
}

#[test]
fn a_run_that_queued_and_completed_between_two_reads_keeps_its_jobs_times() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    // A queued run on main's head keeps the watcher reading.
    github.head_workflow_runs(MAIN_HEAD, &[(46190337023, "queued")]);
    awaits_next_read(&sandbox);

    // Never queued nor in progress at a read: only the latest runs updated since the last one
    // name it. An older run is not read again.
    let lint = Job {
        id: 80,
        name: "lint",
        status: "completed",
        conclusion: Some("failure"),
        created: "2026-01-01T10:00:00Z",
        started: Some("2026-01-01T10:00:30Z"),
        completed: Some("2026-01-01T10:01:00Z"),
        runner: Some("ci-2"),
        labels: &[],
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let now = factory_core::timestamp::Timestamp::from_unix_millis(
        i64::try_from(now.as_millis()).unwrap(),
    )
    .to_string();
    github.latest_runs(&[(8, &now), (9, "2026-01-01T09:00:00Z")]);
    github.jobs(9, &[Job { id: 90, ..lint }]);
    github.jobs(8, &[lint]);
    move_clock(&sandbox, 61);
    let shop = shop_when(&sandbox, |shop| shop["finished"] != json!([]));
    let reads = github.watcher_reads(&sandbox);
    assert!(
        reads
            .iter()
            .any(|path| path.ends_with("/runs/8/jobs?filter=all&per_page=100")),
        "{reads:?}"
    );
    assert!(
        !reads.iter().any(|path| path.contains("/runs/9/")),
        "a run not updated since: {reads:?}"
    );
    assert_eq!(
        shop["finished"],
        json!([{
            "id": 80, "run_id": 8, "name": "lint", "status": "completed",
            "conclusion": "failure", "runner": "ci-2", "queued": 1_767_261_600_000_i64,
            "started": 1_767_261_630_000_i64, "finished": 1_767_261_660_000_i64,
        }]),
        "{shop}"
    );
}

#[test]
fn the_daily_prune_forgets_old_completed_jobs_but_each_repos_latest_ten() {
    let recent = (jiff::Timestamp::now() - jiff::SignedDuration::from_mins(10)).to_string();
    // Eleven recent jobs: both old ones go. Two recent: the latest eight old ones stay.
    for recents in [11, 2] {
        let sandbox = watching(0);
        let github = FakeGitHub::install(&sandbox);
        let old = 13 - recents;
        let jobs: Vec<Job> = (1..=13)
            .map(|id| {
                let at = if id <= old {
                    "2026-01-01T10:00:00Z"
                } else {
                    &recent
                };
                Job {
                    id,
                    name: "gate",
                    status: "completed",
                    conclusion: Some("success"),
                    created: at,
                    started: Some(at),
                    completed: Some(at),
                    runner: None,
                    labels: &[],
                }
            })
            .collect();
        github.latest_runs(&[(7, &recent)]);
        github.jobs(7, &jobs);

        let latest = shop_when(&sandbox, |shop| shop["finished"] != json!([]))["finished"].clone();
        assert_eq!(latest.as_array().unwrap().len(), 10, "{latest}");
        move_clock(&sandbox, 86_460);

        let gone = if recents == 11 { 2 } else { 3 };
        let line = format!("factory: prune: forgot {gone} completed CI jobs");
        let log =
            || std::fs::read_to_string(sandbox.path("run/factory/daemon.log")).unwrap_or_default();
        assert!(poll_until(|| log().contains(&line)), "{line}: {}", log());
        assert_eq!(status(&sandbox)["ci"]["repos"][0]["finished"], latest);
    }
}

#[test]
fn a_run_past_the_first_page_of_runs_updated_since_the_last_read_keeps_its_jobs_times() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    // A queued run on main's head keeps the watcher reading.
    github.head_workflow_runs(MAIN_HEAD, &[(46190337023, "queued")]);
    awaits_next_read(&sandbox);

    // A busy minute: a full page of newer runs, and the one that ran lint on the next.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let now = factory_core::timestamp::Timestamp::from_unix_millis(
        i64::try_from(now.as_millis()).unwrap(),
    )
    .to_string();
    let newer: Vec<(u64, &str)> = (1000..1100).map(|id| (id, now.as_str())).collect();
    github.latest_runs(&newer);
    github.latest_runs_page(2, &[(8, &now), (9, "2026-01-01T09:00:00Z")]);
    github.jobs(
        8,
        &[Job {
            id: 80,
            name: "lint",
            status: "completed",
            conclusion: Some("failure"),
            created: "2026-01-01T10:00:00Z",
            started: Some("2026-01-01T10:00:30Z"),
            completed: Some("2026-01-01T10:01:00Z"),
            runner: Some("ci-2"),
            labels: &[],
        }],
    );
    move_clock(&sandbox, 61);
    let shop = shop_when(&sandbox, |shop| shop["finished"] != json!([]));
    assert_eq!(shop["finished"][0]["id"], 80, "{shop}");
    // Page two holds a run created before the last read: no older page is read.
    let reads = github.watcher_reads(&sandbox);
    assert!(
        !reads.iter().any(|path| path.ends_with("&page=3")),
        "{reads:?}"
    );
}

#[test]
fn a_green_repo_is_a_count_not_a_row_and_runners_online_have_no_system_row() {
    let sandbox = watching(4);
    // The machine config names the runners' slice: their jobs are guarded and bounded.
    crate::lab::ci_slice(&sandbox, 21 * 1024, 0);
    let github = FakeGitHub::install(&sandbox);
    github.runners(&[(1, "ci-1", "online", true), (2, "ci-2", "online", false)]);

    shop(&sandbox);

    let feed = crate::cockpit::feed(&sandbox);
    let card = crate::cockpit::section(&feed, "ci");
    assert_eq!(card["title"], "CI");
    assert_eq!(card["rows"], json!([]), "{card}");
    assert_eq!(card["green"], 1, "{card}");
    // One runner busy and one idle are online: the PC's runners are up, and GitHub answers.
    for system in ["pc runners", "github"] {
        assert!(
            crate::cockpit::row(&feed, "systems", system).is_null(),
            "{feed}"
        );
    }
    let line = sandbox.factory(&["cockpit"]);
    assert!(line.stdout.contains(" · ci "), "{line:?}");
}

#[test]
fn the_cockpit_counts_the_queue_its_oldest_wait_and_the_runner_slots() {
    let sandbox = watching(4);
    let github = FakeGitHub::install(&sandbox);
    github.checks(&[(1, "test", "completed", Some("success"))]);
    github.runners(&[(1, "ci-1", "online", true), (2, "ci-2", "online", false)]);
    let queued = Job {
        id: 71,
        name: "e2e-mobile",
        status: "queued",
        conclusion: None,
        created: "2026-01-01T10:00:00Z",
        started: None,
        completed: None,
        runner: None,
        labels: &["self-hosted", "kvm"],
    };
    let newer = Job {
        id: 72,
        created: "2026-01-01T10:05:00Z",
        ..queued
    };
    let running = Job {
        id: 73,
        status: "in_progress",
        started: Some("2026-01-01T10:02:00Z"),
        runner: Some("ci-1"),
        ..queued
    };
    github.workflow_runs("queued", &[7]);
    github.jobs(7, &[queued, newer, running]);

    assert_eq!(sandbox.factory(&["wait", "ci", "12"]).code, 0);
    shop(&sandbox);

    let (_, card) = bar_ci(&sandbox);
    // Two runners listed of four expected: the slots are four.
    assert_eq!(
        (card["jobs"].clone(), card["runners"].clone()),
        (
            json!({"queued": 2, "queued_since": "2026-01-01T10:00:00.000Z", "running": 1}),
            json!({"busy": 1, "idle": 1, "total": 4})
        ),
        "{card}"
    );
}

/// After a good read, a read that fails as `body` does keeps the good numbers, stale since
/// that read, and says why; the next good read clears it.
fn stale_after(body: &str, why: &str) {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    github.runners(&[(1, "ci-1", "online", true), (2, "ci-2", "online", false)]);
    github.checks(&[(1, "test", "completed", Some("failure"))]);
    let good = idle(&sandbox)["repos"][0].clone();

    // Nothing needs watching: a wait wakes each read.
    let wakes_a_read = || assert_eq!(sandbox.factory(&["wait", "ci", "12"]).code, 10);
    github.fail_actions(body);
    move_clock(&sandbox, 61);
    wakes_a_read();
    let mut seen = Value::Null;
    assert!(
        poll_until(|| {
            seen = status(&sandbox)["ci"]["repos"][0].clone();
            !seen["error"].is_null()
        }),
        "the failure never showed: {seen}"
    );
    let error = seen["error"].as_str().unwrap();
    assert!(error.contains(why), "{seen}");
    assert!(
        error.contains("gh auth status"),
        "names a next step: {seen}"
    );
    assert_eq!(seen["seen"], good["seen"]);
    assert_eq!(seen["runners"], good["runners"], "never no runners");
    assert_eq!(seen["main"], good["main"]);

    let (_, card) = bar_ci(&sandbox);
    assert_eq!(card["error"], "github unreachable", "{card}");
    let since =
        factory_core::timestamp::Timestamp::from_unix_millis(good["seen"].as_i64().unwrap());
    assert_eq!(card["stale_since"], since.to_string(), "{card}");
    // Its main's last known state, green: a count, not a row.
    assert_eq!(shop_row(&card), Value::Null, "{card}");
    assert_eq!(card["green"], 1, "{card}");
    // The last known counts stay with it.
    assert_eq!(card["jobs"], json!({"queued": 0, "running": 0}), "{card}");
    assert_eq!(
        card["runners"],
        json!({"busy": 1, "idle": 1, "total": 2}),
        "{card}"
    );

    github.heal_actions();
    move_clock(&sandbox, 122);
    wakes_a_read();
    assert!(
        poll_until(|| status(&sandbox)["ci"]["repos"][0]["error"].is_null()),
        "the good read never cleared it"
    );
    let (_, card) = bar_ci(&sandbox);
    assert!(card["stale_since"].is_null(), "{card}");
    assert!(card["error"].is_null(), "{card}");
}

#[test]
fn a_403_keeps_the_last_good_answer_marked_stale() {
    stale_after(FORBIDDEN, "HTTP 403");
}

/// Seconds since the epoch, `secs` from now.
fn in_secs(secs: i64) -> i64 {
    jiff::Timestamp::now().as_second() + secs
}

/// What `factory status --json` shows of GitHub's budget once its state is `state`.
fn budget_when(sandbox: &Sandbox, state: &str) -> Value {
    let mut github = Value::Null;
    assert!(
        poll_until(|| {
            github = status(sandbox)["github"].clone();
            github["state"] == state
        }),
        "never {state}: {github}"
    );
    github
}

#[test]
fn while_the_limit_holds_nothing_is_asked_and_the_feed_says_so_with_the_last_known_rows() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    github.runners(&[(1, "ci-1", "online", true), (2, "ci-2", "online", false)]);
    github.checks(&[(1, "test", "completed", Some("success"))]);
    let good = idle(&sandbox)["repos"][0].clone();

    let reset = in_secs(3600);
    github.limit_until(reset);
    move_clock(&sandbox, 61);
    let wait = spawn(sandbox.factory_command(&["wait", "ci", "12", "--timeout", "3h"]));
    let budget = budget_when(&sandbox, "used_up");
    assert_eq!(budget["limit"], 5000, "{budget}");
    assert_eq!(budget["remaining"], 0, "{budget}");
    assert_eq!(budget["held_until"], reset * 1000, "{budget}");

    let (chip, card) = bar_ci(&sandbox);
    assert_eq!(card["error"], "github unreachable", "{card}");
    assert!(card["stale_since"].is_string(), "{card}");
    assert_eq!(card["green"], 1, "main's last known state: {card}");
    assert_eq!(chip["text"], "all green", "{chip}");
    assert_eq!(
        card["runners"],
        json!({"busy": 1, "idle": 1, "total": 2}),
        "{card}"
    );
    let shop = status(&sandbox)["ci"]["repos"][0].clone();
    assert_eq!(shop["seen"], good["seen"]);
    assert_eq!(shop["error"], Value::Null, "the hold says why: {shop}");

    // A restarted daemon reads every repo at start, but not before the reset.
    stop_daemon(&sandbox);
    let asked = sandbox.calls("gh").len();
    move_clock(&sandbox, 1800);
    let kept = budget_when(&sandbox, "used_up");
    assert_eq!(kept["held_until"], budget["held_until"], "{kept}");
    assert_eq!(bar_ci(&sandbox).1["error"], "github unreachable");
    let since: Vec<_> = sandbox.calls("gh").split_off(asked);
    assert!(
        since.iter().all(|call| call[0] != "api"),
        "asked during the hold: {since:?}"
    );

    github.lift_limit();
    move_clock(&sandbox, 3602);
    let out = finish(wait);
    assert_eq!(out.code, 0, "{out:?}");
    budget_when(&sandbox, "ok");
    shop_when(&sandbox, |shop| shop["seen"] != good["seen"]);
    let (_, card) = bar_ci(&sandbox);
    assert!(card["error"].is_null(), "{card}");
    assert!(card["stale_since"].is_null(), "{card}");
}

#[test]
fn a_secondary_limit_is_held_for_the_time_github_names() {
    let sandbox = watching(0);
    let github = FakeGitHub::install(&sandbox);
    github.limit(TOO_FAST);

    let budget = budget_when(&sandbox, "slowed_down");

    let held = budget["held_until"].as_i64().unwrap() - budget["seen"].as_i64().unwrap();
    assert_eq!(held, 600_000, "{budget}");
    let row = sandbox.factory(&["status"]).stdout;
    assert!(
        row.contains("\ngithub: asked to slow down, no calls until "),
        "{row}"
    );
    github.lift_limit();
    move_clock(&sandbox, 601);
    shop(&sandbox);
    budget_when(&sandbox, "ok");
}

#[test]
fn on_the_reserve_the_watcher_leaves_six_times_as_long_between_reads() {
    let sandbox = watching(0);
    let github = FakeGitHub::install(&sandbox);
    github.workflow_runs("in_progress", &[7]);
    github.jobs(7, &[running_job()]);
    let reset = in_secs(3000);
    github.budget(1000, reset);
    let ci = awaits_next_read(&sandbox);
    let gap = |ci: &Value| ci["next"].as_i64().unwrap() - ci["repos"][0]["seen"].as_i64().unwrap();
    assert!(gap(&ci) <= 60_000, "a thousand calls are enough: {ci}");
    let quiet = sandbox.factory(&["status"]).stdout;
    assert!(!quiet.contains("github:"), "{quiet}");

    github.budget(999, reset);
    reads_again_after(&github, &sandbox, 61, 2);
    budget_when(&sandbox, "low");
    let row = sandbox.factory(&["status"]).stdout;
    assert!(
        row.contains("\ngithub: 999 of 5000 calls left until "),
        "{row}"
    );
    reads_again_after(&github, &sandbox, 422, 3);
    let ci = awaits_next_read(&sandbox);
    assert!(gap(&ci) > 300_000, "{ci}");
}

/// A job a runner works on.
fn running_job() -> Job<'static> {
    Job {
        id: 71,
        name: "test",
        status: "in_progress",
        conclusion: None,
        created: "2026-11-23T04:00:00Z",
        started: Some("2026-11-23T04:01:00Z"),
        completed: None,
        runner: Some("ci-1"),
        labels: &["self-hosted"],
    }
}

#[test]
fn a_wait_reads_its_own_repo_and_one_left_out_keeps_its_etags_for_its_hourly_read() {
    let sandbox = watching(0);
    sandbox.kode_repo("till", "https://github.com/CPT-Dawn/till.git");
    let github = FakeGitHub::install(&sandbox);
    github.idle_repo("till");
    github.workflow_runs("in_progress", &[7]);
    github.jobs(7, &[running_job()]);
    github.checks(&[(1, "test", "completed", Some("success"))]);
    let runner_reads = |repo: &str| -> Vec<bool> {
        let path = format!("repos/CPT-Dawn/{repo}/actions/runners?");
        let calls = sandbox.calls("gh");
        calls
            .iter()
            .filter(|call| call.iter().any(|arg| arg.starts_with(&path)))
            .map(|call| call.iter().any(|arg| arg.starts_with("If-None-Match: ")))
            .collect()
    };
    awaits_next_read(&sandbox);
    reads_again_after(&github, &sandbox, 61, 3);
    assert_eq!(runner_reads("shop"), [false, true]);
    assert_eq!(runner_reads("till"), [false], "nothing to watch in till");

    assert_eq!(sandbox.factory(&["wait", "ci", "12"]).code, 0);
    reads_again_after(&github, &sandbox, 122, 4);
    assert_eq!(runner_reads("shop"), [false, true, true]);
    assert_eq!(runner_reads("till"), [false], "a wait on shop leaves till");

    // Read beside shop, which is watched all the time, once it went unread for an hour.
    move_clock(&sandbox, 3700);
    assert!(
        poll_until(|| runner_reads("till").len() == 2),
        "till is never read again: {:?}",
        runner_reads("till")
    );
    assert_eq!(runner_reads("till"), [false, true]);
}

#[test]
fn stats_jobs_lists_a_repos_ci_jobs_from_the_database_and_asks_github_nothing() {
    let sandbox = watching(0);
    let github = FakeGitHub::install(&sandbox);
    let at = |mins: i64| {
        let at = jiff::Timestamp::from_second(in_secs(-mins * 60)).unwrap();
        at.to_string()
    };
    let (queued, started, finished) = (at(30), at(20), at(10));
    github.latest_runs(&[(7, &finished)]);
    let done = Job {
        id: 71,
        name: "e2e web",
        status: "completed",
        conclusion: Some("failure"),
        created: &queued,
        started: Some(&started),
        completed: Some(&finished),
        runner: Some("ci-1"),
        labels: &["self-hosted"],
    };
    github.jobs(7, &[done]);
    shop_when(&sandbox, |shop| shop["finished"] != json!([]));
    let collected = sandbox.factory(&["stats", "collect"]);
    assert_eq!(collected.code, 0, "{collected:?}");
    stop_daemon(&sandbox);
    let asked = sandbox.calls("gh").len();

    let out = sandbox.factory(&["stats", "jobs", "--repo", "shop", "--since", "1d"]);

    assert_eq!(out.code, 0, "{out:?}");
    let (line, path) = out.stdout.trim_end().split_once(" → /").unwrap();
    assert!(line.starts_with("stats jobs "), "{line}");
    let (_, path) = path.rsplit_once(" → /").unwrap_or(("", path));
    let text = std::fs::read_to_string(format!("/{path}")).unwrap();
    assert_eq!(
        text,
        format!(
            "repo\trun\tjob\tbranch\tname\trunner\tqueued\tstarted\tfinished\tstatus\tconclusion\n\
             CPT-Dawn/shop\t7\t71\tfix/till\te2e web\tci-1\t{queued}\t{started}\t{finished}\tcompleted\tfailure\n"
        )
    );
    assert!(out.stdout.contains(": 1 jobs of 1 runs → "), "{out:?}");

    let json = sandbox.factory(&["stats", "jobs", "--repo", "CPT-Dawn/shop", "--json"]);
    let json: Value = serde_json::from_str(&json.stdout).unwrap();
    assert_eq!(json["runs"], 1, "{json}");
    assert_eq!(json["jobs"][0]["branch"], "fix/till", "{json}");
    assert_eq!(json["jobs"][0]["queued"], *queued, "{json}");

    let before = sandbox.factory(&["stats", "jobs", "--until", "1h", "--since", "2h"]);
    assert!(before.stdout.contains(": 0 jobs of 0 runs"), "{before:?}");
    let unknown = sandbox.factory(&["stats", "jobs", "--repo", "till"]);
    assert_eq!(unknown.code, 2, "{unknown:?}");
    assert_eq!(sandbox.calls("gh").len(), asked, "asked GitHub");
}

#[test]
fn a_gh_timeout_keeps_the_last_good_answer_marked_stale() {
    stale_after(TIMED_OUT, "Timeout");
}

#[test]
fn a_repo_that_never_answered_shows_why_and_no_numbers() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    github.fail_actions(FORBIDDEN);
    github.checks(&[(1, "test", "completed", Some("success"))]);

    assert_eq!(sandbox.factory(&["wait", "ci", "12"]).code, 0);
    let mut card = Value::Null;
    assert!(
        poll_until(|| {
            card = bar_ci(&sandbox).1;
            !card["error"].is_null()
        }),
        "{card}"
    );
    assert_eq!(card["error"], "github unreachable", "{card}");
    assert_eq!(
        card["rows"],
        json!([]),
        "no rows rather than stale ones it never had: {card}"
    );
    assert!(
        card["jobs"].is_null() && card["runners"].is_null(),
        "no counts it never had: {card}"
    );
    assert_eq!(bar_ci(&sandbox).0["text"], "unknown");
}

#[test]
fn a_repo_without_main_shows_no_main_and_keeps_the_rest_of_its_read() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    github.no_main();
    github.runners(&[(1, "ci-1", "online", true), (2, "ci-2", "online", false)]);
    github.workflow_runs("in_progress", &[7]);
    github.jobs(
        7,
        &[Job {
            id: 70,
            name: "test",
            status: "in_progress",
            conclusion: None,
            created: "2026-01-01T10:00:00Z",
            started: Some("2026-01-01T10:01:00Z"),
            completed: None,
            runner: Some("ci-1"),
            labels: &[],
        }],
    );

    let shop = shop(&sandbox);

    assert_eq!(shop["error"], Value::Null, "no main is no error: {shop}");
    assert_eq!(shop["main"], Value::Null, "no main state: {shop}");
    assert_eq!(shop["runners"].as_array().map(Vec::len), Some(2), "{shop}");
    assert_eq!(shop["jobs"][0]["id"], 70, "{shop}");
    let (_, card) = bar_ci(&sandbox);
    assert_eq!(shop_row(&card), Value::Null, "no main is no row: {card}");
    assert!(card["stale_since"].is_null(), "{card}");
}

#[test]
fn a_main_deleted_since_the_last_read_shows_no_main_rather_than_the_old_head() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    github.checks(&[(1, "test", "completed", Some("success"))]);
    assert_eq!(idle(&sandbox)["repos"][0]["main"]["sha"], MAIN_HEAD);

    github.no_main();
    move_clock(&sandbox, 61);
    // A wait on a pull request wakes the read.
    assert_eq!(sandbox.factory(&["wait", "ci", "12"]).code, 0);
    let shop = shop_when(&sandbox, |shop| shop["main"].is_null());
    assert_eq!(shop["error"], Value::Null, "{shop}");
}

#[test]
fn a_repo_gone_by_the_time_main_is_read_is_an_error_not_a_repo_without_main() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    github.repo_gone_at_main();

    let mut seen = Value::Null;
    assert!(
        poll_until(|| {
            seen = status(&sandbox)["ci"]["repos"][0].clone();
            !seen["error"].is_null()
        }),
        "a 404 that is not a missing branch never showed: {seen}"
    );
    assert!(
        seen["error"]
            .as_str()
            .unwrap()
            .contains("Not Found (HTTP 404)"),
        "{seen}"
    );
    assert!(seen["seen"].is_null(), "not a good read: {seen}");
}

/// A push's wait can start before GitHub has made its workflow runs, so the first read of the repo
/// shows nothing to watch.
#[test]
fn a_repo_is_read_each_minute_while_a_wait_on_it_is_open() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    github.checks(&[(1, "test", "completed", Some("success"))]);
    idle(&sandbox);
    github.hold_pull();
    let wait = spawn(sandbox.factory_command(&["wait", "ci", "12"]));
    move_clock(&sandbox, 61);
    assert!(
        poll_until(|| whole_reads(&github, &sandbox) == 2),
        "the wait never woke a read"
    );
    github.workflow_runs("in_progress", &[7]);
    github.jobs(7, &[running_job()]);
    reads_again_after(&github, &sandbox, 122, 3);
    assert_eq!(shop(&sandbox)["jobs"].as_array().map(Vec::len), Some(1));
    github.answer_pull();
    assert_eq!(finish(wait).code, 0);
}

#[test]
fn waits_on_two_repos_heard_during_one_read_both_wake_a_read_of_their_main() {
    let sandbox = watching(2);
    sandbox.kode_repo("cart", "https://github.com/CPT-Dawn/cart.git");
    let github = FakeGitHub::install(&sandbox);
    // The read at start holds on the runners while a wait on each repo's main starts.
    github.hold_runners();
    let waits: Vec<_> = ["shop", "cart"]
        .iter()
        .map(|repo| {
            let url = format!("https://github.com/CPT-Dawn/{repo}/tree/main");
            spawn(sandbox.factory_command(&["wait", "ci", &url]))
        })
        .collect();
    let asked = |path: &str| {
        sandbox
            .calls("gh")
            .iter()
            .any(|call| call.iter().any(|arg| arg.starts_with(path)))
    };
    assert!(
        poll_until(|| asked("repos/CPT-Dawn/cart/actions/runners")
            && asked("repos/CPT-Dawn/shop/branches/main")
            && asked("repos/CPT-Dawn/cart/branches/main")),
        "the waits never started during the read: {:?}",
        sandbox.calls("gh")
    );
    for wait in waits {
        assert_eq!(finish(wait).code, 0);
    }
    github.answer_runners();

    move_clock(&sandbox, 61);
    let mut repos = Value::Null;
    assert!(
        poll_until(|| {
            repos = status(&sandbox)["ci"]["repos"].clone();
            !repos[0]["main"].is_null() && !repos[1]["main"].is_null()
        }),
        "each woken repo's main is read: {repos}"
    );
}

/// The names of the repos `factory status --json` shows CI for.
fn watched(sandbox: &Sandbox) -> Vec<String> {
    status(sandbox)["ci"]["repos"]
        .as_array()
        .unwrap_or_else(|| panic!("no CI repos: {}", status(sandbox)))
        .iter()
        .map(|repo| repo["repo"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn a_kode_repo_with_a_cpt_dawn_remote_is_watched_with_no_config() {
    let sandbox = Sandbox::new();
    sandbox.kode_repo("shop", "git@github.com:CPT-Dawn/shop.git");
    sandbox.kode_repo("cart", "https://github.com/cpt-dawn/cart");
    sandbox.kode_repo("fork", "https://github.com/someone/fork.git");
    sandbox.kode_repo("mirror", "https://gitlab.com/CPT-Dawn/mirror.git");
    // A fork checked out from the owner's fork: any remote of the owner's counts.
    let patch = sandbox.kode_repo("patch", "https://github.com/someone/patch.git");
    sandbox.git(
        &patch,
        &[
            "remote",
            "add",
            "upstream",
            "https://github.com/CPT-Dawn/patch",
        ],
    );
    std::fs::create_dir_all(sandbox.path("home/Kode/notes")).unwrap();
    FakeGitHub::install(&sandbox);

    assert_eq!(
        watched(&sandbox),
        ["cpt-dawn/cart", "CPT-Dawn/patch", "CPT-Dawn/shop"]
    );
    assert!(
        poll_until(|| !status(&sandbox)["ci"]["repos"][2]["seen"].is_null()),
        "CPT-Dawn/shop never read"
    );
}

#[test]
fn a_repo_named_in_ci_repos_is_left_unwatched() {
    let sandbox = watching(2);
    sandbox.kode_repo("cart", "https://github.com/CPT-Dawn/cart.git");
    let config = sandbox.path("config/factory/config.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!("{text}repos = [\"cpt-dawn/SHOP\"]\n")).unwrap();
    FakeGitHub::install(&sandbox);

    assert_eq!(watched(&sandbox), ["CPT-Dawn/cart"]);
    assert!(
        poll_until(|| !status(&sandbox)["ci"]["repos"][0]["seen"].is_null()),
        "CPT-Dawn/cart never read"
    );
    let shop_reads = sandbox
        .calls("gh")
        .into_iter()
        .filter(|call| call.iter().any(|arg| arg.contains("CPT-Dawn/shop")))
        .count();
    assert_eq!(shop_reads, 0);
}

#[test]
fn a_repo_cloned_while_the_daemon_runs_is_watched_without_a_restart() {
    let sandbox = watching(2);
    let _github = FakeGitHub::install(&sandbox);
    shop(&sandbox);
    // Any wait wakes the watcher, whatever it ends in.
    let wake = || {
        sandbox.factory(&["wait", "ci", "12", "--timeout", "1s"]);
    };

    sandbox.kode_repo("cart", "https://github.com/CPT-Dawn/cart.git");
    // The watcher looks at ~/Kode again every minute, and each time a wait wakes it, as here.
    wake();

    assert!(
        poll_until(|| watched(&sandbox) == ["CPT-Dawn/cart", "CPT-Dawn/shop"]),
        "cart never watched: {:?}",
        watched(&sandbox)
    );
    // Read once at the next read, as every repo is at start.
    move_clock(&sandbox, 61);
    assert!(
        poll_until(|| !status(&sandbox)["ci"]["repos"][0]["seen"].is_null()),
        "cart never read: {}",
        status(&sandbox)["ci"]
    );

    // The config is read again with ~/Kode: a repo named in [ci] repos leaves the watch.
    let config = sandbox.path("config/factory/config.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!("{text}repos = [\"CPT-Dawn/shop\"]\n")).unwrap();
    wake();
    assert!(
        poll_until(|| watched(&sandbox) == ["CPT-Dawn/cart"]),
        "shop still watched: {:?}",
        watched(&sandbox)
    );
}

#[test]
fn a_checkouts_remotes_are_asked_of_git_again_only_once_its_config_changes() {
    let sandbox = watching(2);
    let _github = FakeGitHub::install(&sandbox);
    let shop = sandbox.path("home/Kode/shop");
    let main = sandbox.kode_repo("cart", "https://github.com/CPT-Dawn/cart.git");
    // A linked worktree's config is the one of the checkout it hangs off.
    sandbox.git(&main, &["commit", "-q", "--allow-empty", "-m", "first"]);
    let hung = sandbox.path("home/Kode/cart-fix");
    let hung = hung.to_str().unwrap();
    sandbox.git(&main, &["worktree", "add", "-q", "-b", "fix", hung]);
    let real = sandbox.git(&main, &["--exec-path"]);
    sandbox.fake(
        "git",
        &format!("PATH='{}':/usr/bin:/bin\nexec git \"$@\"", real.trim()),
    );
    // The watcher looks at ~/Kode again each time a wait wakes it.
    let look = || {
        sandbox.factory(&["wait", "ci", "12", "--timeout", "1s"]);
    };
    let asked = || {
        let calls = sandbox.calls("git");
        calls
            .iter()
            .filter(|call| call.ends_with(&["remote".to_owned(), "-v".to_owned()]))
            .count()
    };
    assert_eq!(watched(&sandbox), ["CPT-Dawn/cart", "CPT-Dawn/shop"]);
    look();
    // The start's prune, which keeps nothing, asks each of the three checkouts once too.
    assert!(poll_until(|| asked() == 6), "{}", asked());
    let first = asked();

    look();
    look();
    assert_eq!(asked(), first, "nothing changed");

    sandbox.git(
        &shop,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/CPT-Dawn/till.git",
        ],
    );
    look();
    assert!(
        poll_until(|| watched(&sandbox) == ["CPT-Dawn/cart", "CPT-Dawn/till"]),
        "{:?}",
        watched(&sandbox)
    );
    assert_eq!(asked(), first + 1, "only the changed checkout");
}

#[test]
fn a_repo_with_no_ci_run_on_main_at_start_shows_no_ci_row_and_no_unknown_chip() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    github.main_checks(&[]);

    // The read at start of an idle factory reads main, and finds no CI run on its head.
    assert!(idle(&sandbox)["repos"][0]["main"].is_null());
    assert!(
        github
            .watcher_reads(&sandbox)
            .contains(&"repos/CPT-Dawn/shop/branches/main".to_owned()),
        "main was read: {:?}",
        github.watcher_reads(&sandbox)
    );

    let (chip, card) = bar_ci(&sandbox);
    assert_eq!(shop_row(&card), Value::Null, "fine is no row: {card}");
    assert_eq!(chip, Value::Null, "no repo with CI is no chip: {chip}");
    let line = sandbox.factory(&["status"]);
    assert!(
        line.stdout
            .lines()
            .filter(|row| row.starts_with("ci:"))
            .all(|row| !row.contains("unknown")),
        "{line:?}"
    );
}

#[test]
fn a_main_with_no_check_or_workflow_run_is_no_main_on_status_and_no_row_on_the_cockpit() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    // A repo with no CI: main's head has no check runs, and no workflow runs.
    github.main_checks(&[]);

    let before = idle(&sandbox)["repos"][0]["seen"].clone();
    move_clock(&sandbox, 60);
    sandbox.factory(&["wait", "ci", "main", "--timeout", "1s"]);
    let shop = shop_when(&sandbox, |shop| shop["seen"] != before);
    assert!(
        github
            .watcher_reads(&sandbox)
            .iter()
            .any(|path| path.contains("/branches/main")),
        "the wait woke a read of main"
    );

    assert_eq!(
        shop["main"],
        Value::Null,
        "no CI on main is no main: {shop}"
    );
    let line = sandbox.factory(&["status"]);
    assert!(!line.stdout.contains("main pending"), "{line:?}");
    let (chip, card) = bar_ci(&sandbox);
    assert_eq!(shop_row(&card), Value::Null, "{card}");
    assert_eq!(chip, Value::Null, "{chip}");
}

#[test]
fn the_watcher_reads_mains_latest_head_and_a_red_main_is_loud_on_status_and_the_cockpit() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    github.main_checks(&[
        (801, "ci", "completed", Some("failure")),
        (802, "ci", "completed", Some("success")),
        (803, "e2e", "completed", Some("failure")),
    ]);

    // The read at start reads main, and a wait on it hears it red.
    let shop = shop_when(&sandbox, |shop| !shop["main"].is_null());
    assert_eq!(sandbox.factory(&["wait", "ci", "main"]).code, 10);
    assert_eq!(
        shop["main"],
        json!({"sha": MAIN_HEAD, "state": "failing", "unfinished": false}),
        "the newest run of each check counts: {shop}"
    );
    let line = sandbox.factory(&["status"]);
    assert!(
        line.stdout
            .contains("ci: main red shop@42fdcd8 · 0/2 busy, 2 missing"),
        "{line:?}"
    );
    let (chip, card) = bar_ci(&sandbox);
    assert_eq!(
        (&chip["text"], &chip["tone"]),
        (&json!("1 red"), &json!("critical")),
        "{chip}"
    );
    assert_eq!(
        shop_row(&card),
        json!({"kind": "text", "label": "CPT-Dawn/shop", "text": "red", "tone": "critical"}),
        "{card}"
    );

    // A restarted daemon shows the main it kept before it reads again.
    stop_daemon(&sandbox);
    github.fail_actions(FORBIDDEN);
    assert_eq!(
        status(&sandbox)["ci"]["repos"][0]["main"]["state"],
        "failing"
    );
}

/// What `factory status --json` shows of CPT-Dawn/shop's main once the watcher has read it at
/// start, and a wait on main has ended with `wait_exit`.
fn main_read_at_start(sandbox: &Sandbox, wait_exit: i32) -> Value {
    let main = shop_when(sandbox, |shop| !shop["main"].is_null())["main"].clone();
    let wait = sandbox.factory(&["wait", "ci", "main", "--timeout", "1s"]);
    assert_eq!(wait.code, wait_exit, "{wait:?}");
    main
}

#[test]
fn a_green_main_with_a_workflow_run_still_queued_shows_running() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    // The checks passed, and a run waits behind its concurrency group with none yet (#95).
    github.head_workflow_runs(MAIN_HEAD, &[(46190337023, "queued")]);

    let main = main_read_at_start(&sandbox, 124);

    assert_eq!(main["state"], "pending", "{main}");
    let line = sandbox.factory(&["status"]);
    assert!(
        line.stdout.contains("main running shop@42fdcd8"),
        "{line:?}"
    );
    let (chip, card) = bar_ci(&sandbox);
    assert_eq!(
        (&chip["text"], &chip["tone"]),
        (&json!("1 running"), &json!("busy")),
        "{chip}"
    );
    assert_eq!(
        (&shop_row(&card)["text"], &shop_row(&card)["tone"]),
        (&json!("running"), &json!("busy")),
        "a main still checked is no green yet: {card}"
    );
}

#[test]
fn a_main_checked_again_shows_its_age_and_last_end_and_a_restarted_daemon_keeps_both() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    let before = shop_when(&sandbox, |shop| shop["main"]["state"] == "passing")["seen"].clone();
    // A nightly run on the same head, which started 125 minutes before main was read.
    let started = factory_core::timestamp::Timestamp::from_unix_millis(
        before.as_i64().unwrap() - 125 * 60_000,
    )
    .to_string();
    github.head_workflow_run_started(MAIN_HEAD, 46190337023, "in_progress", &started);
    move_clock(&sandbox, 60);
    sandbox.factory(&["wait", "ci", "main", "--timeout", "1s"]);
    shop_when(&sandbox, |shop| shop["main"]["state"] == "pending");

    let shown = || {
        shop_row(&bar_ci(&sandbox).1)["text"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let running = |text: &str| text.starts_with("running 2h ") && text.ends_with("m, was green");
    assert!(running(&shown()), "{}", shown());

    // It shows what it kept, before and after a read that fails.
    stop_daemon(&sandbox);
    github.fail_actions(FORBIDDEN);
    status(&sandbox);
    assert!(running(&shown()), "{}", shown());
}

#[test]
fn a_main_with_only_its_audit_failing_is_an_amber_audit_and_no_red() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    github.main_checks(&[
        (801, "ci", "completed", Some("success")),
        (802, "bun audit", "completed", Some("failure")),
    ]);

    let shop = shop_when(&sandbox, |shop| !shop["main"].is_null());

    assert_eq!(shop["main"]["state"], "audit", "{shop}");
    let line = sandbox.factory(&["status"]);
    assert!(
        line.stdout.contains("ci: main audit shop@42fdcd8 · "),
        "{line:?}"
    );
    let (chip, card) = bar_ci(&sandbox);
    assert_eq!(
        (&chip["text"], &chip["tone"]),
        (&json!("1 audit"), &json!("warn")),
        "{chip}"
    );
    assert_eq!(
        shop_row(&card),
        json!({"kind": "text", "label": "CPT-Dawn/shop", "text": "audit", "tone": "warn"}),
        "{card}"
    );
    // The database keeps the word too, and one an earlier factory made at this schema, without
    // the table of what runs, is still read.
    stop_daemon(&sandbox);
    github.fail_actions(FORBIDDEN);
    seed::write(
        &sandbox.path("state/factory/factory.db"),
        "DROP TABLE ci_main_running",
    );
    assert_eq!(status(&sandbox)["ci"]["repos"][0]["main"]["state"], "audit");
}

#[test]
fn the_workflow_runs_on_mains_head_are_asked_again_with_their_etag() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    // A queued run on main's head keeps the watcher reading.
    github.head_workflow_runs(MAIN_HEAD, &[(46190337023, "queued")]);
    let head_reads = |conditional: bool| {
        sandbox
            .calls("gh")
            .iter()
            .filter(|call| {
                call.iter()
                    .any(|arg| arg.contains(&format!("actions/runs?head_sha={MAIN_HEAD}&")))
            })
            .filter(|call| call.iter().any(|arg| arg.starts_with("If-None-Match: ")) == conditional)
            .count()
    };

    awaits_next_read(&sandbox);
    let (plain, conditional) = (head_reads(false), head_reads(true));
    reads_again_after(&github, &sandbox, 61, 2);
    assert!(
        poll_until(|| head_reads(true) == conditional + 1),
        "the second read asked the head's workflow runs with no ETag"
    );
    assert_eq!(head_reads(false), plain, "one read of the head per poll");
}

#[test]
fn a_main_workflow_finishing_and_failing_between_the_reads_is_not_shown_green() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    github.head_workflow_runs(MAIN_HEAD, &[(7, "completed")]);
    github.main_checks_after_next_workflow_read(&[
        (800, "ci", "completed", Some("success")),
        (801, "e2e", "completed", Some("failure")),
    ]);

    let shop = shop_when(&sandbox, |shop| !shop["main"].is_null());

    assert_eq!(shop["main"]["state"], "failing", "{shop}");
}

#[test]
fn the_watcher_keeps_reading_while_mains_head_has_an_unfinished_workflow_run() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    // No job: only the queued run says there is more to come.
    github.head_workflow_runs(MAIN_HEAD, &[(46190337023, "queued")]);
    assert_eq!(main_read_at_start(&sandbox, 124)["state"], "pending");
    awaits_next_read(&sandbox);

    // A restarted daemon resumes the watch from what it kept, with no wait to wake it.
    stop_daemon(&sandbox);
    github.head_workflow_runs(MAIN_HEAD, &[(46190337023, "completed")]);
    shop_when(&sandbox, |shop| shop["main"]["state"] == "passing");

    // Nothing is left to watch.
    idle(&sandbox);
    let reads = github.watcher_reads(&sandbox);
    for minutes in [3, 10] {
        move_clock(&sandbox, minutes * 60);
        assert!(status(&sandbox)["ci"]["next"].is_null());
    }
    assert_eq!(github.watcher_reads(&sandbox), reads);
}

#[test]
fn with_self_hosted_runners_watched_and_no_ci_slice_a_job_still_books_and_the_slice_shows_missing()
{
    // Two runners of the owner's are watched, online, but the machine config names no CI slice.
    let sandbox = watching(2);
    crate::lab::unconfigured_ci_slice(&sandbox, 21 * 1024, 0);
    let github = FakeGitHub::install(&sandbox);
    github.checks(&[(1, "test", "completed", Some("success"))]);
    github.runners(&[(1, "ci-1", "online", true), (2, "ci-2", "online", false)]);
    let mobile = Job {
        id: 71,
        name: "e2e-mobile",
        status: "queued",
        conclusion: None,
        created: "2026-01-01T10:00:00Z",
        started: None,
        completed: None,
        runner: None,
        labels: &["self-hosted", "kvm"],
    };
    github.workflow_runs("queued", &[7]);
    github.jobs(7, &[mobile]);

    assert_eq!(sandbox.factory(&["wait", "ci", "12"]).code, 0);
    shop(&sandbox);

    // The kvm job books its class's need though no slice bounds it: its memory is taken all
    // the same.
    let queued = room(&sandbox);
    assert_eq!(queued["ci_headroom_mb"], 8192, "{queued}");
    // `factory status` and the cockpit's Systems say what is missing.
    let out = sandbox.factory(&["status"]);
    assert!(
        out.stdout_lines()
            .contains(&"ci: no ciSlice in the machine config: self-hosted jobs unguarded"),
        "{out:?}"
    );
    let feed = crate::cockpit::feed(&sandbox);
    let pc = crate::cockpit::row(&feed, "systems", "pc runners");
    assert_eq!(
        (pc["text"].as_str(), pc["tone"].as_str()),
        (Some("unknown"), Some("warn")),
        "{feed}"
    );
}

#[test]
fn with_no_self_hosted_runner_watched_and_no_ci_slice_nothing_is_booked_or_missing() {
    // No runner of the owner's is expected, and the one job runs on GitHub's runners.
    let sandbox = watching(0);
    crate::lab::unconfigured_ci_slice(&sandbox, 21 * 1024, 0);
    let github = FakeGitHub::install(&sandbox);
    github.checks(&[(1, "test", "completed", Some("success"))]);
    let lint = Job {
        id: 71,
        name: "lint",
        status: "queued",
        conclusion: None,
        created: "2026-01-01T10:00:00Z",
        started: None,
        completed: None,
        runner: None,
        labels: &["ubuntu-latest"],
    };
    github.workflow_runs("queued", &[7]);
    github.jobs(7, &[lint]);

    assert_eq!(sandbox.factory(&["wait", "ci", "12"]).code, 0);
    shop(&sandbox);

    let queued = room(&sandbox);
    assert_eq!(queued["ci_headroom_mb"], 0, "{queued}");
    let out = sandbox.factory(&["status"]);
    assert!(!out.stdout.contains("ciSlice"), "{out:?}");
    let feed = crate::cockpit::feed(&sandbox);
    assert!(
        crate::cockpit::row(&feed, "systems", "pc runners").is_null(),
        "{feed}"
    );
}

#[test]
fn with_a_self_hosted_job_seen_and_no_ci_slice_the_job_books_though_no_runner_is_expected() {
    let sandbox = watching(0);
    crate::lab::unconfigured_ci_slice(&sandbox, 21 * 1024, 0);
    let github = FakeGitHub::install(&sandbox);
    github.checks(&[(1, "test", "completed", Some("success"))]);
    let mobile = Job {
        id: 71,
        name: "e2e-mobile",
        status: "queued",
        conclusion: None,
        created: "2026-01-01T10:00:00Z",
        started: None,
        completed: None,
        runner: None,
        labels: &["self-hosted", "kvm"],
    };
    github.workflow_runs("queued", &[7]);
    github.jobs(7, &[mobile]);

    assert_eq!(sandbox.factory(&["wait", "ci", "12"]).code, 0);
    shop(&sandbox);
    let queued = room(&sandbox);
    assert_eq!(queued["ci_headroom_mb"], 8192, "{queued}");
    let out = sandbox.factory(&["status"]);
    assert!(
        out.stdout_lines()
            .contains(&"ci: no ciSlice in the machine config: self-hosted jobs unguarded"),
        "{out:?}"
    );
}

#[test]
fn ci_books_each_job_queued_or_running_and_nothing_once_idle() {
    // The CI slice may grow by 20 GB, as on 2026-12-04 when idle CI held it all.
    let sandbox = watching(2);
    std::fs::write(
        sandbox.path("config/factory/config.toml"),
        "[ci]\npoll = \"1s\"\nexpected = 2\nvps_runners = [\"ci-v\"]\n",
    )
    .unwrap();
    crate::lab::ci_slice(&sandbox, 21 * 1024, 0);
    let github = FakeGitHub::install(&sandbox);
    github.checks(&[(1, "test", "completed", Some("success"))]);
    // A PR's kvm and small jobs queue: each claims its class booking.
    let mobile = Job {
        id: 71,
        name: "e2e-mobile",
        status: "queued",
        conclusion: None,
        created: "2026-01-01T10:00:00Z",
        started: None,
        completed: None,
        runner: None,
        labels: &["self-hosted", "kvm"],
    };
    let check = Job {
        id: 72,
        name: "check",
        labels: &["self-hosted", "small"],
        ..mobile
    };
    // A job on GitHub's own runners books nothing.
    let hosted = Job {
        id: 73,
        name: "lint",
        labels: &["ubuntu-24.04", "ubuntu-latest"],
        ..mobile
    };
    github.workflow_runs("queued", &[7]);
    github.jobs(7, &[mobile, check, hosted]);

    assert_eq!(sandbox.factory(&["wait", "ci", "12"]).code, 0);
    shop(&sandbox);
    let queued = room(&sandbox);
    assert_eq!(queued["ci_headroom_mb"], 8192 + 2560, "{queued}");

    // Running, the kvm job still books its class; the small one is done.
    github.workflow_runs("queued", &[]);
    github.workflow_runs("in_progress", &[7]);
    let done = |job: Job<'static>| Job {
        status: "completed",
        conclusion: Some("success"),
        started: Some("2026-01-01T10:02:00Z"),
        completed: Some("2026-01-01T10:07:00Z"),
        runner: Some("ci-1"),
        ..job
    };
    let running = Job {
        status: "in_progress",
        started: Some("2026-01-01T10:02:00Z"),
        runner: Some("ci-1"),
        ..mobile
    };
    // A third runs on the VPS, whose memory is not this PC's.
    let elsewhere = Job {
        id: 74,
        runner: Some("ci-v1-3"),
        ..running
    };
    github.jobs(7, &[running, done(check), elsewhere]);
    reads_again_after(&github, &sandbox, 61, 2);
    let busy = room(&sandbox);
    assert_eq!(busy["ci_headroom_mb"], 8192, "{busy}");

    // Nothing queued or running: CI holds no memory against stacks.
    github.workflow_runs("in_progress", &[]);
    github.jobs(7, &[done(mobile), done(check)]);
    move_clock(&sandbox, 122);
    shop_when(&sandbox, |shop| shop["jobs"] == json!([]));
    let idle = room(&sandbox);
    assert_eq!(idle["ci_headroom_mb"], 0, "{idle}");
    assert_eq!(idle["free_mb"], idle["available_mb"], "{idle}");
}

#[test]
fn the_ci_booking_stays_unknown_while_a_watched_repo_has_never_answered() {
    let sandbox = watching(2);
    // The fake GitHub has no route for this repo: it never answers.
    sandbox.kode_repo("cart", "https://github.com/cpt-dawn/cart.git");
    crate::lab::ci_slice(&sandbox, 21 * 1024, 1024);
    let github = FakeGitHub::install(&sandbox);
    github.checks(&[(1, "test", "completed", Some("success"))]);
    let check = Job {
        id: 72,
        name: "check",
        status: "queued",
        conclusion: None,
        created: "2026-01-01T10:00:00Z",
        started: None,
        completed: None,
        runner: None,
        labels: &["self-hosted", "small"],
    };
    github.workflow_runs("queued", &[7]);
    github.jobs(7, &[check]);

    assert_eq!(sandbox.factory(&["wait", "ci", "12"]).code, 0);
    let mut repos = Value::Null;
    assert!(
        poll_until(|| {
            repos = status(&sandbox)["ci"]["repos"].clone();
            !repos[0]["error"].is_null()
                && repos[1]["jobs"].as_array().is_some_and(|j| !j.is_empty())
        }),
        "cart failed and shop's job was read: {repos}"
    );
    assert!(repos[0]["seen"].is_null(), "{repos}");
    let unknown = room(&sandbox);
    assert_eq!(unknown["ci_headroom_mb"], 20 * 1024, "{unknown}");
}
