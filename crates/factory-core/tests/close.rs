//! What a finished lead's branch must show before the lead is closed.

use factory_core::close::{
    BranchPull, Closed, Evidence, Kept, PullState, Standing, Ticket, base_branch, branch_standing,
    merged, ticket_branches, ticket_work,
};

const START: &str = "start";
const TIP: &str = "tip";

fn pull(state: PullState, base: &str, head: &str) -> BranchPull {
    BranchPull {
        state,
        base: base.to_owned(),
        head: head.to_owned(),
        fork: false,
    }
}

/// The verdict on a lead's branch cut from `main` at `start`, with `local` and `remote` its
/// tips, `pulls` its pull requests, and `holds` the (rev, commit) pairs where rev has commit.
fn verdict(
    local: Option<&str>,
    remote: Option<&str>,
    pulls: &[BranchPull],
    holds: &[(&str, &str)],
) -> Result<(), Kept> {
    verdict_from("main", local, remote, pulls, holds)
}

/// As [`verdict`], with the spawn's base named `base`.
fn verdict_from(
    base: &str,
    local: Option<&str>,
    remote: Option<&str>,
    pulls: &[BranchPull],
    holds: &[(&str, &str)],
) -> Result<(), Kept> {
    judge("factory/cart", base, local, remote, pulls, holds)
}

/// As [`verdict_from`], for the lead's branch named `branch`.
fn judge(
    branch: &str,
    base: &str,
    local: Option<&str>,
    remote: Option<&str>,
    pulls: &[BranchPull],
    holds: &[(&str, &str)],
) -> Result<(), Kept> {
    judge_with(branch, base, local, remote, pulls, &[], holds)
}

/// As [`judge`], with `tickets` the branches of the lead's tickets.
fn judge_with(
    branch: &str,
    base: &str,
    local: Option<&str>,
    remote: Option<&str>,
    pulls: &[BranchPull],
    tickets: &[Ticket],
    holds: &[(&str, &str)],
) -> Result<(), Kept> {
    merged(
        &Evidence {
            branch,
            base,
            start: START,
            local,
            remote,
            pulls,
            tickets,
            ticket_work: false,
        },
        |rev, commit| rev == commit || holds.contains(&(rev, commit)),
    )
}

#[test]
fn a_branch_a_merge_target_holds_is_merged() {
    for target in ["refs/heads/main", "refs/remotes/origin/main"] {
        for remote in [None, Some(TIP)] {
            assert_eq!(
                verdict(Some(TIP), remote, &[], &[(target, TIP)]),
                Ok(()),
                "{target} {remote:?}"
            );
        }
    }
}

#[test]
fn a_branch_whose_pull_request_into_the_base_merged_is_merged() {
    let squashed = [pull(PullState::Merged, "main", TIP)];
    assert_eq!(verdict(Some(TIP), Some(TIP), &squashed, &[]), Ok(()));
    // The branch trails the head that merged: all it has went in.
    let ahead = [pull(PullState::Merged, "main", "head")];
    assert_eq!(verdict(Some(TIP), None, &ahead, &[("head", TIP)]), Ok(()));
}

#[test]
fn an_open_pull_request_keeps_even_a_merged_branch() {
    let pulls = [
        pull(PullState::Merged, "main", TIP),
        pull(PullState::Open, "release", TIP),
    ];
    assert_eq!(
        verdict(Some(TIP), Some(TIP), &pulls, &[("refs/heads/main", TIP)]),
        Err(Kept::OpenPull)
    );
}

#[test]
fn a_branch_nothing_merged_holds_is_kept() {
    let elsewhere = pull(PullState::Merged, "release", TIP);
    let closed = pull(PullState::Closed, "main", TIP);
    let fork = BranchPull {
        fork: true,
        ..pull(PullState::Merged, "main", TIP)
    };
    let older = pull(PullState::Merged, "main", "older");
    for pulls in [
        vec![],
        vec![elsewhere],
        vec![closed],
        vec![fork],
        vec![older],
    ] {
        assert_eq!(
            verdict(Some(TIP), None, &pulls, &[]),
            Err(Kept::Unmerged),
            "{pulls:?}"
        );
    }
}

#[test]
fn commits_on_origin_beyond_what_merged_keep_the_branch() {
    let pulls = [pull(PullState::Merged, "main", TIP)];
    assert_eq!(
        verdict(Some(TIP), Some("more"), &pulls, &[]),
        Err(Kept::Unmerged)
    );
}

#[test]
fn a_branch_with_no_commit_of_its_own_is_kept() {
    assert_eq!(
        verdict(Some(START), None, &[], &[("refs/heads/main", START)]),
        Err(Kept::NoCommits)
    );
}

