//! The room a lead may use (#166): the host's available memory less the CI slice's headroom, the
//! kvm runners' host floor while a kvm job waits or runs, and the stacks devlab granted or queued
//! that don't run yet.

use factory_core::fleet::{Ci, Job, RepoCi};
use factory_core::lab::memory::Memory;
use factory_core::lab::room::{Room, stacks_to_start};

fn memory(available_mb: i64, ci_headroom_mb: Option<i64>) -> Memory {
    Memory {
        available_mb,
        ci_headroom_mb,
    }
}

fn job(id: u64, status: &str, labels: &[&str]) -> Job {
    Job {
        id,
        run_id: 7,
        name: "e2e-mobile".to_owned(),
        status: status.to_owned(),
        conclusion: None,
        runner: None,
        queued: Some(0),
        started: None,
        finished: None,
        labels: labels.iter().map(|l| (*l).to_owned()).collect(),
    }
}

fn ci(jobs: Vec<Job>) -> Ci {
    Ci {
        repos: vec![RepoCi {
            repo: "acme/shop".to_owned(),
            jobs,
            ..RepoCi::default()
        }],
        ..Ci::default()
    }
}

#[test]
fn with_nothing_promised_a_lead_may_use_what_ci_leaves() {
    let room = Room::new(memory(20_000, Some(2_048)), 1_024, 0);

    assert_eq!(room.available_mb, 20_000);
    assert_eq!(room.ci_headroom_mb, 2_048);
    assert_eq!(room.kvm_floor_mb, 0);
    assert_eq!(room.stacks_mb, 0);
    assert_eq!(room.free_mb, 17_952);
}

#[test]
fn each_stack_to_start_takes_its_stack_ram() {
    let room = Room::new(memory(20_000, None), 1_024, 3);

    assert_eq!((room.stacks, room.stacks_mb), (3, 3_072));
    assert_eq!(room.ci_headroom_mb, 0);
    assert_eq!(room.free_mb, 16_928);
}

#[test]
fn the_kvm_floor_is_kept_only_while_a_kvm_job_waits_or_runs() {
    let room = Room::new(memory(20_000, Some(2_048)), 1_024, 1);

    let busy = room.with_kvm(Some(9_728), 2);
    assert_eq!((busy.kvm_jobs, busy.kvm_floor_mb), (2, 9_728));
    assert_eq!(busy.free_mb, 20_000 - 2_048 - 9_728 - 1_024);

    let quiet = room.with_kvm(Some(9_728), 0);
    assert_eq!((quiet.kvm_jobs, quiet.kvm_floor_mb), (0, 0));
    assert_eq!(quiet.free_mb, room.free_mb);
}

#[test]
fn a_kvm_floor_named_nowhere_is_the_kvm_runners_own() {
    let room = Room::new(memory(20_000, None), 1_024, 0);

    // As a daemon client that sends no floor (one older than #166) asks.
    let busy = room.with_kvm(None, 1);

    assert_eq!((busy.kvm_jobs, busy.kvm_floor_mb), (1, 9_728));
    assert_eq!(busy.free_mb, 20_000 - 9_728);
    assert_eq!(room.with_kvm(Some(0), 1).kvm_floor_mb, 0);
}

#[test]
fn a_lead_may_be_left_less_than_nothing() {
    // 2026-12-02: 9445 MB available, CI's headroom and a kvm floor of 9728 MB.
    let room = Room::new(memory(9_445, Some(1_000)), 1_024, 0).with_kvm(Some(9_728), 1);

    assert_eq!(room.free_mb, -1_283);
}

#[test]
fn parts_past_the_range_leave_the_least_room_not_a_wrapped_one() {
    let room =
        Room::new(memory(1_024, Some(i64::MAX)), i64::MAX, u32::MAX).with_kvm(Some(i64::MAX), 1);

    assert_eq!(room.stacks_mb, i64::MAX);
    assert_eq!(room.free_mb, i64::MIN);
    let room = Room::new(memory(1_024, None), 2_048, 1).with_kvm(Some(i64::MAX), 1);
    assert_eq!(room.free_mb, i64::MIN);
}

#[test]
fn kvm_jobs_are_the_queued_and_running_jobs_that_ask_for_kvm() {
    let ci = ci(vec![
        job(1, "queued", &["self-hosted", "kvm"]),
        job(2, "in_progress", &["self-hosted", "KVM"]),
        job(3, "completed", &["self-hosted", "kvm"]),
        job(4, "queued", &["self-hosted", "small"]),
        job(5, "waiting", &["kvm"]),
    ]);

    assert_eq!(ci.kvm_jobs(), 3);
    assert_eq!(Ci::default().kvm_jobs(), 0);
}

#[test]
fn a_stack_is_to_start_for_each_held_slot_not_seen_running_and_each_request_for_a_slot() {
    // Held slots: one running, one stopped, one the sweep has yet to look at; a request for one
    // slot, one for two, and one that takes none.
    assert_eq!(
        stacks_to_start([Some(true), Some(false), None], [1, 2, 0]),
        5
    );
    assert_eq!(stacks_to_start([Some(true)], []), 0);
    assert_eq!(stacks_to_start([], []), 0);
}

#[test]
fn a_count_of_stacks_past_the_range_stops_at_its_most() {
    assert_eq!(stacks_to_start([None], [u32::MAX, 1]), u32::MAX);
    assert_eq!(stacks_to_start([], [u32::MAX - 1, 1]), u32::MAX);
}

#[test]
fn the_record_names_each_part() {
    let room = Room::new(memory(20_000, Some(2_048)), 1_024, 1).with_kvm(Some(9_728), 1);

    let mut keys: Vec<String> = serde_json::to_value(room)
        .unwrap()
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "available_mb",
            "ci_headroom_mb",
            "free_mb",
            "kvm_floor_mb",
            "kvm_jobs",
            "stacks",
            "stacks_mb"
        ]
    );
}
