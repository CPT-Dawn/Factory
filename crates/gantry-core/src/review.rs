//! Reviews: the label and round rules review.sh had, the review bundle and its prompt, and
//! the report contract every backend's report is read by (spec #1, "Rubric and report
//! contract").

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde_json::Value;

use crate::timestamp::Timestamp;
use crate::trial::Setting;

/// Checks that a review label names its files safely: `^[A-Za-z0-9_-]+$`.
pub fn check_label(label: &str) -> Result<(), String> {
    let safe = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    if !label.is_empty() && label.chars().all(safe) {
        Ok(())
    } else {
        Err(format!(
            "label may only use letters, digits, _ and -, got: {label:?}"
        ))
    }
}

/// The round a review is: the `-rN` suffix of its label, else 1, and 2 when a round-1 label
/// comes with a previous report. The light review after round N (`-rN-light`) is round N + 1.
pub fn round(label: &str, has_previous: bool) -> u32 {
    match Place::of(label) {
        Place::Round { n: 1, .. } | Place::Single if has_previous => 2,
        Place::Round { n, .. } => n,
        Place::Light { after, .. } => after.saturating_add(1),
        Place::Single => 1,
    }
}

/// The rounds every ticket's review gets.
pub const CAP: u32 = 2;
/// The rounds an escalation's review may reach, its own being the two after `CAP`.
pub const ESCALATION_CAP: u32 = 4;

/// Where a label stands among its ticket's rounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place<'a> {
    /// No `-rN` suffix: a review on its own, held to no cap.
    Single,
    /// `<prefix>-rN`, round N.
    Round { prefix: &'a str, n: u32 },
    /// `<prefix>-rN-light`: the one light review of a last fix, after round N.
    Light { prefix: &'a str, after: u32 },
}

impl<'a> Place<'a> {
    pub fn of(label: &'a str) -> Place<'a> {
        let (rest, light) = match label.strip_suffix("-light") {
            Some(rest) => (rest, true),
            None => (label, false),
        };
        // One spelling per round: a prefix, and a number with no leading zero, so `t1-r02` is
        // no second `t1-r2`.
        let parsed = rest.rsplit_once("-r").and_then(|(prefix, n)| {
            let digits = !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
            let canonical = digits && !prefix.is_empty() && (n == "0" || !n.starts_with('0'));
            Some((prefix, n.parse::<u32>().ok().filter(|_| canonical)?))
        });
        match parsed {
            Some((prefix, n)) if light => Place::Light { prefix, after: n },
            Some((prefix, n)) => Place::Round { prefix, n },
            None => Place::Single,
        }
    }

    /// The prefix of a ticket's round or light review; none for a review on its own.
    pub fn prefix(&self) -> Option<&'a str> {
        match *self {
            Place::Round { prefix, .. } | Place::Light { prefix, .. } => Some(prefix),
            Place::Single => None,
        }
    }

    /// The label of the round this one continues: round N-1's for round N > 1, round N's for
    /// the light review after it.
    pub fn previous(&self) -> Option<String> {
        match *self {
            Place::Round { prefix, n } if n > 1 => Some(format!("{prefix}-r{}", n - 1)),
            Place::Light { prefix, after } => Some(format!("{prefix}-r{after}")),
            _ => None,
        }
    }
}

/// How a review comes by the setting its chain starts with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lead<'a> {
    /// A ticket's first round: it draws from its tier's reviewer trial.
    Draws,
    /// A fix's round or light review: it stays with what `<prefix>-r1` drew.
    Stays { prefix: &'a str },
    /// The chain's own first step: a spec's, an escalation's or a standalone review, or an eval.
    Chain,
}

impl<'a> Lead<'a> {
    pub fn of(label: &'a str, asked: &Asked<'_>, has_previous: bool) -> Lead<'a> {
        if is_spec(label) || asked.escalation {
            return Lead::Chain;
        }
        match Place::of(label) {
            Place::Round { n: 1, .. } if !has_previous => Lead::Draws,
            Place::Round { prefix, n: 1..=CAP } | Place::Light { prefix, after: CAP } => {
                Lead::Stays { prefix }
            }
            _ => Lead::Chain,
        }
    }
}

/// Whether a label is a spec's own review (`spec-*`), which runs on a spec branch holding
/// every ticket's reviewed work.
pub fn is_spec(label: &str) -> bool {
    label.starts_with("spec-")
}

/// What the caller asked of a review besides its label.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Asked<'a> {
    /// An escalation's review, which may run rounds 3 and 4.
    pub escalation: bool,
    /// A review outside a ticket's rounds (a retro's), whose label names no round.
    pub standalone: bool,
    /// A review that tries a reviewer out, outside every round and cap.
    pub eval: bool,
    /// The follow-up issue a new round 1 reviews work for, past another prefix's cap.
    pub follow_up: Option<&'a str>,
}

/// Holds a label to the round cap: a label names its round (`<prefix>-rN` or
/// `<prefix>-rN-light`) unless the review is standalone or an eval; rounds 1 to `CAP` always, the two
/// after only for an escalation, the light review only after round `CAP` or
/// `ESCALATION_CAP`. A refusal is the one line that says so and what to do instead.
pub fn admit(label: &str, asked: &Asked<'_>) -> Result<(), String> {
    let report = "report what is still open as open in your final report";
    let escalation = asked.escalation;
    let place = Place::of(label);
    match place {
        Place::Single if !asked.standalone && !asked.eval => {
            return Err(format!(
                "{label} names no review round: label a ticket's review <prefix>-rN (<prefix>-rN-light after the last round), or pass --standalone for a review outside a ticket, such as a retro's"
            ));
        }
        Place::Round { .. } | Place::Light { .. } if asked.eval => {
            return Err(format!(
                "--eval takes no round: give it a label with no -rN, not {label}"
            ));
        }
        Place::Round { .. } | Place::Light { .. } if asked.standalone => {
            return Err(format!(
                "--standalone is for a review outside a ticket's rounds, not {label}"
            ));
        }
        Place::Single | Place::Round { n: 2.., .. } | Place::Light { .. }
            if asked.follow_up.is_some() =>
        {
            return Err(format!(
                "--follow-up opens a follow-up issue's first round, <prefix>-r1, not {label}"
            ));
        }
        _ => {}
    }
    match place {
        Place::Single if escalation => Err(format!(
            "--escalation is for rounds {} and {ESCALATION_CAP} of a label <prefix>-rN, not {label}",
            CAP + 1
        )),
        Place::Single => Ok(()),
        Place::Round { prefix, n: 0 } => Err(format!(
            "{label}: rounds count from 1; start with {prefix}-r1"
        )),
        Place::Round { n, .. } if n > ESCALATION_CAP => Err(format!(
            "{label} is past the review cap ({CAP} rounds, {ESCALATION_CAP} for an escalation): {report}"
        )),
        Place::Round { prefix, n } if n > CAP && !escalation => Err(format!(
            "{label} is past the {CAP}-round review cap: {report} ({prefix}-r{CAP}-light may review a last fix; rounds {} and {ESCALATION_CAP} are an escalation's, with --escalation)",
            CAP + 1
        )),
        Place::Round { n, .. } if n <= CAP && escalation => Err(format!(
            "--escalation is for rounds {} and {ESCALATION_CAP}, not {label}",
            CAP + 1
        )),
        Place::Round { .. } => Ok(()),
        Place::Light { after: CAP, .. } if escalation => Err(format!(
            "--escalation is for rounds {} and {ESCALATION_CAP} and the light review after round {ESCALATION_CAP}, not {label}",
            CAP + 1
        )),
        Place::Light { prefix, after } if after != CAP && after != ESCALATION_CAP => Err(format!(
            "{label}: a light review follows the last round, {prefix}-r{CAP} or an escalation's {prefix}-r{ESCALATION_CAP}"
        )),
        Place::Light { .. } => Ok(()),
    }
}

/// A review the event ledger holds for a repo, one that ran to a report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Past<'a> {
    pub label: &'a str,
    /// The base it was asked to review from, as the caller named it.
    pub base: &'a str,
    /// The commit that base named then (short), empty in an event older than the field.
    pub base_commit: &'a str,
    /// The head it reviewed, as the event has it (short).
    pub head: &'a str,
    /// The branch it ran on, empty when detached or in an event older than the field.
    pub branch: &'a str,
    /// The files its diff from the base changed, joined by commas, as the event lists them;
    /// empty in an event that lists none.
    pub files: &'a str,
}

/// What the event ledger says about one repo's reviews: those that ran, and the prefixes a
/// lead escalated (an `escalation` event naming the prefix).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct History<'a> {
    pub repo: &'a str,
    pub reviews: Vec<Past<'a>>,
    pub escalated: Vec<&'a str>,
}

impl History<'_> {
    /// Whether `prefix` has run the last review it may: its light review, round
    /// `ESCALATION_CAP`, or round `CAP` when no lead escalated it.
    pub fn capped(&self, prefix: &str) -> bool {
        let escalated = self.escalated.contains(&prefix);
        self.reviews.iter().any(|past| match Place::of(past.label) {
            Place::Light { prefix: of, .. } => of == prefix,
            Place::Round { prefix: of, n } => {
                of == prefix && (n >= ESCALATION_CAP || (n >= CAP && !escalated))
            }
            Place::Single => false,
        })
    }
}

/// Holds a review to what the ledger says: past round `CAP` only for a prefix escalated, by
/// the lead's `escalation` event or by this review's `--escalation`, and a new round 1 or a
/// standalone review never on work a prefix reviewed to its cap, unless it is a follow-up
/// issue's. A spec review's round (`is_spec`) is held only by its own prefix's cap: its branch
/// holds every ticket's reviewed work by design; a standalone review named `spec-*` is not. `same` says whether a past review's head is this review's work; when it cannot
/// tell (git failed), the fresh review is refused, never let through.
///
/// `Ok(Some(prefix))` is an `--escalation` round past `CAP` of a prefix the ledger has no
/// escalation event for: the review logs that event itself as it starts the round.
pub fn hold<'l>(
    label: &'l str,
    asked: &Asked<'_>,
    history: &History<'_>,
    same: impl Fn(&Past<'_>) -> Result<bool, String>,
) -> Result<Option<&'l str>, String> {
    let place = Place::of(label);
    let past_cap =
        matches!(place, Place::Round { n, .. } | Place::Light { after: n, .. } if n > CAP);
    // Past round `CAP` is an escalation's, whether the caller says so or not.
    if let Some(prefix) = place.prefix()
        && (asked.escalation || past_cap)
        && !history.escalated.contains(&prefix)
    {
        if asked.escalation && past_cap {
            return Ok(Some(prefix));
        }
        return Err(if asked.escalation {
            format!(
                "--escalation is for rounds {} and {ESCALATION_CAP} and the light review after round {ESCALATION_CAP}, not {label}",
                CAP + 1
            )
        } else {
            format!(
                "{label} follows an escalation the ledger has no escalation event for: run it with --escalation, which logs one, or report what is still open as open in your final report"
            )
        });
    }
    let fresh = matches!(place, Place::Single | Place::Round { n: 1, .. });
    if !fresh || asked.follow_up.is_some() {
        return Ok(None);
    }
    for past in &history.reviews {
        let Some(prefix) = Place::of(past.label).prefix() else {
            continue;
        };
        // A spec's round runs on every ticket's reviewed work; a standalone review is no
        // spec's round, whatever its label.
        let other_spec = is_spec(label) && place.prefix().is_some_and(|own| own != prefix);
        if !history.capped(prefix) || other_spec {
            continue;
        }
        let spent = same(past).map_err(|e| {
            format!(
                "{label}: cannot tell whether {} reviewed this work: {e}; run the review again once git answers",
                past.label
            )
        })?;
        if spent {
            return Err(format!(
                "{label}: {} was reviewed as {}, and {prefix} has used its review cap: file a follow-up issue for what is still open and review its work with --follow-up #<issue>",
                past.head, past.label
            ));
        }
    }
    Ok(None)
}

