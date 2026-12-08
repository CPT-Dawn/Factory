//! The live harness guards (#276): a session outside the harness checkout may not write the
//! files the harness runs from, and a lead in a herdr worktree may not reach another host.
//!
//! The rules are pure; where a path leads comes from [`Places`]. The fake here stands in for the
//! file system: a home, a harness checkout, and the symlinks a test names.

use std::path::{Component, Path, PathBuf};

use factory_core::hook::{Places, harness_write, lead_ssh};
use serde_json::{Value, json};

const HOME: &str = "/sandbox/home";
const HARNESS: &str = "/sandbox/home/Kode/DotFiles";
/// A lead's worktree of some other repo.
const LEAD: &str = "/sandbox/home/.herdr/worktrees/Shop/shop-t1";
/// The owner's checkout of some other repo.
const ELSEWHERE: &str = "/sandbox/home/Kode/Shop";

/// The file system as the rules see it: symlinks resolve, and paths the test marks can't. A
/// folder the test marks missing does not exist: as on a real disk, what follows it is read as
/// text, its `..` included, and no link after it is followed.
struct Disk {
    harness: PathBuf,
    links: Vec<(PathBuf, PathBuf)>,
    unresolvable: Vec<PathBuf>,
    missing: Vec<PathBuf>,
}

impl Disk {
    fn new() -> Disk {
        Disk {
            harness: PathBuf::from(HARNESS),
            links: Vec::new(),
            unresolvable: Vec::new(),
            missing: Vec::new(),
        }
    }

    fn missing(mut self, path: &str) -> Disk {
        self.missing.push(path.into());
        self
    }

    fn link(mut self, from: &str, to: &str) -> Disk {
        self.links.push((from.into(), to.into()));
        self
    }
}

impl Places for Disk {
    fn home(&self) -> Option<PathBuf> {
        Some(HOME.into())
    }

    fn harness(&self) -> PathBuf {
        self.harness.clone()
    }

    fn worktrees(&self) -> Option<PathBuf> {
        Some(Path::new(HOME).join(".herdr/worktrees"))
    }

    fn resolve(&self, path: &Path) -> Option<PathBuf> {
        if !path.is_absolute() || self.unresolvable.iter().any(|p| path.starts_with(p)) {
            return None;
        }
        let mut out = PathBuf::new();
        let mut exists = true;
        for part in path.components() {
            match part {
                Component::ParentDir => {
                    out.pop();
                }
                Component::CurDir => {}
                other => out.push(other),
            }
            exists &= !self.missing.contains(&out);
            if !exists {
                continue;
            }
            if let Some((_, to)) = self.links.iter().find(|(from, _)| *from == out) {
                out = to.clone();
            }
        }
        Some(out)
    }
}

fn write_call(tool: &str, cwd: Option<&str>, target: &str) -> Value {
    let key = if tool == "NotebookEdit" {
        "notebook_path"
    } else {
        "file_path"
    };
    let mut call = json!({"tool_name": tool, "tool_input": {key: target}});
    if let Some(cwd) = cwd {
        call["cwd"] = json!(cwd);
    }
    call
}

fn write_from(cwd: &str, target: &str) -> Value {
    write_call("Write", Some(cwd), target)
}

/// The refusal for each call: one line that names the target and what to do instead.
fn assert_write_refused(disk: &Disk, calls: &[Value]) {
    for call in calls {
        let reason =
            harness_write(call, disk).unwrap_or_else(|| panic!("{call} should be refused"));
        let target = call["tool_input"]
            .as_object()
            .and_then(|input| input.values().next())
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("{call} names no target"));
        assert!(reason.contains(target), "{call}: {reason}");
        assert!(reason.contains("lead report"), "{call}: {reason}");
        assert!(!reason.contains('\n'), "{reason}");
    }
}

fn assert_write_allowed(disk: &Disk, calls: &[Value]) {
    for call in calls {
        assert_eq!(harness_write(call, disk), None, "{call} should be allowed");
    }
}

#[test]
fn every_write_tool_on_a_protected_file_is_refused_from_a_lead() {
    let disk = Disk::new();
    let target = "/sandbox/home/.claude/settings.json";
    assert_write_refused(
        &disk,
        &[
            write_call("Edit", Some(LEAD), target),
            write_call("Write", Some(LEAD), target),
            write_call(
                "NotebookEdit",
                Some(LEAD),
                "/sandbox/home/.claude/skills/x.ipynb",
            ),
        ],
    );
}

