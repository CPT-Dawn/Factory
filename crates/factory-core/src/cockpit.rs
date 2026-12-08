//! The cockpit feed: what `factory cockpit` prints for the owner's glance. The daemon's snapshot
//! comes in; the v3 document (`version`, `generated`, `glance`, `sections`) whose schema the CockPit
//! repo owns (ADR 0005), or the one-line summary, goes out. Sections hold counts and states only:
//! no row names a holder, slot owner or waiter, and only what is not fine gets a row of its own
//! (CI's green repos are a count). The host's memory and load are no section: `factory status`
//! carries them. Nothing here reads a file or asks a tool.

use serde::{Deserialize, Serialize};

pub mod lab;

use crate::fleet::{Ci, PullState, RepoCi, RunnerState};
use crate::status::{self, ClaudeState};
use crate::timestamp::Timestamp;
use crate::usage::{UsageReading, WindowKind, WindowState};

/// The feed's version, as the pinned schema names it.
pub const VERSION: u32 = 3;

/// A share from which a meter's tone is `warn`.
const WARN_AT: u32 = 75;
/// A share from which a meter's tone is `critical`.
const CRITICAL_AT: u32 = 90;

/// What the daemon answers the feed's one request with.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    /// When it was taken, in milliseconds since the epoch.
    pub now: i64,
    pub claude: status::Claude,
    #[serde(default)]
    pub codex: status::Codex,
    pub agy: status::Agy,
    /// The config's mark for holding agy's quota, in percent of either window.
    #[serde(default = "agy_hold_default")]
    pub agy_hold_at: f64,
    pub leads: status::Leads,
    /// The watched repos' CI.
    #[serde(default)]
    pub ci: Ci,
    /// The name prefixes of the self-hosted runners on the VPS; every other self-hosted runner
    /// is the PC's.
    #[serde(default)]
    pub vps_runners: Vec<String>,
    /// The lab as the daemon last checked it.
    #[serde(default)]
    pub lab: lab::Lab,
    /// The Docket as the daemon last read it.
    #[serde(default)]
    pub docket: crate::docket::Reading,
}

impl Snapshot {
    /// The snapshot with the Docket as `reading` has it.
    #[must_use]
    pub fn with_docket(self, reading: crate::docket::Reading) -> Snapshot {
        Snapshot {
            docket: reading,
            ..self
        }
    }
}

fn agy_hold_default() -> f64 {
    crate::quota::AGY_HOLD_AT_PERCENT
}

/// A v3 cockpit document.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Feed {
    pub version: u32,
    /// RFC 3339, in UTC.
    pub generated: String,
    pub glance: Vec<Chip>,
    pub sections: Vec<Section>,
}

/// One chip of the glance, standing for its section.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Chip {
    pub id: String,
    /// One Nerd Font glyph from [`glyph`].
    pub label: String,
    pub text: String,
    pub tone: Tone,
}

/// One section of the feed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Section {
    pub id: String,
    pub title: String,
    /// Why it could not be read, in one of the schema's fixed forms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Since when its rows or counts are the last known ones; only with an error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_since: Option<String>,
    /// CI's repos with a green main, which have no row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub green: Option<u32>,
    /// CI's jobs in counts, with the section's `green`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jobs: Option<Jobs>,
    /// CI's self-hosted runner slots in counts, with the section's `green`; none when no runner
    /// is watched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runners: Option<Runners>,
    /// Every section's rows but the Docket's, which has counts instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<Vec<Row>>,
    /// The Docket's counts, none while it could not be read and has none to show.
    #[serde(default, flatten, skip_serializing_if = "Option::is_none")]
    pub docket: Option<Docket>,
}

impl Section {
    /// Its rows; none for the Docket.
    pub fn rows(&self) -> &[Row] {
        self.rows.as_deref().unwrap_or_default()
    }
}

/// CI's jobs in counts: no job's name, repo or runner.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Jobs {
    pub queued: u32,
    /// When the longest-waiting queued job was queued; only while some wait, and its time is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued_since: Option<String>,
    pub running: u32,
}

/// CI's runner slots in counts: no runner's name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Runners {
    pub busy: u32,
    pub idle: u32,
    /// The slots busy ones are counted against: the expected runners, or the listed ones when more.
    pub total: u32,
}

/// The highest count the feed sends: more is sent as this, so every count fits its place.
pub const COUNT_MAX: u32 = 9999;