/// How a standalone review's work runs on from a past review's, other than being that work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tie {
    /// Its base is the head the past review reviewed, or a commit of the branch it ran on that
    /// holds that head.
    Base,
    /// Its branch is the one the past review ran on, or holds the head it reviewed, which its
    /// base does not.
    Branch,
}

/// Holds a standalone review outside every capped prefix's rounds: past `hold`'s check of the
/// same work, it may not continue a capped prefix's report (`previous`, the label of the
/// report it was given), nor review from or on top of work the prefix reviewed (`tied`, asked
/// only of a capped prefix's reviews). A standalone review of work no prefix reviewed runs.
pub fn hold_standalone(
    label: &str,
    previous: Option<&str>,
    history: &History<'_>,
    tied: impl Fn(&Past<'_>) -> Result<Option<Tie>, String>,
) -> Result<(), String> {
    let refuse = |prefix: &str, how: String| {
        let tail = if history.escalated.contains(&prefix) {
            "report what is still open as open in your final report".to_owned()
        } else {
            format!(
                "a standalone review is no round of {prefix}'s; rounds {} and {ESCALATION_CAP} need an escalation event for {prefix} in the ledger (gantry log escalation repo={} prefix={prefix}) and --escalation, and without one, report what is still open as open in your final report",
                CAP + 1,
                history.repo
            )
        };
        Err(format!(
            "{label}: {how}, and {prefix} has used its review cap: {tail}"
        ))
    };
    if let Some(previous) = previous
        && let Some(prefix) = Place::of(previous).prefix()
        && history.capped(prefix)
    {
        return refuse(prefix, format!("its previous report is {previous}'s"));
    }
    // The latest review first: the work a tie runs on from is most likely its.
    for past in history.reviews.iter().rev() {
        let Some(prefix) = Place::of(past.label).prefix() else {
            continue;
        };
        if !history.capped(prefix) {
            continue;
        }
        let tie = tied(past).map_err(|e| {
            format!(
                "{label}: cannot tell whether {} reviewed this work: {e}; run the review again once git answers",
                past.label
            )
        })?;
        let how = match tie {
            None => continue,
            Some(Tie::Base) => format!("its base is work {} reviewed", past.label),
            Some(Tie::Branch) => format!("its branch holds work {} reviewed", past.label),
        };
        return refuse(prefix, how);
    }
    Ok(())
}

/// Whether a spec file `gantry review` saved from an issue (`# #12 Title`, a blank line, then
/// its body) is the issue `fetched` gives the same way. The heading names no repo, so the
/// same number is the same issue only with the same title, or the same body when its title
/// was edited since.
pub fn saved_issue_is(saved: &str, fetched: &str) -> bool {
    fn parts(text: &str) -> Option<(&str, &str, &str)> {
        let (heading, body) = text.split_once('\n').unwrap_or((text, ""));
        let rest = heading.strip_prefix("# #")?;
        let (number, title) = rest.split_once(' ').unwrap_or((rest, ""));
        is_number(number).then_some((number, title.trim(), body.trim()))
    }
    match (parts(saved), parts(fetched)) {
        (Some((number, title, body)), Some((other, other_title, other_body))) => {
            number == other && (title == other_title || (!body.is_empty() && body == other_body))
        }
        _ => false,
    }
}

/// Whether `s` is an issue number: digits only.
fn is_number(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// The issue `gh issue view` should fetch when a spec is an issue ref: the number of `#12` or
/// `12`, a whole `https://github.com/<owner>/<repo>/issues/12`, or `<owner>/<repo>#12` as
/// that URL. The last two may name another repo.
pub fn issue_ref(spec: &str) -> Option<String> {
    let number = is_number;
    let name = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    if let Some(rest) = spec.strip_prefix("https://github.com/") {
        return match rest.split('/').collect::<Vec<_>>()[..] {
            [owner, repo, "issues", n] if name(owner) && name(repo) && number(n) => {
                Some(spec.to_owned())
            }
            _ => None,
        };
    }
    if let Some((repo, n)) = spec.split_once('#')
        && let Some((owner, repo)) = repo.split_once('/')
    {
        return (name(owner) && name(repo) && number(n))
            .then(|| format!("https://github.com/{owner}/{repo}/issues/{n}"));
    }
    Some(spec.strip_prefix('#').unwrap_or(spec))
        .filter(|n| number(n))
        .map(str::to_owned)
}

/// The issue of the ticket a review is for: its follow-up's, whatever its spec is, else its
/// spec's. None when both are empty.
pub fn ticket_issue<'a>(follow_up: &'a str, spec_issue: &'a str) -> Option<&'a str> {
    [follow_up, spec_issue]
        .into_iter()
        .find(|issue| !issue.is_empty())
}

/// The [`ticket_issue`] a `review` event names.
pub fn logged_issue(event: &Value) -> Option<&str> {
    let text = |key: &str| event[key].as_str().unwrap_or_default();
    ticket_issue(text("follow_up"), text("spec_issue"))
}

/// The lines a fix touched, read from its diff: the new-side lines it added or changed, and
/// the line after each deletion.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fix {
    touched: BTreeMap<String, BTreeSet<u32>>,
}

impl Fix {
    /// Reads a unified diff of any amount of context.
    pub fn of_diff(diff: &str) -> Fix {
        let mut touched: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
        let mut path: Option<&str> = None;
        // The old and new lines left in the hunk being read, and the new line number.
        let (mut old_left, mut new_left, mut line) = (0u32, 0u32, 0u32);
        for text in diff.lines() {
            if old_left > 0 || new_left > 0 {
                let mark = |touched: &mut BTreeMap<String, BTreeSet<u32>>, line: u32| {
                    if let Some(path) = path {
                        touched.entry(path.to_owned()).or_default().insert(line);
                    }
                };
                match text.as_bytes().first() {
                    Some(b'+') => {
                        mark(&mut touched, line);
                        (new_left, line) = (new_left.saturating_sub(1), line + 1);
                    }
                    Some(b'-') => {
                        mark(&mut touched, line);
                        old_left = old_left.saturating_sub(1);
                    }
                    Some(b'\\') => {}
                    _ => {
                        old_left = old_left.saturating_sub(1);
                        (new_left, line) = (new_left.saturating_sub(1), line + 1);
                    }
                }
            } else if let Some(file) = text.strip_prefix("+++ ") {
                // Git ends a path that holds a space with a tab.
                path = file.trim_end_matches('\t').strip_prefix("b/");
            } else if let Some(hunk) = text.strip_prefix("@@ -")
                && let Some((old, new)) = hunk.split_once(" +")
            {
                let (_, old_len) = span(old);
                let (start, new_len) = span(new.split(' ').next().unwrap_or_default());
                (old_left, new_left, line) = (old_len, new_len, start);
            }
        }
        Fix { touched }
    }

    /// Whether a finding's `path:line`, `path:from-to` or bare `path` lies on lines the fix
    /// touched. A location naming no file the fix changed does not.
    pub fn touches(&self, location: &str) -> bool {
        let location = location.trim().trim_matches('`');
        let location = location.strip_prefix("./").unwrap_or(location);
        let (path, lines) = match location
            .match_indices(':')
            .find(|(i, _)| location[i + 1..].starts_with(|c: char| c.is_ascii_digit()))
        {
            Some((i, _)) => (&location[..i], Some(&location[i + 1..])),
            None => (location, None),
        };
        let Some(touched) = self.touched.get(path) else {
            return false;
        };
        let Some(lines) = lines else {
            return true;
        };
        let Some((from, rest)) = number(lines) else {
            return true;
        };
        let to = rest
            .strip_prefix('-')
            .and_then(number)
            .map_or(from, |(to, _)| to);
        touched.range(from..=to.max(from)).next().is_some()
    }
}

/// The number a text starts with, and what follows it.
fn number(text: &str) -> Option<(u32, &str)> {
    let digits = text.len() - text.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    text[..digits]
        .parse::<u32>()
        .ok()
        .map(|n| (n, &text[digits..]))
}

/// The start and length of a hunk header's `start,len` (length 1 when it names none).
fn span(range: &str) -> (u32, u32) {
    let range = range.trim_start_matches(['-', '+']);
    let (start, len) = range.split_once(',').unwrap_or((range, "1"));
    (start.parse().unwrap_or(0), len.parse().unwrap_or(1))
}

/// What a fix round takes from the previous round's findings ledger.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Previous {
    /// The head that round reviewed: where this round's diff starts.
    pub head: String,
    /// That round's findings that are still open, numbered `f1`, `f2`... for the reviewer to
    /// mark; none when its report held no readable findings ledger.
    pub open: Option<Vec<Finding>>,
}

impl Previous {
    /// Reads a review's findings ledger (`<label>.findings.json`); none without a head.
    pub fn of_ledger(ledger: &str) -> Option<Previous> {
        let value: Value = serde_json::from_str(ledger).ok()?;
        let head = value
            .get("head")?
            .as_str()
            .filter(|head| !head.is_empty())?;
        let open = value
            .get("findings")
            .and_then(Value::as_array)
            .and_then(|entries| {
                let findings: Option<Vec<Finding>> = entries.iter().map(finding).collect();
                Some(
                    findings?
                        .into_iter()
                        .filter(|finding| finding.status != Status::Fixed)
                        .enumerate()
                        .map(|(i, finding)| Finding {
                            id: format!("f{}", i + 1),
                            status: Status::New,
                            ..finding
                        })
                        .collect(),
                )
            });
        Some(Previous {
            head: head.to_owned(),
            open,
        })
    }
}

