//! `gantry init`: a repo readied for Gantry, in temp repos.

use std::fs;
use std::path::Path;

use serde_json::{Value, json};

use crate::support::Sandbox;

const BEGIN: &str = "<!-- gantry:begin: gantry init writes this section; edit outside it -->";
const END: &str = "<!-- gantry:end -->";

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

#[test]
fn init_adds_a_gantry_section_and_leaves_the_owners_text_as_it_was() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let mine = "# Mine\n\nKeep this line.\n";
    fs::write(repo.join("CLAUDE.md"), mine).expect("write CLAUDE.md");

    let out = sandbox.gantry_in(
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
        // Other vendors' agents read only the repo's files, so each file says how it is worked in.
        for rule in [
            "- Agent-first: ",
            "- The next agent starts cold",
            "- Tests: ",
        ] {
            assert_eq!(text.matches(rule).count(), 1, "{rule}: {text}");
        }
    }
}

#[test]
fn a_second_init_changes_nothing_and_says_so() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let args = ["init", "--gate", "cargo test", "--json"];
    let first = sandbox.gantry_in(&repo, &args);
    assert_eq!(first.code, 0, "{first:?}");
    let before = [read(&repo.join("CLAUDE.md")), read(&repo.join("AGENTS.md"))];

    let again = sandbox.gantry_in(&repo, &args);
    let plain = sandbox.gantry_in(&repo, &["init", "--gate", "cargo test"]);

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
            .gantry_in(&repo, &["init", "--gate", "bun test"])
            .code,
        0
    );
    // The owner writes around the section, before it and after it.
    let claude = repo.join("CLAUDE.md");
    let written = read(&claude);
    let owned = format!("# Before\n\n{written}\n## After\n\nMine too.\n");
    fs::write(&claude, &owned).expect("write CLAUDE.md");

    let out = sandbox.gantry_in(&repo, &["init", "--gate", "bun run check", "--json"]);

    assert_eq!(out.code, 0, "{out:?}");
    let said: Value = serde_json::from_str(out.stdout.trim()).expect("one JSON line");
    assert_eq!(said["changed"], json!(["CLAUDE.md", "AGENTS.md"]), "{said}");
    let now = read(&claude);
    let expected = owned.replace("`bun test`", "`bun run check`");
    assert_eq!(now, expected);
}

#[test]
fn a_section_written_under_the_old_name_is_replaced_and_its_gate_kept() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let agents = repo.join("AGENTS.md");
    fs::write(
        &agents,
        "# Mine\n\n<!-- factory:begin: factory init writes this section; edit outside it -->\n\
         ## Factory\n\n- Gate: `make check`\n<!-- factory:end -->\n\n## After\n",
    )
    .expect("write AGENTS.md");

    let out = sandbox.gantry_in(&repo, &["init"]);

    assert_eq!(out.code, 0, "{out:?}");
    let now = read(&agents);
    assert!(now.starts_with("# Mine\n\n<!-- gantry:begin"), "{now}");
    assert!(now.ends_with("<!-- gantry:end -->\n\n## After\n"), "{now}");
    assert!(now.contains("- Gate: `make check`"), "{now}");
    assert!(!now.to_lowercase().contains("factory"), "{now}");
}

