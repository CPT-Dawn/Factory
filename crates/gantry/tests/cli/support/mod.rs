//! The sandbox every binary-seam test runs in.
//!
//! A [`Sandbox`] is a temp directory holding the state, runtime, config and home directories
//! the binary sees, and a `bin` directory first on its PATH. Every tool in [`FAKED_TOOLS`] gets
//! a fake there that records each call and refuses with exit 127 until a test scripts it with
//! [`Sandbox::fake`], so a test can never reach the real adb, docker, gh or reviewer.
//!
//! The binary runs with a cleared environment: only the variables set here, plus those a test
//! adds with [`Sandbox::env`], reach it. A daemon the binary starts, and every other process still
//! running in the sandbox, is killed when the sandbox drops.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use jiff::Timestamp;
use jiff::tz::TimeZone;
use rustix::process::{Pid, Signal, kill_process, kill_process_group};
use tempfile::TempDir;

pub mod github;
pub mod golden;
pub mod proc;
pub mod seed;
pub mod socket_unit;
pub mod world;

/// External tools faked on every sandbox's PATH. Add a tool here when a command starts using it.
pub const FAKED_TOOLS: &[&str] = &[
    "adb",
    "docker",
    "systemctl",
    "gh",
    "agy",
    "codex",
    "claude",
    "systemd-run",
    "avdmanager",
    "emulator",
    "notify-send",
    "unshare",
    "bwrap",
    "xdg-dbus-proxy",
    "ssh",
];

/// The fake that `codex app-server` is handed on to: the daemon's read of Codex's usage windows.
/// A test scripts it with `sandbox.fake(APP_SERVER, body)`; `calls(APP_SERVER)` counts the asks.
/// It refuses with exit 127 until then.
pub const APP_SERVER: &str = "codex-app-server";

/// A fake `bwrap` that puts up no guard: it runs the command after its `--` as it is.
pub const BWRAP_PASSES: &str =
    "while [ $# -gt 0 ] && [ \"$1\" != -- ]; do shift; done\nshift\nexec \"$@\"";

/// A fake `xdg-dbus-proxy` that says it listens, as the real one does on its `--fd=1`, and then
/// waits to be stopped, with a child of its own beside it. It notes both pids in `proxy.pids`.
pub const PROXY_LISTENS: &str =
    "sleep 60 &\necho $! $$ >> \"$(dirname \"$0\")/proxy.pids\"\nprintf x\nexec sleep 60";

/// How long any one process a test runs may take before the test fails.
pub const DEADLINE: Duration = Duration::from_secs(30);

const GANTRY: &str = env!("CARGO_BIN_EXE_gantry");
/// The script every fake is a symlink to. It is never written while the tests run, so no exec of
/// a fake can fail with "Text file busy", the failure [`write_executable`] is about.
const FAKE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cli/support/fake.sh");
/// Separates the arguments of one recorded call, and one call from the next.
const ARG_END: char = '\u{1f}';
const CALL_END: char = '\u{1e}';

pub struct Sandbox {
    dir: TempDir,
    env: Vec<(String, OsString)>,
}

/// What a finished process showed: its exit code, stdout and stderr.
#[derive(Debug)]
pub struct Run {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Sandbox {
    pub fn new() -> Sandbox {
        let dir = tempfile::Builder::new()
            .prefix("gantry-test-")
            .tempdir()
            .expect("create the sandbox dir");
        let sandbox = Sandbox {
            dir,
            env: Vec::new(),
        };
        for sub in ["home", "state", "config", "bin", "calls", "scripts"] {
            fs::create_dir(sandbox.path(sub)).expect("create a sandbox subdir");
        }
        // A host with 64 GB available, so a claim is admitted unless a test says otherwise: the
        // machine's own memory is never read.
        sandbox.mem_available_mb(64 * 1024);
        // An idle CPU: the machine's own load is never read.
        sandbox.load_average(0.0);
        // An empty USB bus, as a machine with nothing plugged in shows it.
        fs::create_dir_all(sandbox.path("sysfs/bus/usb/devices")).expect("create the USB bus");
        fs::DirBuilder::new()
            .mode(0o700)
            .create(sandbox.path("run"))
            .expect("create the runtime dir");
        for tool in FAKED_TOOLS.iter().chain(&[APP_SERVER]) {
            symlink(FAKE, sandbox.path("bin").join(tool)).expect("link a fake");
        }
        sandbox
    }

