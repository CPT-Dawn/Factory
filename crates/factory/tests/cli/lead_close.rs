//! A finished lead whose branch is merged closes itself: its workspace, worktree and branch go.
//! Against a fake herdr and gh, and a real git repo with a bare repo as its `origin`; the daemon
//! reaches that git through a fake that records each call and lets a test interfere with it.

use std::fs;
use std::path::PathBuf;

use rustix::process::Signal;
use serde_json::{Value, json};

use crate::support::herdr::FakeHerdr;
use crate::support::world::poll_until;
use crate::support::{
    COMMITTER, Sandbox, daemon_gone, kill_group, run, seed, stop_daemon, write_executable,
};

const BRANCH: &str = "factory/cart";

/// A pull request as `gh pr list` answers it: (state, base, head).
type Pull<'a> = (&'a str, &'a str, &'a str);

/// A removal at which a test kills the daemon: herdr closing the workspace, or a git call, named
/// by its first two arguments.
#[derive(Clone, Copy, Debug)]
enum At {
    Close,
    Git(&'static str),
    /// Dropping the note of a branch of the lead's tickets.
    DropNote,
}

const WORKTREE_REMOVE: At = At::Git("worktree remove");
const PUSH: At = At::Git("push --quiet");
const UPDATE_REF: At = At::Git("update-ref --stdin");

/// The start of a shell `case` that picks out a git call dropping a note of a ticket's branch.
const DROPS_NOTE: &str = "case \"$1 $2 $3\" in 'update-ref -d refs/factory/tickets/'*)";

/// The start of a shell `case` that picks out a git call letting go of the tip kept of the
/// deleted ticket branch `factory/cart-t1`.
const DROPS_TICKET_TIP: &str =
    "case \"$1 $2 $3\" in 'update-ref -d refs/factory/deleted/factory/cart-t1')";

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
        World::spawned(&[])
    }

    /// As [`World::new`], with `more` arguments to the spawn after its spec: its base, if any.
    /// The lead runs `implement`, on `factory/cart`.
    fn spawned(more: &[&str]) -> World {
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
        world.git_does("");
        let base = more.first().copied().unwrap_or("main");
        let spawn = ["lead", "spawn", "cart", "#12", base, "implement"];
        let out = world.sandbox.factory_in(&world.repo, &spawn);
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

    /// What `gh pr list --head <branch>` answers for each branch named, as (state, base, head);
    /// none for any other branch.
    fn pulls_of(&self, branches: &[(&str, &[Pull])]) {
        let mut script = String::from("case \"$4\" in\n");
        for (n, (branch, pulls)) in branches.iter().enumerate() {
            let listed: Vec<Value> = pulls
                .iter()
                .map(|(state, base, head)| {
                    json!({"state": state, "baseRefName": base, "headRefOid": head,
                        "isCrossRepository": false})
                })
                .collect();
            let path = self.sandbox.path(format!("pulls-{n}.json"));
            fs::write(&path, Value::Array(listed).to_string()).expect("write the pulls");
            script.push_str(&format!("  '{branch}') cat '{}' ;;\n", path.display()));
        }
        script.push_str("  *) echo '[]' ;;\nesac");
        self.sandbox.fake("gh", &script);
    }

    /// Commits `file` on a new branch `name` cut from main, in the repo's own checkout, and
    /// pushes it; the new commit.
    fn ticket(&self, name: &str, file: &str) -> String {
        let git = |args: &[&str]| self.sandbox.git(&self.repo, args);
        git(&["checkout", "-q", "-b", name, "main"]);
        fs::write(self.repo.join(file), "ticket\n").expect("write the ticket's work");
        git(&["add", file]);
        git(&["commit", "-q", "-m", "feat: ticket"]);
        git(&["push", "-q", "origin", name]);
        let sha = git(&["rev-parse", "HEAD"]).trim().to_owned();
        git(&["checkout", "-q", "work"]);
        sha
    }

    /// Whether `name` is a branch here, and on `origin`.
    fn has_branch(&self, name: &str) -> (bool, bool) {
        let listed = |dir: &PathBuf| {
            !self
                .sandbox
                .git(dir, &["branch", "--list", name])
                .is_empty()
        };
        (listed(&self.repo), listed(&self.origin))
    }

    /// Scripts the git on the daemon's PATH: `first` runs once a call is recorded, with its
    /// arguments in `$@`, and the call then goes on to the real git, unless `first` exits.
    fn git_does(&self, first: &str) {
        self.sandbox
            .fake("git", &format!("{first}\nexec /usr/bin/git \"$@\""));
    }

    /// The daemon's git calls that remove something, oldest first. The test's own start with
    /// `-c`, so none of them is among these.
    fn removals(&self) -> Vec<Vec<String>> {
        let removes = |call: &Vec<String>| {
            let said: Vec<&str> = call.iter().map(String::as_str).collect();
            matches!(
                said.as_slice(),
                ["clean" | "push", ..]
                    | ["worktree", "remove", ..]
                    | ["branch", .., "-D", _]
                    | ["update-ref", "-d" | "--stdin", ..]
                    | ["config", "--remove-section", ..]
            )
        };
        self.sandbox
            .calls("git")
            .into_iter()
            .filter(removes)
            .collect()
    }

    /// Writes `[lead] close_merged = false` to the config.
    fn switch_closing_off(&self) {
        self.lead_config("close_merged = false");
    }

    /// Writes the config's `[lead]` table, `lines` its body.
    fn lead_config(&self, lines: &str) {
        let config = self.sandbox.path("config/factory");
        fs::create_dir_all(&config).expect("create the factory config dir");
        fs::write(config.join("config.toml"), format!("[lead]\n{lines}\n"))
            .expect("write the factory config");
    }

    /// A lead `cart` whose work is pushed and whose pull request merged.
    fn merged() -> World {
        let world = World::new();
        let head = world.work("b.txt");
        world.pulls(&[("MERGED", "main", &head)]);
        world
    }

    /// Finishes the lead and kills the daemon with SIGKILL as it asks for the removal `at`:
    /// after that is made if `made`, and with it never made if not. Returns once the daemon is
    /// gone; later calls go through as usual.
    fn finish_and_kill(&self, at: At, made: bool) {
        self.finish_and_kill_after(at, made, "");
    }

    /// As [`World::finish_and_kill`], with `before` run first at a git call that kills it.
    fn finish_and_kill_after(&self, at: At, made: bool, before: &str) {
        let pid = self.sandbox.path("run/factory/daemon.pid");
        let killed = self.sandbox.path("killed");
        match at {
            At::Close => {
                let (pid, killed) = (pid.clone(), killed.clone());
                self.herdr.cut_off_close(made, move || {
                    let daemon = fs::read_to_string(&pid).expect("a daemon runs");
                    fs::write(&killed, &daemon).expect("note the daemon killed");
                    kill_group(daemon.trim().parse().expect("a pid"), Signal::KILL);
                });
            }
            At::Git(_) | At::DropNote => {
                let first = if made { "/usr/bin/git \"$@\"\n" } else { "" };
                let call = match at {
                    At::Git(call) => format!("[ \"$1 $2\" = '{call}' ]"),
                    _ => format!("{DROPS_NOTE} true;; *) false;; esac"),
                };
                self.git_does(&format!(
                    "if {call} && [ ! -e '{killed}' ]; then\n\
                     {before}\n{first}cp '{pid}' '{killed}'\nkill -9 \"$(cat '{pid}')\"\nexit 1\nfi",
                    pid = pid.display(),
                    killed = killed.display(),
                ));
            }
        }
        fs::write(self.report(), "done\n").expect("write the report");
        self.herdr.status("w1:p1", "idle");
        let gone = || {
            fs::read_to_string(&killed)
                .ok()
                .and_then(|pid| pid.trim().parse().ok())
                .is_some_and(daemon_gone)
        };
        assert!(poll_until(gone), "the daemon was not killed at {at:?}");
    }

    /// Starts the next daemon; the `lead-end` it writes.
    fn restart_and_end(&self) -> Value {
        let listed = self.sandbox.factory(&["lead", "list"]);
        assert_eq!(listed.code, 0, "{listed:?}");
        self.end()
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
        // Read from the ledger: a public output factory-stats reads, which no command prints.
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

    /// Whether git lists the lead's worktree: asked of git, as a person would.
    fn worktree_there(&self) -> bool {
        let listed = self
            .sandbox
            .git(&self.repo, &["worktree", "list", "--porcelain"]);
        // git names a worktree with symlinks resolved, though its folder may be gone.
        let parent =
            fs::canonicalize(self.worktree.parent().expect("a parent")).expect("the parent");
        let here = parent.join(self.worktree.file_name().expect("a name"));
        let here = format!("worktree {}", here.display());
        listed.lines().any(|line| line == here)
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

    /// A lead whose daemon was killed with its branch gone from `origin` and its worktree gone
    /// before `origin` was kept to have dropped it, whose branch is then deleted by hand, with
    /// closing off and `origin` out of reach: a restarted daemon's end of it is `pending=branch`.
    fn pending() -> (World, Value) {
        let world = World::merged();
        world.finish_and_kill(PUSH, true);
        world
            .sandbox
            .git(&world.repo, &["branch", "-q", "-D", BRANCH]);
        world.switch_closing_off();
        world.take_origin_away();
        let end = world.restart_and_end();
        (world, end)
    }

    fn take_origin_away(&self) {
        fs::rename(&self.origin, self.sandbox.path("away.git")).expect("take origin away");
    }

    fn bring_origin_back(&self) {
        fs::rename(self.sandbox.path("away.git"), &self.origin).expect("bring origin back");
    }

    /// The ledger's `lead-settled` events: what a later daemon found of a branch pending.
    fn settled(&self) -> Vec<Value> {
        self.sandbox
            .ledger_lines()
            .iter()
            .map(|line| serde_json::from_str::<Value>(line).expect("a ledger line is JSON"))
            .filter(|event| event["type"] == "lead-settled")
            .collect()
    }

    /// Stops the daemon and starts the next, which asks `origin` again.
    fn restart(&self) {
        stop_daemon(&self.sandbox);
        let listed = self.sandbox.factory(&["lead", "list"]);
        assert_eq!(listed.code, 0, "{listed:?}");
    }

    /// As [`World::restart`], and returns once the new daemon's first look at the pending
    /// branches is over: the line its log has of it.
    fn restart_and_look(&self) -> String {
        self.restart();
        let log = self.sandbox.path("run/factory/daemon.log");
        let looked = || {
            fs::read_to_string(&log)
                .unwrap_or_default()
                .lines()
                .find(|line| line.starts_with("factory: asked after the pending branches: "))
                .map(str::to_owned)
        };
        assert!(
            poll_until(|| looked().is_some()),
            "the daemon never looked: {:?}",
            fs::read_to_string(&log)
        );
        looked().unwrap_or_default()
    }

    /// Asserts the lead ended with nothing closed.
    fn assert_all_kept(&self, end: &Value) {
        assert_eq!(end.get("closed"), None, "{end}");
        assert_eq!(self.herdr.listed_workspace_ids(), ["w1"]);
        assert!(self.worktree_there(), "the worktree is gone");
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
    assert_eq!(world.herdr.listed_workspace_ids(), Vec::<String>::new());
    assert!(!world.worktree_there(), "the worktree is still there");
    assert!(!world.local_branch(), "the local branch is still there");
    assert!(!world.origin_branch(), "origin still has the branch");
    assert_eq!(
        fs::read_to_string(world.report()).expect("the report stays"),
        "done\n"
    );
}

#[test]
fn a_close_leaves_the_transcript_and_the_stats_as_they_were() {
    let world = World::merged();
    // Claude keeps the lead's transcript under its projects folder, named for the worktree.
    let projects = world.sandbox.path("home/.claude/projects");
    let folder = world
        .worktree
        .display()
        .to_string()
        .replace(['/', '.'], "-");
    let transcript = projects.join(folder).join("session.jsonl");
    fs::create_dir_all(transcript.parent().expect("a folder")).expect("create the projects folder");
    fs::write(&transcript, "{\"type\":\"user\"}\n").expect("write the transcript");
    let before = world.sandbox.ledger_lines();

    let end = world.finish();

    assert_eq!(end["closed"], "workspace,worktree,branch", "{end}");
    assert_eq!(
        fs::read_to_string(&transcript).expect("the transcript stays"),
        "{\"type\":\"user\"}\n"
    );
    let after = world.sandbox.ledger_lines();
    assert_eq!(
        after[..before.len()],
        before[..],
        "the ledger was rewritten"
    );
    assert_eq!(
        fs::read_to_string(world.report()).expect("the report stays"),
        "done\n"
    );
}

#[test]
fn each_removal_is_one_git_refuses_once_what_was_judged_has_changed() {
    let world = World::new();
    let head = world.work("b.txt");
    world.pulls(&[("MERGED", "main", &head)]);
    let upstream = format!("branch.{BRANCH}.remote");
    world
        .sandbox
        .git(&world.repo, &["config", &upstream, "origin"]);

    world.finish();

    let name = format!("refs/heads/{BRANCH}");
    let worktree = world.worktree.display().to_string();
    let lease = format!("--force-with-lease={name}:{head}");
    let gone = format!(":{name}");
    let section = format!("branch.{BRANCH}");
    let kept = format!("refs/factory/deleted/{BRANCH}");
    assert_eq!(
        world.removals(),
        [
            vec!["worktree", "remove", &worktree],
            vec!["push", "--quiet", &lease, "origin", &gone],
            vec!["update-ref", "--stdin"],
            vec!["update-ref", "-d", &kept, &head],
            vec!["config", "--remove-section", &section],
        ]
    );
    let mut ask = world
        .sandbox
        .command("git", &["config", "--get-regexp", "^branch[.]factory/"]);
    ask.current_dir(&world.repo);
    let asked = run(ask);
    // 1: no key matches.
    assert_eq!((asked.code, asked.stdout.as_str()), (1, ""), "{asked:?}");
}

#[test]
fn a_branch_that_moves_while_origins_is_deleted_stays_here() {
    let world = World::new();
    let head = world.work("b.txt");
    world.pulls(&[("MERGED", "main", &head)]);
    world.git_does(&format!(
        "if [ \"$1\" = push ]; then\n\
         late=$(/usr/bin/git {committer} commit-tree -p refs/heads/{BRANCH} -m late \
         'refs/heads/{BRANCH}^{{tree}}')\n\
         /usr/bin/git update-ref refs/heads/{BRANCH} \"$late\"\nfi",
        committer = COMMITTER.join(" "),
    ));

    let end = world.finish();

    assert_eq!(end["closed"], "workspace,worktree", "{end}");
    let tip = world
        .sandbox
        .git(&world.repo, &["log", "-1", "--format=%s", BRANCH]);
    assert_eq!(tip.trim(), "late");
}

#[test]
fn a_branch_checked_out_while_origins_is_deleted_stays_here() {
    let world = World::new();
    let head = world.work("b.txt");
    world.pulls(&[("MERGED", "main", &head)]);
    let other = world.sandbox.path("other");
    world.git_does(&format!(
        "if [ \"$1\" = push ]; then\n\
         /usr/bin/git worktree add --quiet '{}' {BRANCH}\nfi",
        other.display()
    ));

    let end = world.finish();

    assert_eq!(end["closed"], "workspace,worktree", "{end}");
    assert!(world.local_branch(), "the local branch is gone");
}

#[test]
fn a_branch_checked_out_as_its_ref_is_deleted_here_stays() {
    let world = World::merged();
    let tip = world
        .sandbox
        .git(&world.repo, &["rev-parse", BRANCH])
        .trim()
        .to_owned();
    // Checked out after the last listing of the worktrees, just before the ref goes.
    let other = world.sandbox.path("other");
    world.git_does(&format!(
        "if [ \"$1 $2\" = 'update-ref --stdin' ] && [ ! -e '{other}' ]; then\n\
         /usr/bin/git worktree add --quiet '{other}' {BRANCH}\nfi",
        other = other.display()
    ));

    let end = world.finish();

    assert_eq!(end["closed"], "workspace,worktree", "{end}");
    assert!(world.local_branch(), "the local branch is gone");
    let now = world.sandbox.git(&world.repo, &["rev-parse", BRANCH]);
    assert_eq!(now.trim(), tip);
    let status = world.sandbox.git(&other, &["status", "--porcelain"]);
    assert_eq!(
        status, "",
        "the worktree that checked it out lost its branch"
    );
}

#[test]
fn a_branch_checked_out_as_a_killed_daemon_deletes_its_ref_stays() {
    let world = World::merged();
    let other = world.sandbox.path("other");
    let checkout = format!(
        "/usr/bin/git worktree add --quiet '{}' {BRANCH}",
        other.display()
    );
    // The daemon is killed once git has its answer, whatever it was told.
    world.finish_and_kill_after(UPDATE_REF, true, &checkout);
    world.switch_closing_off();

    let end = world.restart_and_end();

    assert_eq!(end["closed"], "workspace,worktree", "{end}");
    assert!(world.local_branch(), "the local branch is gone");
    let status = world.sandbox.git(&other, &["status", "--porcelain"]);
    assert_eq!(
        status, "",
        "the worktree that checked it out lost its branch"
    );
}

#[test]
fn a_branch_checked_out_after_its_deletion_is_committed_comes_back_though_the_daemon_is_killed() {
    let world = World::merged();
    let tip = world
        .sandbox
        .git(&world.repo, &["rev-parse", BRANCH])
        .trim()
        .to_owned();
    let other = world.sandbox.path("other");
    let path = other.display().to_string();
    world.sandbox.git(
        &world.repo,
        &["worktree", "add", "-q", "--detach", &path, "main"],
    );
    // Pointed at the branch once git has deleted it, before the daemon can look again.
    let checkout = format!(
        "/usr/bin/git \"$@\"\n/usr/bin/git -C '{path}' symbolic-ref HEAD refs/heads/{BRANCH}"
    );
    world.finish_and_kill_after(UPDATE_REF, false, &checkout);
    world.switch_closing_off();

    let end = world.restart_and_end();

    assert_eq!(end["closed"], "workspace,worktree", "{end}");
    let now = world.sandbox.git(&world.repo, &["rev-parse", BRANCH]);
    assert_eq!(now.trim(), tip);
    let on = world.sandbox.git(&other, &["rev-parse", "HEAD"]);
    assert_eq!(on.trim(), tip);
    let kept = world
        .sandbox
        .git(&world.repo, &["for-each-ref", "refs/factory/"]);
    assert_eq!(kept, "", "the kept tip stayed");
}

#[test]
fn a_hook_that_leaves_a_child_holding_gits_stderr_does_not_hold_up_the_close() {
    let world = World::merged();
    let hook = world.repo.join(".git/hooks/reference-transaction");
    write_executable(
        &hook,
        "#!/bin/sh
if [ \"$1\" = prepared ] && grep -q ' refs/heads/factory/cart$'; then\n\
         sleep 300 &\nfi\nexit 0\n",
    );

    let end = world.finish();

    assert_eq!(end["closed"], "workspace,worktree,branch", "{end}");
}

#[test]
fn a_branch_that_cannot_be_put_back_on_restart_is_pending_not_closed() {
    let world = World::merged();
    let tip = world
        .sandbox
        .git(&world.repo, &["rev-parse", BRANCH])
        .trim()
        .to_owned();
    let other = world.sandbox.path("other");
    let path = other.display().to_string();
    world.sandbox.git(
        &world.repo,
        &["worktree", "add", "-q", "--detach", &path, "main"],
    );
    let checkout = format!(
        "/usr/bin/git \"$@\"\n/usr/bin/git -C '{path}' symbolic-ref HEAD refs/heads/{BRANCH}"
    );
    world.finish_and_kill_after(UPDATE_REF, false, &checkout);
    world.switch_closing_off();
    // A lock in the way of putting it back.
    world.git_does("if [ \"$1 $2\" = 'update-ref --stdin' ]; then exit 1; fi");

    let end = world.restart_and_end();

    assert_eq!(end["closed"], "workspace,worktree", "{end}");
    assert_eq!(end["pending"], "branch", "{end}");
    // Made again on origin while it still can't be put back here: still pending.
    world.sandbox.git(
        &world.origin,
        &["update-ref", &format!("refs/heads/{BRANCH}"), "main"],
    );
    let looked = world.restart_and_look();
    assert!(looked.contains("0 settled, 1 still pending"), "{looked}");
    world.git_does("");
    world.restart();
    assert!(
        poll_until(|| !world.settled().is_empty()),
        "no lead-settled"
    );
    let settled = world.settled();
    assert_eq!(settled[0].get("closed"), None, "{settled:?}");
    assert_eq!(settled[0]["kept"], "branch", "{settled:?}");
    let on = world.sandbox.git(&other, &["rev-parse", "HEAD"]);
    assert_eq!(on.trim(), tip);
}

#[test]
fn a_kept_tip_that_cannot_be_let_go_leaves_the_branch_pending_until_it_is() {
    let world = World::merged();
    world.git_does("if [ \"$1 $2\" = 'update-ref -d' ]; then exit 1; fi");

    let end = world.finish();

    assert_eq!(end["closed"], "workspace,worktree", "{end}");
    assert_eq!(end["pending"], "branch", "{end}");
    world.git_does("");
    world.restart();
    assert!(
        poll_until(|| !world.settled().is_empty()),
        "no lead-settled"
    );
    let settled = world.settled();
    assert_eq!(settled[0]["closed"], "branch", "{settled:?}");
    let kept = world
        .sandbox
        .git(&world.repo, &["for-each-ref", "refs/factory/"]);
    assert_eq!(kept, "", "the kept tip stayed");
}

#[test]
fn a_hook_that_leaves_a_child_of_its_own_session_holding_gits_stderr_does_not_hold_up_the_close() {
    let world = World::merged();
    let child = world.sandbox.path("child");
    let hook = world.repo.join(".git/hooks/reference-transaction");
    // Out of reach of the sweep of git's process group: told once it is in a session of its own.
    write_executable(
        &hook,
        format!(
            "#!/bin/sh
             if [ \"$1\" = prepared ] && grep -q ' refs/heads/factory/cart$'; then
             setsid sleep 60 & child=$!
             while [ \"$(cut -d' ' -f6 /proc/$child/stat)\" = \"$(cut -d' ' -f6 /proc/$$/stat)\" ]; do :; done
             echo $child > '{child}'
fi
exit 0
",
            child = child.display(),
        ),
    );
    let began = std::time::Instant::now();

    let end = world.finish();

    let took = began.elapsed();
    if let Some(pid) = fs::read_to_string(&child)
        .ok()
        .and_then(|pid| pid.trim().parse().ok())
        .and_then(rustix::process::Pid::from_raw)
    {
        let _ = rustix::process::kill_process(pid, Signal::KILL);
    }
    assert!(child.exists(), "the hook left no child");
    assert_eq!(end["closed"], "workspace,worktree,branch", "{end}");
    assert!(took < std::time::Duration::from_secs(20), "took {took:?}");
}

#[test]
fn a_normal_close_keeps_no_tip_of_the_branch() {
    let world = World::merged();

    let end = world.finish();

    assert_eq!(end["closed"], "workspace,worktree,branch", "{end}");
    let kept = world
        .sandbox
        .git(&world.repo, &["for-each-ref", "refs/factory/"]);
    assert_eq!(kept, "", "the kept tip stayed");
}

#[test]
fn a_branch_checked_out_before_its_deletion_is_told_stays_though_the_daemon_is_killed() {
    let world = World::merged();
    let other = world.sandbox.path("other");
    let checkout = format!(
        "/usr/bin/git worktree add --quiet '{}' {BRANCH}",
        other.display()
    );
    // Killed before git is given the deletion at all.
    world.finish_and_kill_after(UPDATE_REF, false, &checkout);
    world.switch_closing_off();

    let end = world.restart_and_end();

    assert_eq!(end["closed"], "workspace,worktree", "{end}");
    assert!(world.local_branch(), "the local branch is gone");
}

#[test]
fn a_tracked_file_changed_after_the_status_check_keeps_the_worktree() {
    let world = World::new();
    let head = world.work("b.txt");
    world.pulls(&[("MERGED", "main", &head)]);
    // Saved in the worktree just after git has said it is clean.
    world.git_does(
        "if [ \"$1 $3\" = 'status --untracked-files=no' ]; then\n\
         /usr/bin/git \"$@\"; code=$?\necho late > b.txt\nexit $code\nfi",
    );

    let end = world.finish();

    assert_eq!(end["closed"], "workspace", "{end}");
    assert_eq!(
        fs::read_to_string(world.worktree.join("b.txt")).expect("the change stays"),
        "late\n"
    );
    assert!(world.local_branch(), "the local branch is gone");
    assert!(world.origin_branch(), "origin lost the branch");
}

#[test]
fn a_restarted_daemon_lists_what_the_killed_one_had_closed() {
    // Killed before the push, between two removals, and after a removal it never saw answered.
    for (at, made) in [(PUSH, false), (At::Close, true), (UPDATE_REF, true)] {
        let world = World::merged();
        world.finish_and_kill(at, made);

        let end = world.restart_and_end();

        assert_eq!(end["closed"], "workspace,worktree,branch", "{at:?}: {end}");
        assert!(!world.local_branch(), "{at:?}: the local branch is there");
        assert!(!world.origin_branch(), "{at:?}: origin has the branch");
    }
}

#[test]
fn a_killed_daemons_end_lists_exactly_what_is_gone_though_closing_is_off_since() {
    for (at, made, gone) in [
        (At::Close, false, None),
        (At::Close, true, Some("workspace")),
        (WORKTREE_REMOVE, false, Some("workspace")),
        (WORKTREE_REMOVE, true, Some("workspace,worktree")),
        (PUSH, false, Some("workspace,worktree")),
        // Gone from `origin`, still here: the branch is not gone.
        (PUSH, true, Some("workspace,worktree")),
        (UPDATE_REF, false, Some("workspace,worktree")),
        (UPDATE_REF, true, Some("workspace,worktree,branch")),
    ] {
        let world = World::merged();
        world.finish_and_kill(at, made);
        world.switch_closing_off();

        let end = world.restart_and_end();

        let listed = end.get("closed").and_then(Value::as_str);
        assert_eq!(listed, gone, "{at:?} made={made}: {end}");
        let there = |part| !gone.is_some_and(|gone: &str| gone.contains(part));
        let workspaces = world.herdr.listed_workspace_ids();
        assert_eq!(!workspaces.is_empty(), there("workspace"), "{at:?}");
        assert_eq!(world.worktree_there(), there("worktree"), "{at:?}");
        assert_eq!(world.local_branch(), there("branch"), "{at:?}");
    }
}

#[test]
fn a_lead_found_dead_after_a_killed_close_still_lists_what_went_and_keeps_the_rest() {
    let world = World::merged();
    world.finish_and_kill(At::Close, true);
    fs::remove_file(world.report()).expect("take the report away");

    let end = world.restart_and_end();

    assert_eq!(end["outcome"], "dead", "{end}");
    assert_eq!(end["closed"], "workspace", "{end}");
    assert!(world.worktree_there(), "the worktree is gone");
    assert!(world.local_branch(), "the local branch is gone");
}

#[test]
fn a_branch_deleted_on_origin_and_here_is_listed_though_origin_cannot_be_asked_since() {
    let world = World::merged();
    world.finish_and_kill(UPDATE_REF, true);
    fs::rename(&world.origin, world.sandbox.path("away.git")).expect("take origin away");

    let end = world.restart_and_end();

    assert_eq!(end["closed"], "workspace,worktree,branch", "{end}");
    assert_eq!(end.get("pending"), None, "{end}");
}

#[test]
fn a_branch_pending_while_origin_is_out_of_reach_settles_once_origin_answers() {
    let (world, end) = World::pending();
    assert_eq!(end["closed"], "workspace,worktree", "{end}");
    assert_eq!(end["pending"], "branch", "{end}");
    let looked = world.restart_and_look();
    assert!(looked.contains("0 settled, 1 still pending"), "{looked}");
    assert_eq!(world.settled(), [] as [Value; 0], "origin was still away");

    world.bring_origin_back();
    world.restart();

    assert!(
        poll_until(|| !world.settled().is_empty()),
        "no lead-settled"
    );
    let settled = world.settled();
    assert_eq!(settled.len(), 1, "{settled:?}");
    assert_eq!(settled[0]["repo"], "repo", "{settled:?}");
    assert_eq!(settled[0]["slug"], "cart", "{settled:?}");
    assert_eq!(settled[0]["closed"], "branch", "{settled:?}");
    assert_eq!(settled[0].get("kept"), None, "{settled:?}");
    // The lead's own end is not rewritten, and a later daemon has nothing left to settle.
    let looked = world.restart_and_look();
    assert!(looked.contains("0 settled, 0 still pending"), "{looked}");
    assert_eq!(world.settled().len(), 1, "settled twice");
    assert_eq!(world.end()["pending"], "branch");
}

#[test]
fn a_pending_branch_is_asked_after_again_while_the_daemon_runs() {
    let (world, _end) = World::pending();
    world.lead_config("close_merged = false\nsettle_every = \"1s\"");
    let looked = world.restart_and_look();
    assert!(looked.contains("1 still pending"), "{looked}");

    world.bring_origin_back();

    assert!(
        poll_until(|| !world.settled().is_empty()),
        "no lead-settled"
    );
    assert_eq!(
        world.settled()[0]["closed"],
        "branch",
        "{:?}",
        world.settled()
    );
}

#[test]
fn a_hanging_ask_of_origin_is_given_up_and_asked_again() {
    let (world, _end) = World::pending();
    world.bring_origin_back();
    world.lead_config("close_merged = false\nsettle_every = \"1s\"");
    let hung = world.sandbox.path("hung");
    world.git_does(&format!(
        "if [ \"$1\" = ls-remote ] && [ ! -e '{hung}' ]; then\n: > '{hung}'\nsleep 120\nfi",
        hung = hung.display(),
    ));

    world.restart();

    assert!(
        poll_until(|| !world.settled().is_empty()),
        "no lead-settled"
    );
    assert!(hung.exists(), "the first ask did not hang");
    assert_eq!(
        world.settled()[0]["closed"],
        "branch",
        "{:?}",
        world.settled()
    );
}

#[test]
fn a_respawn_under_the_same_name_leaves_its_predecessors_pending_branch_to_be_settled() {
    let (world, end) = World::pending();
    assert_eq!(end["pending"], "branch", "{end}");
    let again = world.sandbox.factory_in(
        &world.repo,
        &["lead", "spawn", "cart", "#12", "main", "implement"],
    );
    assert_eq!(again.code, 0, "{again:?}");

    world.bring_origin_back();
    world.restart_and_look();

    assert!(
        poll_until(|| !world.settled().is_empty()),
        "no lead-settled"
    );
    let settled = world.settled();
    assert_eq!(settled.len(), 1, "{settled:?}");
    // The first run's: its branch's name is the respawn's now, which it is not told to delete.
    assert_eq!(settled[0]["run"], "1", "{settled:?}");
    assert_eq!(settled[0]["kept"], "branch", "{settled:?}");
    let why = settled[0]["why"].as_str().unwrap_or_default();
    assert!(why.contains("later run"), "{settled:?}");
    assert!(!why.contains("delete"), "{settled:?}");
    assert!(world.local_branch(), "the respawn lost its branch");
}

#[test]
fn a_pending_branch_an_earlier_build_kept_on_the_leads_row_survives_a_respawn() {
    let (world, end) = World::pending();
    assert_eq!(end["pending"], "branch", "{end}");
    stop_daemon(&world.sandbox);
    // As an earlier build kept it: on the lead's own row, which a respawn takes over.
    seed::write(
        &world.sandbox.path("state/factory/factory.db"),
        "ALTER TABLE lead ADD COLUMN pending_run INTEGER;
         UPDATE lead SET pending_run = (SELECT run FROM lead_pending
             WHERE lead_pending.name = lead.name AND lead_pending.repo = lead.repo);
         DELETE FROM lead_pending;",
    );
    let again = world.sandbox.factory_in(
        &world.repo,
        &["lead", "spawn", "cart", "#12", "main", "implement"],
    );
    assert_eq!(again.code, 0, "{again:?}");

    world.bring_origin_back();
    world.restart_and_look();

    assert!(
        poll_until(|| !world.settled().is_empty()),
        "no lead-settled"
    );
    let settled = world.settled();
    assert_eq!(settled.len(), 1, "{settled:?}");
    assert_eq!(settled[0]["run"], "1", "{settled:?}");
    assert_eq!(settled[0]["kept"], "branch", "{settled:?}");
    assert!(world.local_branch(), "the respawn lost its branch");
}

#[test]
fn a_pending_end_the_database_missed_is_settled_all_the_same() {
    let world = World::new();
    // The branch is gone here and `origin` never had it; the end is in the ledger, but the daemon
    // that wrote it stopped before it kept that its row is ended and pending.
    let worktree = world.worktree.display().to_string();
    world
        .sandbox
        .git(&world.repo, &["worktree", "remove", "--force", &worktree]);
    world
        .sandbox
        .git(&world.repo, &["branch", "-q", "-D", BRANCH]);
    let logged = world.sandbox.factory(&[
        "log",
        "lead-end",
        "repo=repo",
        "slug=cart",
        "outcome=finished",
        "closed=workspace,worktree",
        "pending=branch",
    ]);
    assert_eq!(logged.code, 0, "{logged:?}");

    world.restart();

    assert!(
        poll_until(|| !world.settled().is_empty()),
        "no lead-settled"
    );
    assert_eq!(
        world.settled()[0]["closed"],
        "branch",
        "{:?}",
        world.settled()
    );
}

#[test]
fn a_pending_end_logged_while_the_daemon_closes_is_the_one_the_database_follows() {
    let world = World::merged();
    // Another writer logs a pending end for this run just as the daemon removes the worktree;
    // the daemon's own end, which says nothing of a pending branch, is then not written.
    let marker = world.sandbox.path("logged");
    world.git_does(&format!(
        "if [ \"$1 $2\" = 'worktree remove' ] && [ ! -e '{marker}' ]; then\n\
         : > '{marker}'\n\
         '{factory}' log lead-end repo=repo slug=cart outcome=finished \
         closed=workspace,worktree pending=branch\nfi",
        marker = marker.display(),
        factory = env!("CARGO_BIN_EXE_factory"),
    ));
    fs::write(world.report(), "done\n").expect("write the report");
    world.herdr.status("w1:p1", "idle");
    assert!(
        poll_until(|| marker.exists() && !world.local_branch() && !world.origin_branch()),
        "the daemon did not close the lead"
    );
    assert_eq!(world.end()["pending"], "branch");

    world.restart();

    // The row follows the end the ledger kept, so what it left pending is settled.
    assert!(
        poll_until(|| !world.settled().is_empty()),
        "no lead-settled"
    );
    assert_eq!(
        world.settled()[0]["closed"],
        "branch",
        "{:?}",
        world.settled()
    );
}

#[test]
fn a_pending_branch_is_closed_on_one_look_at_its_ref_here() {
    let (world, _end) = World::pending();
    world.bring_origin_back();
    // A second look at the ref here fails: the one look the settlement takes reads it gone.
    let looked = world.sandbox.path("looked");
    world.git_does(&format!(
        "case \"$*\" in *rev-parse*refs/heads/{BRANCH}*)\n\
         if [ -e '{looked}' ]; then exit 128; fi\n: > '{looked}';; esac",
        looked = looked.display(),
    ));

    world.restart();

    assert!(
        poll_until(|| !world.settled().is_empty()),
        "no lead-settled"
    );
    let settled = world.settled();
    assert_eq!(settled[0]["closed"], "branch", "{settled:?}");
    assert_eq!(settled[0].get("kept"), None, "{settled:?}");
}

#[test]
fn a_pending_branch_origin_has_again_is_kept_not_closed() {
    let (world, _end) = World::pending();
    world.bring_origin_back();
    world.sandbox.git(
        &world.origin,
        &["update-ref", &format!("refs/heads/{BRANCH}"), "main"],
    );

    world.restart();

    assert!(
        poll_until(|| !world.settled().is_empty()),
        "no lead-settled"
    );
    let settled = world.settled();
    assert_eq!(settled.len(), 1, "{settled:?}");
    assert_eq!(settled[0].get("closed"), None, "{settled:?}");
    assert_eq!(settled[0]["kept"], "branch", "{settled:?}");
    assert!(
        settled[0]["why"]
            .as_str()
            .is_some_and(|why| why.contains("origin")),
        "{settled:?}"
    );
}

#[test]
fn a_branch_origin_has_again_is_not_listed_closed_though_origin_was_kept_to_have_dropped_it() {
    let world = World::merged();
    world.finish_and_kill(UPDATE_REF, true);
    world.switch_closing_off();
    world.sandbox.git(
        &world.origin,
        &["update-ref", &format!("refs/heads/{BRANCH}"), "main"],
    );

    let end = world.restart_and_end();

    assert_eq!(end["closed"], "workspace,worktree", "{end}");
    assert_eq!(end.get("pending"), None, "{end}");
}

#[test]
fn a_branch_whose_local_ref_cannot_be_read_is_neither_closed_nor_pending() {
    let world = World::merged();
    world.finish_and_kill(PUSH, true);
    world
        .sandbox
        .git(&world.repo, &["branch", "-q", "-D", BRANCH]);
    world.switch_closing_off();
    world.take_origin_away();
    world.git_does("case \"$*\" in *rev-parse*refs/heads/*) exit 128;; esac");

    let end = world.restart_and_end();

    assert_eq!(end["closed"], "workspace,worktree", "{end}");
    assert_eq!(end.get("pending"), None, "{end}");
}

#[test]
fn a_workspace_herdr_lists_without_its_worktree_is_not_counted_gone() {
    let world = World::merged();
    world.finish_and_kill(At::Close, false);
    world.herdr.drop_workspace("w1");
    world.herdr.workspace("w1", "repo");
    world.switch_closing_off();

    let end = world.restart_and_end();

    assert_eq!(end.get("closed"), None, "{end}");
    assert_eq!(world.herdr.listed_workspace_ids(), ["w1"]);
}

#[test]
fn nothing_is_removed_unless_it_can_be_kept_as_about_to_be() {
    let world = World::merged();
    let ledger = world.sandbox.ledger();
    // With a folder where the ledger was, the daemon cannot tell that the lead still owes its end,
    // so it keeps nothing; the next listing of the worktrees puts the ledger back.
    world.git_does(&format!(
        "if [ \"$1 $3\" = 'status --untracked-files=no' ]; then\n\
         mv '{ledger}' '{ledger}.away'; mkdir '{ledger}'\nfi\n\
         if [ \"$1 $2\" = 'worktree list' ] && [ -d '{ledger}' ]; then\n\
         rmdir '{ledger}'; mv '{ledger}.away' '{ledger}'\nfi",
        ledger = ledger.display(),
    ));

    let end = world.finish();

    assert_eq!(end["closed"], "workspace", "{end}");
    assert!(world.worktree_there(), "the worktree is gone");
    assert!(world.local_branch(), "the local branch is gone");
}

#[test]
fn a_branch_merged_only_into_the_local_base_keeps_a_lead_cut_from_origins() {
    let world = World::spawned(&["origin/main"]);
    world.commit("b.txt");
    world.sandbox.git(&world.repo, &["checkout", "-q", "main"]);
    world.sandbox.git(
        &world.repo,
        &["merge", "-q", "--no-ff", "-m", "merge: cart", BRANCH],
    );

    let end = world.finish();

    world.assert_all_kept(&end);
}

#[test]
fn a_listing_of_pull_requests_longer_than_its_limit_keeps_everything() {
    let world = World::new();
    let head = world.work("b.txt");
    // An open one may be among those left out.
    world.pulls(&[("MERGED", "main", head.as_str()); 101]);

    let end = world.finish();

    world.assert_all_kept(&end);
    assert!(world.origin_branch(), "origin lost the branch");
}

#[test]
fn a_listing_of_pull_requests_as_long_as_its_limit_is_whole() {
    let world = World::new();
    let head = world.work("b.txt");
    world.pulls(&[("MERGED", "main", head.as_str()); 100]);

    let end = world.finish();

    assert_eq!(end["closed"], "workspace,worktree,branch", "{end}");
}

#[test]
fn another_workspace_on_the_worktree_stays_and_keeps_the_worktree() {
    let world = World::new();
    let head = world.work("b.txt");
    world.pulls(&[("MERGED", "main", &head)]);
    world.herdr.workspace_on("w2", &world.worktree);

    let end = world.finish();

    assert_eq!(end["closed"], "workspace", "{end}");
    assert_eq!(world.herdr.listed_workspace_ids(), ["w2"]);
    assert!(world.worktree_there(), "the worktree is gone");
    assert!(world.local_branch(), "the local branch is gone");
    assert!(world.origin_branch(), "origin lost the branch");
}

#[test]
fn a_workspace_the_spawn_did_not_open_is_not_closed() {
    let world = World::new();
    let head = world.work("b.txt");
    world.pulls(&[("MERGED", "main", &head)]);
    stop_daemon(&world.sandbox);
    // The lead's own workspace is gone, and another has been opened on its worktree.
    world.herdr.drop_workspace("w1");
    world.herdr.workspace_on("w2", &world.worktree);
    fs::write(world.report(), "done\n").expect("write the report");

    let listed = world.sandbox.factory(&["lead", "list"]);
    assert_eq!(listed.code, 0, "{listed:?}");
    let end = world.end();

    assert_eq!(end.get("closed"), None, "{end}");
    assert_eq!(world.herdr.listed_workspace_ids(), ["w2"]);
    assert!(world.worktree_there(), "the worktree is gone");
    assert!(world.local_branch(), "the local branch is gone");
}

#[test]
fn the_leads_workspace_id_on_another_folder_is_not_closed() {
    let world = World::new();
    let head = world.work("b.txt");
    world.pulls(&[("MERGED", "main", &head)]);
    stop_daemon(&world.sandbox);
    // herdr gave the id to a workspace of something else.
    world.herdr.drop_workspace("w1");
    world
        .herdr
        .workspace_on("w1", &world.sandbox.path("elsewhere"));
    fs::write(world.report(), "done\n").expect("write the report");

    let listed = world.sandbox.factory(&["lead", "list"]);
    assert_eq!(listed.code, 0, "{listed:?}");
    let end = world.end();

    assert_eq!(end["closed"], "worktree,branch", "{end}");
    assert_eq!(world.herdr.listed_workspace_ids(), ["w1"]);
}

#[test]
fn a_branch_merged_into_origins_base_closes_its_lead_without_a_pull_request() {
    let world = World::new();
    world.work("b.txt");
    // Only `origin` has the merge: the daemon must fetch to see it.
    world.merge_on_origin();

    let end = world.finish();

    assert_eq!(end["closed"], "workspace,worktree,branch", "{end}");
    assert!(!world.worktree_there(), "the worktree is still there");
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
        "101",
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
    world.switch_closing_off();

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
    assert_eq!(world.herdr.listed_workspace_ids(), Vec::<String>::new());
    // The change is still there, as git itself says.
    let status = world
        .sandbox
        .git(&world.worktree, &["status", "--porcelain"]);
    assert_eq!(status, " M b.txt\n");
    assert!(world.local_branch(), "the local branch is gone");
    assert!(world.origin_branch(), "origin lost the branch");
}

#[test]
fn an_untracked_file_keeps_the_worktree_and_both_branches_and_the_end_says_why() {
    let world = World::new();
    let head = world.work("b.txt");
    world.pulls(&[("MERGED", "main", &head)]);
    fs::write(world.worktree.join("scratch.txt"), "notes\n").expect("write an untracked file");

    let end = world.finish();

    assert_eq!(end["closed"], "workspace", "{end}");
    assert_eq!(end["kept"], "worktree", "{end}");
    let why = end["why"].as_str().expect("a reason");
    assert!(why.contains("untracked"), "{end}");
    assert!(
        !why.contains(&world.worktree.display().to_string()),
        "{end}"
    );
    // The file is still there, as git itself says, and nothing ran that could have removed it.
    let status = world
        .sandbox
        .git(&world.worktree, &["status", "--porcelain"]);
    assert_eq!(status, "?? scratch.txt\n");
    assert!(world.local_branch(), "the local branch is gone");
    assert!(world.origin_branch(), "origin lost the branch");
    let cleans = |call: &&Vec<String>| call.first().is_some_and(|first| first == "clean");
    assert_eq!(world.sandbox.calls("git").iter().filter(cleans).count(), 0);
}

#[test]
fn a_locked_worktree_keeps_itself_and_both_branches_and_the_end_says_why() {
    let world = World::new();
    let head = world.work("b.txt");
    world.pulls(&[("MERGED", "main", &head)]);
    let path = world.worktree.display().to_string();
    world.sandbox.git(
        &world.repo,
        &["worktree", "lock", "--reason", "on a stick", &path],
    );

    let end = world.finish();

    assert_eq!(end["closed"], "workspace", "{end}");
    assert_eq!(end["kept"], "worktree", "{end}");
    assert!(
        end["why"].as_str().expect("a reason").contains("locked"),
        "{end}"
    );
    assert!(world.worktree_there(), "the worktree is gone");
    assert!(world.local_branch(), "the local branch is gone");
    assert!(world.origin_branch(), "origin lost the branch");
}

#[test]
fn a_worktree_with_a_nested_repository_is_kept_whole() {
    let world = World::new();
    let head = world.work("b.txt");
    world.pulls(&[("MERGED", "main", &head)]);
    let nested = world.worktree.join("vendor");
    fs::create_dir(&nested).expect("create the nested folder");
    world.sandbox.git(&nested, &["init", "-q"]);
    fs::write(nested.join("note.txt"), "mine\n").expect("write in the nested repository");

    let end = world.finish();

    assert_eq!(end["kept"], "worktree", "{end}");
    let status = world.sandbox.git(&nested, &["status", "--porcelain"]);
    assert_eq!(status, "?? note.txt\n");
    assert!(world.local_branch(), "the local branch is gone");
}

#[test]
fn a_repository_nested_in_an_ignored_folder_keeps_the_worktree_and_both_branches() {
    let world = World::new();
    fs::write(world.worktree.join(".gitignore"), "build/\n").expect("write the ignore file");
    world.sandbox.git(&world.worktree, &["add", ".gitignore"]);
    world.sandbox.git(
        &world.worktree,
        &["commit", "-q", "-m", "chore: ignore build"],
    );
    let head = world.work("b.txt");
    world.pulls(&[("MERGED", "main", &head)]);
    let nested = world.worktree.join("build/deps/tool");
    fs::create_dir_all(&nested).expect("create the nested folder");
    world.sandbox.git(&nested, &["init", "-q"]);
    fs::write(nested.join("note.txt"), "mine\n").expect("write in the nested repository");

    let end = world.finish();

    assert_eq!(end["closed"], "workspace", "{end}");
    assert_eq!(end["kept"], "worktree", "{end}");
    let why = end["why"].as_str().expect("a reason");
    assert!(why.contains("repository"), "{end}");
    assert!(why.contains("build/deps/tool"), "{end}");
    assert!(
        !why.contains(&world.worktree.display().to_string()),
        "{end}"
    );
    let status = world.sandbox.git(&nested, &["status", "--porcelain"]);
    assert_eq!(status, "?? note.txt\n");
    assert!(world.worktree_there(), "the worktree is gone");
    assert!(world.local_branch(), "the local branch is gone");
    assert!(world.origin_branch(), "origin lost the branch");
}

#[test]
fn a_bare_repository_in_an_ignored_folder_keeps_the_worktree() {
    let world = World::new();
    fs::write(world.worktree.join(".gitignore"), "build/\n").expect("write the ignore file");
    world.sandbox.git(&world.worktree, &["add", ".gitignore"]);
    world.sandbox.git(
        &world.worktree,
        &["commit", "-q", "-m", "chore: ignore build"],
    );
    let head = world.work("b.txt");
    world.pulls(&[("MERGED", "main", &head)]);
    let bare = world.worktree.join("build/cache.git");
    fs::create_dir_all(&bare).expect("create the bare folder");
    world.sandbox.git(&bare, &["init", "-q", "--bare"]);

    let end = world.finish();

    assert_eq!(end["closed"], "workspace", "{end}");
    assert_eq!(end["kept"], "worktree", "{end}");
    let why = end["why"].as_str().expect("a reason");
    assert!(why.contains("build/cache.git"), "{end}");
    let bare_still = world
        .sandbox
        .git(&bare, &["rev-parse", "--is-bare-repository"]);
    assert_eq!(bare_still.trim(), "true");
    assert!(world.local_branch(), "the local branch is gone");
}

#[test]
fn ignored_files_without_a_repository_go_with_the_worktree() {
    let world = World::new();
    fs::write(world.worktree.join(".gitignore"), "build/\n").expect("write the ignore file");
    world.sandbox.git(&world.worktree, &["add", ".gitignore"]);
    world.sandbox.git(
        &world.worktree,
        &["commit", "-q", "-m", "chore: ignore build"],
    );
    let head = world.work("b.txt");
    world.pulls(&[("MERGED", "main", &head)]);
    let output = world.worktree.join("build/out");
    fs::create_dir_all(&output).expect("create the build folder");
    fs::write(output.join("app"), "binary\n").expect("write the build output");

    let end = world.finish();

    assert_eq!(end["closed"], "workspace,worktree,branch", "{end}");
    assert!(!world.worktree_there(), "the worktree stayed");
}

#[test]
fn an_ignored_folder_that_only_looks_like_a_repository_goes_with_the_worktree() {
    let world = World::new();
    fs::write(world.worktree.join(".gitignore"), "build/\n").expect("write the ignore file");
    world.sandbox.git(&world.worktree, &["add", ".gitignore"]);
    world.sandbox.git(
        &world.worktree,
        &["commit", "-q", "-m", "chore: ignore build"],
    );
    let head = world.work("b.txt");
    world.pulls(&[("MERGED", "main", &head)]);
    // A HEAD git would not take, beside objects and refs folders.
    let output = world.worktree.join("build/out");
    for folder in ["objects", "refs"] {
        fs::create_dir_all(output.join(folder)).expect("create a build folder");
        fs::write(output.join(folder).join("part"), "binary\n").expect("write the build output");
    }
    fs::write(output.join("HEAD"), "not a ref\n").expect("write the build output");
    // A HEAD that links to the refs folder itself is no ref either.
    let linked = world.worktree.join("build/linked");
    for folder in ["objects", "refs"] {
        fs::create_dir_all(linked.join(folder)).expect("create a build folder");
        fs::write(linked.join(folder).join("part"), "binary\n").expect("write the build output");
    }
    std::os::unix::fs::symlink("refs", linked.join("HEAD")).expect("link the build output");

    let end = world.finish();

    assert_eq!(end["closed"], "workspace,worktree,branch", "{end}");
    assert!(!world.worktree_there(), "the worktree stayed");
}

#[test]
fn a_worktree_moved_off_the_leads_branch_onto_unmerged_work_keeps_the_lead() {
    let world = World::new();
    let head = world.work("b.txt");
    world.pulls_of(&[(BRANCH, &[("MERGED", "main", &head)])]);
    world
        .sandbox
        .git(&world.worktree, &["checkout", "-q", "-b", "aside"]);

    let end = world.finish();

    world.assert_all_kept(&end);
    assert_eq!(
        end["why"], "aside, a branch of its tickets, has commits the base lacks",
        "{end}"
    );
}

#[test]
fn a_branch_origin_refuses_to_delete_stays_here_too() {
    let world = World::new();
    let head = world.work("b.txt");
    world.pulls(&[("MERGED", "main", &head)]);
    let hook = world.origin.join("hooks/pre-receive");
    fs::create_dir_all(world.origin.join("hooks")).expect("create the hooks dir");
    write_executable(&hook, "#!/bin/sh\nexit 1\n");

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
    assert!(!world.worktree_there(), "the worktree is still there");
}

#[test]
fn a_finished_lead_whose_tickets_pull_request_is_open_stays_and_says_why() {
    let world = World::new();
    let head = world.work("b.txt");
    let ticket = world.ticket("factory/cart-t1", "t1.txt");
    world.pulls_of(&[
        (BRANCH, &[("MERGED", "main", &head)]),
        ("factory/cart-t1", &[("OPEN", "main", &ticket)]),
    ]);

    let end = world.finish();

    assert_eq!(end["outcome"], "finished");
    world.assert_all_kept(&end);
    assert_eq!(end["kept"], "workspace", "{end}");
    assert_eq!(
        end["why"], "the pull request from factory/cart-t1 is open",
        "{end}"
    );
    assert_eq!(world.has_branch("factory/cart-t1"), (true, true));
}

#[test]
fn a_branch_the_leads_worktree_checked_out_with_an_open_pull_request_keeps_the_lead() {
    let world = World::new();
    let head = world.work("b.txt");
    // As a lead that lands another's pull request does: on its branch, in its own worktree.
    let git = |args: &[&str]| world.sandbox.git(&world.worktree, args);
    git(&["switch", "-q", "-c", "factory/t83", "main"]);
    fs::write(world.worktree.join("t83.txt"), "t83\n").expect("write t83");
    git(&["add", "t83.txt"]);
    git(&["commit", "-q", "-m", "feat: t83"]);
    git(&["push", "-q", "origin", "factory/t83"]);
    let t83 = git(&["rev-parse", "HEAD"]).trim().to_owned();
    git(&["switch", "-q", BRANCH]);
    world.pulls_of(&[
        (BRANCH, &[("MERGED", "main", &head)]),
        ("factory/t83", &[("OPEN", "main", &t83)]),
    ]);

    let end = world.finish();

    world.assert_all_kept(&end);
    assert_eq!(
        end["why"], "the pull request from factory/t83 is open",
        "{end}"
    );
}

#[test]
fn merged_ticket_branches_go_with_a_lead_that_has_no_commit_of_its_own() {
    let world = World::new();
    let squashed = world.ticket("factory/cart-t1", "t1.txt");
    let merged = world.ticket("factory/cart-t2", "t2.txt");
    // t2 merged into origin's main with a merge commit; t1 squashed, as GitHub's button does.
    let git = |args: &[&str]| world.sandbox.git(&world.repo, args);
    git(&["checkout", "-q", "-b", "merging", "main"]);
    git(&[
        "merge",
        "-q",
        "--no-ff",
        "-m",
        "merge: t2",
        "factory/cart-t2",
    ]);
    git(&["push", "-q", "origin", "merging:main"]);
    git(&["checkout", "-q", "work"]);
    git(&["branch", "-q", "-D", "merging"]);
    world.pulls_of(&[
        ("factory/cart-t1", &[("MERGED", "main", &squashed)]),
        ("factory/cart-t2", &[("MERGED", "main", &merged)]),
    ]);

    let end = world.finish();

    assert_eq!(end["closed"], "workspace,worktree,branch", "{end}");
    assert_eq!(end["tickets"], "factory/cart-t1,factory/cart-t2", "{end}");
    assert!(!world.worktree_there(), "the worktree is still there");
    assert_eq!(world.has_branch("factory/cart-t1"), (false, false));
    assert_eq!(world.has_branch("factory/cart-t2"), (false, false));
}

#[test]
fn a_tickets_open_pull_request_keeps_the_lead_though_another_worktree_has_its_branch() {
    let world = World::new();
    let head = world.work("b.txt");
    let ticket = world.ticket("factory/cart-t1", "t1.txt");
    let other = world.sandbox.path("worktrees/repo/t1");
    let other_path = other.display().to_string();
    world.sandbox.git(
        &world.repo,
        &["worktree", "add", "-q", &other_path, "factory/cart-t1"],
    );
    world.pulls_of(&[
        (BRANCH, &[("MERGED", "main", &head)]),
        ("factory/cart-t1", &[("OPEN", "main", &ticket)]),
    ]);

    let end = world.finish();

    world.assert_all_kept(&end);
    assert_eq!(
        end["why"], "the pull request from factory/cart-t1 is open",
        "{end}"
    );
}

#[test]
fn a_lead_left_on_its_merged_ticket_branch_closes_with_it() {
    let world = World::new();
    let git = |args: &[&str]| world.sandbox.git(&world.worktree, args);
    git(&["switch", "-q", "-c", "factory/cart-t1", "main"]);
    fs::write(world.worktree.join("t1.txt"), "t1\n").expect("write t1");
    git(&["add", "t1.txt"]);
    git(&["commit", "-q", "-m", "feat: t1"]);
    git(&["push", "-q", "origin", "factory/cart-t1"]);
    let t1 = git(&["rev-parse", "HEAD"]).trim().to_owned();
    world.pulls_of(&[("factory/cart-t1", &[("MERGED", "main", &t1)])]);

    let end = world.finish();

    assert_eq!(end["closed"], "workspace,worktree,branch", "{end}");
    assert_eq!(end["tickets"], "factory/cart-t1", "{end}");
    assert!(!world.worktree_there(), "the worktree is still there");
    assert_eq!(world.has_branch("factory/cart-t1"), (false, false));
}

#[test]
fn a_ticket_branch_its_worktree_was_on_goes_though_the_daemon_is_killed_once_that_is_removed() {
    let world = World::new();
    let git = |args: &[&str]| world.sandbox.git(&world.worktree, args);
    git(&["switch", "-q", "-c", "factory/t83", "main"]);
    fs::write(world.worktree.join("t83.txt"), "t83\n").expect("write t83");
    git(&["add", "t83.txt"]);
    git(&["commit", "-q", "-m", "feat: t83"]);
    git(&["push", "-q", "origin", "factory/t83"]);
    let t83 = git(&["rev-parse", "HEAD"]).trim().to_owned();
    world.pulls_of(&[("factory/t83", &[("MERGED", "main", &t83)])]);

    world.finish_and_kill(WORKTREE_REMOVE, true);
    assert!(!world.worktree_there(), "the worktree is still there");
    world.git_does("");
    let end = world.restart_and_end();

    assert_eq!(end["tickets"], "factory/t83", "{end}");
    assert_eq!(world.has_branch("factory/t83"), (false, false));
    let noted = world
        .sandbox
        .git(&world.repo, &["for-each-ref", "refs/factory/tickets/"]);
    assert_eq!(noted, "", "a note of the ticket is left");
}

impl World {
    /// Moves the lead's worktree onto a new branch `ticket` cut from main, commits a file on it
    /// and pushes it, its pull request merged: the lead's only work.
    fn on_merged_ticket(&self, ticket: &str) {
        let git = |args: &[&str]| self.sandbox.git(&self.worktree, args);
        git(&["switch", "-q", "-c", ticket, "main"]);
        fs::write(self.worktree.join("t.txt"), "t\n").expect("write the ticket's work");
        git(&["add", "t.txt"]);
        git(&["commit", "-q", "-m", "feat: ticket"]);
        git(&["push", "-q", "origin", ticket]);
        let tip = git(&["rev-parse", "HEAD"]).trim().to_owned();
        self.pulls_of(&[(ticket, &[("MERGED", "main", &tip)])]);
    }

    fn daemon_log(&self) -> String {
        fs::read_to_string(self.sandbox.path("run/factory/daemon.log")).unwrap_or_default()
    }
}

#[test]
fn a_ticket_note_git_will_not_drop_is_named_in_the_log_with_how_to_drop_it() {
    let world = World::new();
    world.on_merged_ticket("factory/cart-t1");
    world.git_does(&format!(
        "{DROPS_NOTE} echo 'fatal: cannot lock ref' >&2; exit 1;; esac"
    ));

    let end = world.finish();

    assert_eq!(end["closed"], "workspace,worktree,branch", "{end}");
    let note = "refs/factory/tickets/factory/cart/factory/cart-t1";
    let log = world.daemon_log();
    assert!(
        log.contains(&format!("git update-ref -d '{note}'")),
        "the log does not say how to drop {note}: {log}"
    );
}

#[test]
fn a_ticket_tip_git_will_not_let_go_is_named_in_the_log_with_how_to_drop_it() {
    let world = World::new();
    world.on_merged_ticket("factory/cart-t1");
    world.git_does(&format!(
        "{DROPS_TICKET_TIP} echo 'fatal: cannot lock ref' >&2; exit 1;; esac"
    ));

    let end = world.finish();

    assert_eq!(end["closed"], "workspace,worktree,branch", "{end}");
    let kept = "refs/factory/deleted/factory/cart-t1";
    let log = world.daemon_log();
    assert!(
        log.contains(&format!("git update-ref -d '{kept}'")),
        "the log does not say how to drop {kept}: {log}"
    );
}

#[test]
fn a_lead_whose_only_work_was_a_ticket_closes_its_branch_though_the_daemon_is_killed_after_the_ticket_went()
 {
    let world = World::new();
    world.on_merged_ticket("factory/t83");

    world.finish_and_kill(At::DropNote, true);
    assert_eq!(world.has_branch("factory/t83"), (false, false));
    assert!(
        world.local_branch(),
        "the lead's branch went with the ticket"
    );
    world.git_does("");
    let end = world.restart_and_end();

    assert_eq!(end["closed"], "workspace,worktree,branch", "{end}");
    assert!(!world.local_branch(), "the lead's branch is still here");
}
