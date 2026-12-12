//! factory-stats' reports, moved into the factory: measures over a window of the metrics store,
//! compared with the window before, rendered as the scorecard the bun tool's `report.ts` wrote,
//! byte for byte, then the lead peaks and learned needs it never had. Every metric names its
//! lever: the harness file or habit that moves it.
//!
//! The rows come in as arguments, in the order SQLite gave them to the bun tool (a table's own
//! order; events by time, then by row), so ties fall the way they fell there.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};

use super::git::HarnessCommit;
use super::js;

/// One row of the `sessions` table. A count the store holds as NULL is 0, as JavaScript adds
/// it; `requests` keeps its NULL, which `=== 0` and `> 0` tell apart.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Session {
    pub id: String,
    pub parent: Option<String>,
    pub file: String,
    pub kind: String,
    pub repo: Option<String>,
    pub branch: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub harness: Option<String>,
    pub started: Option<i64>,
    pub requests: Option<f64>,
    pub input: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub output: f64,
    pub prompts: f64,
    pub interrupts: f64,
    pub rejections: f64,
    pub compactions: f64,
    pub tool_calls: f64,
    pub skills: Option<String>,
    pub agent: Option<String>,
    pub reviews: Option<String>,
}

/// One row of the `tool_errors` table, the fields a report reads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolError {
    pub session: String,
    pub ts: Option<i64>,
    pub tool: String,
    pub cls: String,
    pub kind: String,
    pub snippet: String,
}

/// One row of the `events` table: its ledger line, parsed.
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub ts: i64,
    pub kind: String,
    pub repo: Option<String>,
    pub data: Value,
}

/// One row of the `commits` table.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Commit {
    pub repo: String,
    pub ts: i64,
    pub kind: Option<String>,
    pub files: Vec<String>,
}

/// One row of the `ci_runs` table.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CiRun {
    pub repo: String,
    pub branch: Option<String>,
    pub conclusion: Option<String>,
    pub ts: i64,
}

/// One row of the `prs` table.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pr {
    pub repo: String,
    pub state: Option<String>,
    pub created: i64,
    pub merged: Option<i64>,
}

/// What a report reads: the store's rows, in its order, and the DotFiles harness commits.
#[derive(Clone, Debug, Default)]
pub struct Store {
    pub sessions: Vec<Session>,
    pub tool_errors: Vec<ToolError>,
    pub events: Vec<Event>,
    pub commits: Vec<Commit>,
    pub ci_runs: Vec<CiRun>,
    pub prs: Vec<Pr>,
    pub harness: Vec<HarnessCommit>,
}

const WEEK: i64 = 7 * 86400;

/// The friction reports a scorecard lists; the rest are counted.
const FRICTION_ROWS: usize = 20;

/// A branch Dependabot pushed: its CI runs say how dependency bumps fare, not how the
/// factory's pushes do.
fn bot_branch(r: &CiRun) -> bool {
    r.branch
        .as_deref()
        .is_some_and(|b| b.starts_with("dependabot/"))
}

/// The share of branches whose first run in `runs` (sorted by time) failed.
fn first_failed(runs: &[&CiRun]) -> M {
    let mut first: Vec<(String, &CiRun)> = Vec::new();
    for r in runs {
        let k = format!("{}/{}", r.repo, r.branch.as_deref().unwrap_or("null"));
        if !first.iter().any(|(f, _)| *f == k) {
            first.push((k, r));
        }
    }
    ratio(
        len(first
            .iter()
            .filter(|(_, r)| r.conclusion.as_deref() == Some("failure"))
            .count()),
        len(first.len()),
    )
}

/// The span a report measures, unix seconds from `from` up to `to`, and the repo it is
/// narrowed to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Window {
    pub from: i64,
    pub to: i64,
    pub repo: Option<String>,
}

impl Window {
    /// This window a week earlier: the reviews and feat commits whose 7-day outcome has had its
    /// full week by the time this window ends.
    pub fn week_earlier(&self) -> Window {
        Window {
            from: self.from - WEEK,
            to: self.to - WEEK,
            repo: self.repo.clone(),
        }
    }

    /// The window before: as long as this one, ending where it starts.
    pub fn previous(&self) -> Window {
        Window {
            from: self.from - (self.to - self.from),
            to: self.from,
            repo: self.repo.clone(),
        }
    }

    pub fn json(&self) -> Value {
        let mut out = Map::new();
        out.insert("from".into(), json!(self.from));
        out.insert("to".into(), json!(self.to));
        if let Some(repo) = &self.repo {
            out.insert("repo".into(), json!(repo));
        }
        Value::Object(out)
    }
}

/// A measure and the sample behind it; no value when there is no data.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct M {
    pub v: Option<f64>,
    pub n: f64,
}

impl M {
    const NONE: M = M { v: None, n: 0.0 };

    fn json(self) -> Value {
        json!({"v": self.v.map(num), "n": num(self.n)})
    }
}

/// A JSON number as JavaScript writes it: an integral value as an integer.
pub fn num(x: f64) -> Value {
    if x.is_finite() && x.fract() == 0.0 && x.abs() < 9.0e15 {
        json!(x as i64)
    } else if x.is_finite() {
        json!(x)
    } else {
        Value::Null
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fmt {
    Percent,
    One,
    K,
    N,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Area {
    Quality,
    Efficiency,
    Reliability,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Better {
    Up,
    Down,
    Neither,
}

const KINDS: [&str; 3] = ["attended", "lead", "headless"];

struct Def {
    key: String,
    area: Area,
    label: String,
    fmt: Fmt,
    better: Better,
    lever: &'static str,
    per_kind: bool,
}

fn defs() -> Vec<Def> {
    use Area::{Efficiency as E, Quality as Q, Reliability as R};
    use Better::{Down, Neither, Up};
    use Fmt::{K, N, One, Percent as P};
    let one = |key: &str, area, label: &str, fmt, better, lever| Def {
        key: key.to_owned(),
        area,
        label: label.to_owned(),
        fmt,
        better,
        lever,
        per_kind: false,
    };
    let per_kind = |key: &str, label: &str, fmt, lever: &'static str| -> Vec<Def> {
        KINDS
            .iter()
            .map(|kind| Def {
                key: format!("{key}:{kind}"),
                area: E,
                label: label.replace("{kind}", kind),
                fmt,
                better: Down,
                lever,
                per_kind: true,
            })
            .collect()
    };
    let mut d = vec![
        one(
            "r1Clean",
            Q,
            "Reviews clean on round 1",
            P,
            Up,
            "tdd/implement skills, the repo's CODING_STANDARDS.md and checks",
        ),
        one(
            "findings",
            Q,
            "Findings per review",
            One,
            Down,
            "same; the recurring tags below name the check or rule to add",
        ),
        one(
            "capHits",
            Q,
            "Round-2 reviews still with findings",
            P,
            Down,
            "to-spec/to-tickets (ticket size, clarity)",
        ),
        one(
            "ciPass",
            Q,
            "CI runs passing (Dependabot branches apart)",
            P,
            Up,
            "run the CI command locally before push (hook or skill step)",
        ),
        one(
            "ciFirstFail",
            Q,
            "Branches whose first CI run failed (Dependabot's apart)",
            P,
            Down,
            "pre-push hook that matches CI",
        ),
        one(
            "ciBotFirstFail",
            Q,
            "Dependabot branches whose first CI run failed",
            P,
            Down,
            "dependency bumps that break the build: fix, pin or close the PR",
        ),
        one(
            "rework",
            Q,
            "Feat commits a week before the window followed by a fix to the same files within 7 days",
            P,
            Down,
            "review depth, tests at the seam",
        ),
        one("reverts", Q, "Reverts", N, Down, "review, CI"),
        one(
            "prMerged",
            Q,
            "PRs opened that merged",
            P,
            Up,
            "spec quality, review",
        ),
    ];
    d.extend(per_kind(
        "tokens",
        "Tokens per {kind} session incl. subagents (median)",
        K,
        "skill and steering size, tool economy, effort level",
    ));
    d.extend(per_kind(
        "requests",
        "API requests per {kind} session (median)",
        One,
        "tool economy (fewer, fuller calls), effort level, subagent fan-out",
    ));
    d.push(one(
        "promptPerRequest",
        E,
        "Prompt tokens per request (mean)",
        K,
        Down,
        "skill and steering size, context economy (slices, not whole files), compactions",
    ));
    d.extend(per_kind("weightedTokens", "Weighted tokens per {kind} session (median)", K, "the raw row priced: cache reads 0.1x, cache writes 1.25x of input; stable prompts keep it low"));
    d.extend([
        one("cacheRead", E, "Input served from cache", P, Up, "stable prompts; fewer model switches and compactions"),
        one("toolFail", E, "Tool calls that failed (harness failures)", P, Down, "steering files, aliases, CLIs; see recurring errors"),
        one("redRuns", E, "Red test/check runs per session", One, Neither, "normal in TDD; a jump means flaky tests or a broken loop"),
        one("interrupts", E, "Interrupts + rejections per attended session", One, Down, "skill wording, steering files, permissions"),
        one("prompts", E, "Prompts per attended session", One, Neither, "falls as skills carry more of the work"),
        one("reviewMin", E, "Review duration, minutes (median)", One, Down, "Codex model/effort in codex/.codex/config.toml, diff size"),
        one("codexTokens", E, "Codex tokens per review run (median)", K, Down, "codex/code-review skill size, model_reasoning_effort, diff size"),
        one("agyTokens", E, "agy tokens per review run (median)", K, Down, "codex/code-review skill size, the agy chain in factory's `[review.chains]`, diff size"),
        one("standins", E, "Chief-of-staff answers per lead", One, Down, "to-spec/to-tickets, the night wiki"),
        one("reviewErr", R, "Reviews that failed to run", P, Down, "review.sh, Codex, herdr"),
        one("reviewRefused", R, "Reviews the factory CLI refused (usage, review cap, missing escalation)", P, Down, "the lead's call: flags, `factory log escalation` before an escalated round, a follow-up issue past the cap"),
        one("codexFail", R, "Codex commands that failed in reviews", P, Down, "codex/.codex/AGENTS.md, the read-only sandbox, review skill steps"),
        one("leadStartFail", R, "Leads that failed to start", P, Down, "factory lead spawn (lead.sh as fallback), herdr, folder trust"),
        one("leadDone", R, "Leads that finished", P, Up, "implement-spec, chief-of-staff"),
        one("parked", R, "Leads parked or stuck", P, Down, "the brief's limits, permissions, spec gaps"),
        one("compactions", R, "Compactions", N, Down, "session length, context cost"),
        one("labGaveUp", R, "Lab waits that gave up", P, Down, "factory lab (E60), devlab.json caps"),
        one("labPhoneWait", R, "Phone wait, median seconds (granted waits that asked for a phone)", One, Down, "factory lab (E60), devlab.json caps"),
        one("labIdleHeld", R, "Idle device-hours held while someone waited (a lease's idle time spread evenly over its hold)", One, Down, "factory lab (E60): leases that end with their work, the idle reclaim"),
        one("labReclaims", R, "Reclaims (devices taken from idle leases; n is leases ended)", N, Neither, "factory lab (E60): the idle reclaim minutes; fewer idle leases, fewer reclaims"),
        one("labNotReady", R, "Phone time not ready, hours (n is the stretches)", One, Down, "factory lab (E60): phone readiness (stay-awake, unlock), notifications"),
    ]);
    d
}

fn ratio(a: f64, b: f64) -> M {
    M {
        v: (b != 0.0).then(|| a / b),
        n: b,
    }
}

fn len(n: usize) -> f64 {
    n as f64
}

fn sum(xs: impl IntoIterator<Item = f64>) -> f64 {
    xs.into_iter().fold(0.0, |s, x| s + x)
}

fn median(xs: &[f64]) -> M {
    if xs.is_empty() {
        return M::NONE;
    }
    let mut s = xs.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    let h = s.len() / 2;
    let v = if s.len() % 2 == 1 {
        s[h]
    } else {
        (s[h - 1] + s[h]) / 2.0
    };
    M {
        v: Some(v),
        n: len(s.len()),
    }
}

fn count(v: f64, n: f64) -> M {
    M {
        v: (n != 0.0).then_some(v),
        n,
    }
}

/// A field of an event: None for a missing one, as JavaScript's undefined.
fn field<'a>(e: &'a Event, key: &str) -> Option<&'a Value> {
    e.data.get(key)
}

/// `x ?? y`: the field unless it is missing or null.
fn present<'a>(e: &'a Event, key: &str) -> Option<&'a Value> {
    field(e, key).filter(|v| !v.is_null())
}

