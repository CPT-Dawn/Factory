//! The daily prune's worktrees: one whose work is merged goes a day after its last use, and any
//! that may hold work which is nowhere else stays, work done while the pass runs included.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::lab::{lease_id, owned};
use crate::lab_share::phones;
use crate::prune::{age, app, branches, head, make_hold, open_hold, prunes, put, start, state};
use crate::support::proc::FakeProc;
use crate::support::world::poll_until;
use crate::support::{COMMITTER, Run, Sandbox, finish, run, spawn};

/// App, with worktrees under the sandbox's herdr worktrees root.
struct Repo {
    sandbox: Sandbox,
    app: PathBuf,
}

impl Repo {
    fn new() -> Repo {
        Repo::of(Sandbox::new())
    }

    fn of(sandbox: Sandbox) -> Repo {
        start(&sandbox);
        let app = app(&sandbox, &json!([]));
        fs::write(app.join(".gitignore"), "target/\nnode_modules/\n").unwrap();
        fs::write(app.join("read.me"), "read me").unwrap();
        let repo = Repo { sandbox, app };
        repo.commit(&repo.app, "chore: files", 72);
        repo.ago(&repo.app, 72, &["push", "-q", "origin", "main"]);
        repo
    }

    fn ago(&self, dir: &Path, hours: u64, args: &[&str]) -> String {
        self.sandbox.git_ago(dir, hours, args)
    }

    fn commit(&self, dir: &Path, subject: &str, hours: u64) {
        self.ago(dir, hours, &["add", "-A"]);
        self.ago(dir, hours, &["commit", "-q", "-m", subject]);
    }

    fn root(&self) -> PathBuf {
        self.sandbox.path("home/.herdr/worktrees/App")
    }

    /// A worktree at `path` cut from `origin/main` three days ago, on a new branch or, with none,
    /// detached.
    fn cut_at(&self, path: &Path, branch: Option<&str>) {
        let at = path.to_str().unwrap();
        let mut args = vec!["worktree", "add", "-q"];
        match branch {
            Some(branch) => args.extend(["--no-track", "-b", branch]),
            None => args.push("--detach"),
        }
        args.extend([at, "origin/main"]);
        self.ago(&self.app, 72, &args);
        age(path, 3);
    }

    /// The worktree `name` under the root, detached at `origin/main`'s commit and unused for days.
    fn detached(&self, name: &str) -> PathBuf {
        let path = self.root().join(name);
        self.cut_at(&path, None);
        path
    }

    /// The worktree `name` under the root on a branch of that name, with a commit of its own.
    fn branched(&self, name: &str) -> PathBuf {
        let path = self.root().join(name);
        self.cut_at(&path, Some(name));
        fs::write(path.join(format!("{name}.txt")), name).unwrap();
        self.commit(&path, name, 48);
        age(&path, 2);
        path
    }

    /// A [`Repo::branched`] worktree that a merge commit brought into origin's main.
    fn merged(&self, name: &str) -> PathBuf {
        let path = self.branched(name);
        let merge = ["merge", "-q", "--no-ff", "-m", "merge", name];
        self.ago(&self.app, 48, &merge);
        self.ago(&self.app, 48, &["push", "-q", "origin", "main"]);
        path
    }

    /// Has GitHub list `pulls` for App, each a branch, its last commit and whether it is open or
    /// was merged a day ago, and the daemon's stats read them.
    fn pulls(&self, pulls: &[(&str, &str, bool)]) {
        let moment = |hours: i64| {
            (jiff::Timestamp::now() - jiff::SignedDuration::from_hours(hours)).to_string()
        };
        let of = |(number, (branch, sha, open)): (usize, &(&str, &str, bool))| {
            let ended = (!open).then(|| moment(24));
            json!({
                "number": number + 1,
                "state": if *open { "open" } else { "closed" },
                "created_at": moment(72),
                "merged_at": ended,
                "closed_at": ended,
                "head": {"ref": branch, "sha": sha, "repo": {"full_name": "CPT-Dawn/App"}},
                "base": {"repo": {"full_name": "CPT-Dawn/App"}},
            })
        };
        let listed: Vec<Value> = pulls.iter().enumerate().map(of).collect();
        put(&self.sandbox, "pulls.json", &json!(listed).to_string());
        let out = self.sandbox.factory(&["stats", "collect"]);
        assert_eq!(out.code, 0, "{out:?}");
    }