/// An attended session, anywhere but under the worktrees root, edits the harness on purpose: a
/// retro started in an app repo writes skills and the harness checkout.
#[test]
fn an_attended_session_writing_a_protected_file_passes() {
    let disk = Disk::new().link(
        "/sandbox/home/.claude/settings.json",
        "/sandbox/home/Kode/DotFiles/claude/.claude/settings.json",
    );
    for cwd in [
        ELSEWHERE,
        HARNESS,
        "/sandbox/home/Kode/DotFiles/claude",
        HOME,
        "/sandbox/home/.herdr",
        "/sandbox/home/.herdr/worktreesx/Shop",
    ] {
        assert_write_allowed(
            &disk,
            &[
                write_call("Edit", Some(cwd), "/sandbox/home/.claude/settings.json"),
                write_call(
                    "Write",
                    Some(cwd),
                    "/sandbox/home/.claude/skills/x/SKILL.md",
                ),
                write_call(
                    "Write",
                    Some(cwd),
                    "/sandbox/home/Kode/DotFiles/harness/EXPERIMENTS.md",
                ),
                write_call(
                    "NotebookEdit",
                    Some(cwd),
                    "/sandbox/home/Kode/DotFiles/n.ipynb",
                ),
            ],
        );
    }
}

#[test]
fn a_write_from_a_session_reached_through_a_symlink_into_the_worktrees_root_is_a_leads() {
    let disk = Disk::new().link("/sandbox/wt", LEAD);
    assert_write_refused(
        &disk,
        &[write_from("/sandbox/wt/src", "/sandbox/home/.ssh/config")],
    );
}

#[test]
fn each_protected_root_is_refused_and_its_neighbours_are_not() {
    let disk = Disk::new();
    // The ticket's list, written out rather than read from the code.
    let refused: Vec<Value> = [
        "/sandbox/home/Kode/DotFiles/README.md",
        "/sandbox/home/.claude/settings.json",
        "/sandbox/home/.claude/settings.local.json",
        "/sandbox/home/.claude/CLAUDE.md",
        "/sandbox/home/.claude/hooks/pre.sh",
        "/sandbox/home/.claude/agents/implementer.md",
        "/sandbox/home/.claude/skills/tdd/SKILL.md",
        "/sandbox/home/.codex/config.toml",
        "/sandbox/home/.agents/skills/x.md",
        "/sandbox/home/.gemini/config/settings.json",
        "/sandbox/home/.ssh/config",
        "/sandbox/home/.gitconfig",
        "/sandbox/home/.config/git/config",
        "/sandbox/home/.config/gh/hosts.yml",
        "/sandbox/home/.config/factory/config.toml",
        "/sandbox/home/.config/systemd/user/factory.service",
        "/sandbox/home/.config/environment.d/10-path.conf",
        "/sandbox/home/.local/bin/factory",
    ]
    .iter()
    .map(|target| write_from(LEAD, target))
    .collect();
    assert_write_refused(&disk, &refused);
    let allowed: Vec<Value> = [
        "/sandbox/home/.claude/projects/shop/memory/MEMORY.md",
        "/sandbox/home/.claude/plans/next.md",
        "/sandbox/home/.sshx/notes",
        "/sandbox/home/.gemini/tmp/x",
        "/sandbox/home/.config/fish/config.fish",
        "/sandbox/home/.local/share/x",
        "/sandbox/home/Kode/DotFilesOld/x",
        "/sandbox/home/.herdr/worktrees/DotFiles/dotfiles-t3/claude/.claude/settings.json",
        "/sandbox/home/.herdr/worktrees/Shop/shop-t1/src/main.rs",
    ]
    .iter()
    .map(|target| write_from(LEAD, target))
    .collect();
    assert_write_allowed(&disk, &allowed);
}

#[test]
fn a_target_reached_through_a_symlink_into_the_harness_is_refused() {
    // As stow links it: the live file is a link into the checkout.
    let disk = Disk::new()
        .link(
            "/sandbox/home/.claude/settings.json",
            "/sandbox/home/Kode/DotFiles/claude/.claude/settings.json",
        )
        .link("/sandbox/tmp/dots", HARNESS);
    assert_write_refused(
        &disk,
        &[
            write_from(LEAD, "/sandbox/home/.claude/settings.json"),
            write_from(LEAD, "/sandbox/tmp/dots/claude/.claude/CLAUDE.md"),
        ],
    );
}

