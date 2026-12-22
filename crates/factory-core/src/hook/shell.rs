//! Reading a shell command line closely enough to know which commands it runs.
//!
//! This is no shell: it splits on the operators that start a new command, honours quotes and
//! backslashes, and leaves expansions alone. That is enough for a hook that must tell
//! `npm install` from `git commit -m "no npm here"`.

use std::collections::BTreeMap;

/// One simple command: its words, with quotes and escapes resolved.
pub type Words = Vec<String>;

/// A piece of a command line: a simple command, or where a child shell starts or ends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    Command(Words),
    /// A subshell, command substitution or `bash -c` starts: a `cd` inside stays inside.
    Enter,
    /// The innermost child that started ends.
    Leave,
    /// `|`: the commands on both sides each run in a child.
    Pipe,
    /// `&`: the and-or list before it runs in a child, in the background.
    Background,
    /// `;` or a new line: the next and-or list starts.
    Sequence,
}

/// What a word holds in place of a command substitution's output, which the line does not say.
pub(crate) const SUBSTITUTION: &str = "$(…)";

/// A command line read into its parts, with what the text of a word no longer says once its
/// quotes are gone.
#[derive(Default)]
pub struct Line {
    pub parts: Vec<Part>,
    /// The marks of each word that has any, by (part, word).
    marks: BTreeMap<(usize, usize), Marks>,
    /// The command substitutions the shell runs that [`parts`] leaves as text, by the part they
    /// come with.
    scripts: Vec<(usize, Line)>,
}

/// What the shell expands in a word.
#[derive(Default)]
struct Marks {
    /// The variable it starts with, as [`Line::variable_root`] gives it.
    root: Option<String>,
    /// Where in its text, in bytes, each `$` stands that this shell expands: one in single quotes
    /// or after a backslash is not among them.
    expanded: Vec<usize>,
}

impl Line {
    /// The variable word `word` of the command at `part` starts with when a slash follows it, as
    /// in `"$D"/x`: such a path starts at `/` when the variable is empty. None when it cannot be
    /// empty there, as in `${D:?}/x` or `${D:-/tmp}/x`.
    pub fn variable_root(&self, part: usize, word: usize) -> Option<&str> {
        self.marks.get(&(part, word))?.root.as_deref()
    }

    /// The command substitutions that run with `part` and that [`parts`] leaves as text: those in
    /// double quotes, and in the body of a here-document whose delimiter is not quoted.
    pub fn scripts(&self, part: usize) -> impl Iterator<Item = &Line> {
        self.scripts
            .iter()
            .filter(move |(at, _)| *at == part)
            .map(|(_, script)| script)
    }

    /// The text word `word` of the command at `part` has once this shell expanded it, as far as
    /// the line says: a variable that `has` a value stands as `…`, and one without stays as it
    /// is written and is named beside the text.
    pub fn expanded(
        &self,
        part: usize,
        word: usize,
        text: &str,
        has: impl Fn(&str) -> bool,
    ) -> (String, Vec<String>) {
        let mut out = String::new();
        let mut empty = Vec::new();
        let mut from = 0;
        let dollars = self.marks.get(&(part, word)).map(|m| &m.expanded[..]);
        for &dollar in dollars.unwrap_or_default() {
            // One nested in the braces of the last went with it.
            if dollar < from {
                continue;
            }
            let rest: Vec<char> = text[dollar + 1..].chars().collect();
            let Some(found) = variable(&rest, 0) else {
                continue;
            };
            if has(&found.name) {
                let len: usize = rest[..found.end].iter().map(|c| c.len_utf8()).sum();
                out.push_str(&text[from..dollar]);
                out.push('…');
                from = dollar + 1 + len;
            } else if !found.stands_in {
                empty.push(found.name);
            }
        }
        out.push_str(&text[from..]);
        (out, empty)
    }
}

/// The simple commands of `text`, in order, with where the children they run in start and end.
/// A command substitution and a subshell hold commands of their own, and a here-document's body
/// is text, not commands.
pub fn parts(text: &str) -> Vec<Part> {
    line(text).parts
}

