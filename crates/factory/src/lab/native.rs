//! `factory lab` under its own name: devlab's verbs under the output contract (spec #1,
//! "Output contract"). One line on stdout, naming a file when there is more; nothing while it
//! waits; one JSON object instead with `--json`, which every verb takes; a failure as
//! `factory: …`. `run` and `exec` put their command's output in a file the line names, and
//! exit with its code. Under the `devlab` name the lab keeps devlab's dialect ([`super::cli`]),
//! the command's output its caller's.

use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use factory_core::lab::args::{Opts, parse_opts};
use factory_core::lab::slots::export_lines;
use serde_json::{Map, Value, json};

use super::cli::{self, HELP, Stack};
use super::context::{Ctx, context, release_context};
use super::lease::Target;
use super::wire::{Board, Lease, Released};
use super::{check, lease, reserve, run, status};
use crate::output::{self, Done, Failure};
use crate::paths::Paths;

/// Runs one `factory lab` command; `args` come after `lab`, and `json` is the global flag.
pub fn main(args: &[OsString], json: bool) -> ExitCode {
    let mut args: Vec<String> = args
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let json = strip_json(&mut args) || json;
    match dispatch(&args) {
        Ok(Verb::Done(done)) => output::finish(Ok(done), json),
        Ok(Verb::Ran(done, code)) => {
            output::print(&done, json);
            ExitCode::from(code)
        }
        Err(failure) => output::finish(Err(failure), json),
    }
}

enum Verb {
    /// What the verb shows under the output contract.
    Done(Done),
    /// What `run` or `exec` shows, and its command's exit code, which it exits with.
    Ran(Done, u8),
}

/// Takes every `--json` before a `--` out of `args`; whether there was one.
fn strip_json(args: &mut Vec<String>) -> bool {
    let end = args.iter().position(|a| a == "--").unwrap_or(args.len());
    let before = args.len();
    let mut at = 0;
    args.retain(|arg| {
        at += 1;
        at > end || arg != "--json"
    });
    args.len() != before
}

fn dispatch(argv: &[String]) -> Result<Verb, Failure> {
    let (cmd, args) = match argv.split_first() {
        Some((cmd, args)) => (cmd.as_str(), args),
        None => ("help", &[][..]),
    };
    let done = match cmd {
        "help" | "-h" | "--help" => {
            let file = save("help.txt", HELP)?;
            Done::new(
                format!(
                    "factory lab: acquire, run, exec, env, release, stack, status, check, gc, reserve, prep, watch; usage in {}",
                    shown(&file)
                ),
                json!({ "help": HELP, "helpFile": path_json(&file) }),
            )
        }
        "status" => status_done(&status::board()?)?,
        "acquire" | "run" => {
            let (mut opts, rest, flags) = parse_opts(args).map_err(Failure::usage)?;
            let keep = cli::keep_flag(cmd, &flags)?;
            let ctx = context()?;
            if opts.wait_sec.is_none() {
                opts.wait_sec = Some(ctx.cfg.wait_sec);
            }
            if cmd == "run" {
                if rest.is_empty() {
                    return Err(Failure::usage("factory lab run [opts] -- <cmd...>"));
                }
                return run_done(&ctx, &opts, keep, rest);
            }
            let mut warnings = Vec::new();
            let granted = lease::acquire(&ctx, &opts, &mut |_| {}, &mut |warning| {
                warnings.push(warning.to_owned());
            })?;
            lease_done(&ctx, &granted, &warnings)?
        }
        "exec" => {
            let ctx = context()?;
            let rest = match args.split_first() {
                Some((dashes, rest)) if dashes == "--" => rest,
                _ => args,
            };
            if rest.is_empty() {
                return Err(Failure::usage("factory lab exec -- <cmd...>"));
            }
            let held = lease::exec_lease(&ctx, rest)?;
            let done = ran(&ctx, &held, rest);
            lease::exec_ended();
            return done;
        }
        "env" => {
            let ctx = context()?;
            lease_done(&ctx, &lease::live(&ctx)?, &[])?
        }
        "release" => {
            let (target, stop_stack) = cli::release_args(args)?;
            let (released, stop_failed) = cli::release(&release_context()?, stop_stack, target)?;
            if let Some(failed) = stop_failed {
                let said = cli::release_lines(&released, target)?.join("; ");
                return Err(Failure::new(
                    failed.exit,
                    format!("{}; the lease was still released: {said}", failed.message),
                ));
            }
            release_done(&released, target)?
        }
        "stack" => {
            let mut warnings = Vec::new();
            let done = cli::stack(
                &context()?,
                args.first().map_or("status", String::as_str),
                &mut |warning| warnings.push(warning.to_owned()),
            )?;
            stack_done(&done, &warnings)
        }
        "reserve" if args.iter().any(|a| a == "-h" || a == "--help") => {
            let file = save("reserve-help.txt", reserve::USAGE)?;
            Done::new(
                format!("factory lab reserve: usage in {}", shown(&file)),
                json!({ "help": reserve::USAGE, "helpFile": path_json(&file) }),
            )
        }
        "reserve" => reserve::done(args)?,
        "gc" => {
            let freed = lease::gc()?;
            match freed.as_slice() {
                [] => Done::new("no lease of an exited owner", json!({ "released": freed })),
                [one] => Done::new(format!("released {one}"), json!({ "released": freed })),
                many => {
                    let lines: String = many.iter().map(|f| format!("released {f}\n")).collect();
                    let file = save("gc.txt", &lines)?;
                    let mut done = Done::new(
                        format!(
                            "released {} leases of exited owners; list in {}",
                            many.len(),
                            shown(&file)
                        ),
                        json!({ "released": freed, "releasedFile": path_json(&file) }),
                    );
                    // The path is the point of the line: never cut it.
                    done.whole = true;
                    done
                }
            }
        }
        "check" => {
            let phones = check::phones(args)?;
            return Ok(Verb::Ran(check_done(&phones)?, check::code(&phones)));
        }
        "prep" => prep_done(&cli::prep(&context()?, args)?)?,
        "watch" => Done::new(cli::WATCH, json!({ "watcher": "daemon" })),
        other => {
            return Err(Failure::usage(format!(
                "unknown command {other}; factory lab help"
            )));
        }
    };
    Ok(Verb::Done(done))
}

