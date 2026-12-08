//! The CI watcher: the daemon reads each configured repo's self-hosted runner fleet, its queued
//! and running jobs and its open `factory/*` pull requests' checks, against a fake GitHub behind
//! the fake `gh`, once as the daemon starts and then only while something needs watching.

use std::path::Path;

use serde_json::{Value, json};

use crate::support::github::{
    FORBIDDEN, FakeGitHub, HEAD, Job, MAIN_HEAD, RATE_LIMITED, TIMED_OUT,
};
use crate::support::herdr::FakeHerdr;
use crate::support::world::poll_until;
use crate::support::{Sandbox, finish, seed, spawn, stop_daemon};

/// A sandbox whose `~/Kode` holds CPT-Dawn/shop, its CI watched with `expected` runners, on a clock a test
/// moves with [`move_clock`].
fn watching(expected: u32) -> Sandbox {
    let sandbox = Sandbox::new();
    let skew = sandbox.path("clock-skew");
    let sandbox = sandbox.env("FACTORY_CLOCK_SKEW_FILE", &skew);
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
fn status_shows_the_fleet_and_each_open_factory_prs_checks_once_a_wait_wakes_the_watcher() {
    let sandbox = watching(4);
    let github = FakeGitHub::install(&sandbox);
    github.runners(&[
        (1, "ci-1", "online", true),
        (2, "ci-2", "online", false),
        (3, "ci-3", "offline", false),
    ]);
    github.pulls(&[(12, "factory/s1-t2"), (13, "feature/by-hand")]);
    github.checks(&[
        (1, "lint", "completed", Some("success")),
        (2, "test", "completed", Some("failure")),
    ]);

    // A wait on one of the repo's pull requests is something to watch.
    assert_eq!(sandbox.factory(&["wait", "ci", "12"]).code, 10);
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
    assert_eq!(
        shop["pulls"],
        json!([{
            "number": 12,
            "branch": "factory/s1-t2",
            "url": "https://github.com/CPT-Dawn/shop/pull/12",
            "state": "failing",
        }]),
        "only factory/* pull requests: {shop}"
    );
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

/// How many times the watcher has listed CPT-Dawn/shop's open pull requests.
fn pull_reads(github: &FakeGitHub, sandbox: &Sandbox) -> usize {
    github
        .watcher_reads(sandbox)
        .iter()
        .filter(|path| path.contains("/pulls?"))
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
/// wakes has ended whole and the watcher has listed the open pull requests `count` times.
fn reads_again_after(github: &FakeGitHub, sandbox: &Sandbox, secs: u64, count: usize) {
    let before = seen(sandbox);
    move_clock(sandbox, secs);
    await_whole_read(sandbox, &before);
    assert_eq!(
        pull_reads(github, sandbox),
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
fn an_idle_factory_reads_github_once_at_start_and_then_nothing_across_minutes() {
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

    // With no wait, no open factory pull request and no job, no read is due after that.
    for minutes in [1, 3, 10] {
        move_clock(&sandbox, minutes * 60);
        assert!(status(&sandbox)["ci"]["next"].is_null());
    }
    assert_eq!(github.watcher_reads(&sandbox), at_start);

    // A wait on a pull request no longer open wakes one read, which finds nothing to watch.
    github.checks(&[(1, "test", "completed", Some("success"))]);
    assert_eq!(sandbox.factory(&["wait", "ci", "12"]).code, 0);
    // One whole read, main last (its head, then that head's workflow runs): a wait reads
    // main too.
    await_whole_read(&sandbox, &first["repos"][0]["seen"]);
    idle(&sandbox);
    let reads = github.watcher_reads(&sandbox);
    assert_eq!(reads[..at_start.len()], at_start[..], "{reads:?}");
    assert!(
        reads[at_start.len()..].ends_with(&[
            "repos/CPT-Dawn/shop/branches/main".to_owned(),
            format!("repos/CPT-Dawn/shop/actions/runs?head_sha={MAIN_HEAD}&per_page=100"),
        ]),
        "{reads:?}"
    );
    for minutes in [13, 20, 60] {
        move_clock(&sandbox, minutes * 60);
        assert!(status(&sandbox)["ci"]["next"].is_null());
    }
    assert_eq!(github.watcher_reads(&sandbox), reads);
}

#[test]
fn the_watcher_reads_each_minute_while_a_factory_pr_is_open_and_stops_once_none_is() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    github.pulls(&[(12, "factory/s1-t2")]);
    github.checks(&[(1, "test", "completed", Some("success"))]);

    assert_eq!(sandbox.factory(&["wait", "ci", "12"]).code, 0);
    let ci = awaits_next_read(&sandbox);
    assert_eq!(
        pull_reads(&github, &sandbox),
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
    github.pulls(&[]);
    assert_eq!(status(&sandbox)["ci"]["repos"][0]["pulls"][0]["number"], 12);
    shop_when(&sandbox, |shop| shop["pulls"] == json!([]));

    // Nothing is left to watch.
    idle(&sandbox);
    for minutes in [3, 10] {
        move_clock(&sandbox, minutes * 60);
        assert!(status(&sandbox)["ci"]["next"].is_null());
    }
    assert_eq!(pull_reads(&github, &sandbox), 3);
}

#[test]
fn every_page_of_a_long_list_is_asked_again_with_its_own_etag() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    github.pulls(&[(12, "factory/s1-t2")]);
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

    assert_eq!(sandbox.factory(&["wait", "ci", "12"]).code, 0);
    awaits_next_read(&sandbox);
    let before = second_pages();
    reads_again_after(&github, &sandbox, 61, 2);
    assert!(
        poll_until(|| second_pages() > before),
        "the second page went out with no ETag"
    );
    assert_eq!(shop(&sandbox)["pulls"][0]["state"], "passing");
}

/// `factory status --json`'s room for a lead, checked to be the available memory less its parts:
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
        part("available_mb")
            - part("ci_headroom_mb")
            - part("stacks_mb")
            - part("leads_mb")
            - part("emulators_mb"),
        "{room}"
    );
    assert!(room.get("kvm_floor_mb").is_none(), "{room}");
    room
}

#[test]
fn a_kvm_job_is_counted_once_at_its_class_booking_with_no_kvm_floor() {
    // The CI slice may grow by 20 GB. The config still names a kvm floor, as one written
    // before #226 does: it loads, and the floor counts for nothing.
    let sandbox = watching(2);
    let config = sandbox.path("config/factory/config.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!("{text}kvm_floor_mb = 9728\n")).unwrap();
    crate::lab::ci_slice(&sandbox, 21 * 1024, 1024);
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
    // A lead, of the 4 GB default need, is admitted on 14 GB: less the 8 GB booking and the
    // lead, 2 GB is left, the host floor. A kvm floor on top would have kept it out.
    crate::lab::write_machine_config(
        &sandbox,
        r#""ciSlice": "runners-ci.slice", "hostFloorMB": 2048"#,
    );
    sandbox.mem_available_mb(14 * 1024 - 1);
    let short = sandbox.factory(&["wait", "room", "shop", "--timeout", "1s"]);
    assert_ne!(
        short.code, 0,
        "a MB short of the floor was admitted: {short:?}"
    );
    sandbox.mem_available_mb(14 * 1024);
    let admitted = sandbox.factory(&["wait", "room", "shop", "--timeout", "1s"]);
    assert_eq!(admitted.code, 0, "{admitted:?}");
}

/// Writes the CI slice's `memory.peak`: the most it has held, `mb`.
fn slice_peak(sandbox: &Sandbox, mb: u64) {
    let uid = rustix::process::getuid().as_raw();
    let dir = sandbox.path(format!(
        "cgroup/user.slice/user-{uid}.slice/user@{uid}.service/runners.slice/runners-ci.slice"
    ));
    std::fs::write(dir.join("memory.peak"), format!("{}\n", mb * 1024 * 1024))
        .expect("write memory.peak");
}

#[test]
fn a_ci_job_that_ran_alone_is_measured_from_the_ci_slice_and_its_class_then_books_its_peak() {
    let sandbox = watching(2);
    crate::lab::ci_slice(&sandbox, 21 * 1024, 1024);
    slice_peak(&sandbox, 2048);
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

    // It runs, alone on the runners, and sets a new high in the slice: 6 GB.
    github.workflow_runs("queued", &[]);
    github.workflow_runs("in_progress", &[7]);
    let running = Job {
        status: "in_progress",
        started: Some("2026-01-01T10:02:00Z"),
        runner: Some("ci-1"),
        ..mobile
    };
    github.jobs(7, &[running]);
    reads_again_after(&github, &sandbox, 61, 2);
    shop_when(&sandbox, |shop| shop["jobs"][0]["status"] == "in_progress");
    // The meter has seen the job begin, alone, once status names it as measured.
    assert!(
        poll_until(|| status(&sandbox)["lab"]["needs"]["measuring"]["job"] == 71),
        "{}",
        status(&sandbox)["lab"]["needs"]
    );
    slice_peak(&sandbox, 6 * 1024);

    // It ends, and the run's next kvm job queues.
    github.workflow_runs("in_progress", &[]);
    github.workflow_runs("queued", &[7]);
    let next = Job {
        id: 81,
        created: "2026-01-01T10:07:00Z",
        ..mobile
    };
    github.jobs(
        7,
        &[
            Job {
                status: "completed",
                conclusion: Some("success"),
                completed: Some("2026-01-01T10:07:00Z"),
                ..running
            },
            next,
        ],
    );
    move_clock(&sandbox, 122);
    shop_when(&sandbox, |shop| {
        shop["jobs"].as_array().is_some_and(|jobs| {
            jobs.len() == 1 && jobs[0]["id"] == 81 && jobs[0]["status"] == "queued"
        })
    });
    let measured = |line: &String| {
        serde_json::from_str::<Value>(line).is_ok_and(|e| {
            e["type"] == "ci-job-end"
                && e["repo"] == "CPT-Dawn/shop"
                && e["class"] == "kvm"
                && e["peak_mb"] == 6 * 1024
        })
    };
    assert!(
        poll_until(|| sandbox.ledger_lines().iter().any(measured)),
        "{:?}",
        sandbox.ledger_lines()
    );
    let needs = status(&sandbox)["lab"]["needs"]["needs"].clone();
    assert_eq!(
        needs,
        json!([{"kind": "ci", "of": "CPT-Dawn/shop", "class": "kvm", "need_mb": 6144, "measured": 1}]),
        "{needs}"
    );

    // The next kvm job of CPT-Dawn/shop books that need, not the 8 GB default.
    let queued = room(&sandbox);
    assert_eq!(queued["ci_headroom_mb"], 6144, "{queued}");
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
    github.pulls(&[(12, "factory/s1-t2")]);
    github.checks(&[(1, "test", "completed", Some("success"))]);
    assert_eq!(sandbox.factory(&["wait", "ci", "12"]).code, 0);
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
fn a_run_past_the_first_page_of_runs_updated_since_the_last_read_keeps_its_jobs_times() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    github.pulls(&[(12, "factory/s1-t2")]);
    github.checks(&[(1, "test", "completed", Some("success"))]);
    assert_eq!(sandbox.factory(&["wait", "ci", "12"]).code, 0);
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
    crate::lab::ci_slice(&sandbox, 21 * 1024, 1024);
    let github = FakeGitHub::install(&sandbox);
    github.runners(&[(1, "ci-1", "online", true), (2, "ci-2", "online", false)]);
    github.pulls(&[(12, "factory/s1-t2")]);
    github.checks(&[(1, "test", "completed", Some("success"))]);

    assert_eq!(sandbox.factory(&["wait", "ci", "12"]).code, 0);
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
    github.pulls(&[(12, "factory/s1-t2")]);
    github.checks(&[(1, "test", "completed", Some("failure"))]);
    assert_eq!(sandbox.factory(&["wait", "ci", "12"]).code, 10);
    let good = shop(&sandbox);

    github.fail_actions(body);
    move_clock(&sandbox, 61);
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
    assert_eq!(seen["pulls"], good["pulls"]);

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

#[test]
fn a_spent_rate_limit_keeps_the_last_good_answer_marked_stale() {
    stale_after(RATE_LIMITED, "rate limit");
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
    github.pulls(&[(12, "factory/s1-t2")]);
    github.checks(&[(1, "test", "completed", Some("success"))]);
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

    // An open factory pull request: the watcher reads main along with it, and finds none.
    assert_eq!(sandbox.factory(&["wait", "ci", "12"]).code, 0);
    let shop = shop_when(&sandbox, |shop| shop["pulls"][0]["state"] == "passing");

    assert_eq!(shop["error"], Value::Null, "no main is no error: {shop}");
    assert_eq!(shop["main"], Value::Null, "no main state: {shop}");
    assert_eq!(shop["runners"].as_array().map(Vec::len), Some(2), "{shop}");
    assert_eq!(shop["pulls"][0]["number"], 12, "{shop}");
    assert_eq!(shop["jobs"][0]["id"], 70, "{shop}");
    let (_, card) = bar_ci(&sandbox);
    assert_eq!(shop_row(&card), Value::Null, "no main is no row: {card}");
    assert!(card["stale_since"].is_null(), "{card}");
}

#[test]
fn a_main_deleted_since_the_last_read_shows_no_main_rather_than_the_old_head() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    github.pulls(&[(12, "factory/s1-t2")]);
    github.checks(&[(1, "test", "completed", Some("success"))]);
    assert_eq!(sandbox.factory(&["wait", "ci", "12"]).code, 0);
    shop_when(&sandbox, |shop| shop["main"]["sha"] == MAIN_HEAD);

    github.no_main();
    move_clock(&sandbox, 61);
    let shop = shop_when(&sandbox, |shop| shop["main"].is_null());
    assert_eq!(shop["error"], Value::Null, "{shop}");
    assert_eq!(shop["pulls"][0]["number"], 12, "{shop}");
}

#[test]
fn a_repo_gone_by_the_time_main_is_read_is_an_error_not_a_repo_without_main() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    github.pulls(&[(12, "factory/s1-t2")]);
    github.checks(&[(1, "test", "completed", Some("success"))]);
    github.repo_gone_at_main();

    assert_eq!(sandbox.factory(&["wait", "ci", "12"]).code, 0);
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

/// A git checkout at `dir` on `branch`, its origin `origin`. The sandbox's git runs with a
/// clean environment, so a `GIT_DIR` the caller has (a pre-push hook's) never points it at
/// the repository under test.
fn checkout(sandbox: &Sandbox, dir: &std::path::Path, branch: &str, origin: &str) {
    std::fs::create_dir_all(dir).unwrap();
    sandbox.git(dir, &["init", "-q", "-b", branch]);
    sandbox.git(dir, &["remote", "add", "origin", origin]);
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
    let herdr = FakeHerdr::start(&sandbox);
    lead_in(&herdr, 1, "notes", &sandbox.path("work/notes"));
    shop(&sandbox);

    sandbox.kode_repo("cart", "https://github.com/CPT-Dawn/cart.git");
    // The watcher looks at ~/Kode again each time it looks for live work: every minute, and
    // on each change to the leads, as here.
    herdr.status("w1:p1", "idle");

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
    herdr.status("w1:p1", "working");
    assert!(
        poll_until(|| watched(&sandbox) == ["CPT-Dawn/cart"]),
        "shop still watched: {:?}",
        watched(&sandbox)
    );
}

/// A herdr with the lead `lead-<slug>` in workspace `w<n>`, at work in `cwd`.
fn lead_in(herdr: &FakeHerdr, n: u32, slug: &str, cwd: &std::path::Path) {
    let pane = format!("w{n}:p1");
    herdr.workspace(&format!("w{n}"), slug);
    herdr.agent(Some(&format!("lead-{slug}")), &pane, "working");
    herdr.session(&pane, cwd.to_str().unwrap(), &format!("s{n}"));
}

#[test]
fn a_live_lead_on_a_factory_branch_of_the_repo_wakes_the_watcher_with_no_wait() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    github.pulls(&[(12, "factory/s1-t2")]);
    github.checks(&[(1, "test", "completed", Some("success"))]);
    let shop = sandbox.path("work/shop");
    checkout(
        &sandbox,
        &shop,
        "factory/s1",
        "git@github.com:CPT-Dawn/shop.git",
    );
    let herdr = FakeHerdr::start(&sandbox);
    lead_in(&herdr, 1, "s1", &shop);

    // No wait: the lead's work is something to watch, and its pull request is found.
    let shown = shop_when(&sandbox, |shop| shop["pulls"][0]["number"] == 12);
    assert_eq!(shown["pulls"][0]["state"], "passing", "{shown}");
    assert!(!status(&sandbox)["ci"]["next"].is_null());
}

#[test]
fn a_lead_on_another_repo_or_off_the_factory_branches_wakes_no_read_past_the_one_at_start() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    // No open factory pull request, so the read at start finds nothing to watch.
    github.pulls(&[(12, "feature/by-hand")]);
    let blog = sandbox.path("work/blog");
    checkout(
        &sandbox,
        &blog,
        "factory/b1",
        "git@github.com:CPT-Dawn/blog.git",
    );
    let by_hand = sandbox.path("work/shop");
    checkout(
        &sandbox,
        &by_hand,
        "main",
        "https://github.com/CPT-Dawn/shop.git",
    );
    let herdr = FakeHerdr::start(&sandbox);
    lead_in(&herdr, 1, "blog", &blog);
    lead_in(&herdr, 2, "shop", &by_hand);

    // The read at start is the only one: these leads wake none.
    idle(&sandbox);
    let at_start = github.watcher_reads(&sandbox);
    for minutes in [1, 3, 10] {
        move_clock(&sandbox, minutes * 60);
        assert!(status(&sandbox)["ci"]["next"].is_null());
    }
    assert_eq!(github.watcher_reads(&sandbox), at_start);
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
            .contains("ci: main red shop@42fdcd8 · no open PRs"),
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
fn a_green_main_with_a_workflow_run_still_queued_shows_pending() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    // The checks passed, and a run waits behind its concurrency group with none yet (#95).
    github.head_workflow_runs(MAIN_HEAD, &[(46190337023, "queued")]);

    let main = main_read_at_start(&sandbox, 124);

    assert_eq!(main["state"], "pending", "{main}");
    let line = sandbox.factory(&["status"]);
    assert!(
        line.stdout.contains("main pending shop@42fdcd8"),
        "{line:?}"
    );
    let (chip, card) = bar_ci(&sandbox);
    assert_eq!(chip["text"], "unknown", "{chip}");
    assert_eq!(
        (&shop_row(&card)["text"], &shop_row(&card)["tone"]),
        (&json!("unknown"), &json!("muted")),
        "a main still checked is no green yet: {card}"
    );
}

#[test]
fn a_green_pull_request_head_with_a_workflow_run_still_queued_shows_pending() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    github.pulls(&[(12, "factory/s1-t2")]);
    // The checks passed, and a run waits behind its concurrency group with none yet (#99).
    github.checks(&[(1, "test", "completed", Some("success"))]);
    github.head_workflow_runs(HEAD, &[(46190337024, "queued")]);

    let wait = sandbox.factory(&["wait", "ci", "12", "--timeout", "1s"]);
    assert_eq!(wait.code, 124, "{wait:?}");
    let shop = shop(&sandbox);

    assert_eq!(shop["pulls"][0]["state"], "pending", "{shop}");
}

