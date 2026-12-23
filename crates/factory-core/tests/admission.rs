//! Admission on learned needs (ADR 0006, #225): a claim's learned need from the peaks of the
//! claims of its kind before it, and the rule that lets a claim in.

use factory_core::admission::{NEED_WINDOW, Need, Peaks, admits, learned_need_mb};
use factory_core::fleet::JobClass;

/// The default the tests give a kind with no measured claim.
const DEFAULT_MB: i64 = 4_096;

#[test]
fn a_kind_with_no_measured_claim_needs_its_default() {
    assert_eq!(learned_need_mb(&[], DEFAULT_MB), DEFAULT_MB);
    assert_eq!(learned_need_mb(&[], 2_048), 2_048);
}

#[test]
fn one_measured_claim_is_the_need() {
    assert_eq!(learned_need_mb(&[2_500], DEFAULT_MB), 2_500);
}

#[test]
fn the_need_is_the_90th_percentile_of_the_peaks_not_the_highest() {
    // Ten claims, one of them a 9 GB outlier: the 9th of the ten, sorted, is the 90th percentile.
    let peaks = [
        1_000, 9_000, 1_200, 1_100, 1_300, 1_500, 1_400, 1_600, 1_800, 1_700,
    ];
    assert_eq!(learned_need_mb(&peaks, DEFAULT_MB), 1_800);
}

#[test]
fn the_90th_percentile_of_twenty_is_the_eighteenth_smallest() {
    let peaks: Vec<u64> = (1..=20).map(|n| n * 100).collect();
    assert_eq!(learned_need_mb(&peaks, DEFAULT_MB), 1_800);
}

#[test]
fn only_the_last_twenty_peaks_count() {
    assert_eq!(NEED_WINDOW, 20);
    // Ten huge peaks long ago, then twenty small ones: the old ones are out of the window.
    let mut peaks = vec![50_000; 10];
    peaks.extend((1..=20).map(|n| n * 100));
    assert_eq!(learned_need_mb(&peaks, DEFAULT_MB), 1_800);
    // One more small peak pushes the oldest of the twenty out: 200..=2100 by 100.
    peaks.push(2_100);
    assert_eq!(learned_need_mb(&peaks, DEFAULT_MB), 1_900);
}

#[test]
fn a_peak_past_the_range_of_room_is_the_most_room_can_say() {
    assert_eq!(learned_need_mb(&[u64::MAX], DEFAULT_MB), i64::MAX);
}

#[test]
fn a_claim_goes_ahead_while_room_less_its_need_stays_at_or_above_the_floor() {
    // 12 GB of room, a 4 GB claim, a 5 GB floor: 8 GB left, above the floor.
    assert!(admits(12_288, 4_096, 5_120));
    // Exactly at the floor still fits.
    assert!(admits(9_216, 4_096, 5_120));
    // One MB short does not.
    assert!(!admits(9_215, 4_096, 5_120));
    // Room below zero admits nothing, not even a claim that needs nothing, above a floor of 0.
    assert!(!admits(-1, 0, 0));
}

#[test]
fn sums_past_the_range_stop_at_their_least() {
    assert!(!admits(i64::MIN, i64::MAX, 0));
}

#[test]
fn a_stack_needs_the_configured_stack_ram_until_its_project_has_a_measured_stack() {
    let mut peaks = Peaks::default();
    assert_eq!(peaks.stack_need_mb("shop", 1_024), 1_024);
    peaks
        .stacks
        .insert("shop".to_owned(), vec![600, 1_900, 700]);
    assert_eq!(peaks.stack_need_mb("shop", 1_024), 1_900);
    // Another project's stacks say nothing of this one's.
    assert_eq!(peaks.stack_need_mb("other", 1_024), 1_024);
}

#[test]
fn a_ci_job_needs_its_classs_booking_until_one_of_its_name_is_measured_in_its_repo() {
    let mut peaks = Peaks::default();
    let need = |peaks: &Peaks, repo: &str, name: &str| peaks.ci_need_mb(repo, name, JobClass::Kvm);
    assert_eq!(need(&peaks, "acme/shop", "smoke"), 8_192);
    for held in [5_000, 5_500] {
        peaks.add_ci("acme/shop".to_owned(), "smoke".to_owned(), held);
    }
    assert_eq!(need(&peaks, "acme/shop", "smoke"), 5_500);
    // GitHub takes the repo's name in any case.
    assert_eq!(need(&peaks, "Acme/Shop", "smoke"), 5_500);
    // Another job of its class, and its namesake in another repo, were not measured.
    assert_eq!(need(&peaks, "acme/shop", "e2e"), 8_192);
    assert_eq!(need(&peaks, "acme/other", "smoke"), 8_192);
}

#[test]
fn a_job_needs_what_the_jobs_of_its_name_in_its_repo_held_and_the_default_before_the_first() {
    let mut peaks = Peaks::default();
    assert_eq!(peaks.job_need_mb("shop", "build", DEFAULT_MB), DEFAULT_MB);
    for held in [4_500, 4_100] {
        peaks.add_job("shop".to_owned(), "build".to_owned(), held);
    }
    assert_eq!(peaks.job_need_mb("shop", "build", DEFAULT_MB), 4_500);
    // Another name, its namesake in another repo and a CI job of the name were not measured.
    peaks.add_ci("shop".to_owned(), "verify".to_owned(), 900);
    assert_eq!(peaks.job_need_mb("shop", "verify", DEFAULT_MB), DEFAULT_MB);
    assert_eq!(peaks.job_need_mb("other", "build", DEFAULT_MB), DEFAULT_MB);
}

#[test]
fn the_learned_needs_name_each_measured_kind_and_the_defaults_and_floor() {
    let mut peaks = Peaks::default();
    peaks.stacks.insert("shop".to_owned(), vec![1_500; 25]);
    peaks.add_ci("acme/shop".to_owned(), "gate".to_owned(), 900);
    peaks.add_job("shop".to_owned(), "build".to_owned(), 4_500);

    let learned = peaks.learned(2_048, 1_024, 2_000);

    assert_eq!(learned.floor_mb, 2_048);
    assert_eq!(learned.defaults.stack_mb, 1_024);
    assert_eq!(learned.defaults.job_mb, 2_000);
    assert_eq!(learned.defaults.ci["kvm"], 8_192);
    let need = |kind: &str, of: &str, job: Option<&str>, need_mb: i64, measured: usize| Need {
        kind: kind.to_owned(),
        of: of.to_owned(),
        job: job.map(str::to_owned),
        need_mb,
        measured,
    };
    assert_eq!(
        learned.needs,
        [
            need("stack", "shop", None, 1_500, 20),
            need("ci", "acme/shop", Some("gate"), 900, 1),
            need("job", "shop", Some("build"), 4_500, 1),
        ]
    );
}
