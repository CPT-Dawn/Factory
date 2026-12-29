//! `gantry doctor`: what each check of the setup agents run on makes of the facts read for it.
//!
//! [`Facts`] is what the machine said; each entry of [`CHECKS`] turns it into findings, and none
//! is ok. A fact that could not be read is a warning that says so, never an ok. To add a check,
//! add the fact it needs, its function, and one entry to the table.

use std::fmt::Write as _;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::usage::UsageWindow;

mod alias;
mod harness;
mod machine;
mod models;
mod paths;
mod record;
mod repos;

pub use alias::{Callers, OldCalls};
pub use harness::{Cli, Doc, Files, Skill};
pub use machine::{Avd, Avds, Daemon, PrivateList};
pub use models::{Replies, sections};
pub use paths::quoted as quoted_paths;
pub use record::Used;
pub use repos::{Branch, Done, Repo, Run, Worktree};

/// Something read from the machine, or why it can't be.
pub type Read<T> = Result<T, String>;

const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 24 * HOUR_MS;

/// What the checks look at.
pub struct Facts<'a> {
    /// The clock, in milliseconds since the epoch.
    pub now: i64,
    pub files: &'a dyn Files,
    /// The commands of `gantry` and of `devlab`.
    pub clis: Vec<Cli>,
    /// The text of `~/.claude/settings.json`.
    pub settings: Read<String>,
    /// The text of each file of Claude Code's model catalog.
    pub catalog: Read<Vec<String>>,
    /// The Claude models the review chains name, each with the chain that names it.
    pub review_models: Read<Vec<(String, String)>>,
    /// The Claude models the config's trials name, each with the trial that names it.
    pub trial_models: Read<Vec<(String, String)>>,
    /// The global CLAUDE.md.
    pub instructions: Read<Doc>,
    pub agents: Read<Vec<Doc>>,
    pub skills: Read<Vec<Skill>>,
    /// The links in `~/.claude/skills` and `~/.claude/agents` that lead nowhere.
    pub broken_links: Read<Vec<String>>,
    pub daemon: Daemon,
    /// The watched repos.
    pub repos: Read<Vec<Repo>>,
    /// The harness checkout's uncommitted files, each with when it last changed.
    pub harness_changes: Read<Vec<(String, i64)>>,
    /// The watched repos, each with when its CI runs were last read.
    pub ci_read: Read<Vec<(String, Option<i64>)>>,
    /// The push runs on the main of every repo the stats read.
    pub main_runs: Read<Vec<Run>>,
    /// How full the disk that holds the state folder is, in percent.
    pub disk_percent: Read<f64>,
    /// The bytes the state folder takes on the disk.
    pub state_bytes: Read<u64>,
    /// `[doctor] state_gb`: the most it may take.
    pub state_gb: Read<f64>,
    /// The AVDs devlab made.
    pub avds: Read<Avds>,
    /// The Claude plan's weekly window as last read.
    pub weekly: Read<Option<UsageWindow>>,
    /// The text of `gantry-records/EXPERIMENTS.md`.
    pub experiments: Read<String>,
    /// The texts of `gantry-records/experiments/*.md`, the settled ones.
    pub settled: Read<Vec<String>>,
    /// When each `retro-*` scratch folder last changed.
    pub retro_folders: Read<Vec<i64>>,
    /// The sessions of the last 60 days, each with its model.
    pub models_used: Read<Vec<Used>>,
    /// How many `dialog` events the last 24 hours have.
    pub dialogs: Read<usize>,
    /// The older model each session of the last 24 hours fell back to, one entry per session.
    pub fallbacks: Read<Vec<String>>,
    /// The owner's list of private addresses; none without the file, which turns the guard off.
    pub private_list: Read<Option<PrivateList>>,
    /// Whether the hooks can read their part of the config.
    pub hook_config: Read<()>,
    /// What calls the binary by its old name, in the watched repos and beside the binary.
    pub old_callers: Read<Vec<Callers>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Warning,
    Failure,
}

