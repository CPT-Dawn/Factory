//! `gantry`: the CLI and the daemon of the coding agents' harness (spec #1).

mod agy;
mod buildinfo;
mod ci;
mod claude;
mod cli;
mod client;
mod clock;
mod cockpit;
mod codex;
mod config;
mod daemon;
mod docket;
mod doctor;
mod fleet;
mod github;
mod history;
mod hook;
mod init;
mod install;
mod lab;
mod ledger;
mod log;
mod needs;
mod output;
mod paths;
mod pollers;
mod protocol;
mod prune;
mod quotas;
mod recall;
mod rename;
mod replay;
mod review;
mod reviewer_trial;
mod reviews;
mod router;
mod stats;
// The one fixture that seeds persisted state (CODING_STANDARDS.md, "Seams"), shared with the CLI
// tests.
#[cfg(test)]
#[path = "../tests/cli/support/seed.rs"]
mod seed;
mod status;
mod store;
mod trial;
mod waits;
mod whole;
mod worktree_setup;

use std::ffi::OsString;
use std::path::Path;
use std::process::ExitCode;
use std::sync::{Mutex, MutexGuard, PoisonError};

use cli::{Cli, Command, QuotaCommand, StatsCommand, TrialCommand, WaitCommand, WorktreeCommand};
use output::{Done, Failure};

/// Locks `mutex`, whether or not a thread that held it panicked.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().collect();
    // The multicall: every lab command is devlab's; `gantry lab` keeps two under the output
    // contract.
    let name = args.first().and_then(|arg| Path::new(arg).file_name());
    if name.is_some_and(|name| name == "devlab") {
        return lab::main(args.get(1..).unwrap_or_default());
    }
    // The adb on the PATH of a lease's command (#180).
    if name.is_some_and(|name| name == "adb") {
        return lab::adb::main(args.get(1..).unwrap_or_default());
    }
    if args.get(1).is_some_and(|arg| arg == "lab") {
        return lab::native(args.get(2..).unwrap_or_default(), false);
    }
    if let Some(command) = cli::hook(&args) {
        return hook::run(&command, false);
    }
    let json = args.iter().skip(1).any(|arg| arg == "--json");
    match cli::parse(args) {
        Ok(Cli {
            command: Command::Hook { command },
            json,
        }) => hook::run(&command, json),
        Ok(cli::Cli {
            command: Command::Lab { args },
            json,
        }) => lab::native(
            &args.into_iter().map(OsString::from).collect::<Vec<_>>(),
            json,
        ),
        Ok(cli) => run(cli.command, cli.json),
        Err(refusal) => cli::refuse(refusal, json),
    }
}

