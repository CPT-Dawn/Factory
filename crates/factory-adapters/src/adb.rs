//! adb: the devices it lists, a device's shell, its reverse ports, and the stream of device
//! lists `adb track-devices -l` writes each time one changes.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use factory_core::lab::devices::{ListFraming, same_devices};
use rustix::process::{Pid, Signal, kill_process};
use signal_hook::consts::{SIGCHLD, SIGHUP, SIGINT, SIGQUIT, SIGTERM, SIGUSR1, SIGUSR2};
use signal_hook::iterator::Signals;

use crate::process;

/// How long one adb call may take.
const TIMEOUT: Duration = Duration::from_secs(15);

/// An Android SDK tool: from `$ANDROID_HOME` (systemd units have no login PATH), else from
/// PATH.
pub fn tool(name: &str) -> PathBuf {
    let rel = match name {
        "adb" => "platform-tools/adb",
        "emulator" => "emulator/emulator",
        "avdmanager" => "cmdline-tools/latest/bin/avdmanager",
        _ => "",
    };
    let sdk = android_home();
    if !rel.is_empty() && sdk.join(rel).is_file() {
        return sdk.join(rel);
    }
    PathBuf::from(name)
}

/// `$ANDROID_HOME`, else `$ANDROID_SDK_ROOT`, else `~/Android/Sdk`.
pub fn android_home() -> PathBuf {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    var("ANDROID_HOME")
        .or_else(|| var("ANDROID_SDK_ROOT"))
        .map_or_else(
            || {
                PathBuf::from(var("HOME").unwrap_or_default())
                    .join("Android")
                    .join("Sdk")
            },
            PathBuf::from,
        )
}

/// The signals [`Adb::hand_over`] passes on to the adb it runs: those a caller or a test
/// runner's timeout sends to stop a process, or to have it do something.
const PASSED_ON: [i32; 6] = [SIGTERM, SIGINT, SIGHUP, SIGQUIT, SIGUSR1, SIGUSR2];

/// Runs the first `adb` on PATH that isn't this binary; see [`Adb::hand_over`]. One thread
/// both passes signals on and waits: adb is reaped only here, once SIGCHLD says it may have
/// ended, so its pid stays its own for every signal passed on before.
fn hand_over_on_path(args: &[OsString]) -> std::io::Result<ExitStatus> {
    let me = std::env::current_exe()
        .ok()
        .and_then(|p| p.canonicalize().ok());
    let found = std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .map(|dir| dir.join("adb"))
            .filter(|candidate| executable(candidate))
            .find(|candidate| candidate.canonicalize().ok() != me)
    });
    let Some(real) = found else {
        return Err(std::io::ErrorKind::NotFound.into());
    };
    // Watched before adb starts, so a signal that comes meanwhile is passed on once it has, and
    // an adb that ends at once is still heard of.
    let mut signals = Signals::new(PASSED_ON.iter().copied().chain([SIGCHLD]))?;
    let mut child = Command::new(real).arg0("adb").args(args).spawn()?;
    let pid = i32::try_from(child.id())
        .ok()
        .and_then(Pid::from_raw)
        .ok_or_else(|| std::io::Error::other("adb has no pid"))?;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        for signal in signals.wait() {
            if let Some(sig) = Signal::from_named_raw(signal).filter(|_| signal != SIGCHLD) {
                let _ = kill_process(pid, sig);
            }
        }
    }
}

fn executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