#[test]
fn a_pull_request_workflow_finishing_and_failing_between_the_reads_is_not_shown_green() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    github.pulls(&[(12, "factory/s1-t2")]);
    github.checks(&[(1, "test", "completed", Some("success"))]);
    github.head_workflow_runs(HEAD, &[(7, "completed")]);
    github.checks_after_next_workflow_read(&[
        (1, "test", "completed", Some("success")),
        (2, "e2e", "completed", Some("failure")),
    ]);
    let shop = sandbox.path("work/shop");
    checkout(
        &sandbox,
        &shop,
        "factory/s1",
        "git@github.com:CPT-Dawn/shop.git",
    );
    let herdr = FakeHerdr::start(&sandbox);
    lead_in(&herdr, 1, "s1", &shop);

    // No wait, whose own read of the head would serve the later checks first: the watcher
    // reads the head's workflow runs, then its checks, which the finished run has made.
    let shown = shop_when(&sandbox, |shop| shop["pulls"][0]["number"] == 12);
    assert_eq!(shown["pulls"][0]["state"], "failing", "{shown}");
}

#[test]
fn each_open_factory_pull_requests_workflow_runs_are_asked_again_with_their_etag() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    github.pulls(&[(12, "factory/s1-t2")]);
    github.checks(&[(1, "test", "completed", Some("success"))]);
    let head_reads = |conditional: bool| {
        sandbox
            .calls("gh")
            .iter()
            .filter(|call| {
                call.iter()
                    .any(|arg| arg.contains(&format!("actions/runs?head_sha={HEAD}&")))
            })
            .filter(|call| call.iter().any(|arg| arg.starts_with("If-None-Match: ")) == conditional)
            .count()
    };

    assert_eq!(sandbox.factory(&["wait", "ci", "12"]).code, 0);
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
    // An open factory pull request: the watcher reads main along with it.
    github.pulls(&[(12, "factory/s1-t2")]);
    github.checks(&[(1, "test", "completed", Some("success"))]);
    github.head_workflow_runs(MAIN_HEAD, &[(7, "completed")]);
    github.main_checks_after_next_workflow_read(&[
        (800, "ci", "completed", Some("success")),
        (801, "e2e", "completed", Some("failure")),
    ]);

    assert_eq!(sandbox.factory(&["wait", "ci", "12"]).code, 0);
    let shop = shop_when(&sandbox, |shop| !shop["main"].is_null());

    assert_eq!(shop["main"]["state"], "failing", "{shop}");
}

