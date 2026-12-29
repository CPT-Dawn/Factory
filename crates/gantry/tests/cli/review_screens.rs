//! `gantry review` refuses a ticket's first round whose changed screens nobody looked at.

use std::fs;
use std::path::{Path, PathBuf};

use crate::review::{CLEAN_REPORT, codex_only, codex_writes};
use crate::support::{Run, Sandbox};

const SCREEN: &str = "apps/driver/app/trip.tsx";

/// A repo whose main names its screens with `gantry_toml`, and whose `work` changes `files`.
fn repo_changing(sandbox: &Sandbox, gantry_toml: Option<&str>, files: &[&str]) -> PathBuf {
    let repo = sandbox.repo();
    codex_only(sandbox);
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));
    if let Some(text) = gantry_toml {
        sandbox.git(&repo, &["checkout", "-q", "main"]);
        fs::write(repo.join("gantry.toml"), text).unwrap();
        commit(sandbox, &repo, "chore: name the screens");
        sandbox.git(&repo, &["checkout", "-q", "work"]);
        sandbox.git(&repo, &["rebase", "-q", "main"]);
    }
    for file in files {
        let path = repo.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "screen\n").unwrap();
    }
    commit(sandbox, &repo, "feat: change the files");
    repo
}

fn commit(sandbox: &Sandbox, repo: &Path, subject: &str) {
    sandbox.git(repo, &["add", "."]);
    sandbox.git(repo, &["commit", "-q", "-m", subject]);
}

const SCREENS: &str = r#"[review]
screens = ['^apps/(rider|driver)/(app|src)/.+\.(tsx|astro)$']
"#;

fn evidence(repo: &Path, text: &str) {
    fs::write(repo.join(".git/gantry-evidence.md"), text).unwrap();
}

fn refused(out: &Run) {
    assert_eq!(out.code, 2, "{out:?}");
    assert_eq!(out.stdout, "", "{out:?}");
    assert_eq!(out.stderr_lines().len(), 1, "{out:?}");
}

#[test]
fn a_repo_with_the_old_file_names_has_its_screens_and_its_evidence_read() {
    let sandbox = Sandbox::new();
    let repo = repo_changing(&sandbox, None, &[SCREEN]);
    sandbox.git(&repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("factory.toml"), SCREENS).unwrap();
    commit(&sandbox, &repo, "chore: name the screens");
    sandbox.git(&repo, &["checkout", "-q", "work"]);
    sandbox.git(&repo, &["rebase", "-q", "main"]);
    let old = repo.join(".git/factory-evidence.md");
    fs::write(&old, "- shows the trip: pass\n").unwrap();

    let out = sandbox.gantry_in(&repo, &["review", "main", "t1-r1"]);

    refused(&out);
    assert!(out.stderr.contains(SCREEN), "{out:?}");
    assert!(out.stderr.contains(old.to_str().unwrap()), "{out:?}");

    // The new name goes first.
    evidence(&repo, "- shows the trip: pass\n");
    let out = sandbox.gantry_in(&repo, &["review", "main", "t2-r1"]);

    refused(&out);
    assert!(out.stderr.contains("gantry-evidence.md"), "{out:?}");
}

#[test]
fn a_changed_screen_with_no_image_in_the_evidence_is_refused_before_a_reviewer_starts() {
    let sandbox = Sandbox::new();
    let repo = repo_changing(&sandbox, Some(SCREENS), &[SCREEN]);
    evidence(&repo, "- shows the trip: `bun test trip` pass\n");

    let out = sandbox.gantry_in(&repo, &["review", "main", "t1-r1"]);

    refused(&out);
    assert_eq!(
        out.stderr,
        format!(
            "gantry: code-review: no screenshot of a changed screen: {SCREEN} (a screen by gantry.toml); \
             look at it, then name its image's path in {}, or a line `unshown: <why>` with the screen's path\n",
            repo.join(".git/gantry-evidence.md").display()
        )
    );
    assert!(sandbox.calls("codex").is_empty());
    let event = sandbox.events("review").pop().unwrap();
    assert_eq!(event["outcome"], "error", "{event}");
    assert_eq!(event.get("pool"), None, "{event}");
}

fn passes(sandbox: &Sandbox, repo: &Path, args: &[&str]) {
    let out = sandbox.gantry_in(repo, &[&["review"], args].concat());
    assert_eq!(out.code, 0, "{args:?}: {out:?}");
    assert_eq!(out.stderr, "", "{args:?}");
}

#[test]
fn an_image_that_is_there_answers_for_the_changed_screens() {
    let sandbox = Sandbox::new();
    let repo = repo_changing(&sandbox, Some(SCREENS), &[SCREEN]);
    let outside = sandbox.path("trip dark.png");
    for image in [
        repo.join("out/trip.png"),
        sandbox.path("home/trip.jpg"),
        outside.clone(),
    ] {
        fs::create_dir_all(image.parent().unwrap()).unwrap();
        fs::write(image, "image").unwrap();
    }

    for text in [
        "- trip: looked at out/trip.png, fine".to_owned(),
        "- trip: ![the trip](out/trip.png).".to_owned(),
        "- trip (`shot --to out/trip.png`)".to_owned(),
        "- trip: ~/trip.jpg".to_owned(),
        format!("- trip: `{}`", outside.display()),
    ] {
        evidence(&repo, &text);
        passes(&sandbox, &repo, &["main", "t1-r1"]);
    }
}