pub trait Adb: Send + Sync {
    /// `adb -s <serial> shell <cmd>`: what it printed, or none when adb failed.
    fn shell(&self, serial: &str, cmd: &str) -> Option<String>;
    /// `adb -s <serial> reverse tcp:<device> tcp:<host>`; whether it worked.
    fn reverse(&self, serial: &str, device_port: u32, host_port: u32) -> bool;
    /// `adb -s <serial> reverse --remove tcp:<device>`; whether it worked.
    fn unreverse(&self, serial: &str, device_port: u32) -> bool;
    /// `adb -s <serial> reverse --remove-all`; whether it worked.
    fn unreverse_all(&self, serial: &str) -> bool;
    /// `adb -s <serial> emu kill`: an emulator saves its quick-boot snapshot and exits.
    fn emu_kill(&self, serial: &str);
    /// Runs adb with `args`, the first on PATH that isn't this binary, to its end: a lease's
    /// command's own adb call, which the factory's `adb` on the command's PATH hands on (#180).
    /// adb is this process's child, in the command's process group as this process is, so that
    /// a terminal's `adb shell` keeps its terminal and a stop of the command's group stops it
    /// too. The signals a caller sends this process to stop it (TERM, INT, HUP, QUIT, USR1,
    /// USR2) are passed on to adb. No timeout applies: an `adb logcat` runs as long as the
    /// command wants (#201). How adb ended; `NotFound` when no other adb is on PATH.
    fn hand_over(&self, args: &[OsString]) -> std::io::Result<ExitStatus>;
}

/// The adb of the Android SDK, else of PATH.
pub struct AdbCli;

fn adb(args: &[&str], timeout: Duration) -> Option<String> {
    let mut cmd = Command::new(tool("adb"));
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let out = process::run(cmd, timeout).ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

impl Adb for AdbCli {
    fn hand_over(&self, args: &[OsString]) -> std::io::Result<ExitStatus> {
        hand_over_on_path(args)
    }

    fn shell(&self, serial: &str, cmd: &str) -> Option<String> {
        adb(&["-s", serial, "shell", cmd], TIMEOUT)
    }

    fn reverse(&self, serial: &str, device_port: u32, host_port: u32) -> bool {
        adb(
            &[
                "-s",
                serial,
                "reverse",
                &format!("tcp:{device_port}"),
                &format!("tcp:{host_port}"),
            ],
            TIMEOUT,
        )
        .is_some()
    }

    fn unreverse(&self, serial: &str, device_port: u32) -> bool {
        let port = format!("tcp:{device_port}");
        adb(
            &["-s", serial, "reverse", "--remove", &port],
            Duration::from_secs(5),
        )
        .is_some()
    }

    fn unreverse_all(&self, serial: &str) -> bool {
        adb(
            &["-s", serial, "reverse", "--remove-all"],
            Duration::from_secs(5),
        )
        .is_some()
    }

    fn emu_kill(&self, serial: &str) {
        let _ = adb(&["-s", serial, "emu", "kill"], Duration::from_secs(10));
    }
}

/// A source of `adb track-devices -l` streams.
pub trait TrackDevices: Send + Sync {
    /// A new stream: four hex digits of length, then that many bytes of `adb devices -l`
    /// lines, once now and once each time the list changes. A stream that was cut off because
    /// adb stopped answering ends with an error that says so.
    fn start(&self) -> std::io::Result<Box<dyn Read + Send>>;
}

/// How long the device stream's watch lets things take, and how long it waits to restart one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pace {
    /// How long a list may take to come whole: the first from the stream's start, each later
    /// one from its first byte.
    pub list_within: Duration,
    /// How often adb is asked for its device list while the stream is quiet (adb writes only
    /// when the list changes, so silence alone is no fault). One question may take at most this
    /// long, or [`PROBE_TIMEOUT`] if that is less.
    pub probe_every: Duration,
    /// The wait before the first restart of a stream; it doubles with each next one.
    pub restart_base: Duration,
    /// The longest wait before a restart.
    pub restart_cap: Duration,
}

/// How long one question to adb may take at most.
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);

impl Default for Pace {
    fn default() -> Pace {
        Pace {
            list_within: Duration::from_secs(15),
            probe_every: Duration::from_secs(60),
            restart_base: Duration::from_secs(3),
            restart_cap: Duration::from_secs(60),
        }
    }
}

impl Pace {
    /// The default pace, with the milliseconds `FACTORY_ADB_LIST_MS`, `FACTORY_ADB_PROBE_MS`
    /// and `FACTORY_ADB_BACKOFF_MS` give (the last also sets the cap, at twenty times it): the
    /// harness's way to make the watch quick.
    pub fn from_env() -> Pace {
        let ms = |name: &str| {
            std::env::var(name)
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .filter(|v| *v > 0)
                .map(Duration::from_millis)
        };
        let mut pace = Pace::default();
        pace.list_within = ms("FACTORY_ADB_LIST_MS").unwrap_or(pace.list_within);
        pace.probe_every = ms("FACTORY_ADB_PROBE_MS").unwrap_or(pace.probe_every);
        if let Some(base) = ms("FACTORY_ADB_BACKOFF_MS") {
            pace.restart_base = base;
            pace.restart_cap = base.saturating_mul(20);
        }
        pace
    }
}