/// [`parts`], with what the quoting said.
pub fn line(text: &str) -> Line {
    let chars: Vec<char> = text.chars().collect();
    lex(&chars, 0, &mut Nesting::default()).0
}

/// How deep in quoted command substitutions the reader is.
#[derive(Default)]
struct Nesting {
    depth: usize,
    /// One had no end, so none that opens after it has one either.
    unclosed: bool,
}

/// The deepest quoted command substitution read; one inside it stays text.
const DEEPEST: usize = 16;

/// Reads the script of the command substitution whose `$` or opening backquote, in text the shell
/// expands, is the character before `at`, and where its closing mark is.
fn quoted_script(chars: &[char], at: usize, nesting: &mut Nesting) -> Option<(Line, usize)> {
    if nesting.unclosed || nesting.depth == DEEPEST {
        return None;
    }
    nesting.depth += 1;
    let script = match (chars[at - 1], chars.get(at)) {
        ('$', Some('(')) => {
            let (script, end) = lex(chars, at + 1, nesting);
            nesting.unclosed |= end.is_none();
            end.map(|end| (script, end))
        }
        ('`', _) => backquoted(chars, at).map(|(text, end)| {
            (
                lex(
                    &text,
                    0,
                    &mut Nesting {
                        depth: 0,
                        ..*nesting
                    },
                )
                .0,
                end,
            )
        }),
        _ => None,
    };
    nesting.depth -= 1;
    script
}

/// The text from `at` up to the backquote that ends it, a backslash before a backquote, a `$` or
/// another backslash taken away, and where that backquote is.
fn backquoted(chars: &[char], at: usize) -> Option<(Vec<char>, usize)> {
    let mut text = Vec::new();
    let mut at = at;
    while let Some(&c) = chars.get(at) {
        match (c, chars.get(at + 1)) {
            ('`', _) => return Some((text, at)),
            ('\\', Some(&escaped @ ('`' | '$' | '\\'))) => {
                text.push(escaped);
                at += 1;
            }
            _ => text.push(c),
        }
        at += 1;
    }
    None
}

/// The command substitutions in a here-document's `body`: the rest of it is text.
fn body_scripts(body: &[char], nesting: &mut Nesting) -> Vec<Line> {
    let mut scripts = Vec::new();
    let mut at = 0;
    while at < body.len() {
        at += 1;
        match body[at - 1] {
            '\\' => at += 1,
            '$' | '`' => {
                if let Some((script, end)) = quoted_script(body, at, nesting) {
                    scripts.push(script);
                    at = end + 1;
                }
            }
            _ => {}
        }
    }
    scripts
}