fn run(command: Command, json: bool) -> ExitCode {
    let outcome: Result<Done, Failure> = match command {
        // The daemon prints its ready line itself, and nothing when it stops.
        Command::Daemon => {
            return daemon::run(json).map_or_else(
                |failure| output::finish(Err(failure), json),
                |()| ExitCode::SUCCESS,
            );
        }
        Command::Log { kind, pairs } => log::run(&kind, &pairs),
        Command::Status => status::run(),
        Command::Doctor => doctor::run(),
        Command::Prune { dry_run } => prune::command(dry_run),
        Command::Quota {
            command: QuotaCommand::Claude,
        } => claude::quota(),
        Command::Quota {
            command: QuotaCommand::Codex,
        } => codex::quota(),
        Command::Quota {
            command: QuotaCommand::History { since },
        } => history::run(since.as_deref(), json),
        Command::Quota {
            command: QuotaCommand::Agy,
        } => agy::quota(json),
        Command::Cockpit => return cockpit::run(json),
        Command::Recall {
            pattern,
            session,
            limit,
            around,
            owner,
        } => recall::run(&recall::Args {
            pattern,
            session,
            limit,
            around,
            owner,
        }),
        Command::Stats {
            command: StatsCommand::Collect { no_gh },
        } => stats::run(!no_gh),
        Command::Stats {
            command: StatsCommand::Report { window },
        } => stats::report::report(&window.into(), json),
        Command::Stats {
            command:
                StatsCommand::Errors {
                    window,
                    class,
                    limit,
                },
        } => stats::report::errors(&stats::report::ErrorsArgs {
            window: window.into(),
            class,
            limit,
        }),
        Command::Stats {
            command: StatsCommand::Sessions { window },
        } => stats::report::sessions(&window.into()),
        Command::Stats {
            command: StatsCommand::Jobs { window },
        } => stats::jobs::run(&window.into(), json),
        Command::Stats {
            command: StatsCommand::Defects { reject },
        } => stats::defects::run(reject.as_deref()),
        Command::Stats {
            command:
                StatsCommand::Digest {
                    session,
                    subagents,
                    polling,
                    grep,
                    from,
                    to,
                    agent,
                },
        } => stats::digest::run(gantry_core::stats::digest::Options {
            arg: session,
            subagents,
            polling,
            grep,
            from,
            to,
            agent,
        }),
        Command::Stats {
            command:
                StatsCommand::Scorecard {
                    week,
                    window,
                    name,
                    force,
                    notify,
                },
        } => stats::report::scorecard(&stats::report::ScorecardArgs {
            week,
            window: window.into(),
            name,
            force,
            notify,
        }),
        Command::Wait {
            command: WaitCommand::Claude { timeout },
        } => claude::wait(timeout),
        Command::Wait {
            command:
                WaitCommand::Ci {
                    pr,
                    branch,
                    timeout,
                },
        } => ci::wait(&ci::target(pr.as_deref(), branch.as_deref()), timeout),
        Command::Wait {
            command: WaitCommand::Review { label, timeout },
        } => reviews::wait(&label, timeout),
        Command::Wait {
            command: WaitCommand::Lease { lease, timeout },
        } => lab::wait_lease(lease, timeout),
        Command::Review {
            base,
            label,
            spec,
            previous,
            timeout,
            tier,
            skill,
            escalation,
            standalone,
            eval,
            setting,
            follow_up,
        } => review::run(&review::Args {
            base,
            label,
            spec,
            previous,
            timeout,
            tier,
            skill,
            escalation,
            standalone,
            eval,
            unlogged: false,
            setting,
            follow_up,
        })
        // review.sh's failures said so, and factory-stats' classifier still matches the text.
        .map_err(|failure| Failure::new(failure.exit, format!("code-review: {}", failure.message))),
        Command::Trial {
            command:
                TrialCommand::Pick {
                    ticket,
                    role,
                    tier,
                    clause,
                },
        } => Ok(trial::pick(&ticket, role, tier, clause)),
        Command::Trial {
            command: TrialCommand::Report { experiment },
        } => stats::trials::run(experiment),
        Command::Trial {
            command: TrialCommand::Admit { setting },
        } => replay::admit(&setting),
        // Answered in `main`: a hook prints its own protocol, not the output contract's line.
        Command::Hook { .. } => unreachable!("main answers hooks before it gets here"),
        Command::Install { units } => install::install(units.as_deref()),
        Command::Uninstall => install::uninstall(),
        Command::Init {
            gate,
            verify,
            stack,
            devices,
        } => std::env::current_dir()
            .map_err(|e| Failure::precondition(format!("no working directory: {e}")))
            .and_then(|dir| {
                init::run(
                    &dir,
                    &init::Args {
                        gate,
                        verify,
                        stack,
                        devices,
                    },
                )
            }),
        Command::Worktree {
            command: WorktreeCommand::Setup { path },
        } => worktree_setup::setup(&path),
        // main hands every `gantry lab` to the lab; this arm is never reached.
        Command::Lab { .. } => Err(Failure::usage("run gantry lab help")),
    };
    output::finish(outcome, json)
}
