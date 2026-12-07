//! Stacks, emulators and CI share one room (#226, ADR 0006): a stack grant or an emulator start
//! is admitted as a lead is, while room less its learned need stays at or above the host floor;
//! a stack's need is learned from its containers' cgroups, read by the stack sweep, and shown by
//! `factory status --json` with room's parts.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::lab::{lab, owned, write_machine_config};
use crate::support::world::{World, poll_until};
use crate::support::{Sandbox, seed};

/// A worktree of the project `big`, a copy of the demo project under another name, whose
/// stacks were measured at `peak_mb`.
fn big_project(sandbox: &Sandbox, world: &World, peak_mb: u64) -> PathBuf {
    let wt = world.worktree("demo-big");
    let config = wt.join("devlab.json");
    let text = fs::read_to_string(&config).expect("read devlab.json");
    fs::write(&config, text.replace("\"demo\"", "\"big\"")).expect("rename the project");
    stack_measured(sandbox, "big", peak_mb);
    wt
}

/// Puts a `stack-end` in the ledger for a stack of `project` that peaked at `peak_mb`: a
/// stack an earlier daemon measured.
fn stack_measured(sandbox: &Sandbox, project: &str, peak_mb: u64) {
    seed::rewrite_ledger(&sandbox.ledger(), |text| {
        let end = json!({
            "ts": "2026-12-01T10:00:00Z",
            "type": "stack-end",
            "project": project,
            "slot": 0,
            "peak_mb": peak_mb,
        });
        format!("{text}{end}\n")
    });
}

