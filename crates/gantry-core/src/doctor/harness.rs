//! The harness Claude Code loads: its hooks, its skills and agents, and the commands they quote.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::{Facts, Finding, failure, pattern, read, unread};
use crate::hook::shell::{Part, invocation, parts};
use crate::name::is_command;

/// The machine's files, as a check asks for one a settings file or a doc names.
pub trait Files {
    /// Whether `name` is a program: a path to a file, or a name on the PATH.
    fn program(&self, name: &str) -> bool;
    /// Whether `path`, absolute or under `~` or `$HOME`, exists.
    fn exists(&self, path: &str) -> bool;
}

/// A text file, by the name a finding calls it.
pub struct Doc {
    pub name: String,
    pub text: String,
}

/// An installed skill: its SKILL.md and the other Markdown files beside it.
pub struct Skill {
    pub name: String,
    pub main: Doc,
    pub others: Vec<Doc>,
}

/// A command line tool and the commands under it.
#[derive(Clone)]
pub struct Cli {
    pub name: String,
    pub commands: Vec<Cli>,
}

impl Cli {
    /// The first of `args` that should name a command here and names none, after the ones that
    /// do; None when all do, or a placeholder stands where the rest would.
    fn unknown(&self, args: &[String]) -> Option<String> {
        let mut at = self;
        let mut path = self.name.clone();
        for arg in args {
            if at.commands.is_empty() || arg.contains(['…', '[', '$', '*']) || arg.contains("...")
            {
                return None;
            }
            if arg.starts_with('-') {
                continue;
            }
            path = format!("{path} {arg}");
            match at.commands.iter().find(|command| command.name == *arg) {
                Some(command) => at = command,
                None => return Some(path),
            }
        }
        None
    }
}

/// The commands a line of shell runs, each as its program and arguments.
pub(super) fn runs(line: &str) -> Vec<(String, Vec<String>)> {
    parts(line)
        .into_iter()
        .filter_map(|part| match part {
            Part::Command(words) => {
                let run = invocation(&words)?;
                Some((run.program.to_owned(), run.args.to_vec()))
            }
            _ => None,
        })
        .collect()
}

/// The first of `line`'s commands that one of `clis` doesn't have.
fn missing_command(line: &str, clis: &[Cli]) -> Option<String> {
    runs(line).iter().find_map(|(program, args)| {
        clis.iter()
            .find(|cli| cli.name == *program)
            .and_then(|cli| cli.unknown(args))
    })
}

/// The events Gantry answers, the hook each calls, and the matcher it needs, if one.
const WIRED: [(&str, &str, Option<&str>); 6] = [
    ("PreToolUse", "pre-tool", None),
    ("PermissionRequest", "permission-request", None),
    ("PostToolUse", "post-tool", None),
    ("SubagentStop", "subagent-stop", None),
    ("StopFailure", "stop-failure", None),
    ("SessionStart", "after-compact", Some("compact")),
];

/// The tools the pre-tool rules read, so its matcher must let each of them through.
const GUARDED: [&str; 7] = [
    "Bash",
    "Monitor",
    "REPL",
    "Edit",
    "Write",
    "NotebookEdit",
    "Agent",
];

const SETTINGS: &str = "~/.claude/settings.json";

/// Programs that run the file their first argument names.
const INTERPRETERS: [&str; 9] = [
    "bash", "sh", "zsh", "dash", "bun", "node", "python3", "python", "perl",
];

/// What a shell runs without a file of that name.
const BUILTINS: [&str; 14] = [
    "[", "[[", ".", ":", "cd", "echo", "eval", "exec", "exit", "export", "read", "set", "source",
    "test",
];

pub(super) fn hooks(facts: &Facts) -> Vec<Finding> {
    read(&facts.settings, |text| {
        let settings: Value = match serde_json::from_str(text) {
            Ok(settings) => settings,
            Err(e) => {
                return vec![failure(
                    format!("{SETTINGS} is not JSON ({e}), so no hook runs"),
                    "mend the file at that line",
                )];
            }
        };
        let hooks = commands_of(&settings);
        let mut found = Vec::new();
        for (event, name, matcher) in WIRED {
            found.extend(unwired(&hooks, event, name, matcher));
        }
        found.extend(unguarded(&hooks));
        for hook in &hooks {
            found.extend(unrunnable(hook, facts));
        }
        found
    })
}

/// Whether the settings have the hook that logs approval dialogs.
pub(super) fn logs_dialogs(settings: &str) -> bool {
    let settings: Value = serde_json::from_str(settings).unwrap_or_default();
    commands_of(&settings)
        .iter()
        .any(|hook| hook.event == "PermissionRequest" && hook.calls("permission-request"))
}

/// One command hook of the settings.
pub(super) struct Hook<'a> {
    pub(super) event: &'a str,
    matcher: &'a str,
    pub(super) command: &'a str,
    blocks: bool,
}

