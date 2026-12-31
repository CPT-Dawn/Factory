//! Defects found later (spec #378). Once a day a stats pass blames each new fix on a repo's main and
//! keeps the tickets it counts against as pairs. The daemon asks a small model about each pair
//! whose ticket drew a setting, and `gantry stats defects` lists them. The answers and the owner's rejections are ledger events, so
//! they outlive the metrics store, which can be deleted and read anew.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use gantry_adapters::question;
use gantry_adapters::reviewer::ReviewerError;
use gantry_adapters::stats::GitHistory;
use gantry_core::event::{Event, Fields};
use gantry_core::review::{Place, is_spec};
use gantry_core::stats::defects::{self as rule, Change, Landed, Origin, Side, Tickets};
use gantry_core::stats::git::commit_type;
use gantry_core::status::ClaudeState;
use gantry_core::timestamp::Timestamp;
use rusqlite::params;
use serde_json::{Value, json};

use super::report::Folder;
use super::{Metrics, cannot, ingest_events, repos};
use crate::clock;
use crate::config::{self, StatsSources};
use crate::ledger::Ledger;
use crate::log;
use crate::output::{Done, Failure};
use crate::paths::{Paths, file_name};
use crate::quotas::QuotaKeeper;

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS blamed_fixes (repo TEXT NOT NULL, sha TEXT NOT NULL, PRIMARY KEY (repo, sha));
CREATE TABLE IF NOT EXISTS defects (pair TEXT NOT NULL, repo TEXT NOT NULL, ticket TEXT NOT NULL, origin TEXT NOT NULL, fix TEXT NOT NULL, landed INTEGER NOT NULL, files TEXT NOT NULL, lines INTEGER NOT NULL, removed INTEGER NOT NULL, added INTEGER NOT NULL, PRIMARY KEY (repo, pair));
";

/// How often the fixes are blamed, and how long before a pair with no readable answer is asked
/// about again.
pub(super) const DAY: i64 = 24 * 3600;
/// The meta key that keeps when they last were.
const BLAMED: &str = "defects_blamed";
/// The most questions asked in any [`DAY`].
const QUESTIONS: usize = 20;
/// The ledger's event of one question, and of a pair the owner took out.
const ASKED: &str = "defect";
const REJECTED: &str = "defect-reject";

/// A checkout, and the names its repo goes by in the ledger: its folder's, then those of the links
/// to it, such as the one a rename left, and its old ones in `[stats.renamed]`.
struct Checkout {
    path: PathBuf,
    names: Vec<String>,
}

fn checkouts(sources: &StatsSources) -> Vec<Checkout> {
    let mut found: Vec<Checkout> = Vec::new();
    for (name, path) in repos(sources) {
        let path = path.canonicalize().unwrap_or(path);
        let at = found.iter().position(|c| c.path == path);
        let at = at.unwrap_or_else(|| {
            let names = vec![file_name(&path)];
            found.push(Checkout { path, names });
            found.len() - 1
        });
        if !found[at].names.contains(&name) {
            found[at].names.push(name);
        }
    }
    for checkout in &mut found {
        for (old, new) in &sources.renamed {
            if *new == checkout.names[0] && !checkout.names.contains(old) {
                checkout.names.push(old.clone());
            }
        }
    }
    found
}

/// Blames the fixes no pass has looked at, once a [`DAY`]: those of the days `sources` reads.
pub(super) fn blame(
    metrics: &mut Metrics,
    sources: &StatsSources,
    now: i64,
) -> rusqlite::Result<()> {
    if metrics.moment(BLAMED)?.is_some_and(|at| now - at < DAY) {
        return Ok(());
    }
    for checkout in checkouts(sources) {
        blame_repo(metrics, &checkout, now - i64::from(sources.git_days) * DAY)?;
    }
    metrics.db.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
        [BLAMED, &now.to_string()],
    )?;
    Ok(())
}

