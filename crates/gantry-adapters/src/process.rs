//! Running an external process: in its own process group, under a timeout that kills the
//! whole group.

use std::fmt;
use std::fs;
use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Output};
use std::sync::{Mutex, MutexGuard, mpsc};
use std::thread;
use std::time::Duration;

use rustix::io::Errno;
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::iterator::Signals;
use signal_hook::low_level::emulate_default_handler;

/// How long a killed group may take to be reaped before the run gives up on it.
const REAP_TIMEOUT: Duration = Duration::from_secs(5);

/// The process groups that run now, once [`end_with_this_process`] keeps them; none before.
static KEPT: Mutex<Option<Vec<Pid>>> = Mutex::new(None);

#[derive(Debug)]
pub enum RunError {
    /// The program could not be started.
    Spawn(io::Error),
    /// Waiting for it failed.
    Wait(io::Error),
    /// It outlived its timeout, so its process group was killed.
    TimedOut(Duration),
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RunError::Spawn(e) => write!(f, "cannot start it: {e}"),
            RunError::Wait(e) => write!(f, "lost it: {e}"),
            RunError::TimedOut(timeout) => write!(
                f,
                "it outlived {}s and was killed with its process group",
                timeout.as_secs()
            ),
        }
    }
}

impl std::error::Error for RunError {}

/// From now on, a SIGTERM, SIGINT or SIGHUP kills every process group [`run`] and [`run_swept`]
/// have running, then ends this process as it would have without this. A signal this process was
/// started to ignore, as `nohup` has it ignore SIGHUP, stays ignored.
pub fn end_with_this_process() -> io::Result<()> {
    let ignored = ignored_signals();
    let ending = [SIGTERM, SIGINT, SIGHUP]
        .into_iter()
        .filter(|signal| ignored & (1 << (signal - 1)) == 0);
    let mut signals = Signals::new(ending)?;
    *kept() = Some(Vec::new());
    thread::spawn(move || {
        for signal in signals.forever() {
            // Held until this process is gone, so it starts no other group meanwhile.
            let groups = kept();
            for group in groups.iter().flatten() {
                let _ = kill_process_group(*group, Signal::KILL);
            }
            let _ = emulate_default_handler(signal);
        }
    });
    Ok(())
}

/// The signals this process ignores, as the kernel's mask: bit `n - 1` is signal `n`.
fn ignored_signals() -> u64 {
    let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
    status
        .lines()
        .find_map(|line| line.strip_prefix("SigIgn:"))
        .and_then(|mask| u64::from_str_radix(mask.trim(), 16).ok())
        .unwrap_or(0)
}

fn kept() -> MutexGuard<'static, Option<Vec<Pid>>> {
    KEPT.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A process group that runs, kept for [`end_with_this_process`] until this drops.
struct Group(Option<Pid>);

impl Group {
    fn kill(&self) {
        if let Some(group) = self.0 {
            // An empty group has nothing to signal.
            let _ = kill_process_group(group, Signal::KILL);
        }
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        if let Some(groups) = kept().as_mut() {
            groups.retain(|group| Some(*group) != self.0);
        }
    }
}

/// Starts `cmd` in a process group of its own.
fn start(mut cmd: Command) -> Result<(Child, Group), RunError> {
    cmd.process_group(0);
    let mut kept = kept();
    // Where nothing is kept, commands start side by side, as a hook's do.
    let Some(groups) = kept.as_mut() else {
        drop(kept);
        let child = cmd.spawn().map_err(RunError::Spawn)?;
        let group = Group(leader(&child));
        return Ok((child, group));
    };
    let child = cmd.spawn().map_err(RunError::Spawn)?;
    let group = Group(leader(&child));
    groups.extend(group.0);
    Ok((child, group))
}

fn leader(child: &Child) -> Option<Pid> {
    i32::try_from(child.id()).ok().and_then(Pid::from_raw)
}

/// Runs `cmd` to its end in a process group of its own, with the stdio its caller set. When
/// it outlives `timeout`, the whole group is killed, so nothing it started lives on.
pub fn run(cmd: Command, timeout: Duration) -> Result<Output, RunError> {
    let (child, group) = start(cmd)?;
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || tx.send(child.wait_with_output()));
    match rx.recv_timeout(timeout) {
        Ok(output) => output.map_err(RunError::Wait),
        Err(_) => {
            group.kill();
            // The waiting thread reaps the leader once the group is dead.
            let _ = rx.recv_timeout(REAP_TIMEOUT);
            Err(RunError::TimedOut(timeout))
        }
    }
}

/// Runs `cmd` as [`run`] does, then kills what its process group still holds once it has
/// exited: a program that stops on a timeout of its own can leave its children running. Its
/// output is read only once it has exited, so its stdout and stderr should go to files.
pub fn run_swept(cmd: Command, timeout: Duration) -> Result<Output, RunError> {
    let (mut child, group) = start(cmd)?;
    let leader = group.0;
    let (tx, rx) = mpsc::channel();
    // The leader stays unreaped once it exits, so no other group can take its ID while this
    // one is killed.
    thread::spawn(move || tx.send(leader.map_or(Ok(()), exited)));
    let ended = rx.recv_timeout(timeout);
    let timed_out = ended.is_err();
    let ended = ended.or_else(|_| {
        group.kill();
        rx.recv_timeout(REAP_TIMEOUT)
    });
    // Usually empty by now.
    group.kill();
    match ended {
        Ok(Ok(())) if !timed_out => child.wait_with_output().map_err(RunError::Wait),
        Ok(Err(e)) => {
            let _ = child.wait();
            Err(RunError::Wait(e))
        }
        Ok(Ok(())) => {
            let _ = child.wait();
            Err(RunError::TimedOut(timeout))
        }
        Err(_) => Err(RunError::TimedOut(timeout)),
    }
}

/// Waits for `leader` to exit, leaving it to be reaped.
fn exited(leader: Pid) -> io::Result<()> {
    loop {
        match waitid(
            WaitId::Pid(leader),
            WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
        ) {
            Err(Errno::INTR) => continue,
            Err(e) => return Err(e.into()),
            Ok(_) => return Ok(()),
        }
    }
}
