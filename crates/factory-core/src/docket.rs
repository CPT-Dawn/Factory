//! The Docket (CPT-Dawn/CockPit#52, #265): the owner's open issues and PRs across their repos,
//! in counts. What GitHub's issue search found comes in as [`Found`] items, what the leads hold
//! as [`Hold`]s, and the cockpit's [`Docket`] goes out. Archived repos and forks never count, and
//! nothing is named but a repo: no title, author or holder.
//!
//! An issue counts by its triage label: `needs-triage` or none of the five is the owner's to
//! triage, `ready-for-human` theirs to build, `ready-for-agent` the agents' (in progress while a
//! lead holds it, else waiting), `needs-info` parked, and `wontfix` nowhere. A PR that is no
//! draft and that no lead holds is the owner's to review.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::cockpit::{self, Agents, COUNT_MAX, Docket, DocketRepo, Yours};
use crate::lead;
use crate::timestamp::Timestamp;

/// How long the Docket's counts stand before GitHub is searched again.
pub const REFRESH_MS: i64 = 5 * 60_000;
/// The most busy repos the Docket names.
const TOP: usize = 3;
const DAY_MS: i64 = 86_400_000;

/// One issue or PR as GitHub's issue search found it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Found {
    /// `owner/name`.
    pub repo: String,
    pub number: u64,
    /// Whether its repo is archived.
    pub archived: bool,
    /// Whether its repo is a fork.
    pub fork: bool,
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
    /// Its head branch.
    pub head: String,
}

/// What one lead that runs or waits on the owner holds, in its repo (`owner/name`): its spec
/// issue, wherever that is; each PR whose head is its branch or starts with its ticket prefix;
/// and each issue its ticket branches name (`<prefix>t<number>`), in its branches or in the heads
/// of the PRs it holds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hold {
    pub repo: String,
    /// The spec issue, as its repo and number.
    pub spec: Option<(String, u64)>,
    /// The branch it works on.
    pub branch: Option<String>,
    /// What its tickets' branches start with: `factory/<slug>-`.
    pub prefix: String,
    /// Its repo's worktree branches that are its own.
    pub branches: Vec<String>,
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

/// The search for every open issue and PR of `owner`'s repos.
pub fn search_open(owner: &str) -> String {
    format!("user:{owner} is:open archived:false")
}

/// The search for every issue and PR of `owner`'s repos changed since `since`, which takes in
/// each one opened or closed since then.
pub fn search_since(owner: &str, since: i64) -> String {
    let at = Timestamp::from_unix_millis(since.div_euclid(1000) * 1000).to_string();
    let at = at
        .strip_suffix(".000Z")
        .map_or(at.clone(), |whole| format!("{whole}Z"));
    format!("user:{owner} archived:false updated:>={at}")
}

/// The local midnight that began the day of `now`, in a zone `utc_offset` seconds east of UTC.
pub fn local_midnight(now: i64, utc_offset: i32) -> i64 {
    let offset = i64::from(utc_offset) * 1000;
    (now + offset).div_euclid(DAY_MS) * DAY_MS - offset
}

/// The issue a lead's spec ref names, as its repo and number: `#12` or `12` in the lead's
/// `repo`, `owner/name#12`, or an issue's URL on github.com. None for a file or anything else.
pub fn spec_issue(spec: &str, repo: &str) -> Option<(String, u64)> {
    if let Some(number) = lead::spec_number(spec) {
        return Some((repo.to_owned(), number));
    }
    let (other, number) = match spec.strip_prefix("https://github.com/") {
        Some(path) => {
            let mut parts = path.trim_end_matches('/').split('/');
            let (owner, name, kind, number) =
                (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
            if kind != "issues" || parts.next().is_some() {
                return None;
            }
            (format!("{owner}/{name}"), number)
        }
        None => {
            let (other, number) = spec.split_once('#')?;
            (other.to_owned(), number)
        }
    };
    let number = lead::spec_number(number)?;
    cockpit::github_repo(&other).then_some((other, number))
}

/// Where an open issue or PR stands on the Docket; none for one left out (a draft PR, a held
/// one, a wontfix issue).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Triage,
    Build,
    Review,
    Waiting,
    InProgress,
    Parked,
}