#[test]
fn a_branch_that_is_not_there_is_kept() {
    let pulls = [pull(PullState::Merged, "main", TIP)];
    assert_eq!(verdict(None, Some(TIP), &pulls, &[]), Err(Kept::NoBranch));
}

#[test]
fn the_base_is_read_as_the_branch_it_names() {
    for base in [
        "main",
        "origin/main",
        "refs/heads/main",
        "refs/remotes/origin/main",
    ] {
        assert_eq!(base_branch(base), "main", "{base}");
    }
    assert_eq!(base_branch("factory/pay"), "factory/pay");
}

#[test]
fn which_refs_count_as_the_base_follows_how_it_was_named() {
    let (here, there) = ("refs/heads/main", "refs/remotes/origin/main");
    // Each base, and whether a tip only the local ref, then only origin's, holds is merged.
    for (base, local_counts, origin_counts) in [
        ("main", true, true),
        // Named as the branch here: the branch here alone.
        ("refs/heads/main", true, false),
        ("origin/main", false, true),
        ("refs/remotes/origin/main", false, true),
    ] {
        for (target, counts) in [(here, local_counts), (there, origin_counts)] {
            let expected = if counts { Ok(()) } else { Err(Kept::Unmerged) };
            assert_eq!(
                verdict_from(base, Some(TIP), None, &[], &[(target, TIP)]),
                expected,
                "{base} held by {target}"
            );
        }
        // A pull request merged into the branch counts however the base was named.
        let merged = [pull(PullState::Merged, "main", TIP)];
        assert_eq!(
            verdict_from(base, Some(TIP), None, &merged, &[]),
            Ok(()),
            "{base}"
        );
    }
}

#[test]
fn a_kept_list_reads_back_as_what_it_lists() {
    for bits in 0..32 {
        let closed = Closed {
            workspace: bits & 1 != 0,
            worktree: bits & 2 != 0,
            branch: bits & 4 != 0,
            origin: bits & 8 != 0,
            tickets: bits & 16 != 0,
        };
        let list = closed.keep_list().unwrap_or_default();
        assert_eq!(Closed::parse(&list), closed, "{list}");
    }
}

#[test]
fn what_was_closed_is_listed_in_order_and_nothing_is_no_list() {
    assert_eq!(Closed::default().list(), None);
    let all = Closed {
        workspace: true,
        worktree: true,
        branch: true,
        origin: false,
        tickets: false,
    };
    assert_eq!(all.list().as_deref(), Some("workspace,worktree,branch"));
    let one = Closed {
        workspace: true,
        ..Closed::default()
    };
    assert_eq!(one.list().as_deref(), Some("workspace"));
}

#[test]
fn that_origin_dropped_the_branch_is_kept_but_never_listed_as_closed() {
    let dropped = Closed {
        origin: true,
        ..Closed::default()
    };
    assert_eq!(dropped.list(), None);
    assert_eq!(dropped.keep_list().as_deref(), Some("origin"));
    let more = Closed {
        workspace: true,
        origin: true,
        branch: true,
        ..Closed::default()
    };
    assert_eq!(more.list().as_deref(), Some("workspace,branch"));
    assert_eq!(more.keep_list().as_deref(), Some("workspace,origin,branch"));
}

#[test]
fn a_branch_is_gone_when_nothing_is_left_that_has_it_and_unknown_when_that_cannot_be_told() {
    // (here, origin already dropped it, origin has it) -> standing; none: could not be asked.
    let cases = [
        (Some(true), false, Some(false), Standing::Here),
        (Some(true), true, None, Standing::Here),
        (Some(false), false, Some(true), Standing::Here),
        // Someone made the branch again on origin since: it is there.
        (Some(false), true, Some(true), Standing::Here),
        (Some(false), false, Some(false), Standing::Gone),
        // Dropped on origin, as kept before the local ref went, and it cannot be asked now.
        (Some(false), true, None, Standing::Gone),
        (Some(false), true, Some(false), Standing::Gone),
        (Some(false), false, None, Standing::Unknown),
        // Not known to be gone here: not pending either.
        (None, false, Some(false), Standing::Here),
        (None, true, None, Standing::Here),
    ];
    for (here, dropped, on_origin, standing) in cases {
        assert_eq!(
            branch_standing(here, dropped, on_origin),
            standing,
            "{here:?} {dropped} {on_origin:?}"
        );
    }
}

