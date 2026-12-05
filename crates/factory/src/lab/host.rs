//! What the lab reads from `/proc`: processes, free memory, listening ports and who talks to the
//! adb server. No command runs for any of it.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use factory_core::lab::memory::{Memory, ci_headroom_mb, slice_path};
use factory_core::process::{self, Read, Stat};
use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::Errno;
use rustix::process::{Pid, PidfdFlags, pidfd_open};

/// One process, from `/proc/<pid>/stat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proc {
    pub pid: i64,
    pub comm: String,
    pub ppid: i64,
    pub session: i64,
    /// Field 22, the start time in clock ticks since boot: with the pid, it names one process.
    pub start: String,
    /// It exited and waits for its parent to reap it (state `Z`, or `X` on its way out).
    pub exited: bool,
}

pub fn proc(pid: i64) -> Option<Proc> {
    if pid <= 0 {
        return None;
    }
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let Stat {
        comm,
        ppid,
        session,
        start,
        exited,
    } = Stat::parse(&stat)?;
    Some(Proc {
        pid,
        comm,
        ppid,
        session,
        start,
        exited,
    })
}

/// The process recorded as (pid, start) still runs: its pid wasn't reused, and it isn't a
/// zombie its parent has yet to reap.
pub fn alive(pid: i64, start: &str) -> bool {
    proc(pid).is_some_and(|p| p.start == start && !p.exited)
}

/// The process recorded as (pid, start) is known to have exited ([`process::gone`]): unlike
/// [`alive`], a `/proc` entry that can't be read, as when no file descriptor is left, does not
/// count as an exit.
pub fn gone(pid: i64, start: &str) -> bool {
    if pid <= 0 {
        return true;
    }
    let read = fs::read_to_string(format!("/proc/{pid}/stat"));
    process::gone(
        match &read {
            Ok(text) => Read::Text(text),
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound
                    || e.raw_os_error() == Some(Errno::SRCH.raw_os_error()) =>
            {
                Read::Missing
            }
            Err(_) => Read::Unreadable,
        },
        start,
    )
}

/// Waits until the process (pid, start) exits, on a pidfd: true then, false when it can't be
/// watched.
pub fn wait_exit(pid: i64, start: &str) -> bool {
    let Some(raw) = i32::try_from(pid).ok().and_then(Pid::from_raw) else {
        return true;
    };
    let fd = match pidfd_open(raw, PidfdFlags::empty()) {
        Ok(fd) => fd,
        Err(e) => return e == Errno::SRCH,
    };
    // Opened after (pid, start) was read: by now the pid may name another process.
    if gone(pid, start) {
        return true;
    }
    // A pidfd reads as ready once the process exits, before its parent reaps it.
    let mut fds = [PollFd::new(&fd, PollFlags::IN)];
    loop {
        match poll(&mut fds, None) {
            Ok(_) => return true,
            Err(Errno::INTR) => {}
            Err(_) => return false,
        }
    }
}

/// `MemAvailable` in MB; 0 when it can't be read.
pub fn mem_available_mb() -> i64 {
    let text = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    text.lines()
        .find_map(|line| line.strip_prefix("MemAvailable:"))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|kb| kb.parse::<i64>().ok())
        .map_or(0, |kb| kb / 1024)
}

/// The host's memory for a grant: `MemAvailable`, and the headroom of the CI slice `ci_slice`
/// (a systemd user slice under this user's manager; none for an empty name).
pub fn memory(ci_slice: &str) -> Memory {
    Memory {
        available_mb: mem_available_mb(),
        ci_headroom_mb: ci_headroom(ci_slice),
    }
}

/// The CI booking the daemon's watched CI holds now, in MB, for a devlab command to count the
/// host's memory as the daemon's grants do; none when it can't say (CI not known, an older
/// daemon, or none), and then the CI slice's whole headroom counts (#176).
pub fn ci_booked_mb() -> Option<i64> {
    crate::paths::Paths::from_env()
        .ok()
        .and_then(|paths| {
            crate::client::call::<_, Option<i64>>(&paths, super::wire::CI_BOOKED, &()).ok()
        })
        .flatten()
}