/// The owner's open issues and PRs across their repos, in counts only: no title, author or link.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Docket {
    pub yours: Yours,
    pub agents: Agents,
    /// Issues waiting on someone else: needs-info.
    pub parked: u32,
    /// The busiest repos, at most three, busiest first.
    pub repos: Vec<DocketRepo>,
}

/// What waits on the owner, and how much of it opened and closed today.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Yours {
    pub triage: u32,
    pub build: u32,
    pub review: u32,
    pub opened_today: u32,
    pub closed_today: u32,
}

/// What is queued for the agents, and how much of it opened and closed today.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Agents {
    pub waiting: u32,
    pub in_progress: u32,
    pub opened_today: u32,
    pub closed_today: u32,
}

/// One busy repo, as `owner/name`, with its Yours and Agents' counts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocketRepo {
    pub repo: String,
    pub yours: u32,
    pub agents: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Row {
    Meter {
        label: String,
        /// 0 to 1.
        value: f64,
        text: String,
        tone: Tone,
        /// When the share's window resets, RFC 3339.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until: Option<String>,
    },
    Text {
        label: String,
        text: String,
        tone: Tone,
    },
}

/// The schema's five tones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    Ok,
    Busy,
    Warn,
    Critical,
    Muted,
}

/// The Nerd Font Material Design glyph of each section's chip, from the Nerd Fonts cheat sheet.
pub mod glyph {
    /// md-server.
    pub const SYSTEMS: char = '\u{f048b}';
    /// md-account_group.
    pub const LEADS: char = '\u{f0849}';
    /// md-timer_sand.
    pub const QUEUE: char = '\u{f051f}';
    /// md-gauge.
    pub const HARNESSES: char = '\u{f029a}';
    /// md-cellphone.
    pub const LAB: char = '\u{f011c}';
    /// md-source_branch.
    pub const CI: char = '\u{f062c}';
}

/// The sections, in the order the feed gives them: each id with its title and its chip's glyph.
/// The Docket has no chip: a pile of work is never an Alert.
const SECTIONS: [(&str, &str, Option<char>); 7] = [
    ("systems", "Systems", Some(glyph::SYSTEMS)),
    ("leads", "Leads", Some(glyph::LEADS)),
    ("queue", "Queue", Some(glyph::QUEUE)),
    ("harnesses", "Harnesses", Some(glyph::HARNESSES)),
    ("lab", "Lab", Some(glyph::LAB)),
    ("ci", "CI", Some(glyph::CI)),
    ("docket", "Docket", None),
];

/// What one section builder gives: its chip's text and tone, when it has one, its rows (or the
/// Docket's counts), CI's green count, jobs and runners, and why it could not be read.
#[derive(Default)]
struct Part {
    chip: Option<(String, Tone)>,
    rows: Vec<Row>,
    green: Option<usize>,
    jobs: Option<Jobs>,
    runners: Option<Runners>,
    docket: Option<Docket>,
    error: Option<&'static str>,
    stale_since: Option<i64>,
}

pub fn feed(snapshot: &Snapshot) -> Feed {
    assemble(
        snapshot.now,
        [
            systems(snapshot),
            leads(snapshot),
            queue(snapshot),
            harnesses(snapshot),
            lab_part(&snapshot.lab),
            ci(snapshot),
            docket(&snapshot.docket),
        ],
    )
}

/// What `factory cockpit --json` prints when the daemon can't be asked: the Systems section
/// says so, and every other section is unread for it.
pub fn daemon_down(now: i64) -> Feed {
    let systems = Part {
        chip: Some(("daemon down".to_owned(), Tone::Critical)),
        rows: vec![text("daemon", "down", Tone::Critical)],
        ..Part::default()
    };
    let unread = || Part {
        error: Some("daemon down"),
        ..Part::default()
    };
    assemble(
        now,
        [
            systems,
            unread(),
            unread(),
            unread(),
            unread(),
            unread(),
            unread(),
        ],
    )
}

/// `systems all up · leads 2 running · queue empty · harnesses 41% · lab 1/4 · ci all green`:
/// each chip of the glance, by its section's id.
pub fn line(feed: &Feed) -> String {
    feed.glance
        .iter()
        .map(|chip| format!("{} {}", chip.id, chip.text))
        .collect::<Vec<_>>()
        .join(" · ")
}

