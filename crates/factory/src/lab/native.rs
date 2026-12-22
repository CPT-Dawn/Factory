//! `factory lab`: `reserve` and `help` under the output contract (spec #1, "Output contract").
//! Every other lab command is devlab's ([`super::cli`]), and asked for here it names that one.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde_json::json;

use super::cli::HELP;
use super::reserve;
use crate::output::{self, Done, Failure};
use crate::paths::Paths;

/// The commands `factory lab` takes.
pub const COMMANDS: [&str; 2] = ["help", "reserve"];

/// Runs one `factory lab` command; `args` come after `lab`, and `json` is the global flag.
pub fn main(args: &[OsString], json: bool) -> ExitCode {
    let mut args: Vec<String> = args
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let given = args.len();
    args.retain(|arg| arg != "--json");
    let json = args.len() != given || json;
    output::finish(dispatch(&args), json)
}

fn dispatch(argv: &[String]) -> Result<Done, Failure> {
    let (cmd, args) = match argv.split_first() {
        Some((cmd, args)) => (cmd.as_str(), args),
        None => ("help", &[][..]),
    };
    match cmd {
        "help" | "-h" | "--help" => help(
            "help.txt",
            "factory lab: reserve, help; devlab has every lab command; ",
            HELP,
        ),
        "reserve" if args.iter().any(|a| a == "-h" || a == "--help") => {
            help("reserve-help.txt", "factory lab reserve: ", reserve::USAGE)
        }
        "reserve" => reserve::done(args),
        devlabs if super::COMMANDS.contains(&devlabs) => Err(Failure::usage(format!(
            "factory lab has no {devlabs}; use devlab {devlabs}"
        ))),
        other => Err(Failure::usage(format!(
            "unknown command {other}; factory lab help"
        ))),
    }
}

/// `said` and the file `name` that holds the usage `text`; the text itself as JSON.
fn help(name: &str, said: &str, text: &str) -> Result<Done, Failure> {
    let file = save(name, text)?;
    Ok(Done::new(
        format!("{said}usage in {}", shown(&file)),
        json!({ "help": text, "helpFile": path_json(&file) }),
    ))
}

/// Writes `text` to `name` in the lab's runtime directory, over what was there; its path.
fn save(name: &str, text: &str) -> Result<PathBuf, Failure> {
    let path = lab_dir()?.join(name);
    fs::write(&path, text).map_err(|e| unwritable(&path, &e))?;
    Ok(path)
}

/// The lab's runtime directory, made if missing.
fn lab_dir() -> Result<PathBuf, Failure> {
    let paths = Paths::from_env()?;
    paths.create_runtime()?;
    let dir = paths.runtime.join("lab");
    fs::create_dir_all(&dir).map_err(|e| unwritable(&dir, &e))?;
    Ok(dir)
}

/// A report's path as a line says it: as it is, unless it holds a control character (a newline
/// in `XDG_RUNTIME_DIR`, say) or a byte that isn't UTF-8, when it is quoted as bash's `$'...'`
/// so that the line stays one line and still names the file (#63).
fn shown(path: &Path) -> String {
    use std::fmt::Write as _;
    use std::os::unix::ffi::OsStrExt;
    let bytes = path.as_os_str().as_bytes();
    if let Ok(plain) = std::str::from_utf8(bytes)
        && !plain.chars().any(char::is_control)
    {
        return plain.to_owned();
    }
    let mut out = String::from("$'");
    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            match c {
                '\'' => out.push_str("\\'"),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\t' => out.push_str("\\t"),
                c if c.is_ascii_control() => {
                    let _ = write!(out, "\\x{:02x}", u32::from(c));
                }
                c if c.is_control() => {
                    let _ = write!(out, "\\u{:04x}", u32::from(c));
                }
                c => out.push(c),
            }
        }
        for b in chunk.invalid() {
            let _ = write!(out, "\\x{b:02x}");
        }
    }
    out.push('\'');
    out
}

/// A report's path as `--json` gives it: lossy where it isn't UTF-8, never a panic (serde
/// refuses such a path).
fn path_json(path: &Path) -> serde_json::Value {
    serde_json::Value::String(path.to_string_lossy().into_owned())
}

fn unwritable(path: &Path, e: &std::io::Error) -> Failure {
    Failure::precondition(format!(
        "cannot write {}: {e}; check XDG_RUNTIME_DIR",
        shown(path)
    ))
}
