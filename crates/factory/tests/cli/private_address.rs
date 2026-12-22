//! The private-address guard once it is on: what a commit or a push adds is checked, and what
//! it does not add is let through. Every address here is made up.

use std::fs;
use std::path::{Path, PathBuf};

use crate::hook::{
    OWNER, allowed, bash_in, commit_file, leak_config, pre_tool, reason_of, repo_with_a_remote,
};
use crate::support::Sandbox;

/// A sandbox with the guard on, and its repo.
fn guarded() -> (Sandbox, PathBuf) {
    let sandbox = Sandbox::new();
    leak_config(&sandbox);
    let repo = sandbox.repo();
    (sandbox, repo)
}

/// A guarded sandbox whose repo has a remote, `origin`, with its branches.
fn guarded_with_a_remote() -> (Sandbox, PathBuf) {
    let sandbox = Sandbox::new();
    leak_config(&sandbox);
    let repo = repo_with_a_remote(&sandbox);
    (sandbox, repo)
}

fn put(repo: &Path, file: &str, content: impl AsRef<[u8]>) {
    fs::write(repo.join(file), content).unwrap();
}

fn stage(sandbox: &Sandbox, repo: &Path, file: &str, content: impl AsRef<[u8]>) {
    put(repo, file, content);
    sandbox.git(repo, &["add", file]);
}

/// What the hook says of `command` run in `repo`: a refusal, which never names the address.
#[track_caller]
fn refused(sandbox: &Sandbox, repo: &Path, command: &str) -> String {
    let reason = reason_of(&pre_tool(sandbox, &bash_in(repo, command)));
    assert!(!reason.to_lowercase().contains(OWNER), "{reason}");
    assert!(!reason.contains('\n'), "{reason}");
    reason
}

#[track_caller]
fn passes(sandbox: &Sandbox, repo: &Path, command: &str) {
    allowed(&pre_tool(sandbox, &bash_in(repo, command)));
}

const COMMIT: &str = "git commit -m 'feat: x'";

#[test]
fn a_longer_address_that_holds_a_listed_one_passes() {
    let (sandbox, repo) = guarded();
    for other in [
        format!("awesome{OWNER}"),
        format!("first.{OWNER}"),
        format!("mail-{OWNER}"),
        format!("{OWNER}.au"),
        format!("{OWNER}ated"),
        format!("{OWNER}-old.test"),
    ] {
        stage(&sandbox, &repo, "notes.txt", format!("{other}\n"));

        passes(&sandbox, &repo, COMMIT);
    }
}

