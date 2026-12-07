//! Each lead in a systemd scope of its own under `factory-leads.slice` (#224): the scope made
//! by systemd-run's stand-in under the sandbox's cgroup root, and the peak read from there.

use std::fs;
use std::path::PathBuf;

use serde_json::Value;

use crate::support::Sandbox;
use crate::support::herdr::FakeHerdr;
use crate::support::world::poll_until;

/// The cgroup of the scope `unit` under the leads' slice, in the sandbox's cgroup root.
fn scope_dir(sandbox: &Sandbox, unit: &str) -> PathBuf {
    let uid = rustix::process::getuid().as_raw();
    sandbox.path(format!(
        "cgroup/user.slice/user-{uid}.slice/user@{uid}.service/factory.slice/factory-leads.slice/{unit}"
    ))
}

/// The scope the lead-start of `slug` names.
fn scope_of(sandbox: &Sandbox, slug: &str) -> String {
    let starts = sandbox.events("lead-start");
    let start = starts
        .iter()
        .find(|start| start["slug"] == slug)
        .unwrap_or_else(|| panic!("no lead-start for {slug} in {starts:?}"));
    start["scope"].as_str().unwrap_or_default().to_owned()
}

#[test]
fn a_spawned_lead_runs_in_a_scope_of_its_own_under_the_leads_slice() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 0, "{out:?}");
    let unit = scope_of(&sandbox, "cart");
    let stamp = unit
        .strip_prefix("factory-lead-repo-cart-")
        .and_then(|rest| rest.strip_suffix(".scope"))
        .unwrap_or_else(|| panic!("scope {unit:?}"));
    assert!(stamp.bytes().all(|b| b.is_ascii_digit()), "{unit}");
    // The pane's shell gave itself to systemd-run before Claude was started in it, so all the
    // lead starts is in the scope.
    // A holder starts beside the shell, and keeps the scope while the factory holds it.
    let hold = sandbox.path(format!("run/factory/scope-holds/{unit}"));
    let calls = sandbox.calls("systemd-run");
    assert_eq!(calls.len(), 1, "{calls:?}");
    let call = &calls[0];
    // No --collect: a failed scope stays loaded, so how it ended can be read (#227).
    assert_eq!(
        call[..7],
        [
            "--user",
            "--scope",
            "--quiet",
            "--slice=factory-leads.slice",
            &format!("--unit={unit}"),
            "--",
            "/bin/sh",
        ],
        "{call:?}"
    );
    assert_eq!(call[7], "-c", "{call:?}");
    assert_eq!(
        call[9..],
        [hold.to_string_lossy().as_ref(), "true"],
        "{call:?}"
    );
    assert!(hold.is_file(), "{} is not held", hold.display());
    let typed = herdr.requests("pane.send_input");
    assert_eq!(typed.len(), 1, "{typed:?}");
    assert_eq!(typed[0]["pane_id"], "w1:p1");
    let methods = herdr.methods();
    let typed_at = methods.iter().position(|m| m == "pane.send_input");
    let started_at = methods.iter().position(|m| m == "agent.start");
    assert!(typed_at < started_at, "{methods:?}");
    assert!(scope_dir(&sandbox, &unit).is_dir());
}

/// How many times systemd's stand-in has looked for processes left in the scope `unit`.
fn looks(sandbox: &Sandbox, unit: &str) -> usize {
    fs::read_to_string(sandbox.path(format!("scope-looks/{unit}")))
        .map_or(0, |looked| looked.lines().count())
}

/// The `lead-end` of `slug`, once it lands.
fn end_of(sandbox: &Sandbox, slug: &str) -> Value {
    assert!(
        poll_until(|| sandbox
            .events("lead-end")
            .iter()
            .any(|end| end["slug"] == slug)),
        "no lead-end for {slug} in {:?}",
        sandbox.ledger_lines()
    );
    let ends = sandbox.events("lead-end");
    assert_eq!(ends.len(), 1, "{ends:?}");
    ends[0].clone()
}

