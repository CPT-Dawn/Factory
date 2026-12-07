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
        job(5, "waiting", &["self-hosted", "kvm"]),
        // A self-hosted job that leaves out the "self-hosted" label still runs here.
        job(6, "queued", &["kvm"]),
        // One on GitHub's own runners takes nothing from this PC.
        job(7, "queued", &["ubuntu-latest"]),
    ]);

    assert_eq!(ci.kvm_jobs(), 4);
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
fn the_leads_just_spawned_are_taken_from_the_room_at_their_needs() {
    // 20 GB available, 2 GB of CI headroom, one 1 GB stack to start, and two leads spawned in
    // the last five minutes that need 4 GB and 3 GB.
    let room = Room::new(memory(20_480, Some(2_048)), 1_024, 1).with_leads(2, 7_168);

    assert_eq!((room.leads, room.leads_mb), (2, 7_168));
    assert_eq!(room.free_mb, 20_480 - 2_048 - 1_024 - 7_168);
    // The kvm part and the leads' part both stay when either is added after the other.
    let busy = room.with_kvm(Some(1_000), 1);
    assert_eq!(busy.free_mb, 20_480 - 2_048 - 1_024 - 7_168 - 1_000);
    assert_eq!(
        busy.with_leads(0, 0).free_mb,
        20_480 - 2_048 - 1_024 - 1_000
    );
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
            "leads",
            "leads_mb",
            "stacks",
            "stacks_mb"
        ]
    );
}

/// What the watched CI books, in MB, with acme/shop's `jobs` as GitHub last answered them.
fn answered(jobs: Vec<Job>) -> Ci {
    let mut ci = ci(jobs);
    ci.repos[0].seen = Some(1);
    ci
}

#[test]
fn idle_ci_books_nothing_so_a_stack_gets_the_real_available_memory() {
    // 2026-12-04 07:23Z: no CI job running or queued, 11563 MB available, 19414 MB of headroom.
    let idle = answered(vec![job(3, "completed", &["self-hosted", "kvm"])]);
    assert_eq!(idle.ci_booked_mb(), Some(0));

    let room = Room::new(
        memory(11_563, Some(19_414)).with_ci_booked(idle.ci_booked_mb()),
        1_024,
        2,
    );
    assert_eq!(room.ci_headroom_mb, 0);
    assert_eq!(room.free_mb, 11_563 - 2 * 1_024);
}

#[test]
fn each_queued_or_running_job_books_its_class() {
    // ci-guard's bookings: kvm 8 GB, web 6 GB, small 2.5 GB. A job on GitHub's own runners
    // takes nothing from this PC.
    for (labels, booking) in [
        (&["self-hosted", "kvm"][..], 8_192),
        (&["self-hosted", "KVM", "web"][..], 8_192),
        (&["self-hosted", "web"][..], 6_144),
        (&["self-hosted", "small"][..], 2_560),
        (&["self-hosted", "cpu"][..], 2_560),
        // A self-hosted job books its class whether or not it names "self-hosted".
        (&["kvm"][..], 8_192),
        (&["linux", "web"][..], 6_144),
        (&["cpu"][..], 2_560),
        // A label no GitHub-hosted runner has puts the job on the owner's runners.
        (&["ubuntu-latest", "web"][..], 6_144),
        // Only GitHub's own runner labels: the job takes nothing from this PC.
        (&["ubuntu-latest"][..], 0),
        (&["Ubuntu-24.04-arm"][..], 0),
        (&["windows-2022"][..], 0),
        (&["macos-14", "macos-latest-xlarge"][..], 0),
    ] {
        for status in ["queued", "in_progress", "waiting"] {
            let ci = answered(vec![job(1, status, labels)]);
            assert_eq!(ci.ci_booked_mb(), Some(booking), "{status} {labels:?}");
        }
    }

    let mix = answered(vec![
        job(1, "queued", &["self-hosted", "kvm"]),
        job(2, "in_progress", &["self-hosted", "kvm"]),
        job(3, "queued", &["self-hosted", "small"]),
        job(4, "completed", &["self-hosted", "web"]),
    ]);
    assert_eq!(mix.ci_booked_mb(), Some(8_192 * 2 + 2_560));
    let room = Room::new(
        memory(30_000, Some(20_000)).with_ci_booked(mix.ci_booked_mb()),
        1_024,
        0,
    );
    assert_eq!(room.ci_headroom_mb, 18_944);
    assert_eq!(room.free_mb, 30_000 - 18_944);
}

#[test]
fn ci_never_books_more_than_its_slice_may_still_grow_by() {
    let busy = answered(vec![
        job(1, "queued", &["self-hosted", "kvm"]),
        job(2, "queued", &["self-hosted", "kvm"]),
    ]);
    let capped = memory(20_000, Some(5_000)).with_ci_booked(busy.ci_booked_mb());
    assert_eq!(capped.headroom_mb(), 5_000);
    // Without a slice nothing is set aside for CI, as before.
    let unsliced = memory(20_000, None).with_ci_booked(busy.ci_booked_mb());
    assert_eq!((unsliced.headroom_mb(), unsliced.free_mb()), (0, 20_000));
}

#[test]
fn ci_not_known_keeps_the_slices_whole_headroom() {
    // Not watched, never answered, or its latest read failed: what runs is not known.
    let never = ci(vec![]);
    let mut failing = answered(vec![]);
    failing.repos[0].error = Some("rate limited".to_owned());
    let broken = Ci {
        error: Some("bad config".to_owned()),
        ..Ci::default()
    };
    for unknown in [Ci::default(), never, failing, broken] {
        assert_eq!(unknown.ci_booked_mb(), None, "{unknown:?}");
        let m = memory(20_000, Some(19_414)).with_ci_booked(unknown.ci_booked_mb());
        assert_eq!(m.headroom_mb(), 19_414);
    }
}