    /// Gives the sandbox's host `mb` of `MemAvailable`, in the meminfo `GANTRY_MEMINFO` names.
    pub fn mem_available_mb(&self, mb: i64) {
        let kb = mb * 1024;
        // Written whole and renamed into place, so a reader never sees half of it.
        let fresh = self.path("meminfo.new");
        fs::write(
            &fresh,
            format!(
                "MemTotal:       67108864 kB\nMemFree:        1024 kB\nMemAvailable:   {kb} kB\n"
            ),
        )
        .expect("write the meminfo");
        fs::rename(&fresh, self.path("meminfo")).expect("put the meminfo in place");
    }

    /// Gives the sandbox's host a 1-minute load average of `load`, in the loadavg
    /// `GANTRY_LOADAVG` names.
    pub fn load_average(&self, load: f64) {
        let fresh = self.path("loadavg.new");
        fs::write(&fresh, format!("{load:.2} 0.00 0.00 1/100 1\n")).expect("write the loadavg");
        fs::rename(&fresh, self.path("loadavg")).expect("put the loadavg in place");
    }

    /// A path inside the sandbox.
    pub fn path(&self, rel: impl AsRef<Path>) -> PathBuf {
        self.dir.path().join(rel)
    }

    /// Adds a variable to the environment of every process the sandbox runs.
    pub fn env(mut self, key: &str, value: impl AsRef<OsStr>) -> Sandbox {
        self.env.push((key.to_owned(), value.as_ref().to_owned()));
        self
    }

    /// The event ledger factory-stats reads, under the sandbox's default state dir. Tests read it
    /// directly because it is a public output format, read by another tool, not daemon state; no
    /// gantry command reads it back.
    pub fn ledger(&self) -> PathBuf {
        self.path("state/gantry/events.jsonl")
    }

    /// The ledger's lines; none when it doesn't exist yet.
    pub fn ledger_lines(&self) -> Vec<String> {
        lines_of(&self.ledger())
    }

    /// The ledger's events of type `kind`, oldest first. A line that is no JSON yet, as one the
    /// daemon is still writing when a poll reads it, is left out: the next read has it whole.
    pub fn events(&self, kind: &str) -> Vec<serde_json::Value> {
        self.ledger_lines()
            .iter()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|event| event["type"] == kind)
            .collect()
    }

    /// Scripts the fake `tool`: `body` is shell that runs after the call is recorded, with the
    /// call's arguments in `$@`.
    ///
    /// The fake `codex` hands `codex app-server` (the daemon's reading of the plan's windows) on
    /// to the fake [`APP_SERVER`], so what a test scripts for reviews never sees it.
    pub fn fake(&self, tool: &str, body: &str) {
        // Renamed into place, so a call meanwhile runs one script or the other, whole.
        let fresh = self.path(format!("scripts/{tool}.new"));
        fs::write(&fresh, format!("{body}\n")).expect("write a fake's script");
        fs::rename(&fresh, self.path("scripts").join(tool)).expect("put a fake's script in place");
        match symlink(FAKE, self.path("bin").join(tool)) {
            Err(e) if e.kind() != ErrorKind::AlreadyExists => panic!("link the fake {tool}: {e}"),
            _ => {}
        }
    }

    /// Every call the fake `tool` received, oldest first, as its arguments.
    pub fn calls(&self, tool: &str) -> Vec<Vec<String>> {
        let recorded = fs::read_to_string(self.path("calls").join(tool)).unwrap_or_default();
        recorded
            .split_terminator(CALL_END)
            .map(|call| call.split_terminator(ARG_END).map(str::to_owned).collect())
            .collect()
    }

