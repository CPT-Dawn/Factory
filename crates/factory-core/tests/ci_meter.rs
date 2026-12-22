//! Measuring a CI job class's need from the CI slice (#226): only a job that ran alone is
//! measured, at the most the slice held while it ran.

use factory_core::ci_meter::{CiMeter, Measured, Running};
use factory_core::fleet::JobClass;

fn run(job: u64, class: JobClass) -> Running {
    Running {
        repo: "acme/shop".to_owned(),
        job,
        class,
    }
}

fn measured(job: u64, class: JobClass, held_mb: i64) -> Option<Measured> {
    Some(Measured {
        repo: "acme/shop".to_owned(),
        job,
        class,
        held_mb,
    })
}

#[test]
fn a_job_that_ran_alone_is_measured_once_at_the_most_the_slice_held_while_it_ran() {
    let mut meter = CiMeter::default();
    assert_eq!(meter.look(&[], Some(100)), None);
    let small = [run(2, JobClass::Small)];
    meter.look(&small, Some(700));
    assert_eq!(meter.measuring().map(|r| r.job), Some(2));
    meter.look(&small, Some(1_300));
    meter.look(&small, Some(900));

    assert_eq!(
        meter.look(&[], Some(100)),
        measured(2, JobClass::Small, 1_300)
    );
    assert_eq!(meter.measuring(), None);
    assert_eq!(meter.look(&[], Some(100)), None);
}

#[test]
fn a_job_seen_beside_another_is_never_measured() {
    let mut meter = CiMeter::default();
    meter.look(&[], Some(100));
    meter.look(&[run(1, JobClass::Kvm)], Some(3_000));
    meter.look(&[run(1, JobClass::Kvm), run(2, JobClass::Web)], Some(9_000));
    // Job 1 ends while 2 runs on: neither ran alone throughout.
    assert_eq!(meter.look(&[run(2, JobClass::Web)], Some(5_000)), None);
    assert_eq!(meter.look(&[], Some(100)), None);
    // A job after them, alone, is.
    meter.look(&[run(3, JobClass::Web)], Some(4_000));
    assert_eq!(
        meter.look(&[], Some(100)),
        measured(3, JobClass::Web, 4_000)
    );
}

#[test]
fn a_job_already_running_at_the_first_look_or_with_no_slice_is_not_measured() {
    let mut meter = CiMeter::default();
    meter.look(&[run(1, JobClass::Kvm)], Some(3_000));
    assert_eq!(meter.look(&[], Some(100)), None);

    let mut blind = CiMeter::default();
    blind.look(&[], None);
    blind.look(&[run(2, JobClass::Kvm)], None);
    assert_eq!(blind.look(&[], None), None);
}

#[test]
fn a_job_followed_at_once_by_another_alone_has_each_measured() {
    let mut meter = CiMeter::default();
    meter.look(&[], Some(0));
    meter.look(&[run(1, JobClass::Small)], Some(800));
    // What the slice holds now may be job 2's, so job 1 keeps what was seen while it ran.
    assert_eq!(
        meter.look(&[run(2, JobClass::Small)], Some(5_000)),
        measured(1, JobClass::Small, 800)
    );
    assert_eq!(
        meter.look(&[], Some(0)),
        measured(2, JobClass::Small, 5_000)
    );
}

#[test]
fn what_the_slice_still_holds_as_the_job_ends_alone_is_the_jobs() {
    let mut meter = CiMeter::default();
    meter.look(&[], Some(100));
    meter.look(&[run(1, JobClass::Kvm)], Some(1_500));

    assert_eq!(
        meter.look(&[], Some(6_000)),
        measured(1, JobClass::Kvm, 6_000)
    );
}