/// Reads `chars` from `from`: to their end, or, inside a quoted command substitution, to the `)`
/// that ends it, whose place it gives.
fn lex(chars: &[char], from: usize, nesting: &mut Nesting) -> (Line, Option<usize>) {
    let mut end = None;
    let mut out = Lexer::default();
    let mut in_backticks = false;
    // The `<<WORD` delimiters whose bodies start at the next line, with whether `<<-` strips tabs
    // and whether quotes keep the shell from expanding the body.
    let mut heredocs: Vec<(String, bool, bool)> = Vec::new();
    let mut at = from;
    while at < chars.len() {
        let c = chars[at];
        at += 1;
        match c {
            '\\' => match chars.get(at) {
                // A line continuation joins the lines.
                Some('\n') => {
                    at += 1;
                    out.end_word();
                }
                Some(&escaped) => {
                    at += 1;
                    out.push(escaped);
                }
                None => out.end_word(),
            },
            '\'' => {
                out.open_word();
                while at < chars.len() && chars[at] != '\'' {
                    out.word.push(chars[at]);
                    at += 1;
                }
                at += 1;
            }
            '"' => {
                out.open_word();
                while at < chars.len() && chars[at] != '"' {
                    let c = chars[at];
                    at += 1;
                    if c != '\\' {
                        if matches!(c, '$' | '`')
                            && let Some((script, end)) = quoted_script(chars, at, nesting)
                        {
                            out.scripts.push(script);
                            out.word.extend(&chars[at - 1..=end]);
                            at = end + 1;
                            continue;
                        }
                        if c == '$' {
                            out.expand(chars, at);
                        }
                        out.word.push(c);
                        continue;
                    }
                    match chars.get(at) {
                        Some(&escaped @ ('"' | '\\' | '$' | '`')) => out.word.push(escaped),
                        Some('\n') => {}
                        Some(&other) => {
                            out.word.push('\\');
                            out.word.push(other);
                        }
                        None => break,
                    }
                    at += 1;
                }
                at += 1;
            }
            ' ' | '\t' | '\r' => out.end_word(),
            '#' if out.word_is_empty() => {
                while at < chars.len() && chars[at] != '\n' {
                    at += 1;
                }
            }
            // `<<<` takes the next word, not the lines after it.
            '<' if chars.get(at) == Some(&'<') && chars.get(at + 1) == Some(&'<') => {
                at += 2;
                out.push_str("<<<");
            }
            '<' if chars.get(at) == Some(&'<') => {
                at += 1;
                let strip_tabs = chars.get(at) == Some(&'-');
                at += usize::from(strip_tabs);
                while matches!(chars.get(at), Some(' ' | '\t')) {
                    at += 1;
                }
                let mut delimiter = String::new();
                let mut quoted = false;
                while let Some(&c) = chars.get(at) {
                    if c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | ')' | '<' | '>') {
                        break;
                    }
                    at += 1;
                    if matches!(c, '\'' | '"' | '\\') {
                        quoted = true;
                    } else {
                        delimiter.push(c);
                    }
                }
                heredocs.push((delimiter, strip_tabs, quoted));
            }
            '\n' => {
                // After `&&`, `||` or `|`, a new line carries on the list.
                if out.joined {
                    out.end_command();
                } else {
                    out.mark(Part::Sequence);
                }
                for (delimiter, strip_tabs, quoted) in heredocs.drain(..) {
                    let body = at;
                    at = skip_heredoc(chars, at, &delimiter, strip_tabs);
                    if !quoted {
                        let part = out.parts.len().saturating_sub(1);
                        let scripts = body_scripts(&chars[body..at], nesting);
                        out.line_scripts
                            .extend(scripts.into_iter().map(|script| (part, script)));
                    }
                }
            }
            ';' => out.mark(Part::Sequence),
            // `&&` and `||` only join commands.
            '&' | '|' if chars.get(at) == Some(&c) => {
                at += 1;
                out.end_command();
                out.joined = true;
            }
            // A redirection such as `2>&1` or `&>file`.
            '&' if at >= 2 && matches!(chars[at - 2], '>' | '<') => out.push(c),
            '&' if chars.get(at) == Some(&'>') => out.push(c),
            '&' => out.mark(Part::Background),
            '|' => {
                // `|&` pipes stderr too.
                at += usize::from(chars.get(at) == Some(&'&'));
                out.mark(Part::Pipe);
                out.joined = true;
            }
            '(' => {
                out.open.push(None);
                out.mark(Part::Enter);
            }
            ')' if nesting.depth > 0 && out.open.is_empty() => {
                end = Some(at - 1);
                break;
            }
            ')' => out.close(),
            '`' => {
                in_backticks = !in_backticks;
                if in_backticks {
                    out.substitute();
                } else {
                    out.close();
                }
            }
            '$' if chars.get(at) == Some(&'(') => {
                at += 1;
                out.substitute();
            }
            c => {
                if c == '$' {
                    out.expand(chars, at);
                }
                out.push(c);
            }
        }
    }
    out.end_command();
    let line = Line {
        parts: out.parts,
        marks: out.marks,
        scripts: out.line_scripts,
    };
    (line, end)
}

/// Where the `close` that ends what an `open` before `from` started is, pairs and quoted text
/// between them skipped.
fn closing(chars: &[char], from: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    let mut quote = None;
    let mut escaped = false;
    for (at, &c) in chars.iter().enumerate().skip(from) {
        if escaped {
            escaped = false;
        } else if c == '\\' && quote != Some('\'') {
            escaped = true;
        } else if quote.is_some() {
            quote = quote.filter(|q| *q != c);
        } else if matches!(c, '\'' | '"') {
            quote = Some(c);
        } else if c == open {
            depth += 1;
        } else if c == close {
            if depth == 0 {
                return Some(at);
            }
            depth -= 1;
        }
    }
    None
}

