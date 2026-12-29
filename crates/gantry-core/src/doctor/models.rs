//! Models: the names the settings give them, their versions, and the replies a session holds.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

use super::harness::front_matter;
use super::{Doc, Facts, Finding, failure, read, unread, warning};
use crate::timestamp::Timestamp;
use crate::trial::names_max;

/// The names Claude Code resolves to a model itself.
const ALIASES: [&str; 8] = [
    "default", "best", "inherit", "opus", "sonnet", "haiku", "fable", "opusplan",
];

/// An agent definition or a skill whose front matter names max, as its effort or at the end of
/// its model's name.
fn at_max(doc: &Doc) -> Option<Finding> {
    let effort = front_matter(&doc.text, "effort");
    let model = front_matter(&doc.text, "model");
    let max = effort.iter().any(|effort| names_max(None, Some(effort)))
        || model.iter().any(|model| names_max(Some(model), None));
    max.then(|| {
        failure(
            format!("{} names max in its front matter", doc.name),
            "name the effort low, medium, high or xhigh",
        )
    })
}

pub(super) fn named(facts: &Facts) -> Vec<Finding> {
    let mut found = Vec::new();
    let mut names: Vec<(String, String)> = Vec::new();
    match facts.settings.as_deref().map(serde_json::from_str::<Value>) {
        Ok(Ok(settings)) => {
            let set = settings["modelSettings"].as_object();
            let models = set.into_iter().flatten().map(|(model, _)| model.clone());
            names.extend(models.map(|model| ("modelSettings".to_owned(), model)));
        }
        Ok(Err(e)) => found.push(unread(&format!("~/.claude/settings.json is not JSON: {e}"))),
        Err(why) => found.push(unread(why)),
    }
    found.extend(read(&facts.agents, |agents| {
        for agent in agents {
            let model = front_matter(&agent.text, "model");
            names.extend(model.into_iter().map(|model| (agent.name.clone(), model)));
        }
        agents.iter().filter_map(at_max).collect()
    }));
    found.extend(read(&facts.skills, |skills| {
        skills
            .iter()
            .filter_map(|skill| at_max(&skill.main))
            .collect()
    }));
    for configured in [&facts.review_models, &facts.trial_models] {
        found.extend(read(configured, |models| {
            names.extend(models.iter().cloned());
            Vec::new()
        }));
    }

    names.retain(|(_, model)| !ALIASES.contains(&bare(model)));
    if names.is_empty() {
        return found;
    }
    found.extend(read(&facts.catalog, |texts| {
        let sections = sections(texts);
        if sections.is_empty() {
            return vec![unread("Claude Code's model catalog lists no model")];
        }
        let judge = |(place, model): &(String, String)| {
            let fix = "name an alias such as `opus`, or a model of the catalog's main section";
            match sections.get(bare(model)).map(String::as_str) {
                Some("main") => None,
                Some(section) => Some(warning(
                    format!("{place} names `{model}`, which the catalog lists as {section}"),
                    fix,
                )),
                None => Some(failure(
                    format!("{place} names `{model}`, which the catalog does not list"),
                    fix,
                )),
            }
        };
        names.iter().filter_map(judge).collect()
    }));
    found
}

/// A model's name without the mark of its context window: `opus[1m]` is `opus`.
fn bare(model: &str) -> &str {
    model.split('[').next().unwrap_or(model)
}

/// Each model the catalog files list, with its section: `main` where any file has it there.
pub fn sections(texts: &[String]) -> BTreeMap<String, String> {
    let mut sections: BTreeMap<String, String> = BTreeMap::new();
    for text in texts {
        let catalog: Value = serde_json::from_str(text).unwrap_or_default();
        let models = catalog["catalog"]["config"]["models"].as_array();
        for model in models.into_iter().flatten() {
            if let (Some(id), Some(section)) = (model["id"].as_str(), model["section"].as_str()) {
                let kept = sections.entry(id.to_owned()).or_default();
                if kept != "main" {
                    section.clone_into(kept);
                }
            }
        }
    }
    sections
}

/// A Claude model's version, by which one is older than another: `claude-opus-5-6` is (5, 6),
/// `claude-opus-5` is (5, 0).
pub(super) fn version(model: &str) -> Option<(u32, u32)> {
    let name = bare(model).strip_prefix("claude-")?;
    // A date, such as the end of `claude-haiku-4-5-20251001`, is no part of it.
    let mut numbers = name
        .split('-')
        .filter(|part| part.len() <= 2)
        .filter_map(|part| part.parse().ok());
    Some((numbers.next()?, numbers.next().unwrap_or(0)))
}

/// Reads a session's log, line by line, for a reply from an older model than the one it started
/// on: what Claude Code's safeguards moved, unless the person changed the model.
pub struct Replies {
    since: i64,
    started: Option<(u32, u32)>,
    older: Option<String>,
}

#[derive(Deserialize)]
struct Reply {
    timestamp: Option<String>,
    message: Message,
}

#[derive(Deserialize)]
struct Message {
    model: String,
}

impl Replies {
    /// Counts the replies from `since` on, in milliseconds since the epoch.
    pub fn new(since: i64) -> Replies {
        Replies {
            since,
            started: None,
            older: None,
        }
    }

    pub fn feed(&mut self, line: &str) {
        if line.contains("<command-name>/model</command-name>") && !line.contains("tool_result") {
            self.started = None;
            return;
        }
        if !line.contains(r#""type":"assistant""#) {
            return;
        }
        let Ok(reply) = serde_json::from_str::<Reply>(line) else {
            return;
        };
        let Some(version) = version(&reply.message.model) else {
            return;
        };
        let started = *self.started.get_or_insert(version);
        let at = reply.timestamp.as_deref().and_then(Timestamp::parse);
        if version < started && at.is_some_and(|at| at.unix_millis() >= self.since) {
            self.older = Some(reply.message.model);
        }
    }

    /// The older model that replied last, if one did.
    pub fn older(self) -> Option<String> {
        self.older
    }
}
