//! What a finished lead's branch must show before the lead is closed.

use factory_core::close::{BranchPull, Closed, Evidence, Kept, PullState, base_branch, merged};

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
    merged(
        &Evidence {
            base: "main",
            start: START,
            local,
            remote,
            pulls,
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
fn what_was_closed_is_listed_in_order_and_nothing_is_no_list() {
    assert_eq!(Closed::default().list(), None);
    let all = Closed {
        workspace: true,
        worktree: true,
        branch: true,
    };
    assert_eq!(all.list().as_deref(), Some("workspace,worktree,branch"));
    let one = Closed {
        workspace: true,
        ..Closed::default()
    };
    assert_eq!(one.list().as_deref(), Some("workspace"));
}