fn blame_repo(metrics: &mut Metrics, checkout: &Checkout, since: i64) -> rusqlite::Result<()> {
    let (repo, path) = (&checkout.names[0], &checkout.path);
    let reviews = metrics.reviewed(&checkout.names)?;
    if reviews.is_empty() {
        return Ok(());
    }
    let Some(log) = GitHistory.landed(path) else {
        return Ok(());
    };
    let commits = rule::landed(&log);
    let tickets = tickets(path, &commits, &reviews);
    let seen: HashSet<String> = metrics
        .db
        .prepare("SELECT sha FROM blamed_fixes WHERE repo = ?1")?
        .query_map([repo], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let fixes = commits.iter().filter(|c| {
        let kind = commit_type(c.subject());
        c.parents.len() < 2
            && c.ts >= since
            && matches!(kind.as_deref(), Some("fix" | "revert"))
            && !seen.contains(&c.sha)
    });
    for fix in fixes {
        // One git can't read now is left for the next day.
        let Some((change, origins)) = origins(path, &fix.sha, &tickets) else {
            continue;
        };
        let number = |n: usize| i64::try_from(n).unwrap_or(i64::MAX);
        let tx = metrics.db.transaction()?;
        for origin in origins {
            tx.execute(
                "INSERT OR IGNORE INTO defects (pair, repo, ticket, origin, fix, landed, files, lines, removed, added) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    format!("{}-{}", &fix.sha[..9], origin.ticket),
                    repo,
                    origin.ticket,
                    origin.commit,
                    fix.sha,
                    fix.ts,
                    json!(origin.files).to_string(),
                    number(origin.lines),
                    number(change.removed.len()),
                    number(change.added)
                ],
            )?;
        }
        tx.execute(
            "INSERT INTO blamed_fixes (repo, sha) VALUES (?1, ?2)",
            [repo, &fix.sha],
        )?;
        tx.commit()?;
    }
    Ok(())
}

/// What the fix `sha` changed, and the tickets it counts against; None when git can't say.
fn origins(path: &Path, sha: &str, tickets: &Tickets) -> Option<(Change, Vec<Origin>)> {
    let before = format!("{sha}^");
    let change = Change::of(&GitHistory.change(path, sha)?, |side, file| {
        let commit = match side {
            Side::Before => &before,
            Side::After => sha,
        };
        rule::inline_tests(&GitHistory.text(path, commit, file)?)
    });
    let mut blamed = Vec::new();
    if change.may_count() {
        for (file, runs) in change.runs() {
            blamed.extend(rule::blamed(&GitHistory.blame(path, &before, file, &runs)?));
        }
    }
    let origins = rule::origins(sha, &blamed, tickets);
    Some((change, origins))
}

/// A ticket's review: the ticket, and the commits it covered from and to, when its event has them.
type Review = (String, Option<(String, String)>);

/// The tickets each of the `commits` belongs to.
fn tickets(path: &Path, commits: &[Landed], reviews: &[Review]) -> Tickets {
    let reviewed: BTreeSet<String> = reviews.iter().map(|(ticket, _)| ticket.clone()).collect();
    let mut tickets = Tickets::named(commits, &reviewed);
    let between = |from: &str, to: &str| -> Vec<String> {
        let shas = GitHistory.between(path, from, to).unwrap_or_default();
        shas.lines().map(str::to_owned).collect()
    };
    let mut covered = HashSet::new();
    for (ticket, range) in reviews {
        let Some((base, head)) = range else {
            continue;
        };
        for sha in between(base, head) {
            // A later ticket's review covers it again when that ticket merged it in.
            if covered.insert(sha.clone()) {
                tickets.add(&sha, ticket);
            }
        }
    }
    let merges = commits.iter().filter(|c| c.parents.len() == 2);
    tickets.share_branches(
        merges
            .map(|merge| between(&merge.parents[0], &merge.parents[1]))
            .collect(),
    );
    tickets
}

/// What became of a pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// No readable answer about it yet.
    Waiting,
    /// No answer, and none to come: its ticket drew no setting, so no trial weighs it.
    NotAsked,
    /// The fix corrects a defect of the ticket.
    Confirmed,
    /// It does not.
    NotADefect,
}

impl State {
    fn name(self) -> &'static str {
        match self {
            State::Waiting => "waiting",
            State::NotAsked => "not-asked",
            State::Confirmed => "confirmed",
            State::NotADefect => "not-a-defect",
        }
    }
}

/// A fix and a ticket whose lines it replaced.
#[derive(Clone, Debug)]
pub struct Pair {
    pub id: String,
    pub repo: String,
    pub ticket: String,
    /// The key of that ticket, when it drew a setting.
    pub drew: Option<String>,
    /// The ticket's commit that wrote the most of the lines.
    pub origin: String,
    pub fix: String,
    /// When the fix was committed, in unix seconds.
    pub landed: i64,
    pub state: State,
    /// Whether the ticket's diff could show the defect, once answered.
    pub visible: Option<bool>,
    why: String,
    files: Vec<String>,
    counts: [i64; 3],
}

