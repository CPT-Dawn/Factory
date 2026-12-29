//! `gantry install` and `gantry uninstall`: the binary on PATH, the socket-activated user
//! units DotFiles keeps linked into systemd's user unit dir, and systemd told.
//!
//! The units are linked the way stow links them (relative symlinks), so DotFiles' `dots link`
//! and this command agree on what is installed. Once the socket listens, the first gantry call
//! starts the daemon, and a restart or upgrade loses nothing: calls wait in the socket.
//!
//! On a machine that has the setup under its name of before #387, install first moves its folders
//! ([`rename`]), then puts the new binary and units in place of the old. A stopped install is
//! finished by the next.

use std::env;
use std::fs::{self, File, TryLockError};
use std::io;
use std::os::unix::fs::symlink;
use std::os::unix::net::UnixStream;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use gantry_adapters::systemd::{Systemctl, SystemdError};
use gantry_core::name::{COMMAND, OLD_COMMAND};
use rustix::process::{Pid, Signal, kill_process};
use serde_json::json;

use crate::client;
use crate::output::{Done, Failure};
use crate::paths::Paths;
use crate::rename;

/// The units, socket first.
const UNITS: [&str; 2] = [SOCKET, SERVICE];
const SOCKET: &str = "gantry.socket";
const SERVICE: &str = "gantry.service";
/// The units of before #387, socket first, and the slice.
const OLD_UNITS: [&str; 2] = [OLD_SOCKET, "factory.service"];
const OLD_SOCKET: &str = "factory.socket";
const OLD_SLICE: &str = "factory.slice";
/// The slice gantry writes itself, `gantry.slice`. CPU weight counts only among a slice's
/// siblings, so it carries the lower weight against the desktop's `app.slice` and
/// `session.slice` (systemd's default, 100): under contention gantry's work slows, not the
/// owner's session.
const SLICES: [(&str, &str); 1] = [(
    "gantry.slice",
    "[Unit]\nDescription=gantry's work, below the desktop's CPU weight\n\n\
     [Slice]\nCPUWeight=20\nMemoryAccounting=yes\n",
)];
/// How long a daemon the CLI started may take to answer what it holds and stop.
const STOP_TIMEOUT: Duration = Duration::from_secs(15);

pub fn install(units: Option<&Path>) -> Result<Done, Failure> {
    let mut paths = Paths::from_env()?;
    let exe = built_binary(&paths)?;
    let moves = rename::left()?;
    if !moves.is_empty() {
        rename::refuse_running(&paths)?;
    }
    match units {
        Some(dir) => link_units(dir, &paths.units)?,
        None => units_in_place(&paths.units)?,
    }
    write_slices(&paths.units)?;
    let upgraded = [COMMAND, OLD_COMMAND]
        .iter()
        .any(|name| paths.bin.join(name).exists());
    let systemd = Systemctl;
    let old_units = present(&paths, &OLD_UNITS);
    if !old_units.is_empty() {
        systemd
            .stop(&OLD_UNITS)
            .map_err(systemd_failed("install"))?;
    }
    if !moves.is_empty() {
        if let Err(failure) = move_folders(&paths, &moves) {
            // The old daemon answers again until an install goes through.
            if !old_units.is_empty() {
                let _ = systemd.enable_now(OLD_SOCKET);
            }
            return Err(failure);
        }
        paths = Paths::from_env()?;
    }
    let binary = install_binary(&paths, &exe)?;
    if !old_units.is_empty() {
        systemd
            .disable(OLD_SOCKET)
            .map_err(systemd_failed("install"))?;
    }
    for unit in old_units.iter().chain(&present(&paths, &[OLD_SLICE])) {
        remove(unit, "install")?;
    }
    systemd.reload().map_err(systemd_failed("install"))?;
    // The daemon systemd runs stops; the socket starts the new binary on the next call.
    systemd
        .stop(&[SERVICE])
        .map_err(systemd_failed("install"))?;
    {
        // No CLI starts a daemon of its own between the old daemon going and the socket
        // listening: they queue on the start lock, then find the socket.
        paths.create_runtime()?;
        let _start_lock = client::take_start_lock(&paths).map_err(Failure::precondition)?;
        stop_cli_daemon(&paths, "install")?;
        paths.link_old_socket().map_err(|e| {
            Failure::precondition(format!(
                "cannot link the old socket's path to {}: {e}; check XDG_RUNTIME_DIR, then run gantry install again",
                paths.socket().display()
            ))
        })?;
        systemd
            .enable_now(SOCKET)
            .map_err(systemd_failed("install"))?;
    }
    let socket = paths.socket();
    Ok(Done::new(
        format!(
            "{} gantry at {}; {SOCKET} listens on {}",
            if upgraded { "upgraded" } else { "installed" },
            binary.display(),
            socket.display()
        ),
        json!({
            "binary": binary.to_string_lossy(),
            "upgraded": upgraded,
            "units": UNITS.map(|unit| paths.units.join(unit).to_string_lossy().into_owned()),
            "slices": SLICES.map(|(slice, _)| paths.units.join(slice).to_string_lossy().into_owned()),
            "socket": socket.to_string_lossy(),
        }),
    ))
}

