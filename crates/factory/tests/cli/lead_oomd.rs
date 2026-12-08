//! A lead systemd-oomd killed under sustained memory pressure (#227): its `lead-end` says so,
//! and the owner gets one desktop notification.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::support::Sandbox;
use crate::support::herdr::FakeHerdr;
use crate::support::world::poll_until;

/// The cgroup of the scope `unit` under the leads' slice, in the sandbox's cgroup root.
// cfg(test), as the harness is, so clippy lets it unwrap.
#[cfg(test)]
fn scope_dir(sandbox: &Sandbox, unit: &str) -> PathBuf {
    let uid = rustix::process::getuid().as_raw();
    sandbox.path(format!(
        "cgroup/user.slice/user-{uid}.slice/user@{uid}.service/factory.slice/factory-leads.slice/{unit}"
    ))
}

/// The scope the lead-start of `slug` names.
// cfg(test), as the harness is, so clippy lets it unwrap.
#[cfg(test)]
fn scope_of(sandbox: &Sandbox, slug: &str) -> String {
    let starts = sandbox.events("lead-start");
    let start = starts
        .iter()
        .find(|start| start["slug"] == slug)
        .unwrap_or_else(|| panic!("no lead-start for {slug} in {starts:?}"));
    start["scope"].as_str().unwrap_or_default().to_owned()
}

/// systemd as it shows a lead's scope that ended with `result`, systemd-oomd having killed
/// `managed` of its processes: `oom-kill` with some when oomd killed it, with none when the
/// kernel's OOM killer did.
// cfg(test), as the harness is, so clippy lets it unwrap.
#[cfg(test)]
fn scopes_end_with(sandbox: &Sandbox, result: &str, managed: u32) {
    sandbox.fake(
        "systemctl",
        &format!(
            "case \"$2\" in\n  show) printf 'ActiveState=failed\\nResult={result}\\nOOMKills=1\\nManagedOOMKills={managed}\\n' ;;\nesac\nexit 0"
        ),
    );
}

/// A lead `slug` spawned in pane `pane`.
// cfg(test), as the harness is, so clippy lets it unwrap.
#[cfg(test)]
fn spawned(sandbox: &Sandbox, herdr: &FakeHerdr, repo: &Path, slug: &str, spec: &str, pane: &str) {
    let out = sandbox.factory_in(repo, &["lead", "spawn", slug, spec]);
    assert_eq!(out.code, 0, "{out:?}");
    herdr.await_watch(pane);
}

/// Kills the scope of `slug` whole, as systemd-oomd does: every process in it ends, its pane with
/// them, and systemd removes its cgroup.
// cfg(test), as the harness is, so clippy lets it unwrap.
#[cfg(test)]
fn killed(sandbox: &Sandbox, herdr: &FakeHerdr, slug: &str, pane: &str) {
    let unit = scope_of(sandbox, slug);
    fs::remove_dir_all(scope_dir(sandbox, &unit)).expect("remove the scope's cgroup");
    herdr.close(pane);
}

/// The `lead-end` of `slug`, once it lands.
// cfg(test), as the harness is, so clippy lets it unwrap.
#[cfg(test)]
fn end_of(sandbox: &Sandbox, slug: &str) -> Value {
    assert!(
        poll_until(|| sandbox
            .events("lead-end")
            .iter()
            .any(|end| end["slug"] == slug)),
        "no lead-end for {slug} in {:?}",
        sandbox.ledger_lines()
    );
    sandbox
        .events("lead-end")
        .into_iter()
        .find(|end| end["slug"] == slug)
        .unwrap_or_default()
}

