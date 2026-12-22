//! `factory wait review`, against reviews run by the binary and a fake codex.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Child;

use serde_json::Value;

use crate::review::{CLEAN_REPORT, FINDINGS_REPORT, codex_writes};
use crate::router::configure;
use crate::support::world::poll_until;
use crate::support::{Sandbox, finish, freeze, kill_group, spawn, stop_daemon, thaw, waited_on};

/// Waits until the daemon holds the wait from pane w1:p1 on the review `label`, as `factory
/// status --json` lists it: from then on an answer that has not come is the wait's own doing.
fn await_registered(sandbox: &Sandbox, label: &str) {
    let want = serde_json::json!({"pane": "w1:p1", "kind": "review", "on": label});
    assert!(
        poll_until(|| {
            let out = sandbox.factory(&["status", "--json"]);
            serde_json::from_str::<Value>(&out.stdout).is_ok_and(|status| {
                status["waits"]
                    .as_array()
                    .is_some_and(|waits| waits.contains(&want))
            })
        }),
        "the daemon never held the wait"
    );
}

/// A fake codex that holds the review until the test opens its gate, then writes `report`.
fn gated_codex(sandbox: &Sandbox, report: &str) -> std::path::PathBuf {
    let gate = sandbox.path("codex.gate");
    sandbox.fake(
        "codex",
        &format!(
            "while [ ! -e '{}' ]; do sleep 0.05; done\n{}",
            gate.display(),
            codex_writes(report)
        ),
    );
    gate
}

/// A fake gh that hands out spec #12 to its n-th call only once the test opens gate n with
/// [`gh_gate`]: a review given that spec is held there, before it asks for a slot.
fn gated_gh(sandbox: &Sandbox) {
    let gates = sandbox.path("gh.gate");
    sandbox.fake(
        "gh",
        &format!(
            "n=$(( $(cat '{gates}.count' 2>/dev/null || echo 0) + 1 ))\necho $n > '{gates}.count'\n\
             while [ ! -e '{gates}.'$n ]; do sleep 0.05; done\n\
             printf '# #12 Add a\\n\\nAdd a.txt.\\n'",
            gates = gates.display()
        ),
    );
}

/// The gate of gh's `call`-th call, counted from 1: the call hands out its spec once it exists.
fn gh_gate(sandbox: &Sandbox, call: usize) -> std::path::PathBuf {
    sandbox.path(format!("gh.gate.{call}"))
}

#[test]
fn a_review_that_already_ended_answers_at_once_with_the_reviews_own_line() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));
    let review = sandbox.factory_in(&repo, &["review", "main", "t1-r1"]);

    let out = sandbox.factory_in(&repo, &["wait", "review", "t1-r1"]);

    assert_eq!(review.code, 0, "{review:?}");
    assert_eq!(
        (out.code, out.stdout.as_str(), out.stderr.as_str()),
        (0, review.stdout.as_str(), ""),
        "{out:?}"
    );
}

#[test]
fn a_review_with_findings_exits_10_on_one_line_and_leaves_the_findings_to_the_report() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    sandbox.fake("codex", &codex_writes(FINDINGS_REPORT));
    let review = sandbox.factory_in(&repo, &["review", "main", "t1-r1"]);

    let out = sandbox.factory_in(&repo, &["wait", "review", "t1-r1"]);

    assert_eq!(review.code, 10, "{review:?}");
    assert_eq!(out.code, 10, "{out:?}");
    assert_eq!(
        out.stdout,
        review.stdout_lines()[0].to_owned() + "\n",
        "{out:?}"
    );
    assert_eq!(out.stderr, "");
}

