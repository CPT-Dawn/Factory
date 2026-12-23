//! The private-address guard: the addresses the owner keeps off commits and pushes, and what a
//! commit or push would add of them. No refusal says an address, since hook output lands in logs
//! and transcripts.

use std::borrow::Cow;

use regex::{Regex, RegexBuilder};

/// What a commit would put in the files: the diffs that add it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    /// What is staged.
    pub index: String,
    /// The files of the index that the command stages again before it commits, whose staged
    /// content the commit no longer takes. Named as the diffs name them, quotes included.
    pub stale: Vec<String>,
    /// What the command takes from the working tree on top of the index.
    pub tree: String,
}

/// What a commit made now would add.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Staged {
    /// Compared with `HEAD`.
    pub changes: Changes,
    /// The same compared with the commit being merged in, when the commit concludes a merge:
    /// what one side of it holds already is added by neither.
    pub merged: Option<Changes>,
    /// Who git would name as the author and as the committer.
    pub author: Option<String>,
    pub committer: Option<String>,
}

/// One commit a push sends.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Patch {
    /// Its short sha.
    pub commit: String,
    pub author: String,
    pub committer: String,
    pub message: String,
    /// What it adds: a combined diff for a merge.
    pub diff: String,
}

/// One annotated tag a push sends.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tag {
    pub name: String,
    pub tagger: String,
    pub message: String,
}

/// What a push sends.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sent {
    /// Oldest first.
    pub commits: Vec<Patch>,
    pub tags: Vec<Tag>,
}

/// The refusal for a commit in the repo named `repo` that would add one of the private
/// `addresses`, in its identity, in the `words` the command gives for its message and author, or
/// in a line or a file name it adds. Addresses match whole and without case; an empty one matches
/// nothing.
pub fn private_address(
    repo: &str,
    staged: &Staged,
    words: &[String],
    addresses: &[String],
) -> Option<String> {
    let needles = Needles::of(addresses)?;
    let repo = shown(repo, &needles);
    let found = |text: &str| needles.hold(text);
    for (role, who) in [("author", &staged.author), ("committer", &staged.committer)] {
        if who.as_deref().is_some_and(found) {
            return Some(format!(
                "{repo}: this commit's {role} is a private address: set your public one (git config user.email, or --author), then commit again."
            ));
        }
    }
    if words.iter().any(|word| found(word)) {
        return Some(format!(
            "{repo}: this commit's message or named author has a private address: write it without, then commit again."
        ));
    }
    let mut added = staged.changes.added(&needles);
    if let Some(merged) = &staged.merged {
        let theirs = merged.added(&needles);
        added.retain(|leak| theirs.iter().any(|other| leak.same(other)));
    }
    let leak = added.first()?;
    Some(match leak.line {
        Some(line) if !needles.within(&leak.file) => format!(
            "{repo}: this commit adds a private address at {}:{line}: take it out in a command of its own, then commit again.",
            leak.file
        ),
        _ => format!(
            "{repo}: this commit adds a file whose name has a private address (see git status): rename it, then commit again."
        ),
    })
}

/// The refusal for a push from the repo named `repo` that would send one of the private
/// `addresses`: it names the first commit or tag that does, and where in it, as
/// [`private_address`] does.
pub fn pushed_address(repo: &str, sent: &Sent, addresses: &[String]) -> Option<String> {
    let needles = Needles::of(addresses)?;
    let repo = shown(repo, &needles);
    let found = |text: &str| needles.hold(text);
    for patch in &sent.commits {
        let commit = &patch.commit;
        for (role, who) in [("author", &patch.author), ("committer", &patch.committer)] {
            if found(who) {
                return Some(format!(
                    "{repo}: commit {commit} in this push has a private address as its {role}: amend it with your public one (git commit --amend --reset-author), then push on its own."
                ));
            }
        }
        if found(&patch.message) {
            return Some(format!(
                "{repo}: commit {commit} in this push has a private address in its message: reword it, then push on its own."
            ));
        }
        let Some(leak) = leaks(&patch.diff, &needles).into_iter().next() else {
            continue;
        };
        return Some(match leak.line {
            Some(line) if !needles.within(&leak.file) => format!(
                "{repo}: commit {commit} in this push adds a private address at {}:{line}: rewrite that commit without it, then push on its own.",
                leak.file
            ),
            _ => format!(
                "{repo}: commit {commit} in this push adds a file whose name has a private address (see git show --name-only {commit}): rewrite it, then push on its own."
            ),
        });
    }
    sent.tags.iter().find_map(|tag| {
        let part = if found(&tag.tagger) {
            "as its tagger"
        } else if found(&tag.message) {
            "in its message"
        } else {
            return None;
        };
        let name = shown(&tag.name, &needles);
        Some(format!(
            "{repo}: tag {name} in this push has a private address {part}: make the tag again without it, then push on its own."
        ))
    })
}