#[test]
fn a_lead_oomd_killed_is_logged_as_such_and_the_owner_is_told_once() {
    let sandbox = Sandbox::new();
    sandbox.fake("notify-send", "exit 0");
    scopes_end_with(&sandbox, "oom-kill", 3);
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    spawned(&sandbox, &herdr, &repo, "cart", "#12", "w1:p1");
    let unit = scope_of(&sandbox, "cart");

    killed(&sandbox, &herdr, "cart", "w1:p1");

    let end = end_of(&sandbox, "cart");
    assert_eq!(end["outcome"], "dead", "{end}");
    assert_eq!(end["killed"], "oomd", "{end}");
    assert!(
        poll_until(|| !sandbox.calls("notify-send").is_empty()),
        "no notification"
    );
    let post = sandbox.calls("notify-send")[0].join(" ");
    assert!(post.contains("-u critical"), "{post}");
    assert!(post.contains("lead-cart"), "{post}");
    assert!(post.contains("systemd-oomd"), "{post}");
    // The failed scope is let go, so systemd keeps no unit for it.
    assert!(
        poll_until(|| sandbox
            .calls("systemctl")
            .iter()
            .any(|call| call.join(" ") == format!("--user reset-failed {unit}"))),
        "{:?}",
        sandbox.calls("systemctl")
    );

    // The daemon settles again when the next lead ends: still one notification.
    scopes_end_with(&sandbox, "success", 0);
    spawned(&sandbox, &herdr, &repo, "pay", "#13", "w2:p1");
    fs::write(sandbox.path("state/factory/leads/repo/pay.md"), "done\n").expect("write the report");
    herdr.status("w2:p1", "idle");
    let paid = end_of(&sandbox, "pay");
    assert!(paid.get("killed").is_none(), "{paid}");
    assert_eq!(
        sandbox.events("lead-end").len(),
        2,
        "{:?}",
        sandbox.ledger_lines()
    );
    assert_eq!(
        sandbox.calls("notify-send").len(),
        1,
        "{:?}",
        sandbox.calls("notify-send")
    );
}

#[test]
fn a_lead_that_dies_otherwise_is_not_called_oomd_killed() {
    let sandbox = Sandbox::new();
    sandbox.fake("notify-send", "exit 0");
    scopes_end_with(&sandbox, "success", 0);
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    spawned(&sandbox, &herdr, &repo, "cart", "#12", "w1:p1");

    killed(&sandbox, &herdr, "cart", "w1:p1");

    let end = end_of(&sandbox, "cart");
    assert_eq!(end["outcome"], "dead", "{end}");
    assert!(end.get("killed").is_none(), "{end}");
    assert!(
        sandbox.calls("notify-send").is_empty(),
        "{:?}",
        sandbox.calls("notify-send")
    );
}

#[test]
fn a_lead_whose_scope_systemd_has_not_yet_seen_end_is_judged_once_it_has() {
    let sandbox = Sandbox::new();
    sandbox.fake("notify-send", "exit 0");
    // systemd sees the scope's last process go a moment after herdr sees the pane close: the
    // first asks find it still active, with no process left.
    let asks = sandbox.path("show-asks");
    sandbox.fake(
        "systemctl",
        &format!(
            "case \"$2\" in\n  show)\n    echo >> '{}'\n    if [ $(wc -l < '{}') -lt 3 ]; then\n      printf 'ActiveState=active\\nResult=success\\n'\n    else\n      printf 'ActiveState=failed\\nResult=oom-kill\\nManagedOOMKills=2\\n'\n    fi ;;\nesac\nexit 0",
            asks.display(),
            asks.display()
        ),
    );
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    spawned(&sandbox, &herdr, &repo, "cart", "#12", "w1:p1");

    killed(&sandbox, &herdr, "cart", "w1:p1");

    let end = end_of(&sandbox, "cart");
    assert_eq!(end["killed"], "oomd", "{end}");
    assert!(
        poll_until(|| sandbox.calls("notify-send").len() == 1),
        "{:?}",
        sandbox.calls("notify-send")
    );
}

#[test]
fn a_lead_the_kernels_oom_killer_took_is_not_called_oomd_killed() {
    let sandbox = Sandbox::new();
    sandbox.fake("notify-send", "exit 0");
    // The same result, but no process of it was killed by systemd-oomd.
    scopes_end_with(&sandbox, "oom-kill", 0);
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    spawned(&sandbox, &herdr, &repo, "cart", "#12", "w1:p1");

    killed(&sandbox, &herdr, "cart", "w1:p1");

    let end = end_of(&sandbox, "cart");
    assert_eq!(end["outcome"], "dead", "{end}");
    assert!(end.get("killed").is_none(), "{end}");
    assert!(
        sandbox.calls("notify-send").is_empty(),
        "{:?}",
        sandbox.calls("notify-send")
    );
}

#[test]
fn a_lead_oomd_killed_after_its_report_is_still_logged_as_such() {
    let sandbox = Sandbox::new();
    sandbox.fake("notify-send", "exit 0");
    scopes_end_with(&sandbox, "oom-kill", 1);
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    spawned(&sandbox, &herdr, &repo, "cart", "#12", "w1:p1");
    fs::write(sandbox.path("state/factory/leads/repo/cart.md"), "done\n")
        .expect("write the report");

    killed(&sandbox, &herdr, "cart", "w1:p1");

    let end = end_of(&sandbox, "cart");
    assert_eq!(end["killed"], "oomd", "{end}");
    assert!(
        poll_until(|| sandbox.calls("notify-send").len() == 1),
        "{:?}",
        sandbox.calls("notify-send")
    );
}

