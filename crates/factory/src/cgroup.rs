//! Where this user's systemd units sit in the cgroup v2 tree: under `/sys/fs/cgroup`, or under
//! `DEVLAB_CGROUP_ROOT`, where tests keep fake files.

use std::fs;
use std::path::PathBuf;

use factory_core::lab::memory::slice_path;
use factory_core::lead;

/// The cgroup v2 tree: `/sys/fs/cgroup`, or `DEVLAB_CGROUP_ROOT` (where tests keep fake files).
pub fn root() -> PathBuf {
    std::env::var_os("DEVLAB_CGROUP_ROOT")
        .map_or_else(|| PathBuf::from("/sys/fs/cgroup"), PathBuf::from)
}

/// This user's systemd manager, whose units the user's slices and scopes are.
pub fn manager() -> PathBuf {
    let uid = rustix::process::getuid().as_raw();
    root().join(format!("user.slice/user-{uid}.slice/user@{uid}.service"))
}

/// The cgroup of the lead scope `unit`, under [`lead::LEADS_SLICE`].
pub fn lead_scope(unit: &str) -> PathBuf {
    manager().join(slice_path(lead::LEADS_SLICE)).join(unit)
}

/// The most memory the lead scope `unit` has held, in MB; none once its cgroup is gone (every
/// process in it ended) or when it can't be read.
pub fn lead_peak_mb(unit: &str) -> Option<u64> {
    let peak = fs::read_to_string(lead_scope(unit).join("memory.peak")).ok()?;
    lead::peak_mb(&peak)
}
