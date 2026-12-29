//! What each vendor's tokens cost at list price: one table, a row per harness, dated, with its
//! source. A session's usage is stored split the way the table prices it, so new prices need no
//! log read again.

use serde::{Deserialize, Serialize};

/// A prompt longer than this, in tokens, costs more on a model that prices long prompts apart.
const LONG_PROMPT: i64 = 100_000;

/// A model's list price, in dollars per million tokens.
#[derive(Clone, Copy, Debug)]
pub struct Price {
    pub family: &'static str,
    /// The version as a model's id writes it.
    pub version: &'static str,
    pub name: &'static str,
    pub input: f64,
    pub cache_write_5m: f64,
    pub cache_write_1h: f64,
    pub cache_read: f64,
    pub output: f64,
    /// How many times these prices a prompt over 100K tokens costs.
    pub long: f64,
}

/// One harness whose plan the report measures. A new harness is one row here, once its adapter
/// writes its sessions to the metrics store and its weekly readings to the usage history.
#[derive(Clone, Copy, Debug)]
pub struct Harness {
    /// Its name in the usage history and in `[plan.<name>]`.
    pub name: &'static str,
    /// The kinds its sessions have in the metrics store.
    pub kinds: &'static [&'static str],
    /// Where its vendor's prices come from.
    pub source: &'static str,
    /// The day they were read there.
    pub read_on: &'static str,
    /// The family an unknown model is priced as.
    pub fallback: &'static str,
    /// Each family's newest model first.
    pub prices: &'static [Price],
}

const CLAUDE: Harness = Harness {
    name: "claude",
    kinds: &["attended", "lead", "headless", "subagent"],
    source: "https://platform.claude.com/docs/en/about-claude/pricing.md",
    read_on: "2026-12-22",
    fallback: "opus",
    #[rustfmt::skip]
    prices: &[
        Price { family: "fable", version: "5-2", name: "Fable 5.2", input: 8.0, cache_write_5m: 10.0, cache_write_1h: 16.0, cache_read: 0.20, output: 40.0, long: 1.0 },
        Price { family: "opus", version: "5-6", name: "Opus 5.6", input: 4.0, cache_write_5m: 5.0, cache_write_1h: 8.0, cache_read: 0.20, output: 20.0, long: 1.0 },
        Price { family: "opus", version: "5-5", name: "Opus 5.5", input: 4.0, cache_write_5m: 5.0, cache_write_1h: 8.0, cache_read: 0.20, output: 20.0, long: 1.0 },
        Price { family: "sonnet", version: "5-6", name: "Sonnet 5.6", input: 2.0, cache_write_5m: 2.50, cache_write_1h: 4.0, cache_read: 0.10, output: 10.0, long: 1.0 },
        Price { family: "sonnet", version: "5-5", name: "Sonnet 5.5", input: 2.0, cache_write_5m: 2.50, cache_write_1h: 4.0, cache_read: 0.10, output: 10.0, long: 1.0 },
        Price { family: "haiku", version: "5-5", name: "Haiku 5.5", input: 0.10, cache_write_5m: 0.125, cache_write_1h: 0.20, cache_read: 0.01, output: 0.50, long: 5.0 },
    ],
};