fn assemble(now: i64, parts: [Part; 7]) -> Feed {
    let mut glance = Vec::new();
    let mut sections = Vec::new();
    for ((id, title, glyph), part) in SECTIONS.into_iter().zip(parts) {
        if let (Some(glyph), Some((text, tone))) = (glyph, part.chip) {
            glance.push(Chip {
                id: id.to_owned(),
                label: glyph.to_string(),
                text,
                tone,
            });
        }
        let error = part.error.map(str::to_owned);
        // A section's rows and counts are stale only while it says why: the schema allows no
        // other. Without a stale_since, a section that says why has none.
        let has_reading = !part.rows.is_empty() || part.green.is_some() || part.docket.is_some();
        let stale_since = part
            .stale_since
            .filter(|_| error.is_some() && has_reading)
            .map(stamp);
        let unread = error.is_some() && stale_since.is_none();
        let is_docket = glyph.is_none();
        sections.push(Section {
            id: id.to_owned(),
            title: title.to_owned(),
            rows: if is_docket {
                None
            } else if unread {
                Some(Vec::new())
            } else {
                Some(part.rows)
            },
            green: part.green.filter(|_| !unread).map(count),
            jobs: part.jobs.filter(|_| !unread),
            runners: part.runners.filter(|_| !unread),
            docket: part.docket.filter(|_| !unread),
            error,
            stale_since,
        });
    }
    Feed {
        version: VERSION,
        generated: stamp(now),
        glance,
        sections,
    }
}

/// A count as the feed sends it: at most [`COUNT_MAX`].
fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(COUNT_MAX).min(COUNT_MAX)
}

fn stamp(millis: i64) -> String {
    Timestamp::from_unix_millis(millis).to_string()
}

fn text(label: &str, text: &str, tone: Tone) -> Row {
    Row::Text {
        label: label.to_owned(),
        text: text.to_owned(),
        tone,
    }
}

/// `used` of `total` as a share from 0 to 1: 0 of nothing.
#[allow(clippy::cast_precision_loss)]
fn share(used: usize, total: usize) -> f64 {
    if total == 0 {
        0.0
    } else {
        (used as f64 / total as f64).clamp(0.0, 1.0)
    }
}

/// The tone of a share in whole percent.
fn share_tone(used: u32) -> Tone {
    if used >= CRITICAL_AT {
        Tone::Critical
    } else if used >= WARN_AT {
        Tone::Warn
    } else {
        Tone::Ok
    }
}

/// A state of one system the factory runs on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Up,
    Down,
    Unknown,
}

/// Whether the self-hosted runners of one host answer: none when the factory expects none
/// there, unknown before GitHub has answered.
fn runners(ci: &Ci, on_host: impl Fn(&str) -> bool, expected: bool) -> Option<State> {
    let listed: Vec<RunnerState> = ci
        .repos
        .iter()
        .flat_map(|repo| &repo.runners)
        .filter(|runner| on_host(&runner.name))
        .map(|runner| runner.state)
        .collect();
    if listed.is_empty() && !expected {
        return None;
    }
    if !ci.answered() {
        return Some(State::Unknown);
    }
    Some(
        if listed.iter().any(|state| *state != RunnerState::Offline) {
            State::Up
        } else {
            State::Down
        },
    )
}

/// Whether GitHub answers the CI watcher: down while every watched repo's latest read failed,
/// unknown before any has answered; none while no repo is watched.
fn github(ci: &Ci) -> Option<State> {
    if ci.repos.is_empty() {
        return None;
    }
    if ci.repos.iter().all(|repo| repo.error.is_some()) {
        return Some(State::Down);
    }
    if !ci.answered() {
        return Some(State::Unknown);
    }
    Some(State::Up)
}

fn known(seen: Option<bool>) -> Option<State> {
    Some(match seen {
        Some(true) => State::Up,
        Some(false) => State::Down,
        None => State::Unknown,
    })
}

