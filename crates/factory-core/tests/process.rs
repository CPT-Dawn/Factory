use factory_core::process::{Read, Stat, gone};

/// A stat line whose name holds a space and parentheses, started at tick 98765, in `state`.
fn stat(state: &str) -> String {
    format!(
        "1234 (my (odd) name) {state} 1 1234 1200 0 -1 4194560 100 0 0 0 5 3 0 0 20 0 1 0 98765 1000000 50\n"
    )
}

#[test]
fn a_stat_line_gives_the_name_parent_session_start_and_whether_it_exited() {
    assert_eq!(
        Stat::parse(&stat("S")),
        Some(Stat {
            comm: "my (odd) name".to_owned(),
            ppid: 1,
            session: 1200,
            start: "98765".to_owned(),
            exited: false,
        })
    );
    for state in ["Z", "X"] {
        assert_eq!(
            Stat::parse(&stat(state)).map(|s| s.exited),
            Some(true),
            "{state}"
        );
    }
    assert_eq!(Stat::parse("1234 (cut short"), None);
}

#[test]
fn a_process_is_gone_only_when_its_stat_says_so() {
    let running = stat("S");
    assert!(!gone(Read::Text(&running), "98765"), "it still runs");
    assert!(
        gone(Read::Text(&running), "11111"),
        "the pid names another process"
    );
    assert!(gone(Read::Text(&stat("Z")), "98765"), "a zombie has exited");
    assert!(gone(Read::Missing, "98765"), "no process has the pid");
    assert!(
        !gone(Read::Unreadable, "98765"),
        "a stat that can't be read (no file descriptor left) says nothing"
    );
    assert!(
        !gone(Read::Text("garbled"), "98765"),
        "nor one that can't be parsed"
    );
}