#[test]
fn a_lead_that_finishes_records_its_peak_memory_with_its_repo() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);
    assert_eq!(out.code, 0, "{out:?}");
    herdr.await_watch("w1:p1");
    // 3 GB and one byte, as the kernel keeps it for the scope.
    let unit = scope_of(&sandbox, "cart");
    fs::write(
        scope_dir(&sandbox, &unit).join("memory.peak"),
        "3221225473\n",
    )
    .expect("write memory.peak");

    fs::write(sandbox.path("state/factory/leads/repo/cart.md"), "done\n")
        .expect("write the report");
    herdr.status("w1:p1", "idle");

    let end = end_of(&sandbox, "cart");
    assert_eq!(end["outcome"], "finished", "{end}");
    assert_eq!(end["repo"], "repo", "{end}");
    assert_eq!(end["peak_mb"], 3073, "{end}");
}

#[test]
fn a_lead_whose_scope_is_gone_when_it_ends_records_no_peak() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);
    assert_eq!(out.code, 0, "{out:?}");
    herdr.await_watch("w1:p1");
    // Its pane closed: every process in the scope ended, and systemd removed its cgroup.
    let unit = scope_of(&sandbox, "cart");
    fs::remove_dir(scope_dir(&sandbox, &unit)).expect("remove the scope's cgroup");

    herdr.close("w1:p1");

    let end = end_of(&sandbox, "cart");
    assert_eq!(end["outcome"], "dead", "{end}");
    assert!(end.get("peak_mb").is_none(), "{end}");
}

#[test]
fn a_restarted_daemon_still_reads_the_peak_of_a_lead_the_last_one_spawned() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);
    assert_eq!(out.code, 0, "{out:?}");
    herdr.await_watch("w1:p1");
    let pid = fs::read_to_string(sandbox.path("run/factory/daemon.pid")).expect("the daemon's pid");
    let killed = sandbox
        .command("kill", &["-9", pid.trim()])
        .output()
        .expect("run kill");
    assert!(killed.status.success(), "{killed:?}");
    let gone = PathBuf::from(format!("/proc/{}", pid.trim()));
    assert!(poll_until(|| !gone.exists()), "the daemon never died");
    let unit = scope_of(&sandbox, "cart");
    fs::write(scope_dir(&sandbox, &unit).join("memory.peak"), "1048576\n")
        .expect("write memory.peak");
    fs::write(sandbox.path("state/factory/leads/repo/cart.md"), "done\n")
        .expect("write the report");
    herdr.status("w1:p1", "idle");

    // The next command starts a new daemon, which settles what the old one left.
    let listed = sandbox.factory(&["lead", "list"]);
    assert_eq!(listed.code, 0, "{listed:?}");

    let end = end_of(&sandbox, "cart");
    assert_eq!(end["peak_mb"], 1, "{end}");
}

#[test]
fn a_pane_herdr_will_not_type_into_fails_the_spawn_and_closes_its_workspace() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    herdr.refuse("pane.send_input", "pane_not_found", "no pane w1:p1");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_ne!(out.code, 0, "{out:?}");
    assert!(out.stderr.contains("factory-lead-repo-cart-"), "{out:?}");
    assert!(out.stderr.contains("pane_not_found"), "{out:?}");
    // No lead runs outside its scope: Claude never started, and the pane is gone.
    assert_eq!(herdr.count("agent.start"), 0, "{:?}", herdr.methods());
    assert!(
        !herdr.listed_workspace_ids().contains(&"w1".to_owned()),
        "{:?}",
        herdr.listed_workspace_ids()
    );
    let starts = sandbox.events("lead-start");
    assert_eq!(starts.len(), 1, "{starts:?}");
    assert_eq!(starts[0]["outcome"], "error", "{starts:?}");
    assert!(starts[0].get("scope").is_none(), "{starts:?}");
}

#[test]
fn a_scope_that_never_comes_up_fails_the_spawn_and_kills_what_the_pane_runs() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    // systemd's user manager refuses the scope: no cgroup ever shows.
    sandbox.fake("systemd-run", "exit 1");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_ne!(out.code, 0, "{out:?}");
    assert!(out.stderr.contains("did not come up within 10s"), "{out:?}");
    assert_eq!(herdr.count("agent.start"), 0, "{:?}", herdr.methods());
    // Closing the workspace ends whatever its pane still runs, systemd-run included.
    assert!(
        !herdr.listed_workspace_ids().contains(&"w1".to_owned()),
        "{:?}",
        herdr.listed_workspace_ids()
    );
}

/// Spawns `slug` on `spec` and waits until its pane is watched.
fn spawned(
    sandbox: &Sandbox,
    herdr: &FakeHerdr,
    repo: &std::path::Path,
    slug: &str,
    spec: &str,
    pane: &str,
) {
    let out = sandbox.factory_in(repo, &["lead", "spawn", slug, spec]);
    assert_eq!(out.code, 0, "{out:?}");
    herdr.await_watch(pane);
}