impl Kind {
    fn yours(self) -> bool {
        matches!(self, Kind::Triage | Kind::Build | Kind::Review)
    }

    fn agents(self) -> bool {
        matches!(self, Kind::Waiting | Kind::InProgress)
    }
}

/// The issue numbers a lead's ticket branch names: `<prefix>t<number>`.
fn ticket(branch: &str, prefix: &str) -> Option<u64> {
    let digits = branch.strip_prefix(prefix)?.strip_prefix('t')?;
    lead::spec_number(digits)
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// What the leads hold, worked out once for a count.
struct Held<'a> {
    holds: &'a [Hold],
    /// Each issue a lead holds, as its repo and number.
    issues: Vec<(String, u64)>,
}

impl<'a> Held<'a> {
    fn new(holds: &'a [Hold], open: &[Found]) -> Held<'a> {
        let mut issues = Vec::new();
        for hold in holds {
            issues.extend(hold.spec.clone());
            let heads = open
                .iter()
                .filter(|found| same(&found.repo, &hold.repo))
                .filter_map(|found| found.pull.as_ref())
                .map(|pull| pull.head.as_str())
                .filter(|head| Self::holds_head(hold, head));
            let tickets = hold
                .branches
                .iter()
                .map(String::as_str)
                .chain(hold.branch.as_deref())
                .chain(heads)
                .filter_map(|branch| ticket(branch, &hold.prefix));
            issues.extend(tickets.map(|number| (hold.repo.clone(), number)));
        }
        Held { holds, issues }
    }

    fn holds_head(hold: &Hold, head: &str) -> bool {
        hold.branch.as_deref() == Some(head)
            || (!hold.prefix.is_empty() && head.starts_with(&hold.prefix))
    }

    fn pull(&self, repo: &str, head: &str) -> bool {
        self.holds
            .iter()
            .any(|hold| same(&hold.repo, repo) && Self::holds_head(hold, head))
    }

    fn issue(&self, repo: &str, number: u64) -> bool {
        self.issues
            .iter()
            .any(|(held, n)| *n == number && same(held, repo))
    }

    fn kind(&self, found: &Found) -> Option<Kind> {
        if let Some(pull) = &found.pull {
            return (!pull.draft && !self.pull(&found.repo, &pull.head)).then_some(Kind::Review);
        }
        let labelled = |name: &str| found.labels.iter().any(|label| same(label, name));
        if labelled("wontfix") {
            return None;
        }
        Some(if labelled("needs-info") {
            Kind::Parked
        } else if labelled("ready-for-agent") {
            if self.issue(&found.repo, found.number) {
                Kind::InProgress
            } else {
                Kind::Waiting
            }
        } else if labelled("ready-for-human") {
            Kind::Build
        } else {
            Kind::Triage
        })
    }
}

/// A count as the feed sends it: never past [`COUNT_MAX`].
fn capped(n: usize) -> u32 {
    u32::try_from(n).map_or(COUNT_MAX, |n| n.min(COUNT_MAX))
}

/// The Docket from the `open` issues and PRs, those changed `today` (since `midnight`) and what
/// the leads hold.
pub fn count(open: &[Found], today: &[Found], holds: &[Hold], midnight: i64) -> Docket {
    let counted =
        |found: &&Found| !found.archived && !found.fork && cockpit::github_repo(&found.repo);
    let held = Held::new(holds, open);
    let mut kinds: BTreeMap<Kind, usize> = BTreeMap::new();
    // Each repo's Yours and Agents' counts, by its name in lower case, with the name as found.
    let mut repos: BTreeMap<String, (String, usize, usize)> = BTreeMap::new();
    for found in open.iter().filter(counted) {
        let Some(kind) = held.kind(found) else {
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
        let group = match held.kind(found) {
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
            in_progress: of(Kind::InProgress),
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
