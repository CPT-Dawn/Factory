use factory_core::wait::{WaitOn, first_settled, settled_or, until_exit};

#[test]
fn a_wait_reads_back_from_its_kind_and_what_it_is_on() {
    for (on, kind, target) in [
        (WaitOn::Lead("lead-cart".to_owned()), "lead", "lead-cart"),
        (WaitOn::Ci("acme/shop#12".to_owned()), "ci", "acme/shop#12"),
        (WaitOn::Review("t1-r1".to_owned()), "review", "t1-r1"),
        (WaitOn::Lease(7), "lease", "7"),
        (WaitOn::Claude, "claude", "quota"),
        (WaitOn::Room("Factory".to_owned()), "room", "Factory"),
    ] {
        assert_eq!(on.parts(), (kind, target.to_owned()));
        assert_eq!(WaitOn::from_parts(kind, target), Some(on));
    }
    assert_eq!(WaitOn::from_parts("lease", "seven"), None);
    assert_eq!(WaitOn::from_parts("phone", "1"), None);
}

/// A lead that answered before the wait on another failed to start is the wait's answer, not
/// that failure: timeouts are passed over, and an answer or a failure that isn't one is taken.
#[test]
fn the_first_answer_that_is_no_timeout_settles_a_wait_on_several() {
    type Answer = Result<&'static str, &'static str>;
    let timed_out = |e: &&str| *e == "timeout";
    let (timeout, refused): (Answer, Answer) = (Err("timeout"), Err("refused"));
    assert_eq!(
        first_settled(
            [
                Err("timeout"),
                Ok("lead-pay blocked"),
                Ok("lead-cart finished")
            ],
            timed_out
        ),
        Some(Ok("lead-pay blocked"))
    );
    assert_eq!(
        first_settled([timeout, refused], timed_out),
        Some(Err("refused"))
    );
    assert_eq!(first_settled([timeout, timeout], timed_out), None);
    assert_eq!(first_settled(Vec::<Answer>::new(), timed_out), None);
}

/// A wait on several leads that can't start its wait on one answers with a lead that has
/// answered already, and fails to wait (exit 3) only when none has.
#[test]
fn a_wait_that_cannot_start_answers_with_what_is_already_in() {
    type Answer = Result<&'static str, &'static str>;
    let timed_out = |e: &&str| *e == "timeout";
    let (timeout, blocked): (Answer, Answer) = (Err("timeout"), Ok("lead-pay blocked"));
    assert_eq!(
        settled_or([timeout, blocked], timed_out, || "could not start"),
        Ok("lead-pay blocked")
    );
    assert_eq!(
        settled_or([timeout], timed_out, || "could not start"),
        Err("could not start")
    );
    assert_eq!(
        settled_or(Vec::<Answer>::new(), timed_out, || "could not start"),
        Err("could not start")
    );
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