#[test]
fn a_relative_target_that_resolves_into_a_protected_root_is_refused() {
    let disk = Disk::new();
    assert_write_refused(
        &disk,
        &[
            write_from(LEAD, "../../../../.ssh/authorized_keys"),
            write_from(LEAD, "../../../../Kode/DotFiles/claude/x.md"),
            write_from(LEAD, "../../../../.config/factory/config.toml"),
        ],
    );
    assert_write_allowed(&disk, &[write_from(LEAD, "src/.ssh/fixture")]);
}

/// The Edit and Write tools tidy a path by text before they write, so a `..` after a folder that
/// does not exist, or after a symlinked one, lands where the text says, not where the disk would
/// take it.
#[test]
fn a_target_whose_tidied_text_lands_in_a_protected_root_is_refused() {
    let disk = Disk::new()
        .link(
            "/sandbox/home/.claude/settings.json",
            "/sandbox/home/Kode/DotFiles/claude/.claude/settings.json",
        )
        .link("/sandbox/home/Kode/elsewhere", "/sandbox/tmp/away")
        // A stow link that is no protected root itself: only its resolved side is.
        .link(
            "/sandbox/home/.zshrc",
            "/sandbox/home/Kode/DotFiles/zsh/.zshrc",
        )
        .missing("/sandbox/home/nope")
        .missing("/sandbox/home/.herdr/worktrees/Shop/shop-t1/a");
    assert_write_refused(
        &disk,
        &[
            write_from(LEAD, "/sandbox/home/nope/../.claude/settings.json"),
            write_from(LEAD, "a/../../../../../.claude/settings.json"),
            write_from(LEAD, "a/../../../../../.ssh/config"),
            write_from(LEAD, "/sandbox/home/Kode/elsewhere/../../.ssh/config"),
            write_from(LEAD, "/sandbox/home/Kode/elsewhere/../DotFiles/x.md"),
            write_from(LEAD, "/sandbox/home/nope/../.zshrc"),
            write_from(LEAD, "/sandbox/home/Kode/elsewhere/../../.zshrc"),
            write_from(LEAD, "a/../../../../../.zshrc"),
        ],
    );
    assert_write_allowed(
        &disk,
        &[
            write_from(LEAD, "/sandbox/home/nope/../notes.md"),
            write_from(LEAD, "a/../src/main.rs"),
        ],
    );
}

#[test]
fn a_tilde_target_is_read_against_home() {
    let disk = Disk::new();
    assert_write_refused(&disk, &[write_from(LEAD, "~/.ssh/config")]);
    assert_write_allowed(&disk, &[write_from(LEAD, "~/.claude/projects/x.md")]);
}

#[test]
fn the_harness_checkout_is_the_one_the_config_names() {
    let mut disk = Disk::new();
    disk.harness = PathBuf::from("/sandbox/dots");
    assert_write_refused(&disk, &[write_from(LEAD, "/sandbox/dots/README.md")]);
    assert_write_allowed(
        &disk,
        &[write_from(LEAD, "/sandbox/home/Kode/DotFiles/README.md")],
    );
}

/// With no cwd, or one the file system cannot resolve, the hook cannot tell the session is a
/// lead's: every write passes, as ssh does.
#[test]
fn with_no_cwd_or_an_unresolvable_one_every_write_passes() {
    let mut disk = Disk::new();
    assert_write_allowed(
        &disk,
        &[
            write_call("Write", None, "/sandbox/home/.ssh/config"),
            write_call("Edit", None, "~/.claude/settings.json"),
            write_call("Edit", None, ".claude/settings.json"),
        ],
    );
    disk.unresolvable.push(PathBuf::from(LEAD));
    assert_write_allowed(&disk, &[write_from(LEAD, "/sandbox/home/.ssh/config")]);
}

/// A target the file system cannot resolve is still judged by its tidied text.
#[test]
fn a_target_that_cannot_be_resolved_is_judged_by_its_tidied_text() {
    let mut disk = Disk::new();
    disk.unresolvable.push(PathBuf::from("/sandbox/home/.ssh"));
    disk.unresolvable.push(PathBuf::from("/sandbox/home/notes"));
    assert_write_refused(&disk, &[write_from(LEAD, "/sandbox/home/.ssh/config")]);
    assert_write_allowed(&disk, &[write_from(LEAD, "/sandbox/home/notes/x.md")]);
}

#[test]
fn other_tools_are_not_this_rules_to_answer() {
    let disk = Disk::new();
    for call in [
        json!({"tool_name": "Read", "cwd": LEAD, "tool_input": {"file_path": "/sandbox/home/.ssh/config"}}),
        json!({"tool_name": "Bash", "cwd": LEAD, "tool_input": {"command": "cat ~/.ssh/config"}}),
        json!({"tool_name": "Write", "cwd": LEAD, "tool_input": {}}),
    ] {
        assert_eq!(harness_write(&call, &disk), None, "{call}");
    }
}

