//! Containers, through `docker`: whether one runs, and keeping a Supabase stack's containers
//! from coming back on their own.

use std::collections::BTreeMap;
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::process;

/// How long `docker inspect`, `ps` or `update` may take.
const TIMEOUT: Duration = Duration::from_secs(10);

/// The label the supabase CLI puts on each container of a stack, valued its project id.
pub const SUPABASE_PROJECT_LABEL: &str = "com.supabase.cli.project";

/// The `docker` on PATH.
pub struct Docker;

/// A running container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Container {
    pub id: String,
    pub name: String,
    /// The Supabase stack it is part of ([`SUPABASE_PROJECT_LABEL`]); empty when none.
    pub supabase_project: String,
}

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

impl Docker {
    /// Whether the container `name` exists and runs; false when docker can't say.
    pub fn running(&self, name: &str) -> bool {
        docker(&["inspect", "-f", "{{.State.Running}}", name])
            .is_some_and(|out| out.trim() == "true")
    }

    /// Sets the restart policy of every container of the Supabase stack `project_id` to `no`,
    /// so a reboot or a docker restart doesn't start it again; whether docker did.
    pub fn no_restart(&self, project_id: &str) -> bool {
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

    /// The running containers, asked in one call however many there are; none when docker can't
    /// say.
    pub fn containers(&self) -> Option<Vec<Container>> {
        let format =
            format!("{{{{.ID}}}}\t{{{{.Names}}}}\t{{{{.Label \"{SUPABASE_PROJECT_LABEL}\"}}}}");
        let listed = docker(&["ps", "--no-trunc", "--format", &format])?;
        Some(
            listed
                .lines()
                .filter_map(|line| {
                    let mut columns = line.split('\t').map(str::to_owned);
                    Some(Container {
                        id: columns.next()?,
                        name: columns.next()?,
                        supabase_project: columns.next().unwrap_or_default(),
                    })
                })
                .collect(),
        )
    }

    /// The main PID of each of the containers `ids` that runs, by id; those docker can't say
    /// are left out.
    pub fn main_pids(&self, ids: &[String]) -> BTreeMap<String, u32> {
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
