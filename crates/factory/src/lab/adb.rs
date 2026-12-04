//! The adb a lease's command finds first on its PATH (#180): the factory binary, invoked as
//! `adb`. A call for a device tells the daemon the lease uses the device until this process
//! (adb, once handed over) exits, so a command that talks to its device keeps it; a call for a
//! device a waiter took from the lease is refused with devlab's exit 76 and why. Else, and
//! whenever the daemon can't answer, it hands over to the real adb, the next one on the PATH.
//! An adb the command runs by its full path doesn't pass here: the keeper then sees it only by
//! its connection to the adb server.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use factory_adapters::adb::{Adb, AdbCli};
use factory_core::exit::Exit;

use super::cli::note;
use super::host;
use super::wire::{ADB, AdbParams};

/// The directory, under the runtime dir, whose `adb` is this binary.
const SHIM_DIR: &str = "lab-bin";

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
    let failed = AdbCli.hand_over(args);
    if failed.kind() == std::io::ErrorKind::NotFound {
        eprintln!(
            "adb: no adb on PATH besides devlab's: install Android platform-tools and put their adb on PATH"
        );
    } else {
        eprintln!("adb: cannot run the real adb: {failed}; check the adb on PATH");
    }
    ExitCode::from(NOT_FOUND)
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

/// `env` with the directory whose `adb` is this binary first on its PATH, for a command run
/// in a lease that holds a device; as it was when the lease holds none, or when the directory
/// can't be made (the command then reaches the real adb directly).
pub fn on_path(mut env: Vec<(String, String)>) -> Vec<(String, String)> {
    if !env.iter().any(|(k, _)| k == "ANDROID_SERIAL") {
        return env;
    }
    let Some(dir) = shim_dir() else {
        return env;
    };
    let rest = std::env::var("PATH").unwrap_or_default();
    let path = if rest.is_empty() {
        dir.display().to_string()
    } else {
        format!("{}:{rest}", dir.display())
    };
    env.push(("PATH".to_owned(), path));
    env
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
