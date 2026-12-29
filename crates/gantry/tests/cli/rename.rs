//! `gantry install` on a machine that has the setup under its old name, Factory (#387): the folders
//! move whole and leave a link behind, and until they do Gantry reads them where they are.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, symlink};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};
use rustix::process::Signal;
use serde_json::Value;

use crate::lab::{Agent, for_owner, lab_in};
use crate::router;
use crate::support::{
    Run, Sandbox, finish, kill_group, run, seed, spawn, stop_daemon, waited_on, world,
    write_executable,
};

/// The folders of the old name in a sandbox, each with what Gantry calls it.
const FOLDERS: [(&str, &str); 4] = [
    ("run/factory", "run/gantry"),
    ("state/factory", "state/gantry"),
    ("config/factory", "config/gantry"),
    ("home/.local/share/factory", "home/.local/share/gantry"),
];

/// The units under `name`, as DotFiles keeps them in a stow package.
fn units(sandbox: &Sandbox, name: &str) -> PathBuf {
    let dir = sandbox.path(format!("dots/{name}/.config/systemd/user"));
    fs::create_dir_all(&dir).unwrap();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/units");
    for kind in ["socket", "service"] {
        let text = fs::read_to_string(fixtures.join(format!("gantry.{kind}"))).unwrap();
        fs::write(
            dir.join(format!("{name}.{kind}")),
            text.replace("gantry", name),
        )
        .unwrap();
    }
    dir
}

/// A machine that Factory was installed on and used: its folders with state in them, its binary,
/// and its units.
fn factory_machine() -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.fake("systemctl", "exit 0");
    for (old, _) in FOLDERS {
        fs::create_dir_all(sandbox.path(old)).unwrap();
    }
    let unit_dir = sandbox.path("config/systemd/user");
    fs::create_dir_all(&unit_dir).unwrap();
    for unit in ["factory.socket", "factory.service"] {
        symlink(units(&sandbox, "factory").join(unit), unit_dir.join(unit)).unwrap();
    }
    fs::write(unit_dir.join("factory.slice"), "[Slice]\nCPUWeight=20\n").unwrap();
    let bin = sandbox.path("home/.local/bin");
    fs::create_dir_all(&bin).unwrap();
    write_executable(&bin.join("factory"), "#!/bin/sh\necho factory 1.1.0\n");
    symlink("factory", bin.join("devlab")).unwrap();

    let config = sandbox.path("dots/factory/config.toml");
    fs::write(&config, "").unwrap();
    symlink(config, sandbox.path("config/factory/config.toml")).unwrap();
    let data = sandbox.path("home/.local/share/factory");
    fs::create_dir_all(data.join("wiki/App")).unwrap();
    fs::write(data.join("wiki/App/index.md"), "# App\n").unwrap();
    fs::write(data.join("private-addresses"), "me@example.org\n").unwrap();
    let state = sandbox.path("state/factory");
    for (file, text) in [
        ("reviews/App/t1-r1.md", "VERDICT: clean\n"),
        ("reviews/App/t1-r1.jsonl", "{\"type\":\"thread.started\"}\n"),
        ("notes/App/spec-1/notes.md", "- decided\n"),
        ("scratch/App/build.log", "ok\n"),
    ] {
        fs::create_dir_all(state.join(file).parent().unwrap()).unwrap();
        fs::write(state.join(file), text).unwrap();
    }
    // The daemon, its stores and the metrics, made in the old folders by the build itself.
    for n in 0..3 {
        let out = sandbox.gantry(&["log", "review", &format!("n={n}")]);
        assert_eq!(out.code, 0, "{out:?}");
    }
    let out = sandbox.gantry(&["stats", "collect", "--no-gh"]);
    assert_eq!(out.code, 0, "{out:?}");
    stop_factory_daemon(&sandbox);
    // Stands in for the store Factory made, under the name it gave it.
    for part in ["", "-wal", "-shm"] {
        let name = |db: &str| state.join(format!("{db}.db{part}"));
        if name("gantry").exists() {
            fs::rename(name("gantry"), name("factory")).unwrap();
        }
    }
    // Stands in for the leases and quota readings an older daemon recorded.
    seed::write(
        &state.join("lab.db"),
        "INSERT INTO lease_history (project, seconds) VALUES ('app', 60), ('app', 90);
         INSERT INTO phone_grants (serial, granted_ms) VALUES ('FAKEPHONE01', 5);",
    );
    seed::write(
        &state.join("factory.db"),
        "INSERT INTO usage_history (harness, window, used_percent, resets_ms, seen_ms)
         VALUES ('claude', '5h', 10, 1, 1), ('claude', '5h', 20, 1, 2);",
    );
    sandbox
}

