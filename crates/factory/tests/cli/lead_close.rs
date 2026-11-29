//! A finished lead whose branch is merged closes itself: its workspace, worktree and branch go.
//! Against a fake herdr and gh, and a real git repo with a bare repo as its `origin`.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use serde_json::{Value, json};

use crate::support::herdr::FakeHerdr;
use crate::support::world::poll_until;
use crate::support::{Sandbox, stop_daemon};

const BRANCH: &str = "factory/cart";

/// A working lead `cart`, spawned from a repo whose `origin` has its `main`.
struct World {
    sandbox: Sandbox,
    herdr: FakeHerdr,
    repo: PathBuf,
    origin: PathBuf,
    worktree: PathBuf,
}

// cfg(test), as the harness is, so clippy lets it unwrap.
#[cfg(test)]
impl World {
    fn new() -> World {
        let sandbox = Sandbox::new();
        let herdr = FakeHerdr::start(&sandbox);
        herdr.real_worktrees(&sandbox);
        let repo = sandbox.repo();
        let origin = sandbox.path("origin.git");
        fs::create_dir(&origin).expect("create origin");
        sandbox.git(&origin, &["init", "-q", "--bare", "-b", "main"]);
        sandbox.git(
            &repo,
            &["remote", "add", "origin", &origin.display().to_string()],
        );
        sandbox.git(&repo, &["push", "-q", "origin", "main"]);
        let world = World {
            worktree: sandbox.path("worktrees/repo/cart"),
            sandbox,
            herdr,
            repo,
            origin,
        };
        world.pulls(&[]);
        let out = world
            .sandbox
            .factory_in(&world.repo, &["lead", "spawn", "cart", "#12"]);
        assert_eq!(out.code, 0, "{out:?}");
        world.herdr.await_watch("w1:p1");
        world
    }

    /// Commits `file` in the lead's worktree and pushes the branch; the new commit.
    fn work(&self, file: &str) -> String {
        let sha = self.commit(file);
        self.sandbox
            .git(&self.worktree, &["push", "-q", "origin", BRANCH]);
        sha
    }

    /// Commits `file` in the lead's worktree without pushing it; the new commit.
    fn commit(&self, file: &str) -> String {
        fs::write(self.worktree.join(file), "work\n").expect("write the lead's work");
        self.sandbox.git(&self.worktree, &["add", file]);
        self.sandbox
            .git(&self.worktree, &["commit", "-q", "-m", "feat: work"]);
        self.sandbox
            .git(&self.worktree, &["rev-parse", "HEAD"])
            .trim()
            .to_owned()
    }

    /// Merges the lead's branch into `origin`'s main with a merge commit, as GitHub would,
    /// leaving the local main where it was.
    fn merge_on_origin(&self) {
        let git = |args: &[&str]| self.sandbox.git(&self.repo, args);
        git(&["checkout", "-q", "-b", "merging", "main"]);
        git(&["merge", "-q", "--no-ff", "-m", "merge: cart", BRANCH]);
        git(&["push", "-q", "origin", "merging:main"]);
        git(&["checkout", "-q", "work"]);
        git(&["branch", "-q", "-D", "merging"]);
    }

    /// What `gh pr list` answers, as (state, base, head).
    fn pulls(&self, pulls: &[(&str, &str, &str)]) {
        let listed: Vec<Value> = pulls
            .iter()
            .map(|(state, base, head)| {
                json!({"state": state, "baseRefName": base, "headRefOid": head,
                    "isCrossRepository": false})
            })
            .collect();
        let path = self.sandbox.path("pulls.json");
        fs::write(&path, Value::Array(listed).to_string()).expect("write the pulls");
        self.sandbox
            .fake("gh", &format!("cat '{}'", path.display()));
    }

    fn report(&self) -> PathBuf {
        self.sandbox.path("state/factory/leads/repo/cart.md")
    }

    /// Writes the report and ends the lead's turn; its `lead-end`.
    fn finish(&self) -> Value {
        fs::write(self.report(), "done\n").expect("write the report");
        self.herdr.status("w1:p1", "idle");
        self.end()
    }

    /// The lead's one `lead-end`, once it lands.
    fn end(&self) -> Value {
        let ends = || -> Vec<Value> {
            self.sandbox
                .ledger_lines()
                .iter()
                .map(|line| serde_json::from_str::<Value>(line).expect("a ledger line is JSON"))
                .filter(|event| event["type"] == "lead-end")
                .collect()
        };
        assert!(
            poll_until(|| !ends().is_empty()),
            "no lead-end in {:?}",
            self.sandbox.ledger_lines()
        );
        let ends = ends();
        assert_eq!(ends.len(), 1, "{ends:?}");
        ends[0].clone()
    }

    fn local_branch(&self) -> bool {
        !self
            .sandbox
            .git(&self.repo, &["branch", "--list", BRANCH])
            .is_empty()
    }

    fn origin_branch(&self) -> bool {
        !self
            .sandbox
            .git(&self.origin, &["branch", "--list", BRANCH])
            .is_empty()
    }