#[test]
fn a_listed_address_is_found_whatever_surrounds_it_and_whatever_its_case() {
    let (sandbox, repo) = guarded();
    for text in [
        OWNER.to_owned(),
        OWNER.to_uppercase(),
        format!("<{OWNER}>."),
        format!("mailto:{OWNER}?subject=hi"),
        format!("email={OWNER}"),
        format!(r#"{{"body":"hi\n{OWNER}"}}"#),
        format!("-- {OWNER}"),
        format!("+{OWNER}"),
    ] {
        stage(&sandbox, &repo, "notes.txt", format!("{text}\n"));

        let reason = refused(&sandbox, &repo, COMMIT);

        assert!(reason.contains("notes.txt:1"), "{text}: {reason}");
    }
}

#[test]
fn a_refusal_names_the_repo_the_file_and_the_line() {
    let (sandbox, repo) = guarded();
    stage(&sandbox, &repo, "a.txt", format!("a\nb\n{OWNER}\n"));

    let reason = refused(&sandbox, &repo, COMMIT);

    assert!(reason.starts_with("repo: "), "{reason}");
    assert!(reason.contains("a.txt:3"), "{reason}");
}

#[test]
fn an_address_in_a_binary_file_is_found() {
    let (sandbox, repo) = guarded_with_a_remote();
    let blob = [b"\0\x01\x02".as_slice(), OWNER.as_bytes(), b"\0\xff"].concat();
    stage(&sandbox, &repo, "data.bin", &blob);

    assert!(refused(&sandbox, &repo, COMMIT).contains("data.bin"));

    sandbox.git(&repo, &["commit", "-q", "-m", "feat: data"]);
    assert!(refused(&sandbox, &repo, "git push origin work").contains("data.bin"));
}

#[test]
fn a_diff_the_config_reshapes_hides_nothing() {
    let (sandbox, repo) = guarded();
    for (key, value) in [
        ("diff.noprefix", "true"),
        ("diff.mnemonicPrefix", "true"),
        ("diff.relative", "true"),
        ("color.ui", "always"),
        // A converter that shows nothing of the file.
        ("diff.hide.textconv", "true"),
    ] {
        sandbox.git(&repo, &["config", key, value]);
    }
    put(&repo, ".gitattributes", "*.txt diff=hide\n");
    fs::create_dir(repo.join("sub")).unwrap();
    stage(&sandbox, &repo, "a.txt", format!("{OWNER}\n"));

    let from_below = refused(&sandbox, &repo.join("sub"), COMMIT);

    assert!(from_below.contains("a.txt:1"), "{from_below}");
}

#[test]
fn moving_or_editing_what_already_holds_the_address_passes() {
    let (sandbox, repo) = guarded();
    let named = format!("{OWNER}.vcf");
    commit_file(&sandbox, &repo, "old.txt", &format!("one\ntwo\n{OWNER}\n"));
    commit_file(&sandbox, &repo, &named, "card\n");
    sandbox.git(&repo, &["config", "diff.renames", "false"]);

    sandbox.git(&repo, &["mv", "old.txt", "new.txt"]);
    stage(&sandbox, &repo, &named, "card\nmore\n");

    passes(&sandbox, &repo, COMMIT);
}

#[test]
fn a_fix_the_command_stages_itself_is_judged_by_what_it_stages() {
    let (sandbox, repo) = guarded();
    stage(&sandbox, &repo, "a.txt", format!("{OWNER}\n"));
    put(&repo, "a.txt", "fixed\n");

    passes(&sandbox, &repo, "git add a.txt && git commit -m x");
    passes(&sandbox, &repo, "git add -A && git commit -m x");
    // Without the add, the commit takes what is staged.
    refused(&sandbox, &repo, COMMIT);
}

#[test]
fn a_commit_of_named_paths_takes_nothing_else_that_is_staged() {
    let (sandbox, repo) = guarded();
    stage(&sandbox, &repo, "staged.txt", format!("{OWNER}\n"));
    put(&repo, "a.txt", "changed\n");

    passes(&sandbox, &repo, "git commit -m x a.txt");
    passes(&sandbox, &repo, "git commit -m x -- a.txt");
    refused(&sandbox, &repo, "git commit -m x -i a.txt");
    refused(&sandbox, &repo, "git commit -m x --include a.txt");
}

#[test]
fn a_forced_add_of_an_ignored_file_is_checked() {
    let (sandbox, repo) = guarded();
    stage(&sandbox, &repo, ".gitignore", "secret.env\n");
    put(&repo, "secret.env", format!("MAIL={OWNER}\n"));

    passes(&sandbox, &repo, "git add . && git commit -m x");
    for command in [
        "git add -f secret.env && git commit -m x",
        "git add --force . && git commit -m x",
    ] {
        assert!(refused(&sandbox, &repo, command).contains("secret.env"));
    }
}

/// Leaves the repo in the middle of merging `side` into `work`, both with a new commit and
/// `side`'s holding the address.
fn merging(sandbox: &Sandbox, repo: &Path) {
    sandbox.git(repo, &["checkout", "-q", "-b", "side"]);
    commit_file(sandbox, repo, "theirs.txt", &format!("{OWNER}\n"));
    sandbox.git(repo, &["checkout", "-q", "work"]);
    commit_file(sandbox, repo, "ours.txt", "ours\n");
    sandbox.git(repo, &["merge", "-q", "--no-ff", "--no-commit", "side"]);
}

#[test]
fn a_merge_commit_is_judged_by_what_neither_side_has() {
    let (sandbox, repo) = guarded();
    merging(&sandbox, &repo);

    passes(&sandbox, &repo, "git commit -m 'merge: side'");

    stage(&sandbox, &repo, "ours.txt", format!("ours\n{OWNER}\n"));
    assert!(refused(&sandbox, &repo, "git commit -m x").contains("ours.txt:2"));
}

#[test]
fn a_merge_beside_a_large_binary_file_is_judged_the_same() {
    let (sandbox, repo) = guarded();
    sandbox.git(&repo, &["checkout", "-q", "-b", "side"]);
    let picture = b"\x89PNG\xff\0\n".repeat(300_000);
    stage(&sandbox, &repo, "hero.png", &picture);
    sandbox.git(&repo, &["commit", "-q", "-m", "feat: hero"]);
    sandbox.git(&repo, &["checkout", "-q", "work"]);
    commit_file(&sandbox, &repo, "ours.txt", "ours\n");
    sandbox.git(&repo, &["merge", "-q", "--no-ff", "--no-commit", "side"]);

    passes(&sandbox, &repo, "git commit -m 'merge: side'");

    // Only the diff against this side holds the picture, whose bytes are no UTF-8.
    stage(&sandbox, &repo, "café.txt", format!("Owner — {OWNER}\n"));
    assert!(refused(&sandbox, &repo, "git commit -m x").contains("café.txt:1"));
}

#[test]
fn a_message_file_that_is_not_all_utf_8_is_read() {
    let (sandbox, repo) = guarded();
    stage(&sandbox, &repo, "a.txt", "clean\n");
    let message = [b"feat: caf\xe9\n\nfrom ".as_slice(), OWNER.as_bytes()].concat();
    put(&repo, "message.txt", message);

    let reason = refused(&sandbox, &repo, "git commit -F message.txt");

    assert!(reason.contains("message"), "{reason}");
}

#[test]
fn an_add_that_reads_its_paths_from_a_file_is_checked() {
    let (sandbox, repo) = guarded();
    put(&repo, "notes.txt", format!("{OWNER}\n"));
    put(&repo, "paths.txt", "notes.txt\n");
    for command in [
        "git add --pathspec-from-file paths.txt && git commit -m x",
        "git add --pathspec-from-file=paths.txt && git commit -m x",
    ] {
        let reason = refused(&sandbox, &repo, command);

        assert!(reason.contains("notes.txt:1"), "{command}: {reason}");
    }
}

#[test]
fn an_address_in_the_commit_message_or_a_named_author_is_refused() {
    let (sandbox, repo) = guarded();
    stage(&sandbox, &repo, "a.txt", "clean\n");
    put(&repo, "message.txt", format!("feat: x\n\nfrom {OWNER}\n"));
    for command in [
        format!("git commit -m 'feat: mail {OWNER}'"),
        format!("git commit -am'mail {OWNER}'"),
        format!("git commit --message='mail {OWNER}'"),
        format!("git commit -m x --trailer 'Co-authored-by: Me <{OWNER}>'"),
        format!("git commit -m x --author='Me <{OWNER}>'"),
        format!("git commit -m \"$(cat <<'EOF'\nfeat: x\n\nfrom {OWNER}\nEOF\n)\""),
        format!("git commit -F - <<'EOF'\nfrom {OWNER}\nEOF"),
        "git commit -F message.txt".to_owned(),
        "git commit --file=message.txt".to_owned(),
    ] {
        refused(&sandbox, &repo, &command);
    }
    // The address elsewhere in the line is not in the commit.
    passes(
        &sandbox,
        &repo,
        &format!("rg -n {OWNER} . ; git commit -m x"),
    );
}

#[test]
fn a_private_committer_or_author_identity_is_refused() {
    let (sandbox, repo) = guarded();
    stage(&sandbox, &repo, "a.txt", "clean\n");
    sandbox.git(&repo, &["config", "user.name", "Test"]);
    sandbox.git(&repo, &["config", "user.email", OWNER]);

    let reason = refused(&sandbox, &repo, COMMIT);
    assert!(reason.contains("author"), "{reason}");
    refused(
        &sandbox,
        &repo,
        "git commit -m x --author='A <a@example.invalid>'",
    );
    passes(
        &sandbox,
        &repo,
        "git -c user.email=public@example.invalid commit -m x",
    );

    sandbox.git(&repo, &["config", "user.email", "public@example.invalid"]);
    passes(&sandbox, &repo, COMMIT);
    for command in [
        format!("GIT_AUTHOR_EMAIL={OWNER} git commit -m x"),
        format!("GIT_COMMITTER_EMAIL={OWNER} git commit -m x"),
        format!("git -c user.email={OWNER} commit -m x"),
    ] {
        refused(&sandbox, &repo, &command);
    }
}

#[test]
fn an_identity_the_command_exports_is_the_one_checked() {
    let (sandbox, repo) = guarded();
    stage(&sandbox, &repo, "a.txt", "clean\n");
    sandbox.git(&repo, &["config", "user.name", "Test"]);
    sandbox.git(&repo, &["config", "user.email", "public@example.invalid"]);
    let config =
        format!("GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=user.email GIT_CONFIG_VALUE_0={OWNER}");
    for command in [
        format!("export GIT_AUTHOR_EMAIL={OWNER} && git commit -m x"),
        format!("export GIT_COMMITTER_EMAIL='{OWNER}'; git commit -m x"),
        format!("GIT_AUTHOR_EMAIL={OWNER}; export GIT_AUTHOR_EMAIL; git commit -m x"),
        format!("declare -x GIT_AUTHOR_EMAIL={OWNER}\ngit commit -m x"),
        format!("export GIT_AUTHOR_EMAIL={OWNER}; bash -c 'git commit -m x'"),
        format!("{config} git commit -m x"),
        format!("export {config}; git commit -m x"),
        format!("GIT_CONFIG_PARAMETERS=\"'user.email={OWNER}'\" git commit -m x"),
    ] {
        let reason = refused(&sandbox, &repo, &command);

        assert!(reason.contains("this commit's "), "{command}: {reason}");
    }
    for command in [
        // What a child shell exports, and what this one drops or keeps to itself, git never sees.
        format!("(export GIT_AUTHOR_EMAIL={OWNER}); git commit -m x"),
        format!("export GIT_AUTHOR_EMAIL={OWNER}; unset GIT_AUTHOR_EMAIL; git commit -m x"),
        format!("GIT_AUTHOR_EMAIL={OWNER}; git commit -m x"),
        format!(
            "export GIT_AUTHOR_EMAIL={OWNER}; GIT_AUTHOR_EMAIL=a@example.invalid git commit -m x"
        ),
    ] {
        passes(&sandbox, &repo, &command);
    }
}

#[test]
fn a_repository_the_command_exports_is_the_one_checked() {
    let (sandbox, repo) = guarded();
    let other = sandbox.path("other");
    fs::create_dir(&other).unwrap();
    sandbox.git(&other, &["init", "-q", "-b", "main"]);
    stage(&sandbox, &other, "notes.txt", format!("{OWNER}\n"));
    let git_dir = other.join(".git");

    let reason = refused(
        &sandbox,
        &repo,
        &format!("export GIT_DIR={}; git commit -m x", git_dir.display()),
    );

    assert!(reason.contains("notes.txt:1"), "{reason}");
}

#[test]
fn what_the_remote_already_has_on_another_branch_is_not_sent_again() {
    let (sandbox, repo) = guarded_with_a_remote();
    // main has the address on origin; work merges it and pushes.
    sandbox.git(&repo, &["checkout", "-q", "main"]);
    commit_file(&sandbox, &repo, "main.txt", &format!("{OWNER}\n"));
    sandbox.git(&repo, &["push", "-q", "origin", "main"]);
    sandbox.git(&repo, &["checkout", "-q", "work"]);
    commit_file(&sandbox, &repo, "mine.txt", "mine\n");
    sandbox.git(
        &repo,
        &["merge", "-q", "--no-ff", "-m", "merge: main", "main"],
    );

    passes(&sandbox, &repo, "git push origin work");
    passes(&sandbox, &repo, "git push");
}

#[test]
fn a_push_to_another_remote_checks_what_that_remote_lacks() {
    let (sandbox, repo) = guarded_with_a_remote();
    let public = sandbox.path("public.git");
    let public = public.to_str().unwrap();
    sandbox.git(&repo, &["init", "-q", "--bare", public]);
    sandbox.git(&repo, &["remote", "add", "public", public]);
    sandbox.git(&repo, &["push", "-q", "public", "main"]);
    let leak = commit_file(&sandbox, &repo, "notes.txt", &format!("{OWNER}\n"));
    sandbox.git(&repo, &["push", "-q", "origin", "work"]);

    passes(&sandbox, &repo, "git push origin work");
    assert!(refused(&sandbox, &repo, "git push public work").contains(&leak));
}

#[test]
fn a_pushed_commit_is_checked_for_its_author_committer_and_message() {
    for (part, args) in [
        (
            "author",
            vec!["--author", "Me <owner@example.invalid>", "-m", "feat: x"],
        ),
        (
            "message",
            vec!["-m", "feat: x", "-m", "from owner@example.invalid"],
        ),
    ] {
        let (sandbox, repo) = guarded_with_a_remote();
        stage(&sandbox, &repo, "x.txt", "x\n");
        sandbox.git(&repo, &[&["commit", "-q"][..], &args].concat());
        let sha = sandbox.git(&repo, &["rev-parse", "--short", "HEAD"]);

        let reason = refused(&sandbox, &repo, "git push origin work");

        assert!(
            reason.contains(sha.trim()) && reason.contains(part),
            "{part}: {reason}"
        );
    }
    let (sandbox, repo) = guarded_with_a_remote();
    stage(&sandbox, &repo, "x.txt", "x\n");
    // The sandbox's own identity, then the listed address as the committer's.
    let email = format!("user.email={OWNER}");
    sandbox.git(
        &repo,
        &[
            "-c",
            &email,
            "commit",
            "-q",
            "--author",
            "A <a@example.invalid>",
            "-m",
            "x",
        ],
    );
    let reason = refused(&sandbox, &repo, "git push origin work");
    assert!(reason.contains("committer"), "{reason}");
}

#[test]
fn an_annotated_tag_is_checked_for_its_message_and_tagger() {
    let (sandbox, repo) = guarded_with_a_remote();
    let message = format!("release, ask {OWNER}");
    sandbox.git(&repo, &["tag", "-a", "-m", &message, "v1"]);
    let email = format!("user.email={OWNER}");
    sandbox.git(&repo, &["-c", &email, "tag", "-a", "-m", "release", "v2"]);
    sandbox.git(&repo, &["tag", "-a", "-m", "release", "v3"]);

    assert!(refused(&sandbox, &repo, "git push origin v1").contains("v1"));
    assert!(refused(&sandbox, &repo, "git push origin refs/tags/v2").contains("v2"));
    refused(&sandbox, &repo, "git push --tags origin");
    passes(&sandbox, &repo, "git push origin v3");
    passes(&sandbox, &repo, "git push origin work");

    // `--follow-tags` sends the annotated tags its commits reach.
    sandbox.git(&repo, &["tag", "-d", "v1", "v2"]);
    commit_file(&sandbox, &repo, "x.txt", "x\n");
    sandbox.git(&repo, &["tag", "-a", "-m", &message, "v4"]);
    let reason = refused(&sandbox, &repo, "git push --follow-tags origin work");
    assert!(reason.contains("v4"), "{reason}");
}

#[test]
fn an_annotated_tag_of_a_commit_the_remote_has_is_checked_when_it_goes() {
    let (sandbox, repo) = guarded_with_a_remote();
    let message = format!("release, ask {OWNER}");
    sandbox.git(&repo, &["push", "-q", "origin", "work"]);
    sandbox.git(&repo, &["tag", "-a", "-m", &message, "v1"]);
    let checked = |command: &str| {
        let reason = refused(&sandbox, &repo, command);
        assert!(reason.contains("tag v1 "), "{command}: {reason}");
    };

    checked("git push --follow-tags");
    commit_file(&sandbox, &repo, "x.txt", "x\n");
    checked("git push --follow-tags origin work");
    // A tag the line names through a variable, by a pattern, or by a part of its name.
    checked("TAG=v1; git push origin $TAG");
    checked("git push origin 'refs/*:refs/*'");
    checked("git push origin tags/v1");

    passes(&sandbox, &repo, "git push origin work");
    sandbox.git(&repo, &["config", "push.followTags", "true"]);
    checked("git push origin work");
    passes(&sandbox, &repo, "git push --no-follow-tags origin work");
    // A tag that the pushed branch does not reach stays here.
    passes(&sandbox, &repo, "git push origin main");
}

#[test]
fn a_branch_the_command_makes_before_pushing_it_is_checked_as_head() {
    let (sandbox, repo) = guarded_with_a_remote();
    let leak = commit_file(&sandbox, &repo, "notes.txt", &format!("{OWNER}\n"));

    let reason = refused(
        &sandbox,
        &repo,
        "git checkout -b topic && git push -u origin topic",
    );

    assert!(reason.contains(&leak), "{reason}");
}

#[test]
fn a_first_commit_is_checked_whatever_log_show_root_says() {
    let sandbox = Sandbox::new();
    leak_config(&sandbox);
    let repo = sandbox.path("fresh");
    fs::create_dir(&repo).unwrap();
    sandbox.git(&repo, &["init", "-q", "-b", "main"]);
    sandbox.git(&repo, &["config", "log.showRoot", "false"]);
    let leak = commit_file(&sandbox, &repo, "notes.txt", &format!("{OWNER}\n"));

    let reason = refused(
        &sandbox,
        &repo,
        "git push https://example.invalid/r.git main",
    );

    assert!(
        reason.contains(&leak) && reason.contains("notes.txt:1"),
        "{reason}"
    );
}

#[test]
fn a_repo_named_from_the_home_directory_is_found() {
    let (sandbox, repo) = guarded();
    let home = sandbox.path("home");
    std::os::unix::fs::symlink(&repo, home.join("linked")).unwrap();
    stage(&sandbox, &repo, "a.txt", format!("{OWNER}\n"));
    for command in [
        "cd $HOME/linked && git commit -m x",
        "cd \"${HOME}/linked\" && git commit -m x",
        "git -C \"$HOME/linked\" commit -m x",
        "cd /tmp && cd ~/linked && git commit -m x",
        "cd / && git -C ~/linked commit -m x",
    ] {
        assert!(
            refused(&sandbox, &repo, command).contains("a.txt:1"),
            "{command}"
        );
    }
}

#[test]
fn a_worktree_named_with_dash_c_is_checked_for_commit_and_push() {
    let (sandbox, repo) = guarded_with_a_remote();
    let tree = sandbox.path("tree");
    let at = tree.to_str().unwrap();
    sandbox.git(&repo, &["worktree", "add", "-q", "-b", "topic", at]);
    stage(&sandbox, &tree, "notes.txt", format!("{OWNER}\n"));

    let reason = refused(&sandbox, &repo, &format!("git -C {at} commit -m x"));
    assert!(reason.starts_with("repo: "), "{reason}");

    sandbox.git(&tree, &["commit", "-q", "-m", "x"]);
    refused(
        &sandbox,
        &repo,
        &format!("git -C {at} push -u origin topic"),
    );
    passes(&sandbox, &repo, "git push origin work");
}

#[test]
fn a_path_the_hook_cannot_resolve_is_not_named_when_it_has_the_address() {
    let (sandbox, repo) = guarded();
    for command in [
        format!("cd $ROOT/{OWNER} && git commit -m x"),
        format!("git --git-dir=$ROOT/{OWNER} commit -m x"),
    ] {
        let out = pre_tool(&sandbox, &bash_in(&repo, &command));

        assert_eq!((out.code, out.stdout.as_str()), (2, ""), "{out:?}");
        assert!(!out.stderr.contains(OWNER), "{command}: {}", out.stderr);
        assert!(out.stderr.contains("git -C"), "{command}: {}", out.stderr);
    }
}

#[test]
fn a_list_that_is_a_link_to_nothing_refuses_the_commit() {
    let (sandbox, repo) = guarded();
    let list = sandbox.path("home/.local/share/factory/private-addresses");
    fs::remove_file(&list).unwrap();
    std::os::unix::fs::symlink(sandbox.path("gone"), &list).unwrap();

    let reason = refused(&sandbox, &repo, COMMIT);
    assert!(
        reason.contains("private-addresses") && reason.contains("link"),
        "{reason}"
    );

    // The folder it is in can be such a link too.
    let folder = list.parent().unwrap();
    fs::remove_dir_all(folder).unwrap();
    std::os::unix::fs::symlink(sandbox.path("gone"), folder).unwrap();
    refused(&sandbox, &repo, COMMIT);
}

fn fifo(at: &Path) {
    let made = std::process::Command::new("mkfifo").arg(at).status();
    assert!(made.unwrap().success());
}

#[test]
fn a_list_that_is_no_plain_file_refuses_the_commit_and_does_not_block_it() {
    let (sandbox, repo) = guarded();
    let list = sandbox.path("home/.local/share/factory/private-addresses");
    let pipe = sandbox.path("pipe");
    fifo(&pipe);
    fs::remove_file(&list).unwrap();
    std::os::unix::fs::symlink(&pipe, &list).unwrap();

    let reason = refused(&sandbox, &repo, COMMIT);

    assert!(reason.contains("not a plain file"), "{reason}");
}

#[test]
fn a_pipe_named_as_a_repositorys_git_dir_does_not_block_the_hook() {
    let (sandbox, _) = guarded();
    let folder = sandbox.path("piped");
    fs::create_dir(&folder).unwrap();
    fifo(&folder.join(".git"));

    let out = pre_tool(&sandbox, &bash_in(&folder, COMMIT));

    assert_eq!((out.code, out.stdout.as_str()), (2, ""), "{out:?}");
}

#[test]
fn pipes_and_sockets_in_the_working_tree_do_not_block_the_hook() {
    let (sandbox, repo) = guarded();
    fifo(&repo.join("pipe"));
    let _socket = std::os::unix::net::UnixListener::bind(repo.join("socket")).unwrap();
    for (link, to) in [("to-pipe", "pipe"), ("to-zero", "/dev/zero")] {
        std::os::unix::fs::symlink(to, repo.join(link)).unwrap();
    }

    passes(&sandbox, &repo, "git add -A && git commit -m x");
    passes(&sandbox, &repo, "git add -f . && git commit -m x");
    passes(&sandbox, &repo, "git commit -m x -F pipe");
    // git itself refuses a tracked file that became a pipe.
    fs::remove_file(repo.join("a.txt")).unwrap();
    fifo(&repo.join("a.txt"));
    refused(&sandbox, &repo, "git commit -am x");
}

#[test]
fn a_message_with_the_marks_of_the_log_hides_nothing() {
    let (sandbox, repo) = guarded_with_a_remote();
    for forged in [
        format!("\u{1}\u{1}patch\n{OWNER}"),
        format!("\u{1}\u{1}commit 1234567\nA <a@example.invalid>\n{OWNER}"),
        format!("diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +0,0 @@\n-{OWNER}"),
    ] {
        put(&repo, "message.txt", format!("feat: x\n\n{forged}\n"));
        sandbox.git(
            &repo,
            &["commit", "-q", "--allow-empty", "-F", "message.txt"],
        );
        let sha = sandbox.git(&repo, &["rev-parse", "--short", "HEAD"]);

        let reason = refused(&sandbox, &repo, "git push origin work");

        assert!(
            reason.contains(sha.trim()) && reason.contains("in its message"),
            "{forged:?}: {reason}"
        );
        sandbox.git(&repo, &["reset", "-q", "--soft", "HEAD~1"]);
    }
}

#[test]
fn a_file_with_nul_bytes_cannot_pass_for_the_next_commit() {
    let (sandbox, repo) = guarded_with_a_remote();
    let content = format!("a\0b\n\0c\0d\0e\0f\0\n{OWNER}\n");
    let leak = commit_file(&sandbox, &repo, "x.bin", &content);
    commit_file(&sandbox, &repo, "y.txt", "y\n");

    let reason = refused(&sandbox, &repo, "git push origin work");

    assert!(
        reason.contains(&leak) && reason.contains("x.bin:3"),
        "{reason}"
    );
}

#[test]
fn a_path_is_named_whole_whatever_it_holds() {
    let (sandbox, repo) = guarded_with_a_remote();
    fs::create_dir(repo.join("x b")).unwrap();
    for path in ["x b/y.txt", "x b/y b", "tab\there"] {
        put(&repo, path, format!("{OWNER}\n"));
        let shown = path.replace('\t', "\\t");
        let named = |reason: String| assert!(reason.contains(&shown), "{path}: {reason}");

        named(refused(&sandbox, &repo, "git add -A && git commit -m x"));
        sandbox.git(&repo, &["add", "-A"]);
        named(refused(&sandbox, &repo, COMMIT));
        sandbox.git(&repo, &["commit", "-q", "-m", "x"]);
        named(refused(&sandbox, &repo, "git push origin work"));
        sandbox.git(&repo, &["reset", "-q", "--hard", "HEAD~1"]);
        fs::create_dir_all(repo.join("x b")).unwrap();
    }
}

#[test]
fn the_rest_of_a_name_after_a_line_break_is_checked() {
    let (sandbox, repo) = guarded();
    put(&repo, &format!("a\n{OWNER}"), "clean\n");

    refused(&sandbox, &repo, "git add -A && git commit -m x");
}

#[test]
fn a_fix_to_a_file_whose_name_git_quotes_passes() {
    let (sandbox, repo) = guarded();
    stage(&sandbox, &repo, "tab\there", format!("{OWNER}\n"));
    put(&repo, "tab\there", "fixed\n");

    passes(&sandbox, &repo, "git add -A && git commit -m x");
}

#[test]
fn a_replaced_commit_is_checked_as_it_is_sent() {
    let (sandbox, repo) = guarded_with_a_remote();
    let leak = commit_file(&sandbox, &repo, "x.txt", &format!("{OWNER}\n"));
    sandbox.git(&repo, &["replace", "HEAD", "HEAD~1"]);

    let reason = refused(&sandbox, &repo, "git push origin work");

    assert!(reason.contains(&leak), "{reason}");
}

#[test]
fn a_log_encoding_the_config_sets_hides_no_message() {
    let (sandbox, repo) = guarded_with_a_remote();
    sandbox.git(&repo, &["config", "i18n.logOutputEncoding", "UTF-7"]);
    let message = format!("ask {OWNER}");
    sandbox.git(&repo, &["commit", "-q", "--allow-empty", "-m", &message]);

    assert!(refused(&sandbox, &repo, "git push origin work").contains("message"));
}

#[test]
fn an_address_in_utf_16_text_is_found() {
    let (sandbox, repo) = guarded_with_a_remote();
    let text = format!("one\n{OWNER}\n");
    for (order, bytes) in [
        (
            "little",
            text.encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<u8>>(),
        ),
        (
            "big",
            text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
        ),
    ] {
        put(&repo, "notes.txt", bytes);
        let found = |command: &str| {
            let reason = refused(&sandbox, &repo, command);
            assert!(
                reason.contains("notes.txt:2"),
                "{order} {command}: {reason}"
            );
        };

        found("git add notes.txt && git commit -m x");
        sandbox.git(&repo, &["add", "notes.txt"]);
        found(COMMIT);
        sandbox.git(&repo, &["commit", "-q", "-m", "x"]);
        found("git push origin work");
        sandbox.git(&repo, &["reset", "-q", "--hard", "HEAD~1"]);
    }
}

#[test]
fn every_ref_a_push_sends_is_checked() {
    let (sandbox, repo) = guarded_with_a_remote();
    let note = format!("ask {OWNER}");
    sandbox.git(&repo, &["notes", "add", "-m", &note]);
    for command in [
        "git push origin refs/notes/commits",
        "git push origin 'refs/notes/*:refs/notes/*'",
        "git push origin 'refs/*:refs/*'",
        "git push --mirror origin",
    ] {
        refused(&sandbox, &repo, command);
    }
    passes(&sandbox, &repo, "git push origin work");
}

#[test]
fn a_push_of_every_matching_branch_checks_each() {
    let (sandbox, repo) = guarded_with_a_remote();
    sandbox.git(&repo, &["checkout", "-q", "main"]);
    let leak = commit_file(&sandbox, &repo, "x.txt", &format!("{OWNER}\n"));
    sandbox.git(&repo, &["checkout", "-q", "work"]);
    let checked = |command: &str| {
        let reason = refused(&sandbox, &repo, command);
        assert!(reason.contains(&leak), "{command}: {reason}");
    };

    passes(&sandbox, &repo, "git push origin work");
    checked("git push origin :");
    checked("git push origin +:");
}

#[test]
fn an_option_git_takes_in_short_is_read_in_full() {
    let (sandbox, repo) = guarded_with_a_remote();
    let message = format!("release, ask {OWNER}");
    sandbox.git(&repo, &["tag", "-a", "-m", &message, "v1"]);
    refused(&sandbox, &repo, "git push --tag origin");
    refused(&sandbox, &repo, "git push --mirr origin");
    refused(&sandbox, &repo, "git push --follow origin work");

    put(&repo, "a.txt", format!("{OWNER}\n"));
    refused(&sandbox, &repo, "git commit --al -m x");
    refused(&sandbox, &repo, "git add --upd && git commit -m x");
    refused(&sandbox, &repo, &format!("git commit --mess 'ask {OWNER}'"));
}

/// A REPL script run in a session whose folder is `dir`.
fn script_in(dir: &Path, code: &str) -> serde_json::Value {
    let mut call = bash_in(dir, "");
    call["tool_name"] = "REPL".into();
    call["tool_input"] = serde_json::json!({"code": code});
    call
}

#[test]
fn a_commit_or_push_in_a_repl_script_is_checked() {
    let (sandbox, repo) = guarded_with_a_remote();
    let home = sandbox.path("home");
    let at = repo.to_str().unwrap();
    stage(&sandbox, &repo, "a.txt", format!("{OWNER}\n"));
    let checked = |dir: &Path, code: &str| {
        let reason = reason_of(&pre_tool(&sandbox, &script_in(dir, code)));
        assert!(!reason.contains(OWNER), "{reason}");
        assert!(reason.contains("a.txt:1"), "{code}: {reason}");
    };

    checked(&repo, "await $`git commit -m x`");
    checked(&repo, "await $(\"git commit -m x\")");
    checked(&home, &format!("await $`cd {at} && git commit -m x`"));
    checked(&home, &format!("await $`git commit -m x`.cwd('{at}')"));
    checked(
        &home,
        &format!("const W = '{at}';\nawait $`git -C ${{W}} commit -m ${{msg}}`"),
    );
    checked(
        &home,
        &format!("const W = '{at}';\nawait $`git commit -m x`.nothrow().cwd(W)"),
    );
    // What one call stages, a later one commits.
    sandbox.git(&repo, &["reset", "-q", "--hard"]);
    put(&repo, "a.txt", format!("{OWNER}\n"));
    checked(&repo, "await $`git add a.txt`;\nawait $`git commit -m x`;");

    sandbox.git(&repo, &["commit", "-q", "-am", "x"]);
    checked(&repo, "await $`git push origin work`.timeout(900000)");
    allowed(&pre_tool(
        &sandbox,
        &script_in(&repo, "await $`git push origin main`"),
    ));
}

#[test]
fn a_folder_an_earlier_script_named_is_the_one_checked() {
    let (sandbox, repo) = guarded_with_a_remote();
    commit_file(&sandbox, &repo, "a.txt", &format!("{OWNER}\n"));
    let root = repo.parent().unwrap().to_str().unwrap();
    let log = |path: &Path, codes: &[String]| {
        let lines: Vec<String> = codes
            .iter()
            .map(|code| {
                let used = serde_json::json!({"type": "tool_use", "name": "REPL", "input": {"code": code}});
                serde_json::json!({"type": "assistant", "message": {"content": [used]}}).to_string()
            })
            .collect();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, lines.join("\n")).unwrap();
    };
    let named = [
        format!("globalThis.ROOT = '{root}'; const W = '/gone';"),
        "const W = `${ROOT}/repo`;".to_owned(),
        "await $`ls ${W}`".to_owned(),
    ];
    let transcript = sandbox.path("home/session.jsonl");
    log(&transcript, &named);
    let mut call = script_in(
        &sandbox.path("home"),
        "await $`cd ${W} && git push origin work`",
    );
    call["transcript_path"] = transcript.to_str().unwrap().into();

    assert!(reason_of(&pre_tool(&sandbox, &call)).contains("a.txt:1"));

    // A subagent has a REPL, and a transcript, of its own.
    call["agent_id"] = "a1".into();
    let out = pre_tool(&sandbox, &call);
    assert_eq!(out.code, 2, "{out:?}");
    log(
        &sandbox.path("home/session/subagents/agent-a1.jsonl"),
        &named,
    );
    assert!(reason_of(&pre_tool(&sandbox, &call)).contains("a.txt:1"));
}