/// Stops a daemon that runs in the old runtime folder, and takes its socket's file away.
fn stop_factory_daemon(sandbox: &Sandbox) {
    let pid = fs::read_to_string(sandbox.path("run/factory/daemon.pid")).unwrap();
    let pid = pid.trim().parse().unwrap();
    kill_group(pid, Signal::TERM);
    assert!(world::poll_until(|| crate::support::daemon_gone(pid)));
}

fn install(sandbox: &Sandbox) -> Run {
    run(install_command(sandbox))
}

fn install_command(sandbox: &Sandbox) -> std::process::Command {
    let units = units(sandbox, "gantry");
    sandbox.gantry_command(&["install", "--units", units.to_str().unwrap()])
}

/// Every table of the databases in the state folder `state`, with its rows.
fn rows(state: &Path) -> BTreeMap<String, i64> {
    let mut rows = BTreeMap::new();
    for name in ["factory.db", "lab.db", "metrics.db"] {
        let db = Connection::open_with_flags(state.join(name), OpenFlags::SQLITE_OPEN_READ_WRITE)
            .unwrap();
        let tables: Vec<String> = db
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        for table in tables {
            let count = db
                .query_row(&format!("SELECT count(*) FROM \"{table}\""), [], |row| {
                    row.get(0)
                })
                .unwrap();
            rows.insert(format!("{name} {table}"), count);
        }
    }
    rows
}

/// Every file under `dir` but a database's WAL files, with its inode and size.
fn files(dir: &Path) -> BTreeMap<PathBuf, (u64, u64)> {
    let mut found = BTreeMap::new();
    let mut folders = vec![dir.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            let meta = fs::symlink_metadata(&path).unwrap();
            let name = path.to_string_lossy().into_owned();
            if meta.is_dir() {
                folders.push(path);
            } else if !name.ends_with("-wal") && !name.ends_with("-shm") {
                let inside = path.strip_prefix(dir).unwrap().to_owned();
                found.insert(inside, (meta.ino(), meta.len()));
            }
        }
    }
    found
}

/// What the state, config and data folders of `sandbox` hold, by the names of `side` of
/// [`FOLDERS`].
fn held(
    sandbox: &Sandbox,
    side: fn(&(&'static str, &'static str)) -> &'static str,
) -> Vec<BTreeMap<PathBuf, (u64, u64)>> {
    FOLDERS[1..]
        .iter()
        .map(|pair| files(&sandbox.path(side(pair))))
        .collect()
}

fn assert_moved(sandbox: &Sandbox) {
    for (old, new) in FOLDERS {
        assert_eq!(
            fs::read_link(sandbox.path(old)).unwrap(),
            Path::new("gantry"),
            "{old}"
        );
        let new = fs::symlink_metadata(sandbox.path(new)).unwrap();
        assert!(new.is_dir(), "{old}'s new folder: {new:?}");
    }
}

fn assert_not_moved(sandbox: &Sandbox) {
    for (old, new) in FOLDERS {
        assert!(
            fs::symlink_metadata(sandbox.path(old)).unwrap().is_dir(),
            "{old} moved"
        );
        assert!(fs::symlink_metadata(sandbox.path(new)).is_err(), "{new}");
    }
}