impl Pair {
    fn json(&self) -> Value {
        let [lines, removed, added] = self.counts;
        json!({
            "pair": self.id,
            "repo": self.repo,
            "ticket": self.ticket,
            "origin": self.origin,
            "fix": self.fix,
            "landed": Timestamp::from_unix_millis(self.landed * 1000).to_string(),
            "state": self.state.name(),
            "visible": self.visible,
            "why": self.why,
            "lines": lines,
            "removed": removed,
            "added": added,
        })
    }
}

/// A ticket that goes by a label.
struct Labelled {
    /// Its key.
    ticket: String,
    /// Its first and last sign of work, in unix seconds.
    started: i64,
    ended: i64,
    /// Whether it drew a setting for either role.
    drawn: bool,
}

impl Labelled {
    /// How far from the ticket's work `at` was, in seconds: 0 while it went on.
    fn away_from(&self, at: i64) -> i64 {
        (self.started - at).max(at - self.ended).max(0)
    }
}

/// What the ledger says of the pairs.
#[derive(Default)]
struct Said {
    rejected: HashSet<String>,
    /// The last question about each pair: when it was asked, and its event.
    asked: HashMap<String, (i64, Value)>,
    /// When every question was asked.
    questions: Vec<i64>,
}

impl Metrics {
    /// When the fixes were last blamed, in unix seconds.
    pub(super) fn fixes_blamed(&self) -> rusqlite::Result<Option<i64>> {
        self.moment(BLAMED)
    }

    /// The pairs whose ticket drew a setting.
    pub(super) fn drawn_pairs(&self, sources: &StatsSources) -> rusqlite::Result<Vec<Pair>> {
        let mut pairs = self.pairs(&self.said()?, &checkouts(sources))?;
        pairs.retain(|pair| pair.drew.is_some());
        Ok(pairs)
    }

    /// The reviews of tickets in the repo of these `names`, oldest first. A spec's own review and an
    /// eval's are no ticket's.
    fn reviewed(&self, names: &[String]) -> rusqlite::Result<Vec<Review>> {
        let mut stmt = self.db.prepare(
            "SELECT data FROM events WHERE type = 'review'
                 AND repo IN (SELECT value FROM json_each(?1)) ORDER BY ts, id",
        )?;
        let mut rows = stmt.query([json!(names).to_string()])?;
        let mut reviews = Vec::new();
        while let Some(row) = rows.next()? {
            let event: Value = serde_json::from_str(&row.get::<_, String>(0)?).unwrap_or_default();
            let text = |key: &str| event[key].as_str();
            let label = text("label").filter(|label| !is_spec(label) && event["eval"].is_null());
            if let Some(ticket) = label.and_then(|label| Place::of(label).prefix()) {
                let range = text("base_commit").zip(text("head"));
                let range = range.map(|(base, head)| (base.to_owned(), head.to_owned()));
                reviews.push((ticket.to_owned(), range));
            }
        }
        Ok(reviews)
    }

    /// The tickets that go by each label, by its repo's name and the label.
    fn labelled(&self) -> rusqlite::Result<HashMap<(String, String), Vec<Labelled>>> {
        let mut stmt = self.db.prepare(
            "SELECT t.repo, l.value, t.ticket, t.started, t.ended, MAX(t.drawn IS NOT NULL)
             FROM tickets t, json_each(t.labels) l GROUP BY t.ticket, l.value",
        )?;
        let mut rows = stmt.query([])?;
        let mut labelled: HashMap<_, Vec<Labelled>> = HashMap::new();
        while let Some(r) = rows.next()? {
            labelled
                .entry((r.get(0)?, r.get(1)?))
                .or_default()
                .push(Labelled {
                    ticket: r.get(2)?,
                    started: r.get(3)?,
                    ended: r.get(4)?,
                    drawn: r.get(5)?,
                });
        }
        Ok(labelled)
    }