/// devlab's line for one phone; for more, how many are ready, the file holding the line of each;
/// every phone as JSON. The exit says whether all are ready.
fn check_done(phones: &[check::PhoneCheck]) -> Result<Done, Failure> {
    let mut json = check::to_json(phones);
    let line = match check::lines(phones).as_slice() {
        [one] => one.clone(),
        many => {
            let file = save("check.txt", &(many.join("\n") + "\n"))?;
            json["checkFile"] = path_json(&file);
            let ready = phones.iter().filter(|p| p.ready()).count();
            format!(
                "{ready} of {} phones ready; each in {}",
                phones.len(),
                shown(&file)
            )
        }
    };
    Ok(Done::new(line, json))
}

/// `FAKEPHONE01: ready` for one device; for more, how many and how many warned, the file
/// holding devlab's line for each; every device and its warning as JSON.
fn prep_done(prepped: &[(String, Option<&str>)]) -> Result<Done, Failure> {
    let lines: Vec<String> = prepped
        .iter()
        .map(|(serial, warning)| format!("{serial}: {}", warning.unwrap_or("ready")))
        .collect();
    let mut json = json!({
        "devices": prepped
            .iter()
            .map(|(serial, warning)| json!({ "serial": serial, "warning": warning }))
            .collect::<Vec<_>>(),
    });
    let line = match lines.as_slice() {
        [] => "no ready device to prep".to_owned(),
        [one] => one.clone(),
        many => {
            let file = save("prep.txt", &(many.join("\n") + "\n"))?;
            let warned = prepped.iter().filter(|(_, w)| w.is_some()).count();
            json["prepFile"] = path_json(&file);
            format!(
                "prepped {} devices, {warned} with a warning; list in {}",
                many.len(),
                shown(&file)
            )
        }
    };
    Ok(Done::new(line, json))
}

/// `2 leases, 1 waiting; status in <file>`, the file holding devlab's status screen; the board
/// as JSON.
fn status_done(board: &Board) -> Result<Done, Failure> {
    let file = save("status.txt", &(status::screen(board)? + "\n"))?;
    let leases = board.leases.len();
    let line = format!(
        "{leases} lease{}, {} waiting; status in {}",
        if leases == 1 { "" } else { "s" },
        board.waiters.len(),
        shown(&file)
    );
    let mut json = serde_json::to_value(board).unwrap_or(Value::Null);
    if let Value::Object(fields) = &mut json {
        fields.insert("statusFile".to_owned(), path_json(&file));
    }
    Ok(Done::new(line, json))
}

/// `lease 3, slot 0 (stack …, up); env in <file>`, the file holding the lease's export lines
/// (after a comment for each warning); the lease, its env and the file as JSON.
fn lease_done(ctx: &Ctx, lease: &Lease, warnings: &[String]) -> Result<Done, Failure> {
    let project = ctx.project.as_ref();
    let env = lease::lease_env(lease, project)?;
    let comments: String = warnings
        .iter()
        .map(|w| format!("# warning: {w}\n"))
        .collect();
    let file = save(
        &format!("lease-{}.env", lease.id),
        &format!("{comments}{}\n", export_lines(&env)),
    )?;
    let warned = match warnings.len() {
        0 => String::new(),
        1 => ", 1 warning".to_owned(),
        n => format!(", {n} warnings"),
    };
    let line = format!(
        "{}{warned}; env in {}",
        lease::summary(lease, project, None)?,
        shown(&file)
    );
    let vars: Map<String, Value> = env.into_iter().map(|(k, v)| (k, json!(v))).collect();
    Ok(Done::new(
        line,
        json!({ "lease": lease, "env": vars, "envFile": path_json(&file), "warnings": warnings }),
    ))
}