/// `adb track-devices -l`, tethered (see [`Tethered`]) and watched. Each list must come whole
/// within [`Pace::list_within`]: the first from the start, a later one from its first byte.
/// While the stream is quiet between lists, adb is asked for its device list every
/// [`Pace::probe_every`] (`adb devices -l`, which also starts a server that died): it must
/// answer, and when it lists other devices than the stream last showed, the stream must show
/// a new list within [`Pace::list_within`] (a list that still differs is caught by the next
/// question). Any of these fails, and the stream's group is killed, so the stream ends with an
/// error that says why.
#[derive(Debug, Default)]
pub struct AdbTrack {
    pub pace: Pace,
}

/// The shell around an adb command: it keeps the pipe it got as stdin on descriptor 3, runs adb
/// (given as its arguments) with no stdin and no stderr, writes adb's exit status to its own
/// stderr, and kills its own process group once the pipe reaches its end or adb exits, so that
/// nothing adb started lives on or holds the command's stdout open.
const WRAPPER: &str = r#"exec 3<&0 0</dev/null
"$@" 3<&- 2>/dev/null &
adb=$!
(cat <&3; kill -KILL 0) >/dev/null 2>&1 &
wait "$adb"
echo "$?" >&2
kill -KILL 0"#;

/// An adb command under [`WRAPPER`], in a process group of its own, whose stdin is a pipe only
/// this process holds the writing end of: when this process dies, however it dies, the pipe
/// ends and the wrapper kills the group. Dropped, it kills the group itself.
struct Tethered {
    child: Child,
    lifeline: Option<std::process::ChildStdin>,
    /// The wrapper is reaped, so its pid no longer names the group.
    reaped: bool,
}

impl Tethered {
    fn start(args: &[&str], stdout: Stdio, stderr: Stdio) -> std::io::Result<Tethered> {
        let mut child = Command::new("sh")
            .args(["-c", WRAPPER, "adb", &tool("adb").to_string_lossy()])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(stdout)
            .stderr(stderr)
            .process_group(0)
            .spawn()?;
        let lifeline = child.stdin.take();
        Ok(Tethered {
            child,
            lifeline,
            reaped: false,
        })
    }

    /// Kills the group, while its leader is still unreaped so that its pid still names it.
    fn kill(&self) {
        if !self.reaped {
            kill_group(self.child.id());
        }
    }

    /// Whether the wrapper has ended (and is reaped).
    fn ended(&mut self) -> bool {
        self.reaped = self.reaped || matches!(self.child.try_wait(), Ok(Some(_)));
        self.reaped
    }
}

impl Drop for Tethered {
    fn drop(&mut self) {
        self.kill();
        // A wrapper already reaped killed its group as it ended; should anything be left, the
        // pipe's end tells the group's watcher, which is in it, to kill the rest.
        drop(self.lifeline.take());
        if !self.reaped {
            let _ = self.child.wait();
        }
    }
}