/// `typeof x === "number" ? x : 0`.
fn n0(v: Option<&Value>) -> f64 {
    v.and_then(Value::as_f64).unwrap_or(0.0)
}

fn is_str(e: &Event, key: &str, want: &str) -> bool {
    field(e, key).and_then(Value::as_str) == Some(want)
}

/// `${x}` of a field: "undefined" for a missing one.
fn template(v: Option<&Value>) -> String {
    v.map_or_else(|| "undefined".to_owned(), js_string)
}

/// `String(x)` of a JSON value, as JavaScript writes it.
pub fn js_string(v: &Value) -> String {
    match v {
        Value::Number(n) => n.as_f64().map_or_else(|| n.to_string(), number_string),
        Value::Array(items) => items
            .iter()
            .map(|i| {
                if i.is_null() {
                    String::new()
                } else {
                    js_string(i)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        other => js::show(other),
    }
}

/// `String(x)` of a number: JavaScript's Number::toString.
pub fn number_string(x: f64) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x == 0.0 {
        return "0".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    if x < 0.0 {
        return format!("-{}", number_string(-x));
    }
    // The shortest digits that read back as x, and where the point goes.
    let e = format!("{x:e}");
    let (mantissa, exp) = e.split_once('e').unwrap_or((&e, "0"));
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let k = digits.len() as i32;
    let n = exp.parse::<i32>().unwrap_or(0) + 1;
    if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        format!("{}.{}", &digits[..n as usize], &digits[n as usize..])
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let sign = if n - 1 < 0 { "-" } else { "+" };
        let tail = if k == 1 {
            String::new()
        } else {
            format!(".{}", &digits[1..])
        };
        format!("{}{tail}e{sign}{}", &digits[..1], (n - 1).abs())
    }
}

/// `Math.round(x)`: the nearest integer, a half going up.
pub fn round(x: f64) -> f64 {
    let f = x.floor();
    if x - f >= 0.5 { f + 1.0 } else { f }
}

/// `String(Math.round(x))`.
fn rounded(x: f64) -> String {
    number_string(round(x))
}

/// `x.toFixed(1)`: a tie between two tenths goes to the larger.
pub fn to_fixed1(x: f64) -> String {
    if !x.is_finite() || x.abs() >= 1e21 {
        return number_string(x);
    }
    let (sign, m) = if x < 0.0 { ("-", -x) } else { ("", x) };
    // A tie is exact only for a multiple of 1/4 that isn't one of 1/2: Rust's formatting
    // rounds those to even, JavaScript up.
    let quarters = m * 4.0;
    let body = if quarters.fract() == 0.0 && quarters % 2.0 == 1.0 {
        let tenths = (m * 10.0 + 0.5).floor();
        format!("{:.1}", tenths / 10.0)
    } else {
        format!("{m:.1}")
    };
    format!("{sign}{body}")
}

fn fmt(v: Option<f64>, f: Fmt) -> String {
    let Some(v) = v else {
        return "–".into();
    };
    match f {
        Fmt::Percent => format!("{}%", rounded(v * 100.0)),
        Fmt::K => format!("{}k", rounded(v / 1000.0)),
        Fmt::N => rounded(v),
        Fmt::One => to_fixed1(v),
    }
}

fn change(now: M, before: M, d: &Def) -> String {
    let (Some(a), Some(b)) = (now.v, before.v) else {
        return String::new();
    };
    let diff = a - b;
    let shown = if d.fmt == Fmt::Percent {
        format!(
            "{}{} pts",
            if diff >= 0.0 { "+" } else { "" },
            rounded(diff * 100.0)
        )
    } else {
        format!(
            "{}{}",
            if diff >= 0.0 { "+" } else { "−" },
            fmt(Some(diff.abs()), d.fmt)
        )
    };
    if diff.abs() < 1e-9 || d.better == Better::Neither {
        return shown;
    }
    let better = (diff > 0.0) == (d.better == Better::Up);
    format!("{shown}, {}", if better { "better" } else { "worse" })
}

/// `a.localeCompare(b)` as bun's ICU root collation orders the names a report sorts:
/// control characters ignored, then white space, punctuation and symbols, digits, and letters
/// (a Latin letter's accents set aside); ties broken by the accents, unaccented first, then by
/// case, lower before upper.
pub fn locale_compare(a: &str, b: &str) -> Ordering {
    let keys = |s: &str| -> (Vec<u32>, Vec<u32>, Vec<bool>) {
        let mut primary = Vec::new();
        let mut secondary = Vec::new();
        let mut tertiary = Vec::new();
        for c in s.chars().filter(|c| !c.is_control()) {
            // A combining accent weighs nothing of its own: it is an accent on the letter before.
            if ('\u{300}'..='\u{36f}').contains(&c) {
                if let Some(last) = secondary.last_mut() {
                    *last = c as u32;
                }
                continue;
            }
            let (base, accent) = unaccented(c);
            primary.push(primary_weight(base));
            secondary.push(accent);
            tertiary.push(c.is_uppercase());
        }
        (primary, secondary, tertiary)
    };
    let (a, b) = (keys(a), keys(b));
    a.0.cmp(&b.0)
        .then_with(|| a.1.cmp(&b.1))
        .then_with(|| a.2.cmp(&b.2))
}

fn primary_weight(c: char) -> u32 {
    const PUNCT: &str = " _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";
    if let Some(i) = PUNCT.find(c) {
        i as u32
    } else if c.is_ascii_digit() {
        100 + c as u32
    } else if c.is_alphabetic() {
        1000 + c.to_lowercase().next().unwrap_or(c) as u32
    } else {
        500 + c as u32
    }
}

/// A Latin letter with its accent set aside, and the accent (0 for none).
fn unaccented(c: char) -> (char, u32) {
    const FOLDS: [(char, &str); 14] = [
        ('a', "àáâãäåāăąÀÁÂÃÄÅĀĂĄ"),
        ('c', "çćĉċčÇĆĈĊČ"),
        ('d', "ďđĎĐ"),
        ('e', "èéêëēĕėęěÈÉÊËĒĔĖĘĚ"),
        ('g', "ĝğġģĜĞĠĢ"),
        ('i', "ìíîïĩīĭįıÌÍÎÏĨĪĬĮİ"),
        ('l', "ĺļľŀłĹĻĽĿŁ"),
        ('n', "ñńņňÑŃŅŇ"),
        ('o', "òóôõöøōŏőÒÓÔÕÖØŌŎŐ"),
        ('r', "ŕŗřŔŖŘ"),
        ('s', "śŝşšŚŜŞŠ"),
        ('u', "ùúûüũūŭůűųÙÚÛÜŨŪŬŮŰŲ"),
        ('y', "ýÿŷÝŸŶ"),
        ('z', "źżžŹŻŽ"),
    ];
    if c.is_ascii() {
        return (c, 0);
    }
    for (base, accented) in FOLDS {
        if accented.contains(c) {
            let base = if c.is_uppercase() {
                base.to_ascii_uppercase()
            } else {
                base
            };
            // The accent, whatever the case: case is the last tie-break.
            return (base, c.to_lowercase().next().unwrap_or(c) as u32);
        }
    }
    (c, 0)
}

/// What a report is computed against: the store, and the time it runs (for the windows that
/// reach into the last week, as the bun tool's `Date.now()`).
pub struct Report<'a> {
    pub store: &'a Store,
    pub now_ms: i64,
}

/// Review runs outside Claude Code (Codex streams, agy results): reviewer cost, kept apart
/// from builder sessions.
fn reviewer_kind(kind: &str) -> bool {
    kind == "codex" || kind == "agy"
}

fn total_tokens(s: &Session) -> f64 {
    s.input + s.cache_read + s.cache_write + s.output
}

fn weighted_tokens(s: &Session) -> f64 {
    s.input + 0.1 * s.cache_read + 1.25 * s.cache_write + s.output
}

fn prompt_tokens(s: &Session) -> f64 {
    s.input + s.cache_read + s.cache_write
}

/// A Claude Code session that never called the model.
fn empty(s: &Session) -> bool {
    s.model.as_deref().is_none_or(str::is_empty) && s.requests == Some(0.0)
}

fn builders<'s>(all: &[&'s Session]) -> Vec<&'s Session> {
    all.iter()
        .copied()
        .filter(|s| !reviewer_kind(&s.kind) && !empty(s))
        .collect()
}

/// A review the factory CLI turned away: an error at once, with no reviewer behind it.
/// What `factory review` says when it refuses a review before any reviewer sees it, after reading
/// git, so it can take longer than a second: a fix round with no commit since the last round's
/// head, and a base that names no commit.
const REFUSALS: [&str; 2] = ["no committed changes since ", "unknown ref: "];