/// Lets `slug` finish and waits for its end: the daemon's look that wrote it read every other
/// lead's peak first.
fn finish(sandbox: &Sandbox, herdr: &FakeHerdr, slug: &str, pane: &str) {
    fs::write(
        sandbox.path(format!("state/factory/leads/repo/{slug}.md")),
        "done\n",
    )
    .expect("write the report");
    herdr.status(pane, "idle");
    assert!(
        poll_until(|| sandbox
            .events("lead-end")
            .iter()
            .any(|end| end["slug"] == slug)),
        "no lead-end for {slug} in {:?}",
        sandbox.ledger_lines()
    );
}

/// The `lead-end` of `slug`, once it lands.
fn end_among(sandbox: &Sandbox, slug: &str) -> Value {
    assert!(
        poll_until(|| sandbox
            .events("lead-end")
            .iter()
            .any(|end| end["slug"] == slug)),
        "no lead-end for {slug} in {:?}",
        sandbox.ledger_lines()
    );
    sandbox
        .events("lead-end")
        .into_iter()
        .find(|end| end["slug"] == slug)
        .unwrap_or_default()
}

#[test]
fn a_lead_whose_pane_dies_keeps_the_peak_read_while_it_ran() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    spawned(&sandbox, &herdr, &repo, "cart", "#12", "w1:p1");
    spawned(&sandbox, &herdr, &repo, "pay", "#13", "w2:p1");
    let unit = scope_of(&sandbox, "cart");
    fs::write(
        scope_dir(&sandbox, &unit).join("memory.peak"),
        "2147483648\n",
    )
    .expect("write memory.peak");
    finish(&sandbox, &herdr, "pay", "w2:p1");

    // Its pane closes: every process in the scope ends, and systemd removes its cgroup.
    fs::remove_dir_all(scope_dir(&sandbox, &unit)).expect("remove the scope's cgroup");
    herdr.close("w1:p1");

    let end = end_among(&sandbox, "cart");
    assert_eq!(end["outcome"], "dead", "{end}");
    assert_eq!(end["peak_mb"], 2048, "{end}");
}

#[test]
fn a_peak_read_before_a_crash_outlives_the_scope_and_the_daemon() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    spawned(&sandbox, &herdr, &repo, "cart", "#12", "w1:p1");
    spawned(&sandbox, &herdr, &repo, "pay", "#13", "w2:p1");
    let unit = scope_of(&sandbox, "cart");
    fs::write(
        scope_dir(&sandbox, &unit).join("memory.peak"),
        "2147483648\n",
    )
    .expect("write memory.peak");
    finish(&sandbox, &herdr, "pay", "w2:p1");
    let pid = fs::read_to_string(sandbox.path("run/factory/daemon.pid")).expect("the daemon's pid");
    let killed = sandbox
        .command("kill", &["-9", pid.trim()])
        .output()
        .expect("run kill");
    assert!(killed.status.success(), "{killed:?}");
    let gone = PathBuf::from(format!("/proc/{}", pid.trim()));
    assert!(poll_until(|| !gone.exists()), "the daemon never died");
    fs::remove_dir_all(scope_dir(&sandbox, &unit)).expect("remove the scope's cgroup");
    herdr.close("w1:p1");

    let listed = sandbox.factory(&["lead", "list"]);
    assert_eq!(listed.code, 0, "{listed:?}");

    let end = end_among(&sandbox, "cart");
    assert_eq!(end["peak_mb"], 2048, "{end}");
}

#[test]
fn a_scope_name_already_up_is_passed_over_for_the_next() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    // Scopes left up by an earlier daemon, of a repo and slug that print the same name, over
    // the next five seconds of stamps.
    let now = u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("the clock")
            .as_millis(),
    )
    .expect("ms fit");
    let taken: Vec<String> = (now..now + 5000)
        .map(|stamp| format!("factory-lead-repo-cart-{stamp}.scope"))
        .collect();
    for unit in &taken {
        fs::create_dir_all(scope_dir(&sandbox, unit)).expect("make a scope's cgroup");
    }

    spawned(&sandbox, &herdr, &repo, "cart", "#12", "w1:p1");

    let unit = scope_of(&sandbox, "cart");
    assert!(!taken.contains(&unit), "{unit} was already up");
    let asked = sandbox.calls("systemd-run");
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(asked[0].contains(&format!("--unit={unit}")), "{asked:?}");
}