#[derive(Default)]
struct Watch {
    /// Since when, and why, the stream has stood waiting for a list to come whole: from its
    /// start until its first list, from the first byte of each next one, and from when adb
    /// listed devices the stream had not shown; `None` while it is quiet and up to date.
    awaiting: Option<(Instant, &'static str)>,
    /// The whole lists the stream has shown, and the last of them.
    lists: u64,
    last_list: Option<Vec<u8>>,
    /// What adb said when last asked for its device list (`None` inside: it did not answer),
    /// until the watch reads it.
    answer: Option<Option<String>>,
    /// The stream is dropped: the watch stands down.
    dropped: bool,
    /// Why the watch killed the stream.
    cut_off: Option<String>,
}

/// Why a list is awaited.
const NO_WHOLE_LIST: &str = "no whole list";
const BEHIND_ADB: &str = "no list with the devices adb lists";

type Shared = Arc<(Mutex<Watch>, Condvar)>;

fn watch(shared: &Shared) -> std::sync::MutexGuard<'_, Watch> {
    shared.0.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Stream {
    adb: Tethered,
    framing: ListFraming,
    shared: Shared,
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let read = match self.adb.child.stdout.as_mut() {
            Some(out) => out.read(buf),
            None => Ok(0),
        };
        match read {
            Ok(n) if n > 0 => {
                let finished = self.framing.feed(buf.get(..n).unwrap_or_default());
                let mid_list = self.framing.mid_list();
                let mut watch = watch(&self.shared);
                let was = watch.awaiting;
                if finished > 0 {
                    watch.lists += finished as u64;
                    watch.last_list = self.framing.last_list().map(<[u8]>::to_vec);
                    watch.awaiting = mid_list.then(|| (Instant::now(), NO_WHOLE_LIST));
                } else if was.is_none() && mid_list {
                    watch.awaiting = Some((Instant::now(), NO_WHOLE_LIST));
                }
                if watch.awaiting != was {
                    self.shared.1.notify_all();
                }
                Ok(n)
            }
            ended => match watch(&self.shared).cut_off.clone() {
                Some(why) => Err(std::io::Error::new(std::io::ErrorKind::TimedOut, why)),
                None => ended,
            },
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // Under the lock, so the watch kills no group once the stream is on its way out; the
        // tethered adb is killed and reaped next, as the fields drop.
        watch(&self.shared).dropped = true;
        self.shared.1.notify_all();
    }
}

fn kill_group(pid: u32) {
    if let Some(group) = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    {
        let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
    }
}

/// adb's device list: `adb devices -l` (which also starts a server that died), tethered in a
/// group of its own; `None` when it fails or outlives `limit`, and then its group is killed.
/// Its stdout is read as it comes, so a long answer does not stall it.
fn ask_adb(limit: Duration) -> Option<String> {
    let mut probe = Tethered::start(&["devices", "-l"], Stdio::piped(), Stdio::piped()).ok()?;
    let mut out = probe.child.stdout.take()?;
    let reader = std::thread::Builder::new()
        .name("adb-track-answer".to_owned())
        .spawn(move || {
            let mut said = String::new();
            out.read_to_string(&mut said).ok().map(|_| said)
        })
        .ok()?;
    let until = Instant::now() + limit;
    while !probe.ended() {
        if Instant::now() >= until {
            // Killing the group ends every writer of stdout, so the reader ends too.
            drop(probe);
            let _ = reader.join();
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut status = String::new();
    probe
        .child
        .stderr
        .take()?
        .read_to_string(&mut status)
        .ok()?;
    let said = reader.join().ok()??;
    (status.trim() == "0").then_some(said)
}

/// Kills the stream's process group when a list it awaits does not come whole within
/// [`Pace::list_within`], or when adb does not answer the question asked every
/// [`Pace::probe_every`] while the stream is quiet; stands down when the stream is dropped.
/// adb's answer, its device list, must match the stream's last list: when it does not, and no
/// list came while adb was asked, the stream awaits one. Any whole list ends that wait; should it
/// still not match adb's, the next question finds so and the stream awaits one again. The
/// question runs on a thread of its own, so no deadline waits on it. The stream is not reaped
/// before it is dropped, so the group is still its.
fn watch_stream(pid: u32, shared: Shared, pace: Pace) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("adb-track-watch".to_owned())
        .spawn(move || {
            let (_, cvar) = &*shared;
            let asked = pace.probe_every.min(PROBE_TIMEOUT);
            let mut next_question = Instant::now() + pace.probe_every;
            // The lists shown when adb was asked, while a question is out.
            let mut asking: Option<u64> = None;
            let mut guard = watch(&shared);
            loop {
                if guard.dropped {
                    return;
                }
                if let Some(answer) = guard.answer.take() {
                    let lists_then = asking.take();
                    let Some(said) = answer else {
                        guard.cut_off =
                            Some(format!("adb did not answer in {}ms", asked.as_millis()));
                        kill_group(pid);
                        return;
                    };
                    let behind = !guard
                        .last_list
                        .as_deref()
                        .is_some_and(|list| same_devices(list, &said));
                    if behind && guard.awaiting.is_none() && lists_then == Some(guard.lists) {
                        guard.awaiting = Some((Instant::now(), BEHIND_ADB));
                    }
                }
                let now = Instant::now();
                if let Some((since, why)) = guard.awaiting {
                    let deadline = since + pace.list_within;
                    if now >= deadline {
                        guard.cut_off =
                            Some(format!("{why} in {}ms", pace.list_within.as_millis()));
                        kill_group(pid);
                        return;
                    }
                    guard = cvar
                        .wait_timeout(guard, deadline - now)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                    continue;
                }
                if asking.is_none() && now >= next_question {
                    next_question = now + pace.probe_every;
                    let lists = guard.lists;
                    let answer_to = Arc::clone(&shared);
                    let sent = std::thread::Builder::new()
                        .name("adb-track-ask".to_owned())
                        .spawn(move || {
                            let said = ask_adb(asked);
                            watch(&answer_to).answer = Some(said);
                            answer_to.1.notify_all();
                        });
                    if sent.is_ok() {
                        asking = Some(lists);
                    }
                }
                // A question out is waited for by its answer's notice; the next one is due at
                // `next_question`.
                let wait = if asking.is_some() {
                    pace.probe_every
                } else {
                    next_question.saturating_duration_since(now)
                };
                guard = cvar
                    .wait_timeout(guard, wait)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
        })
        .map(drop)
}

impl AdbTrack {
    pub fn from_env() -> AdbTrack {
        AdbTrack {
            pace: Pace::from_env(),
        }
    }
}

impl TrackDevices for AdbTrack {
    fn start(&self) -> std::io::Result<Box<dyn Read + Send>> {
        let adb = Tethered::start(&["track-devices", "-l"], Stdio::piped(), Stdio::null())?;
        let pid = adb.child.id();
        let shared: Shared = Arc::new((
            Mutex::new(Watch {
                awaiting: Some((Instant::now(), NO_WHOLE_LIST)),
                ..Watch::default()
            }),
            Condvar::new(),
        ));
        // A stream with no watch is not handed out: dropping it kills its group.
        let stream = Stream {
            adb,
            framing: ListFraming::default(),
            shared: Arc::clone(&shared),
        };
        watch_stream(pid, shared, self.pace)?;
        Ok(Box::new(stream))
    }
}

/// An adb whose shells answer from a map of command to output (a command not in it fails), and
/// that records every call.
#[derive(Debug, Default)]
pub struct FakeAdb {
    pub answers: BTreeMap<String, String>,
    pub calls: Mutex<Vec<String>>,
}

impl FakeAdb {
    fn record(&self, call: String) {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(call);
    }
}

impl Adb for FakeAdb {
    fn hand_over(&self, args: &[OsString]) -> std::io::Result<ExitStatus> {
        let args: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        self.record(format!("hand-over {}", args.join(" ")));
        Err(std::io::Error::other("the fake adb hands over to nothing"))
    }

    fn shell(&self, serial: &str, cmd: &str) -> Option<String> {
        self.record(format!("-s {serial} shell {cmd}"));
        self.answers.get(cmd).cloned()
    }

    fn reverse(&self, serial: &str, device_port: u32, host_port: u32) -> bool {
        self.record(format!(
            "-s {serial} reverse tcp:{device_port} tcp:{host_port}"
        ));
        true
    }

    fn unreverse(&self, serial: &str, device_port: u32) -> bool {
        self.record(format!("-s {serial} reverse --remove tcp:{device_port}"));
        true
    }

    fn unreverse_all(&self, serial: &str) -> bool {
        self.record(format!("-s {serial} reverse --remove-all"));
        true
    }

    fn emu_kill(&self, serial: &str) {
        self.record(format!("-s {serial} emu kill"));
    }
}

/// The adb server, reached over its socket as an adb client reaches it: where a lease's adb proxy
/// sends each connection on to (#187).
pub trait AdbServer: Send + Sync {
    /// The port it listens on, on 127.0.0.1.
    fn port(&self) -> u16;

    /// A new connection to it, made within [`CONNECT_TIMEOUT`].
    fn connect(&self) -> std::io::Result<std::net::TcpStream> {
        let at = std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, self.port()));
        std::net::TcpStream::connect_timeout(&at, CONNECT_TIMEOUT)
    }

    /// Asks it to stop, as `adb kill-server` does: `host:kill`, which it answers `OKAY` as it goes,
    /// within [`ANSWER_TIMEOUT`] each way.
    fn kill(&self) -> std::io::Result<()> {
        use std::io::Write;
        let mut server = self.connect()?;
        server.set_read_timeout(Some(ANSWER_TIMEOUT))?;
        server.set_write_timeout(Some(ANSWER_TIMEOUT))?;
        server.write_all(b"0009host:kill")?;
        let mut answer = [0u8; 4];
        server.read_exact(&mut answer)?;
        if &answer == b"OKAY" {
            Ok(())
        } else {
            Err(std::io::Error::other(format!(
                "it answered {}",
                String::from_utf8_lossy(&answer)
            )))
        }
    }

    /// Whether anything listens on its port now.
    fn listening(&self) -> bool {
        let at = std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, self.port()));
        std::net::TcpStream::connect_timeout(&at, Duration::from_millis(200)).is_ok()
    }
}

