//! The fake world devlab's golden transcripts run in.
//!
//! A [`World`] scripts the fakes of adb, docker, systemctl, systemd-run, avdmanager, git and
//! the project's supabase CLI (`tests/golden/devlab/fakes`) to play back the state held in its
//! `world` directory: the devices adb lists, the containers docker runs, the systemd units that
//! are active and the operations that are broken. Steps like `plug` and `break` change that
//! state between two devlab calls.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use super::{DEADLINE, Sandbox, kill_group};
use rustix::process::{Pid, Signal, kill_process};

/// Where the fixtures live: the transcripts, the fakes, the machine config and the project.
pub fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/devlab")
}

/// The tools a world fakes, each scripted by `fakes/<tool>.sh`.
const WORLD_TOOLS: &[&str] = &[
    "adb",
    "docker",
    "systemctl",
    "systemd-run",
    "avdmanager",
    "supabase",
    "git",
    "notify-send",
];

/// The shell the fakes share, each `fakes/lib/<name>`, copied into the world.
const WORLD_LIBS: &[&str] = &["streamed.sh"];

/// The files that hold a world's state, one entry per line.
const STATE_FILES: &[&str] = &[
    "devices",
    "faked",
    "containers",
    "units",
    "unit-ports",
    "unit-gpus",
    "unit-avds",
    "boots",
    "broken",
    "locked",
    "secure",
    "stalled",
    "yanked",
    "asleep",
    "power",
    "settings",
    "slow",
    "pids",
];

/// How often a wait on a file looks again.
const POLL: Duration = Duration::from_millis(20);

pub struct World {
    dir: PathBuf,
    worktrees: PathBuf,
}

impl World {
    /// Installs the world's fakes in `sandbox`, with no device, container or unit, the
    /// fixtures' machine config, and an empty directory for worktrees.
    pub fn install(sandbox: &Sandbox) -> World {
        let world = World {
            dir: sandbox.path("world"),
            worktrees: sandbox.path("wt"),
        };
        fs::create_dir_all(&world.dir).expect("create the world dir");
        fs::create_dir_all(&world.worktrees).expect("create the worktrees dir");
        for file in STATE_FILES {
            fs::write(world.dir.join(file), "").expect("create a world file");
        }
        let fakes = fixtures().join("fakes");
        let at = world.dir.display().to_string();
        // What more than one fake does, which each sources from the world.
        for lib in WORLD_LIBS {
            fs::copy(fakes.join("lib").join(lib), world.dir.join(lib)).expect("copy a fake's lib");
        }
        for tool in WORLD_TOOLS {
            let body = fs::read_to_string(fakes.join(format!("{tool}.sh"))).expect("read a fake");
            sandbox.fake(tool, &body.replace("@WORLD@", &at));
        }
        let config = sandbox.path("config/devlab");
        fs::create_dir_all(&config).expect("create the devlab config dir");
        fs::copy(fixtures().join("machine.json"), config.join("config.json"))
            .expect("copy the machine config");
        world
    }

