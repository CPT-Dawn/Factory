//! What Antigravity's own log says about a run: whether its terminal sandbox started; which of
//! its models take an `--effort`; and which models `agy models` lists.
//!
//! agy logs, klog style, to the file its `--log-file` names. With `--sandbox` in effect it logs
//! `Print mode: enabling terminal sandbox for this session` at startup (agy 1.5, established
//! by a real `agy -p` run, #29). Where the host can't run the sandbox it logs `Terminal sandbox
//! unavailable: <why>` and goes on without it, so `--sandbox` alone proves nothing.

/// What a run's log says about its sandbox.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sandbox {
    /// It started, and nothing says it was unavailable.
    Started,
    /// agy said it is unavailable, for this reason.
    Unavailable(String),
    /// The log never says it started.
    Unknown,
}

/// The line agy logs when its sandbox starts.
const STARTED: &str = "enabling terminal sandbox for this session";

/// What agy logs, in its own words, when the sandbox is unavailable, lowercased.
const UNAVAILABLE: [&str; 3] = [
    "terminal sandbox unavailable",
    "terminal sandbox is unavailable",
    "terminal sandbox is not available",
];

/// What `log`, agy's log of one run, says about its sandbox. A sign that it was unavailable
/// wins over one that it started.
pub fn sandbox(log: &str) -> Sandbox {
    let unavailable = log.lines().find(|line| {
        let line = line.to_lowercase();
        UNAVAILABLE.iter().any(|said| line.contains(said))
    });
    if let Some(line) = unavailable {
        // A klog line's message follows its header's `] `.
        let message = line.split_once("] ").map_or(line, |(_, message)| message);
        let lower = message.to_lowercase();
        let why = match lower.find("unavailable: ") {
            Some(at) => &message[at + "unavailable: ".len()..],
            None => message,
        };
        return Sandbox::Unavailable(why.trim().to_owned());
    }
    if log.lines().any(|line| line.contains(STARTED)) {
        Sandbox::Started
    } else {
        Sandbox::Unknown
    }
}

/// Whether agy takes an `--effort` for `model`, an ID such as `gemini-3.8-flash-high` or a label
/// such as `Gemini 3.8 Flash (High)`. A Gemini Flash model carries its level in its name, and
/// agy refuses an effort for it: "--effort is not supported for model gemini-3.8-flash-high"
/// (2026-12-02, #148). Every other model takes one.
pub fn takes_effort(model: &str) -> bool {
    !model
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| word.eq_ignore_ascii_case("flash"))
}

/// A model `agy models` lists: its ID, which `--model` takes, and its label.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub id: String,
    pub label: String,
}

/// The models in `agy models`' answer: one tab-separated row per model, its ID and its label
/// (agy 1.5, 2026-12-04). A line without a tab, such as its `Fetching available models...`,
/// is no model.
pub fn listed(text: &str) -> Vec<Listed> {
    text.lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(id, label)| (id.trim(), label.trim()))
        .filter(|(id, _)| !id.is_empty() && !id.contains(char::is_whitespace))
        .map(|(id, label)| Listed {
            id: id.to_owned(),
            label: label.to_owned(),
        })
        .collect()
}

/// Whether agy, listing `listed`, knows `model`: a listed ID or label, or a family whose
/// listed IDs carry their level after it (`gemini-4-neon` for `gemini-4-neon-high`). Case
/// is not compared.
pub fn knows(listed: &[Listed], model: &str) -> bool {
    let model = model.trim().to_ascii_lowercase();
    !model.is_empty()
        && listed.iter().any(|known| {
            let id = known.id.to_ascii_lowercase();
            id == model
                || known.label.eq_ignore_ascii_case(&model)
                || id
                    .strip_prefix(model.as_str())
                    .is_some_and(|rest| rest.starts_with('-'))
        })
}

/// The families a trivial review leads with, lightest first: Flash while agy lists it, else
/// Hydrogen, which took Flash's place in agy's list (#174).
const LIGHT_FAMILIES: [&str; 2] = ["flash", "hydrogen"];
/// The levels of a light family, in the order a trivial review takes them: high, as Flash
/// high was (#148).
const LIGHT_LEVELS: [&str; 3] = ["high", "medium", "low"];

/// The light Gemini model a trivial review leads with, of those agy lists: the first family of
/// [`LIGHT_FAMILIES`] it lists, at the first level of [`LIGHT_LEVELS`] it lists, else that
/// family's first. None when agy lists no light family.
pub fn light(listed: &[Listed]) -> Option<&Listed> {
    LIGHT_FAMILIES.iter().find_map(|family| {
        let words = |model: &&Listed| {
            model
                .id
                .to_ascii_lowercase()
                .split('-')
                .any(|word| word == *family)
        };
        let of_family: Vec<&Listed> = listed.iter().filter(words).collect();
        LIGHT_LEVELS
            .iter()
            .find_map(|level| {
                of_family
                    .iter()
                    .find(|model| {
                        model
                            .id
                            .to_ascii_lowercase()
                            .ends_with(&format!("-{level}"))
                    })
                    .copied()
            })
            .or_else(|| of_family.first().copied())
    })
}