/// Moves the folders with no daemon running and none starting: the callers that would start one
/// queue on the start lock, which moves with the runtime folder.
fn move_folders(paths: &Paths, moves: &[rename::Move]) -> Result<(), Failure> {
    paths.create_runtime()?;
    let _start_lock = client::take_start_lock(paths).map_err(Failure::precondition)?;
    stop_cli_daemon(paths, "install")?;
    // Something may have started since the first look, before the daemon stopped.
    rename::refuse_running(paths)?;
    moves.iter().try_for_each(rename::Move::run)
}

/// Those of `units` that systemd's unit dir has.
fn present(paths: &Paths, units: &[&str]) -> Vec<PathBuf> {
    units
        .iter()
        .map(|unit| paths.units.join(unit))
        .filter(|unit| fs::symlink_metadata(unit).is_ok())
        .collect()
}

pub fn uninstall() -> Result<Done, Failure> {
    let paths = Paths::from_env()?;
    let present = present(&paths, &[SOCKET, SERVICE, SLICES[0].0]);
    if !present.is_empty() {
        let systemd = Systemctl;
        systemd.stop(&UNITS).map_err(systemd_failed("uninstall"))?;
        systemd
            .disable(SOCKET)
            .map_err(systemd_failed("uninstall"))?;
        for unit in &present {
            remove(unit, "uninstall")?;
        }
        systemd.reload().map_err(systemd_failed("uninstall"))?;
    }
    stop_cli_daemon(&paths, "uninstall")?;
    let binary = paths.bin.join(COMMAND);
    remove(&binary, "uninstall")?;
    remove(&paths.bin.join(OLD_COMMAND), "uninstall")?;
    Ok(Done::new(
        format!(
            "uninstalled gantry: removed {} and its units; left {} alone",
            binary.display(),
            paths.state.display()
        ),
        json!({
            "binary": binary.to_string_lossy(),
            "units": present.iter().map(|unit| unit.to_string_lossy()).collect::<Vec<_>>(),
            "state": paths.state.to_string_lossy(),
        }),
    ))
}

/// Removes a file or link; one that isn't there is already removed.
fn remove(path: &Path, command: &str) -> Result<(), Failure> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(Failure::precondition(format!(
            "cannot remove {}: {e}; remove it, then run gantry {command} again",
            path.display()
        ))),
        _ => Ok(()),
    }
}

/// Stops a daemon a CLI started outside systemd: it holds the daemon lock and a socket of its
/// own, so the daemon the socket unit starts could not run beside it.
fn stop_cli_daemon(paths: &Paths, command: &str) -> Result<(), Failure> {
    let lock_path = paths.daemon_lock();
    let again = format!("then run gantry {command} again");
    let cannot_lock = |e: &dyn std::fmt::Display| {
        Failure::precondition(format!(
            "cannot lock {}: {e}; check XDG_RUNTIME_DIR, {again}",
            lock_path.display()
        ))
    };
    let lock = match File::options().write(true).open(&lock_path) {
        Ok(lock) => lock,
        // No lock file: no daemon has run in this session.
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(cannot_lock(&e)),
    };
    match lock.try_lock() {
        Ok(()) => return Ok(()),
        Err(TryLockError::WouldBlock) => {}
        Err(TryLockError::Error(e)) => return Err(cannot_lock(&e)),
    }
    let raw = fs::read_to_string(paths.daemon_pid())
        .ok()
        .and_then(|text| text.trim().parse::<i32>().ok());
    let Some((raw, pid)) = raw.and_then(|raw| Some((raw, Pid::from_raw(raw)?))) else {
        return Err(Failure::precondition(format!(
            "a daemon holds {} but {} names no pid; stop it, {again}",
            lock_path.display(),
            paths.daemon_pid().display()
        )));
    };
    kill_process(pid, Signal::TERM).map_err(|e| {
        Failure::precondition(format!(
            "cannot stop the daemon (pid {raw}): {e}; stop it, {again}"
        ))
    })?;
    match client::within(STOP_TIMEOUT, move || lock.lock()) {
        Some(Ok(())) => {}
        Some(Err(e)) => return Err(cannot_lock(&e)),
        None => {
            return Err(Failure::precondition(format!(
                "the daemon (pid {raw}) did not stop within {}s; kill it, {again}",
                STOP_TIMEOUT.as_secs()
            )));
        }
    }
    // Its socket stays behind, refusing calls, and systemd's takes the path. A socket that
    // takes a call is systemd's, which started the daemon just stopped: it stays.
    if UnixStream::connect(paths.socket()).is_ok() {
        return Ok(());
    }
    match fs::remove_file(paths.socket()) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(Failure::precondition(format!(
            "cannot remove the old daemon's socket {}: {e}; remove it, {again}",
            paths.socket().display()
        ))),
        _ => Ok(()),
    }
}

/// A systemd failure, as one line that says to fix it and run `command` again.
fn systemd_failed(command: &str) -> impl Fn(SystemdError) -> Failure + '_ {
    move |e| Failure::precondition(format!("{e}; fix it and run gantry {command} again"))
}