/// One named text the bundle carries: a spec, a report, a standards file, an evidence file.
#[derive(Clone, Copy, Debug)]
pub struct Part<'a> {
    pub name: &'a str,
    pub text: &'a str,
}

/// A Markdown file the diff touches, for the bundle: whole when small, else only named.
#[derive(Clone, Copy, Debug)]
pub enum Doc<'a> {
    Whole(Part<'a>),
    TooLong(&'a str),
}

/// Where the standards a bundle carries stand towards the change under review.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// The base has them and the change leaves them alone.
    Base,
    /// The base has them and the change edits them.
    Edited,
    /// The base has none: the change adds them.
    Proposed,
}

/// Everything a reviewer reads, gathered before it starts, so it re-runs and re-reads nothing.
#[derive(Clone, Debug)]
pub struct Bundle<'a> {
    pub label: &'a str,
    pub repo: &'a str,
    pub round: u32,
    pub tier: &'a str,
    pub base: &'a str,
    pub base_commit: &'a str,
    pub head: &'a str,
    /// On a fix round, the head the previous round reviewed: the diff starts there, not at
    /// the base.
    pub fix_from: Option<&'a str>,
    /// On a fix round, the previous round's open findings, which the reviewer marks fixed or
    /// still present.
    pub open: Option<&'a [Finding]>,
    /// One line per commit: short sha, author, subject length, subject.
    pub commits: &'a str,
    pub diff_stat: &'a str,
    pub diff: &'a str,
    pub spec: Option<Part<'a>>,
    pub previous: Option<Part<'a>>,
    /// The Markdown files the diff touches: a doc often states the rule its own change must
    /// follow (docs/flakes.md: waits need a deadline).
    pub docs: Vec<Doc<'a>>,
    /// The repo's standards file, which names what tooling already enforces: the base's, so a
    /// change can't edit the rules that judge it.
    pub standards: Option<(Part<'a>, Standing)>,
    /// The implementer's record of the gates and checks it ran.
    pub evidence: Option<Part<'a>>,
}

impl Bundle<'_> {
    /// The bundle as one Markdown file, review.sh's sections in its order, each text fenced so
    /// nothing inside it reads as structure.
    pub fn render(&self) -> String {
        let mut out = format!(
            "# Review bundle: {}\n\nRepo {}, round {}, tier {}. Reviewed head {}.\n",
            self.label, self.repo, self.round, self.tier, self.head
        );
        out.push_str("\n## Commits\n\n");
        match self.fix_from {
            Some(from) => out.push_str(&format!(
                "The fix since the head round {} reviewed, {}..{}:\n\n",
                self.round.saturating_sub(1),
                short(from),
                short(self.head)
            )),
            None => out.push_str(&format!(
                "Since {} ({}):\n\n",
                self.base,
                short(self.base_commit)
            )),
        }
        out.push_str("sha, author, subject length, subject:\n\n");
        block(&mut out, self.commits, "");
        out.push_str("\n## Diff stat\n\n");
        block(&mut out, self.diff_stat, "");
        out.push_str("\n## Diff\n\n");
        block(&mut out, self.diff, "diff");
        out.push_str("\n## Spec\n\n");
        match self.spec {
            Some(spec) => {
                out.push_str(&format!("From {}:\n\n", spec.name));
                block(&mut out, spec.text, "");
            }
            None => out.push_str("none\n"),
        }
        if let Some(previous) = self.previous {
            out.push_str(&format!(
                "\n## Previous review\n\nRound {}, {}. Mark each of its open findings fixed or still present.\n\n",
                self.round.saturating_sub(1),
                previous.name
            ));
            block(&mut out, previous.text, "");
        }
        if let Some(open) = self.open {
            previous_findings(&mut out, open);
        }
        out.push_str(
            "\n## Touched docs\n\nEach Markdown file the diff touches, whole when under 12 KB:\n",
        );
        for doc in &self.docs {
            match doc {
                Doc::Whole(doc) => {
                    out.push_str(&format!("\n### {}\n\n", doc.name));
                    block(&mut out, doc.text, "markdown");
                }
                Doc::TooLong(name) => out.push_str(&format!(
                    "\n### {name} (too long: open it around the changed lines)\n"
                )),
            }
        }
        out.push_str("\n## Coding standards\n\n");
        match self.standards {
            Some((standards, standing)) => {
                let name = standards.name;
                let base = format!("{} ({})", self.base, short(self.base_commit));
                out.push_str(&match standing {
                    Standing::Base => format!("From {name} at {base}:\n\n"),
                    Standing::Edited => format!(
                        "From {name} at {base}. The change under review edits this file. The base's text below judges the change; the edit is a change to judge, not a rule in force.\n\n"
                    ),
                    Standing::Proposed => format!(
                        "None at {base}. The change under review adds {name}, carried below as proposed: a change to judge, not a rule in force.\n\n"
                    ),
                });
                block(&mut out, standards.text, "");
            }
            None => out.push_str("none documented: the skill's baseline only\n"),
        }
        out.push_str("\n## Evidence\n\n");
        match self.evidence {
            Some(evidence) => {
                out.push_str("The builder's record of what it ran:\n\n");
                block(&mut out, evidence.text, "");
            }
            None => out.push_str("none\n"),
        }
        out
    }
}

/// Appends the previous round's open findings as JSON, with what a fix round does with them.
fn previous_findings(out: &mut String, open: &[Finding]) {
    let ledger =
        serde_json::json!({"findings": open.iter().map(Finding::to_value).collect::<Vec<_>>()});
    out.push_str(
        "\n## Previous findings\n\nThe previous round's open findings. Mark each in your ledger by its id as fixed or still_present; report a new finding only on a line this diff touches (a security problem or a hard standards violation anywhere).\n\n",
    );
    block(out, &format!("{ledger:#}"), "json");
}

/// Appends `text` in a fence longer than any backtick run inside it, with `info` as the
/// fence's language.
fn block(out: &mut String, text: &str, info: &str) {
    let fence = "`".repeat(longest_backtick_run(text).max(2) + 1);
    out.push_str(&format!("{fence}{info}\n{text}"));
    if !text.is_empty() && !text.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&format!("{fence}\n"));
}

fn longest_backtick_run(text: &str) -> usize {
    text.split(|c| c != '`').map(str::len).max().unwrap_or(0)
}

/// What every backend's report must end with, so Gantry can read it.
pub const REPORT_CONTRACT: &str = r#"End the report with its findings ledger, then the FINDINGS and VERDICT lines:

## Findings ledger

```json
{"findings": [{"severity": "blocking", "axis": "spec", "tag": "partial-requirement", "location": "src/lib.rs:12", "summary": "one line"}]}
```

One entry per open finding (an empty list when none is open): severity is blocking, advisory or question; axis is standards or spec; tag is one from the rubric's list."#;

/// What a fix round's reviewer is told on top of the report contract.
pub const FIX_ROUND: &str = r#"This is a fix round: the bundle's diff is only the fix, and its "Previous findings" are the open findings of the round before. Put each of them in your findings ledger again, whole and with its "id", and add `"status": "fixed"` or `"status": "still_present"`. Report a new finding (no id, `"status": "new"`) only on a line the fix touched, except a hard Standards violation or a security problem, which you report wherever it is. Gantry drops any other new finding."#;

/// What the Claude stand-in is told to be, before the reviewer rules.
const STANDIN_REVIEWER: &str = "You are the reviewer for the review bundle your prompt names. \
     Where your prompt carries the review skill, follow it and write the report in its format. \
     Where it carries none, judge the diff on two axes, standards (the bundle's coding standards) \
     and spec (the bundle's spec), and tag each finding with a short word of your own, `security` \
     for a security problem. Cover both axes in this one session, and end the report as your \
     prompt says. Your final message is the whole report. You read and report, and you change nothing: you edit no file, make no commit \
     and post no comment. Bash runs only commands that read, such as git diff, git log, git show, \
     sed -n and rg. Any other command is refused, and nobody can approve it.";

/// The Claude stand-in's whole system prompt: what it is, and the reviewer `rules` that Codex
/// and agy read from their own steering, when there are any.
pub fn standin_prompt(rules: Option<&str>) -> String {
    match rules {
        Some(rules) => format!(
            "{STANDIN_REVIEWER} The reviewer rules below apply too.\n\n{}\n",
            rules.trim()
        ),
        None => STANDIN_REVIEWER.to_owned(),
    }
}

/// The reviewer skill as a prompt carries it: its text without the front matter.
pub fn skill_body(skill: &str) -> &str {
    let Some(rest) = skill.strip_prefix("---\n") else {
        return skill;
    };
    rest.find("\n---\n")
        .map_or(skill, |end| &rest[end + "\n---\n".len()..])
}

/// The prompt a backend gets: the bundle is its whole input. With the reviewer `skill`, the
/// prompt carries it, so every backend reviews in one session without loading it; without,
/// `opening` is the backend's own first line, which loads it.
pub fn prompt(
    skill: Option<&str>,
    opening: &str,
    bundle: &str,
    spec: &str,
    previous: Option<&str>,
    fix_round: bool,
) -> String {
    let mut out = match skill {
        Some(skill) => format!(
            "{}\n\n---\n\n\
             Review the bundle at {bundle} with the skill above (it is the code-review skill: no \
             need to load it again).\n\
             The bundle is the whole input. Tests, network, gh and devlab are unavailable; open a \
             repo file only to read the context around a line the diff touches.\n",
            skill_body(skill).trim_end()
        ),
        None => format!(
            "{opening}\n\
             The review bundle is your whole input: {bundle}. It holds the commits, the diff stat, \
             the full diff, the spec, the previous review, the docs the diff touches, the repo's \
             standards (skip what they say tooling enforces) and the implementer's evidence. Open \
             other files only to check a specific claim. Do not run tests, builds, gh or devlab: \
             the sandbox cannot.\n"
        ),
    };
    out.push_str(&format!("Spec: {spec}\n"));
    if let Some(previous) = previous {
        out.push_str(&format!("Previous review: {previous}\n"));
    }
    out.push_str("Non-interactive run: nobody can answer questions.\n\n");
    out.push_str(REPORT_CONTRACT);
    out.push('\n');
    if fix_round {
        out.push('\n');
        out.push_str(FIX_ROUND);
        out.push('\n');
    }
    out
}