/// What the factory runs on: a row for each system down or unknown, none for one that is up,
/// and the stacks while not all are up.
fn systems(snapshot: &Snapshot) -> Part {
    let ci = &snapshot.ci;
    let vps = |name: &str| {
        snapshot
            .vps_runners
            .iter()
            .any(|prefix| !prefix.is_empty() && name.starts_with(prefix.as_str()))
    };
    let states = [
        ("daemon", Some(State::Up)),
        (
            "herdr",
            Some(if snapshot.leads.error.is_some() {
                State::Down
            } else {
                State::Up
            }),
        ),
        ("docker", known(snapshot.lab.docker)),
        ("adb", known(snapshot.lab.adb)),
        (
            "pc runners",
            runners(ci, |name| !vps(name), ci.expected > 0),
        ),
        (
            "vps runners",
            runners(ci, vps, !snapshot.vps_runners.is_empty()),
        ),
        ("github", github(ci)),
    ];
    let mut rows = Vec::new();
    let mut down = 0;
    let mut unknown = 0;
    // Self-hosted runners watched with no CI slice in the machine config: their jobs are booked,
    // but nothing guards or bounds them, so the PC's runners are unknown in the warn tone, unless
    // they are down.
    let unguarded = ci.slice_missing();
    for (label, state) in states {
        match state {
            Some(State::Down) => {
                down += 1;
                rows.push(text(label, "down", Tone::Critical));
            }
            _ if unguarded && label == "pc runners" => {
                unknown += 1;
                rows.push(text(label, "unknown", Tone::Warn));
            }
            Some(State::Unknown) => {
                unknown += 1;
                rows.push(text(label, "unknown", Tone::Muted));
            }
            Some(State::Up) | None => {}
        }
    }
    let lab = &snapshot.lab;
    let (up, total) = (lab.stacks_up(), lab.stacks.len());
    if up < total {
        rows.push(Row::Meter {
            label: "stacks".to_owned(),
            value: share(up, total),
            text: format!("{up}/{total} up"),
            tone: if up > 0 { Tone::Busy } else { Tone::Muted },
            until: None,
        });
    }
    let chip = if down > 0 {
        (format!("{down} down"), Tone::Critical)
    } else if unguarded {
        ("all up".to_owned(), Tone::Warn)
    } else if unknown > 0 {
        ("all up".to_owned(), Tone::Muted)
    } else {
        ("all up".to_owned(), Tone::Ok)
    };
    Part {
        chip: Some(chip),
        rows,
        ..Part::default()
    }
}

/// How many leads run, wait on the owner and sit idle. A lead waiting on CI, a review or
/// another lead runs; one asking or blocked waits on the owner; a finished one is idle until
/// its pane closes, when the daemon drops it; a dead one is no lead.
fn leads(snapshot: &Snapshot) -> Part {
    if snapshot.leads.error.is_some() {
        return Part {
            error: Some("herdr down"),
            ..Part::default()
        };
    }
    let count = |states: &[&str]| {
        snapshot
            .leads
            .leads
            .iter()
            .filter(|lead| states.contains(&lead.state.as_str()))
            .count()
    };
    let running = count(&["working", "waiting"]);
    let owner = count(&["asking", "blocked"]);
    let idle = count(&["finished"]);
    let tone = |n: usize, some: Tone| if n > 0 { some } else { Tone::Muted };
    Part {
        chip: Some((
            format!("{running} running"),
            if owner > 0 {
                Tone::Warn
            } else {
                tone(running, Tone::Busy)
            },
        )),
        rows: vec![
            text("running", &running.to_string(), tone(running, Tone::Busy)),
            text(
                "waiting on owner",
                &owner.to_string(),
                tone(owner, Tone::Warn),
            ),
            text("idle", &idle.to_string(), Tone::Muted),
        ],
        ..Part::default()
    }
}

/// `45s`, `14m`, `2h 5m`, `3d 4h`: an age, in its largest unit and the next.
pub fn age(ms: i64) -> String {
    let secs = ms.max(0) / 1000;
    let units = [(86_400, 'd'), (3_600, 'h'), (60, 'm'), (1, 's')];
    for (i, (size, unit)) in units.iter().enumerate() {
        if secs >= *size {
            let whole = secs / size;
            let mut age = format!("{whole}{unit}");
            if let Some((next, next_unit)) = units.get(i + 1) {
                let rest = (secs % size) / next;
                if rest > 0 {
                    age.push_str(&format!(" {rest}{next_unit}"));
                }
            }
            return age;
        }
    }
    "0s".to_owned()
}