    /// Applies one world step:
    /// - `plug <serial> <state> [<prop>...]`: adb lists the device (replacing its old line),
    /// - `unplug <serial>`: adb no longer lists it,
    /// - `lock <serial>`: its lock screen stays up; `unlock <serial>`: it is unlocked,
    /// - `secure <serial>`: it has a PIN, so `dumpsys window policy` says its lock is secure,
    /// - `asleep <serial>`: its screen is off until something wakes it,
    /// - `slow <serial>`: it takes 6 s to answer whether its lock screen shows,
    /// - `setting <serial> <key> <value>`: a global setting of the phone, such as
    ///   `stay_on_while_plugged_in`, is changed on it,
    /// - `power <serial> AC|USB|Wireless`: the power source it is on,
    /// - `fake-battery <serial>`: a test faked its battery unplugged (`dumpsys battery unplug`)
    ///   until `dumpsys battery reset`,
    /// - `stall <serial>`: the emulator never finishes booting,
    /// - `yank <serial>`: the phone is unplugged when it is next asked its ABI, as a grant of it
    ///   settles: between the grant and the prep,
    /// - `container <name>`: docker runs it, as a stack started outside devlab is run,
    /// - `pid <name> <pid>`: docker gives `<pid>` as the container's main PID,
    /// - `break <operation>` / `mend <operation>`: `supabase start`, `supabase stop` or `systemd-run` fails,
    ///   or works again; a broken `systemd-run ending` fails until a `systemctl stop`, as while the
    ///   unit of the name still ends; a broken `systemctl kill` makes both `systemctl kill` and `systemctl stop`
    ///   fail with the unit running on, a broken `systemctl is-active` dies by SIGTERM before it
    ///   answers, and with
    ///   a broken `systemctl bus` it fails to reach the user's bus (exit 1). A broken
    ///   `track-devices first-frame` stops each new `adb track-devices -l` between its first
    ///   frame and noting it, and a broken `track-devices poll` stops each one between a look
    ///   and counting it.
    pub fn apply(&self, step: &str) -> Result<(), String> {
        let words: Vec<&str> = step.split_whitespace().collect();
        match words.as_slice() {
            // A replug is one change: no fake sees the device gone in between.
            ["plug", serial, _state, ..] => {
                self.rewrite("devices", |text| {
                    let mut kept = without(text, |line| first_word(line) == *serial);
                    kept.push_str(&words[1..].join(" "));
                    kept.push('\n');
                    kept
                });
                self.settle_trackers();
            }
            ["unplug", serial] => {
                self.remove("devices", |line| first_word(line) == *serial);
                self.settle_trackers();
            }
            ["lock", serial] => self.append("locked", serial),
            ["unlock", serial] => self.remove("locked", |line| line == *serial),
            ["secure", serial] => self.append("secure", serial),
            ["asleep", serial] => self.append("asleep", serial),
            ["slow", serial] => self.append("slow", serial),
            ["setting", serial, key, value] => self.rewrite("settings", |text| {
                let mut kept = without(text, |line| {
                    line.split_whitespace().take(2).eq([*serial, *key])
                });
                kept.push_str(&format!("{serial} {key} {value}\n"));
                kept
            }),
            ["power", serial, source] => self.append("power", &format!("{serial} {source}")),
            ["stall", serial] => self.append("stalled", serial),
            ["fake-battery", serial] => self.append("faked", serial),
            ["yank", serial] => self.append("yanked", serial),
            ["container", name] => self.append("containers", name),
            ["pid", name, pid] => self.append("pids", &format!("{name} {pid}")),
            ["break", what @ ..] if !what.is_empty() => self.append("broken", &what.join(" ")),
            ["mend", what @ ..] if !what.is_empty() => {
                let what = what.join(" ");
                self.remove("broken", |line| line == what);
            }
            _ => return Err(format!("unknown world step: {step}")),
        }
        Ok(())
    }

