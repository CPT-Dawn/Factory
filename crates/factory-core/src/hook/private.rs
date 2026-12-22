//! The private-address guard: the addresses the owner keeps off commits and pushes, and what a
//! commit or push would add of them. No refusal says an address, since hook output lands in logs
//! and transcripts.

/// The refusal for a staged diff that adds one of the private `addresses`, naming the file and not
/// the address, since the line lands in the agent's transcript. Addresses match without case;
/// an empty one matches nothing.
pub fn private_address(diff: &str, addresses: &[String]) -> Option<String> {
    let named = leaking_file(diff, &needles(addresses), "git diff --cached --name-only")?;
    Some(format!(
        "The staged diff adds a private address in {named}: remove it, or unstage that file, then commit again."
    ))
}

/// One commit a push sends: its short sha and its patch, a combined diff for a merge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Patch {
    pub commit: String,
    pub diff: String,
}

/// The refusal for a push whose commits, given oldest first, add one of the private
/// `addresses`: it names the first commit that does and its file, as [`private_address`] does.
pub fn pushed_address(sent: &[Patch], addresses: &[String]) -> Option<String> {
    let needles = needles(addresses);
    sent.iter().find_map(|patch| {
        let commit = &patch.commit;
        let look = format!("git show --name-only {commit}");
        let named = leaking_file(&patch.diff, &needles, &look)?;
        Some(format!(
            "Commit {commit} in this push adds a private address in {named}: rewrite that commit without it, then push again."
        ))
    })
}

/// The file in `diff` that adds one of the `needles`, as the refusal may name it: a name that
/// has the address itself gives way to the command (`look`) that lists the names.
fn leaking_file(diff: &str, needles: &[String], look: &str) -> Option<String> {
    if needles.is_empty() {
        return None;
    }
    let has = |text: &str| contains_any(text, needles);
    // The name may carry the address too; the line must not.
    let name_of = |file: &str| {
        if has(file) {
            format!("a file whose name has it (see {look})")
        } else {
            file.to_owned()
        }
    };
    let mut file = "";
    let mut in_header = false;
    // A file whose new path carries the address leaks it even when its content is clean,
    // unless the diff deletes it.
    let mut named = false;
    let mut deleted = false;
    for line in diff.lines() {
        // A merge's combined diff names the file once.
        let header = line
            .strip_prefix("diff --git ")
            .map(|names| names.rsplit_once(" b/").map_or(names, |(_, new)| new))
            .or_else(|| line.strip_prefix("diff --cc "))
            .or_else(|| line.strip_prefix("diff --combined "));
        if let Some(name) = header {
            if named && !deleted {
                return Some(name_of(file));
            }
            in_header = true;
            file = name;
            named = has(file);
            deleted = false;
        } else if line.starts_with("@@") {
            in_header = false;
        } else if in_header && line.starts_with("deleted file mode") {
            deleted = true;
        } else if !in_header && line.starts_with('+') && has(line) {
            return Some(name_of(file));
        }
    }
    if named && !deleted {
        return Some(name_of(file));
    }
    None
}

/// Whether `text` holds one of the private `addresses`, matched as [`private_address`] matches
/// them: a line that does must not reach the agent's transcript.
pub fn mentions_private(text: &str, addresses: &[String]) -> bool {
    contains_any(text, &needles(addresses))
}

/// The addresses as they are looked for: trimmed, lower case, none empty.
fn needles(addresses: &[String]) -> Vec<String> {
    addresses
        .iter()
        .map(|a| a.trim().to_lowercase())
        .filter(|a| !a.is_empty())
        .collect()
}

fn contains_any(text: &str, needles: &[String]) -> bool {
    let lowered = text.to_lowercase();
    needles
        .iter()
        .any(|needle| lowered.contains(needle.as_str()))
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
