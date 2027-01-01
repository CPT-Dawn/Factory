//! `gantry init`: the gantry section it keeps in a repo's CLAUDE.md and AGENTS.md.
//!
//! The section sits between two marker lines. Everything outside them is the owner's, and init
//! never changes it: it replaces what is between the markers, or appends the section when there
//! are none.

use crate::lab::config::ProjectConfig;

/// The line that opens the gantry section.
pub const BEGIN: &str = "<!-- gantry:begin: gantry init writes this section; edit outside it -->";
/// The line that closes the gantry section.
pub const END: &str = "<!-- gantry:end -->";
/// The marker lines of a section written before #387: init replaces it with its own.
const OLD_BEGIN: &str = "<!-- factory:begin: factory init writes this section; edit outside it -->";
const OLD_END: &str = "<!-- factory:end -->";

/// How a repo that only agents build is worked in. Every agent that opens the repo reads it, a
/// reviewer of another vendor too, which never sees the owner's own steering files.
const AGENT_FIRST: &str = "\
- Agent-first: agents write, review, land and maintain the code here. The owner decides what the product does and does not read the code, so what no check proves, nobody has checked. A rule that matters is a check whose failure says the fix, and prose holds only what a check can't.
- The next agent starts cold and copies the code it finds. Keep one way to do each thing: a change moves every caller, deletes the path it replaces, and corrects the docs and comments that describe it. Keep an old path only for released builds, saved data or outside users that need it, and say which.
- Tests: take the expected value from the spec, never from what the code returns, and see each new test fail without its change. Loosening, skipping or deleting a check to get to green needs a reason from the spec, in the commit.";

/// What the gantry section says about a repo.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Section {
    /// The command that says work is done; none until the setup skill names it.
    pub gate: Option<String>,
    /// The full verify, run once before a branch is pushed for review.
    pub verify: Option<String>,
    /// Whether the repo keeps a pre-push hook in `.githooks`.
    pub pre_push_hook: bool,
    /// Whether the repo declares stacks or devices in its `devlab.json`.
    pub lab: bool,
}

