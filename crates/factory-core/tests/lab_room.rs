//! Room (ADR 0006, #226): the host's available memory less the CI booking (each job at its
//! class's learned need, a kvm job counted once with no floor beside it), the learned needs of the
//! stacks devlab granted that don't run yet, and the leads just admitted.

use factory_core::fleet::{Ci, Job, JobClass, RepoCi};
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
fn with_nothing_promised_a_claim_may_use_what_ci_leaves() {
    let room = Room::new(memory(20_000, Some(2_048)), 0, 0);

    assert_eq!(room.available_mb, 20_000);
    assert_eq!(room.ci_headroom_mb, 2_048);
    assert_eq!(room.stacks_mb, 0);
    assert_eq!(room.free_mb, 17_952);
}

#[test]
fn room_is_available_memory_less_the_ci_booking_the_stacks_to_start_and_the_leads_owed() {
    // 20 GB available, 2 GB booked by CI, two stacks to start needing 1 GB and 1.5 GB, and two
    // leads spawned in the last five minutes that need 4 GB and 3 GB.
    let room = Room::new(memory(20_480, Some(2_048)), 2, 2_560).with_leads(2, 7_168);

    assert_eq!((room.stacks, room.stacks_mb), (2, 2_560));
    assert_eq!((room.leads, room.leads_mb), (2, 7_168));
    assert_eq!(room.free_mb, 20_480 - 2_048 - 2_560 - 7_168);
    assert_eq!(room.with_leads(0, 0).free_mb, 20_480 - 2_048 - 2_560);
}

#[test]
fn each_emulator_still_booting_is_taken_from_room_at_its_ram() {
    // Two emulators boot, 3 GB each: their memory is not out of MemAvailable yet.
    let room = Room::new(memory(20_480, None), 0, 0).with_emulators(2, 6_144);

    assert_eq!((room.emulators, room.emulators_mb), (2, 6_144));
    assert_eq!(room.free_mb, 20_480 - 6_144);
    // The parts stay when another is added after them.
    assert_eq!(room.with_leads(1, 4_096).free_mb, 20_480 - 6_144 - 4_096);
    assert_eq!(
        room.with_leads(1, 4_096).with_emulators(0, 0).free_mb,
        20_480 - 4_096
    );
}

#[test]
fn a_claim_may_be_left_less_than_nothing() {
    let room = Room::new(memory(4_000, Some(1_000)), 1, 1_024).with_leads(1, 4_096);

    assert_eq!(room.free_mb, -2_120);
}

#[test]
fn parts_past_the_range_leave_the_least_room_not_a_wrapped_one() {
    let room = Room::new(memory(1_024, Some(i64::MAX)), u32::MAX, i64::MAX);
    assert_eq!(room.stacks_mb, i64::MAX);
    assert_eq!(room.free_mb, i64::MIN);
    let room = Room::new(memory(1_024, None), 1, 2_048).with_leads(1, i64::MAX);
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
    // Held slots: one running, one stopped, one the sweep has yet to look at, each of a project
    // whose stacks need 1 GB; a request for one slot of a project needing 2 GB, one for two of
    // one needing 1 GB, and one that takes none.
    assert_eq!(
        stacks_to_start(
            [(Some(true), 1_024), (Some(false), 1_024), (None, 1_024)],
            [(1, 2_048), (2, 1_024), (0, 9_999)]
        ),
        (5, 1_024 * 2 + 2_048 + 2 * 1_024)
    );
    assert_eq!(stacks_to_start([(Some(true), 1_024)], []), (0, 0));
    assert_eq!(stacks_to_start([], []), (0, 0));
}

#[test]
fn a_count_of_stacks_past_the_range_stops_at_its_most() {
    assert_eq!(
        stacks_to_start([(None, 1)], [(u32::MAX, 1)]),
        (u32::MAX, i64::from(u32::MAX) + 1)
    );
    assert_eq!(
        stacks_to_start([], [(u32::MAX - 1, i64::MAX), (1, 1)]),
        (u32::MAX, i64::MAX)
    );
}

#[test]
fn the_record_names_each_part_and_no_kvm_floor() {
    let room = Room::new(memory(20_000, Some(2_048)), 1, 1_024).with_leads(1, 4_096);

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
            "emulators",
            "emulators_mb",
            "free_mb",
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
        2,
        2 * 1_024,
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
        0,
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

#[test]
fn each_job_books_its_repos_learned_need_for_its_class_and_a_kvm_job_counts_once() {
    let mut ci = answered(vec![
        job(1, "in_progress", &["self-hosted", "kvm"]),
        job(2, "queued", &["self-hosted", "web"]),
        job(3, "queued", &["self-hosted", "small"]),
        job(4, "queued", &["ubuntu-latest"]),
        job(5, "completed", &["self-hosted", "kvm"]),
    ]);
    ci.repos.push(RepoCi {
        repo: "acme/other".to_owned(),
        seen: Some(1),
        jobs: vec![job(6, "queued", &["self-hosted", "kvm"])],
        ..RepoCi::default()
    });
    // acme/shop's kvm jobs were measured at 5 GB; every other need is its class's booking.
    let need = |repo: &str, class: JobClass| match (repo, class) {
        ("acme/shop", JobClass::Kvm) => 5_120,
        (_, class) => class.booking_mb(),
    };

    assert_eq!(
        ci.ci_booked_mb_by(need),
        Some(5_120 + 6_144 + 2_560 + 8_192)
    );
    // The kvm job is the booking and nothing more: room keeps no kvm floor beside it.
    let room = Room::new(
        memory(40_000, Some(30_000)).with_ci_booked(ci.ci_booked_mb_by(need)),
        0,
        0,
    );
    assert_eq!(room.free_mb, 40_000 - (5_120 + 6_144 + 2_560 + 8_192));
}

#[test]
fn each_class_books_ci_guards_peak_until_measured() {
    assert_eq!(
        JobClass::ALL.map(JobClass::booking_mb),
        [8_192, 6_144, 2_560]
    );
    assert_eq!(JobClass::ALL.map(JobClass::word), ["kvm", "web", "small"]);
    assert_eq!(JobClass::from_word("web"), Some(JobClass::Web));
    assert_eq!(JobClass::from_word("gpu"), None);
}