/// Whether a review event is one the factory CLI refused rather than one that ran and failed: an
/// error within a second that no backend touched, or one whose reason is a [`REFUSALS`] text.
pub fn review_refused(r: &Event) -> bool {
    if !is_str(r, "outcome", "error") {
        return false;
    }
    let untouched = !["stream", "pool", "backend", "reviewer", "tokens"]
        .iter()
        .any(|k| present(r, k).is_some());
    let quick = field(r, "duration_s")
        .and_then(Value::as_f64)
        .is_some_and(|d| d <= 1.0);
    let said = field(r, "reason")
        .and_then(Value::as_str)
        .is_some_and(|reason| REFUSALS.iter().any(|text| reason.starts_with(text)));
    untouched && (quick || said)
}

fn round_of(r: &Event) -> f64 {
    n0(field(r, "round"))
}

/// Whether a review counted its findings: either count is there, even null.
fn counted(r: &Event) -> bool {
    field(r, "spec_findings").is_some() || field(r, "standards_hard").is_some()
}

fn blocking_of(r: &Event) -> f64 {
    n0(field(r, "standards_hard")) + n0(field(r, "spec_findings"))
}

/// `"claude-sonnet-5-5"` → sonnet: a model's family, the first one named.
fn family(model: &str) -> String {
    ["opus", "sonnet", "haiku"]
        .iter()
        .filter_map(|f| model.find(f).map(|at| (at, *f)))
        .min_by_key(|(at, _)| *at)
        .map_or_else(|| model.to_owned(), |(_, f)| f.to_owned())
}

/// The tier an escalation names, family and effort ("opus-medium"); high when it names none.
fn tier_of(model: &str, effort: Option<&str>) -> String {
    let named = model
        .rsplit(['-', ':'])
        .next()
        .filter(|tail| ["low", "medium", "high", "xhigh", "max"].contains(tail));
    format!("{}-{}", family(model), effort.or(named).unwrap_or("high"))
}

const UNLABELLED: &str = "unlabelled";

fn strip_round(label: &str) -> &str {
    if let Some(at) = label.rfind("-r") {
        let digits = &label[at + 2..];
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
            return &label[..at];
        }
    }
    label
}

fn label_of(r: &Event) -> String {
    present(r, "label").map_or_else(|| "?".to_owned(), js_string)
}

/// A review's ticket within its lead (t12-r2 → L/t12); a spec review is none.
fn ticket_of(r: &Event) -> Option<String> {
    let label = label_of(r);
    let t = strip_round(&label);
    if t == "spec" {
        return None;
    }
    let lead = present(r, "session").map_or_else(|| repo_str(&r.repo), js_string);
    Some(format!("{lead}/{t}"))
}

fn repo_str(repo: &Option<String>) -> String {
    repo.clone().unwrap_or_else(|| "null".to_owned())
}

/// The lead an escalation belongs to: the session that logged it, else the lead session on
/// the slug's factory branch, else repo and slug.
fn lead_of(e: &Event, sessions: &[&Session]) -> String {
    if let Some(session) = present(e, "session") {
        return js_string(session);
    }
    let branch = format!("factory/{}", template(field(e, "slug")));
    sessions
        .iter()
        .find(|s| s.kind == "lead" && s.repo == e.repo && s.branch.as_deref() == Some(&branch))
        .map_or_else(
            || {
                format!(
                    "{}:{}",
                    repo_str(&e.repo),
                    present(e, "slug").map_or_else(|| "?".to_owned(), js_string)
                )
            },
            |s| s.id.clone(),
        )
}

