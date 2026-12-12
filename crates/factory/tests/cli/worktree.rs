//! `factory worktree setup`: a ticket's new worktree readied, against a real git repo and a fake
//! bun.

use std::fs;
use std::path::PathBuf;

use serde_json::{Value, json};

use crate::support::{Sandbox, run};

/// The sandbox's repo with a `bun.lock` on `work`, and a ticket worktree `t12` cut from it.
fn ticket_worktree(sandbox: &Sandbox, bun_lock: bool) -> PathBuf {
    let repo = sandbox.repo();
    if bun_lock {
        fs::write(repo.join("bun.lock"), "{}\n").expect("write bun.lock");
        sandbox.git(&repo, &["add", "bun.lock"]);
        sandbox.git(&repo, &["commit", "-q", "-m", "chore: lock"]);
    }
    let worktree = sandbox.path("worktrees/repo-t12");
    let path = worktree.to_str().expect("a UTF-8 path");
    sandbox.git(&repo, &["worktree", "add", "-q", "-b", "t12", path]);
    worktree
}

/// Where `factory worktree setup` logs the setup of `ticket_worktree`'s worktree: in its own git dir.
fn setup_log(sandbox: &Sandbox) -> PathBuf {
    sandbox.path("repo/.git/worktrees/repo-t12/factory-setup.log")
}

