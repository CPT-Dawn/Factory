//! Whether the host has a GPU an emulator can render on with `-gpu host`: read from `/dev/dri`,
//! sysfs and, for NVIDIA's driver, `nvidia-smi`. Cheap and offline, and any doubt says no:
//! software rendering is slower but renders anywhere.

use std::fs::OpenOptions;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::process;

/// Drivers of GPUs the emulator renders on. A virtual, software or reverse-engineered driver
/// (virtio, vgem, nouveau) is left to swiftshader.
const HARDWARE_DRIVERS: [&str; 4] = ["i915", "xe", "amdgpu", "nvidia"];

/// How long `nvidia-smi` may take to list the GPUs.
const NVIDIA_SMI_TIMEOUT: Duration = Duration::from_secs(5);

pub trait HostGpu: Send + Sync {
    /// Whether this host has a GPU `-gpu host` can render on.
    fn works(&self) -> bool;
}

/// The host's `/dev/dri`, sysfs and `nvidia-smi`.
pub struct SysfsHostGpu;

impl HostGpu for SysfsHostGpu {
    fn works(&self) -> bool {
        works_in(
            Path::new("/dev/dri"),
            Path::new("/sys/class/drm"),
            nvidia_smi_answers,
        )
    }
}

/// A host whose GPU works or not, as its field says.
#[derive(Debug, Clone, Copy, Default)]
pub struct FakeHostGpu(pub bool);

impl HostGpu for FakeHostGpu {
    fn works(&self) -> bool {
        self.0
    }
}

/// A render node in `dev_dri` this user can open, whose device sysfs (`sys_drm`) binds to a
/// hardware driver; NVIDIA's only while `nvidia_answers`, since its kernel module can load with
/// a userspace driver that no longer matches it.
fn works_in(dev_dri: &Path, sys_drm: &Path, nvidia_answers: impl Fn() -> bool) -> bool {
    let Ok(nodes) = std::fs::read_dir(dev_dri) else {
        return false;
    };
    nodes.flatten().any(|node| {
        let name = node.file_name();
        if !name.to_string_lossy().starts_with("renderD") {
            return false;
        }
        let Ok(bound) = std::fs::read_link(sys_drm.join(&name).join("device/driver")) else {
            return false;
        };
        let driver = bound.file_name().map(|d| d.to_string_lossy().into_owned());
        let Some(driver) = driver.filter(|d| HARDWARE_DRIVERS.contains(&d.as_str())) else {
            return false;
        };
        OpenOptions::new()
            .read(true)
            .write(true)
            .open(node.path())
            .is_ok()
            && (driver != "nvidia" || nvidia_answers())
    })
}

/// `nvidia-smi -L` lists a GPU.
fn nvidia_smi_answers() -> bool {
    let mut cmd = Command::new("nvidia-smi");
    cmd.arg("-L")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    process::run(cmd, NVIDIA_SMI_TIMEOUT).is_ok_and(|out| {
        out.status.success() && String::from_utf8_lossy(&out.stdout).starts_with("GPU ")
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;

    /// A host in a temp dir whose render nodes are bound to these drivers, beside a card node.
    fn host(nodes: &[(&str, &str)]) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("dev/dri")).unwrap();
        fs::write(root.path().join("dev/dri/card1"), "").unwrap();
        for (node, driver) in nodes {
            fs::write(root.path().join("dev/dri").join(node), "").unwrap();
            let device = root.path().join("sys/class/drm").join(node).join("device");
            fs::create_dir_all(&device).unwrap();
            let bound = root.path().join("sys/bus/pci/drivers").join(driver);
            fs::create_dir_all(&bound).unwrap();
            symlink(&bound, device.join("driver")).unwrap();
        }
        root
    }

    fn works(root: &tempfile::TempDir, nvidia_answers: bool) -> bool {
        works_in(
            &root.path().join("dev/dri"),
            &root.path().join("sys/class/drm"),
            || nvidia_answers,
        )
    }

    #[test]
    fn a_render_node_of_a_hardware_driver_is_a_gpu_that_works() {
        for driver in ["i915", "xe", "amdgpu"] {
            assert!(works(&host(&[("renderD128", driver)]), false), "{driver}");
        }
    }

    #[test]
    fn nvidias_render_node_works_only_while_nvidia_smi_answers() {
        let root = host(&[("renderD128", "nvidia")]);
        assert!(works(&root, true));
        assert!(!works(&root, false));
    }

    #[test]
    fn no_render_node_or_a_software_or_unknown_driver_is_no_gpu() {
        assert!(!works(&host(&[]), true));
        for driver in ["virtio-pci", "vgem", "nouveau", "simpledrm"] {
            assert!(!works(&host(&[("renderD128", driver)]), true), "{driver}");
        }
        let missing = tempfile::tempdir().unwrap();
        assert!(!works(&missing, true));
    }

    #[test]
    fn a_render_node_this_user_cannot_open_is_no_gpu() {
        use std::os::unix::fs::PermissionsExt;
        let root = host(&[("renderD128", "amdgpu")]);
        let node = root.path().join("dev/dri/renderD128");
        fs::set_permissions(&node, fs::Permissions::from_mode(0o000)).unwrap();
        assert!(!works(&root, true));
    }
}
