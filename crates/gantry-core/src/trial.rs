//! Trials: a role and tier's default setting against one challenger, on real tickets (spec
//! #378). The draw is fixed by the ticket's key, so a ticket sent out again runs as before.

use std::fmt;

use sha2::{Digest, Sha256};

use crate::review;
use crate::tier::Tier;

/// Who a trial draws a setting for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Builder,
    Reviewer,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Builder => "builder",
            Role::Reviewer => "reviewer",
        }
    }

    pub fn parse(word: &str) -> Result<Role, String> {
        [Role::Builder, Role::Reviewer]
            .into_iter()
            .find(|role| role.as_str() == word)
            .ok_or_else(|| format!("{word:?} is no role; name builder or reviewer"))
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The efforts a trial may run, one step apart each. Max is none of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effort {
    Low,
    Medium,
    High,
    Xhigh,
}

impl Effort {
    const ALL: [Effort; 4] = [Effort::Low, Effort::Medium, Effort::High, Effort::Xhigh];

    pub fn as_str(self) -> &'static str {
        match self {
            Effort::Low => "low",
            Effort::Medium => "medium",
            Effort::High => "high",
            Effort::Xhigh => "xhigh",
        }
    }

    fn parse(word: &str) -> Option<Effort> {
        Effort::ALL
            .into_iter()
            .find(|effort| effort.as_str() == word)
    }

    fn steps_to(self, other: Effort) -> u8 {
        (self as u8).abs_diff(other as u8)
    }
}

/// A harness, a model and an effort, written `harness:model:effort`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Setting {
    pub harness: String,
    pub model: String,
    pub effort: Effort,
}

/// The CLIs Gantry runs work through.
const HARNESSES: [&str; 3] = ["agy", "codex", "claude"];

impl Setting {
    pub fn parse(text: &str) -> Result<Setting, String> {
        let parts: Vec<&str> = text.split(':').collect();
        let [harness, model, effort] = parts[..] else {
            return Err(format!("{text:?} is not \"harness:model:effort\""));
        };
        if !HARNESSES.contains(&harness) {
            return Err(format!(
                "{text:?} names no harness; start it with {}",
                HARNESSES.join(", ")
            ));
        }
        if model.is_empty() {
            return Err(format!("{text:?} names no model"));
        }
        let (_, level) = family_and_level(model);
        if names_max(Some(model), Some(effort)) {
            return Err(format!("{text:?} names max, which no trial draws"));
        }
        let effort = Effort::parse(effort).ok_or_else(|| {
            format!("{text:?} names no effort; end it with low, medium, high or xhigh")
        })?;
        if let Some(level) = level.filter(|level| level != effort.as_str()) {
            return Err(format!(
                "{text:?} names the effort {level} in its model and {} after it; name one",
                effort.as_str()
            ));
        }
        Ok(Setting {
            harness: harness.to_owned(),
            model: model.to_owned(),
            effort,
        })
    }
}

impl fmt::Display for Setting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{}:{}",
            self.harness,
            self.model,
            self.effort.as_str()
        )
    }
}

/// Whether `effort`, or the level `model`'s name ends in, is max, which nothing runs at (the
/// owner's rule). The effort the owner picks for their own session is not asked about here.
pub fn names_max(model: Option<&str>, effort: Option<&str>) -> bool {
    let level = model.and_then(named_effort);
    let mut named = effort.into_iter().chain(level.as_deref());
    named.any(|level| level.eq_ignore_ascii_case("max"))
}

/// The effort `model`'s name ends in, as `high` in `gemini-3.8-flash-high`.
pub fn named_effort(model: &str) -> Option<String> {
    family_and_level(model).1
}

/// A model's name without the effort it may end in, and that effort: `gemini-4-neon` and
/// `high` for both the ID `gemini-4-neon-high` and the label `Gemini 4 Neon (High)`.
fn family_and_level(model: &str) -> (String, Option<String>) {
    let model = model.to_ascii_lowercase();
    let mut words: Vec<&str> = model
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let level = words
        .pop_if(|word| *word == "max" || Effort::parse(word).is_some())
        .map(str::to_owned);
    (words.join("-"), level)
}

/// The setting a builder runs on at `tier` while no trial names a default: what the
/// `implement-spec` skill dispatches at when it has no reason for another.
pub fn builder_default(tier: Tier) -> Setting {
    let (model, effort) = match tier {
        Tier::Trivial => ("sonnet", Effort::Medium),
        Tier::Hard | Tier::Standard | Tier::Spec => ("opus", Effort::Medium),
    };
    Setting {
        harness: "claude".to_owned(),
        model: model.to_owned(),
        effort,
    }
}

/// A ticket as the draws know it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ticket {
    /// Its key, `owner/repo#12`, which fixes what it draws.
    pub key: String,
    /// Its repo's name without the owner, as the ledger's events give it.
    pub repo: String,
}

impl Ticket {
    /// The ticket `owner/repo#12` or an issue URL names. A bare number names none.
    pub fn parse(text: &str) -> Result<Ticket, String> {
        let url = review::issue_ref(text).unwrap_or_default();
        url.strip_prefix("https://github.com/")
            .and_then(|path| path.split_once("/issues/"))
            .and_then(|(slug, number)| {
                let (_, repo) = slug.split_once('/')?;
                Some(Ticket {
                    key: format!("{slug}#{number}"),
                    repo: repo.to_owned(),
                })
            })
            .ok_or_else(|| "name the ticket as owner/repo#12 or by its issue URL".to_owned())
    }
}

/// The least share of tickets either setting of a trial keeps, from 5% to 50%.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LowestShare(f64);