#[test]
fn a_workspace_herdr_will_not_close_has_its_panes_process_group_killed() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    // systemd-run hangs in the pane, as one waiting on a stuck user manager would.
    let mut stuck = std::process::Command::new("sleep");
    std::os::unix::process::CommandExt::process_group(stuck.arg("60"), 0);
    let mut stuck = stuck.spawn().expect("start the stuck process");
    herdr.shell_pid("w1:p1", stuck.id());
    herdr.refuse("pane.send_input", "pane_not_found", "no pane w1:p1");
    herdr.refuse("workspace.close", "workspace_not_found", "no workspace w1");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_ne!(out.code, 0, "{out:?}");
    assert!(out.stderr.contains("killed"), "{out:?}");
    let ended = poll_until(|| stuck.try_wait().ok().flatten().is_some());
    assert!(ended, "the pane's process still runs");
    assert_eq!(herdr.count("agent.start"), 0, "{:?}", herdr.methods());
}

#[test]
fn a_herdr_that_stops_answering_after_the_scope_line_still_has_the_pane_killed() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    // systemd's user manager is stuck: no scope shows, and systemd-run hangs in the pane.
    sandbox.fake("systemd-run", "exit 1");
    let mut stuck = std::process::Command::new("sleep");
    std::os::unix::process::CommandExt::process_group(stuck.arg("60"), 0);
    let mut stuck = stuck.spawn().expect("start the stuck process");
    herdr.shell_pid("w1:p1", stuck.id());
    // herdr takes the scope line, then answers nothing more: not the close, not the pid.
    herdr.silent_after("pane.send_input");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_ne!(out.code, 0, "{out:?}");
    assert!(out.stderr.contains("did not come up within 10s"), "{out:?}");
    assert!(out.stderr.contains("was killed"), "{out:?}");
    let ended = poll_until(|| stuck.try_wait().ok().flatten().is_some());
    if !ended {
        let _ = stuck.kill();
    }
    assert!(ended, "the pane's systemd-run still runs");
    // The pid was asked before the line was typed, while herdr still answered.
    let methods = herdr.methods();
    let asked = methods.iter().position(|m| m == "pane.process_info");
    let typed = methods.iter().position(|m| m == "pane.send_input");
    assert!(asked.is_some() && asked < typed, "{methods:?}");
}

#[test]
fn a_pane_whose_process_herdr_will_not_name_is_never_typed_into() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    herdr.refuse("pane.process_info", "pane_not_found", "no pane w1:p1");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_ne!(out.code, 0, "{out:?}");
    assert!(out.stderr.contains("pane_not_found"), "{out:?}");
    // Nothing runs that could not be ended: no line typed, no Claude, the workspace closed.
    assert_eq!(herdr.count("pane.send_input"), 0, "{:?}", herdr.methods());
    assert_eq!(herdr.count("agent.start"), 0, "{:?}", herdr.methods());
    assert!(
        !herdr.listed_workspace_ids().contains(&"w1".to_owned()),
        "{:?}",
        herdr.listed_workspace_ids()
    );
}

/// The calls of the fake `systemd-run`, once there are `count`: a pane runs its line while herdr
/// answers, so the call lands a moment after `pane.send_input` does.
fn systemd_run_calls(sandbox: &Sandbox, count: usize) -> Vec<Vec<String>> {
    assert!(
        poll_until(|| sandbox.calls("systemd-run").len() >= count),
        "systemd-run was called {} times, not {count}",
        sandbox.calls("systemd-run").len()
    );
    sandbox.calls("systemd-run")
}

/// The stamp of the scope unit a `systemd-run` call asked for.
fn stamp_of(call: &[String]) -> u64 {
    let unit = call
        .iter()
        .find_map(|arg| arg.strip_prefix("--unit="))
        .unwrap_or_else(|| panic!("no unit in {call:?}"));
    unit.strip_suffix(".scope")
        .and_then(|rest| rest.rsplit('-').next())
        .and_then(|stamp| stamp.parse().ok())
        .unwrap_or_else(|| panic!("no stamp in {unit}"))
}