impl Hook<'_> {
    fn calls(&self, name: &str) -> bool {
        runs(self.command).iter().any(|(program, args)| {
            is_command(program) && args.iter().take(2).eq(["hook", name].iter())
        })
    }

    /// Whether its matcher lets `source` through, as Claude Code reads one: none and `*` let
    /// all through, names split by `|` or `,` list them, and anything else is a regex.
    fn matches(&self, source: &str) -> bool {
        let listed = |c: char| c.is_ascii_alphanumeric() || "_- ,|".contains(c);
        match self.matcher {
            "" | "*" => true,
            list if list.chars().all(listed) => {
                list.split(['|', ',']).any(|name| name.trim() == source)
            }
            // A pattern this can't read is let through: it may well be right.
            pattern => Regex::new(pattern).map_or(true, |regex| regex.is_match(source)),
        }
    }
}

pub(super) fn commands_of(settings: &Value) -> Vec<Hook<'_>> {
    let mut hooks = Vec::new();
    for (event, groups) in settings["hooks"].as_object().into_iter().flatten() {
        for group in groups.as_array().into_iter().flatten() {
            for hook in group["hooks"].as_array().into_iter().flatten() {
                if let Some(command) = hook["command"].as_str() {
                    hooks.push(Hook {
                        event,
                        matcher: group["matcher"].as_str().unwrap_or_default(),
                        command,
                        blocks: hook["onFailure"] == "block",
                    });
                }
            }
        }
    }
    hooks
}

/// What is wrong with how `event` calls `gantry hook <name>`.
fn unwired(hooks: &[Hook], event: &str, name: &str, matcher: Option<&str>) -> Option<Finding> {
    let on = matcher.map_or_else(String::new, |m| format!(" with the matcher `{m}`"));
    let mut calls = hooks
        .iter()
        .filter(|hook| {
            hook.event == event && hook.calls(name) && matcher.is_none_or(|m| hook.matches(m))
        })
        .peekable();
    if calls.peek().is_none() {
        return Some(failure(
            format!("no {event} hook{on} calls `gantry hook {name}`"),
            format!("add a command hook for {event}{on} in {SETTINGS} that runs it"),
        ));
    }
    (event == "PreToolUse" && calls.any(|hook| !hook.blocks)).then(|| {
        failure(
            "the PreToolUse hook lets a call through when it fails to run",
            format!("set `\"onFailure\": \"block\"` on it in {SETTINGS}"),
        )
    })
}

/// The tools the pre-tool hook rules on that none of its matchers lets through. Without the
/// hook there is no matcher to judge: [`unwired`] says so.
fn unguarded(hooks: &[Hook]) -> Option<Finding> {
    let pre_tool: Vec<&Hook> = hooks
        .iter()
        .filter(|hook| hook.event == "PreToolUse" && hook.calls("pre-tool"))
        .collect();
    if pre_tool.is_empty() {
        return None;
    }
    let left_out: Vec<&str> = GUARDED
        .into_iter()
        .filter(|tool| !pre_tool.iter().any(|hook| hook.matches(tool)))
        .collect();
    (!left_out.is_empty()).then(|| {
        failure(
            format!(
                "the PreToolUse matcher of `gantry hook pre-tool` leaves out {}",
                left_out.join(", ")
            ),
            format!("set its matcher to `{}` in {SETTINGS}", GUARDED.join("|")),
        )
    })
}

/// What a hook's command names that isn't there: a program, a script or a `gantry` command.
fn unrunnable(hook: &Hook, facts: &Facts) -> Option<Finding> {
    let missing = missing_command(hook.command, &facts.clis).or_else(|| {
        parts(hook.command).into_iter().find_map(|part| {
            let Part::Command(words) = part else {
                return None;
            };
            absent(&words, facts.files)
        })
    })?;
    Some(failure(
        format!(
            "the {} hook runs `{missing}`, which does not exist",
            hook.event
        ),
        format!("restore it, or take the hook out of {SETTINGS}"),
    ))
}

fn absent(words: &[String], files: &dyn Files) -> Option<String> {
    let run = invocation(words)?;
    // The program as written: `invocation` gives only its last part.
    let written = &words[words.len() - run.args.len() - 1];
    if !BUILTINS.contains(&run.program) && !files.program(written) {
        return Some(written.clone());
    }
    if !INTERPRETERS.contains(&run.program) {
        return None;
    }
    let script = run
        .args
        .iter()
        .find(|arg| !arg.starts_with('-') && *arg != "run")?;
    let is_path = script.contains('/') && !script.contains(char::is_whitespace);
    (is_path && !files.exists(script)).then(|| script.clone())
}

/// The value of `key` in a Markdown file's front matter, a list as its items.
pub(super) fn front_matter(text: &str, key: &str) -> Vec<String> {
    let mut lines = text.lines();
    if lines.next() != Some("---") {
        return Vec::new();
    }
    let mut lines = lines
        .take_while(|line| *line != "---")
        .skip_while(|line| line.split_once(':').is_none_or(|(name, _)| name != key));
    let Some((_, inline)) = lines.next().and_then(|line| line.split_once(':')) else {
        return Vec::new();
    };
    let items = lines.map_while(|line| line.trim_start().strip_prefix("- "));
    inline
        .trim()
        .trim_matches(['[', ']'])
        .split(',')
        .chain(items)
        .map(|item| item.trim().trim_matches(['"', '\'']).to_owned())
        .filter(|item| !item.is_empty())
        .collect()
}

