//! Stacks, emulators and CI share one room (#226, ADR 0006): a stack grant or an emulator start
//! is admitted while room less its learned need stays at or above the host floor;
//! a stack's need is learned from its containers' cgroups, read by the stack sweep, and shown by
//! `gantry status --json` with room's parts.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::lab::{Agent, for_owner, hold, lab, owned, write_machine_config};
use crate::support::proc::FakeProc;
use crate::support::world::{World, poll_until};
use crate::support::{Sandbox, finish, spawn};

/// A worktree of the project `big`, a copy of the demo project under another name and stack
/// id, whose stack this lab has measured at `peak_mb`.
fn big_project(sandbox: &Sandbox, world: &World, peak_mb: u64) -> PathBuf {
    let wt = world.worktree("demo-big");
    for (file, from, to) in [
        ("devlab.json", "\"demo\"", "\"big\""),
        (
            "supabase/config.toml",
            "project_id = \"demo\"",
            "project_id = \"big\"",
        ),
    ] {
        let path = wt.join(file);
        let text = fs::read_to_string(&path).expect("read the project's config");
        fs::write(&path, text.replace(from, to)).expect("rename the project");
    }
    measure_stack(sandbox, world, &wt, "big", peak_mb);
    wt
}

/// Runs the stack of the worktree `wt`, whose project and stack id are `project`, to a peak of
/// `peak_mb` and stops it: the stack sweep reads its containers' cgroups while it runs and
/// writes the `stack-end` its need is learned from once it sees it down.
fn measure_stack(sandbox: &Sandbox, world: &World, wt: &Path, project: &str, peak_mb: u64) {
    let container = format!("supabase_db_{project}");
    container_peak(sandbox, &container, peak_mb);
    let up = acquire_stack(sandbox, wt);
    assert_eq!(up.code, 0, "{up:?}");
    assert_eq!(owned(sandbox, wt, &["release"]).code, 0);
    // The sweep looks once the release is in: the stack runs, and its peak is read.
    assert!(poll_until(
        || status(sandbox)["lab"]["stacks_checking"] == false
    ));

    // The stack stops, and the next look at the lab sees it down.
    let containers = sandbox.path("world/containers");
    let left = fs::read_to_string(&containers)
        .unwrap_or_default()
        .replace(&format!("{container}\n"), "");
    fs::write(&containers, left).expect("stop the stack");
    let other = world.worktree(&format!("demo-sweep-{project}"));
    assert_eq!(owned(sandbox, &other, &["acquire", "--no-device"]).code, 0);
    assert_eq!(owned(sandbox, &other, &["release"]).code, 0);
    assert!(
        poll_until(|| sandbox.ledger_lines().iter().any(|line| {
            serde_json::from_str::<Value>(line).is_ok_and(|e| {
                e["type"] == "stack-end" && e["project"] == project && e["peak_mb"] == peak_mb
            })
        })),
        "{:?}",
        sandbox.ledger_lines()
    );
}