/// A variable's expansion.
struct Variable {
    name: String,
    /// Something stands in for an empty value: `${D:?}`, `${D:-word}` or `${D:=word}`.
    stands_in: bool,
    /// Where what follows it starts.
    end: usize,
}

/// The variable whose `$` is before `at`: `$name` or `${name…}`.
fn variable(chars: &[char], at: usize) -> Option<Variable> {
    let braced = chars.get(at) == Some(&'{');
    let start = at + usize::from(braced);
    let name: String = chars
        .get(start..)?
        .iter()
        .take_while(|c| c.is_ascii_alphanumeric() || **c == '_')
        .collect();
    if !is_name(&name) {
        return None;
    }
    let end = start + name.len();
    if !braced {
        return Some(Variable {
            name,
            stands_in: false,
            end,
        });
    }
    let close = closing(chars, end, '{', '}')?;
    let stands_in = match &chars[end..close] {
        [':', '?', ..] => true,
        [':', '-' | '=', word @ ..] => !word.is_empty(),
        _ => false,
    };
    Some(Variable {
        name,
        stands_in,
        end: close + 1,
    })
}

/// Where a here-document's body that starts at `from` ends: after its delimiter line.
fn skip_heredoc(chars: &[char], from: usize, delimiter: &str, strip_tabs: bool) -> usize {
    let mut at = from;
    while at < chars.len() {
        let line_end = chars[at..]
            .iter()
            .position(|c| *c == '\n')
            .map_or(chars.len(), |n| at + n);
        let line: String = chars[at..line_end].iter().collect();
        let line = if strip_tabs {
            line.trim_start_matches('\t')
        } else {
            &line
        };
        at = (line_end + 1).min(chars.len());
        if line == delimiter {
            break;
        }
    }
    at
}

#[derive(Default)]
struct Lexer {
    parts: Vec<Part>,
    words: Words,
    word: String,
    /// A quoted empty string is still a word.
    in_word: bool,
    /// The last thing read was `&&`, `||` or `|`, which the next command continues.
    joined: bool,
    /// What each open `(`, `$(` or backquote interrupted: for a command substitution, the
    /// command it is part of, which goes on once it closes; none for a subshell.
    open: Vec<Option<Interrupted>>,
    /// The marks of the word being read, of each word of the command so far, and of the line.
    word_marks: Marks,
    words_marks: Vec<Marks>,
    marks: BTreeMap<(usize, usize), Marks>,
    /// The quoted command substitutions of the command so far, and of the line by part.
    scripts: Vec<Line>,
    line_scripts: Vec<(usize, Line)>,
}

/// The command a command substitution interrupted, with the word it is part of.
struct Interrupted {
    words: Words,
    word: String,
    word_marks: Marks,
    words_marks: Vec<Marks>,
    scripts: Vec<Line>,
}

impl Lexer {
    /// Marks the `$` before `at`, not yet pushed, as one the shell expands.
    fn expand(&mut self, chars: &[char], at: usize) {
        self.word_marks.expanded.push(self.word.len());
        if self.word.is_empty() {
            // A slash follows it past the quotes that close there.
            self.word_marks.root = variable(chars, at)
                .filter(|found| {
                    let mut after = chars[found.end..].iter();
                    !found.stands_in && after.find(|c| !matches!(c, '"' | '\'')) == Some(&'/')
                })
                .map(|found| found.name);
        }
    }

    fn push(&mut self, c: char) {
        self.open_word();
        self.word.push(c);
    }

    fn open_word(&mut self) {
        self.in_word = true;
        self.joined = false;
    }

    fn word_is_empty(&self) -> bool {
        !self.in_word
    }

    fn end_word(&mut self) {
        if self.in_word {
            self.words_marks.push(std::mem::take(&mut self.word_marks));
            self.words.push(std::mem::take(&mut self.word));
            self.in_word = false;
        }
    }