#[test]
fn install_moves_factorys_folders_and_loses_no_row_and_no_file() {
    let sandbox = factory_machine();
    let state = sandbox.path("state/factory");
    let (rows_before, files_before) = (rows(&state), held(&sandbox, |pair| pair.0));
    assert!(rows_before["metrics.db sessions"] > 0, "{rows_before:?}");
    assert!(rows_before["metrics.db events"] >= 3, "{rows_before:?}");
    // A session that has a note open through the move, by its old path.
    let mut open = fs::OpenOptions::new()
        .append(true)
        .open(state.join("notes/App/spec-1/notes.md"))
        .unwrap();

    let out = install(&sandbox);

    assert_eq!(out.code, 0, "{out:?}");
    assert_moved(&sandbox);
    assert_eq!(rows(&sandbox.path("state/gantry")), rows_before);
    assert_eq!(held(&sandbox, |pair| pair.1), files_before);
    std::io::Write::write_all(&mut open, b"- still here\n").unwrap();
    for folder in ["state/factory", "state/gantry"] {
        assert_eq!(
            fs::read_to_string(sandbox.path(folder).join("notes/App/spec-1/notes.md")).unwrap(),
            "- decided\n- still here\n"
        );
    }
}

#[test]
fn install_puts_gantrys_units_and_binary_in_place_of_factorys() {
    let sandbox = factory_machine();

    let out = install(&sandbox);

    assert_eq!(out.code, 0, "{out:?}");
    assert!(out.stdout.starts_with("upgraded gantry at "), "{out:?}");
    let unit_dir = sandbox.path("config/systemd/user");
    let mut left: Vec<String> = fs::read_dir(&unit_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    assert_eq!(left, ["gantry.service", "gantry.slice", "gantry.socket"]);
    let calls: Vec<String> = sandbox
        .calls("systemctl")
        .iter()
        .map(|call| call.join(" "))
        .collect();
    assert_eq!(
        calls,
        [
            "--user stop factory.socket factory.service",
            "--user disable factory.socket",
            "--user daemon-reload",
            "--user stop gantry.service",
            "--user enable --now gantry.socket",
        ]
    );
    let bin = sandbox.path("home/.local/bin");
    for alias in ["factory", "devlab"] {
        assert_eq!(
            fs::read_link(bin.join(alias)).unwrap(),
            Path::new("gantry"),
            "{alias}"
        );
    }
}

#[test]
fn a_second_install_moves_nothing_more() {
    let sandbox = factory_machine();
    assert_eq!(install(&sandbox).code, 0);
    let state = sandbox.path("state/gantry");
    let (rows_before, files_before) = (rows(&state), held(&sandbox, |pair| pair.1));

    let out = install(&sandbox);

    assert_eq!(out.code, 0, "{out:?}");
    assert_moved(&sandbox);
    assert_eq!(rows(&state), rows_before);
    assert_eq!(held(&sandbox, |pair| pair.1), files_before);
}

/// That install refuses, naming `running`, and changes nothing.
fn assert_refused(sandbox: &Sandbox, running: &str) {
    let out = install(sandbox);

    assert_eq!(out.code, 75, "{running}: {out:?}");
    assert_eq!(out.stdout, "", "{running}");
    assert_eq!(out.stderr_lines().len(), 1, "{running}: {out:?}");
    let said = format!("gantry: {running} running, ");
    assert!(out.stderr.starts_with(&said), "{running}: {out:?}");
    assert_not_moved(sandbox);
    let calls = sandbox.calls("systemctl");
    assert!(
        !calls.iter().flatten().any(|arg| arg.contains("factory.")),
        "{running}: {calls:?}"
    );
    assert!(
        !sandbox.path("home/.local/bin/gantry").exists(),
        "{running}"
    );
}

/// What `gantry status --json` lists at `list`, a JSON pointer.
fn listed(sandbox: &Sandbox, list: &str) -> usize {
    let out = sandbox.gantry(&["status", "--json"]);
    let status: Value = serde_json::from_str(&out.stdout).unwrap_or_default();
    status
        .pointer(list)
        .and_then(Value::as_array)
        .map_or(0, Vec::len)
}

#[test]
fn install_moves_nothing_while_a_lease_is_held_or_waited_for() {
    let (sandbox, world) = lab_in(factory_machine());
    let agents = [Agent::start(), Agent::start(), Agent::start()];
    let acquire = |agent: &Agent, name: &str| {
        let args = ["acquire", "--no-device", "--wait", "30"];
        for_owner(&sandbox, &world.worktree(name), agent.pid(), &args)
    };
    let held = run(acquire(&agents[0], "demo-a"));
    assert_eq!(held.code, 0, "{held:?}");

    assert_refused(&sandbox, "1 lease");

    // The world has two slots, so the third call waits in the queue.
    let held = run(acquire(&agents[1], "demo-b"));
    assert_eq!(held.code, 0, "{held:?}");
    let queued = spawn(acquire(&agents[2], "demo-c"));
    assert!(world::poll_until(|| listed(&sandbox, "/lab/queue") == 1));

    assert_refused(&sandbox, "2 leases, 1 wait");

    kill_group(queued.id(), Signal::KILL);
    finish(queued);
}

#[test]
fn install_moves_nothing_while_a_job_runs() {
    let (sandbox, world) = lab_in(factory_machine());
    let agent = Agent::start();
    let args = ["job", "verify", "--wait", "60", "--", "sleep", "60"];
    let job = spawn(for_owner(
        &sandbox,
        &world.worktree("demo-a"),
        agent.pid(),
        &args,
    ));
    assert!(world::poll_until(|| listed(&sandbox, "/lab/jobs") == 1));

    assert_refused(&sandbox, "1 job");

    kill_group(job.id(), Signal::TERM);
    finish(job);
}

#[test]
fn install_moves_nothing_while_a_review_runs_or_is_queued() {
    let sandbox = factory_machine();
    fs::write(
        sandbox.path("config/factory/config.toml"),
        router::ONE_CODEX,
    )
    .unwrap();
    let repo = sandbox.repo();
    let gate = router::gate(&sandbox);
    sandbox.fake(
        "codex",
        &router::codex_waits_for(&gate, router::CLEAN_REPORT),
    );
    let review = |label: &str| {
        let mut cmd = sandbox.gantry_command(&["review", "--standalone", "main", label]);
        cmd.current_dir(&repo);
        spawn(cmd)
    };
    let first = review("t1");
    assert!(world::poll_until(|| router::codex_log(&sandbox).len() == 1));

    assert_refused(&sandbox, "1 review");

    let second = review("t2");
    assert!(world::poll_until(|| listed(&sandbox, "/review_queue") == 1));

    assert_refused(&sandbox, "2 reviews");

    for child in [first, second] {
        router::open(&gate);
        assert_eq!(finish(child).code, 0);
    }
    let out = install(&sandbox);
    assert_eq!(out.code, 0, "{out:?}");
    assert_moved(&sandbox);
}

#[test]
fn install_moves_nothing_while_a_wait_is_held() {
    let sandbox = factory_machine();
    let mut wait = sandbox.gantry_command(&["wait", "review", "t9-r1", "--timeout", "60s"]);
    wait.current_dir(sandbox.repo());
    let wait = spawn(wait);
    assert!(world::poll_until(|| waited_on(&sandbox, "review", "t9-r1")));

    assert_refused(&sandbox, "1 wait");

    assert!(
        waited_on(&sandbox, "review", "t9-r1"),
        "the wait ended with the refusal"
    );
    kill_group(wait.id(), Signal::TERM);
    finish(wait);
    assert!(world::poll_until(|| listed(&sandbox, "/waits") == 0));
    let out = install(&sandbox);
    assert_eq!(out.code, 0, "{out:?}");
    assert_moved(&sandbox);
}

#[test]
fn an_install_stopped_halfway_is_finished_by_the_next() {
    // Killed once it has moved this many folders, with the next one's place already made.
    for moved in 0..FOLDERS.len() {
        let sandbox = factory_machine();
        let (rows_before, files_before) = (
            rows(&sandbox.path("state/factory")),
            held(&sandbox, |pair| pair.0),
        );
        let hold = sandbox.path("hold");
        rustix::fs::mknodat(
            rustix::fs::CWD,
            &hold,
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();
        let mut install_held = install_command(&sandbox);
        install_held.env("GANTRY_INSTALL_HOLD", &hold);
        let child = spawn(install_held);
        let links = || {
            FOLDERS
                .iter()
                .filter(|(old, _)| sandbox.path(old).is_symlink())
                .count()
        };
        for nth in 1..=moved {
            drop(reach(&hold));
            // It has left the hold once the folder it was at has moved.
            assert!(world::poll_until(|| links() == nth), "folder {nth}");
        }
        let held_at = reach(&hold);
        kill_group(child.id(), Signal::KILL);
        assert_ne!(finish(child).code, 0);
        drop(held_at);
        assert_eq!(links(), moved);

        let out = install(&sandbox);

        assert_eq!(out.code, 0, "after {moved}: {out:?}");
        assert_moved(&sandbox);
        assert_eq!(rows(&sandbox.path("state/gantry")), rows_before);
        assert_eq!(held(&sandbox, |pair| pair.1), files_before);
    }
}

/// The writing end of the hold at `fifo`, once an install waits at it.
fn reach(fifo: &Path) -> fs::File {
    let mut held = None;
    let reached = world::poll_until(|| {
        held = fs::OpenOptions::new()
            .write(true)
            .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32)
            .open(fifo)
            .ok();
        held.is_some()
    });
    assert!(reached, "install never reached the hold");
    held.unwrap()
}

#[test]
fn install_refuses_a_folder_that_is_there_under_both_names() {
    let sandbox = factory_machine();
    fs::create_dir(sandbox.path("config/gantry")).unwrap();
    fs::write(sandbox.path("config/gantry/config.toml"), "").unwrap();

    let out = install(&sandbox);

    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(out.stderr_lines().len(), 1, "{out:?}");
    for folder in ["config/gantry", "config/factory"] {
        let path = sandbox.path(folder);
        assert!(out.stderr.contains(path.to_str().unwrap()), "{out:?}");
        assert!(path.is_dir(), "{folder}");
    }
    assert!(!sandbox.path("state/factory").is_symlink());
}

#[test]
fn install_moves_a_folder_onto_an_empty_one_of_the_new_name() {
    let sandbox = factory_machine();
    fs::create_dir(sandbox.path("config/gantry")).unwrap();

    let out = install(&sandbox);

    assert_eq!(out.code, 0, "{out:?}");
    assert_moved(&sandbox);
    assert!(sandbox.path("config/gantry/config.toml").is_symlink());
}

#[test]
fn a_stats_pass_after_the_move_adds_no_review_again() {
    let sandbox = factory_machine();
    assert_eq!(install(&sandbox).code, 0);
    let state = sandbox.path("state/gantry");
    let before = rows(&state);

    let out = sandbox.gantry(&["stats", "collect", "--no-gh"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert!(out.stdout.contains(" 0 Codex reviews"), "{out:?}");
    assert_eq!(rows(&state), before);
}

#[test]
fn factory_is_the_same_command_as_gantry() {
    let sandbox = factory_machine();
    assert_eq!(install(&sandbox).code, 0);
    let bin = sandbox.path("home/.local/bin");
    for args in [
        &["--version"][..],
        &["--help"],
        &["wait", "--help"],
        &["review"],
        &["nope"],
        &["lab", "help"],
        &["hook", "nope"],
        &["log", "Bad"],
    ] {
        let gantry = run(sandbox.command(bin.join("gantry"), args));
        let factory = run(sandbox.command(bin.join("factory"), args));

        assert_eq!(factory.code, gantry.code, "{args:?}");
        assert_eq!(factory.stdout, gantry.stdout, "{args:?}");
        assert_eq!(factory.stderr, gantry.stderr, "{args:?}");
    }
}

#[test]
fn uninstall_takes_the_alias_with_the_binary() {
    let sandbox = factory_machine();
    assert_eq!(install(&sandbox).code, 0);

    let out = sandbox.gantry(&["uninstall"]);

    assert_eq!(out.code, 0, "{out:?}");
    for name in ["gantry", "factory"] {
        let path = sandbox.path("home/.local/bin").join(name);
        assert!(fs::symlink_metadata(&path).is_err(), "{name}");
    }
}

#[test]
fn gantry_reads_factorys_variables_when_its_own_are_unset() {
    let sandbox = Sandbox::new();
    let state = sandbox.path("elsewhere");
    let mut log = sandbox.gantry_command(&["log", "review", "n=1"]);
    log.env("FACTORY_STATE", &state);
    let out = run(log);
    assert_eq!(out.code, 0, "{out:?}");
    assert!(state.join("events.jsonl").is_file());
    stop_daemon(&sandbox);

    let mut log = sandbox.gantry_command(&["log", "review", "n=2"]);
    log.env("FACTORY_STATE", &state);
    log.env("GANTRY_STATE", sandbox.path("new"));
    let out = run(log);

    assert_eq!(out.code, 0, "{out:?}");
    assert!(sandbox.path("new/events.jsonl").is_file());
}
