//! A lead is admitted only when room allows (#225, ADR 0006): `factory lead spawn` refuses with
//! exit 75 when room less the lead's learned need would fall below the host floor, a lead just
//! spawned is still owed its need, and `factory wait room` blocks until a lead would fit.

use std::fs;

use serde_json::{Value, json};

use crate::support::herdr::FakeHerdr;
use crate::support::world::poll_until;
use crate::support::{Sandbox, finish, seed, spawn, stop_daemon};

/// Names `mb` as the host floor in the sandbox's machine config.
fn host_floor_mb(sandbox: &Sandbox, mb: i64) {
    let dir = sandbox.path("config/devlab");
    fs::create_dir_all(&dir).expect("make the devlab config folder");
    fs::write(
        dir.join("config.json"),
        json!({ "hostFloorMB": mb }).to_string(),
    )
    .expect("write the machine config");
}

/// Puts a `lead-end` in the ledger for each of `peaks` of leads in `repo`, oldest first.
/// Stands in for the daemons before this one, whose leads ended with these peaks: a test can't
/// run twenty leads to their ends.
fn measured(sandbox: &Sandbox, repo: &str, peaks: &[u64]) {
    seed::rewrite_ledger(&sandbox.ledger(), |text| {
        let mut lines = text.to_owned();
        for (n, peak) in peaks.iter().enumerate() {
            let end = json!({
                "ts": format!("2026-12-01T10:{n:02}:00Z"),
                "type": "lead-end",
                "repo": repo,
                "slug": format!("old{n}"),
                "outcome": "finished",
                "peak_mb": peak,
            });
            lines.push_str(&format!("{end}\n"));
        }
        lines
    });
}

/// Whether `factory status --json` lists a wait for room for a lead of `repo`.
fn waits_for_room(sandbox: &Sandbox, repo: &str) -> bool {
    sandbox
        .factory(&["status", "--json"])
        .stdout
        .parse::<Value>()
        .is_ok_and(|s| {
            s["waits"]
                .as_array()
                .is_some_and(|waits| waits.iter().any(|w| w["kind"] == "room" && w["on"] == repo))
        })
}

#[test]
fn a_lead_that_would_not_fit_is_refused_with_exit_75_naming_room_and_need() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    // 8 GB of room less a new repo's 4 GB would leave 4 GB, under the 5 GB floor.
    sandbox.mem_available_mb(8 * 1024);
    host_floor_mb(&sandbox, 5 * 1024);

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 75, "{out:?}");
    // A refusal's one line, on stderr as every failure's.
    assert!(out.stdout.is_empty(), "{out:?}");
    let lines = out.stderr_lines();
    assert_eq!(lines.len(), 1, "{out:?}");
    assert!(lines[0].contains("room 8.0 GB"), "{out:?}");
    assert!(lines[0].contains("need 4.0 GB"), "{out:?}");
    assert!(lines[0].contains("host floor 5.0 GB"), "{out:?}");
    assert!(lines[0].contains("factory wait room repo"), "{out:?}");
    // Nothing was started for it.
    assert_eq!(herdr.count("worktree.create"), 0, "{:?}", herdr.methods());
    assert!(sandbox.calls("systemd-run").is_empty());
}

#[test]
fn a_lead_that_fits_is_spawned() {
    let sandbox = Sandbox::new();
    let _herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    // 9 GB less 4 GB leaves exactly the 5 GB floor: that still fits.
    sandbox.mem_available_mb(9 * 1024);
    host_floor_mb(&sandbox, 5 * 1024);

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 0, "{out:?}");
}

#[test]
fn the_need_is_the_90th_percentile_of_the_repos_measured_leads() {
    let sandbox = Sandbox::new();
    let _herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    sandbox.mem_available_mb(12 * 1024);
    host_floor_mb(&sandbox, 2 * 1024);
    // Ten measured leads of this repo, the 90th percentile of them 11 GB: 12 GB less 11 GB is
    // under the 2 GB floor. Another repo's heavy leads don't count, nor its light ones.
    let mut peaks = vec![1_000; 8];
    peaks.extend([11 * 1024, 20 * 1024]);
    measured(&sandbox, "repo", &peaks);
    measured(&sandbox, "other", &[100; 20]);

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);

    assert_eq!(out.code, 75, "{out:?}");
    assert!(out.stderr.contains("need 11.0 GB"), "{out:?}");
}