    fn end_command(&mut self) {
        self.end_word();
        let part = self.parts.len();
        for (word, marks) in self.words_marks.drain(..).enumerate() {
            if !marks.expanded.is_empty() {
                self.marks.insert((part, word), marks);
            }
        }
        self.line_scripts
            .extend(self.scripts.drain(..).map(|script| (part, script)));
        if !self.words.is_empty() {
            self.parts
                .push(Part::Command(std::mem::take(&mut self.words)));
        }
    }

    /// Starts a command substitution: its commands run in a child, before the command it is
    /// part of, which goes on after it.
    fn substitute(&mut self) {
        let interrupted = Interrupted {
            words: std::mem::take(&mut self.words),
            word: std::mem::take(&mut self.word),
            word_marks: std::mem::take(&mut self.word_marks),
            words_marks: std::mem::take(&mut self.words_marks),
            scripts: std::mem::take(&mut self.scripts),
        };
        self.in_word = false;
        self.open.push(Some(interrupted));
        self.mark(Part::Enter);
    }

    /// Ends the innermost subshell or command substitution. The substitution's output is part
    /// of a word, which stands for it as [`SUBSTITUTION`].
    fn close(&mut self) {
        self.mark(Part::Leave);
        if let Some(Some(was)) = self.open.pop() {
            self.words = was.words;
            self.word = was.word;
            self.word_marks = was.word_marks;
            self.words_marks = was.words_marks;
            self.scripts = was.scripts;
            self.push_str(SUBSTITUTION);
        }
    }

    fn push_str(&mut self, text: &str) {
        self.open_word();
        self.word.push_str(text);
    }

    /// Ends the command, then records `part` after it.
    fn mark(&mut self, part: Part) {
        self.end_command();
        self.parts.push(part);
        self.joined = false;
    }
}

/// Words that run what follows them, with how many words of their own (after their options)
/// come first, such as `timeout`'s duration; the command is the next word that isn't one of
/// those, an option or a variable assignment.
const WRAPPERS: &[(&str, usize)] = &[
    ("sudo", 0),
    ("env", 0),
    ("command", 0),
    ("exec", 0),
    ("time", 0),
    ("nohup", 0),
    ("nice", 0),
    ("builtin", 0),
    ("doas", 0),
    ("xargs", 0),
    ("stdbuf", 0),
    ("ionice", 0),
    ("setsid", 0),
    ("timeout", 1),
    ("flock", 1),
    ("chrt", 1),
    ("taskset", 1),
    ("then", 0),
    ("do", 0),
    ("else", 0),
    ("elif", 0),
    ("if", 0),
    ("while", 0),
    ("until", 0),
    ("!", 0),
    ("{", 0),
];

/// The shells that run their `-c` argument.
const SHELLS: &[&str] = &["bash", "sh", "zsh", "dash"];

/// What a simple command runs.
pub struct Invocation<'a> {
    /// The program's name without its directory.
    pub program: &'a str,
    /// The words after the program.
    pub args: &'a [String],
    /// The leading `NAME=value` words, which set variables for this command alone.
    pub assignments: Vec<&'a str>,
    /// The directories a wrapper changes to first (`env -C`, `sudo -D`), in order.
    pub chdir: Vec<&'a str>,
}

/// The program a simple command runs, after its variable assignments and wrappers such as
/// `sudo` and `env`.
pub fn invocation(words: &[String]) -> Option<Invocation<'_>> {
    let mut assignments = Vec::new();
    let mut chdir = Vec::new();
    // The wrapper whose options come next, and how many of its own words are still to come.
    let mut wrapper: Option<(&str, usize)> = None;
    // The wrapper option whose value is the next word.
    let mut value_of: Option<(&str, &str)> = None;
    for (at, word) in words.iter().enumerate() {
        if let Some(option) = value_of.take() {
            if CHDIR.contains(&option) {
                chdir.push(word.as_str());
            }
        } else if is_assignment(word) {
            assignments.push(word.as_str());
        } else if let Some(&(name, own)) = WRAPPERS.iter().find(|(name, _)| *name == word) {
            wrapper = Some((name, own));
        } else if let (Some((name, _)), true) = (wrapper, word.starts_with('-')) {
            // An option of the wrapper, such as `sudo -E`, with its value when it takes one.
            match word.split_once('=') {
                Some((option, value)) if CHDIR.contains(&(name, option)) => chdir.push(value),
                Some(_) => {}
                None if OPTIONS_WITH_VALUE.contains(&(name, word.as_str())) => {
                    value_of = Some((name, word.as_str()));
                }
                None => {}
            }
        } else if let Some((name, own @ 1..)) = wrapper {
            wrapper = Some((name, own - 1));
        } else {
            return Some(Invocation {
                program: word.rsplit('/').next().unwrap_or(word),
                args: &words[at + 1..],
                assignments,
                chdir,
            });
        }
    }
    None
}

