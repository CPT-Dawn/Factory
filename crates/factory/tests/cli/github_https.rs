//! The daemon's repeated reads of GitHub over HTTPS, against a fake API on a port of 127.0.0.1, and
//! through the fake `gh` when that gives no answer.

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::support::github::{Api, FakeGitHub, HEAD, Manner, TOO_FAST};
use crate::support::world::poll_until;
use crate::support::{Run, Sandbox, finish, spawn, stop_daemon};

const TOKEN: &str = "gho_firstSecret";
const NEXT_TOKEN: &str = "gho_secondSecret";

/// A sandbox that polls GitHub five times a second while a wait is open.
fn polling() -> Sandbox {
    let sandbox = Sandbox::new().env("FACTORY_LOOK_MS", "200");
    let config = sandbox.path("config/factory");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("config.toml"), "[ci]\npoll = \"1s\"\n").unwrap();
    sandbox
}

/// How many times gh was called with `command` first.
fn gh_calls(sandbox: &Sandbox, command: &str) -> usize {
    let calls = sandbox.calls("gh");
    calls.iter().filter(|call| call[0] == command).count()
}

fn github_row(sandbox: &Sandbox) -> Value {
    let out = sandbox.factory(&["status", "--json"]);
    serde_json::from_str::<Value>(&out.stdout).unwrap()["github"].take()
}

fn daemon_log(sandbox: &Sandbox) -> String {
    std::fs::read_to_string(sandbox.path("run/factory/daemon.log")).unwrap()
}

/// The files under `dir` that hold `text`.
fn files_with(dir: &Path, text: &str) -> Vec<String> {
    let found = std::process::Command::new("grep")
        .args(["-rlaF", text])
        .arg(dir)
        .output()
        .unwrap();
    let mut files: Vec<String> = String::from_utf8(found.stdout)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    files.sort();
    files
}

/// Runs `wait ci 12` to its end: its one check runs until `seen` holds, then passes.
fn wait_through(sandbox: &Sandbox, github: &FakeGitHub, seen: impl Fn() -> bool) -> Run {
    github.checks(&[(1, "test", "in_progress", None)]);
    let child = spawn(sandbox.factory_command(&["wait", "ci", "12"]));
    let so = poll_until(seen);
    github.checks(&[(1, "test", "completed", Some("success"))]);
    let out = finish(child);
    assert!(so, "never so: {out:?}\n{}", daemon_log(sandbox));
    out
}

fn assert_passed(out: &Run) {
    assert_eq!(
        (out.code, out.stdout.as_str(), out.stderr.as_str()),
        (0, "CPT-Dawn/shop#12: 1 passed, 0 failed\n", ""),
        "{out:?}"
    );
}

#[test]
fn a_wait_reads_over_one_connection_and_sends_back_each_etag() {
    let (sandbox, github, api) = Api::serve(polling(), TOKEN);
    let checks = format!("repos/CPT-Dawn/shop/commits/{HEAD}/check-runs?per_page=100");

    let out = wait_through(&sandbox, &github, || {
        let requests = api.requests();
        requests.iter().any(|r| r.path == checks && r.status == 304)
    });

    assert_passed(&out);
    let requests = api.requests();
    let of_checks: Vec<_> = requests.iter().filter(|r| r.path == checks).collect();
    assert_eq!((of_checks[0].status, &of_checks[0].etag), (200, &None));
    assert_eq!(of_checks[1].status, 304, "{of_checks:?}");
    assert!(of_checks[1].etag.is_some(), "{of_checks:?}");
    assert_eq!(of_checks.last().unwrap().status, 200, "{of_checks:?}");
    assert!(requests.iter().all(|r| r.connection == 1), "{requests:?}");
    assert_eq!(gh_calls(&sandbox, "api"), 0, "gh read GitHub");
    assert_eq!(gh_calls(&sandbox, "auth"), 1, "the token is kept");
}

