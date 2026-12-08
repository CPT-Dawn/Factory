//! The daemon's daily prune: folders in notes, reviews and leads that nothing has changed in for
//! 30 days go whole, and so do the loose logs agents leave beside their herdr worktrees. A lead's
//! notes stay while it is open and go 14 days after it closed. Each pass that removes anything
//! says what and how many bytes in one ledger event, and logs a line per thing removed.

use std::fs;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};

use crate::support::world::poll_until;
use crate::support::{Sandbox, seed, stop_daemon};

const DAY: u64 = 86_400;

/// A sandbox whose clock a test moves by writing seconds into the returned file.
fn skewed() -> (Sandbox, PathBuf) {
    let sandbox = Sandbox::new();
    let skew = sandbox.path("clock-skew");
    (sandbox.env("FACTORY_CLOCK_SKEW_FILE", &skew), skew)
}

/// Writes `body` at `rel` in the sandbox, making its folders.
fn put(sandbox: &Sandbox, rel: &str, body: &str) -> PathBuf {
    let path = sandbox.path(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, body).unwrap();
    path
}

/// Sets the mtime of `path` and of everything under it to `days` days ago.
fn age(path: &Path, days: u64) {
    let at = SystemTime::now() - Duration::from_secs(days * DAY);
    if path.is_dir() {
        for entry in fs::read_dir(path).unwrap() {
            age(&entry.unwrap().path(), days);
        }
    }
    fs::File::open(path).unwrap().set_modified(at).unwrap();
}

/// Starts the sandbox's daemon, which runs a pass as it starts.
fn start(sandbox: &Sandbox) {
    let out = sandbox.factory(&["status"]);
    assert_eq!(out.code, 0, "{out:?}");
}

/// The ledger's prune events once there are `n`.
fn prunes(sandbox: &Sandbox, n: usize) -> Vec<Value> {
    let seen = poll_until(|| sandbox.events("prune").len() >= n);
    let events = sandbox.events("prune");
    assert!(
        seen,
        "{n} prune events wanted: {:?}",
        sandbox.ledger_lines()
    );
    events
}

fn state(rel: &str) -> String {
    format!("state/factory/{rel}")
}

#[test]
fn a_folder_unchanged_for_30_days_goes_whole_and_one_with_a_newer_file_stays() {
    let sandbox = Sandbox::new();
    // Stand in for agents' sweeps, review rounds and lead reports.
    put(&sandbox, &state("notes/App/sweep/a.log"), "12345");
    put(&sandbox, &state("notes/App/sweep/deep/b.log"), "123");
    age(&sandbox.path(state("notes/App/sweep")), 31);
    put(&sandbox, &state("notes/App/live/old.log"), "1234567");
    age(&sandbox.path(state("notes/App/live")), 31);
    put(&sandbox, &state("notes/App/live/new.log"), "x");
    put(&sandbox, &state("notes/App/recent/a.log"), "x");
    age(&sandbox.path(state("notes/App/recent")), 29);
    put(&sandbox, &state("reviews/App/t1-r1.md"), "1234");
    age(&sandbox.path(state("reviews/App/t1-r1.md")), 31);
    put(&sandbox, &state("reviews/App/t2-r1.md"), "x");
    put(&sandbox, &state("leads/App/old/notes.md"), "12");
    age(&sandbox.path(state("leads/App/old")), 40);
    put(&sandbox, &state("leads/screens/lead-old.txt"), "1");
    age(&sandbox.path(state("leads/screens/lead-old.txt")), 31);
    // An agent's push log in the scratch folder the global CLAUDE.md sends them to.
    put(&sandbox, &state("scratch/App/push-t1.log"), "123456");
    age(&sandbox.path(state("scratch/App/push-t1.log")), 31);
    put(&sandbox, &state("scratch/App/push-t2.log"), "x");

    start(&sandbox);
    let events = prunes(&sandbox, 1);

    for gone in [
        "notes/App/sweep",
        "reviews/App/t1-r1.md",
        "leads/App/old",
        "leads/screens/lead-old.txt",
        "scratch/App/push-t1.log",
    ] {
        assert!(!sandbox.path(state(gone)).exists(), "{gone} is still there");
    }
    for kept in [
        "notes/App/live/old.log",
        "notes/App/live/new.log",
        "notes/App/recent/a.log",
        "reviews/App/t2-r1.md",
        "scratch/App/push-t2.log",
    ] {
        assert!(sandbox.path(state(kept)).exists(), "{kept} went");
    }
    let root = sandbox.path("state/factory");
    let named = |rel: &str| root.join(rel).to_string_lossy().into_owned();
    assert_eq!(events.len(), 1, "{events:?}");
    let event = &events[0];
    assert_eq!(
        event["removed"],
        json!([
            named("leads/App/old"),
            named("leads/screens/lead-old.txt"),
            named("notes/App/sweep"),
            named("reviews/App/t1-r1.md"),
            named("scratch/App/push-t1.log"),
        ])
    );
    assert_eq!(event["count"], 5);
    // 5 + 3 in the sweep, 4, 2, 1 and 6: what the files held, not their folders.
    assert_eq!(event["bytes"], 21);
}

