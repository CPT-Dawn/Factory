//! What each ticket came to (spec #378): one row per ticket and role, joined from the ledger's
//! draws, reviews and escalations, the builders' sessions, and the pull requests and CI runs of the
//! ticket's branches.
//!
//! A ticket is its issue. The draw, the builder's brief and most reviews name it. A review that names
//! only a short label (`t1`), which every lead counts anew, belongs to the ticket that lead or that
//! branch had under the label.

use std::collections::{BTreeSet, HashMap};

use serde_json::Value;

use super::prices::Usage;
use crate::review::{Drawn, Place, is_spec, issue_ref, logged_issue};
use crate::trial::{Role, Ticket as Key};

/// How long a ticket that has not landed counts as open after its last sign of work, in seconds.
const QUIET: i64 = 24 * 3600;
/// How far a review's record may start before its event says the run did, in seconds.
const SLACK: i64 = 60;

/// An event of the ledger.
#[derive(Clone, Debug)]
pub struct Logged {
    /// In unix seconds.
    pub ts: i64,
    pub data: Value,
}

impl Logged {
    fn text(&self, key: &str) -> &str {
        self.data[key].as_str().unwrap_or_default()
    }

    fn count(&self, key: &str) -> i64 {
        self.data[key].as_i64().unwrap_or_default()
    }

    fn tier(&self) -> Option<String> {
        self.data["tier"].as_str().map(str::to_owned)
    }
}

/// A builder's session.
#[derive(Clone, Debug)]
pub struct Builder {
    /// The key its brief names.
    pub ticket: String,
    pub lead: String,
    /// `harness:model:effort`.
    pub setting: String,
    pub started: i64,
    pub ended: i64,
    pub usage: Vec<Usage>,
    /// The reports of the reviews it ran.
    pub reviews: Vec<String>,
}

/// The record of a reviewer's run.
#[derive(Clone, Debug)]
pub struct ReviewRun {
    pub repo: String,
    /// The review's label, in a record that names it; one of Claude's is known by its branch.
    pub label: Option<String>,
    pub branch: Option<String>,
    pub started: i64,
    pub usage: Vec<Usage>,
}

/// What GitHub says of a branch.
#[derive(Clone, Debug, Default)]
pub struct Branch {
    /// Whether it has an open pull request.
    pub open: bool,
    /// When its last pull request was merged.
    pub merged: Option<i64>,
    /// How many of its CI runs failed.
    pub ci_failures: i64,
}

/// What the metrics store holds of the tickets, each list oldest first.
#[derive(Clone, Debug, Default)]
pub struct Store {
    /// The `trial-draw` events.
    pub draws: Vec<Logged>,
    /// The `review` events.
    pub reviews: Vec<Logged>,
    /// The `escalation` events.
    pub escalations: Vec<Logged>,
    pub builders: Vec<Builder>,
    pub runs: Vec<ReviewRun>,
    /// By repo and name.
    pub branches: HashMap<(String, String), Branch>,
}

/// Where a ticket stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// A pull request of its branch was merged.
    Landed,
    /// Its pull request is open, or it was worked on in the last [`QUIET`] seconds.
    Open,
    /// Neither: its work stopped short.
    CutOff,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Landed => "landed",
            State::Open => "open",
            State::CutOff => "cut-off",
        }
    }
}

/// A ticket and one role: what was drawn for the role, what ran, what that cost, and what the
/// ticket came to.
#[derive(Clone, Debug)]
pub struct Row {
    /// `owner/repo#12`; `repo#12` when no event names the owner; `repo:t1@<lead>` when none names
    /// the issue.
    pub ticket: String,
    pub repo: String,
    pub role: Role,
    /// The labels its reviews go by, without their rounds.
    pub labels: BTreeSet<String>,
    pub tier: Option<String>,
    pub draw: Option<Drawn>,
    /// The settings that ran, in order, each once.
    pub ran: Vec<String>,
    /// None when a run's tokens are not known.
    pub usage: Option<Vec<Usage>>,
    /// The minutes the role's runs took. None when no run is known.
    pub minutes: Option<f64>,
    /// How many bytes the bundle of round 1 was: the ticket's change, with what it is judged by.
    pub size: Option<i64>,
    /// None before round 1 has a verdict.
    pub blocking: Option<i64>,
    pub fixed: i64,
    /// None when a fix round's event does not say.
    pub disputed: Option<i64>,
    pub rounds: u32,
    pub escalated: bool,
    /// None when no branch is known.
    pub ci_failures: Option<i64>,
    /// How many sessions built it.
    pub builders: usize,
    pub state: State,
    /// The first and the last sign of work on it, its landing included. A ticket known by its reviews
    /// alone starts with the first of them, after its first commits.
    pub started: i64,
    pub ended: i64,
    pub landed: Option<i64>,
}