/// How many requests wait for a device or a slot, and how long the oldest has.
fn queue(snapshot: &Snapshot) -> Part {
    let lab = &snapshot.lab;
    if lab.error.is_some() {
        return Part {
            error: Some("read failed"),
            ..Part::default()
        };
    }
    let waiting = lab.queue;
    let tone = if waiting > 0 { Tone::Busy } else { Tone::Muted };
    let mut rows = vec![text("waiting", &waiting.to_string(), tone)];
    if waiting > 0
        && let Some(oldest) = lab.oldest_wait
    {
        rows.push(text("oldest", &age(snapshot.now - oldest), tone));
    }
    Part {
        chip: Some(if waiting > 0 {
            (format!("{waiting} waiting"), Tone::Busy)
        } else {
            ("empty".to_owned(), Tone::Ok)
        }),
        rows,
        ..Part::default()
    }
}

/// A harness's meters, 5-hour first: each window with a share that still stands, its tone
/// critical while the harness is held.
fn meters(name: &str, shares: Vec<(WindowKind, u32, Option<i64>)>, held: bool) -> Vec<Row> {
    let mut shares = shares;
    shares.sort_by_key(|(kind, _, _)| *kind != WindowKind::FiveHour);
    shares
        .into_iter()
        .map(|(kind, used, resets)| Row::Meter {
            label: format!("{name} {}", kind.label()),
            value: (f64::from(used) / 100.0).clamp(0.0, 1.0),
            text: format!("{used}%"),
            tone: if held {
                Tone::Critical
            } else {
                share_tone(used)
            },
            until: resets.map(stamp),
        })
        .collect()
}

fn current(windows: &[UsageReading]) -> Vec<(WindowKind, u32, Option<i64>)> {
    windows
        .iter()
        .filter(|reading| reading.current)
        .map(|reading| (reading.window, reading.used_percent, Some(reading.resets)))
        .collect()
}

/// Each harness's 5-hour and weekly shares, counting down to their resets. A window with no
/// share that stands has no row.
fn harnesses(snapshot: &Snapshot) -> Part {
    let now = snapshot.now;
    let agy: Vec<(WindowKind, u32, Option<i64>)> = snapshot
        .agy
        .groups
        .first()
        .map(|group| {
            group
                .windows
                .iter()
                .filter_map(|window| {
                    let used = window.used_percent(now)?;
                    let resets = match window.state {
                        WindowState::Used { resets, .. } => Some(resets),
                        _ => None,
                    };
                    Some((window.window, used, resets))
                })
                .collect()
        })
        .unwrap_or_default();
    let agy_held = agy
        .iter()
        .any(|(_, used, _)| f64::from(*used) >= snapshot.agy_hold_at);
    let mut rows = meters(
        "claude",
        current(&snapshot.claude.windows),
        snapshot.claude.verdict == ClaudeState::Hold,
    );
    rows.extend(meters(
        "codex",
        current(&snapshot.codex.windows),
        snapshot.codex.verdict == ClaudeState::Hold,
    ));
    rows.extend(meters("agy", agy, agy_held));
    let worst = rows
        .iter()
        .filter_map(|row| match row {
            Row::Meter { text, tone, .. } => {
                Some((text.trim_end_matches('%').parse::<u32>().ok()?, *tone))
            }
            Row::Text { .. } => None,
        })
        .max_by_key(|(used, tone)| (*tone == Tone::Critical, *used));
    Part {
        chip: worst.map(|(used, tone)| (format!("{used}%"), tone)),
        rows,
        ..Part::default()
    }
}

/// `12.5`: MB in GiB, to a tenth.
#[allow(clippy::cast_precision_loss)]
fn gib(mb: i64) -> String {
    let tenths = (mb as f64 / 1024.0 * 10.0).round() / 10.0;
    // No "-0.0": a room a hair below zero shows as 0.
    if tenths == 0.0 {
        "0.0".to_owned()
    } else {
        format!("{tenths:.1}")
    }
}