#[test]
fn it_blocks_silent_while_the_review_runs_then_prints_its_result() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let gate = gated_codex(&sandbox, CLEAN_REPORT);
    let mut review = sandbox.factory_command(&["review", "main", "t1-r1"]);
    review.current_dir(&repo);
    let review = spawn(review);
    assert!(
        poll_until(|| !sandbox.calls("codex").is_empty()),
        "codex never started"
    );
    let mut waiter = sandbox.factory_command(&["wait", "review", "t1-r1"]);
    waiter.current_dir(&repo).env("HERDR_PANE_ID", "w1:p1");
    let mut waiter = spawn(waiter);

    // Once the daemon holds the wait it has read the ledger, and the review has not ended.
    await_registered(&sandbox, "t1-r1");
    assert!(waiter.try_wait().unwrap().is_none(), "answered early");
    fs::write(&gate, "").unwrap();
    let review = finish(review);
    let out = finish(waiter);

    assert_eq!(review.code, 0, "{review:?}");
    assert_eq!(
        (out.code, out.stdout.as_str(), out.stderr.as_str()),
        (0, review.stdout.as_str(), ""),
        "{out:?}"
    );
}

#[test]
fn a_rerun_under_the_same_label_is_waited_for_not_answered_from_the_last_run() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));
    let first = sandbox.factory_in(&repo, &["review", "main", "t1-r1"]);
    assert_eq!(first.code, 0, "{first:?}");
    let gate = gated_codex(&sandbox, FINDINGS_REPORT);
    let mut rerun = sandbox.factory_command(&["review", "main", "t1-r1"]);
    rerun.current_dir(&repo);
    let rerun = spawn(rerun);
    assert!(
        poll_until(|| sandbox.calls("codex").len() == 2),
        "codex never started"
    );
    let mut waiter = sandbox.factory_command(&["wait", "review", "t1-r1"]);
    waiter.current_dir(&repo).env("HERDR_PANE_ID", "w1:p1");
    let mut waiter = spawn(waiter);

    await_registered(&sandbox, "t1-r1");
    assert!(
        waiter.try_wait().unwrap().is_none(),
        "answered from the first run"
    );
    fs::write(&gate, "").unwrap();
    let rerun = finish(rerun);
    let out = finish(waiter);

    assert_eq!(rerun.code, 10, "{rerun:?}");
    assert_eq!(out.code, 10, "{out:?}");
    assert!(
        out.stdout.starts_with("review t1-r1: findings ("),
        "{out:?}"
    );
}

#[test]
fn a_rerun_held_before_it_asks_for_a_slot_is_waited_for_not_answered_from_the_last_run() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    gated_gh(&sandbox);
    fs::write(gh_gate(&sandbox, 1), "").unwrap();
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));
    let first = sandbox.factory_in(&repo, &["review", "main", "t1-r1", "#12"]);
    assert_eq!(first.code, 0, "{first:?}");
    sandbox.fake("codex", &codex_writes(FINDINGS_REPORT));
    let mut rerun = sandbox.factory_command(&["review", "main", "t1-r1", "#12"]);
    rerun.current_dir(&repo);
    let rerun = spawn(rerun);
    assert!(
        poll_until(|| sandbox.calls("gh").len() == 2),
        "the rerun never asked gh for its spec"
    );
    let mut waiter = sandbox.factory_command(&["wait", "review", "t1-r1"]);
    waiter.current_dir(&repo).env("HERDR_PANE_ID", "w1:p1");
    let mut waiter = spawn(waiter);

    await_registered(&sandbox, "t1-r1");
    assert!(
        waiter.try_wait().unwrap().is_none(),
        "answered from the first run"
    );
    fs::write(gh_gate(&sandbox, 2), "").unwrap();
    let rerun = finish(rerun);
    let out = finish(waiter);

    assert_eq!(rerun.code, 10, "{rerun:?}");
    assert_eq!(out.code, 10, "{out:?}");
    assert_eq!(
        out.stdout,
        rerun.stdout_lines()[0].to_owned() + "\n",
        "{out:?}"
    );
}

