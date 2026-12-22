//! What the factory's own record shows: its experiments and retros, and the last day's sessions.

use std::sync::LazyLock;

use regex::Regex;

use super::harness::logs_dialogs;
use super::models::version;
use super::{DAY_MS, Facts, Finding, age, failure, read, unread, warning};
use crate::timestamp::Timestamp;

/// A session's model, and when it ended in milliseconds since the epoch.
pub struct Used {
    pub model: String,
    pub ended: i64,
}

/// The first date in `text`, as the start of that day in UTC.
fn date(text: &str) -> Option<i64> {
    #[allow(clippy::unwrap_used)] // a constant pattern, which the experiments tests compile
    static DATE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\b[0-9]{4}-[0-9]{2}-[0-9]{2}\b").unwrap());
    let day = DATE.find(text)?.as_str();
    Timestamp::parse(&format!("{day}T00:00:00Z")).map(Timestamp::unix_millis)
}

/// How long an experiment may stay open.
const OPEN_DAYS: i64 = 21;

pub(super) fn experiments(facts: &Facts) -> Vec<Finding> {
    read(&facts.experiments, |text| {
        let mut found = Vec::new();
        for entry in text.split("\n## ").skip(1) {
            let heading = entry.lines().next().unwrap_or_default().trim_end();
            let id = heading.split(':').next().unwrap_or_default();
            let numbered = id
                .strip_prefix('E')
                .is_some_and(|n| n.parse::<u32>().is_ok());
            if !numbered || !heading.ends_with("(open)") {
                continue;
            }
            match date(entry) {
                None => found.push(unread(&format!("{id} in EXPERIMENTS.md names no date"))),
                Some(opened) if facts.now - opened > OPEN_DAYS * DAY_MS => found.push(failure(
                    format!(
                        "experiment {id} has been open for {}",
                        age(facts.now, opened)
                    ),
                    "settle it: `/retro` writes its verdict and moves it to harness/experiments",
                )),
                Some(_) => {}
            }
        }
        found
    })
}

/// How old the last retro may be.
const RETRO_DAYS: i64 = 10;

pub(super) fn retro(facts: &Facts) -> Vec<Finding> {
    let (settled, folders) = match (&facts.settled, &facts.retro_folders) {
        (Ok(settled), Ok(folders)) => (settled, folders),
        (Err(why), _) | (_, Err(why)) => return vec![unread(why)],
    };
    let results = settled
        .iter()
        .flat_map(|text| text.lines())
        .filter(|line| line.starts_with("- Result "))
        .filter_map(date);
    let what = match results.chain(folders.iter().copied()).max() {
        Some(last) if facts.now - last < RETRO_DAYS * DAY_MS => return Vec::new(),
        Some(last) => format!("the last retro was {} ago", age(facts.now, last)),
        None => "no retro has run".to_owned(),
    };
    vec![warning(what, "run `/retro`")]
}

pub(super) fn baselines(facts: &Facts) -> Vec<Finding> {
    read(&facts.models_used, |used| {
        let newest = |to: i64| {
            used.iter()
                .filter(|used| used.ended > to - DAY_MS && used.ended <= to)
                .filter_map(|used| Some((version(&used.model)?, used.model.as_str())))
                .max()
        };
        // The last day with a session, for a machine that was off a week ago.
        let week_ago = facts.now - 7 * DAY_MS;
        let earlier = used
            .iter()
            .map(|u| u.ended)
            .filter(|ended| *ended <= week_ago)
            .max();
        let (Some((now, model)), Some((then, old))) = (newest(facts.now), earlier.and_then(newest))
        else {
            return Vec::new();
        };
        if now <= then {
            return Vec::new();
        }
        vec![warning(
            format!("sessions now run on {model}; a week ago the newest was {old}"),
            "take new baselines: the retro skill's \"After a model change\" section",
        )]
    })
}

/// The most approval dialogs a day may have.
const DIALOGS: usize = 5;

pub(super) fn dialogs(facts: &Facts) -> Vec<Finding> {
    read(&facts.dialogs, |dialogs| {
        if *dialogs <= DIALOGS {
            return read(&facts.settings, |settings| {
                if logs_dialogs(settings) {
                    return Vec::new();
                }
                vec![warning(
                    "can't tell: no PermissionRequest hook logs the dialogs",
                    "add the hook that the hooks check misses",
                )]
            });
        }
        vec![failure(
            format!("{dialogs} approval dialogs opened in the last 24 hours"),
            "read their commands in the ledger's `dialog` events, and mend the text that asks for them",
        )]
    })
}

pub(super) fn fallbacks(facts: &Facts) -> Vec<Finding> {
    read(&facts.fallbacks, |fallbacks| {
        if fallbacks.is_empty() {
            return Vec::new();
        }
        let mut models = fallbacks.clone();
        models.sort();
        models.dedup();
        vec![warning(
            format!(
                "{} sessions or subagents of the last 24 hours have replies from an older model than they started on ({})",
                fallbacks.len(),
                models.join(", ")
            ),
            "review what they built with care, and run flagged work (auth, security) again on the model you chose",
        )]
    })
}