/// A skill's name in quotes or backticks.
const NAME: &str = r#"["`]/?([a-z0-9][a-z0-9:-]*)["`]"#;

/// The skills `text` tells its reader to call by name: the ones it hands the Skill tool, and
/// each one it calls "the `x` skill".
fn called_skills(text: &str) -> BTreeSet<String> {
    static CALLS: LazyLock<[Regex; 3]> = LazyLock::new(|| {
        [
            pattern(&format!(
                "Skill tool[^.\"`\\n]*? (?:with|for) {NAME}(?:(?:, and |, | and ){NAME})*"
            )),
            pattern(&format!("{NAME} through the Skill tool")),
            pattern(&format!("[Tt]he {NAME} skill\\b")),
        ]
    });
    static ONE: LazyLock<Regex> = LazyLock::new(|| pattern(NAME));
    CALLS
        .iter()
        .flat_map(|call| call.find_iter(text))
        .flat_map(|call| ONE.captures_iter(call.as_str()))
        .map(|name| name[1].to_owned())
        .collect()
}

pub(super) fn skills(facts: &Facts) -> Vec<Finding> {
    let mut found = read(&facts.broken_links, |links| {
        let dead = |link: &String| {
            failure(
                format!("the link {link} leads nowhere"),
                "point it at the file again, or remove it",
            )
        };
        links.iter().map(dead).collect()
    });
    let skills = match &facts.skills {
        Ok(skills) => skills,
        Err(why) => {
            found.push(unread(why));
            return found;
        }
    };
    let mut known: BTreeSet<&str> = skills.iter().map(|skill| skill.name.as_str()).collect();
    // The skills Claude Code brings itself are no files here; the settings name some.
    let settings = facts.settings.as_deref().unwrap_or_default();
    let settings: Value = serde_json::from_str(settings).unwrap_or_default();
    let named = settings["skillOverrides"].as_object();
    known.extend(named.into_iter().flatten().map(|(name, _)| name.as_str()));
    // A name with a colon is a plugin's or a server's, which only Claude Code can look up.
    let missing = |name: &String| !name.contains(':') && !known.contains(name.as_str());

    found.extend(read(&facts.agents, |agents| {
        let mut found = Vec::new();
        for agent in agents {
            for skill in front_matter(&agent.text, "skills")
                .iter()
                .filter(|n| missing(n))
            {
                found.push(failure(
                    format!(
                        "{} preloads the skill `{skill}`, which does not exist",
                        agent.name
                    ),
                    "install the skill, or take it off the agent's list",
                ));
            }
        }
        found
    }));
    for skill in skills {
        for called in called_skills(&skill.main.text)
            .iter()
            .filter(|n| missing(n))
        {
            found.push(failure(
                format!(
                    "{} calls the skill `{called}`, which does not exist",
                    skill.main.name
                ),
                "install the skill, or change the text that calls it",
            ));
        }
    }
    found
}

/// The code `text` quotes: each span in backticks, and each line of a fenced block.
fn quoted_code(text: &str) -> Vec<&str> {
    static SPAN: LazyLock<Regex> = LazyLock::new(|| pattern("`([^`]+)`"));
    let mut code = Vec::new();
    let mut fenced = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        } else if fenced {
            code.push(line);
        } else {
            let spans = SPAN.captures_iter(line).filter_map(|span| span.get(1));
            code.extend(spans.map(|span| span.as_str()));
        }
    }
    code
}

/// `code` with an ellipsis for each `<placeholder>`, which would read as a redirection.
fn unplaced(code: &str) -> Cow<'_, str> {
    static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| pattern("<[A-Za-z][^<>]*>"));
    PLACEHOLDER.replace_all(code, "…")
}

/// The commands the code `text` quotes runs.
pub(super) fn quoted_runs(text: &str) -> Vec<(String, Vec<String>)> {
    let code = quoted_code(text);
    code.iter().flat_map(|code| runs(&unplaced(code))).collect()
}

pub(super) fn commands(facts: &Facts) -> Vec<Finding> {
    let look = |doc: &Doc| -> Vec<Finding> {
        let missing: BTreeSet<String> = quoted_code(&doc.text)
            .into_iter()
            .filter(|code| facts.clis.iter().any(|cli| code.contains(&cli.name)))
            .filter_map(|code| missing_command(&unplaced(code), &facts.clis))
            .collect();
        missing
            .into_iter()
            .map(|command| {
                failure(
                    format!("{} quotes `{command}`, which does not exist", doc.name),
                    "change the text to the command that replaced it, or take it out",
                )
            })
            .collect()
    };
    let mut found = read(&facts.instructions, look);
    found.extend(read(&facts.agents, |agents| {
        agents.iter().flat_map(look).collect()
    }));
    found.extend(read(&facts.skills, |skills| {
        let docs = skills.iter().flat_map(|s| s.others.iter().chain([&s.main]));
        docs.flat_map(look).collect()
    }));
    found
}