#[test]
fn loose_agent_logs_beside_worktrees_go_and_the_worktrees_stay() {
    let sandbox = Sandbox::new();
    let trees = "home/.herdr/worktrees/App";
    for log in [
        "push.log",
        "push-t12.log",
        "t7-push.log",
        "ci.wait",
        "t9-ci.wait",
        "chk-lint.log",
    ] {
        put(&sandbox, &format!("{trees}/{log}"), "12");
    }
    // Not an agent log: some other file someone keeps there.
    put(&sandbox, &format!("{trees}/plan.md"), "x");
    // A worktree, with a push log of its own that the worktree keeps.
    put(&sandbox, &format!("{trees}/t1/push.log"), "x");
    age(&sandbox.path(trees), 31);
    put(&sandbox, &format!("{trees}/push-t13.log"), "x");

    start(&sandbox);
    let event = prunes(&sandbox, 1).remove(0);

    for kept in ["plan.md", "t1/push.log", "push-t13.log"] {
        assert!(
            sandbox.path(format!("{trees}/{kept}")).exists(),
            "{kept} went"
        );
    }
    let mut removed: Vec<String> = serde_json::from_value(event["removed"].clone()).unwrap();
    removed.sort();
    let mut want: Vec<String> = [
        "chk-lint.log",
        "ci.wait",
        "push-t12.log",
        "push.log",
        "t7-push.log",
        "t9-ci.wait",
    ]
    .iter()
    .map(|log| {
        sandbox
            .path(format!("{trees}/{log}"))
            .to_string_lossy()
            .into_owned()
    })
    .collect();
    want.sort();
    assert_eq!(removed, want);
    for log in &want {
        assert!(!Path::new(log).exists(), "{log} is still there");
    }
    assert_eq!(event["bytes"], 12);
}

#[test]
fn the_wiki_the_ledger_and_the_stores_are_never_touched() {
    let sandbox = Sandbox::new();
    let wiki = put(
        &sandbox,
        "home/.local/share/factory/wiki/App/index.md",
        "# App\n",
    );
    let stores = ["metrics.db", "factory.db", "lab.db"].map(|db| sandbox.path(state(db)));
    for db in &stores {
        // Stands in for the stores an earlier factory left, with a row of its own in each.
        seed::write(
            db,
            "CREATE TABLE kept (row TEXT); INSERT INTO kept VALUES ('old');",
        );
    }
    // Stands in for the ledger an earlier factory wrote, a year ago.
    let old = r#"{"ts":"2025-12-01T00:00:00.000Z","type":"note"}"#;
    seed::rewrite_ledger(&sandbox.ledger(), |_| format!("{old}\n"));
    put(&sandbox, &state("notes/App/sweep/a.log"), "1");
    for path in stores.iter().chain([&wiki, &sandbox.ledger()]) {
        age(path, 400);
    }
    age(&sandbox.path("home/.local/share/factory/wiki"), 400);
    age(&sandbox.path(state("notes")), 400);

    start(&sandbox);
    let event = prunes(&sandbox, 1).remove(0);

    assert_eq!(event["count"], 1, "{event}");
    assert_eq!(fs::read_to_string(&wiki).unwrap(), "# App\n");
    for db in &stores {
        assert!(db.exists(), "{} went", db.display());
    }
    assert_eq!(sandbox.ledger_lines()[0], old);
}

#[test]
fn links_are_never_followed_out_of_the_folders() {
    let sandbox = Sandbox::new();
    // Stand in for the wiki and a repo checkout a link might lead to.
    let elsewhere = sandbox.path("elsewhere");
    put(&sandbox, "elsewhere/App/page/a.md", "1");
    put(&sandbox, "elsewhere/push.log", "1");
    age(&elsewhere, 400);
    // The notes folder itself, a repo's reviews and a worktree repo folder, each a link.
    fs::create_dir_all(sandbox.path("state/factory/reviews")).unwrap();
    fs::create_dir_all(sandbox.path("home/.herdr/worktrees")).unwrap();
    for link in [
        "state/factory/notes",
        "state/factory/reviews/App",
        "home/.herdr/worktrees/App",
    ] {
        std::os::unix::fs::symlink(&elsewhere, sandbox.path(link)).unwrap();
    }

    // A real folder beside them, so the pass has something to say.
    put(&sandbox, &state("leads/App/old/a.md"), "1");
    age(&sandbox.path(state("leads/App/old")), 400);

    start(&sandbox);
    let event = prunes(&sandbox, 1).remove(0);

    assert_eq!(event["count"], 1, "{event}");
    assert!(sandbox.path("elsewhere/App/page/a.md").exists());
    assert!(sandbox.path("elsewhere/push.log").exists());
}