/// A ticket's review.
struct Review<'a> {
    event: &'a Logged,
    prefix: &'a str,
    round: u32,
}

impl<'a> Review<'a> {
    /// The review `event` tells of; none for a spec's, an eval's or one on its own.
    fn of(event: &'a Logged) -> Option<Review<'a>> {
        let label = event.text("label");
        if is_spec(label) || !event.data["eval"].is_null() {
            return None;
        }
        let (prefix, round) = match Place::of(label) {
            Place::Round { prefix, n } => (prefix, n),
            Place::Light { prefix, after } => (prefix, after),
            Place::Single => return None,
        };
        Some(Review {
            event,
            prefix,
            round,
        })
    }

    fn done(&self) -> bool {
        self.event.text("outcome") == "ok"
    }

    /// The branch it reviewed, unless that is a main one, which is no ticket's.
    fn branch(&self) -> Option<&'a str> {
        Some(self.event.text("branch")).filter(|name| !matches!(*name, "" | "main" | "master"))
    }

    /// The setting that ran.
    fn ran(&self) -> String {
        match self.event.text("ran") {
            "" => ["reviewer", "model", "effort"]
                .map(|key| self.event.text(key))
                .join(":"),
            ran => ran.to_owned(),
        }
    }
}

#[derive(Default)]
struct Ticket<'a> {
    key: String,
    repo: String,
    labels: BTreeSet<String>,
    leads: BTreeSet<&'a str>,
    branches: BTreeSet<(&'a str, &'a str)>,
    draw: Option<&'a Logged>,
    builders: Vec<&'a Builder>,
    reviews: Vec<Review<'a>>,
    escalated: bool,
}

/// The tickets found so far.
#[derive(Default)]
struct Tickets<'a> {
    all: Vec<Ticket<'a>>,
    /// By `repo#12` in lower case: the store knows a repo by its name alone.
    by_issue: HashMap<String, usize>,
    /// By repo and label.
    by_label: HashMap<(String, String), Vec<usize>>,
}

impl<'a> Tickets<'a> {
    /// The ticket of the issue `key` names, `owner/repo#12` or `repo#12`.
    fn of_issue(&mut self, key: &str) -> usize {
        let short = key.rsplit('/').next().unwrap_or(key);
        let at = *self
            .by_issue
            .entry(short.to_ascii_lowercase())
            .or_insert_with(|| {
                self.all.push(Ticket::default());
                self.all.len() - 1
            });
        if !self.all[at].key.contains('/') {
            key.clone_into(&mut self.all[at].key);
        }
        if let Some((repo, number)) = short.split_once('#') {
            if self.all[at].repo.is_empty() {
                repo.clone_into(&mut self.all[at].repo);
            }
            self.label(at, repo, &format!("t{number}"));
        }
        at
    }

    /// Notes that ticket `at` goes by `label` in `repo`.
    fn label(&mut self, at: usize, repo: &str, label: &str) {
        self.all[at].labels.insert(label.to_owned());
        let of = self
            .by_label
            .entry((repo.to_owned(), label.to_owned()))
            .or_default();
        if !of.contains(&at) {
            of.push(at);
        }
    }

    /// The ticket that went by `label` in `repo` under `lead`, else on `branch`.
    fn of_label(&self, repo: &str, label: &str, lead: &str, branch: Option<&str>) -> Option<usize> {
        let of = self.by_label.get(&(repo.to_owned(), label.to_owned()))?;
        let last = |has: &dyn Fn(&Ticket<'_>) -> bool| {
            of.iter().rev().copied().find(|at| has(&self.all[*at]))
        };
        last(&|ticket| ticket.leads.contains(lead)).or_else(|| {
            let branch = (repo, branch?);
            last(&|ticket| ticket.branches.contains(&branch))
        })
    }

    fn review(&mut self, at: usize, review: Review<'a>) {
        let repo = review.event.text("repo");
        self.label(at, repo, review.prefix);
        let ticket = &mut self.all[at];
        ticket.leads.insert(review.event.text("session"));
        ticket.branches.extend(review.branch().map(|b| (repo, b)));
        ticket.reviews.push(review);
    }

