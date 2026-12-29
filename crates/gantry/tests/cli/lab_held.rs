//! `devlab run` in a worktree that already holds a lease, while other worktrees queue.

use std::path::PathBuf;
use std::process::Child;

use rustix::process::Signal;

use crate::lab::{Agent, for_owner, lab, lease_id, owned};
use crate::lab_jobs::waiting;
use crate::support::world::World;
use crate::support::{Sandbox, kill_group, run};

/// The demo project with both slots leased, one by `wt` with its stack running, and another
/// agent's request queued.
struct Busy {
    sandbox: Sandbox,
    _world: World,
    wt: PathBuf,
    /// The lease `wt` holds.
    lease: String,
    queued: Child,
    _agents: [Agent; 2],
}

impl Busy {
    fn new() -> Busy {
        let (sandbox, world) = lab();
        let wt = world.worktree("demo-held");
        let lease = lease_id(&owned(
            &sandbox,
            &wt,
            &["acquire", "--no-device", "--stack"],
        ));
        let agents = [Agent::start(), Agent::start()];
        let other = run(for_owner(
            &sandbox,
            &world.worktree("demo-other"),
            agents[0].pid(),
            &["acquire", "--no-device"],
        ));
        assert_eq!(other.code, 0, "{other:?}");
        let queued = waiting(
            &sandbox,
            &world.worktree("demo-queued"),
            &agents[1],
            "--no-device",
            "stack slots of demo are held",
        );
        Busy {
            sandbox,
            _world: world,
            wt,
            lease,
            queued,
            _agents: agents,
        }
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        kill_group(self.queued.id(), Signal::KILL);
        let _ = self.queued.wait();
    }
}

#[test]
fn a_run_its_worktrees_lease_covers_goes_ahead_of_the_queue_and_keeps_the_lease() {
    let busy = Busy::new();
    for options in [
        &["--no-device"][..],
        &["--no-device", "--keep"],
        &["--no-device", "--stack"],
        &["--no-device", "--stack", "--keep"],
    ] {
        let args = [
            &["run", "--wait", "0"],
            options,
            &["--", "printenv", "DEVLAB_LEASE"],
        ]
        .concat();

        let out = owned(&busy.sandbox, &busy.wt, &args);

        assert_eq!(out.code, 0, "{options:?}: {out:?}");
        assert_eq!(out.stdout.trim(), busy.lease, "{options:?}: {out:?}");
        let env = owned(&busy.sandbox, &busy.wt, &["env"]);
        assert_eq!(lease_id(&env), busy.lease, "{options:?}");
    }
}

#[test]
fn a_run_with_own_asks_for_a_new_lease_though_the_worktrees_covers_it() {
    let busy = Busy::new();

    let out = owned(
        &busy.sandbox,
        &busy.wt,
        &["run", "--own", "--no-device", "--wait", "0", "--", "true"],
    );

    assert_eq!(out.code, 75, "{out:?}");
    assert!(!out.stderr.contains("lacks"), "{out:?}");
}

#[test]
fn a_run_its_worktrees_lease_does_not_cover_waits_naming_the_lease_and_what_it_lacks() {
    let busy = Busy::new();
    let run = |options: &[&str]| {
        let args = [&["run"], options, &["--", "true"]].concat();
        owned(&busy.sandbox, &busy.wt, &args)
    };

    let phone = run(&["--phone", "--wait", "1"]);

    assert_eq!(phone.code, 75, "{phone:?}");
    let lacks = format!("; lease {} lacks 1 phone", busy.lease);
    let waits = |line: &str| line.starts_with("devlab: waiting: ") && line.ends_with(&lacks);
    assert!(phone.stderr.lines().any(waits), "{phone:?}");

    let down = owned(&busy.sandbox, &busy.wt, &["stack", "down"]);
    assert_eq!(down.code, 0, "{down:?}");
    let stack = run(&["--no-device", "--stack", "--wait", "0"]);

    assert_eq!(stack.code, 75, "{stack:?}");
    assert!(
        stack
            .stderr
            .contains(&format!("; lease {} lacks a running stack", busy.lease)),
        "{stack:?}"
    );
}
