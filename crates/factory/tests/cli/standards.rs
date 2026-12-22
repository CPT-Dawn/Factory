//! The standards a review bundle carries: the base's, whatever the diff does to them.

use std::fs;
use std::path::{Path, PathBuf};

use crate::review::{CLEAN_REPORT, codex_only, codex_writes};
use crate::support::Sandbox;

const RULE: &str = "Every wait has a deadline.";
const EDITED: &str = "The change under review edits this file.";

/// A repo on the branch `work`, over a `main` that holds `files`, with a Codex that answers clean.
fn repo_over(sandbox: &Sandbox, files: &[(&str, &str)]) -> PathBuf {
    let repo = sandbox.repo();
    codex_only(sandbox);
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));
    sandbox.git(&repo, &["checkout", "-q", "main"]);
    commit(sandbox, &repo, files);
    sandbox.git(&repo, &["checkout", "-q", "-B", "work"]);
    repo
}

fn commit(sandbox: &Sandbox, repo: &Path, files: &[(&str, &str)]) {
    for (name, text) in files {
        fs::write(repo.join(name), text).unwrap();
    }
    sandbox.git(repo, &["add", "-A"]);
    sandbox.git(
        repo,
        &["commit", "-q", "--allow-empty", "-m", "docs: rules"],
    );
}

/// The "Coding standards" section of the bundle a review of `repo` since main makes.
fn standards(sandbox: &Sandbox, repo: &Path) -> String {
    let out = sandbox.factory_in(repo, &["review", "main", "t1-r1"]);
    assert_eq!(out.code, 0, "{out:?}");
    let bundle = fs::read_to_string(sandbox.reviews().join("t1-r1.bundle.md")).unwrap();
    let section = bundle.split_once("\n## Coding standards\n").unwrap().1;
    section.split_once("\n## Evidence\n").unwrap().0.to_owned()
}

#[test]
fn a_rule_the_diff_deletes_still_judges_it_and_the_bundle_says_the_file_changed() {
    let sandbox = Sandbox::new();
    let rules = format!("# Standards\n\n{RULE}\n");
    let repo = repo_over(&sandbox, &[("CODING_STANDARDS.md", &rules)]);
    commit(
        &sandbox,
        &repo,
        &[
            ("CODING_STANDARDS.md", "# Standards\n"),
            ("wait.sh", "while ! ready; do sleep 1; done\n"),
        ],
    );

    let shown = standards(&sandbox, &repo);

    assert!(shown.contains(RULE), "{shown}");
    let (above, _) = shown.split_once("```").unwrap();
    assert!(above.contains("CODING_STANDARDS.md at main"), "{shown}");
    assert!(above.contains(EDITED), "{shown}");
}

#[test]
fn a_standards_file_the_diff_removes_still_judges_it() {
    let sandbox = Sandbox::new();
    let repo = repo_over(&sandbox, &[("CODING_STANDARDS.md", RULE)]);
    sandbox.git(&repo, &["rm", "-q", "CODING_STANDARDS.md"]);
    commit(&sandbox, &repo, &[("a.txt", "a\n")]);

    let shown = standards(&sandbox, &repo);

    assert!(shown.contains(RULE), "{shown}");
    assert!(shown.contains(EDITED), "{shown}");
}

#[test]
fn standards_the_diff_leaves_alone_are_the_bases_and_not_called_changed() {
    let sandbox = Sandbox::new();
    let repo = repo_over(&sandbox, &[("CODING_STANDARDS.md", RULE)]);
    commit(&sandbox, &repo, &[("a.txt", "a\n")]);
    // An edit main took since the branch left it is no part of the change.
    sandbox.git(&repo, &["checkout", "-q", "main"]);
    let newer = format!("{RULE}\nName things well.\n");
    commit(&sandbox, &repo, &[("CODING_STANDARDS.md", &newer)]);
    sandbox.git(&repo, &["checkout", "-q", "work"]);
    // Nor is one nobody committed.
    fs::write(repo.join("CODING_STANDARDS.md"), "Anything goes.\n").unwrap();

    let shown = standards(&sandbox, &repo);

    assert!(shown.contains("Name things well."), "{shown}");
    assert!(!shown.contains("Anything goes."), "{shown}");
    assert!(!shown.contains(EDITED), "{shown}");
}

#[test]
fn a_standards_file_that_links_to_another_carries_that_files_base_text() {
    let sandbox = Sandbox::new();
    let repo = repo_over(&sandbox, &[("AGENTS.md", RULE)]);
    sandbox.git(&repo, &["checkout", "-q", "main"]);
    std::os::unix::fs::symlink("AGENTS.md", repo.join("CLAUDE.md")).unwrap();
    commit(&sandbox, &repo, &[]);
    sandbox.git(&repo, &["checkout", "-q", "-B", "work"]);
    commit(&sandbox, &repo, &[("AGENTS.md", "Anything goes.\n")]);

    let shown = standards(&sandbox, &repo);

    assert!(shown.contains("CLAUDE.md at main"), "{shown}");
    assert!(shown.contains(RULE), "{shown}");
    assert!(shown.contains(EDITED), "{shown}");
}

#[test]
fn a_standards_file_that_links_to_the_repo_itself_is_no_standards_file() {
    let sandbox = Sandbox::new();
    let repo = repo_over(&sandbox, &[("AGENTS.md", RULE)]);
    sandbox.git(&repo, &["checkout", "-q", "main"]);
    std::os::unix::fs::symlink(".", repo.join("CLAUDE.md")).unwrap();
    commit(&sandbox, &repo, &[]);
    sandbox.git(&repo, &["checkout", "-q", "-B", "work"]);
    commit(&sandbox, &repo, &[("a.txt", "a\n")]);

    let shown = standards(&sandbox, &repo);

    assert!(shown.contains(RULE), "{shown}");
    assert!(!shown.contains("CLAUDE.md at main"), "{shown}");
}

#[test]
fn a_standards_file_new_in_the_diff_is_carried_as_proposed() {
    let sandbox = Sandbox::new();
    let repo = repo_over(&sandbox, &[]);
    commit(&sandbox, &repo, &[("CODING_STANDARDS.md", RULE)]);

    let shown = standards(&sandbox, &repo);

    let (above, below) = shown.split_once("```").unwrap();
    assert!(above.contains("None at main"), "{shown}");
    assert!(above.contains("proposed"), "{shown}");
    assert!(above.contains("CODING_STANDARDS.md"), "{shown}");
    assert!(below.contains(RULE), "{shown}");
}

#[test]
fn a_repo_with_no_standards_file_says_so() {
    let sandbox = Sandbox::new();
    let repo = repo_over(&sandbox, &[]);
    commit(&sandbox, &repo, &[("a.txt", "a\n")]);

    let shown = standards(&sandbox, &repo);

    assert!(shown.contains("none documented"), "{shown}");
}