/// A stack seen running books no memory, for its own is on the host by then: a grant that saw it
/// come up must not count the memory there was before.
#[test]
fn a_stack_that_comes_up_during_a_look_is_counted_once_not_never() {
    let (sandbox, world) = lab();
    write_machine_config(&sandbox, r#""hostFloorMB": 2048, "stackRamMB": 1024"#);
    // Room for one stack.
    sandbox.mem_available_mb(3072);
    let (first, second) = (Agent::start(), Agent::start());
    let [a, b] = ["demo-a", "demo-b"].map(|name| world.worktree(name));
    let ask = ["acquire", "--no-device", "--stack", "--wait", "0"];
    let starts = hold(&sandbox, "supabase", "start", 1);
    let starting = spawn(for_owner(&sandbox, &a, first.pid(), &ask));
    assert!(poll_until(|| starts.began(1)), "no stack started");
    assert!(poll_until(
        || status(&sandbox)["lab"]["stacks_checking"] == false
    ));

    // The second request asks docker, and gets its answer once the first one's stack is up.
    let looks = hold(&sandbox, "docker", "ps", 1);
    let asking = spawn(for_owner(&sandbox, &b, second.pid(), &ask));
    let looked = poll_until(|| looks.began(1));
    sandbox.mem_available_mb(2048);
    starts.open(1);
    let up = finish(starting);
    looks.open(1);
    let refused = finish(asking);

    assert!(looked, "docker was never asked");
    assert_eq!(up.code, 0, "{up:?}");
    assert_eq!(refused.code, 75, "{refused:?}");
    assert!(
        refused
            .stderr
            .contains("too little memory to start a stack"),
        "{refused:?}"
    );
}

fn status(sandbox: &Sandbox) -> Value {
    let out = sandbox.gantry(&["status", "--json"]);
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
    // A slot of `big`, whose stacks were measured at 5 GB, is reserved and its stack not up yet:
    // its need is promised. 3 GB available leaves room 2 GB below zero.
    let big = big_project(&sandbox, &world, 5 * 1024);
    sandbox.mem_available_mb(3 * 1024);
    let held = owned(&sandbox, &big, &["reserve"]);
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
    let back = owned(&sandbox, &big, &["reserve", "--release"]);
    assert_eq!(back.code, 0, "{back:?}");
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
    assert_eq!(owned(&sandbox, &big, &["reserve"]).code, 0);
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
fn a_stack_and_an_emulator_asked_together_wait_unless_room_has_both() {
    let (sandbox, world) = lab();
    write_machine_config(
        &sandbox,
        r#""hostFloorMB": 0, "stackRamMB": 1024, "emulatorRamMB": 1024"#,
    );
    let wt = world.worktree("demo-both");
    // Room for either alone, not for the two: the stack's need is spent before the emulator's.
    sandbox.mem_available_mb(2047);

    let short = owned(
        &sandbox,
        &wt,
        &["acquire", "--emulator", "--stack", "--wait", "1"],
    );

    assert_eq!(short.code, 75, "{short:?}");
    assert!(
        short
            .stderr
            .contains("too little memory for an emulator (1023 MB free, need 1024)"),
        "{short:?}"
    );
    sandbox.mem_available_mb(2048);
    let fits = owned(
        &sandbox,
        &wt,
        &["acquire", "--emulator", "--stack", "--wait", "60"],
    );
    assert_eq!(fits.code, 0, "{fits:?}");
}

#[test]
fn devlab_stack_up_is_admitted_on_room_as_a_grant_is() {
    let (sandbox, world) = lab();
    write_machine_config(&sandbox, r#""hostFloorMB": 2048, "stackRamMB": 1024"#);
    let wt = world.worktree("demo-up");
    sandbox.mem_available_mb(8 * 1024);
    assert_eq!(acquire_stack(&sandbox, &wt).code, 0);
    assert_eq!(owned(&sandbox, &wt, &["stack", "down"]).code, 0);

    // Its own slot's need is not counted twice: 3071 MB less the 1 GB stack is a MB short.
    sandbox.mem_available_mb(3071);
    let short = owned(&sandbox, &wt, &["stack", "up"]);

    assert_eq!(short.code, 78, "{short:?}");
    assert!(
        short
            .stderr
            .contains("too little memory to start a stack (3071 MB free, need 3072)"),
        "{short:?}"
    );
    let stack = owned(&sandbox, &wt, &["stack", "status"]);
    assert_eq!(
        stack.stdout, "demo down\n",
        "a refused stack started: {stack:?}"
    );
    sandbox.mem_available_mb(3072);
    let up = owned(&sandbox, &wt, &["stack", "up"]);
    assert_eq!(up.code, 0, "{up:?}");
}

/// Two leases of 25 December held 3.5 GB for stacks neither was going to start (#391).
#[test]
fn a_lease_sets_memory_aside_for_a_stack_only_from_when_it_asks_until_it_takes_it_down() {
    let (sandbox, world) = lab();
    write_machine_config(
        &sandbox,
        r#""hostFloorMB": 1024, "stackRamMB": 1024, "maxSlotsPerOwner": 2"#,
    );
    sandbox.mem_available_mb(8 * 1024);
    let (plain, stacked) = (world.worktree("demo-plain"), world.worktree("demo-stacked"));
    let stacks = || status(&sandbox)["lab"]["room"]["stacks"].clone();

    let out = owned(&sandbox, &plain, &["acquire", "--no-device"]);
    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(stacks(), 0);

    assert_eq!(acquire_stack(&sandbox, &stacked).code, 0);
    let down = owned(&sandbox, &stacked, &["stack", "down"]);
    assert_eq!(down.code, 0, "{down:?}");
    assert!(poll_until(|| stacks() == 0), "{}", status(&sandbox)["lab"]);
}

#[test]
fn a_held_slot_asked_again_for_its_stack_waits_until_room_is_at_the_floor() {
    let (sandbox, world) = lab();
    write_machine_config(&sandbox, r#""hostFloorMB": 2048, "stackRamMB": 1024"#);
    let wt = world.worktree("demo-held");
    sandbox.mem_available_mb(8 * 1024);
    let held = owned(&sandbox, &wt, &["acquire", "--no-device"]);
    assert_eq!(held.code, 0, "{held:?}");

    // The stack it now asks for takes 1 GB: 3071 MB available leaves 2047, a MB short.
    sandbox.mem_available_mb(3071);
    let short = acquire_stack(&sandbox, &wt);

    assert_eq!(short.code, 75, "{short:?}");
    assert!(
        short
            .stderr
            .contains("too little memory to start a stack (2047 MB free, need 2048)"),
        "{short:?}"
    );
    sandbox.mem_available_mb(3072);
    let fits = acquire_stack(&sandbox, &wt);
    assert_eq!(fits.code, 0, "{fits:?}");
}

#[test]
fn needs_learned_under_a_name_written_as_a_number_show_under_that_name() {
    let (sandbox, _world) = lab();
    for args in [
        &["log", "lead-end", "repo=2048", "peak_mb=3000"][..],
        &["log", "stack-end", "project=7", "slot=0", "peak_mb=1500"],
        &["log", "ci-job-end", "repo=9", "job=11", "held_mb=5000"],
        // An earlier gantry's measure counted page cache: it teaches nothing.
        &[
            "log",
            "ci-job-end",
            "repo=9",
            "class=web",
            "job=11",
            "peak_mb=9000",
        ],
    ] {
        let out = sandbox.gantry(args);
        assert_eq!(out.code, 0, "{out:?}");
    }

    let needs = status(&sandbox)["lab"]["needs"]["needs"].clone();

    let need = |of: &str| {
        needs
            .as_array()
            .and_then(|all| all.iter().find(|n| n["of"] == of))
            .map(|n| n["need_mb"].clone())
    };
    // A lead's end an earlier gantry logged teaches no need (ADR 0008).
    assert_eq!(need("2048"), None, "{needs}");
    assert_eq!(need("7"), Some(json!(1500)), "{needs}");
    assert_eq!(need("9"), Some(json!(5000)), "{needs}");
    assert!(
        needs
            .as_array()
            .is_some_and(|all| all.iter().any(|n| n["job"] == "11")),
        "{needs}"
    );
}

#[test]
fn a_ledger_that_can_be_read_again_teaches_what_it_missed_and_its_failure_is_logged_once() {
    let (sandbox, _world) = lab();
    let logged = |args: &[&str]| assert_eq!(sandbox.gantry(args).code, 0, "{args:?}");
    logged(&["log", "friction"]);
    let mode = |mode| {
        fs::set_permissions(sandbox.ledger(), fs::Permissions::from_mode(mode)).expect("chmod");
    };
    mode(0o000);
    logged(&["log", "stack-end", "project=7", "slot=0", "peak_mb=1500"]);
    for _ in 0..3 {
        assert_eq!(status(&sandbox)["lab"]["needs"]["needs"], json!([]));
    }
    mode(0o600);

    let needs = status(&sandbox)["lab"]["needs"]["needs"].clone();

    assert_eq!(needs[0]["need_mb"], 1500, "{needs}");
    let log = fs::read_to_string(sandbox.path("run/gantry/daemon.log")).expect("the daemon's log");
    let failures = log.matches("cannot read the measured peaks").count();
    assert_eq!(failures, 1, "{log}");
}

#[test]
fn a_booting_emulator_takes_its_ram_from_the_room_a_stack_grant_sees() {
    let (sandbox, world) = lab();
    write_machine_config(
        &sandbox,
        r#""hostFloorMB": 0, "stackRamMB": 1024, "emulatorRamMB": 2048"#,
    );
    world.apply("stall emulator-5580").unwrap();
    sandbox.mem_available_mb(3071);
    let phone = world.worktree("plain-phone");
    let mut booting = crate::lab::boot_in_background(&sandbox, &phone, "--emulator");
    let wt = world.worktree("demo-stack");

    // MemAvailable has room for the stack; less the 2 GB the emulator is booting into, none.
    let short = acquire_stack(&sandbox, &wt);

    assert_eq!(short.code, 75, "{short:?}");
    assert!(
        short
            .stderr
            .contains("too little memory to start a stack (1023 MB free, need 1024)"),
        "{short:?}"
    );
    assert_eq!(status(&sandbox)["lab"]["room"]["emulators_mb"], 2048);
    sandbox.mem_available_mb(3072);
    let fits = acquire_stack(&sandbox, &wt);
    assert_eq!(fits.code, 0, "{fits:?}");
    booting.kill().ok();
    booting.wait().ok();
}

#[test]
fn the_cockpit_shows_what_the_stacks_hold_only_once_every_running_one_is_read() {
    let (sandbox, world) = lab();
    write_machine_config(&sandbox, r#""readinessCheckSec": 0.1"#);
    // The stack's db has a peak on record but no memory.current yet: it can't be read whole.
    container_peak(&sandbox, "supabase_db_demo", 1536);
    let wt = world.worktree("demo-held");
    let held = owned(&sandbox, &wt, &["acquire", "--no-device", "--quiet"]);
    assert_eq!(held.code, 0, "{held:?}");
    world.apply("container supabase_db_demo").unwrap();
    let (up, last) = crate::cockpit::feed_until(&sandbox, |f| {
        crate::cockpit::row(f, "systems", "stacks")["text"] == "1/2 up"
    });
    assert!(up, "{last}");
    assert!(
        crate::cockpit::row(&last, "lab", "stacks memory").is_null(),
        "a stack not read is no 0 GiB: {last}"
    );

    fs::write(
        sandbox.path("cgroup/system.slice/docker-supabase_db_demo.scope/memory.current"),
        format!("{}\n", 1024 * 1024 * 1024),
    )
    .expect("write memory.current");
    let (read, last) = crate::cockpit::feed_until(&sandbox, |f| {
        crate::cockpit::row(f, "lab", "stacks memory")["text"] == "1.0 GiB"
    });
    assert!(read, "{last}");
}

#[test]
fn a_stack_with_a_container_whose_cgroup_cannot_be_read_is_not_measured_at_its_other_ones() {
    let (sandbox, world) = lab();
    write_machine_config(&sandbox, r#""hostFloorMB": 0, "stackRamMB": 1024"#);
    // The stack's db peaks at 1.5 GB; its rest container's cgroup is nowhere docker puts one.
    container_peak(&sandbox, "supabase_db_demo", 1536);
    let wt = world.worktree("demo-part");
    assert_eq!(acquire_stack(&sandbox, &wt).code, 0);
    // A sweep sees the stack run with its db alone, and reads it whole, as one may while a
    // stack is still starting its containers.
    assert_eq!(owned(&sandbox, &wt, &["release"]).code, 0);
    assert!(poll_until(
        || status(&sandbox)["lab"]["stacks_checking"] == false
    ));
    // Then its rest container comes, and the next sweep cannot read it.
    world.apply("container supabase_rest_demo").unwrap();
    let next = world.worktree("demo-next");
    assert_eq!(owned(&sandbox, &next, &["acquire", "--no-device"]).code, 0);
    assert_eq!(owned(&sandbox, &next, &["release"]).code, 0);
    assert!(poll_until(
        || status(&sandbox)["lab"]["stacks_checking"] == false
    ));

    // It stops, and the sweep that sees it down has no peak of it to write.
    fs::write(sandbox.path("world/containers"), "").expect("stop the stack");
    let other = world.worktree("demo-sweep");
    assert_eq!(owned(&sandbox, &other, &["acquire", "--no-device"]).code, 0);
    assert_eq!(owned(&sandbox, &other, &["release"]).code, 0);
    assert!(poll_until(
        || status(&sandbox)["lab"]["stacks_checking"] == false
    ));

    let ends: Vec<String> = sandbox
        .ledger_lines()
        .into_iter()
        .filter(|line| line.contains("stack-end"))
        .collect();
    assert!(ends.is_empty(), "{ends:?}");
    assert_eq!(status(&sandbox)["lab"]["needs"]["needs"], json!([]));
}

#[test]
fn a_stack_is_measured_from_its_containers_and_its_project_then_needs_its_peak() {
    let (sandbox, world) = lab();
    write_machine_config(&sandbox, r#""hostFloorMB": 0, "stackRamMB": 1024"#);
    // Slot 0's stack is the container supabase_db_demo; it peaks at 1.5 GB.
    let wt = world.worktree("demo-measured");
    measure_stack(&sandbox, &world, &wt, "demo", 1536);

    // Status shows the learned need beside room's parts.
    let shown = status(&sandbox);
    let needs = &shown["lab"]["needs"];
    assert_eq!(needs["floor_mb"], 0, "{needs}");
    assert_eq!(needs["defaults"]["stack_mb"], 1024, "{needs}");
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
        "emulators",
        "emulators_mb",
        "jobs",
        "jobs_mb",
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

/// Runs the demo stack, whose db's cgroup is at `cgroup` under the cgroup root and nowhere
/// else, and returns what the cockpit showed it hold and the peak its `stack-end` wrote: docker
/// gives the db's main PID, and the kernel's process table says where its cgroup is, unless
/// `listed` is false and the table has no such process.
fn measured_through_its_main_pid(cgroup: &str, listed: bool) -> (Value, Value) {
    let (sandbox, world) = lab();
    let proc = FakeProc::new(&sandbox);
    let sandbox = sandbox.env("GANTRY_PROC_DIR", proc.root());
    write_machine_config(&sandbox, r#""hostFloorMB": 0, "stackRamMB": 1024"#);
    let dir = sandbox.path("cgroup").join(cgroup);
    fs::create_dir_all(&dir).expect("make the container's cgroup");
    for (file, mb) in [("memory.peak", 1536), ("memory.current", 1024)] {
        fs::write(dir.join(file), format!("{}\n", mb * 1024 * 1024)).expect("write its memory");
    }
    if listed {
        proc.process(
            4242,
            b"4242 (postgres) S 1 4242 4242",
            &format!("0::/{cgroup}\n"),
        );
    }
    world.apply("pid supabase_db_demo 4242").unwrap();

    let wt = world.worktree("demo-pid");
    let up = acquire_stack(&sandbox, &wt);
    assert_eq!(up.code, 0, "{up:?}");
    // The sweep looks once the release is in, and the stack still runs.
    assert_eq!(owned(&sandbox, &wt, &["release"]).code, 0);
    assert!(poll_until(
        || status(&sandbox)["lab"]["stacks_checking"] == false
    ));
    let shown =
        crate::cockpit::row(&crate::cockpit::feed(&sandbox), "lab", "stacks memory")["text"]
            .clone();

    fs::write(sandbox.path("world/containers"), "").expect("stop the stack");
    let other = world.worktree("demo-pid-sweep");
    assert_eq!(owned(&sandbox, &other, &["acquire", "--no-device"]).code, 0);
    assert_eq!(owned(&sandbox, &other, &["release"]).code, 0);
    let mut peak = Value::Null;
    assert!(
        poll_until(|| sandbox.ledger_lines().iter().any(|line| {
            serde_json::from_str::<Value>(line).is_ok_and(|e| {
                let end = e["type"] == "stack-end" && e["project"] == "demo";
                if end {
                    peak = e["peak_mb"].clone();
                }
                end
            })
        })),
        "{:?}",
        sandbox.ledger_lines()
    );
    (shown, peak)
}

#[test]
fn a_stack_is_measured_where_its_containers_main_pid_says_under_the_system_or_user_manager() {
    // The system daemon's systemd driver, and a rootless daemon's under the user manager.
    for cgroup in [
        "system.slice/docker-supabase_db_demo.scope",
        "user.slice/user-1000.slice/user@1000.service/user.slice/docker-supabase_db_demo.scope",
    ] {
        assert_eq!(
            measured_through_its_main_pid(cgroup, true),
            (json!("1.0 GiB"), json!(1536)),
            "{cgroup}"
        );
    }
}

#[test]
fn a_stack_whose_main_pid_cannot_be_followed_is_read_where_the_system_daemon_puts_it() {
    // Docker gives a PID the process table no longer has; cgroupfs put the db under `docker`.
    assert_eq!(
        measured_through_its_main_pid("docker/supabase_db_demo", false),
        (json!("1.0 GiB"), json!(1536))
    );
}