impl Report<'_> {
    fn now_s(&self) -> f64 {
        self.now_ms as f64 / 1000.0
    }

    pub fn sessions_in(&self, w: &Window) -> Vec<&Session> {
        self.store
            .sessions
            .iter()
            .filter(|s| s.started.is_some_and(|t| t >= w.from && t < w.to))
            .filter(|s| w.repo.is_none() || s.repo == w.repo)
            .collect()
    }

    fn events(&self, kind: &str, w: &Window) -> Vec<&Event> {
        let mut found: Vec<&Event> = self
            .store
            .events
            .iter()
            .filter(|e| e.kind == kind && e.ts >= w.from && e.ts < w.to)
            .filter(|e| w.repo.is_none() || e.repo == w.repo)
            .collect();
        found.sort_by_key(|e| e.ts);
        found
    }

    /// The lab's events: machine-wide, so the repo filter leaves them alone.
    fn lab_events(&self, kind: &str, w: &Window) -> Vec<&Event> {
        self.events(
            kind,
            &Window {
                repo: None,
                ..w.clone()
            },
        )
    }

    /// How many sessions, reviews and lead starts the window holds.
    pub fn activity(&self, w: &Window) -> (usize, usize, usize) {
        (
            self.sessions_in(w).len(),
            self.events("review", w).len(),
            self.events("lead-start", w).len(),
        )
    }

    /// The lines a scorecard's notification shows: round-1 clean reviews, failed tool calls and
    /// interrupts.
    pub fn headline(&self, w: &Window) -> Vec<String> {
        let m = self.measure(w);
        let all = defs();
        ["r1Clean", "toolFail", "interrupts"]
            .iter()
            .filter_map(|k| all.iter().find(|d| d.key == *k))
            .map(|d| format!("{}: {}", d.label, fmt(get(&m, &d.key).v, d.fmt)))
            .collect()
    }

    /// Whether anything at all was recorded in the window.
    fn recorded(&self, w: &Window) -> bool {
        !self.sessions_in(w).is_empty()
            || self
                .store
                .events
                .iter()
                .any(|e| e.ts >= w.from && e.ts < w.to)
    }

    fn lab_measure(&self, w: &Window, m: &mut Vec<(String, M)>) {
        let waits = self.lab_events("lab-wait", w);
        let gave_up = waits
            .iter()
            .filter(|e| is_str(e, "action", "gave-up"))
            .count();
        let phone_waits: Vec<f64> = waits
            .iter()
            .filter(|e| is_str(e, "action", "granted") && is_str(e, "asked", "phone"))
            .filter_map(|e| field(e, "seconds").and_then(Value::as_f64))
            .collect();
        let mut open: Vec<(f64, f64)> = self
            .lab_events(
                "lab-wait",
                &Window {
                    to: w.to + 86400,
                    ..w.clone()
                },
            )
            .iter()
            .map(|e| (e.ts as f64 - n0(field(e, "seconds")), e.ts as f64))
            .filter(|(a, b)| b > a)
            .collect();
        open.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap_or(Ordering::Equal));
        let mut merged: Vec<(f64, f64)> = Vec::new();
        for (a, b) in open {
            match merged.last_mut() {
                Some(last) if a <= last.1 => last.1 = last.1.max(b),
                _ => merged.push((a, b)),
            }
        }
        let overlap =
            |a: f64, b: f64| sum(merged.iter().map(|(x, y)| (b.min(*y) - a.max(*x)).max(0.0)));
        let leases: Vec<&Event> = self
            .lab_events("lab-lease", w)
            .into_iter()
            .filter(|e| is_str(e, "action", "end"))
            .collect();
        let held: Vec<&&Event> = leases
            .iter()
            .filter(|e| {
                n0(field(e, "count")) > 0.0
                    || field(e, "devices")
                        .and_then(Value::as_str)
                        .is_some_and(|d| !d.is_empty())
            })
            .collect();
        let idle_device_seconds = sum(held.iter().map(|e| {
            let secs = n0(field(e, "seconds"));
            let count = n0(field(e, "count"));
            let devices = if count != 0.0 {
                count
            } else {
                len(template(field(e, "devices")).split(',').count())
            };
            if secs > 0.0 {
                n0(field(e, "idle_seconds")).min(secs)
                    * (overlap(e.ts as f64 - secs, e.ts as f64) / secs)
                    * devices
            } else {
                0.0
            }
        }));
        let reclaims = self.lab_events("lab-reclaim", w);
        let mut by_phone: Vec<(String, Vec<&Event>)> = Vec::new();
        for e in self.lab_events("lab-readiness", w) {
            let k = present(e, "phone")
                .or_else(|| present(e, "model"))
                .map_or_else(|| "?".to_owned(), js_string);
            match by_phone.iter_mut().find(|(p, _)| *p == k) {
                Some((_, evs)) => evs.push(e),
                None => by_phone.push((k, vec![e])),
            }
        }
        let mut stretches: Vec<f64> = Vec::new();
        let until = (w.to as f64).min(self.now_s());
        for (_, evs) in &by_phone {
            let mut since: Option<f64> = None;
            for e in evs {
                let to = field(e, "to").and_then(Value::as_str);
                if matches!(to, Some("ready" | "offline" | "none")) {
                    if let Some(s) = since {
                        stretches.push(e.ts as f64 - s);
                    }
                    since = None;
                } else if since.is_none() {
                    since = Some(e.ts as f64);
                }
            }
            if let Some(s) = since
                && until > s
            {
                stretches.push(until - s);
            }
        }
        let leases_n = if leases.is_empty() {
            reclaims.len()
        } else {
            leases.len()
        };
        m.extend([
            (
                "labGaveUp".to_owned(),
                ratio(len(gave_up), len(waits.len())),
            ),
            ("labPhoneWait".to_owned(), median(&phone_waits)),
            (
                "labIdleHeld".to_owned(),
                count(idle_device_seconds / 3600.0, len(held.len())),
            ),
            (
                "labReclaims".to_owned(),
                count(len(reclaims.len()), len(leases_n)),
            ),
            (
                "labNotReady".to_owned(),
                count(
                    sum(stretches.iter().copied()) / 3600.0,
                    len(stretches.len()),
                ),
            ),
        ]);
    }

    /// Every metric over the window, in the bun tool's order.
    pub fn measure(&self, w: &Window) -> Vec<(String, M)> {
        let all = self.sessions_in(w);
        let s_all = builders(&all);
        let x: Vec<&Session> = all.iter().copied().filter(|s| s.kind == "codex").collect();
        let a: Vec<&Session> = all.iter().copied().filter(|s| s.kind == "agy").collect();
        let top: Vec<&Session> = s_all
            .iter()
            .copied()
            .filter(|s| s.kind != "subagent")
            .collect();
        let attended: Vec<&Session> = s_all
            .iter()
            .copied()
            .filter(|s| s.kind == "attended")
            .collect();
        let per_root = |f: &dyn Fn(&Session) -> f64, kind: &str| -> Vec<f64> {
            let mut roots: Vec<(&str, f64)> = top
                .iter()
                .filter(|s| s.kind == kind)
                .map(|s| (s.id.as_str(), f(s)))
                .collect();
            let mut at: HashMap<&str, usize> = HashMap::new();
            for (i, (id, _)) in roots.iter().enumerate() {
                at.insert(id, i);
            }
            for s in &s_all {
                if let Some(i) = s.parent.as_deref().and_then(|p| at.get(p)) {
                    roots[*i].1 += f(s);
                }
            }
            roots.into_iter().map(|(_, v)| v).collect()
        };
        let ids: HashSet<&str> = s_all.iter().map(|s| s.id.as_str()).collect();
        let xids: HashSet<&str> = x.iter().map(|s| s.id.as_str()).collect();
        let errs: Vec<&ToolError> = self
            .store
            .tool_errors
            .iter()
            .filter(|e| ids.contains(e.session.as_str()))
            .collect();
        let xfails = self
            .store
            .tool_errors
            .iter()
            .filter(|e| xids.contains(e.session.as_str()) && e.kind == "fail")
            .count();
        let fails = errs.iter().filter(|e| e.kind == "fail").count();
        let reds = errs.iter().filter(|e| e.kind == "red").count();

        let reviews = self.events("review", w);
        let ran: Vec<&&Event> = reviews.iter().filter(|r| !review_refused(r)).collect();
        let ok: Vec<&Event> = reviews
            .iter()
            .copied()
            .filter(|r| is_str(r, "outcome", "ok"))
            .collect();
        let r1: Vec<&&Event> = ok.iter().filter(|r| round_of(r) <= 1.0).collect();
        let r2: Vec<&&Event> = ok.iter().filter(|r| round_of(r) >= 2.0).collect();
        let with_counts: Vec<&&Event> = ok.iter().filter(|r| counted(r)).collect();
        let starts = self.events("lead-start", w);
        let ends = self.events("lead-end", w);
        let standins = self.events("standin", w);

        let mut m: Vec<(String, M)> = vec![
            (
                "r1Clean".into(),
                ratio(
                    len(r1.iter().filter(|r| is_str(r, "verdict", "clean")).count()),
                    len(r1.len()),
                ),
            ),
            (
                "findings".into(),
                if with_counts.is_empty() {
                    M::NONE
                } else {
                    M {
                        v: Some(
                            sum(with_counts.iter().map(|r| {
                                n0(field(r, "standards_hard"))
                                    + n0(field(r, "standards_judgement"))
                                    + n0(field(r, "spec_findings"))
                            })) / len(with_counts.len()),
                        ),
                        n: len(with_counts.len()),
                    }
                },
            ),
            (
                "capHits".into(),
                ratio(
                    len(r2
                        .iter()
                        .filter(|r| is_str(r, "verdict", "findings"))
                        .count()),
                    len(r2.len()),
                ),
            ),
            (
                "promptPerRequest".into(),
                ratio(
                    sum(s_all.iter().map(|s| prompt_tokens(s))),
                    sum(s_all.iter().map(|s| s.requests.unwrap_or(0.0))),
                ),
            ),
            (
                "cacheRead".into(),
                M {
                    n: len(s_all.len()),
                    ..ratio(
                        sum(s_all.iter().map(|s| s.cache_read)),
                        sum(s_all.iter().map(|s| prompt_tokens(s))),
                    )
                },
            ),
            (
                "toolFail".into(),
                ratio(len(fails), sum(s_all.iter().map(|s| s.tool_calls))),
            ),
            ("redRuns".into(), ratio(len(reds), len(top.len()))),
            (
                "interrupts".into(),
                ratio(
                    sum(attended.iter().map(|s| s.interrupts + s.rejections)),
                    len(attended.len()),
                ),
            ),
            (
                "prompts".into(),
                ratio(sum(attended.iter().map(|s| s.prompts)), len(attended.len())),
            ),
            (
                "reviewMin".into(),
                median(
                    &ok.iter()
                        .filter_map(|r| field(r, "duration_s").and_then(Value::as_f64))
                        .map(|d| d / 60.0)
                        .collect::<Vec<_>>(),
                ),
            ),
            (
                "codexTokens".into(),
                median(
                    &x.iter()
                        .filter(|s| s.requests.is_some_and(|r| r > 0.0))
                        .map(|s| total_tokens(s))
                        .collect::<Vec<_>>(),
                ),
            ),
            (
                "agyTokens".into(),
                median(
                    &a.iter()
                        .filter(|s| s.requests.is_some_and(|r| r > 0.0))
                        .map(|s| total_tokens(s))
                        .collect::<Vec<_>>(),
                ),
            ),
            (
                "codexFail".into(),
                ratio(len(xfails), sum(x.iter().map(|s| s.tool_calls))),
            ),
            (
                "standins".into(),
                ratio(
                    len(standins.len()),
                    len(starts.iter().filter(|s| is_str(s, "outcome", "ok")).count()),
                ),
            ),
            (
                "reviewErr".into(),
                ratio(
                    len(ran.iter().filter(|r| is_str(r, "outcome", "error")).count()),
                    len(ran.len()),
                ),
            ),
            (
                "reviewRefused".into(),
                ratio(
                    len(reviews.iter().filter(|r| review_refused(r)).count()),
                    len(reviews.len()),
                ),
            ),
            (
                "leadStartFail".into(),
                ratio(
                    len(starts
                        .iter()
                        .filter(|s| is_str(s, "outcome", "error"))
                        .count()),
                    len(starts.len()),
                ),
            ),
            (
                "leadDone".into(),
                ratio(
                    len(ends
                        .iter()
                        .filter(|e| is_str(e, "outcome", "finished"))
                        .count()),
                    len(ends.len()),
                ),
            ),
            (
                "parked".into(),
                ratio(
                    len(ends
                        .iter()
                        .filter(|e| is_str(e, "outcome", "parked") || is_str(e, "outcome", "stuck"))
                        .count()),
                    len(ends.len()),
                ),
            ),
            (
                "compactions".into(),
                count(sum(top.iter().map(|s| s.compactions)), len(top.len())),
            ),
        ];
        for kind in KINDS {
            m.push((
                format!("tokens:{kind}"),
                median(&per_root(&total_tokens, kind)),
            ));
            m.push((
                format!("requests:{kind}"),
                median(&per_root(&|s| s.requests.unwrap_or(0.0), kind)),
            ));
            m.push((
                format!("weightedTokens:{kind}"),
                median(&per_root(&weighted_tokens, kind)),
            ));
        }

        let repo_ok = |r: &str| w.repo.as_deref().is_none_or(|want| want == r);
        let week = WEEK;
        // Rework looks a week back: a feat from this window's own days has not had its week.
        let lag = w.week_earlier();
        let commits: Vec<&Commit> = self
            .store
            .commits
            .iter()
            .filter(|c| c.ts >= lag.from && c.ts < w.to + week && repo_ok(&c.repo))
            .collect();
        let horizon = (lag.to as f64).min(self.now_s() - 7.0 * 86400.0);
        let matured: Vec<&&Commit> = commits
            .iter()
            .filter(|c| {
                c.kind.as_deref() == Some("feat") && c.ts >= lag.from && (c.ts as f64) < horizon
            })
            .collect();
        let fixes: Vec<&&Commit> = commits
            .iter()
            .filter(|c| matches!(c.kind.as_deref(), Some("fix" | "revert")))
            .collect();
        let reworked = matured
            .iter()
            .filter(|f| {
                fixes.iter().any(|x| {
                    x.repo == f.repo
                        && x.ts > f.ts
                        && x.ts <= f.ts + week
                        && x.files.iter().any(|p| f.files.contains(p))
                })
            })
            .count();
        m.push(("rework".into(), ratio(len(reworked), len(matured.len()))));
        let in_win: Vec<&&Commit> = commits
            .iter()
            .filter(|c| c.ts >= w.from && c.ts < w.to)
            .collect();
        m.push((
            "reverts".into(),
            count(
                len(in_win
                    .iter()
                    .filter(|c| c.kind.as_deref() == Some("revert"))
                    .count()),
                len(in_win.len()),
            ),
        ));
        let mut all_runs: Vec<&CiRun> = self
            .store
            .ci_runs
            .iter()
            .filter(|r| r.ts >= w.from && r.ts < w.to && repo_ok(&r.repo))
            .filter(|r| matches!(r.conclusion.as_deref(), Some("success" | "failure")))
            .collect();
        all_runs.sort_by_key(|r| r.ts);
        let (bot_runs, runs): (Vec<&CiRun>, Vec<&CiRun>) =
            all_runs.into_iter().partition(|r| bot_branch(r));
        m.push((
            "ciPass".into(),
            ratio(
                len(runs
                    .iter()
                    .filter(|r| r.conclusion.as_deref() == Some("success"))
                    .count()),
                len(runs.len()),
            ),
        ));
        m.push(("ciFirstFail".into(), first_failed(&runs)));
        m.push(("ciBotFirstFail".into(), first_failed(&bot_runs)));
        let decided: Vec<&Pr> = self
            .store
            .prs
            .iter()
            .filter(|p| p.created >= w.from && p.created < w.to && repo_ok(&p.repo))
            .filter(|p| p.state.as_deref() != Some("OPEN"))
            .collect();
        m.push((
            "prMerged".into(),
            ratio(
                len(decided
                    .iter()
                    .filter(|p| p.merged.is_some_and(|t| t != 0))
                    .count()),
                len(decided.len()),
            ),
        ));
        self.lab_measure(w, &mut m);
        m
    }
}

fn get(m: &[(String, M)], key: &str) -> M {
    m.iter()
        .find(|(k, _)| k == key)
        .map_or(M::NONE, |(_, v)| *v)
}

/// The measures as the bun tool's JSON writes them, key by key.
pub fn measure_json(m: &[(String, M)]) -> Value {
    Value::Object(m.iter().map(|(k, v)| (k.clone(), v.json())).collect())
}

/// Builder sessions by role, model and effort.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelRow {
    pub role: String,
    pub model: String,
    pub effort: String,
    pub sessions: usize,
    pub tokens: M,
    pub tickets: usize,
    pub tokens_per_ticket: M,
    pub blocking: M,
    pub r1_clean: M,
    pub r2_clean: M,
}

/// A builder session's role, model and effort.
type Role = (String, String, String);

/// Escalations from one tier to another.
#[derive(Clone, Debug, PartialEq)]
pub struct Escalation {
    pub from: String,
    pub to: String,
    pub n: usize,
    pub tickets: usize,
    pub rate: Option<f64>,
}

/// Reviews by tier, pool, model and effort.
#[derive(Clone, Debug, PartialEq)]
pub struct ReviewerRow {
    pub tier: String,
    pub pool: String,
    pub model: String,
    pub effort: String,
    pub reviews: usize,
    pub tokens: M,
    pub blocking: M,
    pub r2_clean: M,
    pub ci_fail_after_clean: M,
    pub fix_within_7d: M,
    pub escalations: M,
}

fn blocking_m(counted: &[&Event]) -> M {
    if counted.is_empty() {
        M::NONE
    } else {
        M {
            v: Some(sum(counted.iter().map(|r| blocking_of(r))) / len(counted.len())),
            n: len(counted.len()),
        }
    }
}

