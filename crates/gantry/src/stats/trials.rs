//! What the config's trials say so far (spec #378): `gantry trial report`, the scorecard's line for
//! each, and the chance the draws take.
//!
//! A stats pass weighs the outcomes and keeps what it found in the metrics store. A dispatch, a
//! review, `gantry status` and `gantry doctor` read only that, so none waits for the sums.

use std::collections::HashMap;
use std::time::Duration;

use gantry_core::stats::plans::{Unit, ticket_costs};
use gantry_core::stats::prices::{HARNESSES, Usage};
use gantry_core::stats::report::{Report, Store, Window};
use gantry_core::stats::tickets::State as TicketState;
use gantry_core::trial::{NO_EVIDENCE, Role, Trial};
use gantry_core::verdict::{Case, Difference, Judged, MARGIN, Side, Verdict, Which, judge};
use rusqlite::{Connection, OpenFlags, params};
use serde_json::{Value, json};

use super::defects::{DAY, Pair, State as PairState};
use super::report::{Folder, context, day, load_whole};
use super::{Metrics, cannot, repos};
use crate::config;
use crate::output::{Done, Failure};
use crate::paths::Paths;
use crate::replay;

/// How long after a ticket landed, or its work stopped, a fix still counts against it: the same
/// for every ticket, and none is weighed before.
const WATCHED: i64 = 7 * DAY;
/// The meta key that keeps what the last pass found, as [`Found::json`] gives it.
const FOUND: &str = "trials";
/// How long a draw waits for another's lock before it does without what was found.
const DRAW_WAITS: Duration = Duration::from_millis(200);
/// How long a command that says the news does.
const NEWS_WAITS: Duration = Duration::from_secs(1);

/// A trial, and what its tickets say.
struct Found {
    trial: Trial,
    judged: Judged,
    /// What the costs are in.
    unit: Unit,
    /// How many of its tickets are not weighed yet.
    waiting: usize,
}

/// A ticket that drew a setting of a trial.
struct Drew {
    ticket: String,
    challenger: bool,
    probability: f64,
    usage: Option<Vec<Usage>>,
    size: Option<i64>,
    blocking: Option<i64>,
    disputed: i64,
    escalated: bool,
    state: String,
    ended: i64,
}

impl Drew {
    /// Whether it went well, its later `defects` known. A builder's ticket did when round 1 found
    /// nothing blocking, it never escalated and no later fix corrected it. A reviewer's did when a
    /// blocking finding of round 1 stood and no later fix corrected what its diff could show. None
    /// when nothing ran for the role, or a ticket landed with no round 1 to judge it by.
    fn good(&self, role: Role, defects: &[&Pair]) -> Option<bool> {
        match role {
            Role::Builder => {
                let landed = self.state == TicketState::Landed.as_str();
                let stopped = self.usage.is_some() && !landed;
                (self.blocking.is_some() || stopped)
                    .then(|| self.blocking == Some(0) && !self.escalated && defects.is_empty())
            }
            Role::Reviewer => {
                let stood = self.blocking? > self.disputed;
                Some(stood && defects.iter().all(|pair| pair.visible != Some(true)))
            }
        }
    }
}

impl Metrics {
    /// The tickets that drew from `trial`, in the order their work began.
    fn drew(&self, trial: &Trial) -> rusqlite::Result<Vec<Drew>> {
        let challenger = trial.challenger.to_string();
        self.db
            .prepare(
                "SELECT ticket, drawn, probability, usage, size, blocking, disputed, escalated, state,
                     COALESCE(landed, ended) FROM tickets
                 WHERE role = ?1 AND tier = ?2 AND trial = ?3 AND probability > 0
                 ORDER BY started, ticket",
            )?
            .query_map(
                params![trial.role.as_str(), trial.tier.to_string(), trial.name()],
                |r| {
                    Ok(Drew {
                        ticket: r.get(0)?,
                        challenger: r.get::<_, String>(1)? == challenger,
                        probability: r.get(2)?,
                        usage: r
                            .get::<_, Option<String>>(3)?
                            .and_then(|usage| serde_json::from_str(&usage).ok()),
                        size: r.get(4)?,
                        blocking: r.get(5)?,
                        disputed: r.get::<_, Option<i64>>(6)?.unwrap_or_default(),
                        escalated: r.get(7)?,
                        state: r.get(8)?,
                        ended: r.get(9)?,
                    })
                },
            )?
            .collect()
    }
}

