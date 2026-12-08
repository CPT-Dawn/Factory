//! `factory cockpit` (and `factory bar`, its alias for one release): one daemon call, one line,
//! or with `--json` the v3 document the pinned schema takes; a valid document even with the
//! daemon down. Each section from fakes: no row names a lead, holder or waiter.

use serde_json::Value;

use crate::claude::{HOUR, hook, now_secs, statusline_input};
use crate::cockpit_contract::assert_valid;
use crate::lab::{Agent, for_owner, lab};
use crate::monitor;
use crate::router::configure;
use crate::support::herdr::FakeHerdr;
use crate::support::world::poll_until;
use crate::support::{Run, Sandbox, run};

fn cockpit(sandbox: &Sandbox, json: bool) -> Run {
    let args: &[&str] = if json {
        &["cockpit", "--json"]
    } else {
        &["cockpit"]
    };
    sandbox.factory(args)
}

/// The feed, checked against the pinned schema.
pub(crate) fn feed(sandbox: &Sandbox) -> Value {
    let out = cockpit(sandbox, true);
    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{out:?}");
    assert_eq!(out.stdout_lines().len(), 1, "{out:?}");
    let feed: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_valid(&feed);
    feed
}

/// The feed once `done` accepts it, polled; the last feed read either way.
pub(crate) fn feed_until(sandbox: &Sandbox, done: impl Fn(&Value) -> bool) -> (bool, Value) {
    let mut last = Value::Null;
    let ok = poll_until(|| {
        last = feed(sandbox);
        done(&last)
    });
    (ok, last)
}

pub(crate) fn chip<'a>(feed: &'a Value, id: &str) -> &'a Value {
    feed["glance"]
        .as_array()
        .and_then(|chips| chips.iter().find(|chip| chip["id"] == id))
        .unwrap_or(&Value::Null)
}

pub(crate) fn section<'a>(feed: &'a Value, id: &str) -> &'a Value {
    feed["sections"]
        .as_array()
        .and_then(|sections| sections.iter().find(|section| section["id"] == id))
        .unwrap_or(&Value::Null)
}

/// The row of section `id` labelled `label`.
pub(crate) fn row(feed: &Value, id: &str, label: &str) -> Value {
    section(feed, id)["rows"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["label"] == label))
        .cloned()
        .unwrap_or(Value::Null)
}