impl Report<'_> {
    /// Builder sessions split by role (subagent type, else session kind), model and effort,
    /// and the escalations between tiers.
    pub fn by_model(&self, w: &Window) -> (Vec<ModelRow>, Vec<Escalation>) {
        let all = self.sessions_in(w);
        let s_all = builders(&all);
        let ran: HashMap<&str, HashSet<String>> = s_all
            .iter()
            .map(|s| {
                let reviews: Vec<String> =
                    serde_json::from_str(s.reviews.as_deref().unwrap_or("[]")).unwrap_or_default();
                (s.id.as_str(), reviews.into_iter().collect())
            })
            .collect();
        let mut by_session: HashMap<&str, Vec<&Event>> = HashMap::new();
        for e in self.events("review", w) {
            if !is_str(e, "outcome", "ok") {
                continue;
            }
            let Some(report) = field(e, "report").and_then(Value::as_str) else {
                continue;
            };
            let cands: Vec<&Session> = s_all
                .iter()
                .copied()
                .filter(|s| ran[s.id.as_str()].contains(report) && s.started.unwrap_or(0) <= e.ts)
                .collect();
            let session = field(e, "session");
            let same = |v: Option<&String>| match (v, session) {
                (Some(s), Some(Value::String(t))) => s == t,
                (None, Some(Value::Null)) => true,
                _ => false,
            };
            let own: Vec<&Session> = cands
                .iter()
                .copied()
                .filter(|s| same(s.parent.as_ref()) || same(Some(&s.id)))
                .collect();
            let mut pool = if own.is_empty() { cands } else { own };
            let truthy = |p: &Option<String>| u8::from(p.as_deref().is_some_and(|p| !p.is_empty()));
            pool.sort_by(|a, b| {
                truthy(&b.parent)
                    .cmp(&truthy(&a.parent))
                    .then_with(|| b.started.unwrap_or(0).cmp(&a.started.unwrap_or(0)))
            });
            if let Some(pick) = pool.first() {
                by_session.entry(pick.id.as_str()).or_default().push(e);
            }
        }
        let mut groups: Vec<(Role, Vec<&Session>)> = Vec::new();
        for s in &s_all {
            let k = (
                s.agent.clone().unwrap_or_else(|| s.kind.clone()),
                s.model.clone().unwrap_or_else(|| "?".into()),
                s.effort.clone().unwrap_or_else(|| "?".into()),
            );
            match groups.iter_mut().find(|(g, _)| *g == k) {
                Some((_, ss)) => ss.push(s),
                None => groups.push((k, vec![s])),
            }
        }
        let mut started_on: Vec<(String, HashSet<String>)> = Vec::new();
        fn started<'x>(
            on: &'x mut Vec<(String, HashSet<String>)>,
            tier: &str,
        ) -> &'x mut HashSet<String> {
            let at = match on.iter().position(|(t, _)| t == tier) {
                Some(at) => at,
                None => {
                    on.push((tier.to_owned(), HashSet::new()));
                    on.len() - 1
                }
            };
            &mut on[at].1
        }
        let mut rows: Vec<ModelRow> = Vec::new();
        for ((role, model, effort), ss) in &groups {
            let mut per_ticket: Vec<(String, f64)> = Vec::new();
            let mut revs: Vec<&Event> = Vec::new();
            for s in ss {
                let mine = by_session.get(s.id.as_str()).cloned().unwrap_or_default();
                revs.extend(mine.iter().copied());
                let lead = s.parent.clone().unwrap_or_else(|| s.id.clone());
                let mut seen: Vec<String> = Vec::new();
                for e in &mine {
                    let label = label_of(e);
                    let t = strip_round(&label);
                    if t == "spec" {
                        continue;
                    }
                    let key = format!("{lead}/{t}");
                    if !seen.contains(&key) {
                        seen.push(key);
                    }
                }
                for key in seen {
                    match per_ticket.iter_mut().find(|(k, _)| *k == key) {
                        Some((_, v)) => *v += total_tokens(s),
                        None => per_ticket.push((key, total_tokens(s))),
                    }
                }
            }
            if role == "implementer" {
                let tier = tier_of(model, (effort != "?").then_some(effort.as_str()));
                let set = started(&mut started_on, &tier);
                for (t, _) in &per_ticket {
                    set.insert(t.clone());
                }
            }
            let r1: Vec<&Event> = revs
                .iter()
                .copied()
                .filter(|d| round_of(d) <= 1.0)
                .collect();
            let r2: Vec<&Event> = revs
                .iter()
                .copied()
                .filter(|d| round_of(d) >= 2.0)
                .collect();
            let with_counts: Vec<&Event> = r1.iter().copied().filter(|d| counted(d)).collect();
            rows.push(ModelRow {
                role: role.clone(),
                model: model.clone(),
                effort: effort.clone(),
                sessions: ss.len(),
                tokens: median(&ss.iter().map(|s| total_tokens(s)).collect::<Vec<_>>()),
                tickets: per_ticket.len(),
                tokens_per_ticket: median(&per_ticket.iter().map(|(_, v)| *v).collect::<Vec<_>>()),
                blocking: blocking_m(&with_counts),
                r1_clean: ratio(
                    len(r1.iter().filter(|d| is_str(d, "verdict", "clean")).count()),
                    len(r1.len()),
                ),
                r2_clean: ratio(
                    len(r2.iter().filter(|d| is_str(d, "verdict", "clean")).count()),
                    len(r2.len()),
                ),
            });
        }
        rows.sort_by(|a, b| {
            locale_compare(&a.role, &b.role)
                .then_with(|| locale_compare(&a.model, &b.model))
                .then_with(|| locale_compare(&a.effort, &b.effort))
        });
        let all_esc = self.events("escalation", w);
        let unlabelled: Vec<&Event> = all_esc
            .iter()
            .copied()
            .filter(|e| present(e, "from").is_none())
            .collect();
        let escs: Vec<(String, String, String)> = all_esc
            .iter()
            .filter(|e| present(e, "from").is_some())
            .map(|e| {
                (
                    tier_of(&template(field(e, "from")), None),
                    tier_of(
                        &present(e, "to").map_or_else(|| "?".into(), js_string),
                        None,
                    ),
                    format!(
                        "{}/{}",
                        lead_of(e, &s_all),
                        present(e, "ticket").map_or_else(|| "?".into(), js_string)
                    ),
                )
            })
            .collect();
        for (from, _, ticket) in &escs {
            started(&mut started_on, from).insert(ticket.clone());
        }
        let mut esc: Vec<(String, Escalation)> = Vec::new();
        for e in unlabelled {
            let to =
                present(e, "to").map_or_else(|| "?".to_owned(), |t| tier_of(&js_string(t), None));
            let key = format!("{UNLABELLED}→{to}");
            match esc.iter_mut().find(|(k, _)| *k == key) {
                Some((_, x)) => x.n += 1,
                None => esc.push((
                    key,
                    Escalation {
                        from: UNLABELLED.into(),
                        to,
                        n: 1,
                        tickets: 0,
                        rate: None,
                    },
                )),
            }
        }
        for (from, to, _) in &escs {
            let key = format!("{from}→{to}");
            let at = match esc.iter().position(|(k, _)| *k == key) {
                Some(at) => at,
                None => {
                    let tickets = started(&mut started_on, from).len();
                    esc.push((
                        key,
                        Escalation {
                            from: from.clone(),
                            to: to.clone(),
                            n: 0,
                            tickets,
                            rate: None,
                        },
                    ));
                    esc.len() - 1
                }
            };
            let x = &mut esc[at].1;
            x.n += 1;
            x.rate = (x.tickets != 0).then(|| len(x.n) / len(x.tickets));
        }
        let mut escalations: Vec<Escalation> = esc.into_iter().map(|(_, x)| x).collect();
        escalations.sort_by_key(|x| x.from == UNLABELLED);
        (rows, escalations)
    }

    /// Reviews by tier, reviewer pool, model and effort, then each tier as a whole. "Fixed
    /// within 7 days" comes from the same rows a week earlier, whose week has passed.
    pub fn by_reviewer(&self, w: &Window) -> (Vec<ReviewerRow>, Vec<ReviewerRow>) {
        let (mut rows, mut tiers) = self.reviewer_rows(w);
        let (lag_rows, lag_tiers) = self.reviewer_rows(&w.week_earlier());
        let carry = |now: &mut [ReviewerRow], then: &[ReviewerRow]| {
            for r in now {
                r.fix_within_7d = then
                    .iter()
                    .find(|t| {
                        (&t.tier, &t.pool, &t.model, &t.effort)
                            == (&r.tier, &r.pool, &r.model, &r.effort)
                    })
                    .map_or(M::NONE, |t| t.fix_within_7d);
            }
        };
        carry(&mut rows, &lag_rows);
        carry(&mut tiers, &lag_tiers);
        (rows, tiers)
    }

    fn reviewer_rows(&self, w: &Window) -> (Vec<ReviewerRow>, Vec<ReviewerRow>) {
        let ok: Vec<&Event> = self
            .events("review", w)
            .into_iter()
            .filter(|r| is_str(r, "outcome", "ok"))
            .collect();
        let wide = Window {
            from: w.from - 86400,
            to: w.to + 86400,
            repo: w.repo.clone(),
        };
        let mut runs: HashMap<&str, &Session> = HashMap::new();
        for s in self.sessions_in(&wide) {
            if reviewer_kind(&s.kind) {
                runs.insert(s.file.as_str(), s);
            }
        }
        let tokens_of = |r: &Event| -> Option<f64> {
            if let Some(t) = field(r, "tokens").and_then(Value::as_f64) {
                return Some(t);
            }
            let reviewer = present(r, "reviewer");
            let rec = match reviewer {
                None => Some(present(r, "stream").map_or_else(String::new, js_string)),
                Some(Value::String(s)) if s == "codex" => {
                    Some(present(r, "stream").map_or_else(String::new, js_string))
                }
                Some(Value::String(s)) if s == "agy" => {
                    let report = present(r, "report").map_or_else(String::new, js_string);
                    Some(match report.strip_suffix(".md") {
                        Some(stem) => format!("{stem}.agy.json"),
                        None => report,
                    })
                }
                _ => None,
            }
            .and_then(|file| runs.get(file.as_str()).copied());
            rec.filter(|s| s.requests.is_some_and(|r| r > 0.0))
                .map(total_tokens)
        };
        let mut sorted = ok.clone();
        sorted.sort_by_key(|r| r.ts);
        let mut last: Vec<(String, &Event)> = Vec::new();
        for r in sorted {
            if js::truthy(field(r, "branch")) {
                let key = format!("{}/{}", repo_str(&r.repo), template(field(r, "branch")));
                match last.iter_mut().find(|(k, _)| *k == key) {
                    Some((_, e)) => *e = r,
                    None => last.push((key, r)),
                }
            }
        }
        let final_clean: Vec<&Event> = last
            .iter()
            .filter(|(_, r)| is_str(r, "verdict", "clean"))
            .map(|(_, r)| *r)
            .collect();
        let is_final = |r: &Event| final_clean.iter().any(|f| std::ptr::eq(*f, r));
        let mut ci: Vec<&CiRun> = self
            .store
            .ci_runs
            .iter()
            .filter(|c| {
                c.ts >= w.from && matches!(c.conclusion.as_deref(), Some("success" | "failure"))
            })
            .collect();
        ci.sort_by_key(|c| c.ts);
        let fixes: Vec<&Commit> = self
            .store
            .commits
            .iter()
            .filter(|c| c.ts >= w.from && matches!(c.kind.as_deref(), Some("fix" | "revert")))
            .collect();
        let week = 7 * 86400;
        let matured = (w.to as f64).min(self.now_s() - 7.0 * 86400.0);
        let fixed_later = |r: &Event| {
            let files_text = template(field(r, "files"));
            let files: Vec<&str> = files_text.split(',').collect();
            fixes.iter().any(|c| {
                r.repo.as_deref() == Some(c.repo.as_str())
                    && c.ts > r.ts
                    && c.ts <= r.ts + week
                    && files.iter().any(|f| c.files.iter().any(|g| g == f))
            })
        };
        let all = self.sessions_in(w);
        let s_all: Vec<&Session> = all
            .iter()
            .copied()
            .filter(|s| !reviewer_kind(&s.kind))
            .collect();
        let mut escalated_after: Vec<&Event> = Vec::new();
        for e in self.events("escalation", w) {
            let t = format!(
                "{}/{}",
                lead_of(e, &s_all),
                present(e, "ticket").map_or_else(|| "?".into(), js_string)
            );
            let mut before: Vec<&Event> = ok
                .iter()
                .copied()
                .filter(|r| ticket_of(r).as_deref() == Some(t.as_str()) && r.ts <= e.ts)
                .collect();
            before.sort_by_key(|r| std::cmp::Reverse(r.ts));
            if let Some(b) = before.first() {
                escalated_after.push(b);
            }
        }
        let first_ci_after = |r: &Event| -> Option<&CiRun> {
            let branch = field(r, "branch");
            ci.iter().copied().find(|c| {
                r.repo.as_deref() == Some(c.repo.as_str())
                    && match (&c.branch, branch) {
                        (Some(b), Some(Value::String(t))) => b == t,
                        (None, Some(Value::Null)) => true,
                        _ => false,
                    }
                    && c.ts > r.ts
            })
        };
        let key_of = |r: &Event| -> [String; 4] {
            let or_q = |k: &str| present(r, k).map_or_else(|| "?".to_owned(), js_string);
            let pool = present(r, "pool").map(js_string).or_else(|| {
                let reviewer = present(r, "reviewer").map_or_else(|| "codex".to_owned(), js_string);
                match reviewer.as_str() {
                    "agy" => Some("agy-gemini".to_owned()),
                    "codex" => Some("codex".to_owned()),
                    "claude" => Some("claude".to_owned()),
                    _ => None,
                }
            });
            [
                or_q("tier"),
                pool.unwrap_or_else(|| "?".into()),
                or_q("model"),
                or_q("effort"),
            ]
        };
        let row = |k: [String; 4], rs: &[&Event]| -> ReviewerRow {
            let r1: Vec<&Event> = rs.iter().copied().filter(|r| round_of(r) <= 1.0).collect();
            let r2: Vec<&Event> = rs.iter().copied().filter(|r| round_of(r) >= 2.0).collect();
            let settled: Vec<&Event> = rs
                .iter()
                .copied()
                .filter(|r| {
                    is_final(r)
                        && (r.ts as f64) < matured
                        && field(r, "files")
                            .and_then(Value::as_str)
                            .is_some_and(|f| !f.is_empty())
                })
                .collect();
            let first_ci: Vec<&CiRun> = rs
                .iter()
                .copied()
                .filter(|r| is_final(r))
                .filter_map(first_ci_after)
                .collect();
            let with_counts: Vec<&Event> = r1.iter().copied().filter(|r| counted(r)).collect();
            let tickets: HashSet<String> = rs.iter().filter_map(|r| ticket_of(r)).collect();
            let [tier, pool, model, effort] = k;
            ReviewerRow {
                tier,
                pool,
                model,
                effort,
                reviews: rs.len(),
                tokens: median(&rs.iter().filter_map(|r| tokens_of(r)).collect::<Vec<_>>()),
                blocking: blocking_m(&with_counts),
                r2_clean: ratio(
                    len(r2.iter().filter(|r| is_str(r, "verdict", "clean")).count()),
                    len(r2.len()),
                ),
                ci_fail_after_clean: ratio(
                    len(first_ci
                        .iter()
                        .filter(|c| c.conclusion.as_deref() == Some("failure"))
                        .count()),
                    len(first_ci.len()),
                ),
                fix_within_7d: ratio(
                    len(settled.iter().filter(|r| fixed_later(r)).count()),
                    len(settled.len()),
                ),
                escalations: ratio(
                    len(rs
                        .iter()
                        .filter(|r| escalated_after.iter().any(|e| std::ptr::eq(*e, **r)))
                        .count()),
                    len(tickets.len()),
                ),
            }
        };
        let group = |key: &dyn Fn(&Event) -> Vec<String>| -> Vec<(Vec<String>, Vec<&Event>)> {
            let mut g: Vec<(Vec<String>, Vec<&Event>)> = Vec::new();
            for r in ok.iter().copied() {
                let k = key(r);
                match g.iter_mut().find(|(gk, _)| *gk == k) {
                    Some((_, rs)) => rs.push(r),
                    None => g.push((k, vec![r])),
                }
            }
            g.sort_by(|(a, _), (b, _)| locale_compare(&a.join("\0"), &b.join("\0")));
            g
        };
        let rows = group(&|r| key_of(r).to_vec())
            .into_iter()
            .map(|(k, rs)| {
                let mut k = k.into_iter();
                let mut next = || k.next().unwrap_or_default();
                row([next(), next(), next(), next()], &rs)
            })
            .collect();
        let tiers = group(&|r| vec![key_of(r)[0].clone()])
            .into_iter()
            .map(|(k, rs)| {
                let tier = k.into_iter().next().unwrap_or_default();
                row([tier, "all".into(), "all".into(), "all".into()], &rs)
            })
            .collect();
        (rows, tiers)
    }
}

