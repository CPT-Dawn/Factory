//! A lead's systemd scope (#224), under [`lead::LEADS_SLICE`]: the line a pane's shell runs to
//! enter it through `systemd-run --user --scope`, what its cgroup v2 directory shows, under
//! `/sys/fs/cgroup` or `DEVLAB_CGROUP_ROOT`, where tests keep fake files, and the hold that
//! keeps it up until its peak is read.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use factory_core::lab::memory::slice_path;
use factory_core::lead;

use crate::process;

/// How long asking systemd how a scope ended may take.
const ASK_TIMEOUT: Duration = Duration::from_secs(10);

/// How a lead's scope ended, as systemd tells it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeEnd {
    /// systemd could not be asked, or its answer did not read: ask again.
    Unknown,
    /// It is still ending: systemd has not yet seen its last process go, so how it ended is
    /// not in yet.
    Ending,
    /// It has ended, or still runs.
    Ended {
        /// Whether it failed, so systemd keeps its unit loaded until it is forgotten.
        failed: bool,
        /// Whether systemd-oomd killed it (#227): its `ManagedOOMKills`, not the kernel's
        /// `OOMKills`, which give it the same `oom-kill` result. A unit systemd has unloaded
        /// reads `u64::MAX` there, its "not set", which is no kill (#289).
        oomd_killed: bool,
    },
}

/// A scope systemd has nothing to say of: there is no systemd to ask, so no oomd to kill it.
pub const UNJUDGED: ScopeEnd = ScopeEnd::Ended {
    failed: false,
    oomd_killed: false,
};

impl ScopeEnd {
    /// Whether systemd-oomd killed it.
    pub fn oomd_killed(self) -> bool {
        matches!(
            self,
            ScopeEnd::Ended {
                oomd_killed: true,
                ..
            }
        )
    }

    /// Whether it failed, so systemd keeps its unit loaded until it is forgotten.
    pub fn failed(self) -> bool {
        matches!(self, ScopeEnd::Ended { failed: true, .. })
    }
}

/// How systemd's `show --property=ActiveState,Result,ManagedOOMKills` answer and whether the
/// scope still has a process (`populated`) say it ended. A scope that is still active with no
/// process left is ending: systemd has yet to see it empty. An answer with no `ActiveState` is
/// none.
pub fn scope_end(shown: &str, populated: bool) -> ScopeEnd {
    let value = |key: &str| {
        shown
            .lines()
            .find_map(|line| line.trim().strip_prefix(key)?.strip_prefix('='))
    };
    let Some(active) = value("ActiveState") else {
        return ScopeEnd::Unknown;
    };
    let result = value("Result").unwrap_or_default();
    // A scope oomd killed failed, so systemd keeps it loaded, with its count, until it is forgotten.
    let oomd_killed = value("ManagedOOMKills")
        .and_then(|kills| kills.parse::<u64>().ok())
        .is_some_and(|kills| kills > 0 && kills != u64::MAX);
    let live = matches!(
        active,
        "active" | "activating" | "deactivating" | "reloading" | "refreshing"
    );
    if live && !populated && !oomd_killed {
        return ScopeEnd::Ending;
    }
    ScopeEnd::Ended {
        failed: !result.is_empty() && result != "success",
        oomd_killed,
    }
}