    /// The names of the worktrees git lists beside the main checkout, in order.
    fn listed(&self) -> Vec<String> {
        let listed = self
            .sandbox
            .git(&self.app, &["worktree", "list", "--porcelain"]);
        let paths = listed.lines().filter_map(|l| l.strip_prefix("worktree "));
        let mut names: Vec<String> = paths
            .skip(1)
            .map(|path| path.rsplit('/').next().unwrap().to_owned())
            .collect();
        names.sort();
        names
    }

    /// Runs a pass now: the names of the worktrees it says it removed, and what it could not do.
    fn prune(&self) -> (Vec<String>, Vec<String>) {
        said(&self.sandbox.factory(&["prune", "--json"]))
    }
}

fn said(out: &Run) -> (Vec<String>, Vec<String>) {
    let said: Value = serde_json::from_str(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"));
    let name = |w: &Value| {
        w["path"]
            .as_str()
            .unwrap()
            .rsplit('/')
            .next()
            .unwrap()
            .to_owned()
    };
    let removed = said["worktrees"]
        .as_array()
        .unwrap()
        .iter()
        .map(name)
        .collect();
    let why = |f: &Value| f.as_str().unwrap().to_owned();
    (
        removed,
        said["failed"].as_array().unwrap().iter().map(why).collect(),
    )
}

fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(|&name| name.to_owned()).collect()
}

#[test]
fn a_merged_worktree_goes_a_day_after_its_last_use_and_its_branch_after_it() {
    let repo = Repo::new();
    let done = repo.merged("done");
    let commit = head(&repo.sandbox, &done, "HEAD");
    let detached = repo.detached("looked");
    let main = head(&repo.sandbox, &detached, "HEAD");
    // Files git ignores go with it, and so does what an install wrote today.
    put(
        &repo.sandbox,
        "home/.herdr/worktrees/App/done/target/app.bin",
        "12345",
    );
    age(&done, 2);
    fs::create_dir(done.join("node_modules")).unwrap();
    fs::write(done.join("node_modules/dep.js"), "123").unwrap();
    fs::File::open(&done)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(48 * 3600))
        .unwrap();
    let held = |path: &Path, more: u64| -> u64 {
        let of = |name: &str| fs::metadata(path.join(name)).unwrap().len();
        more + of(".git") + of(".gitignore") + of("read.me")
    };
    let (done_bytes, looked_bytes) = (held(&done, 4 + 5 + 3), held(&detached, 4));

    let out = repo.sandbox.factory(&["prune"]);

    let bytes = done_bytes + looked_bytes;
    assert_eq!(
        out.stdout,
        format!(
            "removed 0 entries (0 bytes), 0 big files (0 bytes), 2 worktrees ({bytes} bytes) and 1 branch\n"
        ),
        "{out:?}"
    );
    assert_eq!(repo.listed(), names(&[]));
    assert!(!done.exists() && !detached.exists());
    assert_eq!(branches(&repo.sandbox, &repo.app), ["main"]);
    let events = prunes(&repo.sandbox, 1);
    assert_eq!(
        events[0]["worktrees"],
        json!([
            {"repo": "App", "path": done, "branch": "done", "commit": commit, "bytes": done_bytes},
            {"repo": "App", "path": detached, "branch": null, "commit": main, "bytes": looked_bytes},
        ])
    );
    assert_eq!(
        events[0]["branches"],
        json!([{"repo": "App", "branch": "done", "commit": commit}])
    );
}

#[test]
fn a_squash_merged_worktree_goes_and_its_branch_keeps_the_commits() {
    let repo = Repo::new();
    let wt = repo.branched("squashed");
    repo.pulls(&[("squashed", &head(&repo.sandbox, &wt, "HEAD"), false)]);

    assert_eq!(repo.prune(), (names(&["squashed"]), names(&[])));

    assert_eq!(repo.listed(), names(&[]));
    assert_eq!(branches(&repo.sandbox, &repo.app), ["main", "squashed"]);
}

#[test]
fn a_dry_run_names_the_worktree_and_the_branch_it_would_free_and_removes_neither() {
    let repo = Repo::new();
    let done = repo.merged("done");
    let commit = head(&repo.sandbox, &done, "HEAD");

    let out = repo.sandbox.factory(&["prune", "--dry-run"]);

    assert!(out.stdout.contains(" 1 worktree ("), "{out:?}");
    let listed = fs::read_to_string(repo.sandbox.path(state("prune-dry-run.txt"))).unwrap();
    let lines: Vec<&str> = listed.lines().collect();
    assert_eq!(lines.len(), 2, "{listed}");
    assert!(lines[0].starts_with("worktree\t"), "{listed}");
    assert!(lines[0].ends_with(done.to_str().unwrap()), "{listed}");
    assert_eq!(lines[1], format!("branch\t{commit}\tApp: done"));
    assert_eq!(repo.listed(), names(&["done"]));
    assert!(done.join("done.txt").exists());
}

