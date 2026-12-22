//! Reading a shell command line closely enough to know which commands it runs.
//!
//! This is no shell: it splits on the operators that start a new command, honours quotes and
//! backslashes, and leaves expansions alone. That is enough for a hook that must tell
//! `npm install` from `git commit -m "no npm here"`.

use std::collections::BTreeMap;
use std::ops::Range;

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

/// Stands on both sides of a variable's name in a script where the shell that started it expanded
/// that variable to nothing: whatever quotes it is in, no value given in the script reaches it. No
/// command line can hold this character.
const EMPTY: char = '\0';

/// A command line read into its parts, with what the text of a word no longer says once its
/// quotes are gone.
#[derive(Default)]
pub struct Line {
    pub parts: Vec<Part>,
    /// The marks of each word that has any, by (part, word).
    marks: BTreeMap<(usize, usize), Marks>,
    /// The command substitutions the shell runs that [`parts`] leaves as text, by the part they
    /// come with.
    scripts: BTreeMap<usize, Vec<Line>>,
    /// The here-document each shell reads its script from, by the part that starts the shell.
    bodies: BTreeMap<usize, Body>,
    /// How many child shells deep it runs.
    children: usize,
}

/// A here-document's body, with what the shell expands in it before it feeds a command.
struct Body {
    text: String,
    expanded: Vec<Expansion>,
}

/// What the shell expands in a word.
#[derive(Default)]
struct Marks {
    /// The variable it starts with, when a slash follows it and nothing stands in for its value.
    root: Option<String>,
    /// What this shell expands in its text, in order: nothing in single quotes or after a
    /// backslash.
    expanded: Vec<Expansion>,
}

/// Something the shell expands in a text, by where it stands there in bytes.
enum Expansion {
    /// The variable whose `$` is here.
    Variable(usize),
    /// A quoted command substitution, which the text holds as it is written.
    Output(Range<usize>),
}

impl Line {
    /// The variable without a value that `text`, word `word` of the command at `part`, starts with
    /// when a slash follows it, as in `"$D"/x`: such a path starts at `/`. None when something
    /// stands in for the value, as in `${D:?}/x` or `${D:-/tmp}/x`. `has` says which variables
    /// have a value here.
    pub fn empty_root<'a>(
        &'a self,
        part: usize,
        word: usize,
        text: &'a str,
        has: impl Fn(&str) -> bool,
    ) -> Option<&'a str> {
        if let Some((name, after)) = text.strip_prefix(EMPTY).and_then(|t| t.split_once(EMPTY)) {
            return after.starts_with('/').then_some(name);
        }
        let root = self.marks.get(&(part, word))?.root.as_deref()?;
        (!has(root)).then_some(root)
    }

    /// The command substitutions that run with `part` and that [`parts`] leaves as text: those in
    /// double quotes, and in the body of a here-document whose delimiter is not quoted.
    pub fn scripts(&self, part: usize) -> impl Iterator<Item = &Line> {
        self.scripts.get(&part).into_iter().flatten()
    }

    /// The script of the shell the command at `part` starts, as that shell gets it: its `-c`
    /// argument, or the here-document it reads its script from, once this shell expanded it.
    /// `has` says which variables have a value here.
    pub fn child_script(&self, part: usize, has: impl Fn(&str) -> bool) -> Option<Line> {
        let Part::Command(words) = &self.parts[part] else {
            return None;
        };
        if self.children == DEEPEST {
            return None;
        }
        let script = if let Some(body) = self.bodies.get(&part) {
            expand(&body.text, &body.expanded, has)
        } else {
            let call = invocation(words)?;
            let word = words.len() - call.args.len() + script_arg(&call)?;
            let expansions = self.marks.get(&(part, word)).map(|m| &m.expanded[..]);
            expand(&words[word], expansions.unwrap_or_default(), has)
        };
        Some(read(&script, self.children + 1))
    }

    /// The script of the shell the command at `part` starts, as the line writes it: its `-c`
    /// argument, or the here-document it reads its script from.
    pub fn script_text(&self, part: usize) -> Option<&str> {
        if let Some(body) = self.bodies.get(&part) {
            return Some(&body.text);
        }
        let Part::Command(words) = &self.parts[part] else {
            return None;
        };
        shell_script(&invocation(words)?)
    }

    /// Adds the words of every simple command the line runs to `all`, those of its quoted command
    /// substitutions and child shells included.
    pub fn commands(mut self, all: &mut Vec<Words>) {
        for part in 0..self.parts.len() {
            for script in self.scripts.remove(&part).into_iter().flatten() {
                script.commands(all);
            }
            if let Some(script) = self.child_script(part, |_| true) {
                script.commands(all);
            } else if let Part::Command(words) = &mut self.parts[part] {
                all.push(std::mem::take(words));
            }
        }
    }
}