/// `text` on one line: its words, each run of whitespace one space.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What the factory asks of a lead's scope. [`SystemdScopes`] reads the cgroup tree;
/// [`FakeScopes`] answers from what a test set.
pub trait LeadScopes: Send + Sync + 'static {
    /// The line a fresh pane's shell runs to replace itself with a shell in the scope `unit`,
    /// with a holder that keeps the scope up while it is held: see [`lead::scope_command`].
    fn enter_line(&self, unit: &str) -> String;

    /// Holds the scope `unit`, before its line is typed: its holder stays while it is held.
    fn hold(&self, unit: &str) -> io::Result<()>;

    /// Lets the scope `unit` go: its holder ends, and systemd removes the scope once nothing
    /// else runs in it. Letting go of one not held does nothing.
    fn release(&self, unit: &str) -> io::Result<()>;

    /// Whether the scope `unit` is up: its cgroup is there.
    fn is_up(&self, unit: &str) -> bool;

    /// Whether the pane's shell is in the scope `unit`: it is up, and the holder the command
    /// `systemd-run` ran in it started says so, so its peak stays until it is let go.
    fn entered(&self, unit: &str) -> bool;

    /// The scopes held now, by unit.
    fn held(&self) -> io::Result<Vec<String>>;

    /// The most memory the scope `unit` has held, in MB; none once its cgroup is gone (the
    /// last process in it ended) or when it can't be read.
    fn peak_mb(&self, unit: &str) -> Option<u64>;

    /// How the scope `unit` ended, as systemd tells it. Asks systemd, so it may block for a
    /// while.
    fn ended(&self, unit: &str) -> ScopeEnd;

    /// Forgets the failed scope `unit`: systemd unloads it (`reset-failed`).
    fn forget(&self, unit: &str) -> io::Result<()>;
}

/// The cgroup v2 tree: `/sys/fs/cgroup`, or `DEVLAB_CGROUP_ROOT` (where tests keep fake files).
pub fn cgroup_root() -> PathBuf {
    std::env::var_os("DEVLAB_CGROUP_ROOT")
        .map_or_else(|| PathBuf::from("/sys/fs/cgroup"), PathBuf::from)
}

/// This user's systemd manager in the cgroup tree: its units' cgroups are under it.
pub fn manager_cgroup() -> PathBuf {
    let uid = rustix::process::getuid().as_raw();
    cgroup_root().join(format!("user.slice/user-{uid}.slice/user@{uid}.service"))
}

/// The scopes of this user's systemd manager.
pub struct SystemdScopes {
    /// The leads' slice in the cgroup tree.
    slice: PathBuf,
    /// Where each held scope has its hold file, named as the scope.
    holds: PathBuf,
}

impl SystemdScopes {
    /// The scopes, with their hold files kept in `holds`.
    pub fn new(holds: PathBuf) -> SystemdScopes {
        SystemdScopes {
            slice: manager_cgroup().join(slice_path(lead::LEADS_SLICE)),
            holds,
        }
    }
}

impl LeadScopes for SystemdScopes {
    fn enter_line(&self, unit: &str) -> String {
        lead::scope_command(unit, &self.holds.join(unit).to_string_lossy())
    }

    fn hold(&self, unit: &str) -> io::Result<()> {
        fs::create_dir_all(&self.holds)?;
        fs::write(self.holds.join(unit), "")
    }

