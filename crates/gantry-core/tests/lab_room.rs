//! Room (ADR 0006, #226): the host's available memory less the CI booking (each job at the
//! learned need of its name in its repo, a kvm job counted once with no floor beside it), and the
//! learned needs of the stacks devlab granted that don't run yet.

use gantry_core::fleet::{Ci, Job, JobClass, RepoCi};
use gantry_core::lab::memory::Memory;
use gantry_core::lab::room::{Room, RunningJob, jobs_to_grow, stacks_to_start};

fn memory(available_mb: i64, ci_headroom_mb: Option<i64>) -> Memory {
    Memory {
        available_mb,
        ci_headroom_mb,
        ci_held_mb: 0,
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
fn room_is_available_memory_less_the_ci_booking_and_the_stacks_to_start() {
    // 20 GB available, 2 GB booked by CI, two stacks to start needing 1 GB and 1.5 GB.
    let room = Room::new(memory(20_480, Some(2_048)), 2, 2_560);

    assert_eq!((room.stacks, room.stacks_mb), (2, 2_560));
    assert_eq!(room.free_mb, 20_480 - 2_048 - 2_560);
}

#[test]
fn each_emulator_still_booting_is_taken_from_room_at_its_ram() {
    // Two emulators boot, 3 GB each: their memory is not out of MemAvailable yet.
    let room = Room::new(memory(20_480, None), 0, 0).with_emulators(2, 6_144);

    assert_eq!((room.emulators, room.emulators_mb), (2, 6_144));
    assert_eq!(room.free_mb, 20_480 - 6_144);
    // Emulators given again replace the ones before.
    assert_eq!(room.with_emulators(0, 0).free_mb, 20_480);
}

/// A job that booked `need_mb` `ran_sec` ago and holds the most it ever held.
fn running_job(need_mb: i64, ran_sec: i64, held_mb: Option<i64>) -> RunningJob {
    RunningJob {
        need_mb,
        ran_sec,
        held_mb,
        most_mb: held_mb,
    }
}

#[test]
fn a_job_far_below_its_booking_for_ten_minutes_holds_back_less_of_it() {
    let left = |job| jobs_to_grow([job]).1;
    // Its whole need for ten minutes, then twice what it held: 1000 MB, of which it holds 500.
    assert_eq!(left(running_job(4_000, 599, Some(500))), 3_500);
    assert_eq!(left(running_job(4_000, 600, Some(1_500))), 1_500);
    // A quarter of its need is held back however little it held.
    assert_eq!(left(running_job(4_000, 600, Some(100))), 900);
    assert_eq!(left(running_job(4_000, 600, None)), 1_000);
    // One that held half of its need or more keeps all of it, also once it holds less again.
    assert_eq!(left(running_job(4_000, 6_000, Some(2_000))), 2_000);
    let shrunk = RunningJob {
        held_mb: Some(100),
        ..running_job(4_000, 6_000, Some(3_000))
    };
    assert_eq!(left(shrunk), 3_900);
    // A clock set back since it began changes nothing.
    assert_eq!(left(running_job(4_000, -60, Some(100))), 3_900);
}

#[test]
fn room_says_what_is_set_aside_and_for_whom() {
    let room = Room::new(memory(20_480, None), 0, 0);
    assert_eq!(room.set_aside(), None);
    assert_eq!(room.with_jobs(1, 0).set_aside(), None);
    assert_eq!(
        Room::new(memory(20_480, None), 2, 3_584)
            .with_emulators(1, 4_096)
            .with_jobs(2, 5_325)
            .set_aside()
            .as_deref(),
        Some("3.5 GB set aside for 2 stacks, 4.0 GB for 1 emulator, 5.2 GB for 2 jobs")
    );
}

#[test]
fn a_running_job_is_taken_from_room_at_what_it_has_yet_to_take() {
    // 4.5 GB booked and 1.5 GB of it held; just started, nothing read yet; past its need.
    let (jobs, jobs_mb) = jobs_to_grow([
        running_job(4_500, 60, Some(1_500)),
        running_job(2_000, 0, None),
        running_job(1_000, 60, Some(3_000)),
    ]);
    assert_eq!((jobs, jobs_mb), (3, 5_000));

    let room = Room::new(memory(20_480, None), 1, 1_024).with_jobs(jobs, jobs_mb);

    assert_eq!((room.jobs, room.jobs_mb), (3, 5_000));
    assert_eq!(room.free_mb, 20_480 - 1_024 - 5_000);
}

#[test]
fn a_claim_may_be_left_less_than_nothing() {
    let room = Room::new(memory(4_000, Some(1_000)), 1, 5_120);

    assert_eq!(room.free_mb, -2_120);
}

#[test]
fn parts_past_the_range_leave_the_least_room_not_a_wrapped_one() {
    let room = Room::new(memory(1_024, Some(i64::MAX)), u32::MAX, i64::MAX);
    assert_eq!(room.stacks_mb, i64::MAX);
    assert_eq!(room.free_mb, i64::MIN);
    let room = Room::new(memory(1_024, None), 1, 2_048).with_emulators(1, i64::MAX);
    assert_eq!(room.free_mb, i64::MIN);
}

#[test]
fn a_stack_is_to_start_for_each_held_slot_not_seen_running() {
    // Held slots: one running, one stopped, one the sweep has yet to look at, of projects whose
    // stacks need 1 GB, 1 GB and 2 GB.
    assert_eq!(
        stacks_to_start([(Some(true), 1_024), (Some(false), 1_024), (None, 2_048)]),
        (2, 1_024 + 2_048)
    );
    assert_eq!(stacks_to_start([(Some(true), 1_024)]), (0, 0));
    assert_eq!(stacks_to_start([]), (0, 0));
}

#[test]
fn a_sum_of_needs_past_the_range_stops_at_its_most() {
    assert_eq!(
        stacks_to_start([(None, i64::MAX), (None, 1)]),
        (2, i64::MAX)
    );
}

#[test]
fn the_record_names_each_part_and_no_kvm_floor() {
    let room = Room::new(memory(20_000, Some(2_048)), 1, 1_024);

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
            "jobs",
            "jobs_mb",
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
fn a_job_running_on_the_vps_books_nothing_here_and_a_queued_one_may_yet_land_here() {
    let on = |runner: &str| Job {
        runner: Some(runner.to_owned()),
        ..job(1, "in_progress", &["self-hosted", "small"])
    };
    let mut ci = answered(vec![
        on("ci-v2-7"),
        on("ci-2-7"),
        job(3, "queued", &["self-hosted", "small"]),
    ]);
    assert_eq!(ci.ci_booked_mb(), Some(3 * 2_560));
    ci.vps_runners = vec!["ci-v".to_owned()];
    assert_eq!(ci.ci_booked_mb(), Some(2 * 2_560));
    // An empty prefix names no runner.
    ci.vps_runners = vec![String::new()];
    assert_eq!(ci.ci_booked_mb(), Some(3 * 2_560));
}

/// `jobs` on a PC with two heavy slots (`ci-1-`, `ci-2-`), which serve kvm, web and small, and
/// one light slot (`ci-3-`), which serves cpu and small. The VPS's runners start with `ci-v`.
fn on_three_slots(jobs: Vec<Job>) -> Ci {
    let serves = |labels: &[&str]| labels.iter().map(|l| (*l).to_owned()).collect();
    let heavy = ["kvm", "web", "small"];
    Ci {
        vps_runners: vec!["ci-v".to_owned()],
        slots: [
            ("ci-1-".to_owned(), serves(&heavy)),
            ("ci-2-".to_owned(), serves(&heavy)),
            ("ci-3-".to_owned(), serves(&["cpu", "small"])),
        ]
        .into(),
        ..answered(jobs)
    }
}

fn queued(id: u64, label: &str) -> Job {
    job(id, "queued", &["self-hosted", label])
}

fn running_on(id: u64, label: &str, runner: &str) -> Job {
    Job {
        runner: Some(runner.to_owned()),
        ..job(id, "in_progress", &["self-hosted", label])
    }
}

#[test]
fn a_queued_heavy_job_books_only_a_free_heavy_slot_and_the_largest_takes_it() {
    let full = on_three_slots(vec![
        running_on(1, "kvm", "ci-1-70"),
        running_on(2, "kvm", "ci-2-71"),
        queued(3, "kvm"),
        queued(4, "web"),
    ]);
    assert_eq!(full.ci_booked_mb(), Some(2 * 8_192));

    let one_free = on_three_slots(vec![
        queued(1, "web"),
        queued(2, "kvm"),
        queued(3, "web"),
        running_on(4, "kvm", "ci-1-70"),
    ]);
    assert_eq!(one_free.ci_booked_mb(), Some(8_192 + 8_192));
}

#[test]
fn the_largest_queued_job_is_the_one_of_the_largest_learned_need() {
    let mut ci = on_three_slots(vec![
        running_on(1, "kvm", "ci-1-70"),
        queued(2, "kvm"),
        queued(3, "web"),
    ]);
    ci.repos[0].jobs[2].name = "e2e-web".to_owned();
    let need = |_: &str, name: &str, class: JobClass| match name {
        "e2e-web" => 9_000,
        _ => class.booking_mb(),
    };
    assert_eq!(ci.ci_booked_mb_by(need), Some(8_192 + 9_000));
}

#[test]
fn a_queued_light_job_books_any_free_slot_that_serves_it_and_each_slot_counts_once() {
    let heavy_free = on_three_slots(vec![
        running_on(1, "small", "ci-2-70"),
        running_on(2, "cpu", "ci-3-71"),
        queued(3, "small"),
        queued(4, "small"),
    ]);
    assert_eq!(heavy_free.ci_booked_mb(), Some(3 * 2_560));

    // The one free slot serves both classes: it takes one of the two jobs, the larger.
    let shared = on_three_slots(vec![
        running_on(1, "small", "ci-2-70"),
        running_on(2, "cpu", "ci-3-71"),
        queued(3, "small"),
        queued(4, "kvm"),
    ]);
    assert_eq!(shared.ci_booked_mb(), Some(2 * 2_560 + 8_192));

    // No heavy slot serves cpu.
    let cpu = on_three_slots(vec![running_on(1, "cpu", "ci-3-70"), queued(2, "cpu")]);
    assert_eq!(cpu.ci_booked_mb(), Some(2_560));
}

#[test]
fn a_job_with_a_choice_of_slots_leaves_the_one_only_another_job_can_use() {
    let mut ci = on_three_slots(vec![queued(1, "small"), queued(2, "cpu")]);
    let labels = |labels: &[&str]| labels.iter().map(|l| (*l).to_owned()).collect();
    ci.slots = [
        ("a-".to_owned(), labels(&["cpu", "small"])),
        ("b-".to_owned(), labels(&["small"])),
    ]
    .into();
    // The small job alone would do with the first slot, which alone serves cpu.
    assert_eq!(ci.ci_booked_mb(), Some(2 * 2_560));
}

#[test]
fn a_job_running_on_the_vps_takes_no_slot_here() {
    let ci = on_three_slots(vec![
        running_on(1, "kvm", "ci-v1-70"),
        running_on(2, "kvm", "ci-v2-71"),
        queued(3, "kvm"),
        queued(4, "kvm"),
        queued(5, "kvm"),
    ]);
    assert_eq!(ci.ci_booked_mb(), Some(2 * 8_192));
}

#[test]
fn slots_are_shared_by_every_repo_and_a_runner_holds_the_slot_of_its_longest_prefix() {
    let mut ci = on_three_slots(vec![running_on(1, "kvm", "ci-10-70"), queued(2, "kvm")]);
    let kvm = || vec!["KVM".to_owned()];
    ci.slots = [("ci-1".to_owned(), kvm()), ("ci-10-".to_owned(), kvm())].into();
    ci.repos.push(RepoCi {
        repo: "acme/other".to_owned(),
        seen: Some(1),
        jobs: vec![queued(3, "kvm")],
        ..RepoCi::default()
    });
    // Slot ci-1 is free, for one of the two repos' jobs.
    assert_eq!(ci.ci_booked_mb(), Some(2 * 8_192));
}

#[test]
fn a_running_job_books_whatever_its_runner_and_labels_github_adds_need_no_slot_to_name_them() {
    let ci = on_three_slots(vec![
        running_on(1, "kvm", "other-1"),
        job(2, "in_progress", &["self-hosted", "kvm"]),
        job(3, "queued", &["self-hosted", "Linux", "X64", "kvm"]),
    ]);
    assert_eq!(ci.ci_booked_mb(), Some(3 * 8_192));
}

#[test]
fn with_no_slots_set_every_queued_job_books_as_before() {
    let ci = Ci {
        slots: Default::default(),
        ..on_three_slots(vec![
            running_on(1, "kvm", "ci-1-70"),
            running_on(2, "kvm", "ci-2-71"),
            queued(3, "kvm"),
            queued(4, "kvm"),
            queued(5, "small"),
        ])
    };
    assert_eq!(ci.ci_booked_mb(), Some(4 * 8_192 + 2_560));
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
fn each_job_books_the_learned_need_of_its_name_in_its_repo_and_a_kvm_job_counts_once() {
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
    ci.repos[0].jobs[0].name = "smoke".to_owned();
    // acme/shop's smoke was measured at 5 GB; every other need is its class's booking.
    let need = |repo: &str, name: &str, class: JobClass| match (repo, name) {
        ("acme/shop", "smoke") => 5_120,
        _ => class.booking_mb(),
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
}