/// `text` once the shell expanded its `expansions`, as far as the line says: what has a value
/// stands as `…`, a variable without one as its name between two [`EMPTY`], and one something
/// stands in for as it is written.
fn expand(text: &str, expansions: &[Expansion], has: impl Fn(&str) -> bool) -> String {
    if expansions.is_empty() {
        return text.to_owned();
    }
    let (starts, chars): (Vec<usize>, Vec<char>) = text.char_indices().unzip();
    let mut out = String::new();
    let mut from = 0;
    for expansion in expansions {
        let mut value = "…".to_owned();
        let (start, end) = match expansion {
            Expansion::Output(range) => (range.start, range.end),
            Expansion::Variable(dollar) => {
                let after = starts.partition_point(|start| start <= dollar);
                let Some(found) = variable(&chars, after) else {
                    continue;
                };
                if !has(&found.name) {
                    if found.stands_in {
                        continue;
                    }
                    value = format!("{EMPTY}{}{EMPTY}", found.name);
                }
                (*dollar, *starts.get(found.end).unwrap_or(&text.len()))
            }
        };
        // One nested in the braces of the last went with it.
        if start < from {
            continue;
        }
        out.push_str(&text[from..start]);
        out.push_str(&value);
        from = end;
    }
    out.push_str(&text[from..]);
    out
}

/// The simple commands of `text`, in order, with where the children they run in start and end.
/// A command substitution and a subshell hold commands of their own, and a here-document's body
/// is text, not commands.
pub fn parts(text: &str) -> Vec<Part> {
    line(text).parts
}

/// [`parts`], with what the quoting said.
pub fn line(text: &str) -> Line {
    read(text, 0)
}

fn read(text: &str, children: usize) -> Line {
    let chars: Vec<char> = text.chars().collect();
    let mut nesting = Nesting {
        children,
        ..Nesting::default()
    };
    lex(&chars, 0, &mut nesting).0
}

/// How deep in child shells, and in this one's quoted command substitutions, the reader is.
#[derive(Default)]
struct Nesting {
    children: usize,
    depth: usize,
    /// One had no end, so none that opens after it has one either.
    unclosed: bool,
}

/// The deepest quoted command substitution read, and the deepest child shell; one inside it stays
/// text.
const DEEPEST: usize = 16;