impl LowestShare {
    pub fn percent(percent: f64) -> Result<LowestShare, String> {
        if (5.0..=50.0).contains(&percent) {
            Ok(LowestShare(percent / 100.0))
        } else {
            Err(format!("lowest_percent is {percent}; give it from 5 to 50"))
        }
    }
}

impl Default for LowestShare {
    fn default() -> LowestShare {
        LowestShare(0.2)
    }
}

/// The chance that the challenger does better, as long as no outcome says otherwise.
pub const NO_EVIDENCE: f64 = 0.5;

/// How certain a trial's verdict has to be: the chance that no reading of its report, however
/// many there are, calls two equal settings different.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Proof(f64);

impl Proof {
    /// What a trial at `tier` asks for when the config doesn't say.
    pub fn of(tier: Tier) -> Proof {
        Proof(if tier == Tier::Hard { 0.99 } else { 0.95 })
    }

    /// A hard tier's has to be stronger than the other tiers' own.
    pub fn percent(percent: f64, tier: Tier) -> Result<Proof, String> {
        let least = if tier == Tier::Hard { 96.0 } else { 80.0 };
        if (least..=99.9).contains(&percent) {
            Ok(Proof(percent / 100.0))
        } else {
            Err(format!(
                "proof_percent is {percent}; give it from {least} to 99.9 at {tier}"
            ))
        }
    }

    /// The certainty, from 0 to 1.
    pub fn share(self) -> f64 {
        self.0
    }
}

/// A default and one challenger, for one role and one tier.
#[derive(Clone, Debug, PartialEq)]
pub struct Trial {
    pub role: Role,
    pub tier: Tier,
    pub default: Setting,
    pub challenger: Setting,
    pub lowest: LowestShare,
    pub proof: Proof,
}

/// What a ticket draws from a trial.
#[derive(Clone, Debug, PartialEq)]
pub enum Draw<'a> {
    /// This setting, which it had this probability to draw.
    Drawn {
        setting: &'a Setting,
        probability: f64,
    },
    /// Nothing: the clause keeps it on the default.
    KeptOut(Clause),
}

impl Trial {
    /// The trial, unless its settings are one model more than one effort step apart.
    pub fn new(
        role: Role,
        tier: Tier,
        default: Setting,
        challenger: Setting,
        lowest: LowestShare,
    ) -> Result<Trial, String> {
        let one_model = family_and_level(&default.model).0 == family_and_level(&challenger.model).0;
        if one_model && default.effort.steps_to(challenger.effort) > 1 {
            return Err(format!(
                "{challenger} is more than one effort step from {default}; name the next effort"
            ));
        }
        Ok(Trial {
            role,
            tier,
            default,
            challenger,
            lowest,
            proof: Proof::of(tier),
        })
    }

    /// The trial as a draw's event names it, beside its role and tier.
    pub fn name(&self) -> String {
        format!("{} vs {}", self.default, self.challenger)
    }

    /// The challenger's share of tickets, given the chance from 0 to 1 that it does better than
    /// the default. That chance is its share, as far as both settings keep the lowest one.
    /// A NaN is taken for [`NO_EVIDENCE`].
    pub fn share(&self, better: f64) -> f64 {
        let better = if better.is_nan() { NO_EVIDENCE } else { better };
        better.clamp(self.lowest.0, 1.0 - self.lowest.0)
    }

    /// The setting `ticket` runs on, `better` being the evidence [`Trial::share`] takes. The
    /// key names the repo too, as `owner/repo#12`, since repos share ticket numbers.
    pub fn draw(&self, ticket: &str, clause: Option<Clause>, better: f64) -> Draw<'_> {
        if let Some(clause) = clause {
            return Draw::KeptOut(clause);
        }
        let share = self.share(better);
        if self.place(ticket) < share {
            Draw::Drawn {
                setting: &self.challenger,
                probability: share,
            }
        } else {
            Draw::Drawn {
                setting: &self.default,
                probability: 1.0 - share,
            }
        }
    }

    /// Where `ticket` falls in this trial, from 0 up to 1, evenly spread over tickets.
    fn place(&self, ticket: &str) -> f64 {
        let Trial {
            role,
            tier,
            default,
            challenger,
            ..
        } = self;
        let key = format!("{role}\n{tier}\n{default}\n{challenger}\n{ticket}");
        let hash = Sha256::digest(key.as_bytes());
        let first = u32::from_be_bytes([hash[0], hash[1], hash[2], hash[3]]);
        f64::from(first) / 2_f64.powi(32)
    }
}

/// The work spec #378 keeps out of every trial.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clause {
    Access,
    Money,
    Locking,
    Migration,
    Diagnosis,
    Spec,
}

impl Clause {
    pub const ALL: [Clause; 6] = [
        Clause::Access,
        Clause::Money,
        Clause::Locking,
        Clause::Migration,
        Clause::Diagnosis,
        Clause::Spec,
    ];

    /// The tag a ticket carries for it.
    pub fn as_str(self) -> &'static str {
        match self {
            Clause::Access => "access",
            Clause::Money => "money",
            Clause::Locking => "locking",
            Clause::Migration => "migration",
            Clause::Diagnosis => "diagnosis",
            Clause::Spec => "spec",
        }
    }

    pub fn parse(tag: &str) -> Option<Clause> {
        Clause::ALL
            .into_iter()
            .find(|clause| clause.as_str() == tag)
    }
}

impl fmt::Display for Clause {
    /// The clause in the spec's words.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Clause::Access => "sign-in and access rules",
            Clause::Money => "money",
            Clause::Locking => "locking and concurrent writes",
            Clause::Migration => "migrations that change or delete rows",
            Clause::Diagnosis => "diagnoses with no known cause",
            Clause::Spec => "spec reviews",
        })
    }
}
