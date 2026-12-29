//! The daemon's daily prune: folders in notes, reviews and leads that nothing has changed in for
//! 30 days go whole, and so do the loose logs agents leave beside their herdr worktrees. Each pass
//! that removes anything says what and how many bytes in one ledger event, and logs a line per
//! thing removed. A local branch that main has goes too, a day after its last use.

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
    (
        sandbox
            .env("FACTORY_CLOCK_SKEW_FILE", &skew)
            .env("FACTORY_LOOK_MS", "200"),
        skew,
    )
}

/// Writes `body` at `rel` in the sandbox, making its folders.
pub(crate) fn put(sandbox: &Sandbox, rel: &str, body: &str) -> PathBuf {
    let path = sandbox.path(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, body).unwrap();
    path
}

/// Sets the mtime of `path` and of everything under it to `days` days ago.
pub(crate) fn age(path: &Path, days: u64) {
    let at = SystemTime::now() - Duration::from_secs(days * DAY);
    if path.is_dir() {
        for entry in fs::read_dir(path).unwrap() {
            age(&entry.unwrap().path(), days);
        }
    }
    fs::File::open(path).unwrap().set_modified(at).unwrap();
}

/// Starts the sandbox's daemon, which runs a pass as it starts.
pub(crate) fn start(sandbox: &Sandbox) {
    let out = sandbox.factory(&["status"]);
    assert_eq!(out.code, 0, "{out:?}");
}

/// The ledger's prune events once there are `n`.
pub(crate) fn prunes(sandbox: &Sandbox, n: usize) -> Vec<Value> {
    let seen = poll_until(|| sandbox.events("prune").len() >= n);
    let events = sandbox.events("prune");
    assert!(
        seen,
        "{n} prune events wanted: {:?}",
        sandbox.ledger_lines()
    );
    events
}