#[test]
fn a_repo_whose_leads_measured_light_gets_more_leads_in() {
    let sandbox = Sandbox::new();
    let _herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    // 6 GB of room and a 2 GB floor: a 4 GB lead with no history would just fit once, but this
    // repo's leads peaked at 1.5 GB at most.
    sandbox.mem_available_mb(6 * 1024);
    host_floor_mb(&sandbox, 2 * 1024);
    measured(&sandbox, "repo", &[1_000, 1_536, 1_200]);

    for (slug, spec) in [("cart", "#12"), ("shop", "#13")] {
        let out = sandbox.factory_in(&repo, &["lead", "spawn", slug, spec]);
        assert_eq!(out.code, 0, "{slug}: {out:?}");
    }
}

#[test]
fn a_lead_spawned_in_the_last_five_minutes_counts_as_promised_at_its_learned_need() {
    let sandbox = Sandbox::new();
    let _herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    // 12 GB and a 2 GB floor: two 4 GB leads fit, and the memory they will use isn't out of
    // MemAvailable yet, so a third finds 4 GB of room.
    sandbox.mem_available_mb(12 * 1024);
    host_floor_mb(&sandbox, 2 * 1024);

    for (slug, spec) in [("cart", "#12"), ("shop", "#13")] {
        let out = sandbox.factory_in(&repo, &["lead", "spawn", slug, spec]);
        assert_eq!(out.code, 0, "{slug}: {out:?}");
    }
    let third = sandbox.factory_in(&repo, &["lead", "spawn", "till", "#14"]);

    assert_eq!(third.code, 75, "{third:?}");
    assert!(third.stderr.contains("room 4.0 GB"), "{third:?}");
    // Room names the two it still owes.
    let status = sandbox.factory(&["status", "--json"]);
    assert_eq!(status.code, 0, "{status:?}");
    let status: Value = serde_json::from_str(&status.stdout).unwrap();
    let room = &status["lab"]["room"];
    assert_eq!(room["leads"], 2, "{room}");
    assert_eq!(room["leads_mb"], 8 * 1024, "{room}");
    assert_eq!(room["free_mb"], 4 * 1024, "{room}");
}

#[test]
fn a_spawn_that_fails_gives_back_what_it_was_promised() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    // Room for one 4 GB lead above the 2 GB floor, and not two.
    sandbox.mem_available_mb(9 * 1024);
    host_floor_mb(&sandbox, 2 * 1024);
    herdr.refuse("worktree.create", "worktree_failed", "no space");

    let failed = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);
    assert_eq!(failed.code, 3, "{failed:?}");
    let next = sandbox.factory_in(&repo, &["lead", "spawn", "shop", "#13"]);

    assert_eq!(next.code, 0, "{next:?}");
}

#[test]
fn two_spawns_at_once_never_both_pass_on_the_same_memory() {
    let sandbox = Sandbox::new();
    let _herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    // Room for one 4 GB lead above the 2 GB floor, and not two.
    sandbox.mem_available_mb(9 * 1024);
    host_floor_mb(&sandbox, 2 * 1024);
    // The daemon is up before both ask, so neither waits on the other to start it.
    assert_eq!(sandbox.factory(&["status"]).code, 0);

    let spawns: Vec<_> = [("cart", "#12"), ("shop", "#13")]
        .into_iter()
        .map(|(slug, spec)| {
            let mut cmd = sandbox.factory_command(&["lead", "spawn", slug, spec]);
            cmd.current_dir(&repo);
            spawn(cmd)
        })
        .collect();
    let mut codes: Vec<i32> = spawns.into_iter().map(|child| finish(child).code).collect();
    codes.sort_unstable();

    assert_eq!(codes, [0, 75]);
}