#[test]
fn a_rerun_held_before_its_slot_across_a_daemon_restart_is_still_waited_for() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));
    let first = sandbox.factory_in(&repo, &["review", "main", "t1-r1"]);
    assert_eq!(first.code, 0, "{first:?}");
    gated_gh(&sandbox);
    sandbox.fake("codex", &codex_writes(FINDINGS_REPORT));
    let mut rerun = sandbox.factory_command(&["review", "main", "t1-r1", "#12"]);
    rerun.current_dir(&repo);
    let rerun = spawn(rerun);
    assert!(
        poll_until(|| sandbox.calls("gh").len() == 1),
        "the rerun never asked gh for its spec"
    );

    // The daemon that saw the rerun begin is gone; the wait asks the next one.
    stop_daemon(&sandbox);
    let mut waiter = sandbox.factory_command(&["wait", "review", "t1-r1"]);
    waiter.current_dir(&repo).env("HERDR_PANE_ID", "w1:p1");
    let mut waiter = spawn(waiter);
    await_registered(&sandbox, "t1-r1");
    assert!(
        waiter.try_wait().unwrap().is_none(),
        "answered from the first run"
    );
    fs::write(gh_gate(&sandbox, 1), "").unwrap();
    let rerun = finish(rerun);
    let out = finish(waiter);

    assert_eq!(rerun.code, 10, "{rerun:?}");
    assert_eq!(out.code, 10, "{out:?}");
    assert_eq!(
        out.stdout,
        rerun.stdout_lines()[0].to_owned() + "\n",
        "{out:?}"
    );
}

#[test]
fn an_older_run_that_ends_after_a_rerun_began_does_not_answer_the_rerun_s_wait() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    // The older run is held at codex and writes a clean report; the rerun, which comes once
    // the flag is set, writes findings.
    let (codex_gate, flag) = (sandbox.path("codex.gate"), sandbox.path("findings.flag"));
    sandbox.fake(
        "codex",
        &format!(
            "while [ ! -e '{gate}' ]; do sleep 0.05; done\nif [ -e '{flag}' ]; then\n{findings}\nelse\n{clean}\nfi",
            gate = codex_gate.display(),
            flag = flag.display(),
            findings = codex_writes(FINDINGS_REPORT),
            clean = codex_writes(CLEAN_REPORT),
        ),
    );
    let mut older = sandbox.factory_command(&["review", "main", "t1-r1"]);
    older.current_dir(&repo);
    let older = spawn(older);
    assert!(
        poll_until(|| sandbox.calls("codex").len() == 1),
        "the older run never started codex"
    );
    gated_gh(&sandbox);
    let mut rerun = sandbox.factory_command(&["review", "main", "t1-r1", "#12"]);
    rerun.current_dir(&repo);
    let rerun = spawn(rerun);
    assert!(
        poll_until(|| sandbox.calls("gh").len() == 1),
        "the rerun never asked gh for its spec"
    );
    let mut waiter = sandbox.factory_command(&["wait", "review", "t1-r1"]);
    waiter.current_dir(&repo).env("HERDR_PANE_ID", "w1:p1");
    let waiter = spawn(waiter);
    await_registered(&sandbox, "t1-r1");

    fs::write(&codex_gate, "").unwrap();
    let older = finish(older);
    assert_eq!(older.code, 0, "{older:?}");
    fs::write(&flag, "").unwrap();
    fs::write(gh_gate(&sandbox, 1), "").unwrap();
    let rerun = finish(rerun);
    let out = finish(waiter);

    assert_eq!(rerun.code, 10, "{rerun:?}");
    assert_eq!(out.code, 10, "answered from the older run: {out:?}");
    assert_eq!(
        out.stdout,
        rerun.stdout_lines()[0].to_owned() + "\n",
        "{out:?}"
    );
}

