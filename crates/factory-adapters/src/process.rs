//! Running an external process: in its own process group, under a timeout that kills the
//! whole group.

use std::fmt;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Output};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};

/// How long a killed group may take to be reaped before the run gives up on it.
const REAP_TIMEOUT: Duration = Duration::from_secs(5);

/// How long the pipes of a run that has ended may stay open: all it said is in them by then,
/// and what holds them on is outside its group.
const DRAIN_GRACE: Duration = Duration::from_secs(1);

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

/// Runs `cmd` to its end in a process group of its own, with the stdio its caller set. When
/// it outlives `timeout`, the whole group is killed, so nothing it started lives on.
pub fn run(mut cmd: Command, timeout: Duration) -> Result<Output, RunError> {
    cmd.process_group(0);
    let child = cmd.spawn().map_err(RunError::Spawn)?;
    let group = i32::try_from(child.id()).ok().and_then(Pid::from_raw);
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || tx.send(child.wait_with_output()));
    match rx.recv_timeout(timeout) {
        Ok(output) => output.map_err(RunError::Wait),
        Err(_) => {
            if let Some(group) = group {
                let _ = kill_process_group(group, Signal::KILL);
            }
            // The waiting thread reaps the leader once the group is dead.
            let _ = rx.recv_timeout(REAP_TIMEOUT);
            Err(RunError::TimedOut(timeout))
        }
    }
}

