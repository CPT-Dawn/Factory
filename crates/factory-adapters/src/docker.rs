//! Containers, through `docker`: whether one runs, and keeping a Supabase stack's containers
//! from coming back on their own.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::process;

/// How long `docker inspect`, `ps` or `update` may take.
const TIMEOUT: Duration = Duration::from_secs(10);

/// The label the supabase CLI puts on each container of a stack, valued its project id.
pub const SUPABASE_PROJECT_LABEL: &str = "com.supabase.cli.project";

pub trait Containers {
    /// Whether the container `name` exists and runs; false when docker can't say.
    fn running(&self, name: &str) -> bool;
    /// Sets the restart policy of every container of the Supabase stack `project_id` to `no`,
    /// so a reboot or a docker restart doesn't start it again; whether docker did.
    fn no_restart(&self, project_id: &str) -> bool;
    /// The full ids of the running containers of the Supabase stack `project_id`; none when
    /// docker can't say.
    fn running_ids(&self, project_id: &str) -> Vec<String>;
    /// The main PID of each of the containers `ids` that runs, by id; those docker can't say
    /// are left out.
    fn main_pids(&self, ids: &[String]) -> BTreeMap<String, u32>;
    /// Whether the docker daemon answers.
    fn answers(&self) -> bool;
}

/// The `docker` on PATH.
pub struct Docker;

fn docker(args: &[&str]) -> Option<String> {
    let mut cmd = Command::new("docker");
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    process::run(cmd, TIMEOUT)
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
}

impl Containers for Docker {
    fn running(&self, name: &str) -> bool {
        docker(&["inspect", "-f", "{{.State.Running}}", name])
            .is_some_and(|out| out.trim() == "true")
    }

    fn no_restart(&self, project_id: &str) -> bool {
        let label = format!("label={SUPABASE_PROJECT_LABEL}={project_id}");
        let Some(listed) = docker(&["ps", "-aq", "--filter", &label]) else {
            return false;
        };
        let ids: Vec<&str> = listed.split_whitespace().collect();
        if ids.is_empty() {
            return true;
        }
        let mut args = vec!["update", "--restart=no"];
        args.extend(ids);
        docker(&args).is_some()
    }

    fn running_ids(&self, project_id: &str) -> Vec<String> {
        let label = format!("label={SUPABASE_PROJECT_LABEL}={project_id}");
        docker(&["ps", "-q", "--no-trunc", "--filter", &label])
            .map(|listed| listed.split_whitespace().map(str::to_owned).collect())
            .unwrap_or_default()
    }

    fn main_pids(&self, ids: &[String]) -> BTreeMap<String, u32> {
        if ids.is_empty() {
            return BTreeMap::new();
        }
        let mut cmd = Command::new("docker");
        cmd.args(["inspect", "-f", "{{.Id}} {{.State.Pid}}"])
            .args(ids)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        // A container gone since it was listed fails the call; the others' lines still count.
        let Ok(out) = process::run(cmd, TIMEOUT) else {
            return BTreeMap::new();
        };
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|line| {
                let (id, pid) = line.split_once(' ')?;
                // A container that has stopped has PID 0.
                let pid = pid.trim().parse().ok().filter(|pid| *pid > 0)?;
                Some((id.to_owned(), pid))
            })
            .collect()
    }

    fn answers(&self) -> bool {
        docker(&["version", "--format", "{{.Server.Version}}"]).is_some()
    }
}

/// Where the system daemon puts a container's cgroup, relative to the cgroup root, for each
/// way it may: under systemd's `system.slice` (the systemd cgroup driver), or under `docker`
/// (cgroupfs). Where its main PID's cgroup is can't be read, these are looked in.
pub fn container_cgroups(id: &str) -> [String; 2] {
    [
        format!("system.slice/docker-{id}.scope"),
        format!("docker/{id}"),
    ]
}

/// Containers that run while their name is in the set; each stack `no_restart` was asked of
/// is recorded.
#[derive(Debug, Default, Clone)]
pub struct FakeContainers {
    pub running: BTreeSet<String>,
    pub no_restart: RefCell<Vec<String>>,
}

impl Containers for FakeContainers {
    fn running(&self, name: &str) -> bool {
        self.running.contains(name)
    }

    fn no_restart(&self, project_id: &str) -> bool {
        self.no_restart.borrow_mut().push(project_id.to_owned());
        true
    }

    fn running_ids(&self, project_id: &str) -> Vec<String> {
        let suffix = format!("_{project_id}");
        self.running
            .iter()
            .filter(|name| name.starts_with("supabase_") && name.ends_with(&suffix))
            .cloned()
            .collect()
    }

    /// None: no fake container has a process, so its cgroup is looked for where the system
    /// daemon puts one.
    fn main_pids(&self, _ids: &[String]) -> BTreeMap<String, u32> {
        BTreeMap::new()
    }

    fn answers(&self) -> bool {
        true
    }
}
