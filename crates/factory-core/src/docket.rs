//! The Docket (CPT-Dawn/CockPit#52, #265): the owner's open issues and PRs across their repos,
//! in counts. What GitHub lists comes in as [`Found`] items, and the cockpit's [`Docket`] goes
//! out. Archived repos and forks never count, as
//! the daemon never reads them, and nothing is named but a repo: no title, author or holder.
//!
//! An issue counts by its triage label: `needs-triage` or none of the five is the owner's to
//! triage, `ready-for-human` theirs to build, `ready-for-agent` the agents' (waiting), `needs-info`
//! parked, and `wontfix` nowhere. A PR that is no draft is the owner's to review. Since the lead
//! layer retired (ADR 0008) nothing counts as held: the agents' in-progress count is 0.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::cockpit::{self, Agents, COUNT_MAX, Docket, DocketRepo, Yours};

/// How long the Docket's counts stand before GitHub is searched again.
pub const REFRESH_MS: i64 = 5 * 60_000;
/// The most busy repos the Docket names.
const TOP: usize = 3;
const DAY_MS: i64 = 86_400_000;

/// One issue or PR as GitHub lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Found {
    /// `owner/name`.
    pub repo: String,
    pub number: u64,
    /// A PR's own; none for an issue.
    pub pull: Option<FoundPull>,
    pub labels: Vec<String>,
    /// When it was opened, in milliseconds since the epoch.
    pub created: i64,
    /// When it was closed (or merged); none while it is open.
    pub closed: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundPull {
    pub draft: bool,
}

/// The Docket as the daemon holds it: the counts of the last good read and when that was, and
/// why the latest read failed, if it did.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reading {
    #[serde(default)]
    pub docket: Option<Docket>,
    /// When the last good read was, in milliseconds since the epoch.
    #[serde(default)]
    pub seen: Option<i64>,
    #[serde(default)]
    pub error: Option<String>,
}

/// Whether the Docket is due a read at `now`, its last having been at `last` (none before the
/// first): every [`REFRESH_MS`].
pub fn due(last: Option<i64>, now: i64) -> bool {
    last.is_none_or(|at| now.saturating_sub(at) >= REFRESH_MS)
}

/// The local midnight that began the day of `now`, in a zone `utc_offset` seconds east of UTC.
pub fn local_midnight(now: i64, utc_offset: i32) -> i64 {
    let offset = i64::from(utc_offset) * 1000;
    (now + offset).div_euclid(DAY_MS) * DAY_MS - offset
}

/// Where an open issue or PR stands on the Docket; none for one left out (a draft PR, a wontfix
/// issue).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Triage,
    Build,
    Review,
    Waiting,
    Parked,
}

impl Kind {
    fn of(found: &Found) -> Option<Kind> {
        if let Some(pull) = &found.pull {
            return (!pull.draft).then_some(Kind::Review);
        }
        let labelled = |name: &str| found.labels.iter().any(|label| same(label, name));
        if labelled("wontfix") {
            return None;
        }
        Some(if labelled("needs-info") {
            Kind::Parked
        } else if labelled("ready-for-agent") {
            Kind::Waiting
        } else if labelled("ready-for-human") {
            Kind::Build
        } else {
            Kind::Triage
        })
    }

    fn yours(self) -> bool {
        matches!(self, Kind::Triage | Kind::Build | Kind::Review)
    }

    fn agents(self) -> bool {
        matches!(self, Kind::Waiting)
    }
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// A count as the feed sends it: never past [`COUNT_MAX`].
fn capped(n: usize) -> u32 {
    u32::try_from(n).map_or(COUNT_MAX, |n| n.min(COUNT_MAX))
}

/// The Docket from the `open` issues and PRs, and those changed `today` (since `midnight`).
pub fn count(open: &[Found], today: &[Found], midnight: i64) -> Docket {
    let counted = |found: &&Found| cockpit::github_repo(&found.repo);
    let mut kinds: BTreeMap<Kind, usize> = BTreeMap::new();
    // Each repo's Yours and Agents' counts, by its name in lower case, with the name as found.
    let mut repos: BTreeMap<String, (String, usize, usize)> = BTreeMap::new();
    for found in open.iter().filter(counted) {
        let Some(kind) = Kind::of(found) else {
            continue;
        };
        *kinds.entry(kind).or_default() += 1;
        let repo = repos
            .entry(found.repo.to_ascii_lowercase())
            .or_insert_with(|| (found.repo.clone(), 0, 0));
        if kind.yours() {
            repo.1 += 1;
        } else if kind.agents() {
            repo.2 += 1;
        }
    }
    let mut yours_today = (0, 0);
    let mut agents_today = (0, 0);
    for found in today.iter().filter(counted) {
        let group = match Kind::of(found) {
            Some(kind) if kind.yours() => &mut yours_today,
            Some(kind) if kind.agents() => &mut agents_today,
            _ => continue,
        };
        if found.created >= midnight {
            group.0 += 1;
        }
        if found.closed.is_some_and(|closed| closed >= midnight) {
            group.1 += 1;
        }
    }
    let of = |kind: Kind| capped(kinds.get(&kind).copied().unwrap_or(0));
    let mut busiest: Vec<(String, usize, usize)> = repos
        .into_values()
        .filter(|(_, yours, agents)| yours + agents > 0)
        .collect();
    busiest.sort_by(|a, b| (b.1 + b.2).cmp(&(a.1 + a.2)).then_with(|| a.0.cmp(&b.0)));
    Docket {
        yours: Yours {
            triage: of(Kind::Triage),
            build: of(Kind::Build),
            review: of(Kind::Review),
            opened_today: capped(yours_today.0),
            closed_today: capped(yours_today.1),
        },
        agents: Agents {
            waiting: of(Kind::Waiting),
            in_progress: 0,
            opened_today: capped(agents_today.0),
            closed_today: capped(agents_today.1),
        },
        parked: of(Kind::Parked),
        repos: busiest
            .into_iter()
            .take(TOP)
            .map(|(repo, yours, agents)| DocketRepo {
                repo,
                yours: capped(yours),
                agents: capped(agents),
            })
            .collect(),
    }
}