/// A fake codex that writes a clean report, or findings once the test has made `flag`.
fn codex_flagged(sandbox: &Sandbox, flag: &std::path::Path) {
    sandbox.fake(
        "codex",
        &format!(
            "if [ -e '{flag}' ]; then\n{findings}\nelse\n{clean}\nfi",
            flag = flag.display(),
            findings = codex_writes(FINDINGS_REPORT),
            clean = codex_writes(CLEAN_REPORT),
        ),
    );
}

#[test]
fn a_wait_answers_the_run_under_way_when_it_began_not_a_run_begun_after_it() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    gated_gh(&sandbox);
    let flag = sandbox.path("findings.flag");
    fs::write(&flag, "").unwrap();
    codex_flagged(&sandbox, &flag);
    let mut run = sandbox.factory_command(&["review", "main", "t1-r1", "#12"]);
    run.current_dir(&repo);
    let run = spawn(run);
    assert!(
        poll_until(|| sandbox.calls("gh").len() == 1),
        "the run never asked gh for its spec"
    );
    let mut waiter = sandbox.factory_command(&["wait", "review", "t1-r1"]);
    waiter.current_dir(&repo).env("HERDR_PANE_ID", "w1:p1");
    let waiter = spawn(waiter);
    await_registered(&sandbox, "t1-r1");
    let mut later = sandbox.factory_command(&["review", "main", "t1-r1", "#12"]);
    later.current_dir(&repo);
    let later = spawn(later);
    assert!(
        poll_until(|| sandbox.calls("gh").len() == 2),
        "the later run never asked gh for its spec"
    );

    fs::write(gh_gate(&sandbox, 1), "").unwrap();
    let run = finish(run);
    fs::remove_file(&flag).unwrap();
    fs::write(gh_gate(&sandbox, 2), "").unwrap();
    let later = finish(later);
    let out = finish(waiter);

    assert_eq!((run.code, later.code), (10, 0), "{run:?} {later:?}");
    assert_eq!(
        out.stdout,
        run.stdout_lines()[0].to_owned() + "\n",
        "answered from the later run: {out:?}"
    );
}

#[test]
fn a_wait_after_overlapping_runs_ended_answers_at_once_from_the_latest_begun() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    gated_gh(&sandbox);
    let flag = sandbox.path("findings.flag");
    fs::write(&flag, "").unwrap();
    codex_flagged(&sandbox, &flag);
    // The older run is held before its slot while the newer one runs to its end.
    let mut older = sandbox.factory_command(&["review", "main", "t1-r1", "#12"]);
    older.current_dir(&repo);
    let older = spawn(older);
    assert!(
        poll_until(|| sandbox.calls("gh").len() == 1),
        "the older run never asked gh for its spec"
    );
    let newer = sandbox.factory_in(&repo, &["review", "main", "t1-r1"]);
    fs::remove_file(&flag).unwrap();
    fs::write(gh_gate(&sandbox, 1), "").unwrap();
    let older = finish(older);
    assert_eq!((older.code, newer.code), (0, 10), "{older:?} {newer:?}");

    let out = sandbox.factory_in(&repo, &["wait", "review", "t1-r1", "--timeout", "5s"]);

    assert_eq!(out.code, 10, "{out:?}");
    assert_eq!(
        out.stdout,
        newer.stdout_lines()[0].to_owned() + "\n",
        "{out:?}"
    );
}

/// A sandbox whose clock a test steps by writing seconds into the returned file, and its repo,
/// once a clean run of t1-r1 has ended there.
fn reviewed_on_a_test_clock() -> (Sandbox, PathBuf, PathBuf) {
    let sandbox = Sandbox::new();
    let skew = sandbox.path("clock-skew");
    let sandbox = sandbox.env("FACTORY_CLOCK_SKEW_FILE", &skew);
    let repo = sandbox.repo();
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));
    let first = sandbox.factory_in(&repo, &["review", "main", "t1-r1"]);
    assert_eq!(first.code, 0, "{first:?}");
    (sandbox, skew, repo)
}

