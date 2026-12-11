//! `factory`: the CLI and the daemon of the agent software factory (spec #1).

mod admission;
mod agy;
mod buildinfo;
mod ci;
mod ci_meter;
mod claude;
mod cli;
mod client;
mod clock;
mod close;
mod cockpit;
mod codex;
mod config;
mod daemon;
mod docket;
mod fleet;
mod history;
mod hook;
mod init;
mod install;
mod lab;
mod lead;
mod leads;
mod ledger;
mod log;
mod monitor;
mod needs;
mod notifier;
mod notify;
mod output;
mod paths;
mod pollers;
mod protocol;
mod prune;
mod quotas;
mod review;
mod reviews;
mod router;
mod stats;
// The one fixture that seeds persisted state (CODING_STANDARDS.md, "Seams"), shared with the CLI
// tests.
#[cfg(test)]
#[path = "../tests/cli/support/seed.rs"]
mod seed;
mod sessions;
mod spawn;
mod status;
mod steward;
mod store;
mod whole;
mod worktree_setup;

use std::ffi::OsString;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use cli::{
    Cli, Command, LeadCommand, MonitorCommand, QuotaCommand, StatsCommand, WaitCommand,
    WorktreeCommand,
};
use output::{Done, Failure};

/// How long a `factory wait` blocks without `--timeout`.
const WAIT_TIMEOUT: Duration = Duration::from_secs(9 * 60);

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().collect();
    // The multicall: as `devlab` the lab speaks devlab's dialect; as `factory lab` it keeps
    // the output contract.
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
        Command::Lead {
            command:
                LeadCommand::Spawn {
                    slug,
                    spec,
                    base,
                    skill,
                    repo,
                    model,
                    effort,
                    attended,
                    force,
                },
        } => lead::spawn(&lead::SpawnArgs {
            slug,
            spec,
            base,
            skill,
            repo,
            model,
            effort,
            attended,
            force,
        })
        // lead.sh's failures said so, and factory-stats' classifier still matches the text.
        .map_err(|failure| Failure::new(failure.exit, format!("lead.sh: {}", failure.message))),
        Command::Lead {
            command: LeadCommand::List,
        } => lead::list(),
        Command::Lead {
            command: LeadCommand::Status { lead },
        } => lead::status(&lead),
        Command::Lead {
            command: LeadCommand::Compact { lead, timeout },
        } => lead::compact(&lead, timeout),
        Command::Status => status::run(),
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
        } => stats::digest::run(factory_core::stats::digest::Options {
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
        Command::Monitor { command } => match command {
            MonitorCommand::Start => monitor::start(),
            MonitorCommand::Stop => monitor::stop(),
            MonitorCommand::Status => monitor::status(),
        },
        Command::Wait {
            command:
                WaitCommand::Lead {
                    leads,
                    any,
                    timeout,
                    notify,
                },
        } => match (leads.as_slice(), any) {
            (_, true) => lead::wait_any(&leads, timeout.unwrap_or(WAIT_TIMEOUT)),
            ([lead], false) if notify => lead::notify(lead, timeout.unwrap_or(notify::TIMEOUT)),
            ([lead], false) => lead::wait(lead, timeout.unwrap_or(WAIT_TIMEOUT)),
            _ => Err(output::Failure::usage(
                "factory wait lead takes one lead; wait on several with --any",
            )),
        },
        Command::Wait {
            command:
                WaitCommand::Ci {
                    pr,
                    branch,
                    timeout,
                    notify,
                },
        } => {
            let target = ci::target(pr.as_deref(), branch.as_deref());
            if notify {
                ci::notify(&target, timeout.unwrap_or(notify::TIMEOUT))
            } else {
                ci::wait(&target, timeout.unwrap_or(WAIT_TIMEOUT))
            }
        }
        Command::Wait {
            command: WaitCommand::Review { label, timeout },
        } => reviews::wait(&label, timeout),
        Command::Wait {
            command: WaitCommand::Lease { lease, timeout },
        } => lab::wait_lease(lease, timeout),
        Command::Wait {
            command: WaitCommand::Room { repo, timeout },
        } => lead::wait_room(&repo, timeout),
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
            follow_up,
        })
        // review.sh's failures said so, and factory-stats' classifier still matches the text.
        .map_err(|failure| Failure::new(failure.exit, format!("code-review: {}", failure.message))),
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
        // main hands every `factory lab` to the lab; this arm is never reached.
        Command::Lab { .. } => Err(Failure::usage("run factory lab help")),
    };
    output::finish(outcome, json)
}