#[test]
fn wait_room_answers_at_once_when_a_lead_of_the_repo_would_fit() {
    let sandbox = Sandbox::new();
    sandbox.mem_available_mb(16 * 1024);
    host_floor_mb(&sandbox, 5 * 1024);

    let out = sandbox.factory(&["wait", "room", "repo"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(out.stdout_lines().len(), 1, "{out:?}");
    assert!(out.stderr.is_empty(), "{out:?}");
}

#[test]
fn wait_room_blocks_silently_until_a_lead_of_the_repo_would_fit() {
    let sandbox = Sandbox::new();
    // 8 GB less a 4 GB lead is under the 5 GB floor.
    sandbox.mem_available_mb(8 * 1024);
    host_floor_mb(&sandbox, 5 * 1024);
    let mut waiting = spawn(sandbox.factory_command(&["wait", "room", "repo", "--timeout", "20s"]));
    assert!(
        poll_until(|| waits_for_room(&sandbox, "repo")),
        "the wait never registered"
    );
    assert!(
        waiting.try_wait().expect("look at the wait").is_none(),
        "the wait ended while no lead fit"
    );

    sandbox.mem_available_mb(10 * 1024);
    let out = finish(waiting);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(out.stdout_lines().len(), 1, "{out:?}");
    assert!(out.stderr.is_empty(), "{out:?}");
}

#[test]
fn wait_room_counts_the_repos_learned_need() {
    let sandbox = Sandbox::new();
    sandbox.mem_available_mb(12 * 1024);
    host_floor_mb(&sandbox, 2 * 1024);
    measured(&sandbox, "repo", &[11 * 1024]);

    let heavy = sandbox.factory(&["wait", "room", "repo", "--timeout", "1s"]);
    let light = sandbox.factory(&["wait", "room", "other", "--timeout", "1s"]);

    assert_eq!(heavy.code, 124, "{heavy:?}");
    assert_eq!(light.code, 0, "{light:?}");
}

#[test]
fn wait_room_gives_up_with_124_at_its_timeout() {
    let sandbox = Sandbox::new();
    sandbox.mem_available_mb(4 * 1024);
    host_floor_mb(&sandbox, 5 * 1024);

    let out = sandbox.factory(&["wait", "room", "repo", "--timeout", "2s"]);

    assert_eq!(out.code, 124, "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    let lines = out.stderr_lines();
    assert_eq!(lines.len(), 1, "{out:?}");
    assert!(lines[0].contains("room 4.0 GB"), "{out:?}");
    assert!(lines[0].contains("need 4.0 GB"), "{out:?}");
}

#[test]
fn a_restarted_daemon_still_owes_the_leads_spawned_in_the_last_five_minutes() {
    let sandbox = Sandbox::new();
    let _herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    // Room for one 4 GB lead above the 2 GB floor, and not two.
    sandbox.mem_available_mb(9 * 1024);
    host_floor_mb(&sandbox, 2 * 1024);
    let first = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);
    assert_eq!(first.code, 0, "{first:?}");

    stop_daemon(&sandbox);
    let second = sandbox.factory_in(&repo, &["lead", "spawn", "shop", "#13"]);

    assert_eq!(second.code, 75, "{second:?}");
    assert!(second.stderr.contains("room 5.0 GB"), "{second:?}");
}

#[test]
fn wait_room_whose_time_is_up_gives_up_however_much_room_there_is() {
    let sandbox = Sandbox::new();
    // 64 GB: a lead fits many times over, but the wait was given no time.
    let out = sandbox.factory(&["wait", "room", "repo", "--timeout", "0"]);

    assert_eq!(out.code, 124, "{out:?}");
}

#[test]
fn a_forced_lead_is_spawned_over_room_and_says_so() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    // 8 GB of room less a new repo's 4 GB would leave 4 GB, under the 5 GB floor.
    sandbox.mem_available_mb(8 * 1024);
    host_floor_mb(&sandbox, 5 * 1024);

    let out = sandbox.factory_in(
        &repo,
        &["lead", "spawn", "--force", "--json", "cart", "#12"],
    );

    assert_eq!(out.code, 0, "{out:?}");
    let spawned: Value = serde_json::from_str(&out.stdout).expect("the spawn's JSON");
    assert_eq!(spawned["lead"], "lead-cart", "{spawned}");
    assert_eq!(spawned["forced"], true, "{spawned}");
    let over = &spawned["over_room"];
    assert_eq!(over["room_mb"], 8 * 1024, "{spawned}");
    assert_eq!(over["need_mb"], 4 * 1024, "{spawned}");
    assert_eq!(over["floor_mb"], 5 * 1024, "{spawned}");
    // The ledger tells a forced lead apart, with what it overrode.
    let starts = sandbox.events("lead-start");
    assert_eq!(starts.len(), 1, "{starts:?}");
    assert_eq!(starts[0]["outcome"], "ok", "{starts:?}");
    assert_eq!(starts[0]["forced"], "true", "{starts:?}");
    assert_eq!(starts[0]["room_mb"], 8 * 1024, "{starts:?}");
    assert_eq!(starts[0]["need_mb"], 4 * 1024, "{starts:?}");
    assert_eq!(starts[0]["floor_mb"], 5 * 1024, "{starts:?}");
    // The lead is told it runs over room, in its brief: the typed prompt stays short enough
    // for Claude Code to run it as a slash command rather than take it as a paste.
    let prompt = herdr.requests("agent.prompt")[0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(prompt.starts_with("/implement-spec #12. "), "{prompt}");
    assert!(prompt.len() < factory_core::lead::PROMPT_BUDGET, "{prompt}");
    let brief = std::fs::read_to_string(sandbox.path("state/factory/leads/repo/cart.brief.md"))
        .unwrap_or_default();
    assert!(brief.contains("admitted over room"), "{brief}");
    // It is a lead like any other.
    let list = sandbox.factory(&["lead", "list"]);
    assert!(list.stdout.contains("lead-cart"), "{list:?}");
}

#[test]
fn a_forced_lead_says_so_in_its_line() {
    let sandbox = Sandbox::new();
    let _herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    sandbox.mem_available_mb(8 * 1024);
    host_floor_mb(&sandbox, 5 * 1024);

    let out = sandbox.factory_in(&repo, &["lead", "spawn", "--force", "cart", "#12"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(out.stdout_lines().len(), 1, "{out:?}");
    assert!(out.stdout.contains("forced over room"), "{out:?}");
}

#[test]
fn force_on_a_lead_that_fits_changes_nothing() {
    let sandbox = Sandbox::new();
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    sandbox.mem_available_mb(16 * 1024);
    host_floor_mb(&sandbox, 2 * 1024);

    let out = sandbox.factory_in(
        &repo,
        &["lead", "spawn", "--force", "--json", "cart", "#12"],
    );

    assert_eq!(out.code, 0, "{out:?}");
    let spawned: Value = serde_json::from_str(&out.stdout).expect("the spawn's JSON");
    assert!(spawned.get("forced").is_none(), "{spawned}");
    assert!(spawned.get("over_room").is_none(), "{spawned}");
    assert_eq!(sandbox.events("lead-start")[0]["forced"], "false");
    let prompt = herdr.requests("agent.prompt")[0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(!prompt.contains("admitted over room"), "{prompt}");
    let brief = std::fs::read_to_string(sandbox.path("state/factory/leads/repo/cart.brief.md"))
        .unwrap_or_default();
    assert!(brief.starts_with("Integration branch: "), "{brief}");
    assert!(!brief.contains("admitted over room"), "{brief}");
}

#[test]
fn a_forced_lead_is_still_owed_its_need() {
    let sandbox = Sandbox::new();
    let _herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    // 8 GB and a 2 GB floor: one 4 GB lead fits, a second is forced in, and a third finds 0 GB.
    sandbox.mem_available_mb(8 * 1024);
    host_floor_mb(&sandbox, 2 * 1024);
    let first = sandbox.factory_in(&repo, &["lead", "spawn", "cart", "#12"]);
    assert_eq!(first.code, 0, "{first:?}");
    let forced = sandbox.factory_in(&repo, &["lead", "spawn", "--force", "shop", "#13"]);
    assert_eq!(forced.code, 0, "{forced:?}");

    let third = sandbox.factory_in(&repo, &["lead", "spawn", "till", "#14"]);
    let wait = sandbox.factory(&["wait", "room", "repo", "--timeout", "1s"]);

    assert_eq!(third.code, 75, "{third:?}");
    assert!(third.stderr.contains("room 0.0 GB"), "{third:?}");
    assert_eq!(wait.code, 124, "{wait:?}");
}