/// `name` as a refusal may say it.
fn shown<'a>(name: &'a str, needles: &Needles) -> &'a str {
    if needles.within(name) {
        "(a private name)"
    } else {
        name
    }
}

/// A line or a file name a diff adds that holds a private address.
struct Leak<'a> {
    file: Cow<'a, str>,
    /// The line's number in the file as the diff leaves it; none for the file's name.
    line: Option<u64>,
    text: &'a str,
}

impl Leak<'_> {
    /// The same addition, whatever line it lands on.
    fn same(&self, other: &Leak) -> bool {
        self.file == other.file
            && self.text == other.text
            && self.line.is_some() == other.line.is_some()
    }
}

impl Changes {
    fn added(&self, needles: &Needles) -> Vec<Leak<'_>> {
        let mut added = leaks(&self.index, needles);
        added.retain(|leak| !self.stale.iter().any(|file| *file == leak.file));
        added.extend(leaks(&self.tree, needles));
        added
    }
}

/// The file that the rest of a `diff --git` line names, a name in quotes with them. The two names
/// there differ only in their prefix, so the middle of the text parts them, whatever they hold.
/// None for a rename or a copy, whose own lines name the file.
fn same_name(names: &str) -> Option<Cow<'_, str>> {
    let (old, new) = names.split_at_checked(names.len() / 2)?;
    let new = new.strip_prefix(' ')?;
    if let Some(name) = new.strip_prefix("b/") {
        return (old.strip_prefix("a/")? == name).then_some(Cow::Borrowed(name));
    }
    let name = new.strip_prefix("\"b/")?;
    (old.strip_prefix("\"a/")? == name).then(|| Cow::Owned(format!("\"{name}")))
}

/// What `diff` adds that holds one of the addresses: the added lines, and the names of the files
/// it creates, renames or copies. A removed or unchanged line adds nothing.
fn leaks<'a>(diff: &'a str, needles: &Needles) -> Vec<Leak<'a>> {
    let mut found = Vec::new();
    // Most diffs have none: nothing is walked line by line for them.
    if !needles.within(diff) {
        return found;
    }
    let mut file = Cow::Borrowed("");
    let mut in_header = false;
    // A merge's combined diff has a column of markers for each parent.
    let mut parents = 1;
    let mut line_number = 0;
    for line in diff.lines() {
        let header = line
            .strip_prefix("diff --git ")
            .map(|names| same_name(names).unwrap_or_default())
            .or_else(|| line.strip_prefix("diff --cc ").map(Cow::Borrowed));
        if let Some(name) = header {
            (file, in_header, parents) = (name, true, 1);
        } else if let Some(ranges) = line.strip_prefix("@@") {
            in_header = false;
            parents = 1 + ranges.len() - ranges.trim_start_matches('@').len();
            line_number = ranges
                .split_once(" +")
                .and_then(|(_, new)| new.split([',', ' ']).next())
                .and_then(|start| start.parse().ok())
                .unwrap_or(1);
        } else if in_header {
            let moved = ["rename to ", "copy to "]
                .iter()
                .find_map(|start| line.strip_prefix(start));
            if let Some(name) = moved {
                file = Cow::Borrowed(name);
            }
            if (moved.is_some() || line.starts_with("new file mode")) && needles.within(&file) {
                found.push(Leak {
                    file: file.clone(),
                    line: None,
                    text: "",
                });
            }
        } else if let (Some(markers), Some(text)) = (line.get(..parents), line.get(parents..))
            && !markers.starts_with('\\')
            && !markers.contains('-')
        {
            // Added by this commit: a line none of its parents has.
            if markers.bytes().all(|marker| marker == b'+') && needles.hold(text) {
                found.push(Leak {
                    file: file.clone(),
                    line: Some(line_number),
                    text,
                });
            }
            line_number += 1;
        }
    }
    found
}