#[test]
fn a_worktree_with_work_that_is_nowhere_else_or_in_use_stays() {
    let repo = Repo::new();
    let git = |dir: &Path, hours, args: &[&str]| repo.ago(dir, hours, args);
    repo.merged("gone");

    let edited = repo.merged("edited");
    fs::write(edited.join("read.me"), "changed").unwrap();
    let staged = repo.merged("staged");
    fs::write(staged.join("read.me"), "changed").unwrap();
    git(&staged, 48, &["add", "-A"]);
    let untracked = repo.detached("untracked");
    fs::write(untracked.join("notes.txt"), "mine").unwrap();
    // Git is told to hide the untracked file and not to look at the changed one.
    let hidden = repo.merged("hidden");
    git(&hidden, 48, &["update-index", "--skip-worktree", "read.me"]);
    fs::write(hidden.join("read.me"), "changed").unwrap();
    git(
        &repo.app,
        48,
        &["config", "status.showUntrackedFiles", "no"],
    );

    // A rebase set an uncommitted change aside, and its worktree looks clean at main's commit.
    let rebasing = repo.detached("rebasing");
    git(&rebasing, 48, &["checkout", "-q", "HEAD^"]);
    fs::write(rebasing.join("mine.txt"), "mine").unwrap();
    git(&rebasing, 48, &["add", "-A"]);
    let rebase = [
        "-c",
        "sequence.editor=echo break >",
        "rebase",
        "-q",
        "-i",
        "--autostash",
        "origin/main",
    ];
    git(&rebasing, 48, &rebase);

    // Commits nobody pushed: on the branch, on no branch, and left behind by a checkout.
    repo.branched("unmerged");
    let looked = repo.detached("looked");
    git(&looked, 48, &["checkout", "-q", "--detach", "unmerged"]);
    let loose = repo.detached("loose");
    git(
        &loose,
        48,
        &["commit", "-q", "--allow-empty", "-m", "loose"],
    );
    let behind = repo.detached("behind");
    git(
        &behind,
        49,
        &["commit", "-q", "--allow-empty", "-m", "behind"],
    );
    git(&behind, 48, &["checkout", "-q", "origin/main"]);
    // Two whose pull request was merged after the commit, and never had it, or is an older one's.
    let ahead = repo.branched("ahead");
    let pushed = head(&repo.sandbox, &ahead, "HEAD");
    git(
        &ahead,
        47,
        &["commit", "-q", "--allow-empty", "-m", "ahead"],
    );
    repo.cut_at(&repo.root().join("again"), Some("again"));
    let open = repo.merged("open");
    let open = head(&repo.sandbox, &open, "HEAD");
    repo.pulls(&[
        ("open", &open, true),
        ("ahead", &pushed, false),
        ("again", &pushed, false),
    ]);

    repo.cut_at(&repo.root().join("fresh"), Some("fresh"));
    let moved = repo.detached("moved");
    git(&moved, 23, &["checkout", "-q", "HEAD^"]);
    repo.merged("built");
    put(
        &repo.sandbox,
        "home/.herdr/worktrees/App/built/target/log",
        "",
    );
    let locked = repo.detached("locked");
    git(
        &repo.app,
        48,
        &["worktree", "lock", locked.to_str().unwrap()],
    );
    let outer = repo.detached("outer");
    repo.cut_at(&outer.join("target/inner"), Some("inner"));
    repo.cut_at(&repo.sandbox.path("wt/elsewhere"), None);
    let busy = repo.detached("busy");
    fs::create_dir(busy.join("target")).unwrap();
    let mut sleep = repo.sandbox.command("sleep", &["60"]);
    sleep.current_dir(busy.join("target"));
    let mut sleep = spawn(sleep);

    // So that each stays for its own reason, not for a file written as it was made.
    for worktree in fs::read_dir(repo.root()).unwrap() {
        let worktree = worktree.unwrap();
        if worktree.file_name() != "built" {
            age(&worktree.path(), 2);
        }
    }

    let kept = [
        "again",
        "ahead",
        "behind",
        "built",
        "busy",
        "edited",
        "elsewhere",
        "fresh",
        "hidden",
        "inner",
        "locked",
        "looked",
        "loose",
        "moved",
        "open",
        "outer",
        "rebasing",
        "staged",
        "unmerged",
        "untracked",
    ];
    let all: Vec<&str> = kept.iter().copied().chain(["gone"]).collect();
    let mut all = names(&all);
    all.sort();
    assert_eq!(repo.listed(), all);

    let pruned = repo.prune();

    sleep.kill().unwrap();
    sleep.wait().unwrap();
    assert_eq!(pruned, (names(&["gone"]), names(&[])));
    assert_eq!(repo.listed(), names(&kept));
    assert_eq!(
        fs::read_to_string(untracked.join("notes.txt")).unwrap(),
        "mine"
    );

    // Nothing but the process kept that one.
    assert_eq!(repo.prune().0, names(&["busy"]));
}

