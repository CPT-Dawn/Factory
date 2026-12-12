use factory_core::wait::{WaitOn, until_exit};

#[test]
fn a_wait_reads_back_from_its_kind_and_what_it_is_on() {
    for (on, kind, target) in [
        (WaitOn::Ci("acme/shop#12".to_owned()), "ci", "acme/shop#12"),
        (WaitOn::Review("t1-r1".to_owned()), "review", "t1-r1"),
        (WaitOn::Lease(7), "lease", "7"),
        (WaitOn::Claude, "claude", "quota"),
    ] {
        assert_eq!(on.parts(), (kind, target.to_owned()));
        assert_eq!(WaitOn::from_parts(kind, target), Some(on));
    }
    assert_eq!(WaitOn::from_parts("lease", "seven"), None);
    assert_eq!(WaitOn::from_parts("phone", "1"), None);
}

/// A wait the retired lead layer kept (ADR 0008) reads as none, so a daemon drops it.
#[test]
fn a_lead_or_room_wait_reads_as_none() {
    assert_eq!(WaitOn::from_parts("lead", "lead-cart"), None);
    assert_eq!(WaitOn::from_parts("room", "Factory"), None);
}

#[test]
fn a_process_that_cant_be_watched_is_looked_at_until_it_is_gone_or_a_watch_takes() {
    // The watch fails twice; the second look finds the process gone.
    let (mut watches, mut looks) = (0, 0);
    until_exit(
        || {
            watches += 1;
            false
        },
        || {
            looks += 1;
            looks == 2
        },
    );
    assert_eq!((watches, looks), (2, 2));

    // The watch fails once, the look finds it running, and the next watch sees it exit.
    let (mut watches, mut looks) = (0, 0);
    until_exit(
        || {
            watches += 1;
            watches == 2
        },
        || {
            looks += 1;
            false
        },
    );
    assert_eq!((watches, looks), (2, 1));
}