/// This binary, which install copies into place. Refuses the installed one.
fn built_binary(paths: &Paths) -> Result<PathBuf, Failure> {
    let exe = env::current_exe().map_err(|e| {
        Failure::precondition(format!(
            "cannot find this gantry binary: {e}; run gantry install from the build to install"
        ))
    })?;
    if same_file(&exe, &paths.bin.join(COMMAND)) {
        return Err(Failure::precondition(
            "this is the installed gantry, so install would change nothing; run the built binary, \
             e.g. target/release/gantry install from the Gantry checkout"
                .to_owned(),
        ));
    }
    Ok(exe)
}

/// Copies `exe` to `~/.local/bin/gantry` through a rename, so a daemon running the old one keeps
/// running until it is restarted. The old name becomes a link to it, and so does a `devlab` that
/// links to the old name.
fn install_binary(paths: &Paths, exe: &Path) -> Result<PathBuf, Failure> {
    let target = paths.bin.join(COMMAND);
    let partial = paths
        .bin
        .join(format!(".gantry.{}.partial", std::process::id()));
    let put = |name: &str| fs::rename(&partial, paths.bin.join(name));
    let link = |name: &str| symlink(COMMAND, &partial).and_then(|()| put(name));
    let old_devlab = fs::read_link(paths.bin.join("devlab"))
        .is_ok_and(|to| to.file_name() == Some(OLD_COMMAND.as_ref()));
    fs::create_dir_all(&paths.bin)
        .and_then(|()| fs::copy(exe, &partial))
        .and_then(|_| put(COMMAND))
        .and_then(|()| link(OLD_COMMAND))
        .and_then(|()| if old_devlab { link("devlab") } else { Ok(()) })
        .map_err(|e| {
            let _ = fs::remove_file(&partial);
            Failure::precondition(format!(
                "cannot install {}: {e}; check that {} is writable",
                target.display(),
                paths.bin.display()
            ))
        })?;
    Ok(target)
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Writes [`SLICES`] into `unit_dir`, each through a rename, so systemd never reads half of one.
fn write_slices(unit_dir: &Path) -> Result<(), Failure> {
    for (slice, text) in SLICES {
        let path = unit_dir.join(slice);
        let partial = unit_dir.join(format!(".{slice}.{}.partial", std::process::id()));
        fs::create_dir_all(unit_dir)
            .and_then(|()| fs::write(&partial, text))
            .and_then(|()| fs::rename(&partial, &path))
            .map_err(|e| {
                let _ = fs::remove_file(&partial);
                Failure::precondition(format!(
                    "cannot write {}: {e}; check that {} is writable",
                    path.display(),
                    unit_dir.display()
                ))
            })?;
    }
    Ok(())
}

/// Checks that each unit is already in `unit_dir`, as `dots link` puts them.
fn units_in_place(unit_dir: &Path) -> Result<(), Failure> {
    match UNITS
        .into_iter()
        .find(|unit| !unit_dir.join(unit).is_file())
    {
        None => Ok(()),
        Some(unit) => Err(Failure::precondition(format!(
            "no {unit} in {}; pass --units with the dir holding DotFiles' gantry units, or run dots link",
            unit_dir.display()
        ))),
    }
}

/// Links each unit in `from` into `unit_dir` with a relative symlink, as stow would.
fn link_units(from: &Path, unit_dir: &Path) -> Result<(), Failure> {
    let cannot = |what: &Path, e: io::Error| {
        Failure::precondition(format!(
            "cannot link {}: {e}; check that {} is writable",
            what.display(),
            unit_dir.display()
        ))
    };
    fs::create_dir_all(unit_dir).map_err(|e| cannot(unit_dir, e))?;
    let unit_dir_real = fs::canonicalize(unit_dir).map_err(|e| cannot(unit_dir, e))?;
    for unit in UNITS {
        let source = fs::canonicalize(from.join(unit)).map_err(|e| {
            Failure::precondition(format!(
                "no {unit} in {}: {e}; pass --units the dir holding DotFiles' gantry units",
                from.display()
            ))
        })?;
        let link = unit_dir.join(unit);
        let target = relative(&unit_dir_real, &source);
        if fs::read_link(&link).is_ok_and(|existing| existing == target) {
            continue;
        }
        let partial = unit_dir.join(format!(".{unit}.{}.partial", std::process::id()));
        symlink(&target, &partial)
            .and_then(|()| fs::rename(&partial, &link))
            .map_err(|e| {
                let _ = fs::remove_file(&partial);
                cannot(&link, e)
            })?;
    }
    Ok(())
}

/// The path from the directory `from` to `to`, both absolute and free of `..`.
fn relative(from: &Path, to: &Path) -> PathBuf {
    let from: Vec<Component> = from.components().collect();
    let to: Vec<Component> = to.components().collect();
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let up = std::iter::repeat_n(Component::ParentDir, from.len() - common);
    up.chain(to[common..].iter().copied()).collect()
}
