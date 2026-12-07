//! A lead's systemd scope (#224), under [`lead::LEADS_SLICE`]: the line a pane's shell runs to
//! enter it through `systemd-run --user --scope`, and what its cgroup v2 directory shows,
//! under `/sys/fs/cgroup` or `DEVLAB_CGROUP_ROOT`, where tests keep fake files.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

use factory_core::lab::memory::slice_path;
use factory_core::lead;

/// What the factory asks of a lead's scope. [`SystemdScopes`] reads the cgroup tree;
/// [`FakeScopes`] answers from what a test set.
pub trait LeadScopes: Send + Sync + 'static {
    /// The line a fresh pane's shell runs to replace itself with a shell in the scope `unit`.
    fn enter_line(&self, unit: &str) -> String;

    /// Whether the scope `unit` is up: its cgroup is there.
    fn is_up(&self, unit: &str) -> bool;

    /// The most memory the scope `unit` has held, in MB; none once its cgroup is gone (the
    /// last process in it ended) or when it can't be read.
    fn peak_mb(&self, unit: &str) -> Option<u64>;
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
}

impl SystemdScopes {
    pub fn new() -> SystemdScopes {
        SystemdScopes {
            slice: manager_cgroup().join(slice_path(lead::LEADS_SLICE)),
        }
    }
}

impl Default for SystemdScopes {
    fn default() -> SystemdScopes {
        SystemdScopes::new()
    }
}

impl LeadScopes for SystemdScopes {
    fn enter_line(&self, unit: &str) -> String {
        lead::scope_command(unit)
    }

    fn is_up(&self, unit: &str) -> bool {
        self.slice.join(unit).is_dir()
    }

    fn peak_mb(&self, unit: &str) -> Option<u64> {
        let peak = fs::read_to_string(self.slice.join(unit).join("memory.peak")).ok()?;
        lead::peak_mb(&peak)
    }
}

/// Scopes as a test sets them: each up, with the peak it has held, if any.
#[derive(Default)]
pub struct FakeScopes {
    up: Mutex<BTreeMap<String, Option<u64>>>,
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

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Option<u64>>> {
        self.up
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl LeadScopes for FakeScopes {
    fn enter_line(&self, unit: &str) -> String {
        lead::scope_command(unit)
    }

    fn is_up(&self, unit: &str) -> bool {
        self.lock().contains_key(unit)
    }

    fn peak_mb(&self, unit: &str) -> Option<u64> {
        self.lock().get(unit).copied().flatten()
    }
}
