//! Measuring a CI job class's need from the CI slice (#226): only a job that ran alone is
//! measured, at the high it set, or else at the most the slice held while it ran.

use factory_core::ci_meter::{CiMeter, Measured, Running, Slice};
use factory_core::fleet::JobClass;

fn run(job: u64, class: JobClass) -> Running {
    Running {
        repo: "acme/shop".to_owned(),
        job,
        class,
    }
}

fn slice(current_mb: u64, peak_mb: u64) -> Option<Slice> {
    Some(Slice {
        current_mb,
        peak_mb: Some(peak_mb),
    })
}

fn measured(job: u64, class: JobClass, peak_mb: u64) -> Option<Measured> {
    Some(Measured {
        repo: "acme/shop".to_owned(),
        job,
        class,
        peak_mb,
    })
}

#[test]
fn a_job_that_ran_alone_is_measured_at_the_high_it_set_in_the_slice() {
    let mut meter = CiMeter::default();
    assert_eq!(meter.look(&[], slice(100, 9_000)), None);
    let kvm = [run(1, JobClass::Kvm)];
    assert_eq!(meter.look(&kvm, slice(2_000, 9_000)), None);
    assert_eq!(meter.look(&kvm, slice(4_000, 10_500)), None);

    assert_eq!(
        meter.look(&[], slice(150, 10_500)),
        measured(1, JobClass::Kvm, 10_500)
    );
    // Measured once.
    assert_eq!(meter.look(&[], slice(150, 10_500)), None);
}

#[test]
fn a_job_under_an_older_high_is_measured_at_the_most_the_slice_held_while_it_ran() {
    let mut meter = CiMeter::default();
    meter.look(&[], slice(100, 9_000));
    let small = [run(2, JobClass::Small)];
    meter.look(&small, slice(700, 9_000));
    meter.look(&small, slice(1_300, 9_000));
    meter.look(&small, slice(900, 9_000));

    assert_eq!(
        meter.look(&[], slice(100, 9_000)),
        measured(2, JobClass::Small, 1_300)
    );
}

#[test]
fn a_job_seen_beside_another_is_never_measured() {
    let mut meter = CiMeter::default();
    meter.look(&[], slice(100, 1_000));
    meter.look(&[run(1, JobClass::Kvm)], slice(3_000, 3_000));
    meter.look(
        &[run(1, JobClass::Kvm), run(2, JobClass::Web)],
        slice(9_000, 9_000),
    );
    // Job 1 ends while 2 runs on: neither ran alone throughout.
    assert_eq!(
        meter.look(&[run(2, JobClass::Web)], slice(5_000, 9_000)),
        None
    );
    assert_eq!(meter.look(&[], slice(100, 9_000)), None);
    // A job after them, alone, is.
    meter.look(&[run(3, JobClass::Web)], slice(4_000, 9_000));
    assert_eq!(
        meter.look(&[], slice(100, 9_000)),
        measured(3, JobClass::Web, 4_000)
    );
}

#[test]
fn a_job_already_running_at_the_first_look_or_with_no_slice_is_not_measured() {
    let mut meter = CiMeter::default();
    meter.look(&[run(1, JobClass::Kvm)], slice(3_000, 3_000));
    assert_eq!(meter.look(&[], slice(100, 3_000)), None);

    let mut blind = CiMeter::default();
    blind.look(&[], None);
    blind.look(&[run(2, JobClass::Kvm)], None);
    assert_eq!(blind.look(&[], None), None);
}

#[test]
fn a_job_followed_at_once_by_another_alone_has_each_measured() {
    let mut meter = CiMeter::default();
    meter.look(&[], slice(0, 0));
    meter.look(&[run(1, JobClass::Small)], slice(800, 800));
    assert_eq!(
        meter.look(&[run(2, JobClass::Small)], slice(500, 800)),
        measured(1, JobClass::Small, 800)
    );
    meter.look(&[run(2, JobClass::Small)], slice(600, 800));
    assert_eq!(
        meter.look(&[], slice(0, 800)),
        measured(2, JobClass::Small, 600)
    );
}