/// Runs `cmd` in a process group of its own, as [`run`] does, handing it to `talk` to write to
/// and read from (through the pipes its caller set) while it runs, then waits for its end, its
/// stdin closed: what `talk` made of it, and the output `talk` left unread. When it outlives
/// `timeout`, the whole group is killed, which ends any read `talk` waits on; once it has
/// exited, what its group still holds is killed, as [`run_swept`] does. Its pipes are then read
/// for what is left in them, until they close or for [`DRAIN_GRACE`] at most, within the
/// timeout: a child in a session of its own, which the sweep can't reach, may hold them open.
pub fn run_talking<T>(
    mut cmd: Command,
    timeout: Duration,
    talk: impl FnOnce(&mut Child) -> T,
) -> Result<(T, Output), RunError> {
    cmd.process_group(0);
    let began = Instant::now();
    let mut child = cmd.spawn().map_err(RunError::Spawn)?;
    let group = i32::try_from(child.id()).ok().and_then(Pid::from_raw);
    let (done, watch) = mpsc::channel::<()>();
    // The leader is reaped only once the watchdog may no longer fire, so the group it kills is
    // still this one.
    let watchdog = thread::spawn(move || {
        let timed_out = matches!(
            watch.recv_timeout(timeout),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
        if timed_out && let Some(group) = group {
            let _ = kill_process_group(group, Signal::KILL);
        }
        timed_out
    });
    let talked = talk(&mut child);
    drop(child.stdin.take());
    // Left unreaped until the watchdog is done: a hang past here is the watchdog's to end.
    let ended = group.map_or(Ok(()), exited);
    // A child it left, say a hook's, would hold its stderr open: the group is swept while the
    // leader, unreaped, still keeps its ID.
    if let Some(group) = group {
        let _ = kill_process_group(group, Signal::KILL);
    }
    drop(done);
    let timed_out = watchdog.join().unwrap_or(true);
    let by = (began + timeout).min(Instant::now() + DRAIN_GRACE);
    let mut pipes = [
        Pipe::new(child.stdout.take().map(OwnedFd::from)),
        Pipe::new(child.stderr.take().map(OwnedFd::from)),
    ];
    drain(&mut pipes, by);
    let status = child.wait().map_err(RunError::Wait)?;
    let [stdout, stderr] = pipes.map(|pipe| pipe.read);
    let output = Output {
        status,
        stdout,
        stderr,
    };
    if timed_out {
        return Err(RunError::TimedOut(timeout));
    }
    ended.map_err(RunError::Wait)?;
    Ok((talked, output))
}

/// Runs `cmd` as [`run`] does, then kills what its process group still holds once it has
/// exited: a program that stops on a timeout of its own can leave its children running. Its
/// output is read only once it has exited, so its stdout and stderr should go to files.
pub fn run_swept(mut cmd: Command, timeout: Duration) -> Result<Output, RunError> {
    cmd.process_group(0);
    let mut child = cmd.spawn().map_err(RunError::Spawn)?;
    let leader = i32::try_from(child.id()).ok().and_then(Pid::from_raw);
    let (tx, rx) = mpsc::channel();
    // The leader stays unreaped once it exits, so no other group can take its ID while this
    // one is killed.
    thread::spawn(move || tx.send(leader.map_or(Ok(()), exited)));
    let sweep = || {
        if let Some(group) = leader {
            // An empty group has nothing to signal; that is the usual case.
            let _ = kill_process_group(group, Signal::KILL);
        }
    };
    let ended = rx.recv_timeout(timeout);
    let timed_out = ended.is_err();
    let ended = ended.or_else(|_| {
        sweep();
        rx.recv_timeout(REAP_TIMEOUT)
    });
    sweep();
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

/// A pipe from a child, while it is open, and what was read of it.
struct Pipe {
    fd: Option<OwnedFd>,
    read: Vec<u8>,
}

impl Pipe {
    fn new(fd: Option<OwnedFd>) -> Pipe {
        Pipe {
            fd,
            read: Vec::new(),
        }
    }

    /// Reads what the pipe has now, which poll said it has: data, or its end.
    fn read_some(&mut self) {
        let Some(fd) = &self.fd else { return };
        let mut buffer = [0; 64 * 1024];
        match rustix::io::read(fd, &mut buffer[..]) {
            Ok(0) => self.fd = None,
            Ok(n) => self.read.extend_from_slice(&buffer[..n]),
            Err(Errno::INTR | Errno::AGAIN) => {}
            Err(_) => self.fd = None,
        }
    }
}

/// Reads `pipes` until each has closed or `by` has passed, whichever is first; what is in them
/// then is read once more, though `by` has passed already.
fn drain(pipes: &mut [Pipe], by: Instant) {
    loop {
        let left = by.saturating_duration_since(Instant::now());
        let wait = Timespec {
            tv_sec: i64::try_from(left.as_secs()).unwrap_or(i64::MAX),
            tv_nsec: i64::from(left.subsec_nanos()),
        };
        let ready: Vec<bool> = {
            let mut fds: Vec<PollFd<'_>> = pipes
                .iter()
                .filter_map(|pipe| pipe.fd.as_ref())
                .map(|fd| PollFd::new(fd, PollFlags::IN))
                .collect();
            if fds.is_empty() {
                return;
            }
            match poll(&mut fds, Some(&wait)) {
                Ok(0) => return,
                Ok(_) => {}
                Err(Errno::INTR) => continue,
                Err(_) => return,
            }
            fds.iter().map(|fd| !fd.revents().is_empty()).collect()
        };
        let open = pipes.iter_mut().filter(|pipe| pipe.fd.is_some());
        for (pipe, ready) in open.zip(ready) {
            if ready {
                pipe.read_some();
            }
        }
        if left.is_zero() {
            return;
        }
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

#[cfg(test)]
mod tests {
    use std::process::Stdio;
    use std::time::Instant;

    use super::*;

    #[test]
    fn a_child_in_a_session_of_its_own_holding_stderr_does_not_hold_up_the_run() {
        let mut cmd = Command::new("sh");
        // The child, setsid's own session, is out of reach of the group's sweep.
        cmd.args([
            "-c",
            "setsid sleep 30 & child=$!\n\
             while [ \"$(cut -d' ' -f6 /proc/$child/stat)\" = \"$(cut -d' ' -f6 /proc/$$/stat)\" ]; do :; done\n\
             echo $child >&2; echo said >&2",
        ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let began = Instant::now();

        let ran = run_talking(cmd, Duration::from_secs(20), |_| ());

        let took = began.elapsed();
        let (_, output) = ran.expect("the run ends");
        let said = String::from_utf8_lossy(&output.stderr).into_owned();
        let child = said.lines().next().and_then(|pid| pid.trim().parse().ok());
        if let Some(pid) = child.and_then(Pid::from_raw) {
            let _ = rustix::process::kill_process(pid, Signal::KILL);
        }
        assert!(took < Duration::from_secs(10), "took {took:?}");
        assert!(output.status.success(), "{output:?}");
        assert!(said.contains("said"), "{said:?}");
    }
}