impl Level {
    fn as_str(self) -> &'static str {
        match self {
            Level::Warning => "warning",
            Level::Failure => "failure",
        }
    }
}

/// One thing a check found wrong, and what mends it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub level: Level,
    pub what: String,
    pub fix: String,
}

fn failure(what: impl Into<String>, fix: impl Into<String>) -> Finding {
    Finding {
        level: Level::Failure,
        what: what.into(),
        fix: fix.into(),
    }
}

fn warning(what: impl Into<String>, fix: impl Into<String>) -> Finding {
    Finding {
        level: Level::Warning,
        ..failure(what, fix)
    }
}

/// What a check that can't read a fact says of it.
fn unread(why: &str) -> Finding {
    warning(
        format!("can't tell: {why}"),
        "make it readable, then run `gantry doctor` again",
    )
}

/// What `look` finds in a fact, or that the fact can't be read.
fn read<T>(fact: &Read<T>, look: impl FnOnce(&T) -> Vec<Finding>) -> Vec<Finding> {
    match fact {
        Ok(fact) => look(fact),
        Err(why) => vec![unread(why)],
    }
}

#[allow(clippy::unwrap_used)] // each pattern is a constant, which its check's tests compile
fn pattern(text: &str) -> Regex {
    Regex::new(text).unwrap()
}

struct Check {
    name: &'static str,
    run: fn(&Facts) -> Vec<Finding>,
}

const CHECKS: [Check; 17] = [
    Check {
        name: "hooks",
        run: harness::hooks,
    },
    Check {
        name: "models",
        run: models::named,
    },
    Check {
        name: "skills",
        run: harness::skills,
    },
    Check {
        name: "commands",
        run: harness::commands,
    },
    Check {
        name: "alias",
        run: alias::callers,
    },
    Check {
        name: "paths",
        run: repos::paths,
    },
    Check {
        name: "daemon",
        run: machine::daemon,
    },
    Check {
        name: "repos",
        run: repos::upkeep,
    },
    Check {
        name: "room",
        run: machine::room,
    },
    Check {
        name: "emulators",
        run: machine::emulators,
    },
    Check {
        name: "main",
        run: repos::main,
    },
    Check {
        name: "experiments",
        run: record::experiments,
    },
    Check {
        name: "retro",
        run: record::retro,
    },
    Check {
        name: "baselines",
        run: record::baselines,
    },
    Check {
        name: "dialogs",
        run: record::dialogs,
    },
    Check {
        name: "fallbacks",
        run: record::fallbacks,
    },
    Check {
        name: PRIVATE_CHECK,
        run: machine::private_addresses,
    },
];

/// The check of the private-address guard, whose outcome also says how much the guard holds.
const PRIVATE_CHECK: &str = "private-addresses";

/// What one check found; nothing is ok.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Outcome {
    pub check: &'static str,
    pub findings: Vec<Finding>,
    /// A fact the check reports whether or not it found anything wrong.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl Outcome {
    /// Its worst finding's level; none when it is ok.
    pub fn level(&self) -> Option<Level> {
        self.findings.iter().map(|finding| finding.level).max()
    }
}

/// What every check found, in the table's order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnosis(pub Vec<Outcome>);

/// Runs every check on `facts`.
pub fn diagnose(facts: &Facts) -> Diagnosis {
    let outcome = |check: &Check| Outcome {
        check: check.name,
        findings: (check.run)(facts),
        note: (check.name == PRIVATE_CHECK)
            .then(|| machine::guard(facts))
            .flatten(),
    };
    Diagnosis(CHECKS.iter().map(outcome).collect())
}

impl Diagnosis {
    fn count(&self, level: Option<Level>) -> usize {
        self.0.iter().filter(|o| o.level() == level).count()
    }