/// Each row of section `id` as its label and text.
pub(crate) fn rows(feed: &Value, id: &str) -> Vec<(String, String)> {
    section(feed, id)["rows"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|row| {
            (
                row["label"].as_str().unwrap_or_default().to_owned(),
                row["text"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect()
}

/// Whether the stack sweep has asked docker about the stack of the lab's slot 0 (project
/// `demo`). The sweep asks docker on its own thread, as the lease is granted; a test that counts
/// docker calls waits for this, and for [`sweep_over`]: a look the daemon's start began may have
/// asked while the grant's is still to come.
pub(crate) fn slot_checked(sandbox: &Sandbox) -> bool {
    sandbox.calls("docker").iter().any(|call| {
        call.first().is_some_and(|a| a == "inspect")
            && call.last().is_some_and(|name| name == "supabase_db_demo")
    })
}

/// Whether the stack sweep has no change to the lab left to look at, as `status --json` says:
/// its docker calls for every change so far are over. Nothing wakes it again unless a slot or a
/// lease changes (a phone's news and a queued request wake waiters only).
pub(crate) fn sweep_over(sandbox: &Sandbox) -> bool {
    let out = sandbox.factory(&["status", "--json"]);
    serde_json::from_str::<Value>(&out.stdout)
        .is_ok_and(|status| status["lab"]["stacks_checking"] == false)
}

/// Starts the daemon, which the cockpit never does: `factory monitor status` does.
fn start(sandbox: &Sandbox) {
    assert_eq!(sandbox.factory(&["monitor", "status"]).code, 0);
}

#[test]
fn the_line_is_each_sections_chip_and_counts_leads_without_naming_them() {
    // The lab's world: adb and docker answer, so every system is up.
    let (sandbox, _world) = lab();
    let herdr = FakeHerdr::start(&sandbox);
    monitor::lead(&sandbox, &herdr, 1, "cart", "working");
    monitor::lead(&sandbox, &herdr, 2, "pay", "working");
    hook(
        &sandbox,
        &statusline_input(12.4, now_secs() + 2 * HOUR, 40.0),
    );
    let mut out = cockpit(&sandbox, false);
    assert!(
        poll_until(|| {
            out = cockpit(&sandbox, false);
            out.stdout
                == "systems all up · leads 2 running · queue empty · harnesses 40% · lab 0/0\n"
        }),
        "{out:?}"
    );
    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{out:?}");

    // A lead that needs the owner is counted apart, and turns the chip.
    herdr.status("w2:p1", "blocked");
    let (asked, last) = feed_until(&sandbox, |f| {
        rows(f, "leads")
            == [
                ("running".to_owned(), "1".to_owned()),
                ("waiting on owner".to_owned(), "1".to_owned()),
                ("idle".to_owned(), "0".to_owned()),
            ]
    });
    assert!(asked, "{last}");
    assert_eq!(chip(&last, "leads")["text"], "1 running", "{last}");
    assert_eq!(chip(&last, "leads")["tone"], "warn", "{last}");
    let text = last.to_string();
    assert!(!text.contains("cart") && !text.contains("pay"), "{last}");
}

#[test]
fn a_finished_lead_whose_workspace_closes_is_no_longer_idle_or_listed() {
    let (sandbox, _world) = lab();
    let herdr = FakeHerdr::start(&sandbox);
    monitor::lead(&sandbox, &herdr, 1, "cart", "idle");
    monitor::lead(&sandbox, &herdr, 2, "pay", "working");
    let report = sandbox.path("state/factory/leads/app/cart.md");
    std::fs::create_dir_all(report.parent().unwrap()).unwrap();
    std::fs::write(&report, "# Report\n").unwrap();
    start(&sandbox);
    let idle = |n: &'static str| {
        move |f: &Value| {
            row(f, "leads", "idle")["text"] == n && row(f, "leads", "running")["text"] == "1"
        }
    };
    let (seen, last) = feed_until(&sandbox, idle("1"));
    assert!(seen, "{last}");

    herdr.close("w1:p1");

    let (gone, last) = feed_until(&sandbox, idle("0"));
    assert!(gone, "{last}");
    let out = sandbox.factory(&["lead", "list"]);
    assert_eq!(
        (out.code, out.stdout.as_str()),
        (0, "lead-pay working\n"),
        "{out:?}"
    );
}

#[test]
fn the_json_feed_has_every_section_in_order_with_a_glyph_on_each_chip() {
    let sandbox = Sandbox::new();
    start(&sandbox);

    let document = feed(&sandbox);

    assert_eq!(document["version"], 3, "{document}");
    assert!(
        document["generated"]
            .as_str()
            .is_some_and(|g| g.ends_with('Z')),
        "{document}"
    );
    let ids: Vec<&str> = document["sections"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s["id"].as_str())
        .collect();
    assert_eq!(
        ids,
        [
            "systems",
            "leads",
            "queue",
            "harnesses",
            "lab",
            "ci",
            "docket"
        ],
        "{document}"
    );
    assert_eq!(
        chip(&document, "systems")["label"],
        "\u{f048b}",
        "{document}"
    );
}

#[test]
fn factory_bar_is_the_same_document() {
    let sandbox = Sandbox::new();
    start(&sandbox);
    hook(
        &sandbox,
        &statusline_input(30.0, now_secs() + 2 * HOUR, 10.0),
    );
    let without_time = |out: &Run| {
        assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{out:?}");
        let mut feed: Value = serde_json::from_str(&out.stdout).unwrap();
        feed["generated"] = Value::Null;
        feed
    };

    let cockpit = without_time(&sandbox.factory(&["cockpit", "--json"]));
    let bar = without_time(&sandbox.factory(&["bar", "--json"]));

    assert_eq!(bar, cockpit);
    assert_eq!(
        sandbox.factory(&["bar"]).stdout,
        sandbox.factory(&["cockpit"]).stdout
    );
}

#[test]
fn each_harness_window_is_a_meter_that_counts_down_to_its_reset() {
    let sandbox = Sandbox::new();
    let resets = now_secs() + 2 * HOUR;
    hook(&sandbox, &statusline_input(80.0, resets, 40.0));

    let document = feed(&sandbox);

    let five = row(&document, "harnesses", "claude 5h");
    assert_eq!(five["kind"], "meter", "{document}");
    assert_eq!(five["value"], 0.8, "{document}");
    assert_eq!(five["text"], "80%", "{document}");
    assert_eq!(five["tone"], "warn", "{document}");
    let until = five["until"].as_str().unwrap_or_default();
    let status: Value = sandbox
        .factory(&["status", "--json"])
        .stdout
        .parse()
        .unwrap();
    assert_eq!(status["claude"]["resets"], resets * 1000, "{status}");
    assert!(until.ends_with('Z'), "{document}");
    assert_eq!(
        row(&document, "harnesses", "claude weekly")["text"],
        "40%",
        "{document}"
    );
    assert_eq!(chip(&document, "harnesses")["text"], "80%", "{document}");
    // Codex and agy have no reading in a sandbox: no row stands in for one.
    assert_eq!(rows(&document, "harnesses").len(), 2, "{document}");
}

#[test]
fn a_held_harness_is_critical() {
    let sandbox = Sandbox::new();
    hook(
        &sandbox,
        &statusline_input(41.0, now_secs() + 2 * HOUR, 99.5),
    );

    let document = feed(&sandbox);

    assert_eq!(
        row(&document, "harnesses", "claude 5h")["tone"],
        "critical",
        "{document}"
    );
    assert_eq!(
        chip(&document, "harnesses")["tone"],
        "critical",
        "{document}"
    );
}

#[test]
fn the_host_leaves_the_feed_and_status_json_keeps_its_memory_and_cpu_load() {
    let sandbox = Sandbox::new();
    sandbox.mem_available_mb(16 * 1024);
    let cpus = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    #[allow(clippy::cast_precision_loss)]
    sandbox.load_average(cpus as f64 / 2.0);
    start(&sandbox);

    let document = feed(&sandbox);

    assert!(section(&document, "host").is_null(), "{document}");
    assert!(chip(&document, "host").is_null(), "{document}");
    let out = sandbox.factory(&["status", "--json"]);
    assert_eq!(out.code, 0, "{out:?}");
    let status: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(
        status["host"],
        serde_json::json!({"total_mb": 64 * 1024, "available_mb": 16 * 1024, "cpu_percent": 50}),
        "{status}"
    );
    assert!(status["lab"]["room"]["free_mb"].is_number(), "{status}");
}

#[test]
fn a_docket_not_yet_searched_is_valid_with_an_error_no_counts_and_no_chip() {
    // The sandbox's daemon searches nothing for the Docket (tests/cli/docket.rs turns it on).
    let sandbox = Sandbox::new();
    start(&sandbox);

    let document = feed(&sandbox);

    assert_eq!(
        section(&document, "docket"),
        &serde_json::json!({"id": "docket", "title": "Docket", "error": "read failed"}),
        "{document}"
    );
    assert!(chip(&document, "docket").is_null(), "{document}");
}

#[test]
fn herdr_down_is_a_system_down_and_leaves_the_leads_unread() {
    let sandbox = Sandbox::new();
    start(&sandbox);

    let (down, document) = feed_until(&sandbox, |f| section(f, "leads")["error"] == "herdr down");

    assert!(down, "{document}");
    assert_eq!(rows(&document, "leads"), [], "{document}");
    let herdr = row(&document, "systems", "herdr");
    assert_eq!(
        (herdr["text"].as_str(), herdr["tone"].as_str()),
        (Some("down"), Some("critical")),
        "{document}"
    );
    assert_eq!(chip(&document, "systems")["tone"], "critical", "{document}");
    assert!(chip(&document, "leads").is_null(), "{document}");
}

#[test]
fn adb_and_docker_that_never_answer_are_systems_down_with_no_slot_or_phone() {
    // A sandbox's adb and docker refuse every call, and the lab has never been used.
    let sandbox = Sandbox::new();
    start(&sandbox);

    let (down, document) = feed_until(&sandbox, |f| {
        row(f, "systems", "adb")["text"] == "down" && row(f, "systems", "docker")["text"] == "down"
    });

    assert!(down, "{document}");
    assert_eq!(
        row(&document, "systems", "adb")["tone"],
        "critical",
        "{document}"
    );
    assert_eq!(
        row(&document, "systems", "docker")["tone"],
        "critical",
        "{document}"
    );
}

#[test]
fn with_the_daemon_down_the_feed_is_still_valid_says_so_and_exits_0() {
    let sandbox = Sandbox::new();

    let document = feed(&sandbox);

    let glance = document["glance"].as_array().cloned().unwrap_or_default();
    assert_eq!(glance.len(), 1, "{document}");
    assert_eq!(glance[0]["text"], "daemon down", "{document}");
    assert_eq!(glance[0]["tone"], "critical", "{document}");
    assert_eq!(
        rows(&document, "systems"),
        [("daemon".to_owned(), "down".to_owned())],
        "{document}"
    );
    for id in ["leads", "queue", "harnesses", "lab", "ci", "docket"] {
        assert_eq!(section(&document, id)["error"], "daemon down", "{document}");
    }
    assert!(
        !sandbox.path("run/factory/daemon.pid").exists(),
        "the cockpit started a daemon"
    );

    let plain = cockpit(&sandbox, false);
    assert_eq!((plain.code, plain.stdout.as_str()), (3, ""), "{plain:?}");
    assert!(
        plain.stderr.starts_with("factory: factory daemon down: "),
        "{plain:?}"
    );
}

#[test]
fn a_socket_with_no_daemon_behind_it_is_left_alone() {
    // systemd's socket with the service stopped: a call on it would start the daemon.
    let sandbox = Sandbox::new();
    std::fs::create_dir_all(sandbox.path("run/factory")).unwrap();
    let socket =
        std::os::unix::net::UnixListener::bind(sandbox.path("run/factory/factory.sock")).unwrap();
    socket.set_nonblocking(true).unwrap();

    let begun = std::time::Instant::now();
    let hooked = sandbox.factory_stdin(
        &["hook", "statusline"],
        &statusline_input(40.0, now_secs() + HOUR, 12.0),
    );
    assert_eq!(
        (hooked.code, hooked.stdout.as_str(), hooked.stderr.as_str()),
        (0, "", ""),
        "{hooked:?}"
    );
    assert!(begun.elapsed() < std::time::Duration::from_millis(500));
    let document = feed(&sandbox);
    assert_eq!(chip(&document, "systems")["text"], "daemon down");
    assert_eq!(cockpit(&sandbox, false).code, 3);

    assert!(
        matches!(socket.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
        "a call reached the socket"
    );
}

#[test]
fn a_live_socket_whose_backlog_is_full_keeps_the_hook_waiting_no_longer_than_its_patience() {
    // A daemon too busy to accept: the kernel queues no more calls, and a connect waits for room.
    let sandbox = Sandbox::new();
    std::fs::create_dir_all(sandbox.path("run/factory")).unwrap();
    let path = sandbox.path("run/factory/live.sock");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build()
        .unwrap();
    let socket = runtime.block_on(async {
        let socket = tokio::net::UnixSocket::new_stream().unwrap();
        socket.bind(&path).unwrap();
        socket.listen(0).unwrap().into_std().unwrap()
    });
    let queued = std::os::unix::net::UnixStream::connect(&path).unwrap();

    let begun = std::time::Instant::now();
    let hooked = sandbox.factory_stdin(
        &["hook", "statusline"],
        &statusline_input(40.0, now_secs() + HOUR, 12.0),
    );
    let took = begun.elapsed();

    assert_eq!(
        (hooked.code, hooked.stdout.as_str(), hooked.stderr.as_str()),
        (0, "", ""),
        "{hooked:?}"
    );
    // The hook's patience is a second; the rest is the binary's start.
    assert!(took < std::time::Duration::from_secs(3), "took {took:?}");
    drop((queued, socket));
}

/// A stand-in daemon on the live socket that takes the hook's call, then sends `reply` over and
/// over and never an answer, until the hook hangs up; true once it got the request.
fn chatter(sandbox: &Sandbox, reply: &'static [u8]) -> std::thread::JoinHandle<bool> {
    use std::io::{BufRead, BufReader, Write};
    // Past the cockpit's patience, so it gives up before the stand-in does.
    let enough = std::time::Duration::from_secs(20);
    std::fs::create_dir_all(sandbox.path("run/factory")).unwrap();
    let socket =
        std::os::unix::net::UnixListener::bind(sandbox.path("run/factory/live.sock")).unwrap();
    socket.set_nonblocking(true).unwrap();
    std::thread::spawn(move || {
        let mut accepted = None;
        if !poll_until(|| {
            accepted = socket.accept().ok();
            accepted.is_some()
        }) {
            return false;
        }
        let Some((stream, _)) = accepted else {
            return false;
        };
        stream.set_nonblocking(false).unwrap();
        stream.set_read_timeout(Some(enough)).unwrap();
        stream.set_write_timeout(Some(enough)).unwrap();
        let mut request = String::new();
        let read = BufReader::new(&stream).read_line(&mut request);
        let call: Option<Value> = serde_json::from_str(&request).ok();
        if read.is_err()
            || !request.ends_with('\n')
            || call.is_none_or(|call| call["method"].is_null())
        {
            return false;
        }
        let begun = std::time::Instant::now();
        while begun.elapsed() < enough && (&stream).write_all(reply).is_ok() {}
        true
    })
}

fn assert_the_hook_keeps_its_patience(sandbox: &Sandbox, daemon: std::thread::JoinHandle<bool>) {
    let begun = std::time::Instant::now();
    let hooked = sandbox.factory_stdin(
        &["hook", "statusline"],
        &statusline_input(40.0, now_secs() + HOUR, 12.0),
    );
    let took = begun.elapsed();

    assert_eq!(
        (hooked.code, hooked.stdout.as_str(), hooked.stderr.as_str()),
        (0, "", ""),
        "{hooked:?}"
    );
    // The hook's patience is a second; the rest is the binary's start.
    assert!(took < std::time::Duration::from_secs(3), "took {took:?}");
    assert!(daemon.join().unwrap(), "the hook never sent its call");
}

#[test]
fn a_daemon_that_only_sends_notes_keeps_the_hook_no_longer_than_its_patience() {
    // Every line in time, the answer never: the patience is one deadline, not one per line.
    let sandbox = Sandbox::new();
    let daemon = chatter(&sandbox, b"{\"id\":1,\"note\":\"busy\"}\n");
    assert_the_hook_keeps_its_patience(&sandbox, daemon);
}

#[test]
fn a_daemon_that_never_answers_leaves_the_cockpit_a_next_step() {
    let sandbox = Sandbox::new();
    let daemon = chatter(&sandbox, b"{\"id\":1,\"note\":\"busy\"}\n");

    let plain = cockpit(&sandbox, false);

    assert_eq!((plain.code, plain.stdout.as_str()), (3, ""), "{plain:?}");
    assert!(
        plain.stderr.starts_with("factory: factory daemon down: ")
            && plain.stderr.contains("did not answer within 10s; see ")
            && plain.stderr.trim_end().ends_with(" and retry"),
        "{plain:?}"
    );
    assert!(daemon.join().unwrap(), "the cockpit never sent its call");
}

#[test]
fn a_reply_that_never_ends_its_line_keeps_the_hook_no_longer_than_its_patience() {
    // Bytes in time, never a whole line: no socket read waits out a timeout.
    let sandbox = Sandbox::new();
    let daemon = chatter(&sandbox, &[b' '; 64]);
    assert_the_hook_keeps_its_patience(&sandbox, daemon);
}

#[test]
fn a_bad_config_is_no_daemon_down_and_keeps_the_exit_table() {
    let sandbox = Sandbox::new();
    assert_eq!(sandbox.factory(&["monitor", "status"]).code, 0);
    configure(&sandbox, "[claude]\nhold_at_percent = 0\n");

    let plain = cockpit(&sandbox, false);
    assert_eq!((plain.code, plain.stdout.as_str()), (3, ""), "{plain:?}");
    assert!(
        plain.stderr.contains("config.toml") && !plain.stderr.contains("daemon down"),
        "{plain:?}"
    );
    let out = cockpit(&sandbox, true);
    assert_eq!((out.code, out.stderr.as_str()), (3, ""), "{out:?}");
    let error: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(error["exit"], 3, "{error}");
    let message = error["error"].as_str().unwrap_or_default();
    assert!(
        message.contains("config.toml") && !message.contains("daemon down"),
        "{error}"
    );
    assert!(error.get("glance").is_none(), "{error}");
}

#[test]
fn the_cockpit_runs_no_external_command_and_asks_herdr_nothing() {
    let (sandbox, world) = lab();
    let herdr = FakeHerdr::start(&sandbox);
    monitor::lead(&sandbox, &herdr, 1, "cart", "working");
    let a = Agent::start();
    let held = run(for_owner(
        &sandbox,
        &world.worktree("demo-a"),
        a.pid(),
        &["acquire", "--no-device"],
    ));
    assert_eq!(held.code, 0, "{held:?}");
    world
        .apply("plug FAKEPHONE01 device usb:1-1 model:Pixel_8")
        .unwrap();
    // The daemon's first look at herdr is its own, at its start; its stacks' sweep is its own
    // too, once the lease is granted. A phone showing up or being probed wakes waiters, not that
    // sweep, so the sweep the grant woke is the last, and it is over once the daemon says so.
    let mut last = Value::Null;
    assert!(
        poll_until(|| {
            last = feed(&sandbox);
            slot_checked(&sandbox)
                && sweep_over(&sandbox)
                && chip(&last, "leads")["text"] == "1 running"
                && row(&last, "lab", "phones")["text"] == "1/1 ready"
        }),
        "{last}"
    );
    let tools = [
        "adb",
        "docker",
        "systemctl",
        "gh",
        "herdr",
        "codex",
        "claude",
        "agy",
    ];
    let calls = |sandbox: &Sandbox| -> Vec<usize> {
        tools.iter().map(|tool| sandbox.calls(tool).len()).collect()
    };
    let (before, herdr_before) = (calls(&sandbox), herdr.methods());

    for _ in 0..3 {
        assert_eq!(cockpit(&sandbox, false).code, 0);
        feed(&sandbox);
    }

    assert_eq!(calls(&sandbox), before);
    assert_eq!(herdr.methods(), herdr_before);
}

#[test]
fn the_line_keeps_the_output_contract() {
    let sandbox = Sandbox::new();
    start(&sandbox);
    hook(
        &sandbox,
        &statusline_input(12.0, now_secs() + 2 * HOUR, 40.0),
    );

    let out = cockpit(&sandbox, false);

    assert_eq!(out.stdout_lines().len(), 1, "{out:?}");
    assert!(out.stdout.chars().count() <= 200, "{out:?}");
}