/// Whether `text` holds one of the private `addresses` anywhere, even inside a longer word: a line
/// that does must not reach the agent's transcript.
pub fn mentions_private(text: &str, addresses: &[String]) -> bool {
    Needles::of(addresses).is_some_and(|needles| needles.within(text))
}

/// The addresses as they are looked for, whatever their case. The search copies only
/// a text with NUL bytes: a diff can be megabytes, and the hook has 50 ms.
struct Needles {
    /// Any of them, to pass over a text that has none in one go.
    any: Regex,
    each: Vec<(String, Regex)>,
}

impl Needles {
    /// None when there is nothing to look for: each address is trimmed, and an empty one dropped.
    fn of(addresses: &[String]) -> Option<Needles> {
        let written: Vec<&str> = addresses
            .iter()
            .map(|address| address.trim())
            .filter(|address| !address.is_empty())
            .collect();
        if written.is_empty() {
            return None;
        }
        let any: Vec<String> = written
            .iter()
            .map(|address| regex::escape(address))
            .collect();
        let each = written
            .iter()
            .map(|address| ((*address).to_owned(), caseless(&regex::escape(address))))
            .collect();
        Some(Needles {
            any: caseless(&any.join("|")),
            each,
        })
    }

    /// Whether `text` has one of them anywhere, in UTF-16 too.
    fn within(&self, text: &str) -> bool {
        self.any.is_match(text) || narrow(text).is_some_and(|text| self.any.is_match(&text))
    }

    /// Whether `text` holds one of them as an address of its own, not as part of a longer one, in
    /// UTF-16 too.
    fn hold(&self, text: &str) -> bool {
        self.whole(text) || narrow(text).is_some_and(|text| self.whole(&text))
    }

    fn whole(&self, text: &str) -> bool {
        self.any.is_match(text)
            && self.each.iter().any(|(address, pattern)| {
                pattern.find_iter(text).any(|found| {
                    starts_there(&text[..found.start()], address)
                        && ends_there(&text[found.end()..])
                })
            })
    }
}

/// `text` without its NUL bytes, which leaves the ASCII of a UTF-16 text; none when it has none.
fn narrow(text: &str) -> Option<String> {
    text.contains('\0').then(|| text.replace('\0', ""))
}

#[allow(clippy::unwrap_used)] // escaped literals always compile
fn caseless(pattern: &str) -> Regex {
    RegexBuilder::new(pattern)
        .case_insensitive(true)
        .build()
        .unwrap()
}

/// Whether an address can start after `before`: no local part runs on into it.
fn starts_there(before: &str, needle: &str) -> bool {
    // An entry that starts at the `@` takes any local part.
    if !needle.starts_with(char::is_alphanumeric) {
        return true;
    }
    let start = before.trim_end_matches(|c: char| c.is_alphanumeric() || "._+-%".contains(c));
    let run = &before[start.len()..];
    // Punctuation alone is no local part, and the letter of an escape such as `\n` is none.
    !run.contains(char::is_alphanumeric)
        || (start.ends_with('\\') && matches!(run, "n" | "t" | "r"))
}

/// Whether an address can end before `after`: its domain goes no further.
fn ends_there(after: &str) -> bool {
    let mut rest = after.chars();
    match rest.next() {
        Some('.' | '-') => !rest.next().is_some_and(char::is_alphanumeric),
        next => !next.is_some_and(char::is_alphanumeric),
    }
}

/// The owner's list as its file holds it.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct AddressList {
    pub addresses: Vec<String>,
    /// The numbers, from 1, of the lines that are no single address and so match nothing they
    /// were meant to.
    pub odd_lines: Vec<usize>,
}

/// Reads the list: one address a line, with blank lines and `#` comments, on a line of their own
/// or after a space, left out.
pub fn address_list(text: &str) -> AddressList {
    let mut list = AddressList::default();
    for (at, line) in text.lines().enumerate() {
        let line = line.trim();
        let comment = line
            .match_indices('#')
            .find(|(at, _)| line[..*at].ends_with(char::is_whitespace) || *at == 0);
        let address = comment.map_or(line, |(at, _)| line[..at].trim_end());
        if address.is_empty() {
            continue;
        }
        let one = address.contains('@')
            && !address.contains(|c: char| c.is_whitespace() || "<>,;:\"".contains(c));
        if !one {
            list.odd_lines.push(at + 1);
        }
        list.addresses.push(address.to_owned());
    }
    list
}
