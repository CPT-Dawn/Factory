//! The reviewer a ticket's review draws from a trial (spec #378). Round 1 draws by the ticket's key,
//! and its fix rounds stay with that setting. Whatever fails here, the tier's chain runs as it is.

use gantry_adapters::gh::Gh;
use gantry_adapters::reviewer::AgyModels;
use gantry_core::review::{Drawn, Lead, logged_issue};
use gantry_core::tier::Tier;
use gantry_core::trial::{Draw, Role, Ticket};
use serde_json::Value;

use crate::config::{self, ReviewSetup, Step};
use crate::paths::Paths;
use crate::review::ledger_text;
use crate::stats::trials::better;

/// The review that asks.
pub struct Ask<'a> {
    pub lead: Lead<'a>,
    pub repo: &'a str,
    pub tier: Tier,
    /// The ticket's issue, as gh is asked for it.
    pub issue: Option<&'a str>,
}

/// What the review draws, or round 1 drew before it, with the step that runs it; none when the
/// trials leave it to its chain. The error says why a review a trial would take has no draw.
pub fn drawn(
    ask: &Ask<'_>,
    paths: &Paths,
    setup: &ReviewSetup,
    agy: &dyn AgyModels,
) -> Result<Option<(Drawn, Step)>, String> {
    let drawn = match ask.lead {
        Lead::Chain => None,
        Lead::Stays { prefix } => round_1(paths, ask.repo, prefix)?
            .as_ref()
            .and_then(Drawn::of_event),
        Lead::Draws => first_round(ask, paths, setup, agy)?,
    };
    let Some(drawn) = drawn else {
        return Ok(None);
    };
    let step = setup.step_of(ask.tier, &drawn.setting, agy)?;
    Ok(Some((drawn, step)))
}

/// The event of the last round 1 of `prefix` in `repo` that ended with a report.
pub fn round_1(paths: &Paths, repo: &str, prefix: &str) -> Result<Option<Value>, String> {
    let first = format!("{prefix}-r1");
    Ok(events(paths, "review")?.into_iter().rfind(|event| {
        event["repo"] == repo && event["label"] == *first && event["outcome"] == "ok"
    }))
}

fn first_round(
    ask: &Ask<'_>,
    paths: &Paths,
    setup: &ReviewSetup,
    agy: &dyn AgyModels,
) -> Result<Option<Drawn>, String> {
    let trials = config::trials(paths).map_err(|e| e.message)?;
    let Some(trial) = trials
        .into_iter()
        .find(|trial| (trial.role, trial.tier) == (Role::Reviewer, ask.tier))
    else {
        return Ok(None);
    };
    let issue = ask
        .issue
        .ok_or("the review names no ticket issue; give its spec as owner/repo#12")?;
    // GitHub's own spelling of the issue, so every review of a ticket has one key.
    let url = Gh
        .issue_url(issue)
        .map_err(|e| format!("gh gave no URL for issue {issue}: {e}"))?;
    let ticket = Ticket::parse(&url)?;
    if !admitted(&ticket.key, ask.tier, paths)? {
        return Ok(None);
    }
    // Both have to run: a trial with one setting left would compare nothing.
    for setting in [&trial.default, &trial.challenger] {
        setup.step_of(ask.tier, setting, agy)?;
    }
    // The share may have moved since the ticket drew, as when its round 1 runs again.
    let before = events(paths, "review")?.into_iter().find_map(|event| {
        let named = logged_issue(&event)?;
        let own = Ticket::parse(named).map_or_else(
            |_| event["repo"] == ask.repo && ticket.key.ends_with(&format!("#{named}")),
            |of| of.key.eq_ignore_ascii_case(&ticket.key),
        );
        let drawn = Drawn::of_event(&event).filter(|drawn| own && drawn.trial == trial.name())?;
        (event["tier"] == ask.tier.to_string()).then_some(drawn)
    });
    if before.is_some() {
        return Ok(before);
    }
    Ok(match trial.draw(&ticket.key, None, better(paths, &trial)) {
        Draw::Drawn {
            setting,
            probability,
        } => Some(Drawn {
            trial: trial.name(),
            setting: setting.clone(),
            probability,
        }),
        Draw::KeptOut(_) => None,
    })
}

/// Whether the ticket's `trial-draw` events let its review draw: none may name a clause, and a
/// hard ticket needs one, as without it nobody has said that no clause holds.
fn admitted(ticket: &str, tier: Tier, paths: &Paths) -> Result<bool, String> {
    let picks: Vec<Value> = events(paths, "trial-draw")?
        .into_iter()
        .filter(|event| {
            let picked = event["ticket"].as_str();
            picked.is_some_and(|picked| picked.eq_ignore_ascii_case(ticket))
        })
        .collect();
    let kept_out = picks.iter().any(|pick| pick["outcome"] == "clause");
    Ok(!kept_out && (tier != Tier::Hard || !picks.is_empty()))
}

/// The ledger's events of type `kind`, oldest first.
fn events(paths: &Paths, kind: &str) -> Result<Vec<Value>, String> {
    let text = ledger_text(&paths.state.join("events.jsonl")).map_err(|e| e.message)?;
    Ok(text
        .lines()
        .filter(|line| line.contains(kind))
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|event| event["type"] == kind)
        .collect())
}