/// Slots active out of total, phones ready out of plugged in, and what the stacks use. While the
/// USB bus can't be read, the phones are the last ones found, stale since that read.
fn lab_part(lab: &lab::Lab) -> Part {
    if lab.error.is_some() {
        return Part {
            error: Some("read failed"),
            ..Part::default()
        };
    }
    let (active, slots) = (lab.slots_active(), lab.stacks.len());
    let (ready, phones) = (lab.phones_ready(), lab.phones.len());
    let busy = if active > 0 { Tone::Busy } else { Tone::Muted };
    let mut rows = vec![
        Row::Meter {
            label: "slots".to_owned(),
            value: share(active, slots),
            text: format!("{active}/{slots} active"),
            tone: busy,
            until: None,
        },
        text(
            "phones",
            &format!("{ready}/{phones} ready"),
            if phones == 0 {
                Tone::Muted
            } else if ready == phones {
                Tone::Ok
            } else {
                Tone::Warn
            },
        ),
    ];
    if let Some(mb) = lab.stacks_mb {
        rows.push(text(
            "stacks memory",
            &format!("{} GiB", gib(mb.max(0))),
            if mb > 0 { Tone::Busy } else { Tone::Muted },
        ));
    }
    Part {
        chip: Some((format!("{active}/{slots}"), busy)),
        rows,
        error: lab.usb_unread_since.map(|_| "read failed"),
        stale_since: lab.usb_unread_since,
        ..Part::default()
    }
}

/// Whether `repo` is `owner/name` in GitHub's own forms, the only way the feed may name a repo:
/// an owner of 1 to 39 letters, digits and hyphens, and a name of 1 to 100 letters, digits,
/// hyphens, underscores and dots.
pub fn github_repo(repo: &str) -> bool {
    let Some((owner, name)) = repo.split_once('/') else {
        return false;
    };
    (1..=39).contains(&owner.len())
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && (1..=100).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// A row for each watched repo whose main is red, or unknown while its read fails or its head is
/// checked; the green ones only as a count. While GitHub can't be read at all, each repo shows
/// its last known main, stale since the oldest read. A repo that answered with no CI run on main
/// is fine, and shows nothing: no row, no green count, and no say in the chip, which no repo has
/// once none has CI. Nor does one whose name is no GitHub repo's, which the feed can't name.
fn ci(snapshot: &Snapshot) -> Part {
    let ci = &snapshot.ci;
    if ci.error.is_some() {
        return Part {
            error: Some("read failed"),
            ..Part::default()
        };
    }
    let unreachable = github(ci) == Some(State::Down);
    let state = |repo: &RepoCi| match (repo.error.is_none() || unreachable, &repo.main) {
        (true, Some(main)) if main.state == PullState::Passing => ("green", Tone::Ok),
        (true, Some(main)) if main.state == PullState::Failing => ("red", Tone::Critical),
        _ => ("unknown", Tone::Muted),
    };
    let repos: Vec<&RepoCi> = ci
        .repos
        .iter()
        .filter(|repo| !repo.without_ci(unreachable) && github_repo(&repo.repo))
        .collect();
    let rows: Vec<Row> = repos
        .iter()
        .map(|repo| (repo, state(repo)))
        .filter(|(_, (word, _))| *word != "green")
        .map(|(repo, (word, tone))| text(&repo.repo, word, tone))
        .collect();
    let red = repos.iter().filter(|r| state(r).0 == "red").count();
    let green = repos.iter().filter(|r| state(r).0 == "green").count();
    let tally = ci.tally();
    let chip = if repos.is_empty() {
        None
    } else if red > 0 {
        Some((format!("{red} red"), Tone::Critical))
    } else if green == repos.len() {
        Some(("all green".to_owned(), Tone::Ok))
    } else {
        Some(("unknown".to_owned(), Tone::Muted))
    };
    Part {
        chip,
        rows,
        green: Some(green),
        jobs: Some(Jobs {
            queued: count(tally.queued),
            queued_since: tally.oldest.filter(|_| tally.queued > 0).map(stamp),
            running: count(tally.running),
        }),
        runners: (tally.total > 0).then(|| Runners {
            busy: count(tally.busy),
            idle: count(tally.idle),
            total: count(tally.total),
        }),
        error: unreachable.then_some("github unreachable"),
        stale_since: ci.stale_since(),
        ..Part::default()
    }
}

/// The owner's open issues and PRs in counts. While GitHub can't be read, the last good read's
/// counts, stale since that read; before any read, none, and the read failed.
fn docket(reading: &crate::docket::Reading) -> Part {
    match (&reading.error, &reading.docket) {
        (None, Some(docket)) => Part {
            docket: Some(docket.clone()),
            ..Part::default()
        },
        (None, None) => Part {
            error: Some("read failed"),
            ..Part::default()
        },
        (Some(_), last) => Part {
            docket: last.clone(),
            error: Some("github unreachable"),
            stale_since: reading.seen,
            ..Part::default()
        },
    }
}