#[test]
fn a_worktree_with_a_lease_stays_until_it_is_released() {
    let (sandbox, _world) = phones(1);
    // The world's git takes no folder for a repository.
    fs::remove_file(sandbox.path("bin/git")).unwrap();
    let repo = Repo::of(sandbox);
    let wt = repo.detached("leased");
    lease_id(&owned(&repo.sandbox, &wt, &["acquire"]));

    assert_eq!(repo.prune(), (names(&[]), names(&[])));
    assert_eq!(repo.listed(), names(&["leased"]));

    let out = owned(&repo.sandbox, &wt, &["release"]);
    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(repo.prune().0, names(&["leased"]));
}

/// Runs a pass over `repo`, whose one finished worktree is at `wt`, and does `judged` once it was
/// judged for the first time, and `going` once it was judged again and git is about to remove it.
fn raced(
    repo: &Repo,
    wt: &Path,
    judged: impl FnOnce(),
    going: impl FnOnce(),
) -> (Vec<String>, Vec<String>) {
    let hold = make_hold(&repo.sandbox);
    let git_dir = repo.sandbox.git(wt, &["rev-parse", "--absolute-git-dir"]);
    let held_head = Path::new(git_dir.trim()).join("HEAD.lock");
    let mut cmd = repo.sandbox.factory_command(&["prune", "--json"]);
    cmd.env("FACTORY_PRUNE_HOLD", &hold);
    let mut pass = spawn(cmd);

    let mut held = None;
    let reached = poll_until(|| {
        held = open_hold(&hold);
        held.is_some()
    });
    assert!(reached, "the pass never judged the worktree");
    judged();
    drop(held);
    let mut held = None;
    // The pass may end here, when it finds what `judged` did.
    let again = poll_until(|| {
        if held_head.exists() {
            held = open_hold(&hold);
        }
        held.is_some() || pass.try_wait().unwrap().is_some()
    });
    assert!(again, "the pass neither ended nor went on");
    if held.is_some() {
        going();
    }
    drop(held);
    said(&finish(pass))
}

#[test]
fn work_done_between_the_first_look_and_the_second_stays() {
    for work in [
        "commit",
        "commit on a branch",
        "file",
        "ignored file",
        "lock",
    ] {
        let repo = Repo::new();
        let wt = match work {
            "commit on a branch" => repo.merged("taken"),
            _ => repo.detached("taken"),
        };
        let act = || match work {
            "file" => fs::write(wt.join("new.txt"), "new").unwrap(),
            "ignored file" => {
                fs::create_dir(wt.join("target")).unwrap();
                fs::write(wt.join("target/new.txt"), "new").unwrap();
            }
            "lock" => {
                repo.ago(&repo.app, 0, &["worktree", "lock", wt.to_str().unwrap()]);
            }
            // Dated as the last use was, so that only the commit itself tells.
            _ => {
                repo.ago(&wt, 48, &["commit", "-q", "--allow-empty", "-m", "new"]);
            }
        };

        let pruned = raced(&repo, &wt, act, || panic!("{work}: it was about to go"));

        assert_eq!(pruned, (names(&[]), names(&[])), "{work}");
        assert_eq!(repo.listed(), names(&["taken"]), "{work}");
        assert!(wt.join("read.me").exists(), "{work}");
    }
}