fn status(sandbox: &Sandbox) -> Value {
    let out = sandbox.factory(&["status", "--json"]);
    assert_eq!(out.code, 0, "{out:?}");
    serde_json::from_str(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"))
}

/// Writes the cgroup of the container `name` under the sandbox's cgroup root, as docker's
/// systemd driver puts it, having peaked at `peak_mb`.
fn container_peak(sandbox: &Sandbox, name: &str, peak_mb: u64) {
    let dir = sandbox.path(format!("cgroup/system.slice/docker-{name}.scope"));
    fs::create_dir_all(&dir).expect("make the container's cgroup");
    fs::write(
        dir.join("memory.peak"),
        format!("{}\n", peak_mb * 1024 * 1024),
    )
    .expect("write memory.peak");
}

fn acquire_stack(sandbox: &Sandbox, wt: &Path) -> crate::support::Run {
    owned(
        sandbox,
        wt,
        &["acquire", "--no-device", "--stack", "--wait", "1"],
    )
}

#[test]
fn a_stack_grant_that_would_take_room_below_the_host_floor_waits_and_one_that_fits_is_granted() {
    let (sandbox, world) = lab();
    write_machine_config(&sandbox, r#""hostFloorMB": 2048, "stackRamMB": 1024"#);
    let wt = world.worktree("demo-floor");

    // 3071 MB of room less the 1 GB stack is one MB under the 2 GB floor.
    sandbox.mem_available_mb(3071);
    let short = acquire_stack(&sandbox, &wt);
    assert_eq!(short.code, 75, "{short:?}");
    assert!(
        short
            .stderr
            .contains("too little memory to start a stack (3071 MB free, need 3072)"),
        "{short:?}"
    );

    sandbox.mem_available_mb(3072);
    let fits = acquire_stack(&sandbox, &wt);
    assert_eq!(fits.code, 0, "{fits:?}");
}

#[test]
fn a_stack_grant_cannot_pass_while_room_is_below_zero() {
    let (sandbox, world) = lab();
    write_machine_config(&sandbox, r#""hostFloorMB": 0, "stackRamMB": 1024"#);
    // A slot of `big`, whose stacks were measured at 5 GB, is leased and its stack not up yet:
    // its need is promised. 3 GB available leaves room 2 GB below zero.
    let big = big_project(&sandbox, &world, 5 * 1024);
    sandbox.mem_available_mb(3 * 1024);
    let held = owned(&sandbox, &big, &["acquire", "--no-device"]);
    assert_eq!(held.code, 0, "{held:?}");

    // MemAvailable alone has room for a 1 GB stack; room has none.
    let wt = world.worktree("demo-below");
    let out = acquire_stack(&sandbox, &wt);

    assert_eq!(out.code, 75, "{out:?}");
    assert!(
        out.stderr
            .contains("too little memory to start a stack (-2048 MB free, need 1024)"),
        "{out:?}"
    );
    // Once that slot is given back, the stack fits.
    assert_eq!(owned(&sandbox, &big, &["release"]).code, 0);
    let fits = acquire_stack(&sandbox, &wt);
    assert_eq!(fits.code, 0, "{fits:?}");
}

#[test]
fn an_emulator_start_that_would_take_room_below_the_host_floor_waits_and_one_that_fits_boots() {
    let (sandbox, world) = lab();
    write_machine_config(
        &sandbox,
        r#""hostFloorMB": 1024, "stackRamMB": 1024, "emulatorRamMB": 1024"#,
    );
    let big = big_project(&sandbox, &world, 5 * 1024);
    // 7 GB available, 5 GB of it promised to big's stack: 2 GB of room is a 1 GB emulator and
    // the 1 GB floor, with nothing to spare. 1 MB less and it waits.
    sandbox.mem_available_mb(7 * 1024 - 1);
    assert_eq!(owned(&sandbox, &big, &["acquire", "--no-device"]).code, 0);
    let wt = world.worktree("demo-emulator");

    let short = owned(&sandbox, &wt, &["acquire", "--emulator", "--wait", "1"]);

    assert_eq!(short.code, 75, "{short:?}");
    assert!(
        short.stderr.contains(
            "no free phone (0 phone(s) busy) and too little memory for an emulator (2047 MB free, need 2048)"
        ),
        "{short:?}"
    );
    sandbox.mem_available_mb(7 * 1024);
    let fits = owned(&sandbox, &wt, &["acquire", "--emulator", "--wait", "60"]);
    assert_eq!(fits.code, 0, "{fits:?}");
}

#[test]
fn a_stack_is_measured_from_its_containers_and_its_project_then_needs_its_peak() {
    let (sandbox, world) = lab();
    write_machine_config(&sandbox, r#""hostFloorMB": 0, "stackRamMB": 1024"#);
    // Slot 0's stack is the container supabase_db_demo; it peaks at 1.5 GB.
    container_peak(&sandbox, "supabase_db_demo", 1536);
    let wt = world.worktree("demo-measured");
    assert_eq!(acquire_stack(&sandbox, &wt).code, 0);
    assert_eq!(owned(&sandbox, &wt, &["release"]).code, 0);
    // The sweep looks once the release is in: the stack runs, and its peak is read.
    assert!(poll_until(
        || status(&sandbox)["lab"]["stacks_checking"] == false
    ));

    // The stack stops, and the next look at the lab sees it down.
    let containers = sandbox.path("world/containers");
    let left = fs::read_to_string(&containers)
        .unwrap_or_default()
        .replace("supabase_db_demo\n", "");
    fs::write(&containers, left).expect("stop the stack");
    let other = world.worktree("demo-other");
    assert_eq!(owned(&sandbox, &other, &["acquire", "--no-device"]).code, 0);
    assert_eq!(owned(&sandbox, &other, &["release"]).code, 0);
    assert!(
        poll_until(|| sandbox.ledger_lines().iter().any(|line| {
            serde_json::from_str::<Value>(line).is_ok_and(|e| {
                e["type"] == "stack-end" && e["project"] == "demo" && e["peak_mb"] == 1536
            })
        })),
        "{:?}",
        sandbox.ledger_lines()
    );

    // Status shows the learned need beside room's parts.
    let shown = status(&sandbox);
    let needs = &shown["lab"]["needs"];
    assert_eq!(needs["floor_mb"], 0, "{needs}");
    assert_eq!(needs["defaults"]["stack_mb"], 1024, "{needs}");
    assert_eq!(needs["defaults"]["lead_mb"], 4096, "{needs}");
    assert_eq!(needs["defaults"]["ci"]["kvm"], 8192, "{needs}");
    assert_eq!(
        needs["needs"],
        json!([{"kind": "stack", "of": "demo", "need_mb": 1536, "measured": 1}]),
        "{needs}"
    );
    let room = &shown["lab"]["room"];
    for part in [
        "available_mb",
        "ci_headroom_mb",
        "stacks",
        "stacks_mb",
        "leads",
        "leads_mb",
        "free_mb",
    ] {
        assert!(room[part].is_i64(), "{part}: {room}");
    }

    // A demo stack now needs 1.5 GB, not the configured 1 GB.
    sandbox.mem_available_mb(1535);
    let out = acquire_stack(&sandbox, &wt);
    assert_eq!(out.code, 75, "{out:?}");
    assert!(
        out.stderr
            .contains("too little memory to start a stack (1535 MB free, need 1536)"),
        "{out:?}"
    );
}