#[test]
fn a_spec_branch_stays_until_its_pull_request_into_main_merged() {
    // Every commit is in main, as when its tickets went straight there: still kept.
    let in_main = [("refs/heads/main", TIP), ("refs/remotes/origin/main", TIP)];
    assert_eq!(
        judge("spec/12-cart", "main", Some(TIP), Some(TIP), &[], &in_main),
        Err(Kept::SpecUnmerged)
    );
    // Its pull request into another branch counts for nothing.
    let elsewhere = [pull(PullState::Merged, "spec/7-shop", TIP)];
    assert_eq!(
        judge(
            "spec/12-cart",
            "spec/7-shop",
            Some(TIP),
            Some(TIP),
            &elsewhere,
            &[]
        ),
        Err(Kept::SpecUnmerged)
    );
    // So is any branch under spec/, though it names no spec.
    assert_eq!(
        judge("spec/cart", "main", Some(TIP), Some(TIP), &[], &in_main),
        Err(Kept::SpecUnmerged)
    );
    let into_main = [pull(PullState::Merged, "main", TIP)];
    assert_eq!(
        judge(
            "spec/12-cart",
            "main",
            Some(TIP),
            Some(TIP),
            &into_main,
            &[]
        ),
        Ok(())
    );
}

#[test]
fn a_spec_branch_cut_from_another_spec_is_judged_against_main() {
    // Merged into the spec it was cut from, with its pull request into main merged since; but
    // main lacks what the branch has gone on to hold.
    let pulls = [pull(PullState::Merged, "main", "head")];
    let holds = [("refs/heads/spec/7-shop", TIP)];
    assert_eq!(
        judge(
            "spec/12-cart",
            "spec/7-shop",
            Some(TIP),
            None,
            &pulls,
            &holds
        ),
        Err(Kept::Unmerged)
    );
    assert_eq!(
        judge(
            "spec/12-cart",
            "spec/7-shop",
            Some(TIP),
            None,
            &pulls,
            &[("head", TIP)]
        ),
        Ok(())
    );
}

#[test]
fn only_spec_slash_number_dash_names_a_spec_branch() {
    use factory_core::lead::{spec_branch, spec_number, spec_of};
    assert_eq!(spec_branch(12, "cart"), "spec/12-cart");
    assert_eq!(spec_of("spec/12-cart"), Some(12));
    for other in [
        "factory/cart",
        "spec/cart",
        "spec/12",
        "spec/12-",
        "spec/012-cart",
        "specs/12-cart",
    ] {
        assert_eq!(spec_of(other), None, "{other}");
    }
    assert_eq!(spec_number("#12"), Some(12));
    assert_eq!(spec_number("12"), Some(12));
    for other in ["", "#", "#0", "#+12", "PeekaBus#12", "#12a"] {
        assert_eq!(spec_number(other), None, "{other}");
    }
}

/// The verdict on the lead `cart` cut from `main` with its branch at `local`, merged by
/// `main` there, and `tickets` its tickets' branches.
fn with_tickets(local: &str, tickets: &[Ticket], holds: &[(&str, &str)]) -> Result<(), Kept> {
    let mut held = vec![("refs/heads/main", local)];
    held.extend_from_slice(holds);
    judge_with(
        "factory/cart",
        "main",
        Some(local),
        None,
        &[],
        tickets,
        &held,
    )
}

fn ticket<'a>(branch: &'a str, local: Option<&'a str>, pulls: &'a [BranchPull]) -> Ticket<'a> {
    Ticket {
        branch,
        local,
        remote: local,
        pulls,
        taken: false,
    }
}

#[test]
fn an_open_pull_request_from_a_ticket_branch_keeps_a_merged_lead() {
    let open = [pull(PullState::Open, "main", "t1")];
    let tickets = [ticket("factory/t83", Some("t1"), &open)];

    assert_eq!(
        with_tickets(TIP, &tickets, &[]),
        Err(Kept::TicketPull("factory/t83".to_owned()))
    );
    assert_eq!(
        Kept::TicketPull("factory/t83".to_owned()).to_string(),
        "the pull request from factory/t83 is open"
    );
}

#[test]
fn a_merged_ticket_branch_is_the_leads_work_though_its_own_branch_has_none() {
    let squashed = [pull(PullState::Merged, "main", "t1")];
    let tickets = [ticket("factory/cart-t1", Some("t1"), &squashed)];

    assert_eq!(with_tickets(START, &tickets, &[]), Ok(()));
}

#[test]
fn a_ticket_branch_with_commits_nothing_merged_keeps_the_lead() {
    let tickets = [ticket("factory/cart-t1", Some("t1"), &[])];

    assert_eq!(
        with_tickets(TIP, &tickets, &[]),
        Err(Kept::TicketUnmerged("factory/cart-t1".to_owned()))
    );
    assert_eq!(
        Kept::TicketUnmerged("factory/cart-t1".to_owned()).to_string(),
        "factory/cart-t1, a branch of its tickets, has commits the base lacks"
    );
}

#[test]
fn a_ticket_branch_with_nothing_new_is_no_work_of_the_leads() {
    // Cut and never committed to: main has it, as it had the lead's start.
    let tickets = [ticket("factory/cart-t1", Some(START), &[])];

    assert_eq!(
        with_tickets(START, &tickets, &[("refs/heads/main", START)]),
        Err(Kept::NoCommits)
    );
}