impl ModelRow {
    pub fn json(&self) -> Value {
        json!({
            "role": self.role, "model": self.model, "effort": self.effort, "sessions": self.sessions,
            "tokens": self.tokens.json(), "tickets": self.tickets, "tokensPerTicket": self.tokens_per_ticket.json(),
            "blocking": self.blocking.json(), "r1Clean": self.r1_clean.json(), "r2Clean": self.r2_clean.json(),
        })
    }
}

impl Escalation {
    pub fn json(&self) -> Value {
        json!({"from": self.from, "to": self.to, "n": self.n, "tickets": self.tickets, "rate": self.rate.map(num)})
    }
}

impl ReviewerRow {
    pub fn json(&self) -> Value {
        json!({
            "tier": self.tier, "pool": self.pool, "model": self.model, "effort": self.effort, "reviews": self.reviews,
            "tokens": self.tokens.json(), "blocking": self.blocking.json(), "r2Clean": self.r2_clean.json(),
            "ciFailAfterClean": self.ci_fail_after_clean.json(), "fixWithin7d": self.fix_within_7d.json(),
            "escalations": self.escalations.json(),
        })
    }
}

/// One repo's lead peaks in a window and its learned need at the window's start and end.
#[derive(Clone, Debug, PartialEq)]
pub struct Need {
    pub repo: String,
    pub leads: usize,
    pub peak_median_mb: Option<f64>,
    pub peak_max_mb: Option<f64>,
    pub need_at_start_mb: i64,
    pub need_mb: i64,
}

impl Need {
    pub fn json(&self) -> Value {
        json!({
            "repo": self.repo, "leads": self.leads, "peak_median_mb": self.peak_median_mb.map(num),
            "peak_max_mb": self.peak_max_mb.map(num), "need_at_start_mb": self.need_at_start_mb, "need_mb": self.need_mb,
        })
    }
}

/// What a lead needs, in MB, while its repo has no measured lead (ADR 0006).
pub const LEAD_NEED_MB: i64 = 4096;
/// How many of the latest measured peaks a learned need is read from.
pub const NEED_WINDOW: usize = 20;

/// A learned need, in MB: the 90th percentile (nearest rank) of the last [`NEED_WINDOW`] of
/// `peaks`, oldest first, or `default_mb` when there are none.
pub fn learned_need_mb(peaks: &[f64], default_mb: i64) -> i64 {
    let mut recent = peaks[peaks.len().saturating_sub(NEED_WINDOW)..].to_vec();
    recent.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    let rank = (recent.len() * 9).div_ceil(10);
    rank.checked_sub(1)
        .and_then(|at| recent.get(at))
        .map_or(default_mb, |p| *p as i64)
}

impl Report<'_> {
    /// Each repo's lead peaks in the window, from the `peak_mb` of its lead-ends, and its
    /// learned need from the peaks before the window's start and before its end.
    pub fn needs(&self, w: &Window) -> Vec<Need> {
        let mut peaks: Vec<(&Event, String, f64)> = self
            .store
            .events
            .iter()
            .filter(|e| e.kind == "lead-end" && e.ts < w.to)
            .filter_map(|e| {
                let peak = field(e, "peak_mb").and_then(Value::as_f64)?;
                Some((e, e.repo.clone().unwrap_or_else(|| "?".into()), peak))
            })
            .filter(|(_, repo, _)| w.repo.as_deref().is_none_or(|want| want == repo))
            .collect();
        peaks.sort_by_key(|(e, _, _)| e.ts);
        let mut repos: Vec<String> = Vec::new();
        for (_, repo, _) in &peaks {
            if !repos.contains(repo) {
                repos.push(repo.clone());
            }
        }
        repos.sort_by(|a, b| locale_compare(a, b));
        repos
            .into_iter()
            .map(|repo| {
                let mine: Vec<&(&Event, String, f64)> =
                    peaks.iter().filter(|(_, r, _)| *r == repo).collect();
                let before: Vec<f64> = mine
                    .iter()
                    .filter(|(e, _, _)| e.ts < w.from)
                    .map(|p| p.2)
                    .collect();
                let all: Vec<f64> = mine.iter().map(|p| p.2).collect();
                let within: Vec<f64> = mine
                    .iter()
                    .filter(|(e, _, _)| e.ts >= w.from)
                    .map(|p| p.2)
                    .collect();
                Need {
                    leads: within.len(),
                    peak_median_mb: median(&within).v,
                    peak_max_mb: within.iter().copied().reduce(f64::max),
                    need_at_start_mb: learned_need_mb(&before, LEAD_NEED_MB),
                    need_mb: learned_need_mb(&all, LEAD_NEED_MB),
                    repo,
                }
            })
            .collect()
    }

    /// The JSON the bun tool's `report --json` printed, and the needs.
    pub fn json(&self, w: &Window) -> Value {
        let (models, escalations) = self.by_model(w);
        let (rows, tiers) = self.by_reviewer(w);
        json!({
            "window": w.json(),
            "now": measure_json(&self.measure(w)),
            "before": measure_json(&self.measure(&w.previous())),
            "models": {"rows": models.iter().map(ModelRow::json).collect::<Vec<_>>(), "escalations": escalations.iter().map(Escalation::json).collect::<Vec<_>>()},
            "reviewers": {"rows": rows.iter().map(ReviewerRow::json).collect::<Vec<_>>(), "tiers": tiers.iter().map(ReviewerRow::json).collect::<Vec<_>>()},
            "needs": self.needs(w).iter().map(Need::json).collect::<Vec<_>>(),
        })
    }
}

