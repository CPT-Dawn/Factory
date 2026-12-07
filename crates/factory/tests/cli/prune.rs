//! The daemon's daily prune: folders in notes, reviews and leads that nothing has changed in for
//! 30 days go whole, and so do the loose logs agents leave beside their herdr worktrees. Each
//! pass that removes anything says what and how many bytes in one ledger event.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};

use crate::support::world::poll_until;
use crate::support::{Sandbox, stop_daemon};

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
    let kept = [
        "home/.local/share/factory/wiki/App/index.md",
        "state/factory/metrics.db",
        "state/factory/factory.db",
        "state/factory/lab.db",
    ];
    for file in kept {
        put(&sandbox, file, "");
    }
    put(&sandbox, &state("notes/App/sweep/a.log"), "1");
    // An old line, as an earlier factory wrote it.
    put(
        &sandbox,
        "state/factory/events.jsonl",
        "{\"ts\":\"2026-01-01T00:00:00.000Z\",\"type\":\"note\"}\n",
    );
    for file in kept {
        age(&sandbox.path(file), 400);
    }
    age(&sandbox.path("state/factory/events.jsonl"), 400);
    age(&sandbox.path(state("notes")), 400);

    start(&sandbox);
    let event = prunes(&sandbox, 1).remove(0);

    assert_eq!(event["count"], 1, "{event}");
    for file in kept {
        assert!(sandbox.path(file).exists(), "{file} went");
    }
    let ledger = sandbox.ledger_lines();
    assert_eq!(
        ledger[0],
        r#"{"ts":"2026-01-01T00:00:00.000Z","type":"note"}"#
    );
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
    // A few of the daemon's looks: none of them may find a pass due.
    std::thread::sleep(Duration::from_secs(3));
    assert!(
        sandbox.path(state("notes/App/second")).exists(),
        "a second pass ran within the day"
    );
    assert_eq!(sandbox.events("prune").len(), 1);

    fs::write(&skew, (DAY + 60).to_string()).unwrap();
    let events = prunes(&sandbox, 2);
    assert_eq!(events.len(), 2, "{events:?}");
    assert!(!sandbox.path(state("notes/App/second")).exists());
}