#[test]
fn work_done_after_the_second_look_stays() {
    let commit = |repo: &Repo, wt: &Path| -> Run {
        let mut cmd = repo.sandbox.command("git", &COMMITTER);
        cmd.args(["commit", "-q", "-m", "new"]).current_dir(wt);
        run(cmd)
    };
    for work in ["change", "file", "commit", "commit on a branch"] {
        let repo = Repo::new();
        // Git's own look would leave untracked files out.
        repo.ago(
            &repo.app,
            48,
            &["config", "status.showUntrackedFiles", "no"],
        );
        let wt = match work {
            "commit on a branch" => repo.merged("taken"),
            _ => repo.detached("taken"),
        };
        let before = head(&repo.sandbox, &wt, "HEAD");
        let file = wt.join(if work == "change" {
            "read.me"
        } else {
            "new.txt"
        });
        let act = || {
            fs::write(&file, "new").unwrap();
            if work.starts_with("commit") {
                repo.ago(&wt, 0, &["add", "-A"]);
                let out = commit(&repo, &wt);
                assert_ne!(out.code, 0, "{work}: a commit landed unseen: {out:?}");
            }
        };

        let (removed, failed) = raced(&repo, &wt, || {}, act);

        assert_eq!(removed, names(&[]), "{work}");
        assert!(
            failed.len() == 1
                && failed[0].contains("App's worktree")
                && failed[0].contains("git status"),
            "{work}: {failed:?}"
        );
        assert_eq!(repo.listed(), names(&["taken"]), "{work}");
        assert_eq!(fs::read_to_string(&file).unwrap(), "new", "{work}");
        // The pass let go of it: the work goes on.
        repo.ago(&wt, 0, &["add", "-A"]);
        let out = commit(&repo, &wt);
        assert_eq!(out.code, 0, "{work}: {out:?}");
        assert_eq!(head(&repo.sandbox, &wt, "HEAD^"), before, "{work}");
    }
}

#[test]
fn a_worktree_stays_when_an_answer_about_it_cannot_be_read() {
    // The pull requests: what depends on them stays, and the detached one does not.
    let repo = Repo::new();
    repo.merged("branched");
    repo.detached("detached");
    fs::remove_file(repo.sandbox.path(state("metrics.db"))).unwrap();
    let (removed, failed) = repo.prune();
    assert_eq!(removed, names(&["detached"]));
    assert!(
        failed[0].contains("branched") && failed[0].contains("factory stats collect"),
        "{failed:?}"
    );
    assert_eq!(repo.listed(), names(&["branched"]));

    let kept = |repo: &Repo, why: &str| {
        let (removed, failed) = repo.prune();
        assert_eq!(removed, names(&[]), "{why}");
        // It names what to do next too.
        assert!(
            failed.len() == 1 && failed[0].contains(why) && failed[0].contains("; "),
            "{why}: {failed:?}"
        );
        assert_eq!(repo.listed(), names(&["wt"]), "{why}");
    };

    // A process table that shows nobody, not even this pass.
    let sandbox = Sandbox::new();
    let procs = FakeProc::new(&sandbox);
    let repo = Repo::of(sandbox.env("FACTORY_PROC_DIR", procs.root()));
    repo.detached("wt");
    kept(&repo, "proc");

    let repo = Repo::new();
    let wt = repo.detached("wt");
    crate::support::stop_daemon(&repo.sandbox);
    for name in ["lab.db", "lab.db-wal", "lab.db-shm"] {
        let _ = fs::remove_file(repo.sandbox.path(state(name)));
    }
    kept(&repo, "lab.db");
    assert!(!repo.sandbox.path(state("lab.db")).exists());
    start(&repo.sandbox);

    fs::create_dir(wt.join("target")).unwrap();
    age(&wt, 2);
    let mode =
        |mode| fs::set_permissions(wt.join("target"), fs::Permissions::from_mode(mode)).unwrap();
    mode(0o000);
    kept(&repo, "can be read");
    mode(0o700);

    let root = |mode| fs::set_permissions(repo.root(), fs::Permissions::from_mode(mode)).unwrap();
    root(0o000);
    kept(&repo, "check the permissions");
    root(0o700);

    // A git command at work in it, or one that was killed there.
    let git_dir = repo.sandbox.git(&wt, &["rev-parse", "--absolute-git-dir"]);
    let lock = Path::new(git_dir.trim()).join("HEAD.lock");
    fs::write(&lock, "").unwrap();
    kept(&repo, "HEAD.lock");
    assert!(lock.exists());
    fs::remove_file(&lock).unwrap();

    let index = Path::new(git_dir.trim()).join("index");
    let tracked = fs::read(&index).unwrap();
    fs::write(&index, "garbage").unwrap();
    kept(&repo, "run `git status` in it");
    fs::write(&index, tracked).unwrap();

    // Without a reflog, nothing says when it was last used.
    let reflog = Path::new(git_dir.trim()).join("logs/HEAD");
    let entries = fs::read(&reflog).unwrap();
    fs::remove_file(&reflog).unwrap();
    assert_eq!(repo.prune(), (names(&[]), names(&[])));
    assert_eq!(repo.listed(), names(&["wt"]));
    fs::write(&reflog, entries).unwrap();
    assert_eq!(repo.prune(), (names(&["wt"]), names(&[])));
}
