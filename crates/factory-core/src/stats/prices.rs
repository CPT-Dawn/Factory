//! What Claude's tokens cost at list price: one table, dated, with its source. A session's
//! usage is stored split the way the table prices it, so new prices need no log read again.

use serde::{Deserialize, Serialize};

/// Where the prices come from.
pub const SOURCE: &str = "https://platform.claude.com/docs/en/about-claude/pricing.md";
/// The day they were read there.
pub const READ_ON: &str = "2026-12-22";

/// A prompt longer than this, in tokens, costs more on a model that prices long prompts apart.
const LONG_PROMPT: i64 = 100_000;

/// A model's list price, in dollars per million tokens.
struct Price {
    family: &'static str,
    /// The version as a model's id writes it.
    version: &'static str,
    name: &'static str,
    input: f64,
    cache_write_5m: f64,
    cache_write_1h: f64,
    cache_read: f64,
    output: f64,
    /// How many times these prices a prompt over [`LONG_PROMPT`] costs.
    long: f64,
}

/// Each family's newest model first.
#[rustfmt::skip]
const PRICES: [Price; 6] = [
    Price { family: "fable", version: "5-2", name: "Fable 5.2", input: 8.0, cache_write_5m: 10.0, cache_write_1h: 16.0, cache_read: 0.20, output: 40.0, long: 1.0 },
    Price { family: "opus", version: "5-6", name: "Opus 5.6", input: 4.0, cache_write_5m: 5.0, cache_write_1h: 8.0, cache_read: 0.20, output: 20.0, long: 1.0 },
    Price { family: "opus", version: "5-5", name: "Opus 5.5", input: 4.0, cache_write_5m: 5.0, cache_write_1h: 8.0, cache_read: 0.20, output: 20.0, long: 1.0 },
    Price { family: "sonnet", version: "5-6", name: "Sonnet 5.6", input: 2.0, cache_write_5m: 2.50, cache_write_1h: 4.0, cache_read: 0.10, output: 10.0, long: 1.0 },
    Price { family: "sonnet", version: "5-5", name: "Sonnet 5.5", input: 2.0, cache_write_5m: 2.50, cache_write_1h: 4.0, cache_read: 0.10, output: 10.0, long: 1.0 },
    Price { family: "haiku", version: "5-5", name: "Haiku 5.5", input: 0.10, cache_write_5m: 0.125, cache_write_1h: 0.20, cache_read: 0.01, output: 0.50, long: 5.0 },
];

/// The model an unknown family is priced as.
const FALLBACK: &str = "opus";

/// The tokens a session spent on one model, its long prompts apart: one entry of the metrics
/// store's `sessions.usage`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub model: String,
    /// Whether these requests' prompts were over 100K tokens.
    pub long: bool,
    pub input: i64,
    pub cache_read: i64,
    pub cache_write_5m: i64,
    pub cache_write_1h: i64,
    pub output: i64,
}

impl Usage {
    /// Adds one request to a session's usage, under its model and prompt length.
    pub(super) fn add_to(mut self, all: &mut Vec<Usage>) {
        let prompt = self.input + self.cache_read + self.cache_write_5m + self.cache_write_1h;
        self.long = prompt > LONG_PROMPT;
        let Some(sum) = all
            .iter_mut()
            .find(|u| u.model == self.model && u.long == self.long)
        else {
            all.push(self);
            return;
        };
        sum.input += self.input;
        sum.cache_read += self.cache_read;
        sum.cache_write_5m += self.cache_write_5m;
        sum.cache_write_1h += self.cache_write_1h;
        sum.output += self.output;
    }
}

/// `"claude-sonnet-5-5"` → sonnet: a model's family, the first one named.
pub(super) fn family(model: &str) -> String {
    ["fable", "opus", "sonnet", "haiku"]
        .iter()
        .filter_map(|f| model.find(f).map(|at| (at, *f)))
        .min_by_key(|(at, _)| *at)
        .map_or_else(|| model.to_owned(), |(_, f)| f.to_owned())
}

/// The table's entry for `model`, and whether it is the model's own: else it is its family's
/// newest, else Opus's.
fn price(model: &str) -> (&'static Price, bool) {
    let family = family(model);
    let is_version = |p: &Price| {
        model
            .split_once(&format!("{family}-{}", p.version))
            .is_some_and(|(_, rest)| !rest.starts_with(|c: char| c.is_ascii_digit()))
    };
    let newest_of = |family: &str| PRICES.iter().find(|p| p.family == family);
    if let Some(own) = PRICES.iter().find(|p| p.family == family && is_version(p)) {
        return (own, true);
    }
    let stand_in = newest_of(&family)
        .or_else(|| newest_of(FALLBACK))
        .unwrap_or(&PRICES[0]);
    (stand_in, false)
}

/// The name of the entry `model` is priced as, and whether that is the model itself.
pub fn priced_as(model: &str) -> (&'static str, bool) {
    let (price, own) = price(model);
    (price.name, own)
}

/// What `usage` costs at list price, in dollars.
pub fn cost(usage: &[Usage]) -> f64 {
    usage
        .iter()
        .map(|u| {
            let (p, _) = price(&u.model);
            let per_million = u.input as f64 * p.input
                + u.cache_read as f64 * p.cache_read
                + u.cache_write_5m as f64 * p.cache_write_5m
                + u.cache_write_1h as f64 * p.cache_write_1h
                + u.output as f64 * p.output;
            per_million * if u.long { p.long } else { 1.0 } / 1e6
        })
        .sum()
}