/// What the tickets of each of `trials` say at `now`, in unix seconds. `store` is the metrics
/// store's reports' part.
fn find(
    paths: &Paths,
    metrics: &Metrics,
    store: &Store,
    trials: Vec<Trial>,
    now: i64,
) -> Result<Vec<Found>, Failure> {
    let repos = repos(&config::stats_sources(paths)?);
    let pairs = metrics.drawn_pairs(&repos).map_err(cannot(paths))?;
    let mut defects: HashMap<&str, Vec<&Pair>> = HashMap::new();
    for pair in &pairs {
        if let Some(ticket) = &pair.drew {
            defects.entry(ticket).or_default().push(pair);
        }
    }
    let blamed = metrics.fixes_blamed().map_err(cannot(paths))?;
    let blamed = blamed.unwrap_or(i64::MIN);
    let report = Report {
        store,
        now_ms: now * 1000,
    };
    let always = Window {
        from: 0,
        to: now + 1,
        repo: None,
    };
    let shares = report.plan_shares(&always, &HARNESSES);
    let mut found = Vec::new();
    for trial in trials {
        let (mut cases, mut usages, mut waiting) = (Vec::new(), Vec::new(), 0);
        for drew in metrics.drew(&trial).map_err(cannot(paths))? {
            let until = drew.ended + WATCHED;
            let mut fixes = defects
                .get(drew.ticket.as_str())
                .cloned()
                .unwrap_or_default();
            fixes.retain(|pair| pair.landed <= until);
            let asked = fixes.iter().all(|pair| pair.state != PairState::Waiting);
            if drew.state == TicketState::Open.as_str() || blamed < until || !asked {
                waiting += 1;
                continue;
            }
            fixes.retain(|pair| pair.state == PairState::Confirmed);
            let Some(good) = drew.good(trial.role, &fixes) else {
                continue;
            };
            cases.push(Case {
                challenger: drew.challenger,
                probability: drew.probability,
                size: drew.size.map(|bytes| bytes as f64),
                good,
                cost: None,
            });
            usages.push(drew.usage);
        }
        let (unit, costs) = ticket_costs(&shares, &usages);
        for (case, cost) in cases.iter_mut().zip(costs) {
            case.cost = cost;
        }
        found.push(Found {
            judged: judge(&cases, trial.proof),
            trial,
            unit,
            waiting,
        });
    }
    Ok(found)
}

impl Found {
    /// The verdict as a sentence, with the tickets still needed while there is none.
    fn says(&self) -> String {
        let Trial {
            role,
            tier,
            default,
            challenger,
            ..
        } = &self.trial;
        let words = self.judged.verdict.as_str();
        let what = match self.judged.verdict {
            Verdict::NotYet => match self.judged.needed {
                Some(needed) => format!("{words}, about {needed} more tickets needed"),
                None => format!("{words}, thousands more tickets needed"),
            },
            Verdict::Cheaper(Which::Default) => format!("{default} is {words} than {challenger}"),
            _ => format!("{challenger} is {words} than {default}"),
        };
        format!("{role} at {tier}: {what}")
    }

    /// The numbers behind the verdict.
    fn numbers(&self) -> String {
        let Judged {
            default,
            challenger,
            quality,
            cost,
            ..
        } = &self.judged;
        let side = |side: &Side| {
            let good = side.good.map_or_else(
                || "none weighed".to_owned(),
                |good| format!("{:.0}% good of {} tickets", good * 100.0, side.tickets),
            );
            let cost = side
                .cost
                .map_or_else(String::new, |cost| format!(" at {}", self.unit.show(cost)));
            good + &cost
        };
        let difference = |of: &Option<Difference>, unit: &str| {
            of.map_or_else(
                || "not known yet".to_owned(),
                |d| {
                    let [estimate, low, high] =
                        [d.estimate, d.low, d.high].map(|part| format!("{:+.0}", part * 100.0));
                    format!("{estimate}{unit} ({low} to {high})")
                },
            )
        };
        format!(
            "{} {}; {} {}; the difference: good {}, cost {}; {} wait",
            self.trial.default,
            side(default),
            self.trial.challenger,
            side(challenger),
            difference(quality, " points"),
            difference(cost, "%"),
            self.waiting
        )
    }

