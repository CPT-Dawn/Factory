//! Which changed files are screens, and whether the evidence shows somebody looked at them.

use regex::Regex;

use crate::review::{self, Place};
use crate::tier;

/// The most paths a refusal names before it counts the rest.
const NAMED: usize = 3;

/// The paths a repo calls screens. A test file is never one.
#[derive(Debug, Default)]
pub struct Screens(Vec<Regex>);

impl Screens {
    pub fn new(patterns: &[String]) -> Result<Screens, regex::Error> {
        let patterns = patterns.iter().map(|pattern| Regex::new(pattern));
        patterns.collect::<Result<_, _>>().map(Screens)
    }

    pub fn holds(&self, path: &str) -> bool {
        !tier::is_test(path) && self.0.iter().any(|pattern| pattern.is_match(path))
    }
}

/// Whether a review's evidence must show its changed screens: a ticket's first round, no fix
/// round, light review, spec review or review outside a ticket.
pub fn checked(label: &str, has_previous: bool) -> bool {
    matches!(Place::of(label), Place::Round { .. })
        && review::round(label, has_previous) == 1
        && !review::is_spec(label)
}

/// Checks that somebody looked at the changed `screens`, by the `evidence` kept at `file`: it
/// names an image, each one it names is there, or an `unshown: <why>` line names each screen.
/// A refusal is one line, whose start `factory stats` tells a refused review by.
pub fn looked_at(
    screens: &[&str],
    evidence: &str,
    file: &str,
    is_there: impl Fn(&str) -> bool,
) -> Result<(), String> {
    if screens.is_empty() {
        return Ok(());
    }
    let images = Images::named_in(evidence, is_there);
    if !images.missing.is_empty() {
        return Err(format!(
            "no screenshot at {}, which {file} names; name each image by a path that is there, whole or from the top of the repo",
            list(&images.missing)
        ));
    }
    if images.found {
        return Ok(());
    }
    let unshown: Vec<&str> = evidence
        .lines()
        .filter(|line| says_why(line, screens))
        .collect();
    let left: Vec<&str> = screens
        .iter()
        .copied()
        .filter(|screen| !unshown.iter().any(|line| line.contains(screen)))
        .collect();
    if left.is_empty() {
        return Ok(());
    }
    Err(format!(
        "no screenshot of a changed screen: {} (a screen by factory.toml); look at it, then name its image's path in {file}, or a line `unshown: <why>` with the screen's path",
        list(&left)
    ))
}

/// Whether `line` is an `unshown: <why>` whose why says more than the screens' paths.
fn says_why(line: &str, screens: &[&str]) -> bool {
    line.split_once("unshown:").is_some_and(|(_, why)| {
        let why = screens
            .iter()
            .fold(why.to_owned(), |why, screen| why.replace(screen, ""));
        why.contains(char::is_alphanumeric)
    })
}

/// The images a text names.
#[derive(Default)]
struct Images<'a> {
    /// One of them is there.
    found: bool,
    missing: Vec<&'a str>,
}

impl<'a> Images<'a> {
    fn named_in(text: &'a str, is_there: impl Fn(&str) -> bool) -> Images<'a> {
        let mut images = Images::default();
        for line in text.lines() {
            for (at, span) in line.split('`').enumerate() {
                // Only a path in backticks can hold a space.
                if at % 2 == 1 && is_image(span) && is_there(span) {
                    images.found = true;
                    continue;
                }
                let apart = |c: char| c.is_whitespace() || "\"'<>|,;".contains(c);
                for word in span.split(apart) {
                    // A Markdown link's target.
                    let word = word.rsplit("](").next().unwrap_or(word);
                    let word = word.trim_end_matches(['.', ':', ')', ']', '*', '_', '!', '?']);
                    let bare = word.trim_start_matches(['(', '[', '*', '_']);
                    if !is_image(bare) {
                        continue;
                    }
                    // A folder's own name may start with a bracket.
                    if is_there(word) || is_there(bare) {
                        images.found = true;
                    } else if !images.missing.contains(&bare) {
                        images.missing.push(bare);
                    }
                }
            }
        }
        images
    }
}

fn is_image(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.').is_some_and(|(stem, extension)| {
        let extension = extension.to_ascii_lowercase();
        !stem.is_empty() && matches!(extension.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif")
    })
}

/// The first [`NAMED`] of `paths`, and how many more there are.
fn list(paths: &[&str]) -> String {
    let named = paths[..paths.len().min(NAMED)].join(", ");
    match paths.len().saturating_sub(NAMED) {
        0 => named,
        more => format!("{named} and {more} more"),
    }
}