#[test]
fn an_unshown_line_answers_for_the_screens_it_names_and_no_other() {
    let sandbox = Sandbox::new();
    let other = "apps/rider/src/home.astro";
    let repo = repo_changing(&sandbox, Some(SCREENS), &[SCREEN, other]);

    for (text, left) in [
        (
            "unshown: needs a bus on the road".to_owned(),
            vec![SCREEN, other],
        ),
        (format!("unshown: {SCREEN} {other}"), vec![SCREEN, other]),
        (
            format!("- unshown: {SCREEN} needs a bus on the road"),
            vec![other],
        ),
    ] {
        evidence(&repo, &text);
        let out = sandbox.gantry_in(&repo, &["review", "main", "t1-r1"]);
        refused(&out);
        let says = format!("changed screen: {} (", left.join(", "));
        assert!(out.stderr.contains(&says), "{text}: {out:?}");
    }
    assert!(sandbox.calls("codex").is_empty());

    evidence(
        &repo,
        &format!(
            "- `{SCREEN}` unshown: needs a bus on the road\n- unshown: {other} needs a login\n"
        ),
    );
    passes(&sandbox, &repo, &["main", "t1-r1"]);
}

#[test]
fn an_image_the_evidence_names_that_is_not_there_is_refused_by_name() {
    let sandbox = Sandbox::new();
    let repo = repo_changing(&sandbox, Some(SCREENS), &[SCREEN]);
    fs::write(sandbox.path("light.png"), "image").unwrap();
    evidence(
        &repo,
        &format!(
            "- light: {}\n- dark: (out/dark.png)\n- unshown: {SCREEN} on iOS\n",
            sandbox.path("light.png").display()
        ),
    );

    let out = sandbox.gantry_in(&repo, &["review", "main", "t1-r1"]);

    refused(&out);
    assert!(
        out.stderr
            .starts_with("gantry: code-review: no screenshot at out/dark.png, "),
        "{out:?}"
    );
    assert!(sandbox.calls("codex").is_empty());
}

#[test]
fn a_test_file_or_a_path_the_repo_does_not_name_is_no_screen() {
    let sandbox = Sandbox::new();
    let files = [
        "apps/driver/app/trip.test.tsx",
        "packages/ui/src/button.tsx",
    ];
    let repo = repo_changing(&sandbox, Some(SCREENS), &files);

    passes(&sandbox, &repo, &["main", "t1-r1"]);
}

#[test]
fn a_screen_the_change_deletes_needs_no_image() {
    let sandbox = Sandbox::new();
    let repo = repo_changing(&sandbox, Some(SCREENS), &[SCREEN]);
    sandbox.git(&repo, &["branch", "-f", "main"]);
    sandbox.git(&repo, &["rm", "-q", SCREEN]);
    sandbox.git(&repo, &["commit", "-q", "-m", "feat: drop the screen"]);

    passes(&sandbox, &repo, &["main", "t1-r1"]);
}

#[test]
fn a_repo_that_names_no_screens_is_never_refused() {
    for gantry_toml in [None, Some(""), Some("[review]\n")] {
        let sandbox = Sandbox::new();
        let repo = repo_changing(&sandbox, gantry_toml, &[SCREEN]);

        passes(&sandbox, &repo, &["main", "t1-r1"]);
    }
}

#[test]
fn a_repo_file_that_cannot_be_read_checks_nothing_and_says_so() {
    for gantry_toml in ["[review]\nscreen = []\n", "[review]\nscreens = ['(']\n"] {
        let sandbox = Sandbox::new();
        let repo = repo_changing(&sandbox, Some(gantry_toml), &[SCREEN]);

        let out = sandbox.gantry_in(&repo, &["review", "main", "t1-r1"]);

        assert_eq!(out.code, 0, "{out:?}");
        assert_eq!(out.stderr_lines().len(), 1, "{out:?}");
        assert!(
            out.stderr
                .contains("changed screens not checked: the base's gantry.toml: "),
            "{out:?}"
        );
    }
}

#[test]
fn only_a_tickets_first_round_is_checked() {
    let sandbox = Sandbox::new();
    let repo = repo_changing(&sandbox, Some(SCREENS), &["b.txt"]);
    passes(&sandbox, &repo, &["main", "t1-r1"]);
    for (label, screen) in [
        ("t1-r2", SCREEN),
        ("t1-r2-light", "apps/driver/app/map.tsx"),
    ] {
        fs::create_dir_all(repo.join("apps/driver/app")).unwrap();
        fs::write(repo.join(screen), "screen\n").unwrap();
        commit(&sandbox, &repo, "fix: change a screen");

        passes(&sandbox, &repo, &["main", label]);
    }

    passes(&sandbox, &repo, &["main", "spec-trips-r1"]);
    passes(&sandbox, &repo, &["--eval", "main", "tryout"]);
}