#[test]
fn the_limit_headers_reach_the_budget_and_a_pause_github_asks_for_is_kept() {
    let (sandbox, github, api) = Api::serve(polling(), TOKEN);
    github.checks(&[(1, "test", "in_progress", None)]);
    github.budget(3000, 4_102_444_800);
    let mut child = spawn(sandbox.factory_command(&["wait", "ci", "12"]));
    assert!(
        poll_until(|| github_row(&sandbox)["remaining"] == 3000),
        "{}",
        github_row(&sandbox)
    );

    github.limit(TOO_FAST);
    assert!(
        poll_until(|| github_row(&sandbox)["state"] == "slowed_down"),
        "{}",
        github_row(&sandbox)
    );
    // A wait of its own on main looks as it starts, and ends within the pause.
    let on_main = sandbox.factory(&["wait", "ci", "--branch", "main", "--timeout", "2s"]);
    child.kill().unwrap();
    child.wait().unwrap();

    assert_eq!(on_main.code, 124, "{on_main:?}");
    assert!(
        on_main.stderr.contains("GitHub wants no calls until"),
        "{on_main:?}"
    );
    let refused: Vec<_> = api
        .requests()
        .into_iter()
        .skip_while(|request| request.status != 403)
        .collect();
    assert_eq!(refused.len(), 1, "asked during the pause: {refused:?}");
    assert_eq!(gh_calls(&sandbox, "api"), 0, "gh read GitHub");
}

#[test]
fn a_refused_token_is_asked_of_gh_again_and_neither_is_written_anywhere() {
    let (sandbox, github, api) = Api::serve(polling(), TOKEN);

    let out = wait_through(&sandbox, &github, || {
        let requests = api.requests();
        if requests.len() >= 4 {
            api.gh_token(NEXT_TOKEN);
            api.takes(NEXT_TOKEN);
        }
        requests.iter().any(|request| request.token == NEXT_TOKEN)
    });

    assert_passed(&out);
    let requests = api.requests();
    let refused = requests.iter().position(|r| r.status == 401).unwrap();
    let (old, new) = (&requests[refused], &requests[refused + 1]);
    assert_eq!(
        (old.token.as_str(), new.token.as_str()),
        (TOKEN, NEXT_TOKEN)
    );
    assert_eq!((&old.path, &old.etag), (&new.path, &new.etag));
    assert!(matches!(new.status, 200 | 304), "{new:?}");
    assert_eq!(requests.iter().filter(|r| r.status == 401).count(), 1);
    assert_eq!(gh_calls(&sandbox, "auth"), 2);
    assert_eq!(gh_calls(&sandbox, "api"), 0, "gh read GitHub");
    let gh_keeps = sandbox.path("github/token").display().to_string();
    assert_eq!(files_with(&sandbox.path(""), "Secret"), [gh_keeps]);
}

#[test]
fn a_404_is_said_as_gh_says_it() {
    let (direct, github, _api) = Api::serve(polling(), TOKEN);
    github.repo_gone_at_main();
    let through_gh = polling();
    FakeGitHub::install(&through_gh).repo_gone_at_main();

    let [direct, through_gh] = [direct, through_gh].map(|sandbox| {
        let out = sandbox.factory(&["wait", "ci", "--branch", "main"]);
        (out.code, out.stdout, out.stderr)
    });

    assert!(direct.2.contains("gh: Not Found (HTTP 404)"), "{direct:?}");
    assert_eq!(direct, through_gh);
}