const LOW_N: f64 = 10.0;

fn cell(s: &str) -> String {
    s.replace('|', "\\|")
}

impl Report<'_> {
    /// The scorecard: the window against the one before, as the bun tool rendered it, then the
    /// learned needs. `day` writes a moment's local date.
    pub fn render(&self, w: &Window, day: &dyn Fn(i64) -> String) -> String {
        let prev = w.previous();
        let now = self.measure(w);
        let before = self.measure(&prev);
        let mut out: Vec<String> = Vec::new();
        out.push(format!(
            "# Factory scorecard: {} → {}{}",
            day(w.from),
            day(w.to - 1),
            w.repo
                .as_ref()
                .map_or_else(String::new, |r| format!(" ({r})"))
        ));
        out.push(String::new());
        let quiet = if self.recorded(&prev) {
            ""
        } else {
            "Nothing was recorded in that window, so every before cell is a dash. "
        };
        out.push(format!(
            "Compared with {} → {}. {quiet}",
            day(prev.from),
            day(prev.to - 1)
        ));
        out.push(format!("n is the sample behind a number; under {LOW_N} it is marked *low n*: read it as an anecdote, not a trend. A dash means no data yet."));
        out.push(String::new());
        let s = self.sessions_in(w);
        let kinds = ["attended", "lead", "headless", "subagent", "codex", "agy"]
            .iter()
            .map(|k| format!("{} {k}", s.iter().filter(|x| x.kind == *k).count()))
            .collect::<Vec<_>>()
            .join(", ");
        out.push(format!(
            "Activity: {kinds} sessions; {} reviews; {} leads started.",
            self.events("review", w).len(),
            self.events("lead-start", w).len()
        ));
        out.push(String::new());
        for (area, name) in [
            (Area::Quality, "Quality"),
            (Area::Efficiency, "Efficiency"),
            (Area::Reliability, "Reliability"),
        ] {
            out.push(format!("## {name}"));
            out.push(String::new());
            out.push("| metric | now | before | change | n | lever |".into());
            out.push("|---|---|---|---|---|---|".into());
            for d in defs().iter().filter(|d| d.area == area) {
                let a = get(&now, &d.key);
                let b = get(&before, &d.key);
                if d.per_kind && a.n == 0.0 && b.n == 0.0 {
                    continue;
                }
                let low = if a.v.is_some() && a.n < LOW_N {
                    " *low n*"
                } else {
                    ""
                };
                out.push(format!(
                    "| {} | {}{low} | {} | {} | {} | {} |",
                    d.label,
                    fmt(a.v, d.fmt),
                    fmt(b.v, d.fmt),
                    change(a, b, d),
                    number_string(a.n),
                    d.lever
                ));
            }
            out.push(String::new());
        }
        out.extend(self.recurring_errors(w));
        out.extend(self.review_tags(w));
        out.extend(self.friction(w));
        out.extend(self.model_split(w));
        out.extend(self.reviewer_split(w));
        out.extend(self.by_harness(w));
        let mut text = out.join("\n");
        text.push('\n');
        text.push_str(&self.needs_section(w));
        text
    }

    fn recurring_errors(&self, w: &Window) -> Vec<String> {
        let ids: HashSet<&str> = self.sessions_in(w).iter().map(|s| s.id.as_str()).collect();
        let rows: Vec<&ToolError> = self
            .store
            .tool_errors
            .iter()
            .filter(|e| e.kind == "fail" && ids.contains(e.session.as_str()))
            .collect();
        if rows.is_empty() {
            return Vec::new();
        }
        let mut by_cls: Vec<(String, usize)> = Vec::new();
        for r in &rows {
            match by_cls.iter_mut().find(|(c, _)| *c == r.cls) {
                Some((_, n)) => *n += 1,
                None => by_cls.push((r.cls.clone(), 1)),
            }
        }
        struct Group<'a> {
            key: String,
            first: &'a ToolError,
            n: usize,
            sessions: HashSet<&'a str>,
        }
        let mut groups: Vec<Group> = Vec::new();
        for r in &rows {
            let key = format!("{}\0{}", r.cls, js::slice16(&r.snippet, 60));
            match groups.iter_mut().find(|g| g.key == key) {
                Some(g) => {
                    g.n += 1;
                    g.sessions.insert(&r.session);
                }
                None => groups.push(Group {
                    key,
                    first: r,
                    n: 1,
                    sessions: HashSet::from([r.session.as_str()]),
                }),
            }
        }
        groups.sort_by_key(|g| std::cmp::Reverse(g.n));
        by_cls.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        let mut out = vec![
            "## Harness failures by class".to_owned(),
            String::new(),
            by_cls
                .iter()
                .map(|(c, n)| format!("{c} {n}"))
                .collect::<Vec<_>>()
                .join(" · "),
            String::new(),
            "Most repeated (drill in with `factory-stats errors --class <class>`):".to_owned(),
            String::new(),
            "| class | times | sessions | tool | example |".to_owned(),
            "|---|---|---|---|---|".to_owned(),
        ];
        out.extend(groups.iter().take(12).map(|g| {
            format!(
                "| {} | {} | {} | {} | {} |",
                g.first.cls,
                g.n,
                g.sessions.len(),
                g.first.tool,
                cell(js::slice16(&g.first.snippet, 110))
            )
        }));
        out.push(String::new());
        out
    }

    fn review_tags(&self, w: &Window) -> Vec<String> {
        let mut tags: Vec<(String, usize)> = Vec::new();
        for r in self.events("review", w) {
            let text = present(r, "tags").map_or_else(String::new, js_string);
            for t in text.split(',').map(js::trim).filter(|t| !t.is_empty()) {
                match tags.iter_mut().find(|(k, _)| k == t) {
                    Some((_, n)) => *n += 1,
                    None => tags.push((t.to_owned(), 1)),
                }
            }
        }
        if tags.is_empty() {
            return Vec::new();
        }
        tags.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        vec![
            "## Recurring review findings".to_owned(),
            String::new(),
            "A tag seen in 3+ reviews is a candidate for a lint rule or a CODING_STANDARDS.md line.".to_owned(),
            String::new(),
            tags.iter().take(12).map(|(t, n)| format!("{t} {n}")).collect::<Vec<_>>().join(" · "),
            String::new(),
        ]
    }

    /// What got in agents' way, in their own words: `factory log friction what=…`.
    fn friction(&self, w: &Window) -> Vec<String> {
        let mut es = self.events("friction", w);
        if es.is_empty() {
            return Vec::new();
        }
        es.reverse();
        let text = |e: &Event, k: &str| present(e, k).map_or_else(|| "?".to_owned(), js_string);
        let mut out = vec![
            "## Friction agents reported".to_owned(),
            String::new(),
            format!(
                "{} reports from `factory log friction`, newest first: each names a file, tool, doc or credential that got in an agent's way.",
                es.len()
            ),
            String::new(),
            "| when | repo | who | what |".to_owned(),
            "|---|---|---|---|".to_owned(),
        ];
        out.extend(es.iter().take(FRICTION_ROWS).map(|e| {
            format!(
                "| {} | {} | {} | {} |",
                iso_minute(e.ts),
                e.repo.as_deref().unwrap_or("?"),
                text(e, "slug"),
                cell(js::slice16(&text(e, "what"), 160))
            )
        }));
        if es.len() > FRICTION_ROWS {
            out.push(String::new());
            out.push(format!(
                "{} more in the ledger: `rg '\"type\":\"friction\"' ~/.local/state/factory/events.jsonl`.",
                es.len() - FRICTION_ROWS
            ));
        }
        out.push(String::new());
        out
    }

    fn model_split(&self, w: &Window) -> Vec<String> {
        let (rows, escalations) = self.by_model(w);
        if rows.is_empty() {
            return Vec::new();
        }
        let with_n = |m: M, f: Fmt| match m.v {
            None => "–".to_owned(),
            Some(v) => format!("{} ({})", fmt(Some(v), f), number_string(m.n)),
        };
        let mut out = vec![
            "## By model".to_owned(),
            String::new(),
            "Builder sessions by role, model and effort (harness/EXPERIMENTS.md, model tiers). A review counts for the session that ran it; blocking = hard Standards + Spec findings, per round-1 review (n).".to_owned(),
            String::new(),
            "| role | model | effort | sessions | tokens (median) | tickets | tokens per ticket (median) | blocking per r1 (n) | r1 clean | r2+ clean (n) |".to_owned(),
            "|---|---|---|---|---|---|---|---|---|---|".to_owned(),
        ];
        out.extend(rows.iter().map(|r| {
            format!(
                "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
                r.role,
                r.model,
                r.effort,
                r.sessions,
                fmt(r.tokens.v, Fmt::K),
                r.tickets,
                fmt(r.tokens_per_ticket.v, Fmt::K),
                with_n(r.blocking, Fmt::One),
                fmt(r.r1_clean.v, Fmt::Percent),
                with_n(r.r2_clean, Fmt::Percent)
            )
        }));
        out.push(String::new());
        if !escalations.is_empty() {
            let parts: Vec<String> = escalations
                .iter()
                .map(|e| {
                    if e.from == UNLABELLED {
                        format!("{} → {}: {}", e.from, e.to, e.n)
                    } else {
                        format!(
                            "{} → {} {} of {} tickets ({})",
                            e.from,
                            e.to,
                            e.n,
                            e.tickets,
                            fmt(e.rate, Fmt::Percent)
                        )
                    }
                })
                .collect();
            out.push(format!("Escalations: {}.", parts.join("; ")));
            out.push(String::new());
        }
        out
    }

    fn reviewer_split(&self, w: &Window) -> Vec<String> {
        let (rows, tiers) = self.by_reviewer(w);
        if rows.is_empty() {
            return Vec::new();
        }
        let with_n = |m: M, f: Fmt| match m.v {
            None => "–".to_owned(),
            Some(v) => format!("{} ({})", fmt(Some(v), f), number_string(m.n)),
        };
        let line = |r: &ReviewerRow| {
            format!(
                "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
                r.tier,
                r.pool,
                r.model,
                r.effort,
                r.reviews,
                fmt(r.tokens.v, Fmt::K),
                with_n(r.blocking, Fmt::One),
                with_n(r.r2_clean, Fmt::Percent),
                with_n(r.ci_fail_after_clean, Fmt::Percent),
                with_n(r.fix_within_7d, Fmt::Percent),
                with_n(r.escalations, Fmt::Percent)
            )
        };
        let mut out = vec![
            "## By reviewer".to_owned(),
            String::new(),
            "Reviews by tier, pool, model and effort (E32, E33), then each tier as a whole. Downstream, for branches whose last review was clean: the first CI run after it failed, and (for the same row a week earlier, whose week has passed) a fix touched its files within 7 days; escalations per ticket reviewed. Tier ? is before review-diet.".to_owned(),
            String::new(),
            "| tier | pool | model | effort | reviews | tokens per review (median) | blocking per r1 (n) | r2+ clean (n) | first CI failed after clean (n) | fixed within 7 days (n) | escalations (n) |".to_owned(),
            "|---|---|---|---|---|---|---|---|---|---|---|".to_owned(),
        ];
        out.extend(rows.iter().map(line));
        out.extend(tiers.iter().map(line));
        out.push(String::new());
        out
    }

    fn harness_subject(&self, sha: &str) -> &str {
        let sha = sha.strip_suffix("+dirty").unwrap_or(sha);
        self.store
            .harness
            .iter()
            .find(|c| c.sha == sha)
            .map_or("", |c| c.subject.as_str())
    }

    fn by_harness(&self, w: &Window) -> Vec<String> {
        let all = self.sessions_in(w);
        let s_all = builders(&all);
        let reviews: Vec<&Event> = self
            .events("review", w)
            .into_iter()
            .filter(|r| is_str(r, "outcome", "ok") && round_of(r) <= 1.0)
            .collect();
        let version_of = |r: &Event| {
            let h = present(r, "harness").map_or_else(|| "?".to_owned(), js_string);
            h.strip_suffix("+dirty").map_or(h.clone(), str::to_owned)
        };
        let mut versions: Vec<String> = Vec::new();
        for v in s_all
            .iter()
            .map(|s| s.harness.clone().unwrap_or_else(|| "?".into()))
            .chain(reviews.iter().map(|r| version_of(r)))
        {
            if !versions.contains(&v) {
                versions.push(v);
            }
        }
        if versions.is_empty() {
            return Vec::new();
        }
        let mut rows: Vec<(f64, String)> = versions
            .iter()
            .map(|h| {
                let s: Vec<&Session> = s_all
                    .iter()
                    .copied()
                    .filter(|x| x.harness.as_deref().unwrap_or("?") == h)
                    .collect();
                let ids: HashSet<&str> = s.iter().map(|x| x.id.as_str()).collect();
                let fails = self
                    .store
                    .tool_errors
                    .iter()
                    .filter(|e| e.kind == "fail" && ids.contains(e.session.as_str()))
                    .count();
                let att: Vec<&Session> =
                    s.iter().copied().filter(|x| x.kind == "attended").collect();
                let rv: Vec<&Event> = reviews
                    .iter()
                    .copied()
                    .filter(|r| version_of(r) == *h)
                    .collect();
                let first = s
                    .iter()
                    .map(|x| x.started.map_or(f64::INFINITY, |t| t as f64))
                    .fold(f64::INFINITY, f64::min);
                let line = format!(
                    "| {h} | {} | {} | {} | {} | {} ({}) |",
                    cell(js::slice16(self.harness_subject(h), 60)),
                    s.len(),
                    fmt(
                        ratio(len(fails), sum(s.iter().map(|x| x.tool_calls))).v,
                        Fmt::Percent
                    ),
                    fmt(
                        ratio(
                            sum(att.iter().map(|x| x.interrupts + x.rejections)),
                            len(att.len())
                        )
                        .v,
                        Fmt::One
                    ),
                    fmt(
                        ratio(
                            len(rv.iter().filter(|r| is_str(r, "verdict", "clean")).count()),
                            len(rv.len())
                        )
                        .v,
                        Fmt::Percent
                    ),
                    rv.len()
                );
                (first, line)
            })
            .collect();
        rows.sort_by(|a, b| {
            let d = b.0 - a.0;
            d.partial_cmp(&0.0).unwrap_or(Ordering::Equal)
        });
        let mut out = vec![
            "## By harness version".to_owned(),
            String::new(),
            "Sessions grouped by the newest DotFiles harness commit when they started (uncommitted edits count as the commit before).".to_owned(),
            String::new(),
            "| harness | change | sessions | tool fail | interrupts/attended | r1 clean (reviews) |".to_owned(),
            "|---|---|---|---|---|---|".to_owned(),
        ];
        out.extend(rows.into_iter().map(|(_, l)| l));
        out.push(String::new());
        out
    }

    fn needs_section(&self, w: &Window) -> String {
        let needs = self.needs(w);
        if needs.is_empty() {
            return String::new();
        }
        let mb =
            |v: Option<f64>| v.map_or_else(|| "–".to_owned(), |v| format!("{} MB", rounded(v)));
        let mut out = vec![
            "## Learned needs and peaks".to_owned(),
            String::new(),
            format!(
                "Each lead's peak memory is logged with its lead-end (`peak_mb`). A repo's learned need is the 90th-percentile peak of its last {NEED_WINDOW} measured leads (ADR 0006), {LEAD_NEED_MB} MB while it has none: at the window's start and at its end."
            ),
            String::new(),
            "| repo | leads measured | peak (median) | peak (max) | need at start | need at end |"
                .to_owned(),
            "|---|---|---|---|---|---|".to_owned(),
        ];
        out.extend(needs.iter().map(|n| {
            format!(
                "| {} | {} | {} | {} | {} MB | {} MB |",
                n.repo,
                n.leads,
                mb(n.peak_median_mb),
                mb(n.peak_max_mb),
                n.need_at_start_mb,
                n.need_mb
            )
        }));
        out.push(String::new());
        out.push(String::new());
        out.join("\n")
    }
}