/// The tokens a reviewer's run record (`.jsonl`, `.agy.json`, `.claude.json`) says it spent,
/// counted as factory-stats counts a session: input, cached or not, and output. None when the
/// record names none.
pub fn tokens(cli: &str, record: &str) -> Option<u64> {
    let sum = |usage: &Value, keys: &[&str]| -> u64 {
        keys.iter()
            .filter_map(|key| usage.get(*key)?.as_u64())
            .sum()
    };
    match cli {
        "codex" => {
            let keys = [
                "input_tokens",
                "cache_write_input_tokens",
                "output_tokens",
                "reasoning_output_tokens",
            ];
            let turns: Vec<u64> = record
                .lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .filter(|event| event.get("type").and_then(Value::as_str) == Some("turn.completed"))
                .filter_map(|event| Some(sum(event.get("usage")?, &keys)))
                .collect();
            (!turns.is_empty()).then(|| turns.iter().sum())
        }
        "agy" => {
            let record: Value = serde_json::from_str(record).ok()?;
            let keys = ["input_tokens", "cache_read_tokens", "output_tokens"];
            Some(sum(record.get("usage")?, &keys))
        }
        "claude" => {
            let record: Value = serde_json::from_str(record).ok()?;
            let keys = [
                "input_tokens",
                "cache_read_input_tokens",
                "cache_creation_input_tokens",
                "output_tokens",
            ];
            Some(sum(record.get("usage")?, &keys))
        }
        _ => None,
    }
}

/// The model that answered a Claude run, by the `modelUsage` of its result: the one that wrote
/// the most, since Claude Code also asks a small model for side work. None when the result names
/// none.
pub fn answered_by(result: &str) -> Option<String> {
    let result: Value = serde_json::from_str(result).ok()?;
    let (key, usage) = result
        .get("modelUsage")?
        .as_object()?
        .iter()
        .max_by_key(|(_, usage)| usage["outputTokens"].as_u64())?;
    // The key can be an alias or carry a context size; the canonical name is the model's own.
    Some(usage["canonicalModel"].as_str().unwrap_or(key).to_owned())
}

/// How much a finding holds a review back: only blocking findings do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Blocking,
    Advisory,
    Question,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Blocking => "blocking",
            Severity::Advisory => "advisory",
            Severity::Question => "question",
        }
    }

    fn parse(word: &str) -> Option<Severity> {
        match word {
            "blocking" => Some(Severity::Blocking),
            "advisory" => Some(Severity::Advisory),
            "question" => Some(Severity::Question),
            _ => None,
        }
    }
}

/// One entry of a report's findings ledger.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub severity: Severity,
    /// `standards` or `spec`.
    pub axis: String,
    pub tag: String,
    /// Where it is, as `path:line`.
    pub location: String,
    pub summary: String,
    /// How a fix round numbered it for the reviewer to answer; empty on a first round.
    pub id: String,
    pub status: Status,
}

/// What a fix round's reviewer says of a finding.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status {
    /// Raised this round.
    #[default]
    New,
    /// An earlier finding the fix settled.
    Fixed,
    /// An earlier finding the fix left open.
    StillPresent,
    /// The reviewer gave none: a new finding, unless a fix round finds its id among the earlier
    /// ones.
    Unsaid,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Status::New | Status::Unsaid => "new",
            Status::Fixed => "fixed",
            Status::StillPresent => "still_present",
        }
    }

    fn parse(word: &str) -> Option<Status> {
        match word {
            "new" => Some(Status::New),
            "fixed" => Some(Status::Fixed),
            "still_present" => Some(Status::StillPresent),
            _ => None,
        }
    }
}

impl Finding {
    /// A finding a fix round keeps wherever it lies: a hard Standards violation or a security
    /// problem.
    pub fn is_exempt(&self) -> bool {
        self.tag == "security" || (self.axis == "standards" && self.severity == Severity::Blocking)
    }

    /// The finding as the one line a caller reads.
    pub fn line(&self) -> String {
        format!(
            "- [{}/{}] {}: {}",
            self.axis, self.tag, self.location, self.summary
        )
    }

    /// The finding as its findings-ledger entry.
    pub fn to_value(&self) -> Value {
        let mut value = serde_json::json!({
            "severity": self.severity.as_str(),
            "axis": self.axis,
            "tag": self.tag,
            "location": self.location,
            "summary": self.summary,
        });
        if !self.id.is_empty() {
            value["id"] = self.id.clone().into();
        }
        if !matches!(self.status, Status::New | Status::Unsaid) {
            value["status"] = self.status.as_str().into();
        }
        value
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Nothing blocking is open.
    Clean,
    Findings,
}

impl fmt::Display for Verdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Verdict::Clean => "clean",
            Verdict::Findings => "findings",
        })
    }
}

/// Open findings by severity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub blocking: u64,
    pub advisory: u64,
    pub question: u64,
}

/// What a report says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reading {
    pub verdict: Verdict,
    pub counts: Counts,
    /// The report's findings ledger; none when it holds no readable one.
    pub findings: Option<Vec<Finding>>,
    /// On a fix round, the earlier findings the fix settled and the ones it left open.
    pub fixed: u64,
    pub still_present: u64,
    /// On a fix round, the new findings dropped for lying outside the fix's lines.
    pub dropped: Vec<Finding>,
    /// The `key=value` words of its FINDINGS line, which the review event carries on.
    pub tallies: Vec<String>,
}

impl Reading {
    /// Reads a report. Its findings ledger, the last fenced `json` block, decides the verdict
    /// and the counts; without one, its VERDICT and FINDINGS lines do. None when it has
    /// neither.
    pub fn of(report: &str) -> Option<Reading> {
        let tallies = findings_line(report);
        if let Some(findings) = ledger(report) {
            return Some(Reading::counted(findings, Vec::new(), tallies));
        }
        let verdict = verdict_line(report)?;
        let tally = |keys: &[&str]| {
            keys.iter()
                .filter_map(|key| {
                    tallies
                        .iter()
                        .find_map(|word| word.strip_prefix(key)?.strip_prefix('='))
                        .and_then(|n| n.parse::<u64>().ok())
                })
                .sum()
        };
        let counts = Counts {
            blocking: tally(&["standards_hard", "spec_findings"]),
            advisory: tally(&["standards_judgement", "spec_advisory"]),
            question: tally(&["questions"]),
        };
        Some(Reading {
            verdict,
            counts,
            findings: None,
            fixed: tally(&["fixed"]),
            still_present: tally(&["still_present"]),
            dropped: Vec::new(),
            tallies,
        })
    }

    /// A reading of `findings`: the open ones (not fixed) decide the counts and the verdict.
    fn counted(findings: Vec<Finding>, dropped: Vec<Finding>, tallies: Vec<String>) -> Reading {
        let mut counts = Counts::default();
        let (mut fixed, mut still_present) = (0, 0);
        for finding in &findings {
            match finding.status {
                Status::Fixed => {
                    fixed += 1;
                    continue;
                }
                Status::StillPresent => still_present += 1,
                Status::New | Status::Unsaid => {}
            }
            match finding.severity {
                Severity::Blocking => counts.blocking += 1,
                Severity::Advisory => counts.advisory += 1,
                Severity::Question => counts.question += 1,
            }
        }
        Reading {
            verdict: if counts.blocking == 0 {
                Verdict::Clean
            } else {
                Verdict::Findings
            },
            counts,
            findings: Some(findings),
            fixed,
            still_present,
            dropped,
            tallies,
        }
    }

    /// Holds a fix round's reading to the round's rules. Each of the `previous` round's open
    /// findings the reviewer did not mark by its id stays open, as still present: nothing shows it
    /// fixed. One it returned by its id with no status is still present too. A new finding off the
    /// lines `fix` touched is dropped, unless it is hard or a security problem. A reading with no
    /// findings ledger is returned as it is.
    pub fn within(self, previous: &[Finding], fix: &Fix) -> Reading {
        let Some(mut findings) = self.findings else {
            return self;
        };
        for finding in &mut findings {
            if finding.status == Status::Unsaid {
                finding.status = if previous.iter().any(|p| p.id == finding.id) {
                    Status::StillPresent
                } else {
                    Status::New
                };
            }
        }
        let marked = |id: &str| {
            findings
                .iter()
                .any(|f| f.status != Status::New && f.id == id)
        };
        let unmarked: Vec<Finding> = previous
            .iter()
            .filter(|p| !marked(&p.id))
            .map(|p| Finding {
                status: Status::StillPresent,
                ..p.clone()
            })
            .collect();
        let (kept, dropped): (Vec<Finding>, Vec<Finding>) = findings
            .drain(..)
            .partition(|f| f.status != Status::New || f.is_exempt() || fix.touches(&f.location));
        let kept = kept.into_iter().chain(unmarked).collect();
        Reading::counted(kept, dropped, self.tallies)
    }

    /// The blocking findings, one line each.
    pub fn blocking_lines(&self) -> Vec<String> {
        self.findings
            .iter()
            .flatten()
            .filter(|finding| {
                finding.severity == Severity::Blocking && finding.status != Status::Fixed
            })
            .map(Finding::line)
            .collect()
    }

    /// The line a caller sees: `review <label>: <verdict> (n blocking, n advisory, n question) → <report>`.
    pub fn summary(&self, label: &str, report: &str) -> String {
        let fix = crate::finished::Fixes {
            fixed: self.fixed,
            still_present: self.still_present,
            dropped: self.dropped.len() as u64,
        };
        crate::finished::summary(label, &self.verdict.to_string(), self.counts, fix, report)
    }
}

/// The words after the report's last `FINDINGS:`, the one beside its VERDICT line.
fn findings_line(report: &str) -> Vec<String> {
    report
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("FINDINGS:"))
        .map(|rest| rest.split_whitespace().map(str::to_owned).collect())
        .unwrap_or_default()
}

/// The verdict of the report's last `VERDICT:` line.
fn verdict_line(report: &str) -> Option<Verdict> {
    let rest = report
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("VERDICT:"))?;
    match rest
        .trim_start()
        .split(|c: char| !c.is_ascii_lowercase())
        .next()?
    {
        "clean" => Some(Verdict::Clean),
        "findings" => Some(Verdict::Findings),
        _ => None,
    }
}

/// The findings a builder's evidence disputes, by its lines `f<n> disputed: <reason>`, one of which
/// may name several.
pub fn disputed(evidence: &str) -> BTreeSet<&str> {
    let is_id = |word: &str| {
        word.strip_prefix('f')
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    let mut found = BTreeSet::new();
    for line in evidence.lines() {
        let mut words = line
            .split(':')
            .next()
            .unwrap_or_default()
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|word| !word.is_empty())
            .peekable();
        if !words.peek().is_some_and(|word| is_id(word)) {
            continue;
        }
        let mut named = Vec::new();
        for word in words {
            match word {
                "disputed" => found.extend(named.drain(..)),
                "fixed" => named.clear(),
                id if is_id(id) => named.push(id),
                _ => {}
            }
        }
    }
    found
}