    /// Every pair the owner has not taken out, the newest fix first.
    fn pairs(&self, said: &Said, checkouts: &[Checkout]) -> rusqlite::Result<Vec<Pair>> {
        let labelled = self.labelled()?;
        // The ticket that went by `label` when the commit was made, if it drew a setting: the one
        // worked on nearest to then, since a ticket known by its reviews starts after its commits.
        let drawn = |repo: &String, label: &String, made: Option<i64>| {
            let checkout = checkouts.iter().find(|c| c.names[0] == *repo);
            let names = checkout.map_or(std::slice::from_ref(repo), |c| &c.names);
            names
                .iter()
                .filter_map(|name| labelled.get(&(name.clone(), label.clone())))
                .flatten()
                .min_by_key(|ticket| {
                    let away = made.map_or(0, |at| ticket.away_from(at));
                    (away, std::cmp::Reverse(ticket.started))
                })
                .filter(|ticket| ticket.drawn)
                .map(|ticket| ticket.ticket.clone())
        };
        let mut stmt = self.db.prepare(
            "SELECT pair, repo, ticket, origin, fix, landed, files, lines, removed, added,
                 (SELECT ts FROM commits c WHERE c.repo = defects.repo AND c.sha = origin)
             FROM defects ORDER BY landed DESC, pair",
        )?;
        let pairs = stmt.query_map([], |r| {
            let id: String = r.get(0)?;
            let event = said.asked.get(&id).map(|(_, event)| event);
            let yes = |key: &str| match event?[key].as_str()? {
                "yes" => Some(true),
                "no" => Some(false),
                _ => None,
            };
            let (repo, ticket) = (r.get(1)?, r.get(2)?);
            let drew = drawn(&repo, &ticket, r.get(10)?);
            Ok(Pair {
                origin: r.get(3)?,
                fix: r.get(4)?,
                landed: r.get(5)?,
                state: match yes("defect") {
                    None if drew.is_some() => State::Waiting,
                    None => State::NotAsked,
                    Some(true) => State::Confirmed,
                    Some(false) => State::NotADefect,
                },
                visible: yes("visible"),
                why: event
                    .and_then(|event| event["why"].as_str())
                    .unwrap_or_default()
                    .to_owned(),
                files: serde_json::from_str(&r.get::<_, String>(6)?).unwrap_or_default(),
                counts: [r.get(7)?, r.get(8)?, r.get(9)?],
                id,
                repo,
                ticket,
                drew,
            })
        })?;
        pairs
            .filter(|pair| {
                pair.as_ref()
                    .map_or(true, |pair| !said.rejected.contains(&pair.id))
            })
            .collect()
    }

    fn said(&self) -> rusqlite::Result<Said> {
        let mut said = Said::default();
        let mut stmt = self
            .db
            .prepare("SELECT type, ts, data FROM events WHERE type IN (?1, ?2) ORDER BY ts, id")?;
        let mut rows = stmt.query([ASKED, REJECTED])?;
        while let Some(row) = rows.next()? {
            let event: Value = serde_json::from_str(&row.get::<_, String>(2)?).unwrap_or_default();
            let Some(pair) = event["pair"].as_str().map(str::to_owned) else {
                continue;
            };
            if row.get::<_, String>(0)? == REJECTED {
                said.rejected.insert(pair);
            } else {
                let at = row.get(1)?;
                said.questions.push(at);
                said.asked.insert(pair, (at, event));
            }
        }
        Ok(said)
    }
}

/// Asks the small model about the pairs that wait, the newest fix first, at most [`QUESTIONS`] in a
/// [`DAY`] and none while the Claude plan holds. Only a pair whose ticket drew a setting waits.
pub(super) fn confirm(paths: &Paths, ledger: &Ledger, quotas: &QuotaKeeper) -> Result<(), Failure> {
    let hold_at = config::claude_hold_at(paths)?;
    let checkouts = checkouts(&config::stats_sources(paths)?);
    let metrics = Metrics::open(&paths.metrics()).map_err(cannot(paths))?;
    let said = metrics.said().map_err(cannot(paths))?;
    let day_ago = clock::now().unix_millis().div_euclid(1000) - DAY;
    let asked = said.questions.iter().filter(|at| **at > day_ago).count();
    let mut pairs = metrics.pairs(&said, &checkouts).map_err(cannot(paths))?;
    pairs.retain(|pair| {
        let lately = said
            .asked
            .get(&pair.id)
            .is_some_and(|(at, _)| *at > day_ago);
        pair.state == State::Waiting && !lately
    });
    for pair in pairs.iter().take(QUESTIONS.saturating_sub(asked)) {
        if quotas.claude(hold_at).verdict == ClaudeState::Hold {
            break;
        }
        let checkout = checkouts.iter().find(|c| c.names[0] == pair.repo);
        let Some(text) = checkout.and_then(|c| question_of(&c.path, pair)) else {
            continue;
        };
        const FILE: &str = "defect-question.txt";
        let dir = Folder::open(&paths.state, &["stats"])?;
        dir.write(FILE, &text)?;
        let reply = question::ask(rule::JUDGE, &dir.path.join(FILE));
        let answer = match &reply {
            // Nothing was asked: the pair waits for the next pass.
            Err(ReviewerError::OutOfQuota(_) | ReviewerError::Start(_)) => break,
            Err(e) => Err(format!("claude {e}")),
            Ok(reply) => {
                rule::answer(reply).ok_or_else(|| "its answer has another form".to_owned())
            }
        };
        let event = asked_event(pair, answer)?;
        ledger.append(&event).map_err(|e| {
            Failure::precondition(format!("cannot write {}: {e}", ledger.path.display()))
        })?;
        if reply.is_err() {
            break;
        }
    }
    Ok(())
}