/// A run of t1-r1 in `repo`, held at codex until the test opens the returned gate, then
/// writing `report`.
fn run_held_at_codex(sandbox: &Sandbox, repo: &Path, report: &str) -> (Child, PathBuf) {
    let gate = gated_codex(sandbox, report);
    let started = sandbox.calls("codex").len();
    let mut run = sandbox.factory_command(&["review", "main", "t1-r1"]);
    run.current_dir(repo);
    let run = spawn(run);
    assert!(
        poll_until(|| sandbox.calls("codex").len() == started + 1),
        "the run never started codex"
    );
    (run, gate)
}

/// Logs the end of t1-r1, with findings, by hand: with no `began`.
fn log_findings_by_hand(sandbox: &Sandbox) {
    let logged = sandbox.factory(&[
        "log",
        "review",
        "repo=repo",
        "label=t1-r1",
        "outcome=ok",
        "verdict=findings",
    ]);
    assert_eq!(logged.code, 0, "{logged:?}");
}

#[test]
fn an_end_logged_by_hand_answers_a_rerun_begun_after_the_clock_stepped_back() {
    let (sandbox, skew, repo) = reviewed_on_a_test_clock();
    // The clock steps back a minute, so the rerun's start is noted ahead of the wall clock.
    fs::write(&skew, "-60").unwrap();
    let (rerun, gate) = run_held_at_codex(&sandbox, &repo, FINDINGS_REPORT);
    let mut waiter = sandbox.factory_command(&["wait", "review", "t1-r1", "--timeout", "5"]);
    waiter.current_dir(&repo).env("HERDR_PANE_ID", "w1:p1");
    let waiter = spawn(waiter);
    await_registered(&sandbox, "t1-r1");

    log_findings_by_hand(&sandbox);
    let out = finish(waiter);
    fs::write(&gate, "").unwrap();
    finish(rerun);

    assert_eq!(
        out.code, 10,
        "the end logged by hand did not answer: {out:?}"
    );
    assert!(out.stdout.starts_with("review t1-r1: findings"), "{out:?}");
}

#[test]
fn an_end_logged_by_hand_before_the_clock_stepped_back_does_not_answer_a_later_rerun() {
    let (sandbox, skew, repo) = reviewed_on_a_test_clock();
    log_findings_by_hand(&sandbox);
    // The clock steps back a minute: the end logged by hand now reads as later than the rerun's
    // start on the wall clock, though it landed before the rerun began.
    fs::write(&skew, "-60").unwrap();
    let (rerun, gate) = run_held_at_codex(&sandbox, &repo, CLEAN_REPORT);
    let mut waiter = sandbox.factory_command(&["wait", "review", "t1-r1"]);
    waiter.current_dir(&repo).env("HERDR_PANE_ID", "w1:p1");
    let mut waiter = spawn(waiter);

    await_registered(&sandbox, "t1-r1");
    assert!(
        waiter.try_wait().unwrap().is_none(),
        "answered from the end logged before the rerun"
    );
    fs::write(&gate, "").unwrap();
    let rerun = finish(rerun);
    let out = finish(waiter);

    assert_eq!((rerun.code, out.code), (0, 0), "{rerun:?} {out:?}");
    assert_eq!(
        out.stdout,
        rerun.stdout_lines()[0].to_owned() + "\n",
        "{out:?}"
    );
}

