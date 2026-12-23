//! adb by its full path (#187): a command run in a lease that holds devices finds the adb server
//! on `ANDROID_ADB_SERVER_PORT` at the lease's own proxy in the daemon. The proxy forwards each
//! connection to the real server, keeps the device a connection is for while it lasts, and refuses
//! one for a device a waiter took from the lease, as devlab's `adb` does.

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use super::lab::{devlab, write_machine_config};
use super::lab_reclaim::{Owner, one_phone, owned_by, spawned_by};
use crate::support::proc::FakeProc;
use crate::support::world::{World, poll_until};
use crate::support::{Sandbox, finish, run, stop_daemon};

/// A fake adb server on 127.0.0.1: it reads each connection's first request, keeps it, answers
/// `OKAY` and holds the connection until the client closes it.
struct AdbServer {
    port: u16,
    requests: Arc<Mutex<Vec<String>>>,
}

impl AdbServer {
    fn start() -> AdbServer {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind the adb server");
        let port = listener.local_addr().expect("the adb server's port").port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let kept = Arc::clone(&requests);
        thread::spawn(move || {
            for conn in listener.incoming().flatten() {
                let kept = Arc::clone(&kept);
                thread::spawn(move || serve(conn, &kept));
            }
        });
        AdbServer { port, requests }
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().expect("the requests").clone()
    }
}

fn serve(mut conn: TcpStream, kept: &Mutex<Vec<String>>) {
    let mut head = [0u8; 4];
    if conn.read_exact(&mut head).is_err() {
        return;
    }
    let Some(len) = std::str::from_utf8(&head)
        .ok()
        .and_then(|h| usize::from_str_radix(h, 16).ok())
    else {
        return;
    };
    let mut body = vec![0u8; len];
    if conn.read_exact(&mut body).is_err() {
        return;
    }
    kept.lock()
        .expect("the requests")
        .push(String::from_utf8_lossy(&body).into_owned());
    let _ = conn.write_all(b"OKAY");
    let mut rest = Vec::new();
    let _ = conn.read_to_end(&mut rest);
}

/// `one_phone` with `server` as the adb server devlab and its commands find.
fn one_phone_on(server: &AdbServer) -> (Sandbox, World) {
    let (sandbox, world) = one_phone();
    let sandbox = sandbox.env("ANDROID_ADB_SERVER_PORT", server.port.to_string());
    (sandbox, world)
}

/// Bash that sends adb's request `$1` on a new connection, fd 3, to the adb server the
/// command finds, as an adb run by its full path does.
const ASK: &str = r#"ask() { exec 3<>"/dev/tcp/127.0.0.1/$ANDROID_ADB_SERVER_PORT" || exit 9; printf '%04x%s' "${#1}" "$1" >&3; }"#;

/// Bash that waits, a minute at most, for `file` to exist.
fn until(file: &Path) -> String {
    format!(
        "i=0; while [ ! -e '{}' ] && [ $i -lt 600 ]; do sleep 0.1; i=$((i+1)); done",
        file.display()
    )
}

#[test]
fn adb_by_full_path_keeps_its_phone_while_connected_and_is_refused_once_it_is_reclaimed() {
    let server = AdbServer::start();
    let (sandbox, world) = one_phone_on(&server);
    let (a, b) = (Owner::new(), Owner::new());
    let (wt_a, wt_b) = (world.worktree("plain-a"), world.worktree("plain-b"));
    let [first, close, go, second, any] =
        ["first", "close", "go", "second", "any"].map(|f| sandbox.path(f));
    let script = format!(
        "{ASK}\nask \"host:transport:$ANDROID_SERIAL\"; head -c4 <&3 > '{}'\n{}; exec 3>&-\n{}\nask \"host:transport:$ANDROID_SERIAL\"; cat <&3 > '{}'\nask host:transport-any; cat <&3 > '{}'\n",
        first.display(),
        until(&close),
        until(&go),
        second.display(),
        any.display()
    );
    let run = spawned_by(
        &wt_a,
        &a,
        devlab(
            &sandbox,
            &wt_a,
            &["run", "--phone", "--", "bash", "-c", &script],
        ),
    );
    assert!(
        poll_until(|| fs::read_to_string(&first).is_ok_and(|r| r == "OKAY")),
        "the run's first connection was never answered"
    );

    let kept = owned_by(&sandbox, &wt_b, &b, &["acquire", "--phone", "--wait", "2"]);
    fs::write(&close, "").expect("close the connection");
    let taken = owned_by(&sandbox, &wt_b, &b, &["acquire", "--phone", "--wait", "20"]);
    fs::write(&go, "").expect("let the run go on");
    let ran = finish(run);

    assert_eq!(kept.code, 75, "{kept:?}");
    assert!(
        taken.stdout.contains("ANDROID_SERIAL=FAKEPHONE01"),
        "{taken:?}"
    );
    assert_eq!(ran.code, 0, "{ran:?}");
    let reason = "phone FAKEPHONE01 (Pixel 8) was reclaimed after 0 min idle: run devlab acquire to replace it";
    let refused = format!("FAIL{:04x}{reason}", reason.len());
    assert_eq!(
        fs::read_to_string(&second).expect("the second answer"),
        refused
    );
    // A connection the server would pick a device for may get the taken one too.
    assert_eq!(fs::read_to_string(&any).expect("the third answer"), refused);
    assert_eq!(server.requests(), ["host:transport:FAKEPHONE01"]);
}