    fn line(&self) -> String {
        format!("{}. {}", self.says(), self.numbers())
    }

    fn setting(&self, which: Which) -> String {
        match which {
            Which::Default => self.trial.default.to_string(),
            Which::Challenger => self.trial.challenger.to_string(),
        }
    }

    fn json(&self) -> Value {
        let judged = &self.judged;
        let side = |which, side: &Side| json!({"setting": self.setting(which), "tickets": side.tickets, "good": side.good, "cost": side.cost});
        let difference = |of: Option<Difference>| {
            of.map(|d| json!({"estimate": d.estimate, "low": d.low, "high": d.high}))
        };
        let unit = match &self.unit {
            Unit::Money(currency) => currency,
            Unit::Week => "percent of a week",
            Unit::List => "dollars at list price",
        };
        json!({
            "role": self.trial.role.as_str(),
            "tier": self.trial.tier.to_string(),
            "trial": self.trial.name(),
            "verdict": judged.verdict.as_str(),
            "reached": judged.verdict != Verdict::NotYet,
            "recommends": judged.verdict.recommends().map(|which| self.setting(which)),
            "needed": judged.needed,
            "waiting": self.waiting,
            "proof": self.trial.proof.share(),
            "better": judged.better,
            "default": side(Which::Default, &judged.default),
            "challenger": side(Which::Challenger, &judged.challenger),
            "quality": difference(judged.quality),
            "cost": difference(judged.cost),
            "costUnit": unit,
            "says": self.says(),
        })
    }

    /// The entry for the experiment log; none before the verdict.
    fn entry(&self, today: &str) -> Option<String> {
        let recommended = self.judged.verdict.recommends()?;
        let (role, tier) = (self.trial.role, self.trial.tier);
        let setting = self.setting(recommended);
        let change = match recommended {
            Which::Default => "stays the default, and the trial ends",
            Which::Challenger => "becomes the default once the owner approves",
        };
        let margin = MARGIN * 100.0;
        Some(format!(
            "## E<n>: {role} at {tier} runs on {setting}  (open)
- Change: {today}. {setting} {change}. Remove or replace the `[[trial]]` of {role} at {tier}.
- Evidence: `gantry trial report`, {:.1}% certain at any reading. {}
- Hypothesis: the share of good tickets stays within {margin:.0} points of what it was in the trial, and a ticket costs what it did there.
- Check after: 60 tickets
",
            self.trial.proof.share() * 100.0,
            self.line()
        ))
    }
}

/// A line for each trial of the config, with its verdict and numbers. A config whose trials are
/// refused has none: `gantry doctor` names the line that is wrong.
pub(super) fn lines(
    paths: &Paths,
    metrics: &Metrics,
    store: &Store,
    now: i64,
) -> Result<Vec<String>, Failure> {
    let trials = config::trials(paths).unwrap_or_default();
    if trials.is_empty() {
        return Ok(Vec::new());
    }
    let found = find(paths, metrics, store, trials, now)?;
    Ok(found.iter().map(Found::line).collect())
}

/// Weighs the tickets of the config's trials, and keeps what they say for the readers.
pub(super) fn keep(paths: &Paths, metrics: &Metrics, now: i64) -> Result<(), Failure> {
    let trials = config::trials(paths)?;
    if trials.is_empty() {
        let none = "DELETE FROM meta WHERE key = ?1";
        metrics.db.execute(none, [FOUND]).map_err(cannot(paths))?;
        return Ok(());
    }
    let store = load_whole(paths, metrics, Vec::new(), Vec::new())?;
    let found = find(paths, metrics, &store, trials, now)?;
    let found: Vec<Value> = found.iter().map(Found::json).collect();
    metrics
        .db
        .execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            [FOUND, &json!(found).to_string()],
        )
        .map_err(cannot(paths))?;
    Ok(())
}

