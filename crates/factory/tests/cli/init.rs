//! `factory init`: a repo readied for the factory, in temp repos.

use std::fs;
use std::path::Path;

use serde_json::{Value, json};

use crate::support::Sandbox;

const BEGIN: &str = "<!-- factory:begin";
const END: &str = "<!-- factory:end -->";

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

#[test]
fn init_adds_a_factory_section_and_leaves_the_owners_text_as_it_was() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let mine = "# Mine\n\nKeep this line.\n";
    fs::write(repo.join("CLAUDE.md"), mine).expect("write CLAUDE.md");

    let out = sandbox.factory_in(
        &repo,
        &[
            "init",
            "--gate",
            "cargo test",
            "--verify",
            "cargo test --all",
        ],
    );

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(out.stdout_lines().len(), 1, "{out:?}");
    let claude = read(&repo.join("CLAUDE.md"));
    assert!(claude.starts_with(mine), "{claude}");
    let agents = read(&repo.join("AGENTS.md"));
    for text in [&claude, &agents] {
        assert_eq!(text.matches(BEGIN).count(), 1, "{text}");
        assert_eq!(text.matches(END).count(), 1, "{text}");
        assert!(text.contains("`cargo test`"), "{text}");
        assert!(text.contains("`cargo test --all`"), "{text}");
    }
}

#[test]
fn a_second_init_changes_nothing_and_says_so() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let args = ["init", "--gate", "cargo test", "--json"];
    let first = sandbox.factory_in(&repo, &args);
    assert_eq!(first.code, 0, "{first:?}");
    let before = [read(&repo.join("CLAUDE.md")), read(&repo.join("AGENTS.md"))];

    let again = sandbox.factory_in(&repo, &args);
    let plain = sandbox.factory_in(&repo, &["init", "--gate", "cargo test"]);

    assert_eq!(again.code, 0, "{again:?}");
    let said: Value = serde_json::from_str(again.stdout.trim()).expect("one JSON line");
    assert_eq!(said["changed"], json!([]), "{said}");
    assert_eq!(plain.code, 0, "{plain:?}");
    assert_eq!(plain.stdout, "init repo: already ready, nothing changed\n");
    assert_eq!(
        before,
        [read(&repo.join("CLAUDE.md")), read(&repo.join("AGENTS.md"))]
    );
}

#[test]
fn a_changed_gate_rewrites_only_the_marked_section() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    assert_eq!(
        sandbox
            .factory_in(&repo, &["init", "--gate", "bun test"])
            .code,
        0
    );
    // The owner writes around the section, before it and after it.
    let claude = repo.join("CLAUDE.md");
    let written = read(&claude);
    let owned = format!("# Before\n\n{written}\n## After\n\nMine too.\n");
    fs::write(&claude, &owned).expect("write CLAUDE.md");

    let out = sandbox.factory_in(&repo, &["init", "--gate", "bun run check", "--json"]);

    assert_eq!(out.code, 0, "{out:?}");
    let said: Value = serde_json::from_str(out.stdout.trim()).expect("one JSON line");
    assert_eq!(said["changed"], json!(["CLAUDE.md", "AGENTS.md"]), "{said}");
    let now = read(&claude);
    let expected = owned.replace("`bun test`", "`bun run check`");
    assert_eq!(now, expected);
}

#[test]
fn init_without_a_gate_keeps_the_one_the_section_names() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let first = sandbox.factory_in(
        &repo,
        &[
            "init",
            "--gate",
            "cargo test",
            "--verify",
            "cargo test --all",
        ],
    );
    assert_eq!(first.code, 0, "{first:?}");

    let out = sandbox.factory_in(&repo, &["init"]);

    assert_eq!(
        out.stdout, "init repo: already ready, nothing changed\n",
        "{out:?}"
    );
    assert!(read(&repo.join("AGENTS.md")).contains("- Gate: `cargo test`"));
}

#[test]
fn devlab_json_is_written_only_when_a_stack_or_devices_are_declared() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();

    let bare = sandbox.factory_in(&repo, &["init", "--json"]);

    assert_eq!(bare.code, 0, "{bare:?}");
    assert!(!repo.join("devlab.json").exists());
    assert!(read(&repo.join("CLAUDE.md")).contains("declares no stacks or devices"));

    let declared = sandbox.factory_in(
        &repo,
        &["init", "--stack", "supabase", "--devices", "2", "--json"],
    );

    assert_eq!(declared.code, 0, "{declared:?}");
    let said: Value = serde_json::from_str(declared.stdout.trim()).expect("one JSON line");
    assert_eq!(said["devlab"], "written", "{said}");
    let devlab: Value =
        serde_json::from_str(&read(&repo.join("devlab.json"))).expect("devlab.json is JSON");
    assert_eq!(
        devlab,
        json!({"name": "repo", "supabase": "supabase", "maxDevicesPerOwner": 2})
    );
    assert!(read(&repo.join("CLAUDE.md")).contains("Reach them only inside a devlab lease"));
}

#[test]
fn an_existing_devlab_json_is_left_as_it_was() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let mine = "{\"name\": \"mine\", \"supabase\": \"db\"}\n";
    fs::write(repo.join("devlab.json"), mine).expect("write devlab.json");

    let out = sandbox.factory_in(&repo, &["init", "--devices", "1", "--json"]);

    assert_eq!(out.code, 0, "{out:?}");
    let said: Value = serde_json::from_str(out.stdout.trim()).expect("one JSON line");
    assert_eq!(said["devlab"], "kept", "{said}");
    assert_eq!(read(&repo.join("devlab.json")), mine);
    assert!(read(&repo.join("AGENTS.md")).contains("Reach them only inside a devlab lease"));
}

#[test]
fn init_makes_the_repos_wiki_folder() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();

    let out = sandbox.factory_in(&repo, &["init", "--json"]);

    assert_eq!(out.code, 0, "{out:?}");
    let wiki = sandbox.path("home/.local/share/factory/wiki/repo");
    assert!(wiki.is_dir(), "{out:?}");
    let said: Value = serde_json::from_str(out.stdout.trim()).expect("one JSON line");
    assert_eq!(said["wiki"], wiki.display().to_string());
    assert_eq!(said["changed"], json!(["CLAUDE.md", "AGENTS.md", "wiki"]));
}

#[test]
fn init_outside_a_git_repo_exits_3_in_one_line() {
    let sandbox = Sandbox::new();
    let dir = sandbox.path("loose");
    fs::create_dir(&dir).expect("create a dir outside any repo");

    let out = sandbox.factory_in(&dir, &["init", "--gate", "make"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(out.stdout, "");
    assert_eq!(out.stderr_lines().len(), 1, "{out:?}");
    assert!(out.stderr.starts_with("factory: "), "{out:?}");
    assert!(!dir.join("CLAUDE.md").exists());
}

#[test]
fn a_file_whose_markers_make_no_section_is_left_as_it_was() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let broken = "# Mine\n\n<!-- factory:begin -->\nhalf a section\n";
    fs::write(repo.join("AGENTS.md"), broken).expect("write AGENTS.md");

    let out = sandbox.factory_in(&repo, &["init", "--gate", "make"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(out.stderr_lines().len(), 1, "{out:?}");
    assert!(out.stderr.contains("AGENTS.md"), "{out:?}");
    assert_eq!(read(&repo.join("AGENTS.md")), broken);
}
