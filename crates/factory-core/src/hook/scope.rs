//! Which variables have a value where each command of a line runs, as far as the line says.
//!
//! A value stays in the shell that gave it: each side of a pipe, a subshell, a command
//! substitution and a list in the background run in a child, and a `bash -c` sees only what was
//! exported to it.

use std::collections::{BTreeMap, BTreeSet};

use super::shell::{self, Invocation, Part};

/// The variables a shell has a value for, and those it exports to the programs it runs.
#[derive(Clone, Default)]
pub struct Values {
    /// By name; empty for a value the line doesn't say, such as one `read` gives.
    given: BTreeMap<String, String>,
    exported: BTreeSet<String>,
}

impl Values {
    /// Whether the variable has a value: one the line gave it, or HOME, which every session has.
    pub fn has(&self, name: &str) -> bool {
        name == "HOME" || self.given.contains_key(name)
    }

    /// The variables whose values the line says, with those values.
    pub fn said(&self) -> impl Iterator<Item = (&str, &str)> {
        self.given
            .iter()
            .filter(|(_, value)| !value.is_empty())
            .map(|(name, value)| (name.as_str(), value.as_str()))
    }

    /// Takes in the `NAME=value` words among `words`; an empty value is none.
    fn assign<'a>(&mut self, words: impl Iterator<Item = &'a str>) {
        for (name, value) in words
            .filter(|word| shell::is_assignment(word))
            .filter_map(|word| word.split_once('='))
        {
            if value.is_empty() {
                self.given.remove(name);
            } else {
                self.given.insert(name.to_owned(), value.to_owned());
            }
        }
    }

    /// Takes in variables that get a value the line doesn't say.
    fn gives<'a>(&mut self, names: impl IntoIterator<Item = &'a String>) {
        let given = names.into_iter().map(|name| (name.clone(), String::new()));
        self.given.extend(given);
    }

    /// What the program `call` runs sees when these values' shell runs it: what is exported and the
    /// assignments in front of the program, less those sudo or `env -i` drops.
    pub fn seen_by(&self, call: &Invocation<'_>) -> Values {
        let mut seen = Values::default();
        if call.cleared.is_none() {
            seen.given = self.given.clone();
            seen.given.retain(|name, _| self.exported.contains(name));
        }
        let kept = call.assignments.iter().skip(call.cleared.unwrap_or(0));
        seen.assign(kept.copied());
        seen.exported = seen.given.keys().cloned().collect();
        seen
    }
}

/// Follows the values from command to command.
pub struct Scope {
    pub now: Values,
    /// The list being read, inside those that `open` holds.
    list: List,
    open: Vec<List>,
}

/// A list of pipelines: the line itself, or what a subshell or a compound command such as a
/// `while` loop holds.
struct List {
    /// The values where the and-or list being read started, and its pipeline.
    and_or: Values,
    pipeline: Values,
    /// The pipeline has a `|`, so all of it runs in children.
    piped: bool,
    /// A command was read, so another right after it follows a `&&` or `||`.
    ended: bool,
    /// The values a child shell goes back to when it ends; none for what runs in this shell.
    outside: Option<Values>,
}

impl List {
    fn new(now: &Values, outside: Option<Values>) -> List {
        List {
            and_or: now.clone(),
            pipeline: now.clone(),
            piped: false,
            ended: false,
            outside,
        }
    }
}

/// The words that open a compound command, and those that close one.
const OPENERS: &[&str] = &["while", "until", "for", "select", "case", "if", "{"];
const CLOSERS: &[&str] = &["done", "esac", "fi", "}"];
/// The other words that come before a command in one.
const BETWEEN: &[&str] = &["do", "then", "else", "elif", "!", "time"];

/// The builtins that set the variables their `NAME=value` arguments name.
const DECLARE: &[&str] = &["export", "declare", "local", "readonly", "typeset"];

impl Scope {
    pub fn new(now: Values) -> Scope {
        Scope {
            list: List::new(&now, None),
            now,
            open: Vec::new(),
        }
    }

    /// Takes in a piece of the line that is no command.
    pub fn part(&mut self, part: &Part) {
        match part {
            Part::Command(_) => {}
            Part::Enter => {
                if self.list.ended {
                    self.end_pipeline();
                }
                self.open_list(Some(self.now.clone()));
            }
            // The `)` of a `case` pattern ends no child.
            Part::Leave if self.list.outside.is_none() => {}
            Part::Leave => self.close_list(),
            Part::Pipe => {
                self.now = self.list.pipeline.clone();
                self.list.piped = true;
                self.list.ended = false;
            }
            Part::Background => {
                self.now = self.list.and_or.clone();
                self.list.piped = false;
                self.end_list();
            }
            Part::Sequence => self.end_list(),
        }
    }

    /// Takes in where a command stands, before it runs.
    pub fn enter(&mut self, words: &[String]) {
        if self.list.ended {
            self.end_pipeline();
        }
        for word in words {
            if OPENERS.contains(&word.as_str()) {
                self.open_list(None);
            } else if CLOSERS.contains(&word.as_str()) {
                if self.list.outside.is_none() {
                    self.close_list();
                }
            } else if !BETWEEN.contains(&word.as_str()) {
                break;
            }
        }
    }

    /// Takes in the values a command gives to those after it. An assignment in front of a program
    /// sets its variable for that program alone.
    pub fn leave(&mut self, words: &[String]) {
        self.list.ended = true;
        let now = &mut self.now;
        match shell::invocation(words) {
            None => now.assign(words.iter().map(String::as_str)),
            Some(call) if DECLARE.contains(&call.program) => {
                now.assign(call.args.iter().map(String::as_str));
                let exports = call.program == "export"
                    || call
                        .args
                        .iter()
                        .any(|arg| arg.starts_with('-') && arg.contains('x'));
                if exports {
                    let names = call.args.iter().filter_map(|arg| arg.split('=').next());
                    now.exported
                        .extend(names.filter(|n| shell::is_name(n)).map(str::to_owned));
                }
            }
            Some(call) if call.program == "unset" => {
                for name in call.args {
                    now.given.remove(name);
                    now.exported.remove(name);
                }
            }
            Some(call) if matches!(call.program, "for" | "select") => {
                now.gives(call.args.first());
            }
            Some(call) if call.program == "read" => {
                now.gives(call.args.iter().filter(|arg| shell::is_name(arg)));
            }
            Some(_) => {}
        }
        // `${NAME:=value}`, wherever it stands.
        for expansion in words.iter().flat_map(|word| word.split("${").skip(1)) {
            if let Some((name, value)) = expansion.split_once(":=")
                && shell::is_name(name)
                && !value.starts_with('}')
            {
                now.given.entry(name.to_owned()).or_default();
            }
        }
    }

    fn open_list(&mut self, outside: Option<Values>) {
        let inner = List::new(&self.now, outside);
        self.open.push(std::mem::replace(&mut self.list, inner));
    }

    fn close_list(&mut self) {
        let Some(outer) = self.open.pop() else {
            return;
        };
        let closed = std::mem::replace(&mut self.list, outer);
        if let Some(outside) = closed.outside {
            self.now = outside;
            self.list.ended = false;
        }
    }

    fn end_pipeline(&mut self) {
        if self.list.piped {
            self.now = self.list.pipeline.clone();
        }
        self.list.pipeline = self.now.clone();
        self.list.piped = false;
        self.list.ended = false;
    }

    fn end_list(&mut self) {
        self.end_pipeline();
        self.list.and_or = self.now.clone();
    }
}
