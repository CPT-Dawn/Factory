//! `devlab job`: one heavy command on memory booked for it (ADR 0009).
//!
//! The daemon keeps the booking for as long as this process runs the command, in a systemd scope that
//! holds every process it starts: the daemon measures the scope, and stops what is left in it once
//! the command ended, or this process or the agent's session did.

use std::path::Path;

use factory_adapters::systemd::Scope;
use factory_core::lab::args::{parse_job, wait_span};
use factory_core::lab::run::End;

use super::cli::note;
use super::context::context;
use super::lease::{ANSWER_GRACE, me, paths};
use super::run::run_here;
use super::wire::{JOB, JOB_END, JobEnd, JobGranted, JobParams, RECEIVED};
use crate::client;
use crate::hook::repo_name;
use crate::output::Failure;

/// Tells a job's command that it runs in one. A job inside it books nothing of its own: the outer
/// one is measured with it, and waiting for memory the outer one holds would never end.
const IN_JOB: &str = "DEVLAB_IN_JOB";

pub fn job(args: &[String]) -> Result<u8, Failure> {
    let ask = parse_job(args).map_err(Failure::usage)?;
    let program = ask.command[0].as_str();
    if std::env::var_os(IN_JOB).is_some() {
        return run_here(program, &ask.command, &[]);
    }
    let ctx = context()?;
    let wait_sec = ask.wait_sec.unwrap_or(ctx.cfg.wait_sec);
    let params = JobParams {
        repo: repo_name(Path::new(&ctx.worktree)),
        worktree: ctx.worktree,
        name: ask.name,
        owner: ctx.owner,
        client: me(),
        wait_sec,
    };
    let paths = paths()?;
    let mut said = false;
    let granted: JobGranted = client::call_queued(
        &paths,
        JOB,
        RECEIVED,
        |_| &params,
        wait_span(wait_sec).checked_add(ANSWER_GRACE),
        |why| {
            if !std::mem::replace(&mut said, true) {
                note(why);
            }
        },
    )?;
    let line = Scope(granted.scope).command(&format!("devlab job {}", params.name), &ask.command);
    let ran = run_here(program, &line, &[(IN_JOB.to_owned(), "1".to_owned())]);
    let code = match &ran {
        Ok(code) => *code,
        Err(failure) => failure.exit.code(),
    };
    // A daemon that never hears it ends the job once this process is gone.
    let end = JobEnd {
        client: params.client,
        outcome: End::Exit(code).outcome(),
    };
    let _ = client::call::<_, ()>(&paths, JOB_END, &end);
    ran
}