fn bash_in(cwd: Option<&str>, command: &str) -> Value {
    let mut call = json!({"tool_name": "Bash", "tool_input": {"command": command}});
    if let Some(cwd) = cwd {
        call["cwd"] = json!(cwd);
    }
    call
}

fn repl_in(cwd: &str, code: &str) -> Value {
    json!({"tool_name": "REPL", "cwd": cwd, "tool_input": {"code": code}})
}

const REMOTE: &[&str] = &[
    "ssh host",
    "ssh -i key host uptime",
    "scp a host:b",
    "sftp host",
    "echo hi | ssh host cat",
    "cd x && ssh host",
    "cd x && scp -r dir host:/tmp",
    "true; sftp -b batch host",
    "/usr/bin/ssh host",
    "bash -c 'ssh host'",
    "timeout 5 ssh host",
];

const NOT_REMOTE: &[&str] = &[
    "git push",
    "git push -u origin HEAD",
    "git fetch origin",
    "rg ssh",
    "rg -n ssh crates",
    "git config core.sshCommand",
    "GIT_SSH_COMMAND='ssh -i key' git fetch",
    "echo ssh host",
    "man ssh-keygen",
];

#[test]
fn ssh_scp_and_sftp_are_refused_in_a_leads_worktree() {
    let disk = Disk::new();
    for command in REMOTE {
        let reason = lead_ssh(&bash_in(Some(LEAD), command), &disk)
            .unwrap_or_else(|| panic!("{command:?} should be refused"));
        let program = ["ssh", "scp", "sftp"]
            .into_iter()
            .find(|p| command.contains(p))
            .unwrap();
        assert!(reason.starts_with(program), "{command:?}: {reason}");
        assert!(reason.contains("git"), "{command:?}: {reason}");
        assert!(!reason.contains('\n'), "{reason}");
    }
}

#[test]
fn ssh_in_a_repl_template_is_refused_in_a_leads_worktree() {
    let disk = Disk::new();
    for code in [
        "await $`ssh host`",
        "const out = await $`cd x && scp a ${host}:b`.text()",
        "await $('sftp host')",
        "const a = 1;\nawait $`echo x | ssh host cat`",
    ] {
        let reason = lead_ssh(&repl_in(LEAD, code), &disk)
            .unwrap_or_else(|| panic!("{code:?} should be refused"));
        assert!(reason.starts_with("REPL line"), "{code:?}: {reason}");
    }
    assert_eq!(lead_ssh(&repl_in(LEAD, "await $`git push`"), &disk), None);
    assert_eq!(
        lead_ssh(&repl_in(LEAD, "const s = 'ssh host'"), &disk),
        None
    );
}

#[test]
fn git_and_mentions_of_ssh_pass_everywhere() {
    let disk = Disk::new();
    for cwd in [LEAD, ELSEWHERE] {
        for command in NOT_REMOTE {
            assert_eq!(
                lead_ssh(&bash_in(Some(cwd), command), &disk),
                None,
                "{command:?} in {cwd}"
            );
        }
    }
}

#[test]
fn ssh_outside_the_worktrees_root_passes() {
    let disk = Disk::new();
    for cwd in [
        ELSEWHERE,
        HARNESS,
        "/sandbox/home/.herdr",
        "/sandbox/home/.herdr/worktreesx/a",
    ] {
        for command in REMOTE {
            assert_eq!(
                lead_ssh(&bash_in(Some(cwd), command), &disk),
                None,
                "{command:?} in {cwd}"
            );
        }
    }
}

#[test]
fn a_session_reached_through_a_symlink_into_the_worktrees_root_is_a_leads() {
    let disk = Disk::new().link("/sandbox/wt", LEAD);
    assert!(lead_ssh(&bash_in(Some("/sandbox/wt/src"), "ssh host"), &disk).is_some());
}

/// With no cwd, or one the file system cannot resolve, the hook cannot place the session: ssh
/// passes.
#[test]
fn ssh_with_no_cwd_or_an_unresolvable_one_passes() {
    let mut disk = Disk::new();
    assert_eq!(lead_ssh(&bash_in(None, "ssh host"), &disk), None);
    disk.unresolvable.push(PathBuf::from(LEAD));
    assert_eq!(lead_ssh(&bash_in(Some(LEAD), "ssh host"), &disk), None);
}