/// The wrapper options that change directory before running the command.
const CHDIR: &[(&str, &str)] = &[
    ("env", "-C"),
    ("env", "--chdir"),
    ("sudo", "-D"),
    ("sudo", "--chdir"),
];

/// Wrapper options that take the next word as their value.
const OPTIONS_WITH_VALUE: &[(&str, &str)] = &[
    ("sudo", "-u"),
    ("sudo", "-g"),
    ("sudo", "-h"),
    ("sudo", "-p"),
    ("sudo", "-C"),
    ("sudo", "-D"),
    ("sudo", "-R"),
    ("sudo", "-T"),
    ("sudo", "-U"),
    ("sudo", "--user"),
    ("sudo", "--group"),
    ("sudo", "--host"),
    ("sudo", "--prompt"),
    ("sudo", "--chdir"),
    ("doas", "-u"),
    ("doas", "-C"),
    ("env", "-u"),
    ("env", "-C"),
    ("env", "-S"),
    ("env", "--unset"),
    ("env", "--chdir"),
    ("env", "--split-string"),
    ("nice", "-n"),
    ("nice", "--adjustment"),
    ("timeout", "-s"),
    ("timeout", "-k"),
    ("timeout", "--signal"),
    ("timeout", "--kill-after"),
    ("xargs", "-I"),
    ("xargs", "-n"),
    ("xargs", "-P"),
    ("xargs", "-d"),
    ("xargs", "-E"),
    ("xargs", "-L"),
    ("xargs", "-s"),
    ("xargs", "-a"),
    ("xargs", "--max-args"),
    ("xargs", "--max-procs"),
    ("xargs", "--delimiter"),
    ("xargs", "--max-lines"),
    ("xargs", "--max-chars"),
    ("xargs", "--arg-file"),
    ("xargs", "--process-slot-var"),
    ("stdbuf", "-i"),
    ("stdbuf", "-o"),
    ("stdbuf", "-e"),
    ("stdbuf", "--input"),
    ("stdbuf", "--output"),
    ("stdbuf", "--error"),
    ("ionice", "-c"),
    ("ionice", "-n"),
    ("ionice", "-p"),
    ("ionice", "-P"),
    ("ionice", "-u"),
    ("ionice", "--class"),
    ("ionice", "--classdata"),
    ("ionice", "--pid"),
    ("ionice", "--pgid"),
    ("ionice", "--uid"),
    ("flock", "-w"),
    ("flock", "-E"),
    ("flock", "--timeout"),
    ("flock", "--wait"),
    ("flock", "--conflict-exit-code"),
];

pub fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| is_name(name))
}

/// Whether `name` can name a variable.
pub fn is_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The script a shell invocation runs with `-c`, such as `bash -c 'npm test'`.
pub fn shell_script<'a>(invocation: &Invocation<'a>) -> Option<&'a str> {
    invocation
        .args
        .get(script_arg(invocation)?)
        .map(String::as_str)
}

/// Which of a shell invocation's arguments is the script it runs with `-c`.
pub fn script_arg(invocation: &Invocation<'_>) -> Option<usize> {
    if !SHELLS.contains(&invocation.program) {
        return None;
    }
    let args = invocation.args;
    let flag = args
        .iter()
        .position(|a| a.starts_with('-') && !a.starts_with("--") && a.contains('c'))?;
    (flag + 1 < args.len()).then_some(flag + 1)
}