#[test]
fn a_lead_whose_scope_systemd_cannot_say_at_first_is_asked_again() {
    let sandbox = Sandbox::new();
    sandbox.fake("notify-send", "exit 0");
    // The user's manager is busy: the first asks fail.
    let asks = sandbox.path("show-asks");
    sandbox.fake(
        "systemctl",
        &format!(
            "case \"$2\" in\n  show)\n    echo >> '{}'\n    if [ $(wc -l < '{}') -lt 3 ]; then\n      echo 'Failed to connect to bus' >&2; exit 1\n    fi\n    printf 'ActiveState=failed\\nResult=oom-kill\\nManagedOOMKills=1\\n' ;;\nesac\nexit 0",
            asks.display(),
            asks.display()
        ),
    );
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    spawned(&sandbox, &herdr, &repo, "cart", "#12", "w1:p1");

    killed(&sandbox, &herdr, "cart", "w1:p1");

    let end = end_of(&sandbox, "cart");
    assert_eq!(end["killed"], "oomd", "{end}");
}

#[test]
fn what_fails_after_an_oomd_kill_is_logged_on_one_line_with_what_to_do() {
    let sandbox = Sandbox::new();
    sandbox.fake(
        "notify-send",
        "echo 'cannot reach the bus' >&2\necho 'is a session running?' >&2\nexit 1",
    );
    sandbox.fake(
        "systemctl",
        "case \"$2\" in\n  show) printf 'ActiveState=failed\\nResult=oom-kill\\nManagedOOMKills=1\\n' ;;\n  reset-failed) echo 'Failed to reset' >&2; echo 'access denied' >&2; exit 1 ;;\nesac\nexit 0",
    );
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    spawned(&sandbox, &herdr, &repo, "cart", "#12", "w1:p1");
    let unit = scope_of(&sandbox, "cart");

    killed(&sandbox, &herdr, "cart", "w1:p1");

    let log = || fs::read_to_string(sandbox.path("run/factory/daemon.log")).unwrap_or_default();
    assert!(
        poll_until(|| log().contains("cannot forget") && log().contains("cannot tell")),
        "{}",
        log()
    );
    let text = log();
    let forget = text
        .lines()
        .find(|line| line.contains("cannot forget"))
        .unwrap_or_default();
    assert!(forget.contains("Failed to reset access denied"), "{text}");
    assert!(
        forget.ends_with(&format!("run `systemctl --user reset-failed {unit}`")),
        "{text}"
    );
    let tell = text
        .lines()
        .find(|line| line.contains("cannot tell"))
        .unwrap_or_default();
    assert!(
        tell.contains("cannot reach the bus is a session running?"),
        "{text}"
    );
    assert!(tell.contains("killed=oomd"), "{text}");
}

/// systemd as it shows a scope it no longer has: a finished lead's, let go and gone, is unloaded,
/// and its counters read `[not set]` (`u64::MAX`), not a count (#289).
// cfg(test), as the harness is, so clippy lets it unwrap.
#[cfg(test)]
fn scopes_are_gone(sandbox: &Sandbox) {
    sandbox.fake(
        "systemctl",
        "case \"$2\" in\n  show) printf 'LoadState=not-found\\nActiveState=inactive\\nResult=success\\nOOMKills=18446744073709551615\\nManagedOOMKills=18446744073709551615\\n' ;;\nesac\nexit 0",
    );
}

#[test]
fn a_finished_lead_whose_scope_systemd_has_unloaded_is_not_called_oomd_killed() {
    let sandbox = Sandbox::new();
    sandbox.fake("notify-send", "exit 0");
    scopes_are_gone(&sandbox);
    let herdr = FakeHerdr::start(&sandbox);
    let repo = sandbox.repo();
    spawned(&sandbox, &herdr, &repo, "cart", "#12", "w1:p1");

    fs::write(sandbox.path("state/factory/leads/repo/cart.md"), "done\n")
        .expect("write the report");
    herdr.status("w1:p1", "idle");

    let end = end_of(&sandbox, "cart");
    assert_eq!(end["outcome"], "finished", "{end}");
    assert!(end.get("killed").is_none(), "{end}");
    assert!(
        sandbox.calls("notify-send").is_empty(),
        "{:?}",
        sandbox.calls("notify-send")
    );
}
