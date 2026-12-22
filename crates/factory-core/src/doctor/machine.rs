//! The daemon, and the room its state, the disk and the Claude plan have left.

use super::{Facts, Finding, HOUR_MS, Read, age, failure, read, unread};

/// The daemon and what it does each day and week.
pub struct Daemon {
    /// The version of the daemon that runs; none when none runs.
    pub running: Read<Option<String>>,
    /// The version of the installed binary.
    pub installed: Read<String>,
    /// When its last prune began, in milliseconds since the epoch; none before the first.
    pub last_prune: Read<Option<i64>>,
    /// The last finished week, and whether its scorecard is there.
    pub scorecard: Read<(String, bool)>,
}

/// How old the last prune may be: one runs a day.
const PRUNE_MS: i64 = 48 * HOUR_MS;

const START: &str = "run `systemctl --user restart factory.service`";

pub(super) fn daemon(facts: &Facts) -> Vec<Finding> {
    let daemon = &facts.daemon;
    let mut found = Vec::new();
    match (&daemon.running, &daemon.installed) {
        (Ok(None), _) => found.push(failure("the daemon does not run", START)),
        (Ok(Some(running)), Ok(installed)) if running != installed => found.push(failure(
            format!("the daemon runs {running}, and the installed binary is {installed}"),
            START,
        )),
        (Ok(Some(_)), Ok(_)) => {}
        (Err(why), _) | (_, Err(why)) => found.push(unread(why)),
    }
    found.extend(read(&daemon.last_prune, |last| {
        let what = match last {
            Some(last) if facts.now - last < PRUNE_MS => return Vec::new(),
            Some(last) => format!("the last prune ran {} ago", age(facts.now, *last)),
            None => "no prune has run".to_owned(),
        };
        let fix = "read why in `journalctl --user -u factory.service`";
        vec![failure(what, fix)]
    }));
    found.extend(read(&daemon.scorecard, |(week, written)| {
        if *written {
            return Vec::new();
        }
        vec![failure(
            format!("the scorecard of {week} is missing"),
            format!("run `factory stats scorecard --week {week}`"),
        )]
    }));
    found
}

/// The share of the disk, in percent, from which it counts as full.
const DISK_PERCENT: f64 = 85.0;
/// The share of the Claude plan's weekly window from which it counts as spent.
const WEEKLY_PERCENT: f64 = 90.0;

pub(super) fn room(facts: &Facts) -> Vec<Finding> {
    let mut found = read(&facts.disk_percent, |percent| {
        if *percent < DISK_PERCENT {
            return Vec::new();
        }
        vec![failure(
            format!("the disk is {percent:.0}% full"),
            "free space: `factory prune --dry-run` lists what the state folder can give back",
        )]
    });
    found.extend(read(&facts.state_gb, |most| {
        read(&facts.state_bytes, |bytes| {
            #[allow(clippy::cast_precision_loss)]
            let gb = *bytes as f64 / 1e9;
            if gb < *most {
                return Vec::new();
            }
            vec![failure(
                format!("the state folder holds {gb:.1} GB, over its {most} GB"),
                "run `factory prune`, or raise `[doctor] state_gb`",
            )]
        })
    }));
    found.extend(read(&facts.weekly, |weekly| match weekly {
        None => vec![unread("no reading of the Claude plan's weekly window yet")],
        // A window past its reset starts over.
        Some(window)
            if window.used_percent >= WEEKLY_PERCENT && window.resets.unix_millis() > facts.now =>
        {
            vec![failure(
                format!(
                    "the Claude plan's weekly window is {:.0}% used until {}",
                    window.used_percent, window.resets
                ),
                "leave big runs until it resets",
            )]
        }
        Some(_) => Vec::new(),
    }));
    found
}
