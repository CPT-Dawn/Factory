//! Admission on learned needs (ADR 0006, #225): a lead's learned need from the peaks of the
//! leads before it, the leads just spawned that room still owes, and the rule that lets a claim in.

use std::time::Duration;

use factory_core::admission::{
    LEAD_NEED_MB, PROMISE_FOR, admits, lead_need_mb, learned_need_mb, promised,
};

#[test]
fn a_repo_with_no_measured_lead_needs_four_gb() {
    assert_eq!(LEAD_NEED_MB, 4096);
    assert_eq!(lead_need_mb(&[]), 4096);
}

#[test]
fn one_measured_lead_is_the_need() {
    assert_eq!(lead_need_mb(&[2_500]), 2_500);
}

#[test]
fn the_need_is_the_90th_percentile_of_the_peaks_not_the_highest() {
    // Ten leads, one of them a 9 GB outlier: the 9th of the ten, sorted, is the 90th percentile.
    let peaks = [
        1_000, 9_000, 1_200, 1_100, 1_300, 1_500, 1_400, 1_600, 1_800, 1_700,
    ];
    assert_eq!(lead_need_mb(&peaks), 1_800);
}

#[test]
fn the_90th_percentile_of_twenty_is_the_eighteenth_smallest() {
    let peaks: Vec<u64> = (1..=20).map(|n| n * 100).collect();
    assert_eq!(lead_need_mb(&peaks), 1_800);
}

#[test]
fn only_the_last_twenty_peaks_count() {
    // Ten huge peaks long ago, then twenty small ones: the old ones are out of the window.
    let mut peaks = vec![50_000; 10];
    peaks.extend((1..=20).map(|n| n * 100));
    assert_eq!(lead_need_mb(&peaks), 1_800);
    // One more small peak pushes the oldest of the twenty out: 200..=2100 by 100.
    peaks.push(2_100);
    assert_eq!(lead_need_mb(&peaks), 1_900);
}

#[test]
fn another_kind_of_claim_brings_its_own_default() {
    assert_eq!(learned_need_mb(&[], 2_048), 2_048);
    assert_eq!(learned_need_mb(&[700, 900], 2_048), 900);
}

#[test]
fn a_peak_past_the_range_of_room_is_the_most_room_can_say() {
    assert_eq!(lead_need_mb(&[u64::MAX]), i64::MAX);
}

#[test]
fn a_lead_admitted_in_the_last_five_minutes_is_promised_at_its_need() {
    assert_eq!(PROMISE_FOR, Duration::from_secs(300));
    let leads = [
        (Duration::from_secs(10), 4_096),
        (Duration::from_secs(299), 3_000),
        (Duration::from_secs(300), 8_000),
        (Duration::from_secs(3_600), 8_000),
    ];
    assert_eq!(promised(leads), (2, 7_096));
    assert_eq!(promised([]), (0, 0));
}

#[test]
fn a_claim_goes_ahead_while_room_less_its_need_stays_at_or_above_the_floor() {
    // 12 GB of room, a 4 GB lead, a 5 GB floor: 8 GB left, above the floor.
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
    assert_eq!(
        promised([(Duration::ZERO, i64::MAX), (Duration::ZERO, 1)]),
        (2, i64::MAX)
    );
}