#[test]
fn a_repl_push_from_a_folder_nothing_names_is_refused_and_a_commit_is_left_to_it() {
    let (sandbox, repo) = guarded_with_a_remote();
    stage(&sandbox, &repo, "a.txt", format!("{OWNER}\n"));
    for code in [
        "await $`cd ${W} && git push`",
        "await $`git push`.cwd(dirs[0])",
        "for (const d of dirs) await $`git -C ${d} push`",
        "const d = '/x'; await Promise.all(dirs.map(d => $`git -C ${d} push`))",
        "const d = '/x'; await Promise.all(dirs.map(([d, n]) => $`git -C ${d} push`))",
    ] {
        let out = pre_tool(&sandbox, &script_in(&repo, code));

        assert_eq!((out.code, out.stdout.as_str()), (2, ""), "{code}: {out:?}");
        assert!(out.stderr.contains("git -C <path> push"), "{out:?}");
    }
    for code in [
        "await $`cd ${W} && git commit -m ${msg}`",
        "await $`git commit -m x`.cwd(dirs[0])",
        "await $`mkdir new && cd new && git init && git commit --allow-empty -m x`",
    ] {
        allowed(&pre_tool(&sandbox, &script_in(&repo, code)));
    }
    let said = format!("await $`cd ${{W}} && git commit -m 'ask {OWNER}'`");
    let reason = reason_of(&pre_tool(&sandbox, &script_in(&repo, &said)));
    assert!(
        reason.contains("message") && !reason.contains(OWNER),
        "{reason}"
    );
}