/// What a review's ticket drew from a reviewer trial, as its `review` event keeps it.
#[derive(Clone, Debug, PartialEq)]
pub struct Drawn {
    /// The trial, by the name events give it.
    pub trial: String,
    pub setting: Setting,
    /// The chance the draw had to give that setting.
    pub probability: f64,
}

impl Drawn {
    /// The draw a `review` event names; none when it names none.
    pub fn of_event(event: &Value) -> Option<Drawn> {
        Some(Drawn {
            trial: event["trial"].as_str()?.to_owned(),
            setting: Setting::parse(event["setting"].as_str()?).ok()?,
            probability: event["probability"].as_f64()?,
        })
    }
}

/// One run of a review, as its `review` event in the ledger records it.
#[derive(Clone, Debug)]
pub struct Record<'a> {
    pub repo: &'a str,
    pub label: &'a str,
    pub round: u32,
    pub base: &'a str,
    /// The commit the base named when the review ran.
    pub base_commit: &'a str,
    pub head: &'a str,
    pub spec: &'a str,
    /// The issue the spec is, as gh is asked for it; empty for a spec file or none.
    pub spec_issue: &'a str,
    /// The pool that ran the review, logged as `backend` and `pool`.
    pub backend: &'a str,
    /// The CLI that ran it (agy, codex or claude), logged as `reviewer`, as factory-stats reads it.
    pub reviewer: &'a str,
    pub tier: &'a str,
    /// Where the tier came from: spec, caller, detected or default.
    pub tier_source: &'a str,
    /// What the run that wrote the report spent, by its run record.
    pub tokens: Option<u64>,
    pub branch: &'a str,
    /// The files the whole diff touches, comma-joined.
    pub files: &'a str,
    pub bundle_bytes: Option<u64>,
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub duration_s: u64,
    /// The backends that ran out of quota before this one took the review, comma-joined.
    pub fallback_from: &'a str,
    /// The backends passed over without a try (agy with no usage answer or no active
    /// sandbox), comma-joined.
    pub skipped: &'a str,
    /// The backends whose run failed or timed out before the next one took the review,
    /// comma-joined.
    pub failed: &'a str,
    /// The review ran on Claude, the vendor whose agents write the work: no second vendor's
    /// eyes, logged as `same_vendor=true`.
    pub same_vendor: bool,
    pub report: &'a str,
    pub stream: &'a str,
    /// The run's findings ledger file.
    pub findings: &'a str,
    /// On a fix round, the head the previous round reviewed, where its diff started.
    pub from: &'a str,
    /// The build of gantry that ran the review, as `gantry --version` names it.
    pub build: &'a str,
    /// The follow-up issue the review's round 1 named, past another prefix's cap.
    pub follow_up: &'a str,
    /// On a fix round, the earlier findings the builder's evidence disputes, comma-joined, or `none`;
    /// empty when there was no evidence.
    pub disputed: &'a str,
    /// When the daemon noted the run's start: a wait on the label tells this run's event from
    /// an overlapping run's by it.
    pub began: Option<Timestamp>,
    /// The review tries a reviewer out, logged as `eval=true`, which factory-stats leaves out.
    pub eval: bool,
    /// What the review's ticket drew from a reviewer trial.
    pub drawn: Option<&'a Drawn>,
    /// The setting that ran, `harness:model:effort`, logged as `ran` beside what was drawn.
    pub ran: &'a str,
    /// The run failed because the model refused the review, logged as `outcome=refused`.
    pub refused: bool,
    /// What the report says, or why the run failed.
    pub result: Result<&'a Reading, &'a str>,
}

impl Record<'_> {
    /// The event's `key=value` pairs, as `gantry log review` takes them: the run, then its
    /// counts, then the report's FINDINGS words. Empty values are dropped when they are parsed.
    pub fn pairs(&self) -> Vec<String> {
        let (outcome, verdict, reason) = match self.result {
            Ok(reading) => ("ok", reading.verdict.to_string(), ""),
            Err(reason) if self.refused => ("refused", String::new(), reason),
            Err(reason) => ("error", String::new(), reason),
        };
        let mut pairs = vec![
            format!("repo={}", self.repo),
            format!("label={}", self.label),
            format!("round={}", self.round),
            format!("base={}", self.base),
            format!("base_commit={}", short(self.base_commit)),
            format!("from={}", short(self.from)),
            format!("head={}", short(self.head)),
            format!("branch={}", self.branch),
            format!("spec={}", self.spec),
            format!("spec_issue={}", self.spec_issue),
            format!("follow_up={}", self.follow_up),
            format!("outcome={outcome}"),
            format!("verdict={verdict}"),
            format!("reason={reason}"),
            format!("reviewer={}", self.reviewer),
            format!("tier={}", self.tier),
            format!("tier_source={}", self.tier_source),
            format!("pool={}", self.backend),
            format!("backend={}", self.backend),
            format!(
                "tokens={}",
                self.tokens.map_or_else(String::new, |n| n.to_string())
            ),
            format!("duration_s={}", self.duration_s),
            format!(
                "bundle_bytes={}",
                self.bundle_bytes
                    .map_or_else(String::new, |n| n.to_string())
            ),
            format!("files={}", self.files),
            format!("fallback_from={}", self.fallback_from),
            format!("skipped={}", self.skipped),
            format!("failed={}", self.failed),
            format!("same_vendor={}", if self.same_vendor { "true" } else { "" }),
            format!("eval={}", if self.eval { "true" } else { "" }),
            format!("model={}", self.model.unwrap_or_default()),
            format!("effort={}", self.effort.unwrap_or_default()),
            format!("report={}", self.report),
            format!("stream={}", self.stream),
            format!("build={}", self.build),
            format!(
                "began={}",
                self.began.map_or_else(String::new, |at| at.to_string())
            ),
        ];
        if let Some(drawn) = self.drawn {
            pairs.push(format!("trial={}", drawn.trial));
            pairs.push(format!("setting={}", drawn.setting));
            pairs.push(format!("probability={}", drawn.probability));
            pairs.push(format!("ran={}", self.ran));
        }
        if let Ok(reading) = self.result {
            let Counts {
                blocking,
                advisory,
                question,
            } = reading.counts;
            pairs.push(format!("findings={}", self.findings));
            pairs.push(format!("blocking={blocking}"));
            pairs.push(format!("advisory={advisory}"));
            pairs.push(format!("question={question}"));
            if self.round > 1 {
                pairs.push(format!("fixed={}", reading.fixed));
                pairs.push(format!("still_present={}", reading.still_present));
                pairs.push(format!("dropped={}", reading.dropped.len()));
                pairs.push(format!("disputed={}", self.disputed));
            }
            // A FINDINGS word joins only when it is `key=value` with a lowercase key the event
            // doesn't already set, so a stray word can neither overwrite a field nor be refused.
            let taken: Vec<String> = pairs
                .iter()
                .filter_map(|pair| Some(pair.split_once('=')?.0.to_owned()))
                .collect();
            let joins = |word: &&String| {
                word.split_once('=').is_some_and(|(key, _)| {
                    !key.is_empty()
                        && key.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
                        && !taken.iter().any(|own| own == key)
                })
            };
            pairs.extend(reading.tallies.iter().filter(joins).cloned());
        }
        pairs
    }
}

/// A commit as the ledger names it: its first 8 characters, as review.sh logged them.
pub fn short(sha: &str) -> &str {
    &sha[..sha.len().min(8)]
}

/// The findings in the report's last fenced `json` block, when it reads as a ledger.
fn ledger(report: &str) -> Option<Vec<Finding>> {
    let start = report.rfind("```json\n")? + "```json\n".len();
    // Read to the end of the JSON value, not to the next fence: a finding may quote one.
    let value: Value = serde_json::Deserializer::from_str(&report[start..])
        .into_iter()
        .next()?
        .ok()?;
    value
        .get("findings")?
        .as_array()?
        .iter()
        .map(finding)
        .collect()
}