    /// The names of the checks that fail.
    pub fn failed(&self) -> Vec<String> {
        self.0
            .iter()
            .filter(|o| o.level() == Some(Level::Failure))
            .map(|o| o.check.to_owned())
            .collect()
    }

    /// How much the private-address guard holds, or that it is off; none when that can't be read.
    pub fn guard(&self) -> Option<&str> {
        self.0.iter().find_map(|outcome| outcome.note.as_deref())
    }

    /// The run's tally, as `gantry status` keeps it.
    pub fn tally(&self, at: i64) -> Tally {
        Tally {
            at,
            ok: self.count(None),
            warnings: self.count(Some(Level::Warning)),
            failures: self.count(Some(Level::Failure)),
        }
    }

    /// The report: each check in turn, with each finding's fix.
    pub fn report(&self, tally: &Tally, when: &str) -> String {
        let mut text = format!("# Gantry doctor, {when}\n\n{}\n", tally.counts());
        for outcome in &self.0 {
            let level = outcome.level().map_or("ok", Level::as_str);
            let _ = write!(text, "\n## {}: {level}\n", outcome.check);
            if let Some(note) = &outcome.note {
                let _ = write!(text, "\nThe {note}.\n");
            }
            for finding in &outcome.findings {
                let _ = write!(
                    text,
                    "\n- {}: {}\n  Fix: {}\n",
                    finding.level.as_str(),
                    finding.what,
                    finding.fix
                );
            }
        }
        text
    }

    /// The object `--json` prints, and the file `gantry status` reads the tally from.
    pub fn json(&self, tally: &Tally, report: &str) -> Value {
        let checks: Vec<Value> = self
            .0
            .iter()
            .map(|o| {
                let level = o.level().map_or("ok", Level::as_str);
                let mut check = json!({"check": o.check, "level": level, "findings": o.findings});
                if let Some(note) = &o.note {
                    check["note"] = json!(note);
                }
                check
            })
            .collect();
        json!({
            "at": tally.at,
            "ok": tally.ok,
            "warnings": tally.warnings,
            "failures": tally.failures,
            "report": report,
            "checks": checks,
        })
    }
}

/// How many checks of a run were ok, warned and failed, and when it ran.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tally {
    /// Milliseconds since the epoch.
    pub at: i64,
    pub ok: usize,
    pub warnings: usize,
    pub failures: usize,
}

impl Tally {
    /// `doctor: 12 ok, 1 warning, 1 failure`.
    pub fn counts(&self) -> String {
        let count = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
        format!(
            "doctor: {} ok, {}, {}",
            self.ok,
            count(self.warnings, "warning"),
            count(self.failures, "failure")
        )
    }
}

/// The local hour from which the daemon's daily run is due.
const DAILY_HOUR: i64 = 9;

/// Whether the daemon's daily run is due at `now`: it is past 09:00 where the clock runs
/// `utc_offset` seconds ahead of UTC, and none has run since then.
pub fn is_due(last: Option<i64>, now: i64, utc_offset: i32) -> bool {
    let local = now + i64::from(utc_offset) * 1000;
    let opens = local.div_euclid(DAY_MS) * DAY_MS + DAILY_HOUR * HOUR_MS;
    local >= opens && last.is_none_or(|last| last < now - (local - opens))
}

/// The checks of `failed` that did not fail in the run before; none when there was no run to
/// compare with.
pub fn newly_failed(before: Option<&[String]>, failed: &[String]) -> Vec<String> {
    let Some(before) = before else {
        return Vec::new();
    };
    let fresh = |check: &&String| !before.contains(check);
    failed.iter().filter(fresh).cloned().collect()
}

/// How long ago `then` was, for a finding: `3 days`, or `5 hours` under two days.
fn age(now: i64, then: i64) -> String {
    let hours = (now - then) / HOUR_MS;
    if hours < 48 {
        format!("{hours} hours")
    } else {
        format!("{} days", hours / 24)
    }
}