#[test]
fn a_token_gh_has_no_other_for_is_said_to_be_bad() {
    let (sandbox, _github, api) = Api::serve(polling(), TOKEN);
    api.takes(NEXT_TOKEN);

    let out = sandbox.factory(&["wait", "ci", "12"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert!(
        out.stderr.contains("gh: Bad credentials (HTTP 401)"),
        "{out:?}"
    );
    assert!(!out.stderr.contains("Secret"), "{out:?}");
    assert_eq!(gh_calls(&sandbox, "api"), 0, "gh read GitHub");
}

#[test]
fn a_repo_without_main_is_no_error() {
    let (sandbox, github, api) = Api::serve(polling(), TOKEN);
    sandbox.kode_repo("shop", "https://github.com/CPT-Dawn/shop.git");
    github.no_main();
    github.runners(&[(1, "ci-1", "online", false)]);

    let mut shop = Value::Null;
    assert!(
        poll_until(|| {
            let out = sandbox.factory(&["status", "--json"]);
            shop = serde_json::from_str::<Value>(&out.stdout).unwrap()["ci"]["repos"][0].take();
            !shop["seen"].is_null()
        }),
        "never read: {shop}"
    );

    assert_eq!(shop["error"], Value::Null, "{shop}");
    assert_eq!(shop["main"], Value::Null, "{shop}");
    assert_eq!(shop["runners"].as_array().map(Vec::len), Some(1), "{shop}");
    assert!(api.requests().iter().any(|request| request.status == 404));
}

#[test]
fn gh_reads_when_the_connection_is_refused() {
    // Nothing listens on port 1, and no other test can be given it.
    let sandbox = polling().env("FACTORY_GITHUB_PORT", "1");
    let github = FakeGitHub::install(&sandbox);
    std::fs::write(sandbox.path("github/token"), TOKEN).unwrap();

    let out = wait_through(&sandbox, &github, || github.polls().len() >= 2);

    assert_passed(&out);
    assert!(gh_calls(&sandbox, "api") >= 8, "two whole reads and more");
    let log = daemon_log(&sandbox);
    assert_eq!(log.matches("over HTTPS").count(), 1, "{log}");
    assert!(!log.contains("Secret"), "{log}");
}

#[test]
fn without_a_token_nothing_is_asked_over_https() {
    let (sandbox, github, api) = Api::serve(polling(), TOKEN);
    api.lose_token();

    let out = wait_through(&sandbox, &github, || github.polls().len() >= 2);

    assert_passed(&out);
    assert_eq!(api.requests(), []);
    assert_eq!(gh_calls(&sandbox, "auth"), 1, "asked once a minute");
}

#[test]
fn reads_that_wait_for_one_token_share_its_failure() {
    let (sandbox, github, api) = Api::serve(polling(), TOKEN);
    github.checks(&[(1, "test", "completed", Some("success"))]);
    api.hold_token();
    let on_pull = spawn(sandbox.factory_command(&["wait", "ci", "12"]));
    assert!(
        poll_until(|| gh_calls(&sandbox, "auth") == 1),
        "never asked"
    );
    // Its look comes right after gh names the repo, and takes a turn behind the first one's.
    let on_main = spawn(sandbox.factory_command(&["wait", "ci", "--branch", "main"]));
    assert!(
        poll_until(|| gh_calls(&sandbox, "repo") == 1),
        "never named"
    );
    api.lose_token();

    assert_eq!((finish(on_pull).code, finish(on_main).code), (0, 0));
    assert_eq!(gh_calls(&sandbox, "auth"), 1);
}

#[test]
fn a_connection_closed_while_it_was_idle_is_opened_again() {
    let (sandbox, github, api) = Api::serve(polling(), TOKEN);
    api.manner(Manner::ClosesIdle);

    let out = wait_through(&sandbox, &github, || {
        api.requests().iter().any(|request| request.connection == 3)
    });

    assert_passed(&out);
    assert_eq!(gh_calls(&sandbox, "api"), 0, "gh read GitHub");
}

#[test]
fn a_request_without_an_answer_leaves_the_reads_to_gh_for_a_minute() {
    let (sandbox, github, api) = Api::serve(polling(), TOKEN);
    api.manner(Manner::HangsUp);

    let out = wait_through(&sandbox, &github, || github.polls().len() >= 2);

    assert_passed(&out);
    assert_eq!(api.requests().len(), 1, "{:?}", api.requests());
}

#[test]
fn the_reads_go_over_https_again_once_that_time_is_over() {
    let sandbox = polling().env("FACTORY_HTTPS_AGAIN_MS", "300");
    let (sandbox, github, api) = Api::serve(sandbox, TOKEN);
    api.manner(Manner::HangsUp);

    let out = wait_through(&sandbox, &github, || {
        if api.requests().len() >= 2 {
            api.manner(Manner::Answers);
        }
        api.requests().iter().any(|request| request.status == 304)
    });

    assert_passed(&out);
    let log = daemon_log(&sandbox);
    assert_eq!(log.matches("over HTTPS").count(), 1, "said once: {log}");
}

#[test]
fn a_daemon_stops_at_once_during_a_request_github_leaves_open() {
    let (sandbox, _github, api) = Api::serve(polling(), TOKEN);
    api.manner(Manner::Silent);
    let mut child = spawn(sandbox.factory_command(&["wait", "ci", "12"]));
    assert!(poll_until(|| !api.requests().is_empty()), "never asked");

    let stopping = Instant::now();
    stop_daemon(&sandbox);

    assert!(stopping.elapsed() < Duration::from_secs(5));
    child.kill().unwrap();
    child.wait().unwrap();
}
