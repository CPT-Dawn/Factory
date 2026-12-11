//! The command line: what each command takes, and `--help` kept short.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::builder::{NonEmptyStringValueParser, PossibleValuesParser};
use clap::error::{ContextKind, ContextValue, ErrorKind};
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use factory_core::exit::Exit;
use factory_core::lead::EFFORTS;

use crate::output::{self, Failure};

/// The agent software factory: one daemon does the waiting, polling and bookkeeping.
#[derive(Parser, Debug)]
#[command(name = "factory", version = crate::buildinfo::VERSION, disable_help_subcommand = true)]
pub struct Cli {
    /// Print one JSON object instead of one line
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Append one event to the ledger
    Log {
        /// Event type: lowercase letters and dashes
        #[arg(value_name = "TYPE")]
        kind: String,
        /// Fields; numbers stay numbers, empty values are dropped
        #[arg(value_name = "KEY=VALUE")]
        pairs: Vec<String>,
    },
    /// Say what the leads in herdr are doing
    Lead {
        #[command(subcommand)]
        command: LeadCommand,
    },
    /// Watch every lead's and subagent's context; compact idle leads over the threshold
    Monitor {
        #[command(subcommand)]
        command: MonitorCommand,
    },
    /// One screen: leases and queue, reviewer quotas, waits, leads and their contexts
    Status,
    /// Block, silent, until something happens
    Wait {
        #[command(subcommand)]
        command: WaitCommand,
    },
    /// Review the commits since BASE on a second vendor's model
    Review {
        /// The fixed point the work started from
        base: String,
        /// Names the report: letters, digits, _ and -; a -rN suffix is the round
        label: String,
        /// The spec: a file, an issue ref (#12, 12, owner/repo#12, an issue URL) or none
        spec: Option<String>,
        /// The previous round's report
        previous: Option<PathBuf>,
        /// How long a reviewer may take before its process group is killed: seconds, or 90s, 9m
        /// or 1h (default: the config's)
        #[arg(long, value_parser = duration)]
        timeout: Option<Duration>,
        /// The ticket's tier, which picks the chain of reviewers: hard, standard or trivial
        /// (a spec review is its own tier, spec; a small or docs-only diff is trivial unless tagged hard)
        #[arg(long, value_name = "TIER")]
        tier: Option<String>,
        /// The reviewer skill the prompt carries (default: the config's, else
        /// ~/.agents/skills/code-review/SKILL.md)
        #[arg(long, value_name = "FILE")]
        skill: Option<PathBuf>,
        /// An escalation's review, which may run rounds 3 and 4 (every ticket gets rounds 1 and 2,
        /// and one light review, <prefix>-r2-light, after the last); logs the prefix's
        /// escalation event as the reviewer starts, unless the lead logged one
        #[arg(long)]
        escalation: bool,
        /// A review outside a ticket's rounds, such as a retro's: its label names no -rN round
        #[arg(long, conflicts_with = "escalation")]
        standalone: bool,
        /// The follow-up issue a new round 1 reviews, when its work was reviewed under a prefix
        /// that used its cap: #12, 12, owner/repo#12 or an issue URL
        #[arg(long, value_name = "ISSUE")]
        follow_up: Option<String>,
    },
    /// Answer a Claude Code hook: its JSON on stdin, its hook protocol on stdout
    Hook {
        #[command(subcommand)]
        command: HookCommand,
    },
    /// The harness quotas: whether a lead may dispatch on Claude or a review on Codex (exit 0, or 75 naming the reset), and the usage-window history
    Quota {
        #[command(subcommand)]
        command: QuotaCommand,
    },
    /// The cockpit feed: one line of each section's chip; --json, the v3 document the CockPit tablet shows
    #[command(alias = "bar")]
    Cockpit,
    /// Measure the agent harness: sessions, reviews, the ledger, commits and CI, in the metrics store
    Stats {
        #[command(subcommand)]
        command: StatsCommand,
    },
    /// Run the daemon; other commands start it when it isn't running
    Daemon,
    /// Install or upgrade factory in ~/.local/bin and its systemd units, and start the socket
    Install {
        /// Link the units from here (DotFiles' factory/.config/systemd/user); else they are in place
        #[arg(long, value_name = "DIR")]
        units: Option<PathBuf>,
    },
    /// Stop the daemon and remove the binary and units install put in place; state stays
    Uninstall,
    /// Ready this repo: the factory section of CLAUDE.md and AGENTS.md, its wiki, a devlab.json if asked
    Init {
        /// The command that says work is done
        #[arg(long, value_name = "CMD", value_parser = NonEmptyStringValueParser::new())]
        gate: Option<String>,
        /// The full verify, run once before a push
        #[arg(long, value_name = "CMD", value_parser = NonEmptyStringValueParser::new())]
        verify: Option<String>,
        /// Declare the repo's Supabase stack, in this directory, in a new devlab.json
        #[arg(long, value_name = "DIR", value_parser = NonEmptyStringValueParser::new())]
        stack: Option<String>,
        /// Declare the devices one owner may hold, in a new devlab.json
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
        devices: Option<u32>,
    },
    /// Ready a worktree before work starts in it
    Worktree {
        #[command(subcommand)]
        command: WorktreeCommand,
    },
    /// Lease this PC's local stack slots, in devlab's words: factory lab help (or run it as devlab)
    #[command(disable_help_flag = true)]
    Lab {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum HookCommand {
    /// Before a tool runs: refuse npm, pkill -f and killall, a leaking commit or push, a REPL script that can't run
    PreTool,
    /// After a tool ran: a note to the model when its result is over 20k characters
    PostTool,
    /// When a subagent stops: send back a report longer than its template
    SubagentStop,
    /// When a turn ends on an API error: a rate limit holds Claude dispatches until its reset
    StopFailure,
    /// The status line's JSON, handed on: records Claude's 5-hour and weekly windows, prints nothing, exits 0
    Statusline,
}

#[derive(Subcommand, Debug)]
pub enum StatsCommand {
    /// Read new session logs, review records, ledger lines, commits and (through gh) CI runs and PRs into the metrics store
    Collect {
        /// Leave GitHub alone: no CI runs or PRs
        #[arg(long)]
        no_gh: bool,
    },
    /// The scorecard for a window against the window before, written to <state>/stats; its line names the file. --json: the measures
    Report {
        #[command(flatten)]
        window: StatsWindow,
    },
    /// Write a scorecard to DotFiles' harness/scorecards/<name>.md: the last finished ISO week by default; an existing file is kept
    Scorecard {
        /// The ISO week, such as 2026-W47
        #[arg(long, value_name = "WEEK", conflicts_with_all = ["since", "until", "repo", "name"])]
        week: Option<String>,
        #[command(flatten)]
        window: StatsWindow,
        /// The file's name for a window (a plain name); default: its first and last day
        #[arg(long)]
        name: Option<String>,
        /// Write over a scorecard already there
        #[arg(long)]
        force: bool,
        /// Post a desktop notification with the headline numbers
        #[arg(long)]
        notify: bool,
    },
    /// Harness failures of the window's sessions, newest first, with their session ids, in a file its line names
    Errors {
        #[command(flatten)]
        window: StatsWindow,
        /// Every error of this class, its noise too (aborted, gh-not-found, ...); default: every failure
        #[arg(long, value_name = "CLASS")]
        class: Option<String>,
        /// At most this many
        #[arg(long, value_name = "N", default_value_t = 30)]
        limit: usize,
    },
    /// The window's sessions with their tokens (alone and with their subagents), calls, failures, interrupts and skills, in a file
    Sessions {
        #[command(flatten)]
        window: StatsWindow,
    },
    /// One session log and its subagents' boiled down for a retro, in a file its line names: tokens, prompts, calls, errors, subagents
    Digest {
        /// A session id, an id prefix or a log's path; default: the newest session of the working directory
        session: Option<String>,
        /// Only the subagents: id, description, tokens, calls, errors
        #[arg(long)]
        subagents: bool,
        /// Waits that poll, per agent: long sleeps, gh run view or watch, gh pr checks, factory wait, empty Polls
        #[arg(long)]
        polling: bool,
        /// The Bash and REPL calls whose command matches this JavaScript regular expression, with their results
        #[arg(long, value_name = "RE", allow_hyphen_values = true)]
        grep: Option<String>,
        /// The transcript from this time (HH:MM or HH:MM:SS, UTC as in the log)
        #[arg(long, value_name = "TIME")]
        from: Option<String>,
        /// The transcript up to this time, HH:MM running through its minute
        #[arg(long, value_name = "TIME")]
        to: Option<String>,
        /// One agent: main, or a subagent's id or id prefix; alone, its whole transcript
        #[arg(long, value_name = "ID")]
        agent: Option<String>,
    },
}

/// The window a stats report measures.
#[derive(clap::Args, Debug)]
pub struct StatsWindow {
    /// Where it starts: an age (7d, 36h), a date (2026-11-01, local midnight), an ISO moment or a DotFiles commit; default: 7 days before its end
    #[arg(long, value_name = "TIME")]
    pub since: Option<String>,
    /// Where it ends, in the same forms; default: now
    #[arg(long, value_name = "TIME")]
    pub until: Option<String>,
    /// Only this repo's sessions, reviews, leads, commits, CI runs and PRs
    #[arg(long, value_name = "REPO")]
    pub repo: Option<String>,
}

#[derive(Subcommand, Debug)]
pub enum QuotaCommand {
    /// The Claude plan's 5-hour and weekly windows: dispatch (exit 0) or hold until the holding one resets (exit 75)
    Claude,
    /// The Codex plan's 5-hour and weekly windows: dispatch (exit 0) or hold reviews until the holding one resets (exit 75)
    Codex,
    /// Every usage-window reading kept (90 days), oldest first; --json for the rows
    History {
        /// Only readings from this moment on: a UTC time (2026-11-20T00:00:00Z), a date (2026-11-20) or an age (6h, 7d)
        #[arg(long, value_name = "TIME")]
        since: Option<String>,
    },
    /// agy's quota groups and their 5-hour and weekly windows, or why its usage can't be read
    Agy,
}

#[derive(Subcommand, Debug)]
pub enum LeadCommand {
    /// Start a lead on a spec in a new herdr workspace, and say where it is
    Spawn {
        /// The lead's slug: lowercase letters, digits and -, at most 27
        slug: String,
        /// The spec the lead works: an issue number (12), #12 quoted, or an issue URL
        spec: String,
        /// The branch the lead's branch is cut from, when it is new
        #[arg(default_value = "main")]
        base: String,
        /// The skill the lead runs: implement-spec works on spec/<n>-<slug>, any other on factory/<slug>
        #[arg(default_value = "implement-spec")]
        skill: String,
        /// The repository to work in (default: the current directory's)
        #[arg(long, value_name = "PATH")]
        repo: Option<PathBuf>,
        /// The model Claude starts with (default: [lead] model)
        #[arg(long, value_name = "MODEL", value_parser = NonEmptyStringValueParser::new())]
        model: Option<String>,
        /// The effort Claude starts with: low, medium, high, xhigh or max (default: [lead] effort)
        #[arg(long, value_name = "EFFORT", value_parser = PossibleValuesParser::new(EFFORTS))]
        effort: Option<String>,
        /// A person is at this lead's pane: its prompt drops "You run unattended"
        #[arg(long)]
        attended: bool,
        /// Spawn the lead though room is short: skips only the room check, and says so in the
        /// line, the JSON and its lead-start
        #[arg(long)]
        force: bool,
    },
    /// One line per lead: working, waiting (on what), blocked, asking, finished or dead
    List,
    /// One lead's line, and its pane's last lines when it is blocked or asking
    Status {
        /// The lead's slug, or lead-<slug>
        lead: String,
    },
    /// Compact a lead as the context steward does: a working lead is asked to pause at its next
    /// natural break, then it is compacted and told to continue; herdr's idle and done both count
    /// as paused
    Compact {
        /// The lead's slug, or lead-<slug>
        lead: String,
        /// Stop waiting after this long with exit 124, the compaction running on: seconds, or
        /// 90s, 9m or 1h
        #[arg(long, default_value = "9m", value_parser = duration)]
        timeout: Duration,
    },
}

#[derive(Subcommand, Debug)]
pub enum WorktreeCommand {
    /// Install a worktree's deps as lead spawn does: the repo's [lead.setup] command, else
    /// bun install --frozen-lockfile when it has a bun.lock (exit 10 naming the log when it fails)
    Setup {
        /// The worktree: its top or any directory in it
        path: PathBuf,
    },
}

#[derive(Subcommand, Debug)]
pub enum MonitorCommand {
    /// Start the context steward in the daemon, watching this herdr pane's session too, as the
    /// chief of staff's; starting it twice changes nothing but that
    Start,
    /// Stop it; a compaction under way still finishes
    Stop,
    /// Whether it runs, and the context of the chief of staff and each lead and subagent it watches
    Status,
}

#[derive(Subcommand, Debug)]
pub enum WaitCommand {
    /// Until the lead finishes (exit 0), blocks, asks or dies (exit 10)
    Lead {
        /// The lead's slug, or lead-<slug>; several with --any
        #[arg(required = true, value_name = "LEAD")]
        leads: Vec<String>,
        /// Until the first of the leads finishes, blocks, asks or dies, with its line
        #[arg(long, conflicts_with = "notify")]
        any: bool,
        /// Give up after this long with exit 124: seconds, or 90s, 9m or 1h [default: 9m,
        /// or 2h with --notify]
        #[arg(long, value_parser = duration)]
        timeout: Option<Duration>,
        /// Return at once; the daemon posts the line into this Claude Code session when the
        /// wait ends (off unless the config switches event delivery on)
        #[arg(long)]
        notify: bool,
    },
    /// Until every check on a PR's head, or main's latest, finished: all passed (exit 0) or
    /// some failed (exit 10)
    Ci {
        /// The PR: its number (from its repo's checkout), URL or branch; `main` is main's latest
        /// head, as --branch main
        #[arg(required_unless_present = "branch", conflicts_with = "branch")]
        pr: Option<String>,
        /// A branch of the repo of this checkout, whose latest head it waits on instead
        #[arg(long)]
        branch: Option<String>,
        /// Give up after this long with exit 124: seconds, or 90s, 9m or 1h [default: 9m,
        /// or 2h with --notify]
        #[arg(long, value_parser = duration)]
        timeout: Option<Duration>,
        /// Return at once; the daemon posts the line into this Claude Code session when the
        /// wait ends (off unless the config switches event delivery on)
        #[arg(long)]
        notify: bool,
    },
    /// Until the review of a label has ended: clean (exit 0), with findings or failed (exit 10)
    Review {
        /// The review's label, as factory review was given it
        label: String,
        /// Give up after this long with exit 124: seconds, or 90s, 9m or 1h
        #[arg(long, default_value = "9m", value_parser = duration)]
        timeout: Duration,
    },
    /// Until a lead may dispatch on the Claude plan again: both windows have room (exit 0)
    Claude {
        /// Give up after this long with exit 124: seconds, or 90s, 9m or 1h
        #[arg(long, default_value = "9m", value_parser = duration)]
        timeout: Duration,
    },
    /// Until a lead of the repo would be admitted: room less its learned need stays at or above
    /// the host floor (exit 0)
    Room {
        /// The repo, by the name factory lead spawn gives it (its checkout's folder)
        repo: String,
        /// Give up after this long with exit 124: seconds, or 90s, 9m or 1h
        #[arg(long, default_value = "9m", value_parser = duration)]
        timeout: Duration,
    },
    /// Until a lab lease is held no more: released, its owner exited, or expired (exit 0)
    Lease {
        /// The lease's id, as factory lab acquire and status name it
        lease: u32,
        /// Give up after this long with exit 124: seconds, or 90s, 9m or 1h
        #[arg(long, default_value = "9m", value_parser = duration)]
        timeout: Duration,
    },
}

fn duration(text: &str) -> Result<Duration, String> {
    factory_core::duration::parse(text).map_err(|e| e.to_string())
}

pub fn parse(args: Vec<OsString>) -> Result<Cli, clap::Error> {
    let matches = Cli::command()
        .after_help(exit_codes())
        .try_get_matches_from(args)?;
    Cli::from_arg_matches(&matches)
}

/// Prints help or the version when asked, and otherwise refuses in one line with exit 2.
pub fn refuse(refusal: clap::Error, json: bool) -> ExitCode {
    if matches!(
        refusal.kind(),
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
    ) {
        let _ = refusal.print();
        return ExitCode::SUCCESS;
    }
    if lacks_spec(&refusal) {
        return output::finish(
            Err(Failure::usage(
                "lead spawn needs a spec: pass the issue number (83), not #83 unquoted, which a \
                 shell reads as a comment; see factory --help",
            )),
            json,
        );
    }
    let rendered = refusal.render().to_string();
    let reason = rendered.lines().next().unwrap_or_default();
    let reason = reason.strip_prefix("error: ").unwrap_or(reason);
    output::finish(
        Err(Failure::usage(format!("{reason}; see factory --help"))),
        json,
    )
}

/// Whether `refusal` is `lead spawn` missing its spec, as an unquoted `#83` leaves it: the
/// shell takes the rest of the line for a comment.
fn lacks_spec(refusal: &clap::Error) -> bool {
    refusal.kind() == ErrorKind::MissingRequiredArgument
        && matches!(
            refusal.get(ContextKind::InvalidArg),
            Some(ContextValue::Strings(args)) if args.iter().any(|arg| arg == "<SPEC>")
        )
}

fn exit_codes() -> String {
    let codes: Vec<String> = Exit::ALL
        .iter()
        .map(|exit| format!("{} {}", exit.code(), exit.meaning()))
        .collect();
    format!("Exit codes: {}.", codes.join(", "))
}
