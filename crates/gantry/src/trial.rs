//! `gantry trial pick`: the setting a ticket's builder runs on (spec #378), logged as its one
//! `trial-draw` event. It never blocks a dispatch: whatever fails, it answers the tier's default.

use gantry_core::event::Fields;
use gantry_core::tier::Tier;
use gantry_core::trial::{
    Clause, Draw, NO_EVIDENCE, Role, Setting, Ticket, Trial, builder_default,
};
use serde_json::Value;

use crate::config;
use crate::log;
use crate::output::{Done, Failure};
use crate::paths::Paths;
use crate::stats::trials;

pub fn pick(ticket: &Ticket, role: Role, tier: Tier, clause: Option<Clause>) -> Done {
    let (trial, better, config_error) = match find(role, tier) {
        Ok(Some((trial, better))) => (Some(trial), better, None),
        Ok(None) => (None, NO_EVIDENCE, None),
        Err(failure) => (None, NO_EVIDENCE, Some(failure.message)),
    };
    let default = trial
        .as_ref()
        .map_or_else(|| builder_default(tier), |trial| trial.default.clone());
    let mut pairs = vec![
        format!("repo={}", ticket.repo),
        format!("ticket={}", ticket.key),
        format!("role={role}"),
        format!("tier={tier}"),
    ];
    let draw = trial
        .as_ref()
        .map(|trial| (trial, trial.draw(&ticket.key, clause, better)));
    if let Some((
        trial,
        Draw::Drawn {
            setting,
            probability,
        },
    )) = draw
    {
        pairs.extend([
            "outcome=drawn".to_owned(),
            format!("trial={}", trial.name()),
            format!("setting={setting}"),
            format!("probability={probability}"),
        ]);
    } else if let Some(clause) = clause {
        pairs.extend([
            "outcome=clause".to_owned(),
            format!("setting={default}"),
            format!("clause={}", clause.as_str()),
        ]);
    } else {
        pairs.extend(["outcome=no-trial".to_owned(), format!("setting={default}")]);
    }
    match first(&pairs) {
        Ok((setting, event)) => answer(&setting, event, config_error),
        Err(failure) => answer(&default, Fields::new(), Some(failure.message)),
    }
}

/// The config's trial for `role` at `tier`, if it has one, and the chance that its challenger does
/// better.
fn find(role: Role, tier: Tier) -> Result<Option<(Trial, f64)>, Failure> {
    let paths = Paths::from_env()?;
    let mut trials = config::trials(&paths)?.into_iter();
    let trial = trials.find(|trial| (trial.role, trial.tier) == (role, tier));
    Ok(trial.map(|trial| {
        let better = trials::better(&paths, &trial);
        (trial, better)
    }))
}

/// The ticket's first event for the role, which is the one `pairs` make when the ledger holds
/// none yet, and its setting.
fn first(pairs: &[String]) -> Result<(Setting, Fields), Failure> {
    let landed = log::land_once_by(
        &Paths::from_env()?,
        "trial-draw",
        pairs,
        &["ticket", "role"],
    )?;
    let setting = Setting::parse(text(&landed.event, "setting")).map_err(|why| {
        Failure::precondition(format!("the trial-draw event in the ledger: {why}"))
    })?;
    Ok((setting, landed.event))
}

/// One line that starts with the model and the effort; with `--json` the event, and those two
/// and the harness apart. `error` says why there was no trial to draw from, or, with an empty
/// `event`, why none was logged.
fn answer(setting: &Setting, event: Fields, error: Option<String>) -> Done {
    let effort = setting.effort.as_str();
    let mut json = event.clone();
    json.insert("harness".to_owned(), setting.harness.as_str().into());
    json.insert("model".to_owned(), setting.model.as_str().into());
    json.insert("effort".to_owned(), effort.into());
    let why = match (text(&event, "outcome"), error) {
        ("drawn", _) => format!(
            "drawn with probability {} from {}",
            event.get("probability").unwrap_or(&Value::Null),
            text(&event, "trial")
        ),
        ("clause", _) => format!(
            "the default, kept out of trials: {}",
            text(&event, "clause")
        ),
        (_, Some(error)) => {
            let why = format!("the default, since {error}");
            json.insert("error".to_owned(), error.into());
            why
        }
        (_, None) => format!(
            "the default, no {} trial at {}",
            text(&event, "role"),
            text(&event, "tier")
        ),
    };
    Done::new(
        format!("{} {effort} on {}: {why}", setting.model, setting.harness),
        Value::Object(json),
    )
}

fn text<'a>(event: &'a Fields, key: &str) -> &'a str {
    event.get(key).and_then(Value::as_str).unwrap_or_default()
}