    fn release(&self, unit: &str) -> io::Result<()> {
        // The hold first: a holder that has not said it started yet then never does.
        for file in [unit.to_owned(), format!("{unit}.up")] {
            match fs::remove_file(self.holds.join(file)) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                done => done?,
            }
        }
        Ok(())
    }

    fn entered(&self, unit: &str) -> bool {
        self.is_up(unit) && self.holds.join(format!("{unit}.up")).is_file()
    }

    fn held(&self) -> io::Result<Vec<String>> {
        let entries = match fs::read_dir(&self.holds) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            entries => entries?,
        };
        let mut held = Vec::new();
        for entry in entries {
            let name = entry?.file_name().to_string_lossy().into_owned();
            let unit = name.strip_suffix(".up").unwrap_or(&name).to_owned();
            if !held.contains(&unit) {
                held.push(unit);
            }
        }
        Ok(held)
    }

    fn is_up(&self, unit: &str) -> bool {
        self.slice.join(unit).is_dir()
    }

    fn peak_mb(&self, unit: &str) -> Option<u64> {
        let peak = fs::read_to_string(self.slice.join(unit).join("memory.peak")).ok()?;
        lead::peak_mb(&peak)
    }

    fn ended(&self, unit: &str) -> ScopeEnd {
        let mut cmd = Command::new("systemctl");
        cmd.args([
            "--user",
            "show",
            "--property=ActiveState,Result,ManagedOOMKills",
            unit,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
        let shown = match process::run(cmd, ASK_TIMEOUT) {
            Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).into_owned(),
            // No systemctl (127 is the shell's command-not-found): no systemd, no oomd.
            Ok(out) if out.status.code() == Some(127) => return UNJUDGED,
            Err(process::RunError::Spawn(e)) if e.kind() == io::ErrorKind::NotFound => {
                return UNJUDGED;
            }
            _ => return ScopeEnd::Unknown,
        };
        // A cgroup with no `cgroup.events` to read is taken as still holding a process.
        let populated = match fs::read_to_string(self.slice.join(unit).join("cgroup.events")) {
            Ok(events) => events.lines().any(|line| line.trim() == "populated 1"),
            Err(e) => e.kind() != io::ErrorKind::NotFound || self.is_up(unit),
        };
        scope_end(&shown, populated)
    }

    fn forget(&self, unit: &str) -> io::Result<()> {
        let mut cmd = Command::new("systemctl");
        cmd.args(["--user", "reset-failed", unit])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let out = process::run(cmd, ASK_TIMEOUT).map_err(io::Error::other)?;
        if out.status.success() {
            return Ok(());
        }
        Err(io::Error::other(format!(
            "systemctl --user reset-failed {unit} failed: {}",
            one_line(&String::from_utf8_lossy(&out.stderr))
        )))
    }
}

/// Scopes as a test sets them: each up, with the peak it has held, if any, and those held.
#[derive(Default)]
pub struct FakeScopes {
    up: Mutex<BTreeMap<String, Option<u64>>>,
    held: Mutex<BTreeSet<String>>,
    /// How each scope that has ended ended, and those forgotten since.
    ends: Mutex<BTreeMap<String, ScopeEnd>>,
}

impl FakeScopes {
    /// Brings the scope `unit` up, having held `peak_mb`.
    pub fn up(&self, unit: &str, peak_mb: Option<u64>) {
        self.lock().insert(unit.to_owned(), peak_mb);
    }

    /// Ends the scope `unit`: its cgroup goes.
    pub fn end(&self, unit: &str) {
        self.lock().remove(unit);
    }

    /// Says how the scope `unit` ended.
    pub fn ends_as(&self, unit: &str, end: ScopeEnd) {
        self.ends_lock().insert(unit.to_owned(), end);
    }

    fn ends_lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, ScopeEnd>> {
        self.ends
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Whether the scope `unit` is held.
    pub fn is_held(&self, unit: &str) -> bool {
        self.held_lock().contains(unit)
    }

    fn held_lock(&self) -> std::sync::MutexGuard<'_, BTreeSet<String>> {
        self.held
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Option<u64>>> {
        self.up
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl LeadScopes for FakeScopes {
    fn enter_line(&self, unit: &str) -> String {
        lead::scope_command(unit, &format!("/holds/{unit}"))
    }

    fn hold(&self, unit: &str) -> io::Result<()> {
        self.held_lock().insert(unit.to_owned());
        Ok(())
    }

    fn release(&self, unit: &str) -> io::Result<()> {
        self.held_lock().remove(unit);
        Ok(())
    }

    fn entered(&self, unit: &str) -> bool {
        self.is_up(unit) && self.is_held(unit)
    }

    fn held(&self) -> io::Result<Vec<String>> {
        Ok(self.held_lock().iter().cloned().collect())
    }

    fn is_up(&self, unit: &str) -> bool {
        self.lock().contains_key(unit)
    }

    fn peak_mb(&self, unit: &str) -> Option<u64> {
        self.lock().get(unit).copied().flatten()
    }

    fn ended(&self, unit: &str) -> ScopeEnd {
        self.ends_lock().get(unit).copied().unwrap_or(UNJUDGED)
    }

    fn forget(&self, unit: &str) -> io::Result<()> {
        self.ends_lock().remove(unit);
        Ok(())
    }
}