    fn of(store: &'a Store) -> Tickets<'a> {
        let mut tickets = Tickets::default();
        for draw in &store.draws {
            if draw.text("role") != Role::Builder.as_str() || draw.text("ticket").is_empty() {
                continue;
            }
            let at = tickets.of_issue(draw.text("ticket"));
            let ticket = &mut tickets.all[at];
            ticket.leads.insert(draw.text("session"));
            ticket.draw.get_or_insert(draw);
        }
        for builder in &store.builders {
            let at = tickets.of_issue(&builder.ticket);
            for report in &builder.reviews {
                let mut path = report.rsplit('/');
                let label = path.next().and_then(|file| file.strip_suffix(".md"));
                let prefix = label.and_then(|label| Place::of(label).prefix());
                if let (Some(prefix), Some(repo)) = (prefix, path.next()) {
                    tickets.label(at, repo, prefix);
                }
            }
            let ticket = &mut tickets.all[at];
            ticket.leads.insert(&builder.lead);
            ticket.builders.push(builder);
        }
        let mut unnamed = Vec::new();
        for review in store.reviews.iter().filter_map(Review::of) {
            match issue(review.event) {
                Some(key) => {
                    let at = tickets.of_issue(&key);
                    tickets.review(at, review);
                }
                None => unnamed.push(review),
            }
        }
        for review in unnamed {
            let (repo, lead) = (review.event.text("repo"), review.event.text("session"));
            let known = tickets.of_label(repo, review.prefix, lead, review.branch());
            let at = known.unwrap_or_else(|| {
                tickets.all.push(Ticket {
                    key: format!("{repo}:{}@{lead}", review.prefix),
                    repo: repo.to_owned(),
                    ..Ticket::default()
                });
                tickets.all.len() - 1
            });
            tickets.review(at, review);
        }
        for event in &store.escalations {
            let label = ["prefix", "ticket"]
                .map(|key| event.text(key))
                .into_iter()
                .find(|label| !label.is_empty())
                .unwrap_or_default();
            let (repo, lead) = (event.text("repo"), event.text("session"));
            if let Some(at) = tickets.of_label(repo, label, lead, None) {
                tickets.all[at].escalated = true;
            }
        }
        tickets
    }
}

/// The issue a review's event names, as `owner/repo#12`, or `repo#12` for a bare number.
fn issue(event: &Logged) -> Option<String> {
    let named = issue_ref(logged_issue(&event.data)?)?;
    let bare = || format!("{}#{named}", event.text("repo"));
    Some(Key::parse(&named).map_or_else(|_| bare(), |key| key.key))
}

/// The rows of every ticket in the `store`, as they stand at `now`, in unix seconds.
pub fn rows(store: &Store, now: i64) -> Vec<Row> {
    let mut runs: HashMap<(&str, &str), Vec<&ReviewRun>> = HashMap::new();
    for run in &store.runs {
        if let Some(name) = run.label.as_deref().or(run.branch.as_deref()) {
            runs.entry((&run.repo, name)).or_default().push(run);
        }
    }
    Tickets::of(store)
        .all
        .iter()
        .flat_map(|ticket| ticket.rows(store, &runs, now))
        .collect()
}

impl Ticket<'_> {
    /// The builder's row, and the reviewer's once a review ran.
    fn rows(
        &self,
        store: &Store,
        runs: &HashMap<(&str, &str), Vec<&ReviewRun>>,
        now: i64,
    ) -> Vec<Row> {
        let done = || self.reviews.iter().filter(|review| review.done());
        let branches = || {
            self.branches.iter().filter_map(|(repo, name)| {
                store
                    .branches
                    .get(&((*repo).to_owned(), (*name).to_owned()))
            })
        };
        let landed = branches().filter_map(|branch| branch.merged).max();
        let draws = || self.draw.iter().map(|draw| draw.ts);
        let last = draws()
            .chain(self.builders.iter().map(|b| b.ended))
            .chain(self.reviews.iter().map(|review| review.event.ts))
            .max();
        let first = draws()
            .chain(self.builders.iter().map(|b| b.started))
            .chain(self.reviews.iter().map(|review| began(review.event)))
            .min();
        let round_1 = done().find(|review| review.round == 1);
        let drawn = self.draw.filter(|draw| draw.text("outcome") == "drawn");
        let builder = Row {
            ticket: self.key.clone(),
            repo: self.repo.clone(),
            role: Role::Builder,
            labels: self.labels.clone(),
            tier: self
                .draw
                .or(self.reviews.first().map(|review| review.event))
                .and_then(Logged::tier),
            draw: drawn.and_then(|draw| Drawn::of_event(&draw.data)),
            ran: each_once(self.builders.iter().map(|b| b.setting.clone())),
            usage: (!self.builders.is_empty())
                .then(|| sum(self.builders.iter().flat_map(|b| b.usage.clone()))),
            minutes: (!self.builders.is_empty())
                .then(|| minutes(self.builders.iter().map(|b| b.ended - b.started))),
            size: round_1
                .map(|review| review.event.count("bundle_bytes"))
                .filter(|bytes| *bytes > 0),
            blocking: round_1.map(|review| review.event.count("blocking")),
            fixed: done().map(|review| review.event.count("fixed")).sum(),
            disputed: self.disputed(),
            rounds: done().map(|review| review.round).max().unwrap_or(0),
            escalated: self.escalated,
            ci_failures: (!self.branches.is_empty())
                .then(|| branches().map(|branch| branch.ci_failures).sum()),
            builders: self.builders.len(),
            state: if landed.is_some() {
                State::Landed
            } else if branches().any(|branch| branch.open)
                || last.is_some_and(|at| now - at < QUIET)
            {
                State::Open
            } else {
                State::CutOff
            },
            started: first.unwrap_or_default(),
            ended: last.max(landed).unwrap_or_default(),
            landed,
        };
        let Some(first) = self.reviews.first() else {
            return vec![builder];
        };
        let reviewer = Row {
            role: Role::Reviewer,
            tier: first.event.tier(),
            draw: self
                .reviews
                .iter()
                .find_map(|review| Drawn::of_event(&review.event.data)),
            ran: each_once(done().map(Review::ran)),
            usage: self.review_usage(runs),
            minutes: Some(minutes(
                self.reviews.iter().map(|r| r.event.count("duration_s")),
            )),
            ..builder.clone()
        };
        vec![builder, reviewer]
    }