fn finding(value: &Value) -> Option<Finding> {
    let text = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    Some(Finding {
        severity: Severity::parse(value.get("severity")?.as_str()?)?,
        axis: text("axis"),
        tag: text("tag"),
        location: text("location"),
        summary: text("summary"),
        id: text("id"),
        status: match value.get("status").and_then(Value::as_str) {
            Some(word) => Status::parse(word)?,
            None => Status::Unsaid,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cap_admits_rounds_1_and_2_then_3_and_4_for_an_escalation_then_one_light_review() {
        for (label, escalation, admitted) in [
            ("t1", false, false),
            ("t1", true, false),
            ("t1-r0", false, false),
            ("t1-r1", false, true),
            ("t1-r2", false, true),
            ("t1-r2", true, false),
            ("t1-r3", false, false),
            ("t1-r3", true, true),
            ("t1-r4", true, true),
            ("t1-r5", true, false),
            ("t1-r1-light", false, false),
            ("t1-r2-light", false, true),
            ("t1-r2-light", true, false),
            ("t1-r3-light", true, false),
            ("t1-r4-light", false, true),
            ("spec-x-r2", false, true),
        ] {
            let ask = Asked {
                escalation,
                ..Asked::default()
            };
            assert_eq!(
                admit(label, &ask).is_ok(),
                admitted,
                "{label} escalation={escalation}: {:?}",
                admit(label, &ask)
            );
        }
    }

    #[test]
    fn a_label_with_no_round_runs_only_as_a_standalone_review() {
        let standalone = Asked {
            standalone: true,
            ..Asked::default()
        };
        for label in [
            "retro-lab",
            "t434-r5-light-2",
            "retro-lab-light2",
            "t1-r",
            "-r1",
            "-r2-light",
            "t1-r02",
            "t1-r02-light",
        ] {
            assert_eq!(
                admit(label, &Asked::default()),
                Err(format!(
                    "{label} names no review round: label a ticket's review <prefix>-rN (<prefix>-rN-light after the last round), or pass --standalone for a review outside a ticket, such as a retro's"
                )),
                "{label}"
            );
            assert_eq!(admit(label, &standalone), Ok(()), "{label}");
        }
        for label in ["t1-r1", "t1-r2-light"] {
            assert_eq!(
                admit(label, &standalone),
                Err(format!(
                    "--standalone is for a review outside a ticket's rounds, not {label}"
                )),
                "{label}"
            );
        }
        let both = Asked {
            standalone: true,
            escalation: true,
            ..Asked::default()
        };
        assert!(admit("retro", &both).is_err());
        let follow_up = Asked {
            standalone: true,
            follow_up: Some("#7"),
            ..Asked::default()
        };
        assert_eq!(
            admit("retro", &follow_up),
            Err(
                "--follow-up opens a follow-up issue's first round, <prefix>-r1, not retro"
                    .to_owned()
            )
        );
    }

    fn past<'a>(label: &'a str, head: &'a str) -> Past<'a> {
        Past {
            label,
            base: "main",
            base_commit: "",
            head,
            branch: "",
            files: "",
        }
    }

    #[test]
    fn a_prefix_uses_its_cap_at_round_2_round_4_once_escalated_or_its_light_review() {
        let history = |labels: &[&'static str], escalated: &[&'static str]| History {
            repo: "repo",
            reviews: labels.iter().map(|label| past(label, "h")).collect(),
            escalated: escalated.to_vec(),
        };
        for (labels, escalated, capped) in [
            (&["t1-r1"][..], &[][..], false),
            (&["t1-r1", "t1-r2"], &[], true),
            (&["t1-r1", "t1-r2"], &["t1"], false),
            (&["t1-r3", "t1-r4"], &["t1"], true),
            (&["t1-r2-light"], &["t1"], true),
            (&["t10-r2", "t1x-r2", "t1"], &[], false),
        ] {
            assert_eq!(
                history(labels, escalated).capped("t1"),
                capped,
                "{labels:?} escalated {escalated:?}"
            );
        }
    }

    #[test]
    fn an_escalation_past_round_2_logs_its_own_event_when_the_lead_logged_none() {
        let flag = Asked {
            escalation: true,
            ..Asked::default()
        };
        let history = History {
            repo: "repo",
            reviews: vec![past("t1-r1", "a"), past("t1-r2", "b")],
            escalated: vec!["t2"],
        };
        let escalated = History {
            escalated: vec!["t1"],
            ..history.clone()
        };
        // With the flag, a round past 2 escalates the prefix itself; one the lead escalated
        // needs no second event.
        for label in ["t1-r3", "t1-r4", "t1-r4-light"] {
            assert_eq!(
                hold(label, &flag, &history, |_| Ok(false)),
                Ok(Some("t1")),
                "{label}"
            );
            assert_eq!(
                hold(label, &flag, &escalated, |_| Ok(false)),
                Ok(None),
                "{label}"
            );
        }
        // Round 2's light review is no escalation's: the flag escalates nothing there.
        assert_eq!(
            hold("t1-r2-light", &flag, &history, |_| Ok(false)),
            Err("--escalation is for rounds 3 and 4 and the light review after round 4, not t1-r2-light".to_owned())
        );
        assert_eq!(
            hold("t1-r2-light", &Asked::default(), &history, |_| Ok(false)),
            Ok(None)
        );
        // A light review past round 2 is an escalation's, flag or no flag.
        assert_eq!(
            hold("t1-r4-light", &Asked::default(), &history, |_| Ok(false)),
            Err("t1-r4-light follows an escalation the ledger has no escalation event for: run it with --escalation, which logs one, or report what is still open as open in your final report".to_owned())
        );
        assert_eq!(
            hold("t1-r4-light", &Asked::default(), &escalated, |_| Ok(false)),
            Ok(None)
        );
    }

    #[test]
    fn a_new_round_1_on_work_a_capped_prefix_reviewed_is_refused_unless_a_follow_up() {
        let history = History {
            repo: "repo",
            reviews: vec![
                past("t1-r1", "aaaa"),
                past("t1-r2", "bbbb"),
                past("t2-r1", "cccc"),
            ],
            escalated: vec![],
        };
        let refused = "t1fix-r1: bbbb was reviewed as t1-r2, and t1 has used its review cap: file a follow-up issue for what is still open and review its work with --follow-up #<issue>".to_owned();
        let same = |head: &'static str| move |past: &Past<'_>| Ok(past.head == head);
        assert_eq!(
            hold("t1fix-r1", &Asked::default(), &history, same("bbbb")),
            Err(refused)
        );
        assert!(hold("t1fix-r1", &Asked::default(), &history, same("aaaa")).is_err());
        let standalone = Asked {
            standalone: true,
            ..Asked::default()
        };
        assert!(hold("retro", &standalone, &history, same("aaaa")).is_err());
        // t2 has not used its cap, and later rounds continue their own work.
        assert_eq!(
            hold("t3-r1", &Asked::default(), &history, same("cccc")),
            Ok(None)
        );
        assert_eq!(
            hold("t1-r2-light", &Asked::default(), &history, same("bbbb")),
            Ok(None)
        );
        let follow_up = Asked {
            follow_up: Some("#9"),
            ..Asked::default()
        };
        assert_eq!(hold("t9-r1", &follow_up, &history, same("bbbb")), Ok(None));
    }

    #[test]
    fn a_spec_review_is_held_only_by_its_own_rounds_cap() {
        let history = History {
            repo: "repo",
            reviews: vec![
                past("t1-r1", "aaaa"),
                past("t1-r2", "bbbb"),
                past("spec-x-r1", "cccc"),
                past("spec-x-r2", "dddd"),
            ],
            escalated: vec![],
        };
        let same = |head: &'static str| move |past: &Past<'_>| Ok(past.head == head);
        // A spec branch holds every ticket's reviewed work: t1's cap does not hold it.
        assert_eq!(
            hold("spec-y-r1", &Asked::default(), &history, same("bbbb")),
            Ok(None)
        );
        assert_eq!(
            hold("spec-y-r2", &Asked::default(), &history, same("bbbb")),
            Ok(None)
        );
        // Nor does another spec's.
        assert_eq!(
            hold("spec-y-r1", &Asked::default(), &history, same("dddd")),
            Ok(None)
        );
        // Its own rounds do.
        assert_eq!(
            hold("spec-x-r1", &Asked::default(), &history, same("dddd")),
            Err("spec-x-r1: dddd was reviewed as spec-x-r2, and spec-x has used its review cap: file a follow-up issue for what is still open and review its work with --follow-up #<issue>".to_owned())
        );
        // A ticket's prefix keeps today's rule, on a spec's capped work too.
        assert!(hold("t2-r1", &Asked::default(), &history, same("bbbb")).is_err());
        assert!(hold("t2-r1", &Asked::default(), &history, same("dddd")).is_err());
        // A standalone review named spec-* is no spec's round: every capped prefix holds it.
        let standalone = Asked {
            standalone: true,
            ..Asked::default()
        };
        for head in ["bbbb", "dddd"] {
            assert!(
                hold("spec-check", &standalone, &history, same(head)).is_err(),
                "spec-check on {head}"
            );
        }
    }

    #[test]
    fn a_standalone_review_tied_to_a_capped_prefix_is_refused_naming_its_escalation() {
        let history = History {
            repo: "repo",
            reviews: vec![
                past("t1-r1", "aaaa"),
                past("t1-r2", "bbbb"),
                past("t2-r1", "cccc"),
                past("retro", "dddd"),
            ],
            escalated: vec![],
        };
        let tie = |head: &'static str, tie: Tie| {
            move |past: &Past<'_>| Ok((past.head == head).then_some(tie))
        };
        let escalation = "a standalone review is no round of t1's; rounds 3 and 4 need an escalation event for t1 in the ledger (gantry log escalation repo=repo prefix=t1) and --escalation, and without one, report what is still open as open in your final report";
        assert_eq!(
            hold_standalone("t1-fixdiff", None, &history, tie("bbbb", Tie::Base)),
            Err(format!(
                "t1-fixdiff: its base is work t1-r2 reviewed, and t1 has used its review cap: {escalation}"
            ))
        );
        assert_eq!(
            hold_standalone("t1-check", None, &history, tie("aaaa", Tie::Branch)),
            Err(format!(
                "t1-check: its branch holds work t1-r1 reviewed, and t1 has used its review cap: {escalation}"
            ))
        );
        let none = |_: &Past<'_>| Ok(None);
        assert_eq!(
            hold_standalone("t1-again", Some("t1-r2"), &history, none),
            Err(format!(
                "t1-again: its previous report is t1-r2's, and t1 has used its review cap: {escalation}"
            ))
        );
        // A prefix within its cap, a standalone review's own work, and untied work run.
        assert_eq!(
            hold_standalone(
                "t2-check",
                Some("t2-r1"),
                &history,
                tie("cccc", Tie::Branch)
            ),
            Ok(())
        );
        assert_eq!(
            hold_standalone("retro2", Some("retro"), &history, tie("dddd", Tie::Base)),
            Ok(())
        );
        assert_eq!(hold_standalone("retro2", None, &history, none), Ok(()));
        // Once the escalation's rounds are used too, only the report is left.
        let used = History {
            reviews: vec![past("t1-r3", "eeee"), past("t1-r4", "ffff")],
            escalated: vec!["t1"],
            ..history.clone()
        };
        assert_eq!(
            hold_standalone("t1-more", None, &used, tie("ffff", Tie::Base)),
            Err("t1-more: its base is work t1-r4 reviewed, and t1 has used its review cap: report what is still open as open in your final report".to_owned())
        );
        let lost = |_: &Past<'_>| Err("git merge-base: timed out".to_owned());
        assert_eq!(
            hold_standalone("t1-check", None, &history, lost),
            Err("t1-check: cannot tell whether t1-r2 reviewed this work: git merge-base: timed out; run the review again once git answers".to_owned())
        );
    }

    #[test]
    fn a_fresh_round_that_cannot_tell_its_work_from_capped_work_is_refused() {
        let history = History {
            repo: "repo",
            reviews: vec![past("t1-r1", "aaaa"), past("t1-r2", "bbbb")],
            escalated: vec![],
        };
        let lost =
            |_: &Past<'_>| Err("git rev-parse -q --verify main^{commit}: timed out".to_owned());
        assert_eq!(
            hold("t1fix-r1", &Asked::default(), &history, lost),
            Err("t1fix-r1: cannot tell whether t1-r1 reviewed this work: git rev-parse -q --verify main^{commit}: timed out; run the review again once git answers".to_owned())
        );
    }

    #[test]
    fn a_saved_spec_is_the_issue_of_its_number_title_or_body() {
        let saved = "# #12 Add a\n\nAdd a.txt.\n";
        assert!(saved_issue_is(saved, "# #12 Add a\n\nAdd a.txt.\n"));
        assert!(saved_issue_is(saved, "# #12 Add a\n\nAdd a.txt, then b.\n"));
        assert!(saved_issue_is(saved, "# #12 Add a file\n\nAdd a.txt.\n"));
        assert!(saved_issue_is("# #12\n", "# #12\n\n\n"));
        // The same number in another repo is another issue: the heading names no repo.
        for fetched in [
            "# #12 Fix b\n\nFix b.txt.\n",
            "# #13 Add a\n\nAdd a.txt.\n",
            "# #x12 Add a\n\nAdd a.txt.\n",
            "",
        ] {
            assert!(!saved_issue_is(saved, fetched), "{fetched:?}");
        }
        assert!(!saved_issue_is("# #12 Add a\n", "# #12 Fix b\n\n\n"));
        for text in [
            "",
            "# Add a\n",
            "# #x12 Add a\n",
            "text\n# #12 Add a\n",
            "# # Add a\n",
        ] {
            assert!(!saved_issue_is(text, text), "{text:?}");
        }
    }

    #[test]
    fn a_follow_up_names_the_first_round_of_its_review() {
        let follow_up = |label| {
            admit(
                label,
                &Asked {
                    follow_up: Some("#7"),
                    ..Asked::default()
                },
            )
        };
        assert_eq!(follow_up("t1fix-r1"), Ok(()));
        for label in ["t1fix-r2", "t1fix-r2-light"] {
            assert_eq!(
                follow_up(label),
                Err(format!(
                    "--follow-up opens a follow-up issue's first round, <prefix>-r1, not {label}"
                )),
                "{label}"
            );
        }
    }

    #[test]
    fn a_later_round_and_a_light_review_continue_the_round_before() {
        for (label, previous) in [
            ("t1", None),
            ("t1-r1", None),
            ("t1-r2", Some("t1-r1")),
            ("spec-x-r4", Some("spec-x-r3")),
            ("t1-r2-light", Some("t1-r2")),
            ("t1-light", None),
        ] {
            assert_eq!(Place::of(label).previous().as_deref(), previous, "{label}");
        }
        assert_eq!(round("t1-r2-light", true), 3);
        assert_eq!(round("t1-r4-light", false), 5);
    }

    #[test]
    fn round_is_the_label_suffix_else_1_and_2_for_a_first_label_with_a_previous_report() {
        for (label, has_previous, round) in [
            ("t1", false, 1),
            ("t1", true, 2),
            ("t1-r1", false, 1),
            ("t1-r1", true, 2),
            ("t1-r3", true, 3),
            ("t1-r12", false, 12),
            ("t1-r", false, 1),
            ("t1-rx", false, 1),
            ("t1-r2b", false, 1),
        ] {
            assert_eq!(
                super::round(label, has_previous),
                round,
                "{label} {has_previous}"
            );
        }
    }

    #[test]
    fn a_ledger_names_the_head_it_reviewed_and_the_findings_still_open() {
        let ledger = r#"{"head": "abc123", "findings": [
            {"severity": "blocking", "axis": "spec", "tag": "t", "location": "a:1", "summary": "one", "id": "f1", "status": "fixed"},
            {"severity": "advisory", "axis": "standards", "tag": "u", "location": "b:2", "summary": "two", "id": "f2", "status": "still_present"},
            {"severity": "blocking", "axis": "spec", "tag": "t", "location": "c:3", "summary": "three"}
        ]}"#;
        let previous = Previous::of_ledger(ledger).unwrap();
        assert_eq!(previous.head, "abc123");
        let open: Vec<(&str, &str, Status)> = previous
            .open
            .iter()
            .flatten()
            .map(|f| (f.id.as_str(), f.summary.as_str(), f.status))
            .collect();
        // A fixed finding is not open; the rest are renumbered for this round.
        assert_eq!(
            open,
            [("f1", "two", Status::New), ("f2", "three", Status::New)]
        );
        let bare = Previous::of_ledger(r#"{"head": "abc123", "findings": null}"#).unwrap();
        assert_eq!(bare.open, None);
        for ledger in ["", "not json", "{}", r#"{"head": ""}"#, r#"{"head": 4}"#] {
            assert_eq!(Previous::of_ledger(ledger), None, "{ledger}");
        }
    }

    #[test]
    fn labels_are_letters_digits_underscore_and_dash() {
        for good in ["t1", "t1-r2", "A_b-9"] {
            assert_eq!(check_label(good), Ok(()), "{good}");
        }
        for bad in ["", "t1/r1", "../x", "t 1", "t1.r1", "é"] {
            let refused = check_label(bad).unwrap_err();
            assert!(refused.ends_with(&format!("got: {bad:?}")), "{refused}");
        }
    }

    #[test]
    fn an_issue_ref_is_a_number_a_hash_number_an_owner_repo_ref_or_an_issue_url() {
        for (spec, issue) in [
            // gh takes another repo's issue by its URL.
            (
                "CPT-Dawn/Gantry#1",
                Some("https://github.com/CPT-Dawn/Gantry/issues/1"),
            ),
            ("o.r/r_2#34", Some("https://github.com/o.r/r_2/issues/34")),
            ("o/r#", None),
            ("o#1", None),
            ("o/r/x#1", None),
            ("/r#1", None),
            ("o/#1", None),
            ("o/r#1a", None),
            ("docs/spec.md", None),
            ("12", Some("12")),
            ("#12", Some("12")),
            (
                "https://github.com/o/r/issues/12",
                Some("https://github.com/o/r/issues/12"),
            ),
            ("spec.md", None),
            ("#", None),
            ("", None),
            ("12a", None),
            ("-12", None),
            ("https://github.com/o/r/pull/12", None),
            ("https://github.com/o/r/issues/12/x", None),
            ("https://github.com//r/issues/12", None),
            ("https://example.com/o/r/issues/12", None),
        ] {
            assert_eq!(issue_ref(spec).as_deref(), issue, "{spec}");
        }
    }

    #[test]
    fn a_bundle_part_is_fenced_longer_than_any_backtick_run_inside_it() {
        let mut out = String::new();
        block(&mut out, "a ````rust fence\n", "");
        assert_eq!(out, "`````\na ````rust fence\n`````\n");
        let mut out = String::new();
        block(&mut out, "no newline", "diff");
        assert_eq!(out, "```diff\nno newline\n```\n");
    }

    #[test]
    fn a_skills_front_matter_is_left_out_of_the_prompt() {
        assert_eq!(skill_body("---\nname: x\n---\n# Review\n"), "# Review\n");
        assert_eq!(skill_body("# No front matter\n"), "# No front matter\n");
        let prompt = prompt(
            Some("---\nname: x\n---\n# Review\n"),
            "/code-review",
            "/b.md",
            "none",
            None,
            false,
        );
        assert!(
            prompt
                .starts_with("# Review\n\n---\n\nReview the bundle at /b.md with the skill above"),
            "{prompt}"
        );
        assert!(!prompt.contains("/code-review"), "{prompt}");
    }

    #[test]
    fn tokens_are_counted_from_each_reviewers_run_record() {
        let codex = "{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":1000,\"cached_input_tokens\":900,\"output_tokens\":20}}\n{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":5,\"reasoning_output_tokens\":5}}\n";
        assert_eq!(tokens("codex", codex), Some(1030));
        assert_eq!(tokens("codex", "{\"type\":\"turn.failed\"}\n"), None);
        let agy =
            r#"{"usage": {"input_tokens": 100, "cache_read_tokens": 50, "output_tokens": 10}}"#;
        assert_eq!(tokens("agy", agy), Some(160));
        let claude = r#"{"usage": {"input_tokens": 5, "cache_read_input_tokens": 5, "cache_creation_input_tokens": 5, "output_tokens": 5}}"#;
        assert_eq!(tokens("claude", claude), Some(20));
        assert_eq!(tokens("agy", "not json"), None);
    }

    #[test]
    fn the_ledger_decides_the_counts_and_the_verdict() {
        let report = "x\n```json\n{\"findings\": [\n\
            {\"severity\": \"advisory\", \"axis\": \"spec\", \"tag\": \"t\", \"location\": \"a:1\", \"summary\": \"s\"},\n\
            {\"severity\": \"blocking\", \"axis\": \"standards\", \"tag\": \"u\", \"location\": \"b:2\", \"summary\": \"v\"}\n\
            ]}\n```\nFINDINGS: standards_hard=0 tags=t,u\nVERDICT: clean\n";
        let reading = Reading::of(report).unwrap();
        assert_eq!(reading.verdict, Verdict::Findings);
        assert_eq!(
            reading.counts,
            Counts {
                blocking: 1,
                advisory: 1,
                question: 0
            }
        );
        assert_eq!(reading.blocking_lines(), ["- [standards/u] b:2: v"]);
        assert_eq!(reading.tallies, ["standards_hard=0", "tags=t,u"]);
        assert_eq!(
            reading.summary("t1", "r.md"),
            "review t1: findings (1 blocking, 1 advisory, 0 question) → r.md"
        );
    }

    #[test]
    fn an_empty_ledger_is_clean() {
        let reading = Reading::of("```json\n{\"findings\": []}\n```\n").unwrap();
        assert_eq!(reading.verdict, Verdict::Clean);
        assert_eq!(reading.findings, Some(vec![]));
    }

    #[test]
    fn without_a_readable_ledger_the_findings_and_verdict_lines_decide() {
        for (report, verdict, blocking, advisory, question) in [
            (
                "FINDINGS: standards_hard=1 standards_judgement=2 spec_findings=3 spec_advisory=4 questions=5\nVERDICT: findings\n",
                Verdict::Findings,
                4,
                6,
                5,
            ),
            ("VERDICT: clean.\n", Verdict::Clean, 0, 0, 0),
            (
                "```json\nnot json\n```\nVERDICT: findings\nVERDICT: clean\n",
                Verdict::Clean,
                0,
                0,
                0,
            ),
        ] {
            let reading = Reading::of(report).unwrap();
            assert_eq!(reading.verdict, verdict, "{report}");
            assert_eq!(
                reading.counts,
                Counts {
                    blocking,
                    advisory,
                    question
                },
                "{report}"
            );
            assert_eq!(reading.findings, None, "{report}");
        }
        for report in ["", "prose\n", "VERDICT: maybe\n"] {
            assert_eq!(Reading::of(report), None, "{report}");
        }
    }

    fn entry(severity: &str, axis: &str, tag: &str, location: &str, extra: &str) -> String {
        format!(
            r#"{{"severity": "{severity}", "axis": "{axis}", "tag": "{tag}", "location": "{location}", "summary": "s"{extra}}}"#
        )
    }

    fn report_of(entries: &[String]) -> String {
        format!(
            "```json\n{{\"findings\": [{}]}}\n```\nVERDICT: findings\n",
            entries.join(",")
        )
    }

    #[test]
    fn a_fixed_finding_is_not_open_and_a_fix_rounds_ledger_counts_what_it_settled() {
        let report = report_of(&[
            entry(
                "blocking",
                "spec",
                "t",
                "a:1",
                r#", "id": "f1", "status": "fixed""#,
            ),
            entry(
                "blocking",
                "spec",
                "t",
                "b:2",
                r#", "id": "f2", "status": "still_present""#,
            ),
            entry("advisory", "standards", "u", "c:3", r#", "status": "new""#),
            entry("advisory", "standards", "u", "c:4", ""),
        ]);
        let reading = Reading::of(&report).unwrap();
        assert_eq!(reading.verdict, Verdict::Findings);
        assert_eq!(
            reading.counts,
            Counts {
                blocking: 1,
                advisory: 2,
                question: 0
            }
        );
        assert_eq!((reading.fixed, reading.still_present), (1, 1));
        assert_eq!(reading.blocking_lines(), ["- [spec/t] b:2: s"]);
        let only_fixed = Reading::of(&report_of(&[entry(
            "blocking",
            "spec",
            "t",
            "a:1",
            r#", "id": "f1", "status": "fixed""#,
        )]))
        .unwrap();
        assert_eq!(only_fixed.verdict, Verdict::Clean);
        assert_eq!(only_fixed.blocking_lines(), Vec::<String>::new());
    }

    const FIX: &str = "diff --git a/src/lib.rs b/src/lib.rs
index 1..2 100644
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -10,4 +10,5 @@ fn x() {
 context
-gone
+new one
+new two
 context
 context
diff --git a/old.rs b/old.rs
deleted file mode 100644
--- a/old.rs
+++ /dev/null
@@ -1,2 +0,0 @@
-a
-b
diff --git a/README.md b/README.md
--- a/README.md
+++ b/README.md
@@ -1 +1 @@
-x
+y
";

    #[test]
    fn a_location_is_touched_when_the_fix_changed_or_deleted_a_line_there() {
        let fix = Fix::of_diff(FIX);
        for (location, touched) in [
            ("src/lib.rs:11", true),
            ("src/lib.rs:12", true),
            ("src/lib.rs:13", false),
            ("src/lib.rs:10", false),
            ("src/lib.rs:9-11", true),
            ("src/lib.rs:12-30", true),
            ("src/lib.rs:13-30", false),
            ("src/lib.rs:12:5", true),
            ("./src/lib.rs:12", true),
            ("`src/lib.rs:12`", true),
            ("src/lib.rs", true),
            ("README.md:1", true),
            ("README.md:2", false),
            ("old.rs:1", false),
            ("other.rs:1", false),
            ("", false),
            ("spec", false),
        ] {
            assert_eq!(fix.touches(location), touched, "{location}");
        }
    }

    #[test]
    fn a_path_with_a_space_is_read_without_the_tab_git_ends_it_with() {
        let fix = Fix::of_diff("--- a/my notes.md\t\n+++ b/my notes.md\t\n@@ -1 +1 @@\n-x\n+y\n");
        assert!(fix.touches("my notes.md:1"));
    }

    #[test]
    fn a_new_finding_off_the_fix_is_dropped_unless_hard_or_security() {
        let previous = Previous::of_ledger(&format!(
            r#"{{"head": "h", "findings": [{}, {}, {}]}}"#,
            entry("blocking", "spec", "t", "a:1", ""),
            entry("blocking", "spec", "t", "b:2", ""),
            entry("advisory", "standards", "u", "c:3", "")
        ))
        .unwrap();
        let open = previous.open.unwrap();
        let report = report_of(&[
            entry(
                "blocking",
                "spec",
                "t",
                "a:1",
                r#", "id": "f1", "status": "fixed""#,
            ),
            // f2 is not answered: it stays open. f3 is answered.
            entry(
                "advisory",
                "standards",
                "u",
                "c:3",
                r#", "id": "f3", "status": "still_present""#,
            ),
            entry(
                "blocking",
                "spec",
                "partial-requirement",
                "src/lib.rs:11",
                "",
            ),
            entry(
                "blocking",
                "spec",
                "partial-requirement",
                "src/lib.rs:90",
                "",
            ),
            entry(
                "advisory",
                "standards",
                "mysterious-name",
                "elsewhere.rs:1",
                "",
            ),
            entry(
                "blocking",
                "standards",
                "missing-test",
                "elsewhere.rs:2",
                "",
            ),
            entry("blocking", "spec", "security", "elsewhere.rs:3", ""),
            entry("question", "spec", "spec-conflict", "", ""),
        ]);

        let reading = Reading::of(&report)
            .unwrap()
            .within(&open, &Fix::of_diff(FIX));

        let kept: Vec<&str> = reading
            .findings
            .iter()
            .flatten()
            .map(|f| f.location.as_str())
            .collect();
        assert_eq!(
            kept,
            [
                "a:1",
                "c:3",
                "src/lib.rs:11",
                "elsewhere.rs:2",
                "elsewhere.rs:3",
                "b:2"
            ]
        );
        let dropped: Vec<&str> = reading
            .dropped
            .iter()
            .map(|f| f.location.as_str())
            .collect();
        assert_eq!(dropped, ["src/lib.rs:90", "elsewhere.rs:1", ""]);
        assert_eq!((reading.fixed, reading.still_present), (1, 2));
        assert_eq!(
            reading.counts,
            Counts {
                blocking: 4,
                advisory: 1,
                question: 0
            }
        );
        assert_eq!(reading.verdict, Verdict::Findings);
        let carried = reading.findings.unwrap().pop().unwrap();
        assert_eq!(
            (carried.id.as_str(), carried.status),
            ("f2", Status::StillPresent)
        );
    }

    fn record<'a>(result: Result<&'a Reading, &'a str>) -> Record<'a> {
        Record {
            repo: "repo",
            label: "t1-r1",
            round: 1,
            base: "main",
            base_commit: "0123456789abcdef",
            head: "abcdef0123456789",
            spec: "none",
            spec_issue: "",
            backend: "codex",
            reviewer: "codex",
            tier: "standard",
            tier_source: "default",
            tokens: Some(42),
            branch: "work",
            files: "a.rs,b.rs",
            bundle_bytes: Some(900),
            model: Some("m"),
            effort: None,
            duration_s: 7,
            fallback_from: "",
            skipped: "agy",
            failed: "",
            same_vendor: false,
            report: "r.md",
            stream: "r.jsonl",
            findings: "r.findings.json",
            from: "",
            build: "ed05528-dirty",
            follow_up: "",
            disputed: "",
            began: Some(Timestamp::from_unix_millis(1_000)),
            eval: false,
            drawn: None,
            ran: "codex:m:",
            refused: false,
            result,
        }
    }

    #[test]
    fn the_evidence_names_the_findings_it_disputes() {
        let evidence = "- f1 fixed: the test for f9 is disputed\n- **f2** disputed: out of scope\n\
             f3 / f4 disputed (a question now): the owner's\nf5 fixed, f6 disputed: both\n\
             the reviewer disputed f7: no\n";
        assert_eq!(
            disputed(evidence).into_iter().collect::<Vec<_>>(),
            ["f2", "f3", "f4", "f6"]
        );
    }

    #[test]
    fn an_ok_record_carries_its_counts_and_the_findings_words() {
        let reading =
            Reading::of("FINDINGS: standards_hard=9\nFINDINGS: standards_hard=1 junk =x outcome=lie Bad=1 tags=x\nVERDICT: findings\n").unwrap();
        let pairs = record(Ok(&reading)).pairs();
        for pair in [
            "outcome=ok",
            "verdict=findings",
            "reason=",
            "reviewer=codex",
            "backend=codex",
            "model=m",
            "effort=",
            "duration_s=7",
            "skipped=agy",
            "head=abcdef01",
            "base_commit=01234567",
            "tier=standard",
            "tier_source=default",
            "pool=codex",
            "tokens=42",
            "branch=work",
            "files=a.rs,b.rs",
            "bundle_bytes=900",
            "findings=r.findings.json",
            "blocking=1",
            "standards_hard=1",
            "tags=x",
            "build=ed05528-dirty",
            "began=1970-01-01T00:00:01.000Z",
        ] {
            assert!(pairs.iter().any(|p| p == pair), "{pair} in {pairs:?}");
        }
        for dropped in ["junk", "=x", "outcome=lie", "Bad=1", "standards_hard=9"] {
            assert!(
                !pairs.iter().any(|p| p == dropped),
                "{dropped} in {pairs:?}"
            );
        }
    }

    #[test]
    fn a_failed_record_carries_its_reason_and_no_verdict() {
        let pairs = record(Err("codex exited 1")).pairs();
        assert!(pairs.iter().any(|p| p == "outcome=error"), "{pairs:?}");
        assert!(pairs.iter().any(|p| p == "verdict="), "{pairs:?}");
        assert!(
            pairs.iter().any(|p| p == "reason=codex exited 1"),
            "{pairs:?}"
        );
        assert!(
            !pairs.iter().any(|p| p.starts_with("blocking=")),
            "{pairs:?}"
        );
    }

    #[test]
    fn a_finding_that_quotes_a_fence_does_not_end_the_ledger() {
        for quoted in ["```", "use ```json\\n{}\\n``` here"] {
            let entry = entry("advisory", "spec", "t", "a.md:1", "")
                .replace(r#""summary": "s""#, &format!(r#""summary": "{quoted}""#));
            for report in [
                report_of(std::slice::from_ref(&entry)),
                format!("```json\n{{\"findings\": [{entry}]}}```\nVERDICT: findings\n"),
            ] {
                let reading = Reading::of(&report).unwrap();
                assert_eq!(reading.counts.advisory, 1, "{report}");
                assert_eq!(reading.verdict, Verdict::Clean, "{report}");
            }
        }
    }

    #[test]
    fn an_old_finding_returned_with_no_status_is_still_present_and_counts_once() {
        let previous = Previous::of_ledger(&format!(
            r#"{{"head": "h", "findings": [{}, {}]}}"#,
            entry("blocking", "spec", "t", "src/lib.rs:11", ""),
            entry("blocking", "spec", "t", "b:2", "")
        ))
        .unwrap();
        let report = report_of(&[
            entry("blocking", "spec", "t", "src/lib.rs:11", r#", "id": "f1""#),
            entry("blocking", "spec", "t", "b:2", r#", "id": "f2""#),
            // An id no old finding has, and a finding said to be new, are new findings.
            entry("advisory", "spec", "u", "src/lib.rs:12", r#", "id": "f3""#),
            entry(
                "question",
                "spec",
                "u",
                "README.md:1",
                r#", "id": "f1", "status": "new""#,
            ),
        ]);

        let reading = Reading::of(&report)
            .unwrap()
            .within(&previous.open.unwrap(), &Fix::of_diff(FIX));

        assert_eq!(
            reading.counts,
            Counts {
                blocking: 2,
                advisory: 1,
                question: 1
            }
        );
        assert_eq!((reading.still_present, reading.dropped.len()), (2, 0));
    }
}