    /// A command for `program` with the sandbox's environment and nothing else.
    pub fn command(&self, program: impl AsRef<OsStr>, args: &[&str]) -> Command {
        let mut cmd = Command::new(program);
        let path = format!("{}:/usr/bin:/bin", self.path("bin").display());
        cmd.args(args)
            .env_clear()
            .env("PATH", path)
            .env("HOME", self.path("home"))
            .env("XDG_STATE_HOME", self.path("state"))
            .env("XDG_CONFIG_HOME", self.path("config"))
            // The CI slice's memory files are the sandbox's: none until a test writes them.
            .env("DEVLAB_CGROUP_ROOT", self.path("cgroup"))
            .env("XDG_RUNTIME_DIR", self.path("run"))
            // The USB bus of the sandbox, empty unless a test lays one out: the machine's own is
            // never read (#73). A test that removes it has a bus that can't be read.
            .env("GANTRY_SYSFS_ROOT", self.path("sysfs"))
            // The host's memory as the sandbox's meminfo says it, read by the test build only.
            .env("GANTRY_MEMINFO", self.path("meminfo"))
            // The CPU load as the sandbox's loadavg says it, read by the test build only.
            .env("GANTRY_LOADAVG", self.path("loadavg"))
            // No daemon stats pass, which reads GitHub as the daemon starts, unless a test asks
            // for it (`GANTRY_STATS_PASSES=on`).
            .env("GANTRY_STATS_PASSES", "off")
            // A lease's phone that drops off adb is given up soon, unless a test plugs it in again.
            .env("GANTRY_DROP_MS", "300")
            // No Docket search, which reads GitHub as the daemon starts, unless a test asks for
            // it (`GANTRY_DOCKET_SEARCHES=on`).
            .env("GANTRY_DOCKET_SEARCHES", "off")
            // gh, the fake one, reads GitHub, unless a test serves it over HTTP (`Api`): no test
            // reaches the real one.
            .env("GANTRY_GITHUB_PORT", "off")
            // A disk with room, read by the test build only: the machine's own is never judged.
            .env("GANTRY_DISK_PERCENT", "10")
            // No daily doctor run, whose event would join the ledger's, unless a test asks for it
            // (`GANTRY_DOCTOR_RUNS=on`).
            .env("GANTRY_DOCTOR_RUNS", "off")
            // No look for new models, which asks agy as the daemon starts, unless a test asks for
            // it (`GANTRY_MODEL_LOOKS=on`).
            .env("GANTRY_MODEL_LOOKS", "off")
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            .current_dir(self.dir.path())
            .stdin(Stdio::null());
        cmd
    }

    /// A command for the built `gantry` binary.
    pub fn gantry_command(&self, args: &[&str]) -> Command {
        self.command(GANTRY, args)
    }

    /// Runs the built `gantry` binary to completion.
    pub fn gantry(&self, args: &[&str]) -> Run {
        run(self.gantry_command(args))
    }

    /// Runs the built `gantry` binary to completion with `input` on its stdin.
    pub fn gantry_stdin(&self, args: &[&str], input: &str) -> Run {
        let mut cmd = self.gantry_command(args);
        cmd.stdin(Stdio::piped());
        let mut child = spawn(cmd);
        let written = child
            .stdin
            .take()
            .expect("the child's stdin")
            .write_all(input.as_bytes());
        // A command may exit without reading its stdin, as one that refuses its arguments does:
        // the write then finds the pipe closed, which is no failure of the run.
        if let Err(e) = written {
            assert_eq!(
                e.kind(),
                ErrorKind::BrokenPipe,
                "write the child's stdin: {e}"
            );
        }
        finish(child)
    }