#[test]
fn a_scope_name_is_never_picked_again_after_a_crash_and_the_clock_going_back() {
    let sandbox = Sandbox::new();
    let skew = sandbox.path("clock-skew");
    let sandbox = sandbox.env("FACTORY_CLOCK_SKEW_FILE", &skew);
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    // systemd's user manager is slow: no scope shows while the daemon waits for one.
    sandbox.fake("systemd-run", "exit 1");
    let mut first = sandbox
        .factory_command(&["lead", "spawn", "cart", "#12"])
        .current_dir(&repo)
        .spawn()
        .expect("start the first spawn");
    assert!(
        poll_until(|| herdr.count("pane.send_input") == 1),
        "{:?}",
        herdr.methods()
    );
    systemd_run_calls(&sandbox, 1);
    // The daemon dies with the scope line typed and its scope not yet up.
    crate::router::kill_daemon(&sandbox);
    let _ = first.wait();
    // The clock goes back an hour.
    fs::write(&skew, "-3600").expect("write the clock's skew");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "pay", "#13"]);

    assert_ne!(out.code, 0, "{out:?}");
    let asked = sandbox.calls("systemd-run");
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(
        stamp_of(&asked[1]) > stamp_of(&asked[0]),
        "a later scope's stamp went back: {asked:?}"
    );
}

#[test]
fn a_pane_that_dies_before_its_peak_is_read_still_records_its_true_peak() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    spawned(&sandbox, &herdr, &repo, "cart", "#12", "w1:p1");
    let unit = scope_of(&sandbox, "cart");
    let cgroup = scope_dir(&sandbox, &unit);
    // The pane's shell ends (the sandbox's exits at once), yet the scope stays up through
    // systemd's next looks: what holds it keeps its cgroup until the factory has read the peak.
    assert!(
        poll_until(|| herdr.lines_ended() == 1),
        "the pane's shell never ended"
    );
    let seen = looks(&sandbox, &unit);
    assert!(poll_until(
        || looks(&sandbox, &unit) >= seen + 2 || !cgroup.exists()
    ));
    assert!(cgroup.is_dir(), "the scope went with its pane's shell");
    fs::write(
        cgroup.join("memory.peak"),
        "3221225473
",
    )
    .expect("write memory.peak");

    herdr.close("w1:p1");

    let end = end_of(&sandbox, "cart");
    assert_eq!(end["outcome"], "dead", "{end}");
    assert_eq!(end["peak_mb"], 3073, "{end}");
    // Once read, the scope is let go, and systemd removes it.
    assert!(
        poll_until(|| !cgroup.exists()),
        "the scope outlived its lead"
    );
}

#[test]
fn a_peak_that_grows_after_the_last_read_is_the_one_recorded() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    spawned(&sandbox, &herdr, &repo, "cart", "#12", "w1:p1");
    spawned(&sandbox, &herdr, &repo, "pay", "#13", "w2:p1");
    let unit = scope_of(&sandbox, "cart");
    let cgroup = scope_dir(&sandbox, &unit);
    fs::write(
        cgroup.join("memory.peak"),
        "1073741824
",
    )
    .expect("write memory.peak");
    // The look that ends pay reads cart's peak too.
    finish(&sandbox, &herdr, "pay", "w2:p1");
    fs::write(
        cgroup.join("memory.peak"),
        "2147483649
",
    )
    .expect("write memory.peak");

    herdr.close("w1:p1");

    let end = end_among(&sandbox, "cart");
    assert_eq!(end["peak_mb"], 2049, "{end}");
    assert!(
        poll_until(|| !cgroup.exists()),
        "the scope outlived its lead"
    );
}

#[test]
fn a_spawn_that_fails_after_its_scope_is_up_lets_the_scope_go() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    herdr.refuse("agent.start", "agent_failed", "claude would not start");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_ne!(out.code, 0, "{out:?}");
    let asked = sandbox.calls("systemd-run");
    assert_eq!(asked.len(), 1, "{asked:?}");
    let unit = asked[0]
        .iter()
        .find_map(|arg| arg.strip_prefix("--unit="))
        .unwrap_or_default()
        .to_owned();
    let cgroup = scope_dir(&sandbox, &unit);
    assert!(
        poll_until(|| !cgroup.exists()),
        "the scope outlived its spawn"
    );
}

