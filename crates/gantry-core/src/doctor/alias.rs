//! What still calls Gantry by its name of before #387, which stays an alias of the binary until
//! nothing does.

use regex::Regex;
use serde_json::Value;

use super::harness::{Cli, commands_of, quoted_runs, runs};
use super::{Facts, Finding, read, warning};
use crate::name::OLD_COMMAND;

/// The files of one place, a repo or a folder of programs, that call the old name.
pub struct Callers {
    pub place: String,
    pub files: Vec<String>,
}

/// Tells the files that call the old name from those that only have the word.
pub struct OldCalls {
    commands: Vec<String>,
    call: Regex,
}

impl OldCalls {
    /// For the commands of `gantry`.
    #[allow(clippy::unwrap_used)] // the pattern is a constant but for the commands' own names
    pub fn of(gantry: &Cli) -> OldCalls {
        let commands: Vec<String> = gantry.commands.iter().map(|c| c.name.clone()).collect();
        // "the factory daemon" is what a comment calls it, and only its unit runs that command,
        // by the binary's path.
        let said: Vec<&str> = commands
            .iter()
            .map(String::as_str)
            .filter(|name| *name != "daemon")
            .collect();
        let call = Regex::new(&format!(
            r#"(?m)(?:^|[^\w./-]){OLD_COMMAND}["']?\s+(?:--json\s+)?(?:{})\b|["']{OLD_COMMAND}["']|bin/{OLD_COMMAND}(?:[^\w/-]|$)|command -v {OLD_COMMAND}\b"#,
            said.join("|")
        ))
        .unwrap();
        OldCalls { commands, call }
    }

    /// Whether the file at `path` in a repo, with this `text`, calls the old name. Markdown calls
    /// it by the code it quotes, and only where an agent or a person takes commands from it: any
    /// other is a record of what was run.
    pub fn in_file(&self, path: &str, text: &str) -> bool {
        if !path.ends_with(".md") {
            return self.call.is_match(text);
        }
        is_instruction(path)
            && quoted_runs(text).iter().any(|(program, args)| {
                program == OLD_COMMAND
                    && args
                        .iter()
                        .find(|arg| !arg.starts_with('-'))
                        .is_some_and(|command| self.commands.contains(command))
            })
    }
}

/// Whether the Markdown file at `path` tells its reader what to run.
fn is_instruction(path: &str) -> bool {
    let (folders, name) = path.rsplit_once('/').unwrap_or(("", path));
    ["AGENTS.md", "CLAUDE.md", "README.md"].contains(&name)
        || folders
            .split('/')
            .any(|folder| folder == "agents" || folder.ends_with("skills"))
}

pub(super) fn callers(facts: &Facts) -> Vec<Finding> {
    let fix = format!(
        "call `gantry` there; once nothing calls `{OLD_COMMAND}`, remove the link ~/.local/bin/{OLD_COMMAND}"
    );
    // What the hooks check can't read, it says.
    let settings = facts.settings.as_deref().unwrap_or_default();
    let settings: Value = serde_json::from_str(settings).unwrap_or_default();
    let mut found: Vec<Finding> = commands_of(&settings)
        .iter()
        .filter(|hook| {
            runs(hook.command)
                .iter()
                .any(|(program, _)| program == OLD_COMMAND)
        })
        .map(|hook| {
            warning(
                format!("the {} hook still calls `{}`", hook.event, hook.command),
                &fix,
            )
        })
        .collect();
    found.extend(read(&facts.old_callers, |places| {
        places
            .iter()
            .filter(|place| !place.files.is_empty())
            .map(|Callers { place, files }| {
                warning(
                    format!("{place} still calls `{OLD_COMMAND}`: {}", files.join(", ")),
                    &fix,
                )
            })
            .collect()
    }));
    found
}
