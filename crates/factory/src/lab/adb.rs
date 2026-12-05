//! The adb a lease's command finds first on its PATH (#180): the factory binary, invoked as
//! `adb`. A call for a device tells the daemon the lease uses the device until this process
//! (adb, once handed over) exits, so a command that talks to its device keeps it; a call for a
//! device a waiter took from the lease is refused with devlab's exit 76 and why. Else, and
//! whenever the daemon can't answer, it runs the real adb, the next one on the PATH, as its
//! child: signals sent to stop it go on to adb, and it ends as adb ended (#201).
//! An adb the command runs by its full path doesn't pass here, but reaches the adb server through
//! its lease's adb proxy in the daemon (#187), which refuses it a taken device as this does.

use std::ffi::OsString;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{ExitCode, ExitStatus};

use factory_adapters::adb::{Adb, AdbCli};
use factory_core::exit::Exit;

use super::cli::note;
use super::host;
use super::wire::{ADB, ADB_PORT, AdbParams, AdbPort, AdbPortParams};
use crate::output::Failure;

/// The directory, under the runtime dir, whose `adb` is this binary.
const SHIM_DIR: &str = "lab-bin";

/// The real adb server's port, beside `ANDROID_ADB_SERVER_PORT` at a lease's adb proxy in a
/// lease's command: a daemon started from the command talks to the real server, not to a proxy
/// that went with the daemon before it.
pub const SERVER_PORT: &str = "DEVLAB_ADB_SERVER_PORT";

/// Exit code of a shell for a command it can't find.
const NOT_FOUND: u8 = 127;

/// adb's commands that talk to the adb server alone, using no device.
const HOST_ONLY: [&str; 13] = [
    "devices",
    "start-server",
    "kill-server",
    "reconnect",
    "version",
    "help",
    "connect",
    "disconnect",
    "pair",
    "mdns",
    "keygen",
    "track-devices",
    "host-features",
];

/// Runs as `adb` with `args` (the arguments after the program name).
pub fn main(args: &[OsString]) -> ExitCode {
    if let Some(why) = taken(args) {
        note(&why);
        return ExitCode::from(Exit::DeviceLost.code());
    }
    let failed = match AdbCli.hand_over(args) {
        Ok(status) => return ended(status),
        Err(failed) => failed,
    };
    if failed.kind() == std::io::ErrorKind::NotFound {
        eprintln!(
            "adb: no adb on PATH besides devlab's: install Android platform-tools and put their adb on PATH"
        );
    } else {
        eprintln!("adb: cannot run the real adb: {failed}; check the adb on PATH");
    }
    ExitCode::from(NOT_FOUND)
}

/// Ends as adb ended: with its exit code, or by the signal that ended it, so the command sees
/// what it would of adb itself.
fn ended(status: ExitStatus) -> ExitCode {
    if let Some(code) = status.code() {
        return ExitCode::from(u8::try_from(code & 0xff).unwrap_or(1));
    }
    let Some(signal) = status.signal() else {
        return ExitCode::FAILURE;
    };
    let _ = signal_hook::low_level::emulate_default_handler(signal);
    // A signal whose default leaves this process running: as a shell reports it.
    ExitCode::from(u8::try_from((128 + signal) & 0xff).unwrap_or(1))
}

/// Why the device this call is for is no longer the lease's, as the daemon says; none outside
/// a lease, for a call that uses no device, or when the daemon can't say.
fn taken(args: &[OsString]) -> Option<String> {
    let words: Vec<String> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let (named, command) = target(&words);
    if command.is_some_and(|c| HOST_ONLY.contains(&c)) {
        return None;
    }
    let lease: i64 = std::env::var("DEVLAB_LEASE").ok()?.parse().ok()?;
    let serial = named.or_else(|| std::env::var("ANDROID_SERIAL").ok())?;
    let me = host::proc(i64::from(std::process::id()))?;
    let paths = crate::paths::Paths::from_env().ok()?;
    let params = AdbParams {
        lease,
        serial,
        pid: me.pid,
        start: me.start,
    };
    crate::client::call::<_, Option<String>>(&paths, ADB, &params)
        .ok()
        .flatten()
}

