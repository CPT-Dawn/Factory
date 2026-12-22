//! The hooks' own words: a `factory …` or `devlab …` command a refusal or a hint names is one the
//! CLI has, so an agent that does what the text says is not refused a second time.

use std::path::Path;

use crate::support::Sandbox;

/// The sources whose string literals are what the hooks say, from this crate's root.
const SOURCES: &[&str] = &["src/hook.rs", "../factory-core/src/hook.rs"];
const RULES: &str = "../factory-core/src/hook";

/// The words that follow a command's name in a sentence and are no part of the command, as in
/// "runs factory wait from a loop".
const PROSE: &[&str] = &["from"];

/// Every string literal of the hooks' sources.
fn hook_texts() -> Vec<String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let rules = std::fs::read_dir(root.join(RULES))
        .unwrap()
        .map(|entry| entry.unwrap().path());
    SOURCES
        .iter()
        .map(|source| root.join(source))
        .chain(rules)
        .flat_map(|path| literals(&std::fs::read_to_string(&path).unwrap()))
        .collect()
}

/// The string literals of a Rust source, comments left out. An escape keeps only what follows
/// its backslash, which is all a command's words need.
fn literals(source: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = source;
    while let Some(c) = rest.chars().next() {
        if rest.starts_with("//") {
            rest = rest.split_once('\n').map_or("", |(_, after)| after);
        } else if rest.starts_with("'\"'") {
            rest = &rest[3..];
        } else if rest.starts_with("'\\") {
            // An escaped character, such as '\'' or '\\'.
            rest = &rest[3..];
        } else if c == '"' {
            let mut text = String::new();
            let mut chars = rest[1..].char_indices();
            let mut end = rest.len();
            while let Some((at, c)) = chars.next() {
                match c {
                    '"' => {
                        end = at + 2;
                        break;
                    }
                    '\\' => text.extend(chars.next().map(|(_, escaped)| escaped)),
                    c => text.push(c),
                }
            }
            found.push(text);
            rest = &rest[end..];
        } else {
            rest = &rest[c.len_utf8()..];
        }
    }
    found
}

/// The commands `text` names, each as its words: `factory` or `devlab` and what follows, up to
/// the punctuation that ends it.
fn named(text: &str) -> Vec<Vec<&str>> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut commands = Vec::new();
    for (at, word) in words.iter().enumerate() {
        if !matches!(word.trim_start_matches('`'), "factory" | "devlab") {
            continue;
        }
        let mut command = Vec::new();
        for word in &words[at..] {
            let bare = word.trim_matches(|c: char| !c.is_alphanumeric() && !"-<>{}".contains(c));
            command.push(bare);
            if !word.ends_with(bare) {
                break;
            }
        }
        if command.len() > 1 {
            commands.push(command);
        }
    }
    commands
}

/// The subcommands a clap help text lists.
fn subcommands(help: &str) -> Vec<&str> {
    help.lines()
        .skip_while(|line| *line != "Commands:")
        .skip(1)
        .take_while(|line| !line.is_empty())
        .filter_map(|line| line.split_whitespace().next())
        .collect()
}

/// The start of `command` the CLI does not have, up to the first word it does not know: a
/// subcommand its help does not list, or an option. None when it has the command.
fn missing(sandbox: &Sandbox, command: &[&str]) -> Option<String> {
    let upto = |at: usize| Some(command[..=at].join(" "));
    let help_of = |args: &[&str]| {
        let out = sandbox.factory(args);
        assert_eq!(out.code, 0, "{args:?}: {out:?}");
        out.stdout
    };
    if command[0] == "devlab" {
        // One line: `factory lab: acquire, run, …, watch; usage in <file>`.
        let help = help_of(&["lab", "help"]);
        let has = help
            .split([':', ';'])
            .nth(1)
            .is_some_and(|verbs| verbs.split(',').any(|verb| verb.trim() == command[1]));
        return if has { None } else { upto(1) };
    }
    let mut path = Vec::new();
    let mut help = help_of(&["--help"]);
    for (at, word) in command.iter().enumerate().skip(1) {
        if word.starts_with('-') {
            if !help
                .split_whitespace()
                .any(|w| w.trim_end_matches(',') == *word)
            {
                return upto(at);
            }
            continue;
        }
        let known = subcommands(&help);
        if known.is_empty() || PROSE.contains(word) {
            // The rest is the command's own arguments, or the sentence.
            return None;
        }
        if !known.contains(word) {
            return upto(at);
        }
        path.push(*word);
        help = help_of(&[&path[..], &["--help"]].concat());
    }
    None
}

fn missing_in(sandbox: &Sandbox, texts: &[String]) -> Vec<String> {
    texts
        .iter()
        .flat_map(|text| named(text))
        .filter_map(|command| missing(sandbox, &command))
        .collect()
}

#[test]
fn every_command_the_hook_texts_name_is_one_the_cli_has() {
    let texts = hook_texts();
    // The reader sees the texts at all: the wait refusal names a command.
    assert!(
        texts
            .iter()
            .any(|text| named(text) == [["factory", "wait"]]),
        "no text names factory wait"
    );
    assert_eq!(missing_in(&Sandbox::new(), &texts), [""; 0]);
}

#[test]
fn a_text_that_names_a_command_the_cli_lacks_is_caught() {
    let sandbox = Sandbox::new();
    for (text, lacks) in [
        // The wait refusal as it read before #329.
        (
            "this script runs a second factory wait; one wait per REPL call, or factory wait lead --any.",
            Some("factory wait lead"),
        ),
        ("run `factory lead spawn` instead", Some("factory lead")),
        (
            "factory status --nope says why",
            Some("factory status --nope"),
        ),
        ("release it with devlab let-go.", Some("devlab let-go")),
        ("runs factory wait from a loop", None),
        (
            "wait with factory wait ci <pr>, or `factory status --json`.",
            None,
        ),
        ("release it with devlab release --lease <id>.", None),
        ("the factory: a file", None),
    ] {
        let found = missing_in(&sandbox, &[text.to_owned()]);
        assert_eq!(found, Vec::from_iter(lacks.map(str::to_owned)), "{text}");
    }
}