#[test]
fn a_restarted_daemon_lets_go_of_the_scope_of_a_lead_whose_end_the_last_one_wrote() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    spawned(&sandbox, &herdr, &repo, "cart", "#12", "w1:p1");
    let unit = scope_of(&sandbox, "cart");
    let cgroup = scope_dir(&sandbox, &unit);
    crate::router::kill_daemon(&sandbox);
    // Stands in for a crash between two writes: the last daemon wrote the lead's end, and died
    // before it let go of its scope.
    let mut end = sandbox.events("lead-start")[0].clone();
    end["type"] = "lead-end".into();
    end["outcome"] = "dead".into();
    crate::support::seed::rewrite_ledger(&sandbox.ledger(), |lines| format!("{lines}{end}\n"));
    assert!(
        cgroup.is_dir(),
        "the scope went before the daemon let go of it"
    );

    let listed = sandbox.factory(&["lead", "list"]);

    assert_eq!(listed.code, 0, "{listed:?}");
    assert!(
        poll_until(|| !cgroup.exists()),
        "the scope outlived its lead"
    );
}

/// Stops the daemon, for a test to stand in for what an earlier build left in its database.
fn without_daemon(sandbox: &Sandbox) {
    let listed = sandbox.factory(&["lead", "list"]);
    assert_eq!(listed.code, 0, "{listed:?}");
    crate::router::kill_daemon(sandbox);
}

#[test]
fn a_scope_stamp_never_goes_below_one_an_earlier_build_left_in_a_leads_row() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    without_daemon(&sandbox);
    let ahead = u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("the clock")
            .as_millis(),
    )
    .expect("ms fit")
        + 3_600_000;
    // As a build that kept no stamp left it: a scope of an hour ahead on a lead's row only.
    crate::support::seed::write(
        &sandbox.path("state/factory/factory.db"),
        &format!(
            "DELETE FROM scope_stamp;
             INSERT INTO lead (name, repo, report, ended, scope)
             VALUES ('lead-old', 'repo', '/nowhere', 1, 'factory-lead-repo-cart-{ahead}.scope');"
        ),
    );

    spawned(&sandbox, &herdr, &repo, "cart", "#12", "w1:p1");

    let asked = sandbox.calls("systemd-run");
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(stamp_of(&asked[0]) > ahead, "{asked:?}");
}

#[test]
fn a_spawn_with_no_stamp_left_to_give_fails_before_anything_opens() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    without_daemon(&sandbox);
    // As a build whose clock ran far ahead left the database: its last stamp the last one the
    // database can keep, which no clock reaches in a test's time.
    crate::support::seed::write(
        &sandbox.path("state/factory/factory.db"),
        "INSERT INTO scope_stamp (id, last) VALUES (1, 9223372036854775807)
         ON CONFLICT (id) DO UPDATE SET last = 9223372036854775807;",
    );

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_ne!(out.code, 0, "{out:?}");
    assert!(out.stderr.contains("stamp"), "{out:?}");
    assert!(sandbox.calls("systemd-run").is_empty());
    assert_eq!(herdr.count("worktree.create"), 0, "{:?}", herdr.methods());
}

#[test]
fn a_pane_whose_process_herdr_names_none_is_never_typed_into() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    herdr.nameless("w1:p1");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_ne!(out.code, 0, "{out:?}");
    assert!(out.stderr.contains("names no process"), "{out:?}");
    assert_eq!(herdr.count("pane.send_input"), 0, "{:?}", herdr.methods());
    assert_eq!(herdr.count("agent.start"), 0, "{:?}", herdr.methods());
    assert!(!herdr.listed_workspace_ids().contains(&"w1".to_owned()));
}

#[test]
fn a_pane_whose_process_has_ended_when_named_is_never_typed_into() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    let mut gone = std::process::Command::new("true")
        .spawn()
        .expect("start a process");
    let pid = gone.id();
    gone.wait().expect("reap it");
    herdr.shell_pid("w1:p1", pid);

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_ne!(out.code, 0, "{out:?}");
    assert!(out.stderr.contains(&format!("pid {pid}")), "{out:?}");
    assert_eq!(herdr.count("pane.send_input"), 0, "{:?}", herdr.methods());
    assert!(!herdr.listed_workspace_ids().contains(&"w1".to_owned()));
}

