//! A lease of its own, `devlab run|acquire --own`: beside the one this worktree and owner share,
//! found by its id or from inside its run, and by no other call.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::lab::{devlab, for_owner, lease_id, owned, write_machine_config};
use crate::lab_api::with_images;
use crate::lab_share::phones;
use crate::support::world::World;
use crate::support::{Run, Sandbox, run};

pub(crate) fn board(sandbox: &Sandbox, wt: &Path) -> Value {
    let out = run(devlab(sandbox, wt, &["status", "--json"]));
    serde_json::from_str(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"))
}

/// Whether nothing is leased, reserved or waited for.
pub(crate) fn all_free(sandbox: &Sandbox, wt: &Path) -> bool {
    let board = board(sandbox, wt);
    let empty = |key: &str| board[key].as_array().is_some_and(Vec::is_empty);
    let slots_free = board["slots"]
        .as_array()
        .into_iter()
        .flatten()
        .all(|s| s["holder"] == "free");
    empty("leases") && empty("waiting") && slots_free
}

/// Sets the demo project's slots, and how many one owner may hold.
pub(crate) fn slots(wt: &Path, max: u32, per_owner: u32) {
    let path = wt.join("devlab.json");
    let text = fs::read_to_string(&path).expect("read devlab.json");
    let set = format!("\"maxSlots\": {max}, \"maxSlotsPerOwner\": {per_owner}");
    fs::write(&path, text.replace("\"maxSlots\": 2", &set)).expect("write devlab.json");
}

/// The demo project with three phones, and a phone leased the plain way from `wt`.
fn beside_a_plain_lease(name: &str) -> (Sandbox, World, PathBuf, String) {
    let (sandbox, world) = phones(3);
    let wt = world.worktree(name);
    slots(&wt, 4, 4);
    let plain = lease_id(&owned(
        &sandbox,
        &wt,
        &["acquire", "--serial", "FAKEPHONE01"],
    ));
    (sandbox, world, wt, plain)
}

/// `devlab` as the test process, inside lease `lease`.
fn inside(sandbox: &Sandbox, wt: &Path, lease: &str, args: &[&str]) -> Run {
    let mut cmd = for_owner(sandbox, wt, std::process::id(), args);
    cmd.env("DEVLAB_LEASE", lease);
    run(cmd)
}

#[test]
fn an_own_lease_is_new_and_only_its_id_finds_it() {
    let (sandbox, _world, wt, plain) = beside_a_plain_lease("demo-own");
    // It names another phone than the worktree's lease holds: that is no refusal here.
    let own = owned(
        &sandbox,
        &wt,
        &["acquire", "--own", "--serial", "FAKEPHONE02"],
    );
    let own_id = lease_id(&own);
    assert!(own_id != plain, "{own:?}");
    assert!(own.stdout.contains("FAKEPHONE02"), "{own:?}");
    let model = owned(
        &sandbox,
        &wt,
        &[
            "run",
            "--own",
            "--model",
            "pixel",
            "--",
            "printenv",
            "ANDROID_SERIAL",
        ],
    );
    assert_eq!(model.stdout, "FAKEPHONE03\n", "{model:?}");

    let env = |lease: Option<&str>| match lease {
        Some(lease) => inside(&sandbox, &wt, lease, &["env"]),
        None => owned(&sandbox, &wt, &["env"]),
    };
    assert_eq!(lease_id(&env(None)), plain);
    assert_eq!(lease_id(&env(Some(&own_id))), own_id);
    let exec = inside(
        &sandbox,
        &wt,
        &own_id,
        &["exec", "--", "printenv", "ANDROID_SERIAL"],
    );
    assert_eq!(exec.stdout, "FAKEPHONE02\n", "{exec:?}");
    // A run that finds the lease keeps it, as any lease it finds.
    let again = inside(
        &sandbox,
        &wt,
        &own_id,
        &["run", "--", "printenv", "DEVLAB_LEASE"],
    );
    assert_eq!(again.stdout.trim(), own_id, "{again:?}");

    // The plain release ends the plain lease and names the other.
    let released = owned(&sandbox, &wt, &["release"]);
    assert!(
        released.stderr.contains(&format!("released lease {plain}")),
        "{released:?}"
    );
    assert!(
        released
            .stderr
            .contains(&format!("still held: lease {own_id}")),
        "{released:?}"
    );
    let gone = env(None);
    assert_eq!(gone.code, 4, "{gone:?}");
    let nothing = owned(&sandbox, &wt, &["release"]);
    assert!(nothing.stderr.contains("nothing held here"), "{nothing:?}");
    // A plain acquire makes a lease of the worktree's rather than take the other.
    let next = lease_id(&owned(&sandbox, &wt, &["acquire", "--phone"]));
    assert!(next != own_id);
    let all = owned(&sandbox, &wt, &["release", "--all-mine"]);
    assert_eq!(all.stderr.matches("released lease").count(), 2, "{all:?}");
    assert!(all_free(&sandbox, &wt));
}

#[test]
fn a_call_inside_an_own_run_finds_its_lease_without_the_variable() {
    let (sandbox, _world, wt, plain) = beside_a_plain_lease("demo-inside");
    // As a project's guard does: the variable could be another lease's.
    let script = "unset DEVLAB_LEASE\n\
        devlab env | grep DEVLAB_LEASE\n\
        devlab run --quiet -- printenv ANDROID_SERIAL\n\
        devlab exec -- sh -c 'unset DEVLAB_LEASE; devlab env' | grep ANDROID_SERIAL\n\
        devlab stack up && devlab stack status && devlab stack down\n\
        devlab status --json | grep -c '\"own\": true'";

    let out = owned(
        &sandbox,
        &wt,
        &[
            "run",
            "--own",
            "--serial",
            "FAKEPHONE02",
            "--",
            "sh",
            "-c",
            script,
        ],
    );

    assert_eq!(out.code, 0, "{out:?}");
    let lines: Vec<&str> = out.stdout.lines().collect();
    assert!(
        !lines[0].contains(&format!("DEVLAB_LEASE={plain}")),
        "{out:?}"
    );
    assert_eq!(lines[1], "FAKEPHONE02", "{out:?}");
    assert!(lines[2].contains("FAKEPHONE02"), "{out:?}");
    assert!(lines[3].ends_with(" up"), "{out:?}");
    assert_eq!(lines[4], "1", "{out:?}");
    // It ended with its run, and the worktree's stayed.
    assert_eq!(lease_id(&owned(&sandbox, &wt, &["env"])), plain);
    let board = board(&sandbox, &wt);
    assert_eq!(board["leases"].as_array().map(Vec::len), Some(1), "{board}");
}

#[test]
fn an_own_run_boots_the_level_it_names_beside_a_lease_of_another() {
    let (sandbox, world) = with_images();
    write_machine_config(&sandbox, "\"maxEmulators\": 2");
    let wt = world.worktree("plain-level");
    let held = owned(&sandbox, &wt, &["acquire", "--api", "34"]);
    assert_eq!(held.code, 0, "{held:?}");

    let own = owned(
        &sandbox,
        &wt,
        &[
            "run",
            "--own",
            "--api",
            "35",
            "--",
            "printenv",
            "ANDROID_SERIAL",
        ],
    );

    assert_eq!(own.code, 0, "{own:?}");
    assert!(own.stdout.starts_with("emulator-"), "{own:?}");
    assert!(!held.stdout.contains(own.stdout.trim()), "{own:?} {held:?}");
}
