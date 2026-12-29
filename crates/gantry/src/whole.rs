//! Files written whole or not at all: each write stages its text in a file of its own beside
//! the target, then renames it into place, so a reader never sees half a file and two writes
//! at once (the daemon's threads, or two processes) never share a staging file.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Replaces `file` with `content`, with the mode a new file gets.
pub fn write(file: &Path, content: &[u8]) -> io::Result<()> {
    write_mode(file, content, 0o666)
}

/// Replaces `file` with `content`, as a file only its owner can read: no mode an old staging
/// file had carries over.
pub fn write_private(file: &Path, content: &[u8]) -> io::Result<()> {
    write_mode(file, content, 0o600)
}

fn write_mode(file: &Path, content: &[u8], mode: u32) -> io::Result<()> {
    let partial = staging(file);
    let written = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&partial)
        .and_then(|mut staged| staged.write_all(content))
        .and_then(|()| fs::rename(&partial, file));
    if written.is_err() {
        let _ = fs::remove_file(&partial);
    }
    written
}

/// A staging file for `file` that no other write shares: this process's id and a count of
/// its writes.
fn staging(file: &Path) -> PathBuf {
    static WRITES: AtomicU64 = AtomicU64::new(0);
    let n = WRITES.fetch_add(1, Ordering::Relaxed);
    let mut name = file.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.{n}.tmp", std::process::id()));
    file.with_file_name(name)
}