    /// Waits until every `adb track-devices -l` that runs on the world has streamed its device
    /// list as it is now, so that a call after a plug or unplug finds the daemon's tracker up
    /// to date. Each stream writes how many times it has polled to `polled.<pid>` (0 before its
    /// first frame) and the list it streamed last to `tracked.<pid>`: a stream has shown a
    /// change made before this call once it has polled twice since, and its list is the world's. The list is read again
    /// on each look: a fake the daemon runs may change it meanwhile.
    pub fn settle_trackers(&self) {
        let began = self.polls();
        let settled = poll_until(|| {
            let devices = fs::read_to_string(self.dir.join("devices")).unwrap_or_default();
            let devices = devices.trim_end_matches('\n');
            let Ok(entries) = fs::read_dir(&self.dir) else {
                return true;
            };
            entries.flatten().all(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                let Some(pid) = name.strip_prefix("polled.") else {
                    return true;
                };
                !process_runs(pid)
                    || (self.polled_twice_since(pid, &began)
                        && fs::read_to_string(self.dir.join(format!("tracked.{pid}")))
                            .is_ok_and(|shown| shown == devices))
            })
        });
        if !settled {
            let streams: Vec<String> = fs::read_dir(&self.dir)
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|entry| {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let pid = name.strip_prefix("polled.")?.to_owned();
                    let shown = fs::read_to_string(self.dir.join(format!("tracked.{pid}")))
                        .unwrap_or_default();
                    Some(format!("{pid} (runs: {}): {shown:?}", process_runs(&pid)))
                })
                .collect();
            panic!("adb track-devices never streamed the world's devices: {streams:?}");
        }
    }

    /// Ends each `adb track-devices -l` running on the world, as an adb server that goes away
    /// does, runs `meanwhile`, and waits until a stream the daemon starts after has streamed
    /// the world's devices.
    pub fn restart_trackers(&self, meanwhile: impl FnOnce()) {
        let streams = || -> Vec<String> {
            fs::read_dir(&self.dir)
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    name.strip_prefix("polled.").map(str::to_owned)
                })
                .filter(|pid| process_runs(pid))
                .collect()
        };
        let ended = streams();
        assert!(!ended.is_empty(), "no adb track-devices runs on the world");
        for pid in &ended {
            if let Some(pid) = pid.parse().ok().and_then(Pid::from_raw) {
                let _ = kill_process(pid, Signal::TERM);
            }
        }
        assert!(
            poll_until(|| ended.iter().all(|pid| !process_runs(pid))),
            "adb track-devices {ended:?} would not end"
        );
        meanwhile();
        let began = self.polls();
        let devices = self.read("devices");
        let devices = devices.trim_end_matches('\n');
        assert!(
            poll_until(|| streams().iter().any(|pid| {
                !ended.contains(pid)
                    && self.polled_twice_since(pid, &began)
                    && fs::read_to_string(self.dir.join(format!("tracked.{pid}")))
                        .is_ok_and(|shown| shown == devices)
            })),
            "the daemon never streamed the world's devices again"
        );
    }

    /// How many times the longest-waiting stop (`adb emu kill`, `systemctl stop`, a yank) has
    /// looked at the streams and found one that has not shown the world yet; 0 while none waits.
    pub fn stop_looks(&self) -> u64 {
        fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("stop-looks.")
            })
            .filter_map(|entry| fs::read_to_string(entry.path()).ok()?.trim().parse().ok())
            .max()
            .unwrap_or(0)
    }

    /// How many times each `adb track-devices -l` on the world has polled, by pid.
    fn polls(&self) -> HashMap<String, u64> {
        fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                let pid = name.strip_prefix("polled.")?.to_owned();
                let counted = fs::read_to_string(entry.path()).ok()?;
                let polls = counted.lines().last()?.parse().ok()?;
                Some((pid, polls))
            })
            .collect()
    }

    /// Whether stream `pid` has polled twice since `began` was taken (one that had not polled
    /// yet, twice at all), so that it has read the world after any change made before.
    fn polled_twice_since(&self, pid: &str, began: &HashMap<String, u64>) -> bool {
        let from = began.get(pid).copied().unwrap_or(0);
        self.polls()
            .get(pid)
            .is_some_and(|polls| *polls >= from + 2)
    }

    /// A worktree named `name` under the sandbox, made on first use. One whose name starts
    /// with `demo-` holds the fixtures' project: a devlab.json with a supabase stack.
    pub fn worktree(&self, name: &str) -> PathBuf {
        let dir = self.worktrees.join(name);
        if !dir.exists() {
            fs::create_dir_all(&dir).expect("create a worktree");
            if name.starts_with("demo-") {
                copy_tree(&fixtures().join("project"), &dir);
            }
        }
        dir
    }

    /// What world file `name` holds now, such as `settings`.
    pub fn read(&self, name: &str) -> String {
        fs::read_to_string(self.dir.join(name)).unwrap_or_default()
    }

    /// Starts `adb track-devices` on the world, for tests of the stream itself.
    pub fn track_devices(&self, sandbox: &Sandbox) -> Tracking {
        let out = self.dir.join("track-devices.out");
        let mut cmd = sandbox.command("adb", &["track-devices"]);
        cmd.stdout(fs::File::create(&out).expect("create the stream file"));
        Tracking {
            child: spawn_quiet(cmd),
            out,
        }
    }

    /// Starts `adb track-devices -l` on the world, as the daemon's stream runs, which notes the
    /// list it streamed last for [`World::streamed`].
    pub fn track_devices_long(&self, sandbox: &Sandbox) -> Tracking {
        let out = self.dir.join("track-devices-l.out");
        let mut cmd = sandbox.command("adb", &["track-devices", "-l"]);
        cmd.stdout(fs::File::create(&out).expect("create the stream file"));
        Tracking {
            child: spawn_quiet(cmd),
            out,
        }
    }

    /// The device list each running `adb track-devices -l` streamed last.
    pub fn streamed(&self) -> Vec<String> {
        fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                let pid = name.strip_prefix("tracked.")?;
                process_runs(pid).then(|| fs::read_to_string(entry.path()).unwrap_or_default())
            })
            .collect()
    }

    fn append(&self, file: &str, line: &str) {
        self.rewrite(file, |text| format!("{text}{line}\n"));
    }

    fn remove(&self, file: &str, gone: impl Fn(&str) -> bool) {
        self.rewrite(file, |text| without(text, gone));
    }

    /// Replaces world file `file` with what `change` makes of it, as one change: the new text
    /// is renamed over the old, so a fake reading it meanwhile sees one or the other, never a
    /// file cut short. It holds `<file>.lock`, as the fake adb's settings writes do, so that
    /// neither loses the other's change.
    fn rewrite(&self, file: &str, change: impl FnOnce(&str) -> String) {
        use rustix::fs::{FlockOperation, flock};
        let path = self.dir.join(file);
        let lock = fs::File::create(self.dir.join(format!("{file}.lock")))
            .expect("open a world file's lock");
        flock(&lock, FlockOperation::LockExclusive).expect("lock a world file");
        let text = fs::read_to_string(&path).unwrap_or_default();
        let next = self.dir.join(format!("{file}.step"));
        fs::write(&next, change(&text)).expect("write a world file");
        fs::rename(&next, &path).expect("replace a world file");
    }
}

