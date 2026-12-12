//! The cgroup v2 tree, under `/sys/fs/cgroup` or `DEVLAB_CGROUP_ROOT`, where tests keep fake
//! files: where the lab and the CI meter read what a stack or a CI job holds.

use std::path::PathBuf;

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