    /// Runs the built `gantry` binary to completion with `dir` as its working directory.
    pub fn gantry_in(&self, dir: &Path, args: &[&str]) -> Run {
        let mut cmd = self.gantry_command(args);
        cmd.current_dir(dir);
        run(cmd)
    }

    /// A git repository named `repo` in the sandbox: `main` holds one commit, and the
    /// checked-out branch `work` adds `a.txt` on top of it in one more.
    pub fn repo(&self) -> PathBuf {
        let repo = self.path("repo");
        fs::create_dir(&repo).expect("create the repo dir");
        self.git(&repo, &["init", "-q", "-b", "main"]);
        fs::write(repo.join("README.md"), "# repo\n").expect("write README.md");
        self.git(&repo, &["add", "."]);
        self.git(&repo, &["commit", "-q", "-m", "chore: start"]);
        self.git(&repo, &["checkout", "-q", "-b", "work"]);
        fs::write(repo.join("a.txt"), "a\n").expect("write a.txt");
        self.git(&repo, &["add", "."]);
        self.git(&repo, &["commit", "-q", "-m", "feat: add a"]);
        repo
    }

    /// A git checkout named `name` in the sandbox's `~/Kode`, on `main` with no commit, its
    /// `origin` `origin`.
    pub fn kode_repo(&self, name: &str, origin: &str) -> PathBuf {
        let dir = self.path("home/Kode").join(name);
        fs::create_dir_all(&dir).expect("create the Kode checkout");
        self.git(&dir, &["init", "-q", "-b", "main"]);
        self.git(&dir, &["remote", "add", "origin", origin]);
        dir
    }

    /// Runs git in `dir` as the sandbox's committer, failing the test when it fails.
    pub fn git(&self, dir: &Path, args: &[&str]) -> String {
        self.git_ago(dir, 0, args)
    }

    /// [`Sandbox::git`] as it would have run `hours` ago: its commits and reflog entries say so.
    pub fn git_ago(&self, dir: &Path, hours: u64, args: &[&str]) -> String {
        let at = SystemTime::now() - Duration::from_secs(hours * 3600);
        let secs = at.duration_since(UNIX_EPOCH).expect("a time").as_secs();
        let mut cmd = self.command("git", &COMMITTER);
        cmd.args(args)
            .current_dir(dir)
            .env("GIT_COMMITTER_DATE", format!("{secs} +0000"));
        let out = run(cmd);
        assert_eq!(out.code, 0, "git {args:?}: {out:?}");
        out.stdout
    }

    /// Makes an empty repository on the sandbox's GitHub for the checkout `name` of
    /// [`Sandbox::kode_repo`], and scripts the fake `ssh` that reaches it.
    pub fn github_repo(&self, name: &str) {
        let github = self.path("github");
        let bare = github.join(format!("CPT-Dawn/{name}.git"));
        fs::create_dir_all(&bare).expect("create the GitHub repo");
        self.git(&bare, &["init", "-q", "--bare", "-b", "main"]);
        self.fake(
            "ssh",
            &format!(
                "for command; do :; done\ncd '{}' && eval \"$command\"",
                github.display()
            ),
        );
    }

    /// Where `gantry review` keeps its files for the sandbox's [`Sandbox::repo`].
    pub fn reviews(&self) -> PathBuf {
        self.path("state/gantry/reviews/repo")
    }
}

impl Drop for Sandbox {
    /// Kills every process of the sandbox: the daemon, what it runs, and any client that could
    /// start another daemon. Each has the sandbox's dir in its environment, as whatever starts a
    /// process in it does, so once two looks in a row find none, none is left to start one: a
    /// process born behind the first look's back shows in the second.
    fn drop(&mut self) {
        let by = Instant::now() + DEADLINE;
        let mut clear = 0;
        while clear < 2 {
            let left = processes_naming(self.dir.path());
            if left.is_empty() {
                clear += 1;
                continue;
            }
            clear = 0;
            if Instant::now() > by {
                let said = format!("processes {left:?} outlived their sandbox's SIGKILL");
                // A second panic while a failed test unwinds would abort every other test.
                assert!(thread::panicking(), "{said}");
                eprintln!("{said}");
                return;
            }
            for pid in left {
                kill(pid, Signal::KILL);
            }
            thread::sleep(Duration::from_millis(1));
        }
    }
}

