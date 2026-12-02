//! The process table the kill guard reads: /proc, one directory per PID.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use factory_core::hook::{Process, Processes};

/// /proc, or a tree laid out like it.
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
/// another user's `cmdline`, reads as empty.
fn read(dir: &Path, pid: u32) -> Option<Process> {
    let uid = fs::metadata(dir).ok()?.uid();
    let stat = fs::read_to_string(dir.join("stat")).ok()?;
    // After the name in parentheses: state, ppid, pgrp.
    let pgid = stat
        .rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(2)?
        .parse()
        .ok()?;
    let name = fs::read_to_string(dir.join("comm")).unwrap_or_default();
    let cmdline = fs::read(dir.join("cmdline")).unwrap_or_default();
    let cmdline: Vec<String> = cmdline
        .split(|b| *b == 0)
        .filter(|arg| !arg.is_empty())
        .map(|arg| String::from_utf8_lossy(arg).into_owned())
        .collect();
    Some(Process {
        pid,
        pgid,
        uid,
        name: name.trim_end_matches('\n').to_owned(),
        cmdline: cmdline.join(" "),
        cgroup: fs::read_to_string(dir.join("cgroup")).unwrap_or_default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("factory-procfs-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn proc_dir(root: &Path, pid: u32, stat: &str, comm: &str, cmdline: &[u8], cgroup: &str) {
        let dir = root.join(pid.to_string());
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("stat"), stat).unwrap();
        fs::write(dir.join("comm"), comm).unwrap();
        fs::write(dir.join("cmdline"), cmdline).unwrap();
        fs::write(dir.join("cgroup"), cgroup).unwrap();
    }

    #[test]
    fn reads_a_process_from_its_proc_directory() {
        let root = tree("one");
        let cgroup = "0::/user.slice/user@1000.service/peekabus-ci.slice/job.scope\n";
        proc_dir(
            &root,
            2001,
            "2001 (cargo (x) y) S 1 2000 2000 0 -1 4194560",
            "cargo\n",
            b"cargo\0test\0--workspace\0",
            cgroup,
        );
        let owner = fs::metadata(&root).unwrap().uid();

        let found = ProcFs::at(&root).get(2001).unwrap();

        assert_eq!(
            found,
            Process {
                pid: 2001,
                pgid: 2000,
                uid: owner,
                name: "cargo".to_owned(),
                cmdline: "cargo test --workspace".to_owned(),
                cgroup: cgroup.to_owned(),
            }
        );
        assert!(found.ci_job().is_some());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn lists_every_pid_directory_and_skips_the_rest() {
        let root = tree("all");
        proc_dir(&root, 7, "7 (a) S 1 7 7", "a\n", b"a\0", "0::/\n");
        proc_dir(&root, 8, "8 (b) S 1 7 7", "b\n", b"", "0::/\n");
        fs::create_dir_all(root.join("self")).unwrap();
        fs::create_dir_all(root.join("9")).unwrap();

        let mut pids: Vec<u32> = ProcFs::at(&root).all().iter().map(|p| p.pid).collect();
        pids.sort_unstable();

        assert_eq!(pids, [7, 8]);
        assert_eq!(ProcFs::at(&root).get(10), None);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn reads_its_own_process_from_the_real_proc() {
        let me = ProcFs::new().get(std::process::id()).unwrap();
        assert_eq!(me.uid, fs::metadata("/proc/self").unwrap().uid());
        assert!(me.pgid > 0 && !me.name.is_empty() && !me.cmdline.is_empty());
    }
}