/// An adb server on a port of its own, such as a stray one beside the lab's (#214).
#[derive(Debug, Clone, Copy)]
pub struct AdbAt(pub u16);

impl AdbServer for AdbAt {
    fn port(&self) -> u16 {
        self.0
    }
}

/// How long a connection to the adb server may take to open.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a request to the adb server and its answer may take, once connected: a server that
/// answers its own `host:kill` does so at once.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(2);

/// The adb server adb itself finds: on `ANDROID_ADB_SERVER_PORT`, else 5037.
#[derive(Debug, Default, Clone, Copy)]
pub struct AdbSocket;

impl AdbServer for AdbSocket {
    fn port(&self) -> u16 {
        std::env::var("ANDROID_ADB_SERVER_PORT")
            .ok()
            .and_then(|port| port.trim().parse().ok())
            .unwrap_or(5037)
    }
}

/// An adb server that is a listener on 127.0.0.1 of the test's own: it accepts what the code
/// under test connects, and the test reads it.
#[derive(Debug)]
pub struct FakeAdbServer {
    pub listener: std::net::TcpListener,
}

impl FakeAdbServer {
    pub fn new() -> std::io::Result<FakeAdbServer> {
        Ok(FakeAdbServer {
            listener: std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?,
        })
    }
}

impl AdbServer for FakeAdbServer {
    fn port(&self) -> u16 {
        self.listener.local_addr().map_or(0, |a| a.port())
    }
}