#[test]
fn keep_days_can_keep_things_longer_but_never_shorter() {
    for (keep_days, gone, kept) in [(1, "d31", "d2"), (40, "d41", "d31")] {
        let sandbox = Sandbox::new();
        put(
            &sandbox,
            "config/factory/config.toml",
            &format!("[prune]\nkeep_days = {keep_days}\n"),
        );
        for (name, days) in [("d2", 2), ("d31", 31), ("d41", 41)] {
            put(&sandbox, &state(&format!("notes/App/{name}/a.log")), "1");
            age(&sandbox.path(state(&format!("notes/App/{name}"))), days);
        }

        start(&sandbox);
        prunes(&sandbox, 1);

        assert!(
            !sandbox.path(state(&format!("notes/App/{gone}"))).exists(),
            "keep_days {keep_days}: {gone} stayed"
        );
        assert!(
            sandbox.path(state(&format!("notes/App/{kept}"))).exists(),
            "keep_days {keep_days}: {kept} went"
        );
    }
}

/// When the event `event` landed.
fn landed(event: &Value) -> jiff::Timestamp {
    event["ts"].as_str().unwrap().parse().unwrap()
}

#[test]
fn a_pass_runs_once_a_day_and_a_restart_does_not_run_it_again() {
    let (sandbox, skew) = skewed();
    put(&sandbox, &state("notes/App/first/a.log"), "1");
    age(&sandbox.path(state("notes/App/first")), 31);
    start(&sandbox);
    prunes(&sandbox, 1);
    assert!(!sandbox.path(state("notes/App/first")).exists());

    stop_daemon(&sandbox);
    put(&sandbox, &state("notes/App/second/a.log"), "1");
    age(&sandbox.path(state("notes/App/second")), 31);
    start(&sandbox);
    fs::write(&skew, (DAY + 60).to_string()).unwrap();
    let events = prunes(&sandbox, 2);

    // The second pass is the day-later one: a pass on the restart would have landed first.
    let apart = landed(&events[1]).duration_since(landed(&events[0]));
    assert!(apart.as_secs() >= DAY as i64, "{events:?}");
    assert_eq!(
        events[1]["removed"],
        json!([sandbox.path(state("notes/App/second")).to_string_lossy()])
    );
}

#[test]
fn no_pass_runs_until_its_start_can_be_recorded() {
    let (sandbox, skew) = skewed();
    put(&sandbox, &state("notes/App/first/a.log"), "1");
    age(&sandbox.path(state("notes/App/first")), 31);
    start(&sandbox);
    prunes(&sandbox, 1);
    put(&sandbox, &state("notes/App/sweep/a.log"), "1");
    age(&sandbox.path(state("notes/App/sweep")), 31);
    // Stands in for another writer holding the daemon's database when the next pass falls due.
    let lock = seed::hold_write_lock(&sandbox.path(state("factory.db")));
    fs::write(&skew, (DAY + 60).to_string()).unwrap();
    let log = || fs::read_to_string(sandbox.path("run/factory/daemon.log")).unwrap_or_default();
    assert!(
        poll_until(|| log().contains("cannot record the pass")),
        "{}",
        log()
    );
    assert!(sandbox.path(state("notes/App/sweep")).exists());
    assert_eq!(sandbox.events("prune").len(), 1);

    drop(lock);
    let events = prunes(&sandbox, 2);
    assert_eq!(events[1]["count"], 1, "{events:?}");
    assert!(!sandbox.path(state("notes/App/sweep")).exists());
}