/// The CI slice's headroom in MB, from its cgroup v2 `memory.max` and `memory.current`; none
/// when it doesn't exist. systemd nests a slice under the slices its dashes name
/// (`peekabus.slice/peekabus-ci.slice`); a slice found directly under the manager counts too.
fn ci_headroom(ci_slice: &str) -> Option<i64> {
    if ci_slice.is_empty() {
        return None;
    }
    let uid = rustix::process::getuid().as_raw();
    let manager = cgroup_root().join(format!("user.slice/user-{uid}.slice/user@{uid}.service"));
    [slice_path(ci_slice), ci_slice.to_owned()]
        .iter()
        .find_map(|path| {
            let dir = manager.join(path);
            let read = |name: &str| fs::read_to_string(dir.join(name)).ok();
            ci_headroom_mb(
                read("memory.max").as_deref(),
                read("memory.current").as_deref(),
            )
        })
}

/// The cgroup v2 tree: `/sys/fs/cgroup`, or `DEVLAB_CGROUP_ROOT` (where tests keep fake files).
fn cgroup_root() -> PathBuf {
    std::env::var_os("DEVLAB_CGROUP_ROOT")
        .map_or_else(|| PathBuf::from("/sys/fs/cgroup"), PathBuf::from)
}

/// TCP ports something listens on, IPv4 and IPv6.
pub fn listening_ports() -> BTreeSet<u32> {
    let mut ports = BTreeSet::new();
    for file in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let Ok(text) = fs::read_to_string(file) else {
            continue;
        };
        for line in text.lines().skip(1) {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.get(3) != Some(&"0A") {
                continue;
            }
            if let Some(port) = cols
                .get(1)
                .and_then(|local| local.rsplit(':').next())
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
            {
                ports.insert(port);
            }
        }
    }
    ports
}

/// The adb server's port, as adb itself finds it: `ANDROID_ADB_SERVER_PORT`, else 5037.
pub fn adb_server_port() -> u16 {
    use factory_adapters::adb::AdbServer;
    factory_adapters::adb::AdbSocket.port()
}

/// Whether `roots`, or a process descending from one, holds a connection to the adb server
/// on `port` (#180): an adb client, or a test runner that talks to the server itself, is
/// using a device. This process and what it runs are left out: a daemon a lease's command
/// started descends from it, and its connections (its own adb, its leases' adb proxies, #187)
/// are no command's.
pub fn adb_session(roots: &[i64], port: u16) -> bool {
    let sockets = adb_sockets(port);
    if sockets.is_empty() || roots.is_empty() {
        return false;
    }
    descendants(roots).iter().any(|pid| {
        let Ok(fds) = fs::read_dir(format!("/proc/{pid}/fd")) else {
            return false;
        };
        fds.flatten().any(|fd| {
            fs::read_link(fd.path()).is_ok_and(|link| {
                link.to_str()
                    .and_then(|l| l.strip_prefix("socket:["))
                    .and_then(|l| l.strip_suffix(']'))
                    .and_then(|inode| inode.parse::<u64>().ok())
                    .is_some_and(|inode| sockets.contains(&inode))
            })
        })
    })
}

/// The inodes of the established TCP connections to `port`, IPv4 and IPv6.
fn adb_sockets(port: u16) -> BTreeSet<u64> {
    let mut inodes = BTreeSet::new();
    for file in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let Ok(text) = fs::read_to_string(file) else {
            continue;
        };
        for line in text.lines().skip(1) {
            let cols: Vec<&str> = line.split_whitespace().collect();
            let to_port = cols
                .get(2)
                .and_then(|remote| remote.rsplit(':').next())
                .and_then(|hex| u16::from_str_radix(hex, 16).ok());
            if cols.get(3) != Some(&"01") || to_port != Some(port) {
                continue;
            }
            if let Some(inode) = cols.get(9).and_then(|i| i.parse().ok()) {
                inodes.insert(inode);
            }
        }
    }
    inodes
}

/// `roots` and every process that descends from one of them, but this process and its own.
fn descendants(roots: &[i64]) -> Vec<i64> {
    let me = i64::from(std::process::id());
    let mut children: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    for entry in fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse().ok()) else {
            continue;
        };
        if let Some(p) = proc(pid) {
            children.entry(p.ppid).or_default().push(pid);
        }
    }
    let mut found: Vec<i64> = roots.to_vec();
    let mut next = 0;
    while let Some(&pid) = found.get(next) {
        next += 1;
        for &child in children.get(&pid).into_iter().flatten() {
            if child != me && !found.contains(&child) {
                found.push(child);
            }
        }
    }
    found
}
