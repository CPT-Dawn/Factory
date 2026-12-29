//! The process table the kill guard and the prune read: /proc, one directory per PID.

use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use factory_core::hook::{Process, Processes};

/// What a read in /proc says of a process that ended meanwhile.
const ESRCH: i32 = rustix::io::Errno::SRCH.raw_os_error();

/// /proc, or a tree laid out like it (the tests' fake).
pub struct ProcFs {
    root: PathBuf,
}

impl ProcFs {
    pub fn new() -> Self {
        Self::at("/proc")
    }

    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Whether a process has its working directory in `dir`, a path with no link in it. A process
    /// whose working directory the kernel keeps from this user (root's, and the user's own
    /// systemd) can't be asked and isn't counted. A table that doesn't show this process is an
    /// error: it may leave out others too.
    pub fn works_in(&self, dir: &Path) -> io::Result<bool> {
        let mut shows_self = false;
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let pid: Option<u32> = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse().ok());
            let Some(pid) = pid else {
                continue;
            };
            match fs::read_link(entry.path().join("cwd")) {
                Ok(cwd) if cwd.starts_with(dir) => return Ok(true),
                Ok(_) => shows_self |= pid == std::process::id(),
                // It has ended.
                Err(e) if e.kind() == ErrorKind::NotFound || e.raw_os_error() == Some(ESRCH) => {}
                Err(e) if e.kind() == ErrorKind::PermissionDenied => {}
                Err(e) => return Err(e),
            }
        }
        if shows_self {
            Ok(false)
        } else {
            Err(io::Error::other("it does not show this process"))
        }
    }
}

impl Default for ProcFs {
    fn default() -> Self {
        Self::new()
    }
}

impl Processes for ProcFs {
    fn get(&self, pid: u32) -> Option<Process> {
        read(&self.root.join(pid.to_string()), pid)
    }

    fn all(&self) -> Vec<Process> {
        let Ok(entries) = fs::read_dir(&self.root) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter_map(|entry| {
                let pid = entry.file_name().to_str()?.parse().ok()?;
                read(&entry.path(), pid)
            })
            .collect()
    }
}

/// One process from its directory; none once it has gone. A file it may not read, such as
/// another user's `cmdline`, reads as empty; a `status` without a real UID gives the owner's.
fn read(dir: &Path, pid: u32) -> Option<Process> {
    let uid = fs::metadata(dir).ok()?.uid();
    // The name in parentheses may hold any byte, ')' too: the fields follow the last one.
    let stat = fs::read(dir.join("stat")).ok()?;
    let after = stat.iter().rposition(|b| *b == b')')?;
    let fields = String::from_utf8_lossy(&stat[after + 1..]).into_owned();
    // State, ppid, pgrp.
    let mut fields = fields.split_whitespace().skip(1).map(str::parse::<u32>);
    let ppid = fields.next()?.ok()?;
    let pgid = fields.next()?.ok()?;
    let name =
        String::from_utf8_lossy(&fs::read(dir.join("comm")).unwrap_or_default()).into_owned();
    let cmdline = fs::read(dir.join("cmdline")).unwrap_or_default();
    let cmdline: Vec<String> = cmdline
        .split(|b| *b == 0)
        .filter(|arg| !arg.is_empty())
        .map(|arg| String::from_utf8_lossy(arg).into_owned())
        .collect();
    // Read as bytes: the name on its first line may hold any byte.
    let real_uid = fs::read(dir.join("status"))
        .ok()
        .and_then(|status| {
            let line = status
                .split(|b| *b == b'\n')
                .find_map(|line| line.strip_prefix(b"Uid:"))?;
            std::str::from_utf8(line)
                .ok()?
                .split_whitespace()
                .next()?
                .parse()
                .ok()
        })
        .unwrap_or(uid);
    Some(Process {
        pid,
        ppid,
        pgid,
        uid,
        real_uid,
        name: name.trim_end_matches('\n').to_owned(),
        cmdline: cmdline.join(" "),
        cgroup: String::from_utf8_lossy(&fs::read(dir.join("cgroup")).unwrap_or_default())
            .into_owned(),
    })
}