/// The processes whose environment names `dir`, a sandbox's; one that is exiting has none.
pub fn processes_naming(dir: &Path) -> Vec<u32> {
    let dir = dir.to_string_lossy();
    fs::read_dir("/proc")
        .expect("list the processes")
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .filter(|pid: &u32| {
            fs::read(format!("/proc/{pid}/environ"))
                .is_ok_and(|environ| String::from_utf8_lossy(&environ).contains(&*dir))
        })
        .collect()
}

impl Run {
    pub fn stdout_lines(&self) -> Vec<&str> {
        self.stdout.lines().collect()
    }

    pub fn stderr_lines(&self) -> Vec<&str> {
        self.stderr.lines().collect()
    }
}

/// The options that make git commit as the sandbox's committer; no value holds a space.
pub const COMMITTER: [&str; 4] = [
    "-c",
    "user.name=Test",
    "-c",
    "user.email=test@example.invalid",
];

/// Writes the executable `path`, whole, with `text` as its contents, so that it can be run at once.
/// This process writes the text beside `path`, a child `cp` copies it to a new file there, and this
/// process renames that over `path`: a test thread that forks while this process holds a file open
/// for writing hands its child that descriptor until the child execs, and an exec of the file
/// meanwhile fails with ETXTBSY, "Text file busy" (docs/flakes.md). No run sees half of it.
pub fn write_executable(path: &Path, text: impl AsRef<[u8]>) {
    let beside = |suffix: &str| {
        let mut beside = path.as_os_str().to_owned();
        beside.push(suffix);
        PathBuf::from(beside)
    };
    let (source, part) = (beside(".text"), beside(".part"));
    fs::write(&source, text).expect("write an executable's text");
    let mut cmd = Command::new("cp");
    cmd.arg(&source).arg(&part).stdin(Stdio::null());
    let wrote = run(cmd);
    assert_eq!(wrote.code, 0, "write {}: {wrote:?}", path.display());
    fs::set_permissions(&part, fs::Permissions::from_mode(0o755)).expect("make it executable");
    fs::rename(&part, path).expect("put an executable in place");
    fs::remove_file(&source).expect("remove an executable's text");
}

/// Runs `cmd` to completion, failing the test when it outlives [`DEADLINE`].
pub fn run(cmd: Command) -> Run {
    finish(spawn(cmd))
}

/// Starts `cmd` in its own process group with its stdout and stderr captured, for tests that
/// run several at once.
pub fn spawn(mut cmd: Command) -> Child {
    cmd.process_group(0)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the command")
}

/// Waits for a child [`spawn`] started, failing the test and killing its process group when it
/// outlives [`DEADLINE`].
pub fn finish(child: Child) -> Run {
    finish_within(child, DEADLINE)
}