#[test]
fn an_end_logged_by_hand_before_any_run_does_not_answer_the_first_run_after_the_clock_stepped_back()
{
    let sandbox = Sandbox::new();
    let skew = sandbox.path("clock-skew");
    let sandbox = sandbox.env("FACTORY_CLOCK_SKEW_FILE", &skew);
    let repo = sandbox.repo();
    log_findings_by_hand(&sandbox);
    // The clock steps back a minute: the end logged by hand reads as later than the first
    // run's start on the wall clock, though it landed before any run began.
    fs::write(&skew, "-60").unwrap();
    let (run, gate) = run_held_at_codex(&sandbox, &repo, CLEAN_REPORT);
    let mut waiter = sandbox.factory_command(&["wait", "review", "t1-r1"]);
    waiter.current_dir(&repo).env("HERDR_PANE_ID", "w1:p1");
    let mut waiter = spawn(waiter);

    await_registered(&sandbox, "t1-r1");
    assert!(
        waiter.try_wait().unwrap().is_none(),
        "answered from the end logged before any run"
    );
    fs::write(&gate, "").unwrap();
    let run = finish(run);
    let out = finish(waiter);

    assert_eq!((run.code, out.code), (0, 0), "{run:?} {out:?}");
    assert_eq!(
        out.stdout,
        run.stdout_lines()[0].to_owned() + "\n",
        "{out:?}"
    );
}

#[test]
fn a_wait_carries_on_across_a_daemon_restart_and_hears_what_happened_meanwhile() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let mut waiter = sandbox.factory_command(&["wait", "review", "t1-r1"]);
    waiter.current_dir(&repo);
    let waiter = spawn(waiter);
    assert!(
        poll_until(|| waited_on(&sandbox, "review", "t1-r1")),
        "the daemon never held the wait"
    );

    // The CLI sleeps through the restart; the review ends before it wakes.
    freeze(&waiter);
    stop_daemon(&sandbox);
    let logged = sandbox.factory(&[
        "log",
        "review",
        "repo=repo",
        "label=t1-r1",
        "outcome=ok",
        "verdict=clean",
    ]);
    assert_eq!(logged.code, 0, "{logged:?}");
    thaw(&waiter);
    let out = finish(waiter);

    assert_eq!(out.code, 0, "{out:?}");
    assert!(out.stdout.starts_with("review t1-r1: clean"), "{out:?}");
    assert_eq!(out.stderr, "");
}

#[test]
fn a_wait_whose_cli_went_away_is_not_brought_back_by_a_restart() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let mut waiter = sandbox.factory_command(&["wait", "review", "t1-r1"]);
    waiter.current_dir(&repo);
    let waiter = spawn(waiter);
    assert!(
        poll_until(|| waited_on(&sandbox, "review", "t1-r1")),
        "the daemon never held the wait"
    );

    kill_group(waiter.id(), rustix::process::Signal::KILL);
    let _ = finish(waiter);
    assert!(
        poll_until(|| !waited_on(&sandbox, "review", "t1-r1")),
        "the daemon still holds the wait of a CLI that is gone"
    );
    stop_daemon(&sandbox);

    assert!(
        !waited_on(&sandbox, "review", "t1-r1"),
        "the restart brought it back"
    );
}

#[test]
fn a_wait_no_daemon_holds_any_more_says_to_run_it_again() {
    let sandbox = Sandbox::new();
    let started = sandbox.factory(&["status"]);
    assert_eq!(started.code, 0, "{started:?}");
    let mut stream = UnixStream::connect(sandbox.path("run/factory/factory.sock")).unwrap();
    let request = r#"{"id":1,"method":"wait.review","params":{"label":"t1-r1","repo":null,"waiter":null,"timeout_secs":5,"resume":42}}"#;

    writeln!(stream, "{request}").unwrap();

    let mut answer = String::new();
    BufReader::new(&stream).read_line(&mut answer).unwrap();
    let answer: Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(answer["error"]["code"], 3, "{answer}");
    assert_eq!(
        answer["error"]["message"],
        "the daemon restarted and no longer holds wait 42; run the wait again"
    );
}