/// The serial `-s <serial>` names and the command, as adb reads its global options before it.
fn target(words: &[String]) -> (Option<String>, Option<&str>) {
    let mut serial = None;
    let mut words = words.iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "-s" => serial = words.next().cloned(),
            "-t" | "-H" | "-P" | "-L" => {
                words.next();
            }
            w if w.starts_with('-') => {}
            command => return (serial, Some(command)),
        }
    }
    (serial, None)
}

/// `env` for a command run in a lease that holds a device: the directory whose `adb` is this
/// binary first on its PATH, and `ANDROID_ADB_SERVER_PORT` at the lease's adb proxy (#187), so an
/// adb run by its full path passes the lab too. As it was when the lease holds none, and without
/// the directory when it can't be made (the command then reaches the real adb, but still through
/// the proxy). Fails when the daemon can't give the proxy: the command's adb would reach devices
/// the lab no longer gives it.
pub fn on_path(mut env: Vec<(String, String)>) -> Result<Vec<(String, String)>, Failure> {
    if !env.iter().any(|(k, _)| k == "ANDROID_SERIAL") {
        return Ok(env);
    }
    let proxy = proxy(&env)?;
    env.push(("ANDROID_ADB_SERVER_PORT".to_owned(), proxy.port.to_string()));
    // What a daemon this command starts forwards to, should the daemon go away meanwhile.
    env.push((SERVER_PORT.to_owned(), proxy.server.to_string()));
    let Some(dir) = shim_dir() else {
        return Ok(env);
    };
    let rest = std::env::var("PATH").unwrap_or_default();
    let path = if rest.is_empty() {
        dir.display().to_string()
    } else {
        format!("{}:{rest}", dir.display())
    };
    env.push(("PATH".to_owned(), path));
    Ok(env)
}

/// The adb proxy of the lease `env` names, as the daemon starts it. Fails when the daemon can't
/// give it, or the lease ended meanwhile.
fn proxy(env: &[(String, String)]) -> Result<AdbPort, Failure> {
    let lease = env
        .iter()
        .find(|(k, _)| k == "DEVLAB_LEASE")
        .and_then(|(_, v)| v.parse::<i64>().ok())
        .ok_or_else(|| {
            Failure::precondition("no DEVLAB_LEASE in the lease's env; report it as a factory bug")
        })?;
    let paths = crate::paths::Paths::from_env()?;
    let proxy =
        crate::client::call::<_, Option<AdbPort>>(&paths, ADB_PORT, &AdbPortParams { lease })
            .map_err(|f| {
                Failure::new(
                    f.exit,
                    format!("no adb proxy for lease {lease}: {}", f.message),
                )
            })?;
    proxy.ok_or_else(|| {
        Failure::new(
            Exit::NoLease,
            format!("lease {lease} ended before its command ran; run devlab acquire"),
        )
    })
}

/// The runtime dir's `lab-bin`, its `adb` a link to this binary: made, or pointed at this
/// binary again, when it isn't.
fn shim_dir() -> Option<PathBuf> {
    let dir = crate::paths::runtime_dir()?.join(SHIM_DIR);
    let me = std::env::current_exe().ok()?;
    let link = dir.join("adb");
    if std::fs::read_link(&link).ok().as_deref() == Some(me.as_path()) {
        return Some(dir);
    }
    std::fs::create_dir_all(&dir).ok()?;
    // A link made aside and renamed over the old one: a command starting now finds one or the
    // other, never none.
    let aside = dir.join(format!(".adb.{}", std::process::id()));
    let _ = std::fs::remove_file(&aside);
    std::os::unix::fs::symlink(&me, &aside).ok()?;
    std::fs::rename(&aside, &link).ok()?;
    Some(dir)
}