    /// Asserts the lead ended with nothing closed.
    fn assert_all_kept(&self, end: &Value) {
        assert_eq!(end.get("closed"), None, "{end}");
        assert_eq!(self.herdr.workspace_ids(), ["w1"]);
        assert!(self.worktree.is_dir(), "the worktree is gone");
        assert!(self.local_branch(), "the local branch is gone");
    }
}

#[test]
fn a_finished_lead_whose_pull_request_merged_closes_itself() {
    let world = World::new();
    let head = world.work("b.txt");
    // Squash-merged: git alone cannot tell.
    world.pulls(&[("MERGED", "main", &head)]);

    let end = world.finish();

    assert_eq!(end["outcome"], "finished");
    assert_eq!(end["closed"], "workspace,worktree,branch", "{end}");
    assert_eq!(world.herdr.workspace_ids(), Vec::<String>::new());
    assert!(!world.worktree.exists(), "the worktree is still there");
    assert!(!world.local_branch(), "the local branch is still there");
    assert!(!world.origin_branch(), "origin still has the branch");
    assert_eq!(
        fs::read_to_string(world.report()).expect("the report stays"),
        "done\n"
    );
}

#[test]
fn a_branch_merged_into_origins_base_closes_its_lead_without_a_pull_request() {
    let world = World::new();
    world.work("b.txt");
    // Only `origin` has the merge: the daemon must fetch to see it.
    world.merge_on_origin();

    let end = world.finish();

    assert_eq!(end["closed"], "workspace,worktree,branch", "{end}");
    assert!(!world.worktree.exists(), "the worktree is still there");
    assert!(!world.local_branch(), "the local branch is still there");
    assert!(!world.origin_branch(), "origin still has the branch");
}

#[test]
fn a_repo_without_an_origin_closes_a_lead_merged_into_its_local_base() {
    let world = World::new();
    world.commit("b.txt");
    world
        .sandbox
        .git(&world.repo, &["remote", "remove", "origin"]);
    world.sandbox.git(&world.repo, &["checkout", "-q", "main"]);
    world.sandbox.git(
        &world.repo,
        &["merge", "-q", "--no-ff", "-m", "merge: cart", BRANCH],
    );

    let end = world.finish();

    assert_eq!(end["closed"], "workspace,worktree,branch", "{end}");
    assert!(!world.local_branch(), "the local branch is still there");
    assert_eq!(world.sandbox.calls("gh"), Vec::<Vec<String>>::new());
}

#[test]
fn a_branch_origin_has_already_deleted_still_closes() {
    let world = World::new();
    let head = world.work("b.txt");
    world.pulls(&[("MERGED", "main", &head)]);
    world
        .sandbox
        .git(&world.origin, &["branch", "-q", "-D", BRANCH]);

    let end = world.finish();

    assert_eq!(end["closed"], "workspace,worktree,branch", "{end}");
    assert!(!world.local_branch(), "the local branch is still there");
}

#[test]
fn the_pull_requests_asked_for_are_the_ones_from_the_leads_branch() {
    let world = World::new();
    let head = world.work("b.txt");
    world.pulls(&[("MERGED", "main", &head)]);

    world.finish();

    let asked = [
        "pr",
        "list",
        "--head",
        BRANCH,
        "--state",
        "all",
        "--limit",
        "100",
        "--json",
        "state,baseRefName,headRefOid,isCrossRepository",
    ];
    assert_eq!(world.sandbox.calls("gh"), [asked]);
}

#[test]
fn a_lead_whose_pull_request_is_open_keeps_everything() {
    let world = World::new();
    let head = world.work("b.txt");
    // git alone would call it merged: the open pull request is what keeps it.
    world.merge_on_origin();
    world.pulls(&[("OPEN", "release", &head)]);

    let end = world.finish();

    assert_eq!(end["outcome"], "finished");
    world.assert_all_kept(&end);
    assert!(world.origin_branch(), "origin lost the branch");
}

#[test]
fn a_lead_whose_branch_is_unmerged_keeps_everything() {
    let world = World::new();
    world.work("b.txt");

    let end = world.finish();

    world.assert_all_kept(&end);
    assert!(world.origin_branch(), "origin lost the branch");
}

#[test]
fn a_lead_that_committed_after_its_merge_keeps_everything() {
    let world = World::new();
    let head = world.work("b.txt");
    world.pulls(&[("MERGED", "main", &head)]);
    world.commit("c.txt");

    let end = world.finish();

    world.assert_all_kept(&end);
}

#[test]
fn commits_pushed_to_origin_after_the_merge_keep_everything() {
    let world = World::new();
    let head = world.work("b.txt");
    world.pulls(&[("MERGED", "main", &head)]);
    world.work("c.txt");
    // The lead's own branch is back where it merged; `origin`'s is not.
    world
        .sandbox
        .git(&world.worktree, &["reset", "-q", "--hard", &head]);

    let end = world.finish();

    world.assert_all_kept(&end);
    assert!(world.origin_branch(), "origin lost the branch");
}

#[test]
fn a_lead_with_no_commit_of_its_own_keeps_everything() {
    let world = World::new();

    let end = world.finish();

    world.assert_all_kept(&end);
}