/// Reads the script of the command substitution whose `$` or opening backquote, in text the shell
/// expands, is the character before `at`, and where its closing mark is. `in_quotes` says the text
/// is in double quotes, not a here-document's.
fn quoted_script(
    chars: &[char],
    at: usize,
    in_quotes: bool,
    nesting: &mut Nesting,
) -> Option<(Line, usize)> {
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
        ('`', _) => backquoted(chars, at, in_quotes).map(|(text, end)| {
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

/// The text from `at` up to the backquote that ends it, a backslash before a backquote, a `$`,
/// another backslash or, in double quotes, a `"` taken away, and where that backquote is.
fn backquoted(chars: &[char], at: usize, in_quotes: bool) -> Option<(Vec<char>, usize)> {
    let mut text = Vec::new();
    let mut at = at;
    while let Some(&c) = chars.get(at) {
        match (c, chars.get(at + 1)) {
            ('`', _) => return Some((text, at)),
            ('\\', Some(&escaped @ ('`' | '$' | '\\'))) => {
                text.push(escaped);
                at += 1;
            }
            ('\\', Some('"')) if in_quotes => {
                text.push('"');
                at += 1;
            }
            _ => text.push(c),
        }
        at += 1;
    }
    None
}

/// Reads `chars` from `from`: to their end, or, inside a quoted command substitution, to the `)`
/// that ends it, whose place it gives.
fn lex(chars: &[char], from: usize, nesting: &mut Nesting) -> (Line, Option<usize>) {
    let mut end = None;
    let mut out = Lexer::default();
    let mut in_backticks = false;
    // The here-documents whose bodies start at the next line.
    let mut pending: Vec<Heredoc> = Vec::new();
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
                at = out.expanded_text(chars, at, true, nesting) + 1;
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
                pending.push(Heredoc {
                    delimiter,
                    strip_tabs,
                    quoted,
                    id: out.fed.len(),
                });
                out.heredocs.push(out.fed.len());
                out.fed.push(None);
            }
            '\n' => {
                // After `&&`, `||` or `|`, a new line carries on the list.
                if out.joined {
                    out.end_command();
                } else {
                    out.mark(Part::Sequence);
                }
                for heredoc in pending.drain(..) {
                    let text;
                    (text, at) = heredoc.body(chars, at);
                    let mut body = Lexer::default();
                    if heredoc.quoted {
                        body.word.extend(text);
                    } else {
                        body.expanded_text(&text, 0, false, nesting);
                        let part = out.parts.len().saturating_sub(1);
                        out.line_scripts
                            .entry(part)
                            .or_default()
                            .extend(body.scripts);
                    }
                    if let Some(part) = out.fed[heredoc.id]
                        && let Part::Command(words) = &out.parts[part]
                        && invocation(words).is_some_and(|call| reads_script(&call))
                    {
                        out.bodies.insert(
                            part,
                            Body {
                                text: body.word,
                                expanded: body.word_marks.expanded,
                            },
                        );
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
        bodies: out.bodies,
        children: nesting.children,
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

/// A `<<WORD` whose body is still to come.
struct Heredoc {
    delimiter: String,
    /// `<<-` strips the tabs its lines start with.
    strip_tabs: bool,
    /// Quotes around the delimiter keep the shell from expanding the body.
    quoted: bool,
    /// Its place in [`Lexer::fed`].
    id: usize,
}

impl Heredoc {
    /// The body that starts at `from`, as the command it feeds gets it before any expansion, and
    /// where what follows its delimiter line starts.
    fn body(&self, chars: &[char], from: usize) -> (Vec<char>, usize) {
        let delimiter: Vec<char> = self.delimiter.chars().collect();
        let mut body = Vec::new();
        let mut at = from;
        while at < chars.len() {
            let mut line = chars[at..]
                .split_inclusive(|c| *c == '\n')
                .next()
                .unwrap_or_default();
            at += line.len();
            while let (true, ['\t', rest @ ..]) = (self.strip_tabs, line) {
                line = rest;
            }
            if line.strip_suffix(&['\n']).unwrap_or(line) == delimiter {
                break;
            }
            body.extend_from_slice(line);
        }
        (body, at)
    }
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
    line_scripts: BTreeMap<usize, Vec<Line>>,
    /// The here-documents of the command so far, by their place in `fed`.
    heredocs: Vec<usize>,
    /// The part each here-document of the line feeds; none while its command is being read.
    fed: Vec<Option<usize>>,
    bodies: BTreeMap<usize, Body>,
}

/// The command a command substitution interrupted, with the word it is part of.
struct Interrupted {
    words: Words,
    word: String,
    word_marks: Marks,
    words_marks: Vec<Marks>,
    scripts: Vec<Line>,
    heredocs: Vec<usize>,
}

impl Lexer {
    /// Reads text the shell expands into the word, from `at` to where it ends: `in_quotes`, at the
    /// `"` that closes it, whose place it gives, and else, for a here-document's body, at the end
    /// of `chars`.
    fn expanded_text(
        &mut self,
        chars: &[char],
        mut at: usize,
        in_quotes: bool,
        nesting: &mut Nesting,
    ) -> usize {
        while at < chars.len() && !(in_quotes && chars[at] == '"') {
            let c = chars[at];
            at += 1;
            if c != '\\' {
                if matches!(c, '$' | '`')
                    && let Some((script, end)) = quoted_script(chars, at, in_quotes, nesting)
                {
                    self.scripts.push(script);
                    let start = self.word.len();
                    self.word.extend(&chars[at - 1..=end]);
                    let output = Expansion::Output(start..self.word.len());
                    self.word_marks.expanded.push(output);
                    at = end + 1;
                    continue;
                }
                if c == '$' {
                    self.expand(chars, at);
                }
                self.word.push(c);
                continue;
            }
            match chars.get(at) {
                Some(&escaped @ ('\\' | '$' | '`')) => self.word.push(escaped),
                Some('"') if in_quotes => self.word.push('"'),
                Some('\n') => {}
                Some(&other) => {
                    self.word.push('\\');
                    self.word.push(other);
                }
                None => break,
            }
            at += 1;
        }
        at
    }

    /// Marks the `$` before `at`, not yet pushed, as one the shell expands.
    fn expand(&mut self, chars: &[char], at: usize) {
        let dollar = Expansion::Variable(self.word.len());
        self.word_marks.expanded.push(dollar);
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
        if !self.scripts.is_empty() {
            self.line_scripts
                .entry(part)
                .or_default()
                .append(&mut self.scripts);
        }
        let heredocs = std::mem::take(&mut self.heredocs);
        if !self.words.is_empty() {
            for id in heredocs {
                self.fed[id] = Some(part);
            }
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
            heredocs: std::mem::take(&mut self.heredocs),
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
            self.heredocs = was.heredocs;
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

/// Programs that run what follows them, with how many words of their own (after their options)
/// come first, such as `timeout`'s duration; the command is the next word that isn't one of
/// those, an option or a variable assignment.
const WRAPPERS: &[(&str, usize)] = &[
    ("sudo", 0),
    ("env", 0),
    ("command", 0),
    ("time", 0),
    ("nohup", 0),
    ("nice", 0),
    ("doas", 0),
    ("xargs", 0),
    ("stdbuf", 0),
    ("ionice", 0),
    ("setsid", 0),
    ("timeout", 1),
    ("flock", 1),
    ("chrt", 1),
    ("taskset", 1),
];

/// The shell's own words that a command follows. They have no path: `./do` is a script.
const LEADING_WORDS: &[&str] = &[
    "exec", "builtin", "then", "do", "else", "elif", "if", "while", "until", "!", "{",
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
    /// How many of those sudo or `env -i` drops, with every exported variable; none when neither
    /// clears the environment.
    pub cleared: Option<usize>,
    /// The directories a wrapper changes to first (`env -C`, `sudo -D`), in order.
    pub chdir: Vec<&'a str>,
}

/// The program a simple command runs, after its variable assignments and wrappers such as
/// `sudo` and `env`.
pub fn invocation(words: &[String]) -> Option<Invocation<'_>> {
    let mut assignments = Vec::new();
    let mut chdir = Vec::new();
    let mut cleared = None;
    // What was cleared before the last sudo, whose `-E` keeps the rest.
    let mut before_sudo = None;
    // `command -v` only looks for the program, so `command` is what runs.
    let mut looked_up = false;
    // The wrapper whose options come next, and how many of its own words are still to come.
    let mut wrapper: Option<(&str, usize)> = None;
    // The wrapper option whose value is the next word.
    let mut value_of: Option<(&str, &str)> = None;
    for (at, word) in words.iter().enumerate() {
        let name = file_name(word);
        if let Some(option) = value_of.take() {
            if CHDIR.contains(&option) {
                chdir.push(word.as_str());
            }
        } else if let (Some((name, _)), true) = (wrapper, word.starts_with('-')) {
            match name {
                "env" if matches!(word.as_str(), "-i" | "--ignore-environment") => {
                    cleared = Some(assignments.len());
                }
                "sudo" if word.starts_with("--preserve-env") || super::is_short_flag(word, 'E') => {
                    cleared = before_sudo;
                }
                "command" => looked_up |= matches!(word.as_str(), "-v" | "-V"),
                _ => {}
            }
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
        } else if is_assignment(word) {
            assignments.push(word.as_str());
        } else if LEADING_WORDS.contains(&word.as_str()) {
            wrapper = Some((word, 0));
        } else if let Some(&found) = WRAPPERS.iter().find(|(wrapper, _)| *wrapper == name) {
            wrapper = Some(found);
            if matches!(found.0, "sudo" | "doas") {
                before_sudo = cleared.replace(assignments.len());
            }
        } else {
            return Some(Invocation {
                program: if looked_up { "command" } else { name },
                args: &words[at + 1..],
                assignments,
                cleared,
                chdir,
            });
        }
    }
    None
}

/// A program's name without its directory.
fn file_name(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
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

/// Whether a shell invocation reads its script from its input: it has no `-c` and no script file.
/// One that only checks the syntax (`-n`) runs nothing.
fn reads_script(invocation: &Invocation<'_>) -> bool {
    if !SHELLS.contains(&invocation.program) {
        return false;
    }
    let mut args = invocation.args.iter();
    while let Some(arg) = args.next() {
        let redirects = arg
            .trim_start_matches(|c: char| c.is_ascii_digit() || c == '&')
            .starts_with(['>', '<']);
        let value_next = if redirects {
            arg.ends_with(['>', '<', '&', '|'])
        } else if arg.starts_with("--") {
            if matches!(arg.as_str(), "--help" | "--version") {
                return false;
            }
            matches!(arg.as_str(), "--rcfile" | "--init-file")
        } else if let Some(flags) = arg.strip_prefix(['-', '+']) {
            if flags.contains(['c', 'n']) {
                return false;
            }
            if flags.contains('s') {
                return true;
            }
            flags.contains(['o', 'O'])
        } else {
            return false;
        };
        if value_next {
            args.next();
        }
    }
    true
}