/// What the last pass kept, for a reader that waits `patience` at most.
fn kept(db: &Connection, patience: Duration) -> rusqlite::Result<Vec<Value>> {
    db.busy_timeout(patience)?;
    let found: String = db.query_row("SELECT value FROM meta WHERE key = ?1", [FOUND], |r| {
        r.get(0)
    })?;
    Ok(serde_json::from_str(&found).unwrap_or_default())
}

/// The chance that `trial`'s challenger does better, as the last pass found it; [`NO_EVIDENCE`]
/// when it can't be read.
pub fn better(paths: &Paths, trial: &Trial) -> f64 {
    let found =
        Metrics::read_only(&paths.metrics()).and_then(|metrics| kept(&metrics.db, DRAW_WAITS));
    let of = |found: &Value| {
        found["role"] == trial.role.as_str()
            && found["tier"] == trial.tier.to_string()
            && found["trial"] == trial.name()
    };
    found
        .unwrap_or_default()
        .iter()
        .find(|found| of(found))
        .and_then(|found| found["better"].as_f64())
        .unwrap_or(NO_EVIDENCE)
}

/// The verdicts reached and the new models that the command `by` has not said yet, which count as said
/// from now on.
/// A store that can't be read or written has none to say until it can.
pub fn news(paths: &Paths, by: &str) -> Vec<String> {
    let said = |db: &Connection| -> rusqlite::Result<Vec<String>> {
        let reached = |found: Value| {
            let says = found["says"]
                .as_str()
                .filter(|_| found["reached"] == true)?;
            let part = |key: &str| found[key].as_str().unwrap_or_default().to_owned();
            let key = ["role", "tier", "trial"].map(part).join(":");
            Some((key, format!("{says}; see gantry trial report")))
        };
        // No row before the first pass with a trial, and a new model is told all the same.
        let verdicts = kept(db, NEWS_WAITS).unwrap_or_default();
        let told = verdicts.into_iter().filter_map(reached);
        let mut news = Vec::new();
        for (key, says) in told.chain(replay::news(paths)) {
            let new = db.execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2)
                 ON CONFLICT (key) DO UPDATE SET value = ?2 WHERE value <> ?2",
                [&format!("trial-said:{by}:{key}"), &says],
            )?;
            if new > 0 {
                news.push(says);
            }
        }
        Ok(news)
    };
    Connection::open_with_flags(paths.metrics(), OpenFlags::SQLITE_OPEN_READ_WRITE)
        .and_then(|db| said(&db))
        .unwrap_or_default()
}

/// `gantry trial report`: what the tickets up to the last stats pass say of each trial, in a file
/// its line names; with `experiment`, the experiment log's entry of each trial with a verdict.
pub fn run(experiment: bool) -> Result<Done, Failure> {
    let paths = Paths::from_env()?;
    let trials = config::trials(&paths)?;
    if trials.is_empty() {
        return Ok(Done::new(
            "trial report: the config has no [[trial]]",
            json!({"trials": []}),
        ));
    }
    let now = context(&paths)?.now();
    let metrics = Metrics::open(&paths.metrics()).map_err(cannot(&paths))?;
    let store = load_whole(&paths, &metrics, Vec::new(), Vec::new())?;
    let found = find(&paths, &metrics, &store, trials, now)?;
    if experiment {
        let today = day(now);
        let entries: Vec<String> = found.iter().filter_map(|f| f.entry(&today)).collect();
        let text = entries.join("\n");
        let mut lines = text.lines().map(str::to_owned);
        let first = lines.next().ok_or_else(|| {
            Failure::precondition(
                "no trial has a verdict yet; gantry trial report says how many tickets it takes",
            )
        })?;
        let mut done = Done::new(first, json!({"entries": entries}));
        done.whole = true;
        done.body = lines.collect();
        return Ok(done);
    }
    let dir = Folder::open(&paths.state, &["stats"])?;
    let text: String = found.iter().map(|f| format!("- {}\n", f.line())).collect();
    dir.write("trials.md", &format!("# Trials, {}\n\n{text}", day(now)))?;
    let says: Vec<String> = found.iter().map(Found::says).collect();
    let mut done = Done::new(
        format!(
            "trial report: {} → {}",
            says.join("; "),
            dir.path.join("trials.md").display()
        ),
        json!({"trials": found.iter().map(Found::json).collect::<Vec<Value>>()}),
    );
    done.whole = true;
    Ok(done)
}