#[test]
fn a_lead_whose_pull_requests_cannot_be_listed_keeps_everything() {
    let world = World::new();
    world.work("b.txt");
    world.merge_on_origin();
    world.sandbox.fake("gh", "echo 'gh: HTTP 502' >&2\nexit 1");

    let end = world.finish();

    world.assert_all_kept(&end);
    assert!(world.origin_branch(), "origin lost the branch");
}

#[test]
fn a_dead_lead_keeps_everything_though_its_branch_merged() {
    let world = World::new();
    let head = world.work("b.txt");
    world.pulls(&[("MERGED", "main", &head)]);

    world.herdr.close("w1:p1");
    let end = world.end();

    assert_eq!(end["outcome"], "dead");
    world.assert_all_kept(&end);
}

#[test]
fn close_merged_false_keeps_everything() {
    let world = World::new();
    let head = world.work("b.txt");
    world.pulls(&[("MERGED", "main", &head)]);
    let config = world.sandbox.path("config/factory");
    fs::create_dir_all(&config).expect("create the factory config dir");
    fs::write(config.join("config.toml"), "[lead]\nclose_merged = false\n")
        .expect("write the factory config");

    let end = world.finish();

    world.assert_all_kept(&end);
    assert!(world.origin_branch(), "origin lost the branch");
}

#[test]
fn uncommitted_tracked_changes_keep_the_worktree_and_its_branch() {
    let world = World::new();
    let head = world.work("b.txt");
    world.pulls(&[("MERGED", "main", &head)]);
    fs::write(world.worktree.join("b.txt"), "more\n").expect("change a tracked file");

    let end = world.finish();

    assert_eq!(end["closed"], "workspace", "{end}");
    assert_eq!(world.herdr.workspace_ids(), Vec::<String>::new());
    assert_eq!(
        fs::read_to_string(world.worktree.join("b.txt")).expect("the change stays"),
        "more\n"
    );
    assert!(world.local_branch(), "the local branch is gone");
    assert!(world.origin_branch(), "origin lost the branch");
}

#[test]
fn untracked_files_do_not_keep_the_worktree() {
    let world = World::new();
    let head = world.work("b.txt");
    world.pulls(&[("MERGED", "main", &head)]);
    fs::write(world.worktree.join("scratch.txt"), "notes\n").expect("write an untracked file");

    let end = world.finish();

    assert_eq!(end["closed"], "workspace,worktree,branch", "{end}");
    assert!(!world.worktree.exists(), "the worktree is still there");
}

#[test]
fn a_worktree_moved_off_the_leads_branch_is_kept() {
    let world = World::new();
    let head = world.work("b.txt");
    world.pulls(&[("MERGED", "main", &head)]);
    world
        .sandbox
        .git(&world.worktree, &["checkout", "-q", "-b", "aside"]);

    let end = world.finish();

    assert_eq!(end["closed"], "workspace", "{end}");
    assert!(world.worktree.is_dir(), "the worktree is gone");
    assert!(world.local_branch(), "the local branch is gone");
}

#[test]
fn a_branch_origin_refuses_to_delete_stays_here_too() {
    let world = World::new();
    let head = world.work("b.txt");
    world.pulls(&[("MERGED", "main", &head)]);
    let hook = world.origin.join("hooks/pre-receive");
    fs::create_dir_all(world.origin.join("hooks")).expect("create the hooks dir");
    fs::write(&hook, "#!/bin/sh\nexit 1\n").expect("write the hook");
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).expect("make it executable");

    let end = world.finish();

    assert_eq!(end["closed"], "workspace,worktree", "{end}");
    assert!(world.local_branch(), "the local branch is gone");
    assert!(world.origin_branch(), "origin lost the branch");
}

#[test]
fn another_agent_working_in_the_workspace_keeps_everything() {
    let world = World::new();
    let head = world.work("b.txt");
    world.pulls(&[("MERGED", "main", &head)]);
    world.herdr.agent(None, "w1:p2", "working");

    let end = world.finish();

    world.assert_all_kept(&end);
}

#[test]
fn a_workspace_closed_by_hand_leaves_the_rest_to_be_closed() {
    let world = World::new();
    let head = world.work("b.txt");
    world.pulls(&[("MERGED", "main", &head)]);
    fs::write(world.report(), "done\n").expect("write the report");
    world.herdr.drop_workspace("w1");

    let end = world.end();

    assert_eq!(end["outcome"], "finished");
    assert_eq!(end["closed"], "worktree,branch", "{end}");
}

#[test]
fn a_restarted_daemon_closes_a_lead_that_finished_while_it_was_down() {
    let world = World::new();
    let head = world.work("b.txt");
    world.pulls(&[("MERGED", "main", &head)]);
    stop_daemon(&world.sandbox);
    fs::write(world.report(), "done\n").expect("write the report");
    world.herdr.status("w1:p1", "idle");

    let listed = world.sandbox.factory(&["lead", "list"]);
    assert_eq!(listed.code, 0, "{listed:?}");
    let end = world.end();

    assert_eq!(end["closed"], "workspace,worktree,branch", "{end}");
    assert!(!world.worktree.exists(), "the worktree is still there");
}