impl Section {
    /// The section's text, markers included, ending in a newline.
    pub fn render(&self) -> String {
        let command = |label: &str, value: &Option<String>, flag: &str| match value {
            Some(cmd) => format!("- {label}: {}", code_span(cmd)),
            None => format!("- {label}: not named yet; name it with `gantry init {flag} <cmd>`"),
        };
        let mut lines = vec![
            BEGIN.to_owned(),
            "## Gantry".to_owned(),
            String::new(),
            AGENT_FIRST.to_owned(),
            command("Gate", &self.gate, "--gate"),
            command("Verify", &self.verify, "--verify"),
            "- Work is done when the gate passes. The verify is the full run: once, after review, before the push.".to_owned(),
            "- Hooks: Gantry's hooks watch every tool call. A command they refuse says why: do what it says, never work around it.".to_owned(),
        ];
        if self.pre_push_hook {
            lines.push(
                "- The repo keeps a pre-push hook in `.githooks`; enable it with `git config core.hooksPath .githooks`.".to_owned(),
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

/// `cmd` as a Markdown code span that holds it whole: fenced by one more backtick than its
/// longest run of them, and padded with a space on each side when it has any.
fn code_span(cmd: &str) -> String {
    let longest = cmd
        .split(|c| c != '`')
        .map(str::len)
        .max()
        .unwrap_or_default();
    if longest == 0 {
        return format!("`{cmd}`");
    }
    let fence = "`".repeat(longest + 1);
    format!("{fence} {cmd} {fence}")
}

/// The command a code span from [`code_span`] holds.
fn from_code_span(span: &str) -> Option<&str> {
    let ticks = span.len() - span.trim_start_matches('`').len();
    if ticks == 0 || span.len() < 2 * ticks {
        return None;
    }
    let inner = span[ticks..].strip_suffix(&span[..ticks])?;
    if ticks == 1 {
        return Some(inner);
    }
    inner.strip_prefix(' ')?.strip_suffix(' ')
}

/// The gate `text`'s gantry section names, if it has a section that names one.
pub fn recorded_gate(text: &str) -> Option<String> {
    recorded(text, "- Gate: ")
}

/// The verify `text`'s gantry section names, if it has a section that names one.
pub fn recorded_verify(text: &str) -> Option<String> {
    recorded(text, "- Verify: ")
}

fn recorded(text: &str, prefix: &str) -> Option<String> {
    let (start, end) = bounds(text).ok()??;
    text[start..end]
        .lines()
        .find_map(|line| from_code_span(line.strip_prefix(prefix)?))
        .map(str::to_owned)
}

/// Whether a `devlab.json` declares something the lab lends: a stack, or devices (a device cap,
/// or ports reversed onto a device).
pub fn declares_lab(project: &ProjectConfig) -> bool {
    project.supabase.is_some()
        || project.max_devices_per_owner.is_some()
        || !project.reverse.is_empty()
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

/// The fence character and length a line opens or closes a fenced code block with: three or more
/// backticks or tildes, indented by at most three spaces.
fn fence_of(line: &str) -> Option<(char, usize)> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let mark = rest.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let len = rest.len() - rest.trim_start_matches(mark).len();
    (len >= 3).then_some((mark, len))
}

/// Why a file's gantry section can't be replaced safely.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Malformed(pub String);

/// `text` with its gantry section replaced by `section`, or `section` appended after a blank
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

/// Whether `text` imports AGENTS.md: a line that is `@AGENTS.md` alone, outside any fenced code
/// block, so Claude Code reads that file through it.
pub fn imports_agents(text: &str) -> bool {
    let mut fence: Option<(char, usize)> = None;
    for line in text.lines() {
        if let Some((mark, len)) = fence_of(line) {
            fence = match fence {
                None => Some((mark, len)),
                Some((open, need))
                    if open == mark && len >= need && line.trim().chars().all(|c| c == mark) =>
                {
                    None
                }
                open => open,
            };
        } else if fence.is_none() && line.trim() == "@AGENTS.md" {
            return true;
        }
    }
    false
}

/// `text` without its gantry section, every other byte as it was: init can't tell the blank
/// line [`splice`] put before the section from one the owner left, so it keeps both. Text with
/// no section comes back unchanged.
pub fn strip(text: &str) -> Result<String, Malformed> {
    let Some((start, end)) = bounds(text)? else {
        return Ok(text.to_owned());
    };
    Ok(format!("{}{}", &text[..start], &text[end..]))
}

/// The byte range of `text`'s gantry section, its closing marker's line end included; none
/// when it has no markers. A marker is a line that is exactly [`BEGIN`] or [`END`], or one of the
/// old two, outside any fenced code block, so an example of the markers in the owner's text is
/// never taken for one.
fn bounds(text: &str) -> Result<Option<(usize, usize)>, Malformed> {
    let mut begins = Vec::new();
    let mut ends = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let bare = line.trim_end_matches(['\n', '\r']);
        if let Some((mark, len)) = fence_of(bare) {
            fence = match fence {
                None => Some((mark, len)),
                Some((open, need))
                    if open == mark && len >= need && bare.trim().chars().all(|c| c == mark) =>
                {
                    None
                }
                open => open,
            };
        } else if fence.is_none() && [BEGIN, OLD_BEGIN].contains(&bare) {
            begins.push(at);
        } else if fence.is_none() && [END, OLD_END].contains(&bare) {
            ends.push(at + line.len());
        }
        at += line.len();
    }
    match (begins.as_slice(), ends.as_slice()) {
        ([], []) => Ok(None),
        ([start], [end]) if start < end => Ok(Some((*start, *end))),
        ([_], [_]) => Err(Malformed(
            "its gantry:end marker comes before gantry:begin".to_owned(),
        )),
        (b, e) if b.len() > 1 || e.len() > 1 => Err(Malformed(
            "it has more than one gantry:begin or gantry:end marker".to_owned(),
        )),
        ([], _) => Err(Malformed(
            "it has a gantry:end marker and no gantry:begin".to_owned(),
        )),
        _ => Err(Malformed(
            "it has a gantry:begin marker and no gantry:end".to_owned(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn section() -> String {
        Section {
            gate: Some("make".to_owned()),
            ..Section::default()
        }
        .render()
    }

    #[test]
    fn an_agents_import_line_is_found_outside_fences_only() {
        assert!(imports_agents("# Mine\n\n@AGENTS.md\n"));
        assert!(imports_agents("@AGENTS.md\r\nmore\n"));
        assert!(imports_agents("see\n  @AGENTS.md  \n"));
        assert!(!imports_agents("run `@AGENTS.md` here\n"));
        assert!(!imports_agents("```md\n@AGENTS.md\n```\n"));
        assert!(!imports_agents("@AGENTS.md.bak\n"));
    }

    #[test]
    fn stripping_removes_the_section_and_every_other_byte_stays() {
        let appended = splice("# Mine\n\nKeep.\n", &section()).expect("splice");
        assert_eq!(strip(&appended), Ok("# Mine\n\nKeep.\n\n".to_owned()));
        assert_eq!(
            strip(&format!("@AGENTS.md\n\n{}", section())),
            Ok("@AGENTS.md\n\n".to_owned())
        );

        let middle = format!("a\n\n{}\nb\n", section());
        assert_eq!(strip(&middle), Ok("a\n\n\nb\n".to_owned()));

        assert_eq!(strip(&section()), Ok(String::new()));
        assert_eq!(strip("plain\n"), Ok("plain\n".to_owned()));
        assert!(strip(&format!("{BEGIN}\n")).is_err());
    }

    #[test]
    fn markers_in_a_fenced_example_are_the_owners_text() {
        let text = format!("# Mine\n\n```md\n{BEGIN}\nexample\n{END}\n```\n");

        let out = splice(&text, &section()).expect("a fenced example is no section");

        assert_eq!(out, format!("{text}\n{}", section()));
    }

    #[test]
    fn a_line_that_only_starts_like_a_marker_is_not_one() {
        let text = "<!-- gantry:beginning -->\nnotes\n<!-- gantry:end -->\n";

        assert_eq!(
            splice(text, &section()),
            Err(Malformed(
                "it has a gantry:end marker and no gantry:begin".to_owned()
            ))
        );
    }

    #[test]
    fn a_command_with_backticks_reads_back_as_written() {
        for cmd in ["make", "echo `date`", "``x`", "a `` b"] {
            let text = Section {
                gate: Some(cmd.to_owned()),
                ..Section::default()
            }
            .render();

            assert_eq!(recorded_gate(&text).as_deref(), Some(cmd), "{text}");
        }
    }
}