#[test]
fn a_restarted_wait_on_a_rerun_still_waits_for_the_rerun_not_the_last_run() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));
    let first = sandbox.factory_in(&repo, &["review", "main", "t1-r1"]);
    assert_eq!(first.code, 0, "{first:?}");
    let gate = gated_codex(&sandbox, FINDINGS_REPORT);
    let mut rerun = sandbox.factory_command(&["review", "main", "t1-r1"]);
    rerun.current_dir(&repo);
    let rerun = spawn(rerun);
    assert!(
        poll_until(|| sandbox.calls("codex").len() == 2),
        "codex never started"
    );
    let mut waiter = sandbox.factory_command(&["wait", "review", "t1-r1", "--timeout", "3"]);
    waiter.current_dir(&repo);
    let waiter = spawn(waiter);
    assert!(
        poll_until(|| waited_on(&sandbox, "review", "t1-r1")),
        "the daemon never held the wait"
    );

    // The restarted daemon never saw the rerun begin; the wait remembers it did.
    freeze(&waiter);
    stop_daemon(&sandbox);
    thaw(&waiter);
    let out = finish(waiter);
    fs::write(&gate, "").unwrap();
    finish(rerun);

    assert_eq!(out.code, 124, "answered from the first run: {out:?}");
    assert_eq!(
        out.stderr,
        "factory: no review t1-r1 ended within 3s; wait again\n"
    );
}

#[test]
fn a_review_that_failed_ends_the_wait_with_exit_10_and_the_reason() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    // The one harness: its failure is the review's, with none after it to take the review.
    configure(&sandbox, "[[review.backend]]\ncli = \"codex\"\n");
    sandbox.fake("codex", "exit 1");
    let review = sandbox.factory_in(&repo, &["review", "main", "t1-r1"]);
    assert_eq!(review.code, 3, "{review:?}");

    let out = sandbox.factory_in(&repo, &["wait", "review", "t1-r1"]);

    assert_eq!(out.code, 10, "{out:?}");
    assert!(
        out.stdout
            .starts_with("review t1-r1: error (codex exited 1"),
        "{out:?}"
    );
    assert_eq!(out.stdout_lines().len(), 1, "{out:?}");
}

#[test]
fn a_review_that_never_comes_ends_in_exit_124_naming_the_label() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();

    let out = sandbox.factory_in(&repo, &["wait", "review", "t9-r1", "--timeout", "1s"]);

    assert_eq!(out.code, 124, "{out:?}");
    assert_eq!(out.stdout, "");
    assert_eq!(out.stderr_lines().len(), 1, "{out:?}");
    assert!(
        out.stderr.starts_with("factory: ") && out.stderr.contains("t9-r1"),
        "{out:?}"
    );
}

#[test]
fn another_repos_review_of_the_same_label_does_not_answer() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let logged = sandbox.factory(&[
        "log",
        "review",
        "repo=elsewhere",
        "label=t1-r1",
        "outcome=ok",
        "verdict=clean",
    ]);
    assert_eq!(logged.code, 0, "{logged:?}");

    let out = sandbox.factory_in(&repo, &["wait", "review", "t1-r1", "--timeout", "1s"]);

    assert_eq!(out.code, 124, "{out:?}");
}

#[test]
fn json_carries_the_event_and_the_exit() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    sandbox.fake("codex", &codex_writes(FINDINGS_REPORT));
    sandbox.factory_in(&repo, &["review", "main", "t1-r1"]);

    let out = sandbox.factory_in(&repo, &["wait", "review", "t1-r1", "--json"]);

    assert_eq!(out.code, 10, "{out:?}");
    let body: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(body["label"], "t1-r1", "{body}");
    assert_eq!(body["verdict"], "findings", "{body}");
    assert_eq!(body["blocking"], 2, "{body}");
    assert_eq!(body["exit"], 10, "{body}");
    assert_eq!(
        body["report"],
        sandbox.reviews().join("t1-r1.md").to_str().unwrap(),
        "{body}"
    );
}

#[test]
fn a_bad_label_is_refused_with_exit_2() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();

    let out = sandbox.factory_in(&repo, &["wait", "review", "t1/r1"]);

    assert_eq!(out.code, 2, "{out:?}");
    assert_eq!(out.stderr_lines().len(), 1, "{out:?}");
}