#[test]
fn a_pane_process_that_ended_before_the_cleanup_has_no_group_signalled() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    sandbox.fake("systemd-run", "exit 1");
    // The pane's process leads a group with one more process in it, which only a signal to the
    // group, by its number, would reach. Both are this test's, unreaped until it ends, so
    // neither number is handed out again meanwhile.
    let mut leader = std::process::Command::new("sleep");
    std::os::unix::process::CommandExt::process_group(leader.arg("60"), 0);
    let mut leader = leader.spawn().expect("start the pane's process");
    let group = i32::try_from(leader.id()).expect("a pid");
    let mut member = std::process::Command::new("sleep");
    std::os::unix::process::CommandExt::process_group(member.arg("60"), group);
    let mut member = member.spawn().expect("start one more in its group");
    herdr.shell_pid("w1:p1", leader.id());
    herdr.silent_after("pane.send_input");
    let spawn = sandbox
        .factory_command(&["lead", "spawn", "cart", "#12"])
        .current_dir(&repo)
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("start the spawn");
    assert!(
        poll_until(|| herdr.count("pane.send_input") == 1),
        "{:?}",
        herdr.methods()
    );

    // The pane's process ends while the scope is waited for.
    leader.kill().expect("end the pane's process");
    let mut spawn = spawn;
    // Its scope wait and herdr's unanswered close take 15 s; a spawn stuck past a minute fails.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while spawn.try_wait().expect("look at the spawn").is_none()
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let ended = spawn.try_wait().expect("look at the spawn").is_some();
    if !ended {
        let _ = spawn.kill();
    }
    let out = spawn.wait_with_output().expect("the spawn ends");
    assert!(ended, "the spawn never ended");

    let left = member.try_wait().expect("look at the member");
    let _ = member.kill();
    let _ = member.wait();
    let _ = leader.wait();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(stderr.contains("had ended"), "{stderr}");
    assert!(
        left.is_none(),
        "a group whose leader had ended was signalled"
    );
}

#[test]
fn a_scope_whose_holder_never_starts_fails_the_spawn() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    // The scope comes up, but its holder can't be started in it: the peak would go with the pane.
    sandbox.fake("setsid", "exit 1");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_ne!(out.code, 0, "{out:?}");
    assert!(out.stderr.contains("did not come up within 10s"), "{out:?}");
    assert_eq!(sandbox.calls("setsid").len(), 1);
    assert_eq!(herdr.count("agent.start"), 0, "{:?}", herdr.methods());
    assert!(
        !herdr.listed_workspace_ids().contains(&"w1".to_owned()),
        "{:?}",
        herdr.listed_workspace_ids()
    );
}

#[test]
fn a_systemd_run_that_hangs_in_its_scope_is_killed_when_herdr_stops_answering() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    // systemd-run makes the scope, then hangs in it without starting the pane's shell.
    crate::support::herdr::systemd_run_hangs(&sandbox);
    herdr.silent_after("pane.send_input");

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_ne!(out.code, 0, "{out:?}");
    assert!(out.stderr.contains("did not come up within 10s"), "{out:?}");
    assert!(out.stderr.contains("was killed"), "{out:?}");
    assert_eq!(herdr.count("agent.start"), 0, "{:?}", herdr.methods());
    let pid = fs::read_to_string(sandbox.path("systemd-run.pid")).expect("systemd-run's pid");
    let hung = PathBuf::from(format!("/proc/{}", pid.trim()));
    assert!(poll_until(|| !hung.exists()), "systemd-run still hangs");
}

#[test]
fn a_restarted_daemon_lets_go_of_a_scope_held_for_a_spawn_the_last_one_never_kept() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    sandbox.fake("systemd-run", "exit 1");
    let mut first = sandbox
        .factory_command(&["lead", "spawn", "cart", "#12"])
        .current_dir(&repo)
        .spawn()
        .expect("start the spawn");
    assert!(
        poll_until(|| herdr.count("pane.send_input") == 1),
        "{:?}",
        herdr.methods()
    );
    let unit = systemd_run_calls(&sandbox, 1)[0]
        .iter()
        .find_map(|arg| arg.strip_prefix("--unit="))
        .unwrap_or_default()
        .to_owned();
    let hold = sandbox.path(format!("run/factory/scope-holds/{unit}"));
    assert!(hold.is_file(), "{} is not held", hold.display());
    // The daemon dies while it waits for the scope: no lead was kept, the hold was.
    crate::router::kill_daemon(&sandbox);
    let _ = first.wait();

    let listed = sandbox.factory(&["lead", "list"]);

    assert_eq!(listed.code, 0, "{listed:?}");
    assert!(poll_until(|| !hold.exists()), "the hold outlived its spawn");
}