/// [`finish`], with a deadline of its own, for a command known to take longer, such as a build.
pub fn finish_within(child: Child, deadline: Duration) -> Run {
    let pid = child.id();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || tx.send(child.wait_with_output()));
    let output: Output = match rx.recv_timeout(deadline) {
        Ok(output) => output.expect("wait for the command"),
        Err(_) => {
            kill_group(pid, Signal::KILL);
            panic!("process {pid} outlived {deadline:?}");
        }
    };
    Run {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// Stops the sandbox's daemon as systemd does for a restart (SIGTERM), and returns once it is
/// gone; the next call starts another.
pub fn stop_daemon(sandbox: &Sandbox) {
    end_daemon(sandbox, Signal::TERM);
}

/// Sends the sandbox's daemon `signal`, and returns once it and its listening socket are gone.
pub fn end_daemon(sandbox: &Sandbox, signal: Signal) {
    let pid: u32 = fs::read_to_string(sandbox.path("run/gantry/daemon.pid"))
        .expect("a daemon runs")
        .trim()
        .parse()
        .expect("a pid");
    let socket = sandbox.path("run/gantry/gantry.sock");
    let its_own = listeners(&socket);
    kill_group(pid, signal);
    let gone = world::poll_until(|| {
        daemon_gone(pid) && !listeners(&socket).iter().any(|l| its_own.contains(l))
    });
    assert!(gone, "daemon {pid} outlived {signal:?}");
}

/// The inodes of the sockets listening on `path`. On a busy machine one outlasts its daemon by up
/// to 0.1 s, and a client that connects in that time has its connection reset.
fn listeners(path: &Path) -> Vec<String> {
    let path = path.to_string_lossy();
    let table = fs::read_to_string("/proc/net/unix").unwrap_or_default();
    table
        .lines()
        .filter(|line| line.ends_with(&*path))
        .filter_map(|line| {
            // Num, RefCount, Protocol, Flags (this one says it listens), Type, St, Inode, Path.
            let fields: Vec<&str> = line.split_whitespace().collect();
            (fields.get(3) == Some(&"00010000")).then(|| fields[6].to_owned())
        })
        .collect()
}

/// Whether the daemon `pid` is gone. A zombie leader can outlast its other threads, which still
/// hold the socket and the lock: it is gone once the leader is all that is left of it.
pub fn daemon_gone(pid: u32) -> bool {
    let threads = fs::read_dir(format!("/proc/{pid}/task")).map_or(0, Iterator::count);
    fs::read_to_string(format!("/proc/{pid}/stat")).map_or(true, |stat| {
        threads <= 1
            && stat
                .rsplit(')')
                .next()
                .is_some_and(|s| s.trim_start().starts_with('Z'))
    })
}

/// Freezes a child [`spawn`] started (SIGSTOP to its process group), so it cannot notice a
/// daemon restart until [`thaw`].
pub fn freeze(child: &Child) {
    kill_group(child.id(), Signal::STOP);
}

/// Lets a child [`freeze`] froze run on.
pub fn thaw(child: &Child) {
    kill_group(child.id(), Signal::CONT);
}

/// Whether the daemon holds a wait of `kind` on `on`, as `gantry status --json` lists its
/// waits.
pub fn waited_on(sandbox: &Sandbox, kind: &str, on: &str) -> bool {
    let out = sandbox.gantry(&["status", "--json"]);
    let status: serde_json::Value = serde_json::from_str(&out.stdout).unwrap_or_default();
    status["waits"]
        .as_array()
        .is_some_and(|waits| waits.iter().any(|w| w["kind"] == kind && w["on"] == on))
}

fn kill(pid: u32, signal: Signal) {
    if let Some(pid) = i32::try_from(pid).ok().and_then(Pid::from_raw) {
        let _ = kill_process(pid, signal);
    }
}

pub(crate) fn kill_group(leader: u32, signal: Signal) {
    if let Some(group) = i32::try_from(leader).ok().and_then(Pid::from_raw) {
        let _ = kill_process_group(group, signal);
    }
}

/// A `TZ` whose clock reads 10 something now: a test that moves the clock on by minutes meets no
/// midnight, whatever the hour it runs at.
pub fn zone_at_ten() -> String {
    let hour = i64::from(TimeZone::UTC.to_datetime(Timestamp::now()).hour());
    let west = (hour - 10).rem_euclid(24);
    if west <= 12 {
        format!("<TST>{west}")
    } else {
        format!("<TST>-{}", 24 - west)
    }
}

/// The lines of a file; none when it doesn't exist.
pub fn lines_of(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// Sets its flag when dropped, as a test unwinds too: a scoped helper thread that loops until
/// the flag is set always stops, whatever ended the test's own part.
pub struct SetOnDrop<'a>(pub &'a std::sync::atomic::AtomicBool);

impl Drop for SetOnDrop<'_> {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}
