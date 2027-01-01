//! The command line: what each command takes, and `--help` kept short.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::builder::NonEmptyStringValueParser;
use clap::error::ErrorKind;
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use gantry_core::exit::Exit;
use gantry_core::name::OLD_COMMAND;
use gantry_core::tier::Tier;
use gantry_core::trial::{Clause, Role, Setting, Ticket};

use crate::output::{self, Failure};

/// The coding agents' harness: one daemon does the waiting, polling and bookkeeping.
#[derive(Parser, Debug)]
#[command(name = "gantry", bin_name = "gantry", version = crate::buildinfo::VERSION, disable_help_subcommand = true)]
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
    /// One screen: leases and queue, reviewer quotas, CI and waits
    Status,
    /// Search this session's log for what a compaction dropped: newest hits first, exit 1 for none
    Recall {
        /// A regular expression, matched without regard to case
        #[arg(required_unless_present = "owner", allow_hyphen_values = true)]
        pattern: Option<String>,
        /// A session id, a subagent's id or a log's path; default: the running session's
        #[arg(long, value_name = "ID|PATH")]
        session: Option<String>,
        /// At most this many hits (default 8; with --owner, all)
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
        limit: Option<u32>,
        /// Characters shown on each side of a match
        #[arg(long, value_name = "CHARS", default_value_t = 200)]
        around: usize,
        /// The messages the person typed, whole, oldest first
        #[arg(long)]
        owner: bool,
    },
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
        /// The reviewer skill the prompt carries (default:
        /// ~/.agents/skills/code-review/SKILL.md)
        #[arg(long, value_name = "FILE")]
        skill: Option<PathBuf>,
        /// An escalation's review, which may run rounds 3 and 4 (every ticket gets rounds 1 and 2,
        /// and one light review, <prefix>-r2-light, after the last); logs the prefix's
        /// escalation event as the reviewer starts, unless one is logged already
        #[arg(long)]
        escalation: bool,
        /// A review outside a ticket's rounds, such as a retro's: its label names no -rN round
        #[arg(long, conflicts_with = "escalation")]
        standalone: bool,
        /// A review that tries a reviewer out, left out of every measure of gantry stats: its
        /// label names no -rN round, and it counts toward no cap
        #[arg(long, conflicts_with_all = ["escalation", "standalone", "follow_up"])]
        eval: bool,
        /// The one setting an --eval runs, in place of its tier's chain and with no fallback
        #[arg(long, value_name = "POOL:MODEL:EFFORT")]
        setting: Option<String>,
        /// The follow-up issue a new round 1 reviews, when its work was reviewed under a prefix
        /// that used its cap: #12, 12, owner/repo#12 or an issue URL
        #[arg(long, value_name = "ISSUE")]
        follow_up: Option<String>,
    },
    /// Trials on real tickets: the model and effort a ticket runs on
    Trial {
        #[command(subcommand)]
        command: TrialCommand,
    },
    /// Answer a Claude Code hook: its JSON on stdin, its hook protocol on stdout
    Hook {
        #[command(subcommand)]
        command: HookCommand,
    },
    /// The harness quotas: whether a session may dispatch on Claude or a review on Codex (exit 0, or 75 naming the reset), and the usage-window history
    Quota {
        #[command(subcommand)]
        command: QuotaCommand,
    },
    /// The cockpit feed: one line of each section's chip; --json, the v4 document the CockPit tablet shows
    Cockpit,
    /// Measure the agent harness: sessions, reviews, the ledger, commits and CI, in the metrics store
    Stats {
        #[command(subcommand)]
        command: StatsCommand,
    },
    /// Check the setup agents run on: hooks, skills, docs, daemon, repos, disk; exit 10 when a check fails
    Doctor,
    /// Run the daemon's prune of working state, finished worktrees and branches now
    Prune {
        /// Remove nothing: say what a pass would remove, and list it in a file
        #[arg(long)]
        dry_run: bool,
    },
    /// Run the daemon; other commands start it when it isn't running
    Daemon,
    /// Install or upgrade gantry in ~/.local/bin and its systemd units, and start the socket
    Install {
        /// Link the units from here (DotFiles' gantry/.config/systemd/user); else they are in place
        #[arg(long, value_name = "DIR")]
        units: Option<PathBuf>,
    },
    /// Stop the daemon and remove the binary and units install put in place; state stays
    Uninstall,
    /// Ready this repo: the gantry section of CLAUDE.md and AGENTS.md, its wiki, a devlab.json if asked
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
        /// Declare the phones one owner may hold, in a new devlab.json
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
        devices: Option<u32>,
    },
    /// Ready a worktree before work starts in it
    Worktree {
        #[command(subcommand)]
        command: WorktreeCommand,
    },
    /// Reserve this PC's local stack slots; every other lab command is devlab's: devlab help
    #[command(disable_help_flag = true)]
    Lab {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum HookCommand {
    /// Before a tool runs: refuse npm, pkill -f and killall, a leaking commit or push, op where nobody can approve it, a REPL script that can't run
    PreTool,
    /// When a command would open an approval dialog: refuse it saying how to write it, and log a dialog event
    PermissionRequest,
    /// After a tool ran: a note to the model when its result is over 20k characters
    PostTool,
    /// When a subagent stops: send back a report longer than its template
    SubagentStop,
    /// When a turn ends on an API error: a rate limit holds Claude dispatches until its reset
    StopFailure,
    /// After a compaction (SessionStart): the owner's messages word for word
    AfterCompact,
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
    /// Write a scorecard to DotFiles' gantry-records/scorecards/<name>.md: the last finished ISO week by default; an existing file is kept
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
    /// The CI jobs of the watched repos as the daemon saw them (180 days), in a file, asking GitHub nothing: repo, run, branch, name, runner, queued, started, finished, conclusion; --json for the rows
    Jobs {
        #[command(flatten)]
        window: StatsWindow,
    },
    /// The fixes that replaced a ticket's lines, each a pair with both commits and whether a small model called it the ticket's defect, in a file
    Defects {
        /// Take this pair out for good
        #[arg(long, value_name = "PAIR")]
        reject: Option<String>,
    },
    /// One session log and its subagents' boiled down for a retro, in a file its line names: tokens, prompts, calls, errors, subagents
    Digest {
        /// A session id, an id prefix or a log's path; default: the newest session of the working directory
        session: Option<String>,
        /// Only the subagents: id, description, tokens, calls, errors
        #[arg(long)]
        subagents: bool,
        /// Waits that poll, per agent: long sleeps, gh run view or watch, gh pr checks, gantry wait, empty Polls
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
    /// Only this repo's sessions, reviews, commits, CI runs and PRs
    #[arg(long, value_name = "REPO")]
    pub repo: Option<String>,
}

#[derive(Subcommand, Debug)]
pub enum QuotaCommand {
    /// The Claude plan's 5-hour and weekly windows: dispatch (exit 0) or hold until the holding one resets (exit 75)
    Claude,
    /// The Codex plan's 5-hour and weekly windows: dispatch (exit 0) or hold reviews until the holding one resets, or while the config has Codex off (exit 75)
    Codex,
    /// Every usage-window reading kept (180 days), oldest first; --json for the rows
    History {
        /// Only readings from this moment on: a UTC time (2026-11-20T00:00:00Z), a date (2026-11-20) or an age (6h, 7d)
        #[arg(long, value_name = "TIME")]
        since: Option<String>,
    },
    /// agy's two quotas, Gemini and Claude: the 5-hour and weekly windows of each, or why its usage can't be read
    Agy,
}

#[derive(Subcommand, Debug)]
pub enum WorktreeCommand {
    /// Install a worktree's deps: the repo's [worktree.setup] command, else
    /// bun install --frozen-lockfile when it has a bun.lock (exit 10 naming the log when it fails)
    Setup {
        /// The worktree: its top or any directory in it
        path: PathBuf,
    },
}

#[derive(Subcommand, Debug)]
pub enum TrialCommand {
    /// The model and effort to dispatch a ticket with, logged as one trial-draw event; the same on
    /// each later call, and the tier's default when there is no trial or something fails
    Pick {
        /// The ticket: owner/repo#12, spelled as GitHub does, or its issue URL
        #[arg(value_parser = Ticket::parse)]
        ticket: Ticket,
        /// Who the setting is for: builder (gantry review draws the reviewer's itself)
        #[arg(long, value_parser = builder)]
        role: Role,
        /// The ticket's tier: hard, standard or trivial
        #[arg(long, value_parser = tier)]
        tier: Tier,
        /// Why the ticket stays out of trials: access, money, locking, migration, diagnosis or spec
        #[arg(long, value_name = "NAME", value_parser = clause)]
        clause: Option<Clause>,
    },
    /// What the tickets so far say of each trial's two settings: quality, cost and the verdict, or
    /// how many more tickets it takes. Changes no default
    Report {
        /// Print the experiment log's entry of each trial that has a verdict
        #[arg(long)]
        experiment: bool,
    },
    /// Replay the config's case set on a setting, before it touches real work: exit 0 when it is not
    /// clearly worse than the default, 10 when it is, 75 while a harness is short of quota
    Admit {
        /// harness:model:effort, such as agy:gemini-4-neon-high:high
        #[arg(value_parser = Setting::parse)]
        setting: Setting,
    },
}

#[derive(Subcommand, Debug)]
pub enum WaitCommand {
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
        /// Give up after this long with exit 124: seconds, or 90s, 9m or 1h
        #[arg(long, default_value = "9m", value_parser = wait_duration)]
        timeout: Duration,
    },
    /// Until the review of a label has ended: clean (exit 0), with findings or failed (exit 10)
    Review {
        /// The review's label, as gantry review was given it
        label: String,
        /// Give up after this long with exit 124: seconds, or 90s, 9m or 1h
        #[arg(long, default_value = "9m", value_parser = wait_duration)]
        timeout: Duration,
    },
    /// Until a session may dispatch on the Claude plan again: both windows have room (exit 0)
    Claude {
        /// Give up after this long with exit 124: seconds, or 90s, 9m or 1h
        #[arg(long, default_value = "9m", value_parser = wait_duration)]
        timeout: Duration,
    },
    /// Until a lab lease is held no more: released, its owner exited, or expired (exit 0)
    Lease {
        /// The lease's id, as devlab acquire and status name it
        lease: u32,
        /// Give up after this long with exit 124: seconds, or 90s, 9m or 1h
        #[arg(long, default_value = "9m", value_parser = wait_duration)]
        timeout: Duration,
    },
}

fn builder(word: &str) -> Result<Role, String> {
    match Role::parse(word)? {
        Role::Reviewer => Err("gantry review draws the reviewer itself; name builder".to_owned()),
        role @ Role::Builder => Ok(role),
    }
}

fn tier(word: &str) -> Result<Tier, String> {
    Tier::parse(word).ok_or_else(|| format!("name {}", Tier::NAMED.map(Tier::as_str).join(", ")))
}

fn clause(tag: &str) -> Result<Clause, String> {
    Clause::parse(tag).ok_or_else(|| format!("name {}", Clause::ALL.map(Clause::as_str).join(", ")))
}

fn duration(text: &str) -> Result<Duration, String> {
    gantry_core::duration::parse(text).map_err(|e| e.to_string())
}

/// A wait's `--timeout`, up to ten years: a longer one is more than a deadline can be added to.
/// `gantry review` has its own, shorter limit.
fn wait_duration(text: &str) -> Result<Duration, String> {
    let limit = duration(text)?;
    if limit > Duration::from_secs(10 * 365 * 86400) {
        return Err("it is over ten years, so give at most 87600h".to_owned());
    }
    Ok(limit)
}

pub fn parse(args: Vec<OsString>) -> Result<Cli, clap::Error> {
    let matches = Cli::command()
        .after_help(exit_codes())
        .try_get_matches_from(args)?;
    Cli::from_arg_matches(&matches)
}

/// The hook that `gantry hook <command>` runs, read without building the other commands: one
/// runs on each tool call. None for any other line, options included: [`parse`] reads those.
pub fn hook(args: &[OsString]) -> Option<HookCommand> {
    let [_, group, command] = args else {
        return None;
    };
    if group != "hook" {
        return None;
    }
    let matches = HookCommand::augment_subcommands(clap::Command::new("hook"))
        .try_get_matches_from([group, command])
        .ok()?;
    HookCommand::from_arg_matches(&matches).ok()
}

/// The commands of `gantry`, of its old name and of `devlab`, as `gantry doctor` looks them up.
pub fn trees() -> Vec<gantry_core::doctor::Cli> {
    fn tree(command: &clap::Command) -> gantry_core::doctor::Cli {
        gantry_core::doctor::Cli {
            name: command.get_name().to_owned(),
            commands: command.get_subcommands().map(tree).collect(),
        }
    }
    let lab = |name: &str, commands: &[&str]| gantry_core::doctor::Cli {
        name: name.to_owned(),
        commands: commands
            .iter()
            .map(|command| gantry_core::doctor::Cli {
                name: (*command).to_owned(),
                commands: Vec::new(),
            })
            .collect(),
    };
    let mut gantry = tree(&Cli::command());
    gantry.commands.retain(|command| command.name != "lab");
    gantry
        .commands
        .push(lab("lab", &crate::lab::NATIVE_COMMANDS));
    let alias = gantry_core::doctor::Cli {
        name: OLD_COMMAND.to_owned(),
        ..gantry.clone()
    };
    vec![gantry, alias, lab("devlab", &crate::lab::COMMANDS)]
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
    let rendered = refusal.render().to_string();
    let reason = rendered.lines().next().unwrap_or_default();
    let reason = reason.strip_prefix("error: ").unwrap_or(reason);
    output::finish(
        Err(Failure::usage(format!("{reason}; see gantry --help"))),
        json,
    )
}

fn exit_codes() -> String {
    let codes: Vec<String> = Exit::ALL
        .iter()
        .map(|exit| format!("{} {}", exit.code(), exit.meaning()))
        .collect();
    format!("Exit codes: {}.", codes.join(", "))
}