/// A running `adb track-devices`, stopped when dropped.
pub struct Tracking {
    child: Child,
    out: PathBuf,
}

impl Tracking {
    /// The device list of the last whole frame the stream has written: what a reader of the
    /// stream knows now.
    pub fn last_frame(&self) -> String {
        let text = fs::read_to_string(&self.out).unwrap_or_default();
        let (mut rest, mut last) = (text.as_str(), String::new());
        while let Some(len) = rest
            .get(..4)
            .and_then(|n| usize::from_str_radix(n, 16).ok())
        {
            let Some(body) = rest.get(4..4 + len) else {
                break;
            };
            last = body.to_owned();
            rest = &rest[4 + len..];
        }
        last
    }

    /// Stops the stream where it is (SIGSTOP to its process group) until [`Tracking::thaw`].
    pub fn freeze(&self) {
        kill_group(self.child.id(), Signal::STOP);
    }

    /// Whether the stream's process is stopped (by [`Tracking::freeze`], or by itself where
    /// the world breaks it so): a thaw before that point would be lost.
    pub fn paused(&self) -> bool {
        fs::read_to_string(format!("/proc/{}/stat", self.child.id())).is_ok_and(|stat| {
            stat.rsplit(')')
                .next()
                .is_some_and(|s| s.trim_start().starts_with('T'))
        })
    }

    /// Lets a frozen stream go on.
    pub fn thaw(&self) {
        kill_group(self.child.id(), Signal::CONT);
    }

    /// Waits until the stream has shown exactly `frames`, failing the test after [`DEADLINE`].
    pub fn wait_for(&self, frames: &str) {
        let shown = wait_until(&self.out, |text| text == frames);
        assert_eq!(shown, frames, "adb track-devices");
    }
}

impl Drop for Tracking {
    fn drop(&mut self) {
        kill_group(self.child.id(), Signal::KILL);
        let _ = self.child.wait();
    }
}

/// Reads `path` until `done` accepts its contents or [`DEADLINE`] passes, and returns what
/// it read last.
pub fn wait_until(path: &Path, done: impl Fn(&str) -> bool) -> String {
    let mut text = String::new();
    poll_until(|| {
        text = fs::read_to_string(path).unwrap_or_default();
        done(&text)
    });
    text
}

/// Asks `done` again every [`POLL`] until it says yes, for up to [`DEADLINE`]; returns its last
/// answer.
pub fn poll_until(mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    loop {
        if done() {
            return true;
        }
        if start.elapsed() > DEADLINE {
            return false;
        }
        thread::sleep(POLL);
    }
}

/// Spawns `cmd` in its own process group with whatever stdout and stderr it was given.
fn spawn_quiet(mut cmd: std::process::Command) -> Child {
    use std::os::unix::process::CommandExt;
    cmd.process_group(0).stderr(Stdio::null());
    cmd.spawn().expect("spawn the command")
}

/// Whether process `pid` runs and is not a zombie.
fn process_runs(pid: &str) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        !stat
            .rsplit(')')
            .next()
            .is_some_and(|s| s.trim_start().starts_with('Z'))
    })
}

/// `text`'s lines but those `gone` names.
fn without(text: &str, gone: impl Fn(&str) -> bool) -> String {
    text.lines()
        .filter(|line| !gone(line))
        .map(|line| format!("{line}\n"))
        .collect()
}

fn first_word(line: &str) -> &str {
    line.split_whitespace().next().unwrap_or("")
}

fn copy_tree(from: &Path, to: &Path) {
    for entry in fs::read_dir(from).expect("read a fixture dir") {
        let entry = entry.expect("read a fixture entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("stat a fixture entry").is_dir() {
            fs::create_dir_all(&target).expect("create a dir");
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).expect("copy a fixture file");
        }
    }
}