#[test]
fn a_file_written_while_its_folder_goes_stays_and_keeps_the_folder() {
    let sandbox = Sandbox::new();
    // The test build waits at this FIFO just before it unlinks each file, until a test has
    // opened and closed it: the moment an agent's write would race the prune.
    let hold = sandbox.path("prune-hold");
    rustix::fs::mknodat(
        rustix::fs::CWD,
        &hold,
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::from_raw_mode(0o600),
        0,
    )
    .unwrap();
    let sandbox = sandbox.env("FACTORY_PRUNE_HOLD", &hold);
    let log = put(&sandbox, &state("notes/App/sweep/deep/b.log"), "old");
    age(&sandbox.path(state("notes/App/sweep")), 31);

    start(&sandbox);
    let mut held = None;
    let reached = poll_until(|| {
        held = fs::OpenOptions::new()
            .write(true)
            .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32)
            .open(&hold)
            .ok();
        held.is_some()
    });
    assert!(reached, "the pass never reached the file");
    // An agent writes its log again, as `>` does, while the pass is removing the folder.
    fs::write(&log, "new").unwrap();
    drop(held);

    let daemon_log =
        || fs::read_to_string(sandbox.path("run/factory/daemon.log")).unwrap_or_default();
    let sweep = sandbox.path(state("notes/App/sweep"));
    assert!(
        poll_until(|| daemon_log().contains(&format!("cannot remove {}", sweep.display()))),
        "{}",
        daemon_log()
    );
    assert_eq!(fs::read_to_string(&log).unwrap(), "new");
    assert!(sandbox.events("prune").is_empty());
}

/// Logs `kind` for the lead `slug` of `App` as landed `days` days ago, as a lead's spawn or
/// close logs it.
fn log_lead(sandbox: &Sandbox, kind: &str, slug: &str, days: u64, pairs: &[&str]) {
    let at = jiff::Timestamp::now() - jiff::SignedDuration::from_secs((days * DAY) as i64);
    let (slug, ts) = (format!("slug={slug}"), format!("ts={at}"));
    let mut args = vec!["log", kind, "repo=App", &slug, &ts];
    args.extend_from_slice(pairs);
    let out = sandbox.factory(&args);
    assert_eq!(out.code, 0, "{out:?}");
}

#[test]
fn notes_of_a_lead_closed_over_14_days_ago_go_and_an_open_or_kept_leads_stay_whatever_their_age() {
    let (sandbox, skew) = skewed();
    // Each lead is a day younger here than at the pass under test, a day on.
    log_lead(&sandbox, "lead-start", "done", 19, &[]);
    log_lead(&sandbox, "lead-end", "done", 14, &[]);
    log_lead(&sandbox, "lead-start", "just-done", 15, &[]);
    log_lead(&sandbox, "lead-end", "just-done", 12, &[]);
    log_lead(&sandbox, "lead-start", "open", 60, &[]);
    // Closed long ago, then started again: open once more.
    log_lead(&sandbox, "lead-start", "back", 40, &[]);
    log_lead(&sandbox, "lead-end", "back", 30, &[]);
    log_lead(&sandbox, "lead-start", "back", 1, &[]);
    // Ended, but judged not to be closed: its workspace stays, for a PR still open.
    log_lead(&sandbox, "lead-start", "parked", 19, &[]);
    let kept = ["kept=workspace", "why=its PR is still open"];
    log_lead(&sandbox, "lead-end", "parked", 14, &kept);
    put(&sandbox, &state("notes/App/done/logcat.txt"), "1234567");
    put(&sandbox, &state("notes/App/done/deep/a.md"), "123");
    put(&sandbox, &state("notes/App/just-done/a.md"), "x");
    put(&sandbox, &state("notes/App/open/a.md"), "x");
    age(&sandbox.path(state("notes/App/open")), 45);
    put(&sandbox, &state("notes/App/back/a.md"), "x");
    age(&sandbox.path(state("notes/App/back")), 35);
    put(&sandbox, &state("notes/App/parked/a.md"), "x");

    // The first log started the daemon, whose pass found no notes: the next is due a day on.
    fs::write(&skew, (DAY + 60).to_string()).unwrap();
    let events = prunes(&sandbox, 1);

    assert!(!sandbox.path(state("notes/App/done")).exists());
    for kept in ["just-done", "open", "back", "parked"] {
        let rel = state(&format!("notes/App/{kept}/a.md"));
        assert!(sandbox.path(rel).exists(), "{kept} went");
    }
    let done = sandbox.path(state("notes/App/done"));
    assert_eq!(
        events[0]["removed"],
        json!([done.to_string_lossy()]),
        "{events:?}"
    );
    let log = fs::read_to_string(sandbox.path("run/factory/daemon.log")).unwrap_or_default();
    let said: Vec<&str> = log
        .lines()
        .filter(|l| l.contains("prune: removed"))
        .collect();
    assert_eq!(
        said,
        [format!(
            "factory: prune: removed {} (10 bytes)",
            done.display()
        )],
        "{log}"
    );
}