/// `new Date(ts * 1000).toISOString().slice(0, 16)`: a moment's UTC minute, 2026-11-22T17:10.
pub fn iso_minute(ts: i64) -> String {
    let days = ts.div_euclid(86_400);
    let secs = ts.rem_euclid(86_400);
    // Days since 1970-01-01 to a civil date (Howard Hinnant's days_from_civil, inverted).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}",
        secs / 3600,
        secs % 3600 / 60
    )
}

/// `s.padEnd(n)`, counting UTF-16 units as JavaScript does.
fn pad_end(s: &str, n: usize) -> String {
    let have = s.encode_utf16().count();
    format!("{s}{}", " ".repeat(n.saturating_sub(have)))
}

/// `s.padStart(n)`.
fn pad_start(s: &str, n: usize) -> String {
    let have = s.encode_utf16().count();
    format!("{}{s}", " ".repeat(n.saturating_sub(have)))
}

impl Report<'_> {
    /// The harness failures of the window's sessions, newest first, at most `limit`: only
    /// failures, or every error of `class`, its noise too. One line each, as the bun tool's
    /// `errors` printed it.
    pub fn errors(&self, w: &Window, class: Option<&str>, limit: usize) -> Vec<String> {
        let sessions: HashMap<&str, &Session> = self
            .sessions_in(w)
            .into_iter()
            .map(|s| (s.id.as_str(), s))
            .collect();
        let mut rows: Vec<&ToolError> = self
            .store
            .tool_errors
            .iter()
            .filter(|e| sessions.contains_key(e.session.as_str()))
            .filter(|e| class.map_or(e.kind == "fail", |c| e.cls == c))
            .collect();
        // SQLite's ORDER BY ts DESC: NULL last.
        rows.sort_by(|a, b| match (a.ts, b.ts) {
            (Some(x), Some(y)) => y.cmp(&x),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        });
        rows.into_iter()
            .take(limit)
            .map(|r| {
                let repo = sessions
                    .get(r.session.as_str())
                    .and_then(|s| s.repo.as_deref())
                    .unwrap_or("?");
                format!(
                    "{}  {}  {repo}  {}  {}  {}",
                    iso_minute(r.ts.unwrap_or(0)),
                    js::slice16(&r.session, 8),
                    r.tool,
                    r.cls,
                    r.snippet
                )
            })
            .collect()
    }

    /// The window's sessions but subagents, oldest first, with their tokens alone and with their
    /// subagents', tool calls, failures, interrupts and skills: the bun tool's `sessions` table.
    pub fn sessions_table(&self, w: &Window) -> Vec<String> {
        let all = self.sessions_in(w);
        let mut subs: HashMap<&str, f64> = HashMap::new();
        for s in &all {
            if let Some(parent) = s.parent.as_deref() {
                *subs.entry(parent).or_default() += total_tokens(s);
            }
        }
        let mut fails: HashMap<&str, usize> = HashMap::new();
        for e in self.store.tool_errors.iter().filter(|e| e.kind == "fail") {
            *fails.entry(e.session.as_str()).or_default() += 1;
        }
        let mut top: Vec<&Session> = all
            .iter()
            .copied()
            .filter(|s| s.kind != "subagent")
            .collect();
        top.sort_by_key(|s| s.started.unwrap_or(0));
        let mut out = vec!["started           id        kind      repo          harness  tokens   +subs  calls  fails  interrupts  skills".to_owned()];
        out.extend(top.iter().map(|s| {
            let fails = fails.get(s.id.as_str()).copied().unwrap_or(0);
            let tok = rounded(total_tokens(s) / 1000.0);
            let with_subs = rounded(
                (total_tokens(s) + subs.get(s.id.as_str()).copied().unwrap_or(0.0)) / 1000.0,
            );
            let skills: Vec<String> =
                serde_json::from_str(s.skills.as_deref().unwrap_or("[]")).unwrap_or_default();
            [
                iso_minute(s.started.unwrap_or(0)),
                js::slice16(&s.id, 8).to_owned(),
                pad_end(&s.kind, 8),
                js::slice16(&pad_end(s.repo.as_deref().unwrap_or("?"), 12), 12).to_owned(),
                pad_end(s.harness.as_deref().unwrap_or("?"), 7),
                pad_start(&format!("{tok}k"), 6),
                pad_start(&format!("{with_subs}k"), 7),
                pad_start(&number_string(s.tool_calls), 5),
                pad_start(&fails.to_string(), 5),
                pad_start(&number_string(s.interrupts + s.rejections), 10),
                skills.join(","),
            ]
            .join("  ")
        }));
        out
    }
}
