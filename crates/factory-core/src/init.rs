//! `factory init`: the factory section it keeps in a repo's CLAUDE.md and AGENTS.md.
//!
//! The section sits between two marker lines. Everything outside them is the owner's, and init
//! never changes it: it replaces what is between the markers, or appends the section when there
//! are none.

/// The line that opens the factory section; a line starting with it counts as the marker.
pub const BEGIN: &str = "<!-- factory:begin: factory init writes this section; edit outside it -->";
/// The line that closes the factory section.
pub const END: &str = "<!-- factory:end -->";

/// What a marker line starts with, so a reworded opening line still counts as the marker.
const BEGIN_PREFIX: &str = "<!-- factory:begin";

/// What the factory section says about a repo.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Section {
    /// The command that says work is done; none until the setup skill names it.
    pub gate: Option<String>,
    /// The full verify, run once before a branch is pushed for review.
    pub verify: Option<String>,
    /// Whether the repo has a pre-push hook in `.githooks`.
    pub pre_push_hook: bool,
    /// Whether the repo declares stacks or devices in its `devlab.json`.
    pub lab: bool,
}

impl Section {
    /// The section's text, markers included, ending in a newline.
    pub fn render(&self) -> String {
        let command = |label: &str, value: &Option<String>, flag: &str| match value {
            Some(cmd) => format!("- {label}: `{cmd}`"),
            None => format!("- {label}: not named yet; name it with `factory init {flag} <cmd>`"),
        };
        let mut lines = vec![
            BEGIN.to_owned(),
            "## Factory".to_owned(),
            String::new(),
            command("Gate", &self.gate, "--gate"),
            command("Verify", &self.verify, "--verify"),
            "- Work is done when the gate passes. The verify is the full run: once, after review, before the push.".to_owned(),
            "- Hooks: the factory's hooks watch every tool call. A command they refuse says why: do what it says, never work around it.".to_owned(),
        ];
        if self.pre_push_hook {
            lines.push(
                "- The pre-push hook in `.githooks` runs the gate before every push; enable it with `git config core.hooksPath .githooks`.".to_owned(),
            );
        }
        lines.push(if self.lab {
            "- Lab: this repo declares its stacks or devices in `devlab.json`. Reach them only inside a devlab lease (`devlab help`).".to_owned()
        } else {
            "- Lab: this repo declares no stacks or devices, so it takes no devlab lease.".to_owned()
        });
        lines.push(END.to_owned());
        let mut text = lines.join("\n");
        text.push('\n');
        text
    }
}

/// The gate `text`'s factory section names, if it has a section that names one.
pub fn recorded_gate(text: &str) -> Option<String> {
    recorded(text, "- Gate: `")
}

/// The verify `text`'s factory section names, if it has a section that names one.
pub fn recorded_verify(text: &str) -> Option<String> {
    recorded(text, "- Verify: `")
}

fn recorded(text: &str, prefix: &str) -> Option<String> {
    let (start, end) = bounds(text).ok()??;
    text[start..end]
        .lines()
        .find_map(|line| line.strip_prefix(prefix)?.strip_suffix('`'))
        .map(str::to_owned)
}

/// The lab's name for the repo named `repo`: lowercase letters, digits and `-`, starting with a
/// letter, as `devlab.json` wants it.
pub fn project_name(repo: &str) -> String {
    let mapped: String = repo
        .chars()
        .map(|c| {
            let c = c.to_ascii_lowercase();
            if c.is_ascii_lowercase() || c.is_ascii_digit() {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = mapped.trim_start_matches(|c: char| !c.is_ascii_lowercase());
    let trimmed = trimmed.trim_end_matches('-');
    if trimmed.is_empty() {
        "repo".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Why a file's factory section can't be replaced safely.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Malformed(pub String);

/// `text` with its factory section replaced by `section`, or `section` appended after a blank
/// line when it has none. Refuses markers that don't make one section: an opening marker with
/// no closing one after it, a closing one alone, or more than one of either.
pub fn splice(text: &str, section: &str) -> Result<String, Malformed> {
    let Some((start, end)) = bounds(text)? else {
        let mut out = text.to_owned();
        if !out.is_empty() {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push('\n');
        }
        out.push_str(section);
        return Ok(out);
    };
    let mut out = String::with_capacity(text.len() + section.len());
    out.push_str(&text[..start]);
    out.push_str(section);
    out.push_str(&text[end..]);
    Ok(out)
}

/// The byte range of `text`'s factory section, its closing marker's line end included; none
/// when it has no markers.
fn bounds(text: &str) -> Result<Option<(usize, usize)>, Malformed> {
    let mut begins = Vec::new();
    let mut ends = Vec::new();
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let bare = line.trim_end_matches(['\n', '\r']).trim();
        if bare.starts_with(BEGIN_PREFIX) {
            begins.push(at);
        } else if bare == END {
            ends.push(at + line.len());
        }
        at += line.len();
    }
    match (begins.as_slice(), ends.as_slice()) {
        ([], []) => Ok(None),
        ([start], [end]) if start < end => Ok(Some((*start, *end))),
        ([_], [_]) => Err(Malformed(
            "its factory:end marker comes before factory:begin".to_owned(),
        )),
        (b, e) if b.len() > 1 || e.len() > 1 => Err(Malformed(
            "it has more than one factory:begin or factory:end marker".to_owned(),
        )),
        ([], _) => Err(Malformed(
            "it has a factory:end marker and no factory:begin".to_owned(),
        )),
        _ => Err(Malformed(
            "it has a factory:begin marker and no factory:end".to_owned(),
        )),
    }
}