#[test]
fn init_without_a_gate_keeps_the_one_the_section_names() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let first = sandbox.gantry_in(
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

    let out = sandbox.gantry_in(&repo, &["init"]);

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

    let bare = sandbox.gantry_in(&repo, &["init", "--json"]);

    assert_eq!(bare.code, 0, "{bare:?}");
    assert!(!repo.join("devlab.json").exists());
    assert!(read(&repo.join("CLAUDE.md")).contains("declares no stacks or devices"));

    let declared = sandbox.gantry_in(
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

    let out = sandbox.gantry_in(&repo, &["init", "--devices", "1", "--json"]);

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

    let out = sandbox.gantry_in(&repo, &["init", "--json"]);

    assert_eq!(out.code, 0, "{out:?}");
    let wiki = sandbox.path("home/.local/share/gantry/wiki/repo");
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

    let out = sandbox.gantry_in(&dir, &["init", "--gate", "make"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(out.stdout, "");
    assert_eq!(out.stderr_lines().len(), 1, "{out:?}");
    assert!(out.stderr.starts_with("gantry: "), "{out:?}");
    assert!(!dir.join("CLAUDE.md").exists());
}

#[test]
fn a_file_whose_markers_make_no_section_is_left_as_it_was() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let broken = format!("# Mine\n\n{BEGIN}\nhalf a section\n");
    fs::write(repo.join("AGENTS.md"), &broken).expect("write AGENTS.md");

    let out = sandbox.gantry_in(&repo, &["init", "--gate", "make"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(out.stderr_lines().len(), 1, "{out:?}");
    assert!(out.stderr.contains("AGENTS.md"), "{out:?}");
    assert_eq!(read(&repo.join("AGENTS.md")), broken);
    // Nothing is written while any file would be refused.
    assert!(!repo.join("CLAUDE.md").exists(), "{out:?}");
}

#[test]
fn a_file_where_the_wiki_goes_is_refused_with_what_to_do() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let wiki = sandbox.path("home/.local/share/gantry/wiki/repo");
    fs::create_dir_all(wiki.parent().expect("a parent")).expect("make the wiki root");
    fs::write(&wiki, "not a folder\n").expect("write a file where the wiki goes");

    let out = sandbox.gantry_in(&repo, &["init"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(out.stderr_lines().len(), 1, "{out:?}");
    assert!(out.stderr.contains("move it aside and rerun"), "{out:?}");
    assert!(!repo.join("CLAUDE.md").exists(), "{out:?}");
}

#[test]
fn a_guide_linked_outside_the_repo_is_refused_and_left_alone() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let outside = sandbox.path("neighbour-AGENTS.md");
    fs::write(&outside, "# Theirs\n").expect("write the neighbour's guide");
    std::os::unix::fs::symlink(&outside, repo.join("AGENTS.md")).expect("link AGENTS.md");

    let out = sandbox.gantry_in(&repo, &["init", "--gate", "make"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(out.stderr_lines().len(), 1, "{out:?}");
    assert!(out.stderr.contains("AGENTS.md"), "{out:?}");
    assert_eq!(read(&outside), "# Theirs\n");
    assert!(!repo.join("CLAUDE.md").exists(), "{out:?}");
}

#[test]
fn a_guides_folder_swapped_for_a_link_after_the_checks_is_never_written_through() {
    use std::os::unix::fs::OpenOptionsExt;
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    // AGENTS.md is the repo's docs/AGENTS.md: a guide whose folder is not the repo root.
    fs::create_dir(repo.join("docs")).expect("make docs");
    fs::write(repo.join("docs/AGENTS.md"), "# Ours\n").expect("write the guide");
    std::os::unix::fs::symlink("docs/AGENTS.md", repo.join("AGENTS.md")).expect("link AGENTS.md");
    let outside = sandbox.path("elsewhere");
    fs::create_dir(&outside).expect("make the outside folder");
    fs::write(outside.join("AGENTS.md"), "# Theirs\n").expect("write the outside guide");
    let hold = sandbox.path("init-hold");
    rustix::fs::mknodat(
        rustix::fs::CWD,
        &hold,
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::from_raw_mode(0o600),
        0,
    )
    .expect("make the hold");
    let sandbox = sandbox.env("GANTRY_INIT_HOLD", &hold);
    let mut init = sandbox.gantry_command(&["init", "--gate", "make"]);
    init.current_dir(&repo);
    let init = crate::support::spawn(init);

    // Every check has passed: init waits at the hold, just before it writes.
    let mut held = None;
    let reached = crate::support::world::poll_until(|| {
        held = fs::OpenOptions::new()
            .write(true)
            .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32)
            .open(&hold)
            .ok();
        held.is_some()
    });
    assert!(reached, "init never reached its writes");
    // The guide's folder is swapped for a link out of the repo.
    fs::rename(repo.join("docs"), repo.join("docs-was")).expect("move docs aside");
    std::os::unix::fs::symlink(&outside, repo.join("docs")).expect("link docs outside");
    drop(held);
    let out = crate::support::finish(init);

    assert_eq!(out.code, 3, "{out:?}");
    assert!(out.stderr.contains("AGENTS.md"), "{out:?}");
    assert_eq!(read(&outside.join("AGENTS.md")), "# Theirs\n");
    let left: Vec<_> = fs::read_dir(&outside)
        .expect("read the outside folder")
        .map(|e| e.expect("an entry").file_name())
        .collect();
    assert_eq!(left, ["AGENTS.md"], "init left a file outside the repo");
}

#[test]
fn a_devlab_json_linked_outside_the_repo_is_refused_and_not_created() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let outside = sandbox.path("elsewhere/devlab.json");
    fs::create_dir(sandbox.path("elsewhere")).expect("make the link's target dir");
    std::os::unix::fs::symlink(&outside, repo.join("devlab.json")).expect("link devlab.json");

    let out = sandbox.gantry_in(&repo, &["init", "--stack", "supabase"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert!(out.stderr.contains("devlab.json"), "{out:?}");
    assert!(!outside.exists(), "{out:?}");
}

#[test]
fn agents_md_linked_to_claude_md_gets_one_section() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    std::os::unix::fs::symlink("CLAUDE.md", repo.join("AGENTS.md")).expect("link AGENTS.md");

    let out = sandbox.gantry_in(&repo, &["init", "--gate", "make", "--json"]);

    assert_eq!(out.code, 0, "{out:?}");
    let claude = read(&repo.join("CLAUDE.md"));
    assert_eq!(claude.matches(BEGIN).count(), 1, "{claude}");
    assert!(
        fs::symlink_metadata(repo.join("AGENTS.md"))
            .expect("AGENTS.md")
            .is_symlink()
    );
}

#[test]
fn a_claude_md_importing_agents_md_gets_no_section_of_its_own() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let args = ["init", "--gate", "cargo test"];
    let mine = "# Claude\n\n@AGENTS.md\n\nKeep this.\n";
    // A section an earlier init put in CLAUDE.md goes; the owner's text stays.
    let old = format!("{mine}{BEGIN}\n## Gantry\n\n- Gate: `make`\n{END}\n");
    fs::write(repo.join("CLAUDE.md"), &old).expect("write CLAUDE.md");

    let out = sandbox.gantry_in(&repo, &args);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(read(&repo.join("CLAUDE.md")), mine);
    let agents = read(&repo.join("AGENTS.md"));
    assert_eq!(agents.matches(BEGIN).count(), 1, "{agents}");
    assert!(agents.contains("`cargo test`"), "{agents}");

    let again = sandbox.gantry_in(&repo, &args);
    assert_eq!(again.code, 0, "{again:?}");
    assert_eq!(again.stdout, "init repo: already ready, nothing changed\n");
    assert_eq!(read(&repo.join("CLAUDE.md")), mine);
    assert_eq!(read(&repo.join("AGENTS.md")), agents);
}

#[test]
fn a_claude_md_importing_agents_md_keeps_the_gate_it_recorded() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    fs::write(
        repo.join("CLAUDE.md"),
        format!("@AGENTS.md\n\n{BEGIN}\n## Gantry\n\n- Gate: `make`\n{END}\n"),
    )
    .expect("write CLAUDE.md");

    let out = sandbox.gantry_in(&repo, &["init"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(read(&repo.join("CLAUDE.md")), "@AGENTS.md\n\n");
    assert!(read(&repo.join("AGENTS.md")).contains("- Gate: `make`"));
}

#[test]
fn a_claude_md_without_the_import_still_gets_its_section() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    fs::write(repo.join("CLAUDE.md"), "see `@AGENTS.md` for more\n").expect("write");

    let out = sandbox.gantry_in(&repo, &["init", "--gate", "make"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(read(&repo.join("CLAUDE.md")).matches(BEGIN).count(), 1);
}

#[test]
fn a_gate_with_a_backtick_is_kept_whole_and_read_back() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let gate = "printf '%s' '`' && cargo test";

    let first = sandbox.gantry_in(&repo, &["init", "--gate", gate]);
    let again = sandbox.gantry_in(&repo, &["init"]);

    assert_eq!(first.code, 0, "{first:?}");
    assert!(read(&repo.join("CLAUDE.md")).contains(&format!("`` {gate} ``")));
    assert_eq!(
        again.stdout, "init repo: already ready, nothing changed\n",
        "{again:?}"
    );
}

#[test]
fn a_gate_of_more_than_one_line_is_refused() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();

    let out = sandbox.gantry_in(&repo, &["init", "--gate", "make\nmake test"]);

    assert_eq!(out.code, 2, "{out:?}");
    assert_eq!(out.stderr_lines().len(), 1, "{out:?}");
    assert!(!repo.join("CLAUDE.md").exists());
}

#[test]
fn a_pre_push_hook_is_named_for_what_it_is() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    fs::create_dir(repo.join(".githooks")).expect("make .githooks");
    fs::write(repo.join(".githooks/pre-push"), "#!/bin/sh\nscan-secrets\n")
        .expect("write the hook");

    let out = sandbox.gantry_in(&repo, &["init", "--gate", "make"]);

    assert_eq!(out.code, 0, "{out:?}");
    let claude = read(&repo.join("CLAUDE.md"));
    assert!(
        claude.contains("git config core.hooksPath .githooks"),
        "{claude}"
    );
    assert!(!claude.contains("runs the gate"), "{claude}");
}

#[test]
fn a_devlab_json_that_declares_nothing_takes_no_lease() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    fs::write(repo.join("devlab.json"), "{\"name\": \"repo\"}\n").expect("write devlab.json");

    let out = sandbox.gantry_in(&repo, &["init"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert!(read(&repo.join("CLAUDE.md")).contains("declares no stacks or devices"));
}

#[test]
fn a_devlab_json_the_lab_cannot_read_is_refused() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    fs::write(repo.join("devlab.json"), "{\"name\": \"Bad Name\"}\n").expect("write devlab.json");

    let out = sandbox.gantry_in(&repo, &["init"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(out.stderr_lines().len(), 1, "{out:?}");
    assert!(out.stderr.contains("devlab.json"), "{out:?}");
    assert!(out.stderr.contains("rerun"), "{out:?}");
    assert!(!repo.join("CLAUDE.md").exists());
}

#[test]
fn a_file_where_the_wiki_root_goes_is_refused_before_any_write() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let root = sandbox.path("home/.local/share/gantry/wiki");
    fs::create_dir_all(root.parent().expect("a parent")).expect("make Gantry data dir");
    fs::write(&root, "not a folder\n").expect("write a file where the wiki root goes");

    let out = sandbox.gantry_in(&repo, &["init"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert!(out.stderr.contains(&root.display().to_string()), "{out:?}");
    assert!(out.stderr.contains("move it aside and rerun"), "{out:?}");
    assert!(!repo.join("CLAUDE.md").exists(), "{out:?}");
}

#[test]
fn a_guide_hard_linked_to_another_file_is_refused_and_left_alone() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let outside = sandbox.path("neighbour-AGENTS.md");
    fs::write(&outside, "# Theirs\n").expect("write the neighbour's guide");
    fs::hard_link(&outside, repo.join("AGENTS.md")).expect("hard-link AGENTS.md");

    let out = sandbox.gantry_in(&repo, &["init", "--gate", "make"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert!(out.stderr.contains("AGENTS.md"), "{out:?}");
    assert_eq!(read(&outside), "# Theirs\n");
    assert!(!repo.join("CLAUDE.md").exists(), "{out:?}");
}

#[test]
fn a_dangling_link_where_the_wiki_goes_is_refused_before_any_write() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let root = sandbox.path("home/.local/share/gantry/wiki");
    fs::create_dir_all(root.parent().expect("a parent")).expect("make Gantry data dir");
    std::os::unix::fs::symlink(sandbox.path("gone"), &root).expect("link the wiki root nowhere");

    let out = sandbox.gantry_in(&repo, &["init"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert!(out.stderr.contains("move it aside and rerun"), "{out:?}");
    assert!(!repo.join("CLAUDE.md").exists(), "{out:?}");
}