#[test]
fn a_connection_that_closed_between_looks_keeps_its_phone_for_the_idle_timer_from_its_close() {
    let server = AdbServer::start();
    let (sandbox, world) = one_phone_on(&server);
    // 1.8 s: a phone idles only that long after its last use.
    write_machine_config(&sandbox, r#""deviceIdleMin": 0.03"#);
    let (a, b) = (Owner::new(), Owner::new());
    let (wt_a, wt_b) = (world.worktree("plain-a"), world.worktree("plain-b"));
    let [first, close, closed, go] = ["first", "close", "closed", "go"].map(|f| sandbox.path(f));
    // The connection lasts until the test closes it, then the command runs on without adb.
    let script = format!(
        "{ASK}\nask \"host:transport:$ANDROID_SERIAL\"; head -c4 <&3 > '{}'\n{}; exec 3>&-; touch '{}'\n{}\n",
        first.display(),
        until(&close),
        closed.display(),
        until(&go)
    );
    let run = spawned_by(
        &wt_a,
        &a,
        devlab(
            &sandbox,
            &wt_a,
            &["run", "--phone", "--", "bash", "-c", &script],
        ),
    );
    assert!(
        poll_until(|| fs::read_to_string(&first).is_ok_and(|r| r == "OKAY")),
        "the run's connection was never answered"
    );
    // The connection outlasts the timer: a waiter gives up on the phone meanwhile.
    let outlasted = owned_by(
        &sandbox,
        &wt_b,
        &b,
        &["acquire", "--phone", "--wait", "2.3"],
    );
    let closing = Instant::now();
    fs::write(&close, "").expect("close the connection");
    assert!(
        poll_until(|| closed.exists()),
        "the run's connection never closed"
    );

    let kept = owned_by(
        &sandbox,
        &wt_b,
        &b,
        &["acquire", "--phone", "--wait", "0.3"],
    );
    let kept_by = closing.elapsed();
    let taken = owned_by(&sandbox, &wt_b, &b, &["acquire", "--phone", "--wait", "20"]);
    fs::write(&go, "").expect("let the run end");
    let ran = finish(run);

    assert_eq!(outlasted.code, 75, "{outlasted:?}");
    // A machine so slow that the timer ran out meanwhile gives the phone up by right.
    assert!(
        kept.code == 75 || kept_by > Duration::from_millis(1800),
        "{kept:?}, {kept_by:?} after the close"
    );
    assert!(
        taken.stdout.contains("ANDROID_SERIAL=FAKEPHONE01"),
        "{taken:?}"
    );
    assert_eq!(ran.code, 0, "{ran:?}");
}

#[test]
fn a_connection_for_one_of_two_phones_keeps_that_one_and_a_waiter_gets_the_other() {
    let server = AdbServer::start();
    let (sandbox, world) = one_phone_on(&server);
    // Both phones to one owner, also while another waits for one.
    write_machine_config(&sandbox, r#""deviceIdleMin": 0, "maxDevicesPerOwner": 2"#);
    world
        .apply("plug FAKEPHONE02 device usb:1-2 model:Pixel_7")
        .unwrap();
    let (a, b) = (Owner::new(), Owner::new());
    let (wt_a, wt_b) = (world.worktree("plain-a"), world.worktree("plain-b"));
    let [used, go] = ["used", "go"].map(|f| sandbox.path(f));
    let script = format!(
        "{ASK}\nask \"host:transport:$ANDROID_SERIAL\"; head -c4 <&3 >/dev/null; echo \"$ANDROID_SERIAL\" > '{}'\n{}\n",
        used.display(),
        until(&go)
    );
    let run = spawned_by(
        &wt_a,
        &a,
        devlab(
            &sandbox,
            &wt_a,
            &["run", "--phone", "--pair", "--", "bash", "-c", &script],
        ),
    );
    assert!(
        poll_until(|| fs::read_to_string(&used).is_ok_and(|s| s.ends_with('\n'))),
        "the run's connection was never answered"
    );
    let used = fs::read_to_string(&used).expect("the phone used");
    let other = if used.trim() == "FAKEPHONE01" {
        "FAKEPHONE02"
    } else {
        "FAKEPHONE01"
    };

    let taken = owned_by(&sandbox, &wt_b, &b, &["acquire", "--phone", "--wait", "20"]);
    let status = owned_by(&sandbox, &wt_a, &a, &["status"]);
    fs::write(&go, "").expect("let the run end");
    let ran = finish(run);

    assert!(
        taken.stdout.contains(&format!("ANDROID_SERIAL={other}")),
        "{taken:?}"
    );
    // The phone the connection is for stays with the run's lease.
    assert!(
        status
            .stdout
            .lines()
            .any(|l| l.contains(used.trim()) && l.contains("lease 1 plain-a")),
        "{status:?}"
    );
    assert_eq!(ran.code, 0, "{ran:?}");
}

#[test]
fn killing_the_adb_server_from_a_lease_is_refused() {
    let server = AdbServer::start();
    let (sandbox, world) = one_phone_on(&server);
    let a = Owner::new();
    let wt_a = world.worktree("plain-a");
    let answer = sandbox.path("answer");
    let script = format!("{ASK}\nask host:kill; cat <&3 > '{}'\n", answer.display());

    let ran = finish(spawned_by(
        &wt_a,
        &a,
        devlab(
            &sandbox,
            &wt_a,
            &["run", "--phone", "--", "bash", "-c", &script],
        ),
    ));

    assert_eq!(ran.code, 0, "{ran:?}");
    let why = "adb kill-server is refused in a devlab lease: every lease shares the adb server";
    assert_eq!(
        fs::read_to_string(&answer).expect("the answer"),
        format!("FAIL{:04x}{why}", why.len())
    );
    assert!(server.requests().is_empty(), "{:?}", server.requests());
}

#[test]
fn a_runs_adb_finds_its_proxy_on_the_same_port_after_a_daemon_restart() {
    let server = AdbServer::start();
    let (sandbox, world) = one_phone_on(&server);
    let (a, b) = (Owner::new(), Owner::new());
    let (wt_a, wt_b) = (world.worktree("plain-a"), world.worktree("plain-b"));
    let [first, go, second] = ["first", "go", "second"].map(|f| sandbox.path(f));
    // One connection before the restart, one after, to the port the command was given.
    let script = format!(
        "{ASK}\nask \"host:transport:$ANDROID_SERIAL\"; head -c4 <&3 > '{}'; exec 3>&-\n{}\nask \"host:transport:$ANDROID_SERIAL\"; head -c4 <&3 > '{}'; exec 3>&-\n",
        first.display(),
        until(&go),
        second.display()
    );
    let run = spawned_by(
        &wt_a,
        &a,
        devlab(
            &sandbox,
            &wt_a,
            &["run", "--phone", "--", "bash", "-c", &script],
        ),
    );
    assert!(
        poll_until(|| fs::read_to_string(&first).is_ok_and(|r| r == "OKAY")),
        "the run's first connection was never answered"
    );

    stop_daemon(&sandbox);
    // The next call starts another daemon.
    let status = owned_by(&sandbox, &wt_b, &b, &["status"]);
    fs::write(&go, "").expect("let the run go on");
    let ran = finish(run);

    assert_eq!(status.code, 0, "{status:?}");
    assert_eq!(ran.code, 0, "{ran:?}");
    assert_eq!(
        fs::read_to_string(&second).ok().as_deref(),
        Some("OKAY"),
        "the second connection reached no proxy"
    );
    assert_eq!(
        server.requests(),
        ["host:transport:FAKEPHONE01", "host:transport:FAKEPHONE01"]
    );
}

/// The daemon's log: what it said on stderr.
fn daemon_log(sandbox: &Sandbox) -> String {
    fs::read_to_string(sandbox.path("run/factory/daemon.log")).unwrap_or_default()
}

/// Adds adb server `pid` on `port` to `proc`, as an adb client forks one: `adb -L tcp:<port>
/// fork-server server`.
fn adb_server_process(proc: &FakeProc, pid: u32, port: u16) {
    let dir = proc.process(pid, format!("{pid} (adb) S 1 {pid} {pid} 0").as_bytes(), "");
    fs::write(dir.join("comm"), "adb\n").expect("name the process");
    let cmdline = format!("adb\0-L\0tcp:{port}\0fork-server\0server\0--reply-fd\x004\0");
    fs::write(dir.join("cmdline"), cmdline).expect("write its command line");
}

#[test]
fn a_daemon_that_starts_stops_an_adb_server_on_another_port_and_says_so() {
    let (ours, stray) = (AdbServer::start(), AdbServer::start());
    let (sandbox, world) = one_phone_on(&ours);
    let proc = FakeProc::new(&sandbox);
    adb_server_process(&proc, 4100, ours.port);
    adb_server_process(&proc, 4242, stray.port);
    let sandbox = sandbox.env("FACTORY_PROC_DIR", proc.root());
    let wt = world.worktree("plain-a");

    assert_eq!(run(devlab(&sandbox, &wt, &["status"])).code, 0);

    assert!(
        poll_until(|| stray.requests() == ["host:kill"]),
        "{:?}",
        stray.requests()
    );
    let said = format!(
        "factory: lab: stopped a stray adb server on port {} (pid 4242): it can hold every phone's USB away from the lab's server on port {} (#214)",
        stray.port, ours.port
    );
    assert!(
        poll_until(|| daemon_log(&sandbox).contains(&said)),
        "{}",
        daemon_log(&sandbox)
    );
    assert!(
        !ours.requests().iter().any(|r| r == "host:kill"),
        "{:?}",
        ours.requests()
    );
    let events = sandbox.events("lab-adb-stray");
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(
        events[0]["port"],
        serde_json::json!(stray.port),
        "{events:?}"
    );
    assert_eq!(events[0]["stopped"], "yes", "{events:?}");
}

#[test]
fn a_stray_that_cannot_be_stopped_is_said_once_while_later_looks_stop_new_ones() {
    let ours = AdbServer::start();
    let (sandbox, world) = one_phone_on(&ours);
    let proc = FakeProc::new(&sandbox);
    adb_server_process(&proc, 4100, ours.port);
    // Nothing answers on the stuck stray's port, so it can't be asked to stop.
    let stuck = TcpListener::bind("127.0.0.1:0")
        .expect("bind a port")
        .local_addr()
        .expect("its port")
        .port();
    adb_server_process(&proc, 4300, stuck);
    let sandbox = sandbox
        .env("FACTORY_PROC_DIR", proc.root())
        .env("FACTORY_ADB_LOOK_MS", "200");
    let wt = world.worktree("plain-a");

    assert_eq!(run(devlab(&sandbox, &wt, &["status"])).code, 0);
    let stuck_said = format!(
        "factory: lab: found a stray adb server on port {stuck} (pid 4300) that holds every phone's USB away from the lab's server on port {}, and cannot stop it",
        ours.port
    );
    assert!(
        poll_until(|| daemon_log(&sandbox).contains(&stuck_said)),
        "{}",
        daemon_log(&sandbox)
    );

    // A stray that starts later is stopped by a later look.
    let late = AdbServer::start();
    adb_server_process(&proc, 4242, late.port);
    assert!(
        poll_until(|| late.requests().iter().any(|r| r == "host:kill")),
        "{:?}",
        late.requests()
    );
    let stopped = format!(
        "factory: lab: stopped a stray adb server on port {} (pid 4242)",
        late.port
    );
    assert!(
        poll_until(|| daemon_log(&sandbox).contains(&stopped)),
        "{}",
        daemon_log(&sandbox)
    );

    let log = daemon_log(&sandbox);
    assert_eq!(log.matches(&stuck_said).count(), 1, "{log}");
    let events = sandbox.events("lab-adb-stray");
    let unstopped: Vec<_> = events.iter().filter(|e| e["stopped"] == "no").collect();
    assert_eq!(unstopped.len(), 1, "{events:?}");
    assert_eq!(unstopped[0]["port"], serde_json::json!(stuck), "{events:?}");
}

#[test]
fn a_leases_proxy_port_refuses_adb_after_the_lease_ends_so_no_adb_server_starts_there() {
    let server = AdbServer::start();
    let (sandbox, world) = one_phone_on(&server);
    let a = Owner::new();
    let wt_a = world.worktree("plain-a");
    let port_file = sandbox.path("port");
    let script = format!(
        "printf %s \"$ANDROID_ADB_SERVER_PORT\" > '{}'\n",
        port_file.display()
    );
    let ran = finish(spawned_by(
        &wt_a,
        &a,
        devlab(
            &sandbox,
            &wt_a,
            &["run", "--phone", "--", "bash", "-c", &script],
        ),
    ));
    assert_eq!(ran.code, 0, "{ran:?}");
    let port: u16 = fs::read_to_string(&port_file)
        .expect("the proxy port")
        .parse()
        .expect("a port");

    // What adb run by a process the lease left behind would ask, once the lease is gone.
    let ask = || {
        let mut conn = TcpStream::connect(("127.0.0.1", port)).ok()?;
        conn.write_all(b"000chost:version").ok()?;
        let mut answer = String::new();
        conn.read_to_string(&mut answer).ok()?;
        Some(answer)
    };
    let why = "devlab lease 1 has ended: its adb proxy passes nothing on; run adb in a lease";
    let refused = format!("FAIL{:04x}{why}", why.len());
    assert!(
        poll_until(|| ask().as_deref() == Some(refused.as_str())),
        "{:?}",
        ask()
    );
    assert!(
        !server.requests().iter().any(|r| r == "host:version"),
        "{:?}",
        server.requests()
    );
}

/// How many reads process `pid` has made, as the kernel counts them.
fn reads(pid: &str) -> u64 {
    let io = fs::read_to_string(format!("/proc/{pid}/io")).expect("read the daemon's io");
    io.lines()
        .find_map(|line| line.strip_prefix("syscr: ")?.parse().ok())
        .expect("a syscr line")
}

#[test]
fn an_adb_call_nobody_waits_behind_costs_the_daemon_few_reads() {
    let server = AdbServer::start();
    let (sandbox, world) = one_phone_on(&server);
    // No probe of the phone comes in between.
    write_machine_config(&sandbox, r#""deviceIdleMin": 0, "readinessCheckSec": 3600"#);
    let a = Owner::new();
    let (wt, wt_b) = (world.worktree("plain-a"), world.worktree("demo-b"));
    // The owner holds another lease, as a lead does.
    let other = owned_by(&sandbox, &wt_b, &a, &["acquire", "--no-device"]);
    assert_eq!(other.code, 0, "{other:?}");
    let [ready, go, done, over] = ["ready", "go", "done", "over"].map(|f| sandbox.path(f));
    // What one `adb shell` does: devlab's adb tells the daemon, and the real one asks the server
    // for its version, then for the phone.
    let script = format!(
        "{ASK}\ntouch '{}'; {}\nfor i in {{1..20}}; do adb -s \"$ANDROID_SERIAL\" shell true\n\
         ask host:version; exec 3>&-; ask \"host:transport:$ANDROID_SERIAL\"; head -c4 <&3 >/dev/null; exec 3>&-; done\n\
         touch '{}'; {}\n",
        ready.display(),
        until(&go),
        done.display(),
        until(&over)
    );
    let run = spawned_by(
        &wt,
        &a,
        devlab(
            &sandbox,
            &wt,
            &["run", "--phone", "--", "bash", "-c", &script],
        ),
    );
    assert!(poll_until(|| ready.exists()), "the run never began");
    let pid = fs::read_to_string(sandbox.path("run/factory/daemon.pid")).expect("the daemon's pid");

    let before = reads(pid.trim());
    fs::write(&go, "").expect("let the run go on");
    assert!(poll_until(|| done.exists()), "the adb calls never ended");
    let each = (reads(pid.trim()) - before) / 20;
    fs::write(&over, "").expect("end the run");
    let ran = finish(run);

    assert_eq!(ran.code, 0, "{ran:?}");
    assert!(each < 50, "{each} reads for one adb call");
}