#[test]
fn a_leads_tickets_are_on_the_branches_named_for_them_and_those_its_worktree_visited() {
    let named = ["factory/cart-t1".to_owned(), "factory/cart-t2".to_owned()];
    let visited = [
        "factory/cart".to_owned(),
        "factory/t83".to_owned(),
        "main".to_owned(),
        "release".to_owned(),
        "factory/cart-t1".to_owned(),
        "884e525d179d7984d4dae4609f2ee6d9aa06c538".to_owned(),
    ];

    assert_eq!(
        ticket_branches(
            "factory/cart",
            "origin/release",
            "factory/cart-",
            &named,
            &visited
        ),
        ["factory/cart-t1", "factory/cart-t2", "factory/t83"]
    );
}

#[test]
fn only_a_ticket_number_after_the_prefix_names_a_branch_for_the_leads_tickets() {
    // `cart-export` is another lead, with tickets of its own.
    let named = [
        "factory/cart-t12".to_owned(),
        "factory/cart-export".to_owned(),
        "factory/cart-export-t1".to_owned(),
        "factory/cart-t".to_owned(),
        "factory/cart-t1x".to_owned(),
    ];

    assert_eq!(
        ticket_branches("factory/cart", "main", "factory/cart-", &named, &[]),
        ["factory/cart-t12"]
    );
}

#[test]
fn a_ticket_branch_another_worktree_holds_keeps_the_lead_only_by_an_open_pull_request() {
    let open = [pull(PullState::Open, "main", "t1")];
    let taken = |pulls| Ticket {
        taken: true,
        ..ticket("factory/cart-t1", Some("t1"), pulls)
    };

    assert_eq!(
        with_tickets(TIP, &[taken(&open)], &[]),
        Err(Kept::TicketPull("factory/cart-t1".to_owned()))
    );
    // Unmerged, it is the other worktree's to settle.
    assert_eq!(with_tickets(TIP, &[taken(&[])], &[]), Ok(()));
    // Merged, it is no work of this lead's either.
    let merged = [pull(PullState::Merged, "main", "t1")];
    assert_eq!(
        with_tickets(START, &[taken(&merged)], &[]),
        Err(Kept::NoCommits)
    );
}

#[test]
fn a_ticket_branch_gone_everywhere_is_the_leads_work_by_its_merged_pull_request() {
    let merged = [pull(PullState::Merged, "main", "t1")];
    let gone = Ticket {
        remote: None,
        ..ticket("factory/t83", None, &merged)
    };

    assert_eq!(with_tickets(START, &[gone], &[]), Ok(()));
    let never = Ticket {
        remote: None,
        ..ticket("factory/t83", None, &[])
    };
    assert_eq!(with_tickets(START, &[never], &[]), Err(Kept::NoCommits));
}

#[test]
fn that_ticket_work_was_judged_is_kept_but_never_listed_as_closed() {
    let judged = Closed {
        worktree: true,
        tickets: true,
        ..Closed::default()
    };
    assert_eq!(judged.list().as_deref(), Some("worktree"));
    assert_eq!(judged.keep_list().as_deref(), Some("worktree,tickets"));
}

#[test]
fn ticket_work_an_earlier_close_judged_counts_though_no_ticket_is_left() {
    let evidence = |ticket_work| Evidence {
        branch: "factory/cart",
        base: "main",
        start: START,
        local: Some(START),
        remote: None,
        pulls: &[],
        tickets: &[],
        ticket_work,
    };
    let holds = |rev: &str, commit: &str| rev == "refs/heads/main" && commit == START;
    assert_eq!(merged(&evidence(false), holds), Err(Kept::NoCommits));
    assert_eq!(merged(&evidence(true), holds), Ok(()));
}

#[test]
fn a_landed_ticket_with_nothing_past_the_start_is_no_ticket_work() {
    let at_start = [Ticket {
        branch: "factory/cart-t1",
        local: Some(START),
        remote: None,
        pulls: &[],
        taken: false,
    }];
    let with_work = [Ticket {
        local: Some(TIP),
        ..at_start[0]
    }];
    let evidence = |tickets| Evidence {
        branch: "factory/cart",
        base: "main",
        start: START,
        local: Some(START),
        remote: None,
        pulls: &[],
        tickets,
        ticket_work: false,
    };
    let holds = |rev: &str, commit: &str| {
        rev == commit || (rev == "refs/heads/main" && [START, TIP].contains(&commit))
    };
    assert!(!ticket_work(&evidence(&at_start), &holds));
    assert!(ticket_work(&evidence(&with_work), &holds));
}