pub(crate) fn state(rel: &str) -> String {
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
    for (db, version) in stores.iter().zip([0, 8, 3]) {
        // Stands in for the stores an earlier factory left at the schema this one reads, with a row
        // of its own in each.
        seed::write(
            db,
            &format!(
                "CREATE TABLE kept (row TEXT); INSERT INTO kept VALUES ('old');
                 PRAGMA user_version = {version};"
            ),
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
    let sandbox = sandbox.env("FACTORY_BUSY_MS", "500");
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

/// The FIFO the test build waits at just before it removes something, until a test has opened and
/// closed it: the moment an agent's write would race the prune.
pub(crate) fn make_hold(sandbox: &Sandbox) -> PathBuf {
    let hold = sandbox.path("prune-hold");
    rustix::fs::mknodat(
        rustix::fs::CWD,
        &hold,
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::from_raw_mode(0o600),
        0,
    )
    .unwrap();
    hold
}

/// The test's end of `hold`, once a pass waits at the other.
pub(crate) fn open_hold(hold: &Path) -> Option<fs::File> {
    fs::OpenOptions::new()
        .write(true)
        .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32)
        .open(hold)
        .ok()
}

#[test]
fn a_file_written_while_its_folder_goes_stays_and_keeps_the_folder() {
    let sandbox = Sandbox::new();
    let hold = make_hold(&sandbox);
    let sandbox = sandbox.env("FACTORY_PRUNE_HOLD", &hold);
    let log = put(&sandbox, &state("notes/App/sweep/deep/b.log"), "old");
    age(&sandbox.path(state("notes/App/sweep")), 31);

    start(&sandbox);
    let mut held = None;
    let reached = poll_until(|| {
        held = open_hold(&hold);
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

/// Writes a file of `len` bytes at `rel` in the state folder, last changed `days` days ago.
fn aged_file(sandbox: &Sandbox, rel: &str, len: usize, days: u64) -> PathBuf {
    let path = put(sandbox, &state(rel), &"x".repeat(len));
    age(&path, days);
    path
}

/// One byte more than the big-file rule leaves be.
const BIG: usize = 1_000_001;

/// Fills a young entry of each folder with what the big-file rule takes and what it leaves:
/// (the files that go, the files that stay).
fn big_and_small(sandbox: &Sandbox) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut gone: Vec<PathBuf> = ["apk", "aab", "mp4", "png"]
        .iter()
        .map(|ext| aged_file(sandbox, &format!("notes/App/t1/old.{ext}"), BIG, 8))
        .collect();
    gone.push(aged_file(
        sandbox,
        "scratch/App/deep/er/device-logcat.txt",
        3,
        8,
    ));
    gone.push(aged_file(sandbox, "scratch/App/build.apk", BIG, 8));
    let kept = vec![
        aged_file(sandbox, "notes/App/t1/young.apk", BIG, 6),
        aged_file(sandbox, "notes/App/t1/small.apk", BIG - 1, 8),
        aged_file(sandbox, "notes/App/t1/old.log", BIG, 8),
        aged_file(sandbox, "notes/App/t1/old.jsonl", BIG, 8),
        aged_file(sandbox, "scratch/App/deep/old.txt", BIG, 8),
        aged_file(sandbox, "notes/App/t1/old.bin", BIG, 8),
        aged_file(sandbox, "reviews/App/t1/old.log", BIG, 8),
        aged_file(sandbox, "leads/App/t1/device-logcat.txt", BIG, 8),
    ];
    (gone, kept)
}

fn assert_went_and_stayed(gone: &[PathBuf], kept: &[PathBuf]) {
    for path in gone {
        assert!(!path.exists(), "{} stayed", path.display());
    }
    for path in kept {
        assert!(path.exists(), "{} went", path.display());
    }
}

#[test]
fn a_big_file_unchanged_for_a_week_goes_from_a_young_entry_of_notes_and_scratch() {
    let sandbox = Sandbox::new();
    let (gone, kept) = big_and_small(&sandbox);
    // A link with a big file's name, to a big old file outside.
    let outside = put(&sandbox, "elsewhere/dir/a.apk", &"x".repeat(BIG));
    age(&sandbox.path("elsewhere"), 400);
    std::os::unix::fs::symlink(&outside, sandbox.path(state("notes/App/t1/link.apk"))).unwrap();
    std::os::unix::fs::symlink(
        sandbox.path("elsewhere/dir"),
        sandbox.path(state("notes/App/t1/linked")),
    )
    .unwrap();

    start(&sandbox);
    let event = prunes(&sandbox, 1).remove(0);

    assert_went_and_stayed(&gone, &kept);
    assert!(outside.exists());
    assert!(sandbox.path(state("notes/App/t1/link.apk")).is_symlink());
    assert_eq!(event["big_files"], gone.len(), "{event}");
    assert_eq!(event["big_bytes"], 5 * BIG + 3, "{event}");
    assert_eq!(event["count"], 0, "{event}");
    assert_eq!(event["bytes"], 0, "{event}");
    assert_eq!(event["removed"], json!([]), "{event}");
}

#[test]
fn taking_a_big_file_does_not_make_its_folder_look_changed() {
    let sandbox = Sandbox::new();
    aged_file(&sandbox, "notes/App/t1/deep/big.apk", BIG, 8);
    aged_file(&sandbox, "notes/App/t1/small.log", 1, 8);
    age(&sandbox.path(state("notes/App/t1")), 20);
    let changed = |rel: &str| {
        let meta = fs::metadata(sandbox.path(state(rel))).unwrap();
        meta.modified().unwrap()
    };
    let before = [changed("notes/App/t1"), changed("notes/App/t1/deep")];

    start(&sandbox);
    prunes(&sandbox, 1);

    let after = [changed("notes/App/t1"), changed("notes/App/t1/deep")];
    assert_eq!(after, before);
}

#[test]
fn big_file_days_is_two_at_least() {
    for (days, gone, kept) in [(1, 3, 1), (10, 11, 9)] {
        let sandbox = Sandbox::new();
        put(
            &sandbox,
            "config/factory/config.toml",
            &format!("[prune]\nbig_file_days = {days}\n"),
        );
        let gone = aged_file(&sandbox, "notes/App/t1/gone.apk", BIG, gone);
        let kept = aged_file(&sandbox, "notes/App/t1/kept.apk", BIG, kept);

        start(&sandbox);
        prunes(&sandbox, 1);

        assert_went_and_stayed(&[gone], &[kept]);
    }
}

#[test]
fn a_dry_run_says_what_a_pass_would_remove_and_removes_nothing() {
    let sandbox = Sandbox::new();
    start(&sandbox);
    stop_daemon(&sandbox);
    let (gone, kept) = big_and_small(&sandbox);
    let stale = put(&sandbox, &state("leads/App/old/a.md"), "12345");
    age(&sandbox.path(state("leads/App/old")), 31);

    let out = sandbox.factory(&["prune", "--dry-run"]);

    let list = sandbox.path(state("prune-dry-run.txt"));
    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(
        out.stdout,
        format!(
            "would remove 1 entry (5 bytes), {} big files ({} bytes), 0 worktrees (0 bytes) and 0 branches → {}\n",
            gone.len(),
            5 * BIG + 3,
            list.display()
        )
    );
    assert_went_and_stayed(&[], &gone);
    assert_went_and_stayed(&[], &kept);
    assert!(stale.exists());
    let listed = fs::read_to_string(&list).unwrap();
    assert_eq!(listed.lines().count(), gone.len() + 1, "{listed}");
    for path in &gone {
        assert!(listed.contains(path.to_str().unwrap()), "{listed}");
    }
}

#[test]
fn factory_prune_runs_a_pass_now() {
    let sandbox = Sandbox::new();
    // The daemon's pass of the day takes this, so the pass below is the command's.
    put(&sandbox, &state("notes/App/old/a.log"), "1");
    age(&sandbox.path(state("notes/App/old")), 31);
    start(&sandbox);
    prunes(&sandbox, 1);
    let big = aged_file(&sandbox, "scratch/App/build.apk", BIG, 8);

    let out = sandbox.factory(&["prune"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(
        out.stdout,
        format!(
            "removed 0 entries (0 bytes), 1 big file ({BIG} bytes), 0 worktrees (0 bytes) and 0 branches\n"
        )
    );
    assert_eq!(out.stderr, "");
    assert!(!big.exists());
    assert_eq!(prunes(&sandbox, 2)[1]["big_files"], 1);
}

/// The checkout App, its main on the sandbox's GitHub, with gh serving `pulls` as its pull
/// requests, which the daemon's stats have read.
pub(crate) fn app(sandbox: &Sandbox, pulls: &Value) -> PathBuf {
    let app = sandbox.kode_repo("App", "git@github.com:CPT-Dawn/App.git");
    sandbox.github_repo("App");
    sandbox.git_ago(&app, 72, &["commit", "-q", "--allow-empty", "-m", "a"]);
    sandbox.git(&app, &["push", "-q", "origin", "main"]);
    put(sandbox, "pulls.json", &pulls.to_string());
    sandbox.fake(
        "gh",
        &format!(
            r#"for path; do :; done
body='{{"workflow_runs":[]}}'
case "$path" in */pulls*) body=$(cat '{}');; esac
printf 'HTTP/2.0 200 OK\n\n%s' "$body""#,
            sandbox.path("pulls.json").display()
        ),
    );
    let out = sandbox.factory(&["stats", "collect"]);
    assert_eq!(out.code, 0, "{out:?}");
    app
}

/// The local branches git lists in `repo`.
pub(crate) fn branches(sandbox: &Sandbox, repo: &Path) -> Vec<String> {
    sandbox
        .git(repo, &["branch", "--format=%(refname:short)"])
        .lines()
        .map(str::to_owned)
        .collect()
}

pub(crate) fn head(sandbox: &Sandbox, repo: &Path, rev: &str) -> String {
    sandbox.git(repo, &["rev-parse", rev]).trim().to_owned()
}

/// Commits on a new `branch` two days ago, and merges it into the main on GitHub alone: the
/// checkout's own `origin/main` stays behind.
fn merge_on_github(sandbox: &Sandbox, repo: &Path, branch: &str) {
    let main = head(sandbox, repo, "origin/main");
    sandbox.git_ago(repo, 48, &["checkout", "-q", "-b", branch, "origin/main"]);
    sandbox.git_ago(repo, 48, &["commit", "-q", "--allow-empty", "-m", branch]);
    sandbox.git(repo, &["push", "-q", "origin", "HEAD:main"]);
    sandbox.git(repo, &["update-ref", "refs/remotes/origin/main", &main]);
    sandbox.git(repo, &["checkout", "-q", "main"]);
}

#[test]
fn a_branch_that_main_has_goes_a_day_after_its_last_use() {
    let sandbox = Sandbox::new();
    let open = json!([{"number": 1, "state": "open", "head": {"ref": "open"},
                       "created_at": "2026-01-01T00:00:00Z"}]);
    let app = app(&sandbox, &open);
    merge_on_github(&sandbox, &app, "done");
    let done = head(&sandbox, &app, "done");
    for (branch, hours) in [("open", 48), ("held", 48), ("resting", 23), ("fresh", 0)] {
        sandbox.git_ago(
            &app,
            hours,
            &["branch", "--no-track", branch, "origin/main"],
        );
    }
    let held = sandbox.path("wt/held");
    let args = ["worktree", "add", "-q", held.to_str().unwrap(), "held"];
    sandbox.git(&app, &args);
    // The main checkout is on a branch of its own, so nothing but its name keeps main.
    sandbox.git_ago(&app, 48, &["checkout", "-q", "-b", "here"]);
    sandbox.git_ago(&app, 48, &["checkout", "-q", "-b", "ahead"]);
    sandbox.git_ago(&app, 48, &["commit", "-q", "--allow-empty", "-m", "b"]);
    sandbox.git_ago(&app, 48, &["checkout", "-q", "here"]);

    start(&sandbox);
    let events = prunes(&sandbox, 1);

    assert_eq!(
        events[0]["branches"],
        json!([{"repo": "App", "branch": "done", "commit": done}])
    );
    assert_eq!(events[0]["unfetched"], json!([]));
    assert_eq!(
        branches(&sandbox, &app),
        ["ahead", "fresh", "held", "here", "main", "open", "resting"]
    );
}

#[test]
fn a_prune_that_cannot_fetch_works_from_the_main_it_has_and_says_so() {
    let sandbox = Sandbox::new();
    start(&sandbox);
    let app = app(&sandbox, &json!([]));
    merge_on_github(&sandbox, &app, "unseen");
    sandbox.git_ago(&app, 48, &["branch", "--no-track", "done", "origin/main"]);
    sandbox.fake("ssh", "echo 'no route to host' >&2; exit 255");

    let out = sandbox.factory(&["prune"]);

    assert_eq!(
        (out.code, out.stdout.as_str()),
        (
            0,
            "removed 0 entries (0 bytes), 0 big files (0 bytes), 0 worktrees (0 bytes) and 1 branch, \
             1 repo not fetched, so judged by the origin/main it has\n"
        ),
        "{out:?}"
    );
    assert_eq!(branches(&sandbox, &app), ["main", "unseen"]);
    let event = &prunes(&sandbox, 1)[0];
    let why = event["unfetched"][0].as_str().unwrap();
    assert!(
        why.starts_with("App: ")
            && why.contains("no route to host")
            && why.ends_with("run `git fetch` in it to see why"),
        "{why}"
    );
}

#[test]
fn a_dry_run_lists_the_branches_and_deletes_none() {
    let sandbox = Sandbox::new();
    let app = app(&sandbox, &json!([]));
    merge_on_github(&sandbox, &app, "done");
    let done = head(&sandbox, &app, "done");
    let held = sandbox.path("wt/held");
    let args = [
        "worktree",
        "add",
        "-q",
        "-b",
        "held",
        held.to_str().unwrap(),
    ];
    sandbox.git_ago(&app, 48, &args);

    let out = sandbox.factory(&["prune", "--dry-run"]);

    assert!(out.stdout.contains(" and 1 branch → "), "{out:?}");
    let listed = fs::read_to_string(sandbox.path(state("prune-dry-run.txt"))).unwrap();
    assert_eq!(listed, format!("branch\t{done}\tApp: done\n"));
    assert_eq!(branches(&sandbox, &app), ["done", "held", "main"]);
}

/// What `factory prune` says it could not do, one thing.
fn failed(sandbox: &Sandbox) -> String {
    let out = sandbox.factory(&["prune", "--json"]);
    let said: Value = serde_json::from_str(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"));
    assert_eq!(said["failed"].as_array().unwrap().len(), 1, "{said}");
    said["failed"][0].as_str().unwrap().to_owned()
}

#[test]
fn a_repo_whose_pull_requests_were_never_read_keeps_its_branches() {
    let sandbox = Sandbox::new();
    start(&sandbox);
    let app = app(&sandbox, &json!([]));
    sandbox.git_ago(&app, 48, &["branch", "--no-track", "done", "origin/main"]);
    // Another checkout, whose CI runs GitHub gives and whose pull requests it doesn't.
    let moved = sandbox.path("home/Kode/Moved");
    fs::rename(&app, &moved).unwrap();
    fs::remove_file(sandbox.path("pulls.json")).unwrap();
    let out = sandbox.factory(&["stats", "collect"]);
    assert_eq!(out.code, 0, "{out:?}");

    let why = failed(&sandbox);

    assert!(
        why.contains("Moved") && why.contains("factory stats collect"),
        "{why}"
    );
    assert_eq!(branches(&sandbox, &moved), ["done", "main"]);
}

#[test]
fn a_metrics_store_that_cannot_be_read_is_named_and_the_branches_stay() {
    let sandbox = Sandbox::new();
    start(&sandbox);
    let app = app(&sandbox, &json!([]));
    sandbox.git_ago(&app, 48, &["branch", "--no-track", "done", "origin/main"]);
    let store = sandbox.path(state("metrics.db"));
    fs::remove_file(&store).unwrap();
    fs::create_dir(&store).unwrap();

    let why = failed(&sandbox);

    assert!(
        why.contains(store.to_str().unwrap()) && why.contains("run `factory stats collect`"),
        "{why}"
    );
    assert_eq!(branches(&sandbox, &app), ["done", "main"]);
}
