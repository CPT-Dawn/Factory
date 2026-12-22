//! The daemon, and the room its state, the disk and the Claude plan have left.

use super::{DAY_MS, Facts, Finding, HOUR_MS, Read, age, failure, read, unread, warning};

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

/// The AVDs devlab made, and what of them its slots can boot.
#[derive(Clone, Debug)]
pub struct Avds {
    /// The machine config's `maxEmulators`.
    pub max_emulators: u32,
    /// The slots an emulator can be booted at.
    pub slots: Vec<u32>,
    pub made: Vec<Avd>,
}

/// An AVD devlab made.
#[derive(Clone, Debug)]
pub struct Avd {
    pub name: String,
    pub slot: u32,
    /// It is one kept for an API level, beside its slot's own.
    pub of_level: bool,
    /// When it last started or stopped, in milliseconds since the epoch.
    pub used: i64,
    pub bytes: u64,
    /// An emulator runs at its slot now.
    pub running: bool,
    /// The command that deletes it.
    pub delete: String,
}

/// The file the private-address guard reads, as found. It holds no address: none may reach the
/// report.
#[derive(Clone, Debug)]
pub struct PrivateList {
    pub path: String,
    /// How many addresses it holds.
    pub addresses: usize,
    /// The numbers of its lines that are no single address.
    pub odd_lines: Vec<usize>,
    /// Its mode, when group or others can read it.
    pub open_mode: Option<u32>,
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

/// How long an AVD kept for an API level may go unused.
const LEVEL_DAYS: i64 = 30;

/// Each AVD no slot boots any more is named, with the command that deletes it: the doctor deletes
/// none. One whose slot runs an emulator now is left for when it has stopped.
pub(super) fn emulators(facts: &Facts) -> Vec<Finding> {
    read(&facts.avds, |avds| {
        avds.made
            .iter()
            .filter(|avd| !avd.running)
            .filter_map(|avd| {
                #[allow(clippy::cast_precision_loss)]
                let gb = avd.bytes as f64 / 1e9;
                let (name, delete) = (&avd.name, &avd.delete);
                if !avds.slots.contains(&avd.slot) {
                    let most = avds.max_emulators;
                    return Some(warning(
                        format!("no slot boots AVD {name} ({gb:.1} GB): maxEmulators is {most}"),
                        format!("delete it with `{delete}`, or raise `maxEmulators`"),
                    ));
                }
                (avd.of_level && facts.now - avd.used > LEVEL_DAYS * DAY_MS).then(|| {
                    warning(
                        format!(
                            "AVD {name} ({gb:.1} GB) was last used {} ago",
                            age(facts.now, avd.used)
                        ),
                        format!(
                            "delete it with `{delete}`; the next `--api` run of it makes it anew"
                        ),
                    )
                })
            })
            .collect()
    })
}

/// The private-address guard: its list is the owner's alone and each line is one address, and no
/// config still holds the old list.
pub(super) fn private_addresses(facts: &Facts) -> Vec<Finding> {
    let mut found = Vec::new();
    if let Err(why) = &facts.hook_config {
        found.push(failure(
            why.clone(),
            "mend the config: the hooks refuse every commit and push until then",
        ));
    }
    found.extend(read(&facts.private_list, |list| {
        let Some(list) = list else {
            return Vec::new();
        };
        let path = &list.path;
        let mut found = Vec::new();
        if let Some(mode) = list.open_mode {
            found.push(warning(
                format!("group or others can read {path} (mode {mode:o})"),
                format!("chmod 600 {path}"),
            ));
        }
        for line in &list.odd_lines {
            found.push(warning(
                format!("line {line} of {path} is not one address, so it may match nothing"),
                "leave one bare address on each line",
            ));
        }
        found
    }));
    found
}

/// What the guard holds, for the doctor's line and report.
pub(super) fn guard(facts: &Facts) -> Option<String> {
    Some(match facts.private_list.as_ref().ok()? {
        None => "private-address guard off".to_owned(),
        Some(list) => {
            let many = if list.addresses == 1 {
                "address"
            } else {
                "addresses"
            };
            format!("private-address guard holds {} {many}", list.addresses)
        }
    })
}
