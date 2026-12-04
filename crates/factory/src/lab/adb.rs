//! The adb a lease's command finds first on its PATH (#180): the factory binary, invoked as
//! `adb`. It tells the daemon the lease used the device the call is for, so a command that
//! talks to its device keeps it, and refuses a call for a device a waiter took from the lease
//! with devlab's exit 76 and why. Else, and whenever the daemon can't answer, it becomes the
//! real adb, the next one on the PATH.

use std::ffi::OsString;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use factory_core::exit::Exit;

use super::cli::note;
use super::wire::{ADB, AdbParams};

/// The directory, under the runtime dir, whose `adb` is this binary.
const SHIM_DIR: &str = "lab-bin";

/// Exit code of a shell for a command it can't find.
const NOT_FOUND: u8 = 127;

/// Runs as `adb` with `args` (the arguments after the program name).
pub fn main(args: &[OsString]) -> ExitCode {
    if let Some(why) = taken(args) {
        note(&why);
        return ExitCode::from(Exit::DeviceLost.code());
    }
    let Some(real) = real_adb() else {
        eprintln!("adb: not found on PATH");
        return ExitCode::from(NOT_FOUND);
    };
    let failed = Command::new(&real).arg0("adb").args(args).exec();
    eprintln!("adb: cannot run {}: {failed}", real.display());
    ExitCode::from(NOT_FOUND)
}

/// Why the device this call is for is no longer the lease's, as the daemon says; none outside
/// a lease, for no device, or when the daemon can't say.
fn taken(args: &[OsString]) -> Option<String> {
    let lease: i64 = std::env::var("DEVLAB_LEASE").ok()?.parse().ok()?;
    let serial = target(args).or_else(|| std::env::var("ANDROID_SERIAL").ok())?;
    let paths = crate::paths::Paths::from_env().ok()?;
    crate::client::call::<_, Option<String>>(&paths, ADB, &AdbParams { lease, serial })
        .ok()
        .flatten()
}

/// The serial `-s <serial>` names, as adb reads its global options before the command.
fn target(args: &[OsString]) -> Option<String> {
    let args: Vec<String> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let mut words = args.iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "-s" => return words.next().cloned(),
            "-t" | "-H" | "-P" | "-L" => {
                words.next();
            }
            w if w.starts_with('-') => {}
            _ => return None,
        }
    }
    None
}

/// The first `adb` on the PATH that isn't this binary.
fn real_adb() -> Option<PathBuf> {
    let me = std::env::current_exe()
        .ok()
        .and_then(|p| p.canonicalize().ok());
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join("adb"))
        .filter(|candidate| is_executable(candidate))
        .find(|candidate| candidate.canonicalize().ok() != me)
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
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