#[test]
fn a_worktree_with_a_bun_lock_gets_its_deps_installed() {
    let sandbox = Sandbox::new();
    let worktree = ticket_worktree(&sandbox, true);
    let seen = sandbox.path("bun-saw");
    sandbox.fake(
        "bun",
        &format!(
            "pwd > '{seen}'; echo installed 3 packages",
            seen = seen.display()
        ),
    );
    let path = worktree.to_str().expect("a UTF-8 path");

    let out = sandbox.factory(&["worktree", "setup", path, "--json"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(sandbox.calls("bun"), [["install", "--frozen-lockfile"]]);
    assert_eq!(fs::read_to_string(&seen).expect("bun ran").trim(), path);
    let log = setup_log(&sandbox);
    let said: Value = serde_json::from_str(out.stdout.trim()).expect("one JSON line");
    assert_eq!(
        said,
        json!({
            "worktree": path,
            "repo": "repo",
            "setup": {
                "command": "bun install --frozen-lockfile",
                "outcome": "ok",
                "log": log.display().to_string(),
            },
        })
    );
    assert!(
        fs::read_to_string(&log)
            .expect("the setup log")
            .contains("installed 3 packages")
    );
}

/// Writes the factory config, `$XDG_CONFIG_HOME/factory/config.toml`.
fn configure(sandbox: &Sandbox, toml: &str) {
    let dir = sandbox.path("config/factory");
    fs::create_dir_all(&dir).expect("create the factory config dir");
    fs::write(dir.join("config.toml"), toml).expect("write the factory config");
}

#[test]
fn a_failed_setup_exits_10_naming_its_log() {
    let sandbox = Sandbox::new();
    let worktree = ticket_worktree(&sandbox, true);
    sandbox.fake("bun", "echo 'lockfile had changes' >&2; exit 1");
    let path = worktree.to_str().expect("a UTF-8 path");

    let out = sandbox.factory(&["worktree", "setup", path]);

    assert_eq!(out.code, 10, "{out:?}");
    let log = setup_log(&sandbox);
    assert_eq!(out.stdout.lines().count(), 1, "{out:?}");
    assert!(out.stdout.contains("failed (exit 1)"), "{out:?}");
    assert!(out.stdout.contains(&log.display().to_string()), "{out:?}");
    assert!(
        fs::read_to_string(&log)
            .expect("the setup log")
            .contains("lockfile had changes")
    );

    let out = sandbox.factory(&["worktree", "setup", path, "--json"]);

    assert_eq!(out.code, 10, "{out:?}");
    let said: Value = serde_json::from_str(out.stdout.trim()).expect("one JSON line");
    assert_eq!(said["setup"]["outcome"], "failed");
    assert_eq!(said["setup"]["reason"], "exit 1");
    assert_eq!(said["setup"]["log"], log.display().to_string());
}

#[test]
fn the_repos_configured_setup_runs_in_place_of_bun_from_any_dir_in_the_worktree() {
    let sandbox = Sandbox::new();
    let worktree = ticket_worktree(&sandbox, true);
    sandbox.fake("bun", "exit 0");
    configure(&sandbox, "[worktree.setup]\nrepo = \"touch readied\"\n");
    let inside = worktree.join("src");
    fs::create_dir(&inside).expect("create a dir in the worktree");

    let out = sandbox.factory(&["worktree", "setup", inside.to_str().expect("UTF-8")]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(
        sandbox.git(&worktree, &["status", "--porcelain", "--", "readied"]),
        "?? readied\n",
        "ran at the worktree's top"
    );
    assert!(sandbox.calls("bun").is_empty());
}

#[test]
fn a_worktree_with_no_setup_to_run_is_left_alone() {
    let sandbox = Sandbox::new();
    let worktree = ticket_worktree(&sandbox, false);
    sandbox.fake("bun", "exit 0");

    let out = sandbox.factory(&[
        "worktree",
        "setup",
        worktree.to_str().expect("UTF-8"),
        "--json",
    ]);

    assert_eq!(out.code, 0, "{out:?}");
    assert!(sandbox.calls("bun").is_empty());
    let said: Value = serde_json::from_str(out.stdout.trim()).expect("one JSON line");
    assert_eq!(said["setup"], Value::Null, "{said}");
    assert!(!setup_log(&sandbox).exists());
}

#[test]
fn an_empty_configured_setup_leaves_even_a_bun_worktree_alone() {
    let sandbox = Sandbox::new();
    let worktree = ticket_worktree(&sandbox, true);
    sandbox.fake("bun", "exit 0");
    configure(&sandbox, "[worktree.setup]\nrepo = \"\"\n");

    let out = sandbox.factory(&["worktree", "setup", worktree.to_str().expect("UTF-8")]);

    assert_eq!(out.code, 0, "{out:?}");
    assert!(out.stdout.contains("nothing to set up"), "{out:?}");
    assert!(
        out.stdout
            .contains("[worktree.setup] disables setup for repo"),
        "{out:?}"
    );
    assert!(!out.stdout.contains("no bun.lock"), "{out:?}");
    assert!(sandbox.calls("bun").is_empty());
}

/// A git hook (the pre-push verify) hands `GIT_DIR` and its kin to every process it starts:
/// none of them stands in for the worktree named, which git finds from its directory alone.
#[test]
fn a_hooks_git_variables_never_stand_in_for_the_worktree_named() {
    let sandbox = Sandbox::new();
    let worktree = ticket_worktree(&sandbox, true);
    sandbox.fake("bun", "exit 0");
    let path = worktree.to_str().expect("a UTF-8 path");
    let repo = sandbox.path("repo");
    let git_dir = repo.join(".git");
    let nowhere = sandbox.path("nowhere");
    let mut cmd = sandbox.factory_command(&["worktree", "setup", path, "--json"]);
    cmd.env("GIT_DIR", &git_dir)
        .env("GIT_WORK_TREE", &repo)
        .env("GIT_IMPLICIT_WORK_TREE", "0")
        .env("GIT_INDEX_FILE", nowhere.join("index"))
        .env("GIT_COMMON_DIR", &git_dir)
        .env("GIT_OBJECT_DIRECTORY", nowhere.join("objects"))
        .env(
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            nowhere.join("alternates"),
        )
        .env("GIT_GRAFT_FILE", nowhere.join("grafts"))
        .env("GIT_SHALLOW_FILE", nowhere.join("shallow"))
        .env("GIT_PREFIX", "src/");

    let out = run(cmd);

    assert_eq!(out.code, 0, "{out:?}");
    let said: Value = serde_json::from_str(out.stdout.trim()).expect("one JSON line");
    assert_eq!(said["worktree"], path, "{said}");
    assert_eq!(said["repo"], "repo", "{said}");
    assert_eq!(
        said["setup"]["log"],
        setup_log(&sandbox).display().to_string(),
        "{said}"
    );
}

/// The output contract's longest default line, as factory's `output::LINE_LIMIT` sets it.
const LINE_LIMIT: usize = 200;

#[test]
fn a_long_configured_setup_keeps_the_line_short_and_its_log_whole() {
    let long = format!("# {}", "x".repeat(300));
    for (command, code) in [(format!("true {long}"), 0), (format!("false {long}"), 10)] {
        let sandbox = Sandbox::new();
        let worktree = ticket_worktree(&sandbox, false);
        configure(
            &sandbox,
            &format!("[worktree.setup]\nrepo = \"{command}\"\n"),
        );

        let out = sandbox.factory(&["worktree", "setup", worktree.to_str().expect("UTF-8")]);

        assert_eq!(out.code, code, "{out:?}");
        let line = out.stdout.trim_end();
        assert_eq!(out.stdout.lines().count(), 1, "{out:?}");
        assert!(line.chars().count() <= LINE_LIMIT, "{line}");
        let log = setup_log(&sandbox).display().to_string();
        assert!(line.contains(&log), "the log is named whole: {line}");
        let head: String = command.chars().take(20).collect();
        assert!(
            line.contains(&format!("`{head}")),
            "the command's start shows: {line}"
        );

        let out = sandbox.factory(&[
            "worktree",
            "setup",
            worktree.to_str().expect("UTF-8"),
            "--json",
        ]);
        let said: Value = serde_json::from_str(out.stdout.trim()).expect("one JSON line");
        assert_eq!(
            said["setup"]["command"],
            command.as_str(),
            "the JSON keeps it whole"
        );
    }
}

#[test]
fn a_long_configured_setup_gives_way_to_long_paths_however_little_room_they_leave() {
    let command = format!("true # {}", "x".repeat(300));
    let failing = format!("false # {}", "x".repeat(300));
    // Each name's length shows twice on the line, in the worktree and in its log's path: from
    // plenty of room for the command, down to none, and on to a log path that alone fills it.
    for name_len in [20, 40, 50, 55, 60, 70, 100, 150, 180] {
        for (command, code) in [(&command, 0), (&failing, 10)] {
            let sandbox = Sandbox::new();
            let repo = sandbox.repo();
            let name = "w".repeat(name_len);
            let worktree = sandbox.path(&name);
            let path = worktree.to_str().expect("a UTF-8 path");
            sandbox.git(&repo, &["worktree", "add", "-q", "-b", "t12", path]);
            configure(
                &sandbox,
                &format!("[worktree.setup]\nrepo = \"{command}\"\n"),
            );

            let out = sandbox.factory(&["worktree", "setup", path]);

            assert_eq!(out.code, code, "{out:?}");
            let line = out.stdout.trim_end();
            let log = sandbox.path(format!("repo/.git/worktrees/{name}/factory-setup.log"));
            assert!(line.contains(&log.display().to_string()), "{line}");
            if line.chars().count() > LINE_LIMIT {
                // Past the limit only for the file it names: the log, and the outcome.
                let least = match code {
                    0 => format!("setup ok; log {}", log.display()),
                    _ => format!("setup failed (exit 1); read {}", log.display()),
                };
                assert_eq!(line, least, "over the limit with more than its log");
                assert!(least.chars().count() > LINE_LIMIT, "{line}");
            }
        }
    }
}

#[test]
fn a_path_outside_any_repo_is_refused() {
    let sandbox = Sandbox::new();
    let plain = sandbox.path("home");
    let missing = sandbox.path("nowhere");

    for dir in [plain, missing] {
        let out = sandbox.factory(&["worktree", "setup", dir.to_str().expect("UTF-8")]);

        assert_eq!(out.code, 3, "{out:?}");
        assert!(out.stderr.contains("is not a git worktree"), "{out:?}");
    }
}