/// A stream that plays back the bytes it was given, then ends.
#[derive(Debug, Default, Clone)]
pub struct FakeTrack {
    pub bytes: Vec<u8>,
}

impl TrackDevices for FakeTrack {
    fn start(&self) -> std::io::Result<Box<dyn Read + Send>> {
        Ok(Box::new(std::io::Cursor::new(self.bytes.clone())))
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    use super::*;

    #[test]
    fn a_fake_adb_server_takes_the_connection_its_user_makes() {
        let server = FakeAdbServer::new().expect("a fake adb server");
        let mut client = server.connect().expect("connect to it");
        client.write_all(b"000chost:version").expect("send");
        let (mut taken, _) = server.listener.accept().expect("accept");
        let mut got = [0u8; 16];
        taken.read_exact(&mut got).expect("read");
        assert_eq!(&got, b"000chost:version");
    }

    #[test]
    fn killing_an_adb_server_asks_it_for_host_kill_and_takes_its_okay() {
        let server = FakeAdbServer::new().expect("a fake adb server");
        let at = AdbAt(server.port());
        let answering = std::thread::spawn(move || {
            let (mut taken, _) = server.listener.accept().expect("accept");
            let mut got = [0u8; 13];
            taken.read_exact(&mut got).expect("read");
            taken.write_all(b"OKAY").expect("answer");
            got
        });

        at.kill().expect("the kill is answered");

        assert_eq!(&answering.join().expect("the server"), b"0009host:kill");
        assert!(!at.listening(), "the fake's listener is gone with it");
    }
}