fn question_of(path: &Path, pair: &Pair) -> Option<String> {
    let files: Vec<&str> = pair.files.iter().map(String::as_str).collect();
    let origin = GitHistory.shown(path, &pair.origin, &files)?;
    Some(rule::question(
        &origin,
        &GitHistory.shown(path, &pair.fix, &[])?,
    ))
}

/// The ledger's event of one question, with its answer or why there is none.
fn asked_event(pair: &Pair, answer: Result<rule::Answer, String>) -> Result<Event, Failure> {
    let word = |yes| if yes { "yes" } else { "no" };
    let (defect, visible, why) = match answer {
        Ok(answer) => (word(answer.defect), word(answer.visible), answer.why),
        Err(why) => ("unclear", "unclear", why),
    };
    let fields = [
        ("repo", pair.repo.as_str()),
        ("pair", &pair.id),
        ("ticket", &pair.ticket),
        ("origin", &pair.origin),
        ("fix", &pair.fix),
        ("defect", defect),
        ("visible", visible),
        ("why", &why),
        ("model", question::MODEL),
    ];
    let fields: Fields = fields
        .into_iter()
        .map(|(key, value)| (key.to_owned(), Value::from(value)))
        .collect();
    Event::new(ASKED, fields).map_err(|e| Failure::precondition(e.to_string()))
}

/// `gantry stats defects`: the pairs, in a file its line names; with `reject`, takes one out first.
pub fn run(reject: Option<&str>) -> Result<Done, Failure> {
    let paths = Paths::from_env()?;
    let mut metrics = Metrics::open(&paths.metrics()).map_err(cannot(&paths))?;
    if let Some(id) = reject {
        let known = "SELECT repo FROM defects WHERE pair = ?1";
        let repo: String =
            metrics
                .db
                .query_row(known, [id], |r| r.get(0))
                .map_err(|e| match e {
                    rusqlite::Error::QueryReturnedNoRows => {
                        Failure::usage(format!("no pair {id}; gantry stats defects lists them"))
                    }
                    e => cannot(&paths)(e),
                })?;
        let fields = [format!("repo={repo}"), format!("pair={id}")];
        log::land_once_by(&paths, REJECTED, &fields, &["pair"])?;
        return Ok(Done::new(
            format!("stats defects: {id} is out for good"),
            json!({"rejected": id}),
        ));
    }
    // What the daemon logged since the last pass.
    ingest_events(&mut metrics, &paths.ledger()).map_err(cannot(&paths))?;
    let checkouts = checkouts(&config::stats_sources(&paths)?);
    let said = metrics.said().map_err(cannot(&paths))?;
    let pairs = metrics.pairs(&said, &checkouts).map_err(cannot(&paths))?;
    let count = |state| pairs.iter().filter(|pair| pair.state == state).count();
    let rows: Vec<Value> = pairs.iter().map(Pair::json).collect();
    let dir = Folder::open(&paths.state, &["stats"])?;
    dir.write("defects.txt", &table(&rows))?;
    let mut done = Done::new(
        format!(
            "stats defects: {} pairs, {} confirmed, {} not a defect, {} waiting, {} not asked → {}",
            pairs.len(),
            count(State::Confirmed),
            count(State::NotADefect),
            count(State::Waiting),
            count(State::NotAsked),
            dir.path.join("defects.txt").display()
        ),
        json!({ "pairs": rows }),
    );
    done.whole = true;
    Ok(done)
}

/// The rows as tab-separated text under their names.
fn table(rows: &[Value]) -> String {
    const COLUMNS: [&str; 9] = [
        "pair", "repo", "ticket", "state", "visible", "landed", "origin", "fix", "why",
    ];
    let mut text = COLUMNS.join("\t") + "\n";
    for row in rows {
        let cells = COLUMNS.map(|column| match &row[column] {
            Value::Bool(yes) => if *yes { "yes" } else { "no" }.to_owned(),
            Value::String(text) if !text.is_empty() => text.replace(['\t', '\n'], " "),
            _ => "-".to_owned(),
        });
        text.push_str(&(cells.join("\t") + "\n"));
    }
    text
}
