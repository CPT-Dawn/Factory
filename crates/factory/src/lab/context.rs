//! Who is asking and from where: the machine config, the worktree, its project and the owner.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use factory_adapters::git::{GitRepo, Repo};
use factory_core::exit::Exit;
use factory_core::lab::config::{self, MachineConfig, ProjectConfig};

use super::owner::{self, find_owner};
use super::wire::{FindParams, Owner, Process};
use crate::output::Failure;

pub struct Ctx {
    pub cfg: MachineConfig,
    pub worktree: String,
    pub project: Option<ProjectConfig>,
    pub owner: Owner,
}

impl Ctx {
    /// What finds this caller's lease.
    pub fn find(&self) -> FindParams {
        let lease = forced_lease();
        FindParams {
            worktree: self.worktree.clone(),
            owner: self.owner.clone(),
            within: self.within(lease),
            lease,
        }
    }

    /// The processes a call that names no lease may run in one of.
    pub fn within(&self, lease: Option<i64>) -> Vec<Process> {
        lease.map_or_else(|| owner::within(&self.owner), |_| Vec::new())
    }
}

pub fn context() -> Result<Ctx, Failure> {
    context_with(true)
}

/// The context of a release: a `devlab.json` here that can't be read counts as none, so one that
/// is broken in another folder can't keep a release by id from ending or refusing its lease.
/// `--stop-stack` resolves its teardown from the held lease's own worktree, not from this one.
pub fn release_context() -> Result<Ctx, Failure> {
    context_with(false)
}

fn context_with(project_needed: bool) -> Result<Ctx, Failure> {
    let cfg = machine_config()?;
    let cwd = std::env::current_dir()
        .map_err(|e| Failure::precondition(format!("cannot read the working directory: {e}")))?;
    let worktree = toplevel(&cwd).unwrap_or_else(|| cwd.to_string_lossy().into_owned());
    let project = if project_needed {
        project_config(&worktree)?
    } else {
        project_config(&worktree).ok().flatten()
    };
    let owner = find_owner(&cfg.owner_names);
    Ok(Ctx {
        cfg,
        worktree,
        project,
        owner,
    })
}

/// The git worktree's top directory, when `cwd` is in one.
fn toplevel(cwd: &Path) -> Option<String> {
    GitRepo::at(cwd)
        .toplevel()
        .ok()
        .map(|top| top.to_string_lossy().into_owned())
}

fn var(key: &str) -> Option<OsString> {
    std::env::var_os(key).filter(|v| !v.is_empty())
}

fn home() -> PathBuf {
    PathBuf::from(var("HOME").unwrap_or_else(|| OsString::from("/")))
}

/// devlab's own state: stack workdirs and logs, `${XDG_STATE_HOME:-~/.local/state}/devlab`.
pub fn devlab_state() -> PathBuf {
    var("XDG_STATE_HOME")
        .map_or_else(|| home().join(".local/state"), PathBuf::from)
        .join("devlab")
}

/// `DEVLAB_LEASE`, when it names a lease.
pub fn forced_lease() -> Option<i64> {
    std::env::var("DEVLAB_LEASE")
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|id| *id != 0)
}

/// `DEVLAB_RESERVATION`, when it names a reservation a lead made for this process.
pub fn reserved() -> Option<i64> {
    std::env::var("DEVLAB_RESERVATION")
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|id| *id > 0)
}

pub fn machine_config() -> Result<MachineConfig, Failure> {
    let file = var("XDG_CONFIG_HOME")
        .map_or_else(|| home().join(".config"), PathBuf::from)
        .join("devlab/config.json");
    match std::fs::read_to_string(&file) {
        Ok(text) => config::machine_config(&file.to_string_lossy(), &text)
            .map_err(|e| Failure::new(Exit::Precondition, e.0)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(MachineConfig::default()),
        Err(e) => Err(Failure::precondition(format!("{}: {e}", file.display()))),
    }
}

/// The serials the machine config reserves (#212), read alone so that a config devlab can't
/// otherwise use still keeps them: none when there is no config or it can't be read.
pub fn reserved_devices() -> Vec<String> {
    let file = var("XDG_CONFIG_HOME")
        .map_or_else(|| home().join(".config"), PathBuf::from)
        .join("devlab/config.json");
    std::fs::read_to_string(file)
        .map(|text| config::reserved_devices(&text))
        .unwrap_or_default()
}

/// The CI slice the machine config names (`ciSlice`), read alone for the kill guard: empty when
/// there is no config, it names none or it can't be read, and then nothing is guarded.
pub fn ci_slice() -> String {
    let file = var("XDG_CONFIG_HOME")
        .map_or_else(|| home().join(".config"), PathBuf::from)
        .join("devlab/config.json");
    std::fs::read_to_string(file)
        .map(|text| config::ci_slice(&text))
        .unwrap_or_default()
}

/// The project whose `devlab.json` is at the root of `worktree`, if any.
pub fn project_config(worktree: &str) -> Result<Option<ProjectConfig>, Failure> {
    let file = Path::new(worktree).join("devlab.json");
    match std::fs::read_to_string(&file) {
        Ok(text) => config::project_config(&file.to_string_lossy(), &text)
            .map(Some)
            .map_err(|e| Failure::new(Exit::Precondition, e.0)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Failure::precondition(format!("{}: {e}", file.display()))),
    }
}