#[test]
fn the_watcher_keeps_reading_while_mains_head_has_an_unfinished_workflow_run() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    // No open pull request and no job: only the queued run says there is more to come.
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

/// The fixture is the database an earlier build made, at schema 6: only its table of main heads,
/// without the column for a head's unfinished workflow runs, holding CPT-Dawn/shop's failing head
/// abc1234def.
#[test]
fn a_database_an_earlier_build_made_keeps_its_main_and_takes_the_next_read() {
    let sandbox = watching(2);
    let github = FakeGitHub::install(&sandbox);
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/cli/fixtures/ci-main-before-unfinished.db");
    seed::copy(&sandbox.path("state/factory/factory.db"), &fixture);

    // A read at start that fails keeps main as the database kept it.
    github.fail_actions(FORBIDDEN);
    let mut kept = Value::Null;
    assert!(
        poll_until(|| {
            kept = status(&sandbox)["ci"]["repos"][0].clone();
            !kept["error"].is_null()
        }),
        "the read at start never failed: {kept}"
    );
    assert_eq!(
        (&kept["main"]["sha"], &kept["main"]["state"]),
        (&json!("abc1234def"), &json!("failing")),
        "{kept}"
    );

    github.heal_actions();
    move_clock(&sandbox, 60);
    assert_eq!(sandbox.factory(&["wait", "ci", "main"]).code, 0);
    let shop = shop_when(&sandbox, |shop| shop["main"]["sha"] == MAIN_HEAD);
    assert_eq!(shop["error"], Value::Null, "{shop}");
}

#[test]
fn with_self_hosted_runners_watched_and_no_ci_slice_a_job_still_books_and_the_slice_shows_missing()
{
    // Two runners of the owner's are watched, online, but the machine config names no CI slice.
    let sandbox = watching(2);
    crate::lab::unconfigured_ci_slice(&sandbox, 21 * 1024, 1024);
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
    crate::lab::unconfigured_ci_slice(&sandbox, 21 * 1024, 1024);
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
    crate::lab::unconfigured_ci_slice(&sandbox, 21 * 1024, 1024);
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
    crate::lab::ci_slice(&sandbox, 21 * 1024, 1024);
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
    github.jobs(7, &[running, done(check)]);
    reads_again_after(&github, &sandbox, 61, 2);
    let busy = room(&sandbox);
    assert_eq!(busy["ci_headroom_mb"], 8192, "{busy}");

    // Nothing queued or running: CI holds no memory against stacks and leads.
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