/// Runs `argv` in the lease, its output in `<runtime>/lab/lease-N.out`: the line
/// `sh exited 3 in lease 1; output in <file>`, and the command's code to exit with.
fn ran(ctx: &Ctx, lease: &Lease, argv: &[String]) -> Result<Verb, Failure> {
    let file = output_file(lease)?;
    let code = run::exec_in(ctx, lease, argv, Some(&file))?;
    Ok(ran_done(argv, code, Some(lease.id), Some(&file)))
}

/// `factory lab run`: devlab's run, followed by the daemon as one, its output in a file.
fn run_done(ctx: &Ctx, opts: &Opts, keep: bool, argv: &[String]) -> Result<Verb, Failure> {
    let ran = run::run_to(ctx, opts, keep, argv, &run::Out::File(&output_file))?;
    Ok(ran_done(argv, ran.code, ran.lease, ran.output.as_deref()))
}

/// The file a lease's command's output goes to.
fn output_file(lease: &Lease) -> Result<PathBuf, Failure> {
    save(&format!("lease-{}.out", lease.id), "")
}

/// What a run or exec shows: its command's code, and the lease and output file it had; a run
/// stopped before it was granted one had neither.
fn ran_done(argv: &[String], code: u8, lease: Option<i64>, file: Option<&Path>) -> Verb {
    let program = argv.first().map_or("", String::as_str);
    let line = match (lease, file) {
        (Some(id), Some(file)) => format!(
            "{program} exited {code} in lease {id}; output in {}",
            shown(file)
        ),
        _ => format!("{program} exited {code} before it had a lease"),
    };
    let json = json!({ "lease": lease, "exit": code, "outputFile": file.map(path_json) });
    Verb::Ran(Done::new(line, json), code)
}

/// What `stack` did in one line, its warnings after it.
fn stack_done(done: &Stack, warnings: &[String]) -> Done {
    let (id, slot, state) = match done {
        Stack::Up { id, slot, .. } => (id, slot, "up"),
        Stack::Down { id, slot } => (id, slot, "down"),
        Stack::State { id, slot, up } => (id, slot, if *up { "up" } else { "down" }),
    };
    let line = match done {
        Stack::Up { how, .. } => format!("stack {id} {} on slot {slot}", how.word()),
        Stack::Down { .. } => format!("stack {id} on slot {slot} stopped"),
        Stack::State { .. } => format!("stack {id} on slot {slot} is {state}"),
    };
    let warned: String = warnings.iter().map(|w| format!("; warning: {w}")).collect();
    Done::new(
        format!("{line}{warned}"),
        json!({ "stack": id, "slot": slot, "state": state, "warnings": warnings }),
    )
}

/// What a release says in one line: what it ended and what the caller still holds, or when that
/// would run long a count and a file with a line for each lease.
fn release_done(released: &Released, target: Target) -> Result<Done, Failure> {
    let lines = cli::release_lines(released, target)?;
    let json = json!({ "released": released.dropped, "stillHeld": released.still_held });
    let ended = lines.len() - released.still_held.len();
    let mut line = lines[..ended].join("; ");
    if !released.still_held.is_empty() {
        let ids: Vec<String> = released
            .still_held
            .iter()
            .map(|l| format!("lease {}", l.id))
            .collect();
        line = format!("{line}; still held: {}", ids.join(", "));
    }
    if line.chars().count() > 150 {
        let dropped = released.dropped.len();
        let said = if dropped == 0 {
            lines[0].clone()
        } else {
            format!(
                "released {dropped} lease{}",
                if dropped == 1 { "" } else { "s" }
            )
        };
        let held = released.still_held.len();
        let mut short = said;
        if held > 0 {
            short.push_str(&format!("; {held} still held"));
        }
        let file = save_new("release", &(lines.join("\n") + "\n"))?;
        line = format!("{short}, list in {}", shown(&file));
        let mut json = json;
        json["releasedFile"] = path_json(&file);
        let mut done = Done::new(line, json);
        // The path is the point of the line: never cut it.
        done.whole = true;
        return Ok(done);
    }
    Ok(Done::new(line, json))
}

/// Writes `text` to a file of its own, `<stem>-<pid>-<n>.txt` in the lab's runtime directory, made
/// with exclusive creation so no other report is ever overwritten; its path.
fn save_new(stem: &str, text: &str) -> Result<PathBuf, Failure> {
    let dir = lab_dir()?;
    for n in 0u32.. {
        let path = dir.join(format!("{stem}-{}-{n}.txt", std::process::id()));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                return file
                    .write_all(text.as_bytes())
                    .map(|()| path.clone())
                    .map_err(|e| unwritable(&path, &e));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(unwritable(&path, &e)),
        }
    }
    unreachable!("a free report name below u32::MAX")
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