/// Every harness whose plan the report measures. Codex and agy keep no prompt lengths, so their
/// prompts are priced as short ones. Google bills no cache writes apart, so one is an input.
pub const HARNESSES: [Harness; 3] = [
    CLAUDE,
    Harness {
        name: "codex",
        kinds: &["codex"],
        source: "https://developers.openai.com/api/docs/pricing",
        read_on: "2026-12-29",
        fallback: "gpt",
        #[rustfmt::skip]
        prices: &[
            Price { family: "gpt", version: "6.2-sol", name: "GPT-6.2 Sol", input: 2.0, cache_write_5m: 2.50, cache_write_1h: 5.0, cache_read: 0.10, output: 10.0, long: 1.0 },
        ],
    },
    Harness {
        name: "agy",
        kinds: &["agy"],
        source: "https://aistudio.google.com/docs/pricing",
        read_on: "2026-12-29",
        fallback: "gemini",
        #[rustfmt::skip]
        prices: &[
            Price { family: "gemini", version: "4-neon", name: "Gemini 4 Neon", input: 3.0, cache_write_5m: 3.0, cache_write_1h: 3.0, cache_read: 0.15, output: 15.0, long: 1.0 },
            Price { family: "gemini", version: "4-hydrogen", name: "Gemini 4 Hydrogen", input: 1.50, cache_write_5m: 1.50, cache_write_1h: 1.50, cache_read: 0.075, output: 7.50, long: 1.0 },
            Price { family: "gemini", version: "helium", name: "Gemini Helium", input: 1.50, cache_write_5m: 1.50, cache_write_1h: 1.50, cache_read: 0.075, output: 7.50, long: 1.0 },
            Price { family: "gemini", version: "3.8-flash", name: "Gemini 3.8 Flash", input: 0.75, cache_write_5m: 0.75, cache_write_1h: 0.75, cache_read: 0.075, output: 3.75, long: 1.0 },
        ],
    },
];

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
        self.join(all);
    }

    /// Adds the usage to the entry of `all` with its model and prompt length.
    pub(super) fn join(self, all: &mut Vec<Usage>) {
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

impl Price {
    /// What `usage` costs at this price, in dollars.
    pub fn cost(&self, usage: &Usage) -> f64 {
        let per_million = usage.input as f64 * self.input
            + usage.cache_read as f64 * self.cache_read
            + usage.cache_write_5m as f64 * self.cache_write_5m
            + usage.cache_write_1h as f64 * self.cache_write_1h
            + usage.output as f64 * self.output;
        per_million * if usage.long { self.long } else { 1.0 } / 1e6
    }
}

impl Harness {
    /// The family of the table `model` names, the first one named, in any case.
    fn family(&self, model: &str) -> Option<&'static str> {
        let model = model.to_ascii_lowercase();
        self.prices
            .iter()
            .filter_map(|p| model.find(p.family).map(|at| (at, p.family)))
            .min_by_key(|(at, _)| *at)
            .map(|(_, family)| family)
    }

    /// Whether `model` is of a family its vendor sells.
    pub fn sells(&self, model: &str) -> bool {
        self.family(model).is_some()
    }

    /// Where in `prices` the entry for `model` is, and whether it is the model's own: else it
    /// is its family's newest, else the fallback family's. `model` is an ID or a label, and a
    /// label may leave out the generation: `Gemini Neon (High)` is `gemini-4-neon-high`.
    pub fn entry(&self, model: &str) -> (usize, bool) {
        let family = self.family(model);
        let named = words(model);
        let names = |p: &Price, version: &[String]| {
            let own = [words(p.family), version.to_vec()].concat();
            Some(p.family) == family && named.windows(own.len()).any(|at| at == own)
        };
        let whole = |p: &Price| names(p, &words(p.version));
        let without_generation = |p: &Price| {
            let mut version = words(p.version);
            version.retain(|word| !word.starts_with(|c: char| c.is_ascii_digit()));
            !version.is_empty() && names(p, &version)
        };
        let own = self.prices.iter().position(whole);
        if let Some(own) = own.or_else(|| self.prices.iter().position(without_generation)) {
            return (own, true);
        }
        let family = family.unwrap_or(self.fallback);
        let newest = self.prices.iter().position(|p| p.family == family);
        (newest.unwrap_or(0), false)
    }
}

/// The words of a model's ID or label, in lower case: `gemini`, `3`, `8`, `flash` and `high` for
/// both `gemini-3.8-flash-high` and `Gemini 3.8 Flash (High)`.
fn words(name: &str) -> Vec<String> {
    name.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}

/// `"claude-sonnet-5-5"` → sonnet: a Claude model's family, the first one named; any other
/// model's whole name.
pub(super) fn family(model: &str) -> String {
    CLAUDE.family(model).unwrap_or(model).to_owned()
}

/// Whether sessions of `kind` ran outside Claude Code.
pub(super) fn outside_claude(kind: &str) -> bool {
    HARNESSES
        .iter()
        .any(|h| h.name != CLAUDE.name && h.kinds.contains(&kind))
}

/// Where Claude's prices come from, and the day they were read there.
pub(super) fn claude_source() -> (&'static str, &'static str) {
    (CLAUDE.source, CLAUDE.read_on)
}

/// The name of the entry a Claude `model` is priced as, and whether that is the model itself.
pub fn priced_as(model: &str) -> (&'static str, bool) {
    let (at, own) = CLAUDE.entry(model);
    (CLAUDE.prices[at].name, own)
}

/// What `usage` of Claude models costs at list price, in dollars.
pub fn cost(usage: &[Usage]) -> f64 {
    usage
        .iter()
        .map(|u| CLAUDE.prices[CLAUDE.entry(&u.model).0].cost(u))
        .sum()
}