    /// How many findings the fix rounds' evidence disputed.
    fn disputed(&self) -> Option<i64> {
        let mut found = BTreeSet::new();
        for review in self.reviews.iter().filter(|r| r.done() && r.round > 1) {
            let named = review.event.data["disputed"].as_str()?;
            let ids = named.split(',').filter(|id| *id != "none");
            found.extend(ids.map(|id| (review.prefix, id)));
        }
        i64::try_from(found.len()).ok()
    }

    /// What the reviews spent. A run that spent nothing has no tokens in its event.
    fn review_usage(&self, runs: &HashMap<(&str, &str), Vec<&ReviewRun>>) -> Option<Vec<Usage>> {
        let mut spent = Vec::new();
        for review in &self.reviews {
            let event = review.event;
            let (repo, label) = (event.text("repo"), event.text("label"));
            let while_it_ran = began(event) - SLACK..=event.ts;
            // Claude's own are the headless sessions of its branch.
            let branch = (event.text("reviewer") == "claude").then(|| event.text("branch"));
            let of: Vec<Usage> = [Some(label), branch]
                .into_iter()
                .flatten()
                .filter_map(|name| runs.get(&(repo, name)))
                .flatten()
                .filter(|run| while_it_ran.contains(&run.started))
                .flat_map(|run| run.usage.clone())
                .map(|mut usage| {
                    // Codex's and agy's records name no model.
                    if usage.model.is_empty() {
                        event.text("model").clone_into(&mut usage.model);
                    }
                    usage
                })
                .collect();
            if of.is_empty() && event.count("tokens") > 0 {
                return None;
            }
            spent.extend(of);
        }
        Some(sum(spent))
    }
}

/// When the run a review's event tells of started, in unix seconds.
fn began(event: &Logged) -> i64 {
    event.ts - event.count("duration_s")
}

fn minutes(seconds: impl Iterator<Item = i64>) -> f64 {
    seconds.sum::<i64>() as f64 / 60.0
}

fn each_once(settings: impl Iterator<Item = String>) -> Vec<String> {
    let mut once = Vec::new();
    for setting in settings {
        if !once.contains(&setting) {
            once.push(setting);
        }
    }
    once
}

/// The usages with one entry per model and prompt length.
fn sum(usages: impl IntoIterator<Item = Usage>) -> Vec<Usage> {
    let mut all = Vec::new();
    for usage in usages {
        usage.join(&mut all);
    }
    all
}
