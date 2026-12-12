//! A lead: a Claude session herdr runs under the name `lead-<slug>`, working through one spec.
//!
//! What herdr says about the lead's agent, whether its report file exists and what it has
//! registered a wait on fold into one [`LeadState`], and that state decides what a wait on the
//! lead answers.

use std::fmt;
use std::time::Duration;

use crate::exit::Exit;

/// The prefix of every lead's herdr agent name.
pub const PREFIX: &str = "lead-";

/// How long herdr waits for Claude to come up in a lead's pane.
pub const START_TIMEOUT: Duration = Duration::from_secs(120);
/// How long herdr gets to call a fresh pane's shell available, once it has refused
/// `agent.start` with `agent_pane_busy` while the shell runs its rc.
pub const BUSY_TIMEOUT: Duration = Duration::from_secs(10);
/// The first wait before `agent.start` is asked again on a busy pane; each wait doubles up to
/// [`BUSY_PAUSE_MAX`].
pub const BUSY_PAUSE: Duration = Duration::from_millis(100);
/// The longest single wait between asks on a busy pane.
pub const BUSY_PAUSE_MAX: Duration = Duration::from_secs(1);
/// How long Claude has to settle once the folder-trust dialog is answered.
pub const TRUST_TIMEOUT: Duration = Duration::from_secs(60);
/// How long Claude has to start working once the prompt is typed.
pub const PROMPT_TIMEOUT: Duration = Duration::from_secs(60);
/// How long Claude has to start working once an enter submits a prompt that was left typed.
pub const SUBMIT_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the trust dialog's selection takes to move before enter confirms it.
pub const KEY_PAUSE: Duration = Duration::from_millis(300);
/// How many times a stalled prompt is pressed or typed again.
pub const TRIES: u32 = 5;
/// What readies a new worktree of a repo with a `bun.lock` when its config names no setup.
pub const BUN_SETUP: &str = "bun install --frozen-lockfile";
/// How long a new worktree's setup may run before it is killed and the lead starts without it.
pub const SETUP_TIMEOUT: Duration = Duration::from_secs(600);
/// The systemd user slice each lead's scope sits in, so its CPU weight and memory are the
/// leads' together. systemd nests it in `factory.slice`, after the dash in its name.
pub const LEADS_SLICE: &str = "factory-leads.slice";
/// How long a fresh pane's shell has to put itself in its lead's scope before the lead starts
/// without one.
pub const SCOPE_TIMEOUT: Duration = Duration::from_secs(10);
/// What herdr's adapter adds to each call's own wait: 5 s to connect and 5 s to answer.
const CALL_SLACK: Duration = Duration::from_secs(10);

/// The longest a spawn can take with `pause` between its tries at a stalled prompt: every
/// herdr call at its limit and the worktree's setup at its timeout, down the slowest path (the
/// trust dialog, then every try typed again), so a caller that waits this long always hears how
/// the spawn ended.
pub fn spawn_longest(pause: Duration) -> Duration {
    // The worktree, its setup, the pane's pid, the scope's line, then the wait for the scope.
    let worktree = CALL_SLACK + SETUP_TIMEOUT + CALL_SLACK * 2 + SCOPE_TIMEOUT;
    // A busy pane is asked again until BUSY_TIMEOUT has gone by on the clock, so the longest is
    // that, plus one last attempt that can start just past it.
    let start = START_TIMEOUT + CALL_SLACK + BUSY_TIMEOUT + CALL_SLACK;
    // The screen read, down, enter and the wait for Claude to settle.
    let trust = CALL_SLACK * 4 + KEY_PAUSE + TRUST_TIMEOUT;
    let prompt = PROMPT_TIMEOUT + CALL_SLACK;
    // The screen read, then the prompt typed again: slower than an enter and its short wait.
    let try_again = pause + CALL_SLACK * 2 + PROMPT_TIMEOUT;
    worktree + start + trust + prompt + try_again * TRIES
}

/// What herdr reports about an agent: herdr's `AgentStatus`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentStatus {
    Idle,
    Working,
    Blocked,
    Done,
    Unknown,
}

impl AgentStatus {
    /// herdr's spelling of the status.
    pub fn name(self) -> &'static str {
        match self {
            AgentStatus::Idle => "idle",
            AgentStatus::Working => "working",
            AgentStatus::Blocked => "blocked",
            AgentStatus::Done => "done",
            AgentStatus::Unknown => "unknown",
        }
    }

    /// Reads herdr's spelling; a status this factory doesn't know reads as unknown.
    pub fn parse(status: &str) -> AgentStatus {
        match status {
            "idle" => AgentStatus::Idle,
            "working" => AgentStatus::Working,
            "blocked" => AgentStatus::Blocked,
            "done" => AgentStatus::Done,
            _ => AgentStatus::Unknown,
        }
    }
}

/// Everything a lead's state is decided from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LeadFacts<'a> {
    /// The status of the lead's agent; none once its agent or pane is gone.
    pub agent: Option<AgentStatus>,
    /// Whether the lead has written its final report.
    pub reported: bool,
    /// What the lead has registered a wait on, if anything.
    pub waiting_on: Option<&'a str>,
}

/// What a lead is doing, as the chief of staff needs to know it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LeadState {
    Working,
    /// Waiting on what it names, such as another lead or a PR's CI.
    Waiting(String),
    /// Stopped at a dialog or a permission prompt.
    Blocked,
    /// Ended its turn without its report: it has a question.
    Asking,
    /// Wrote its report.
    Finished,
    /// Its agent or pane is gone without a report.
    Dead,
}

impl LeadState {
    /// Decides a lead's state. A blocked lead is blocked even with a report, since a prompt
    /// still waits on an answer. Otherwise the report is the completion signal, unless the lead
    /// is still working; a gone agent without one is dead; a registered wait comes before working
    /// or asking. An unknown status counts as working: herdr has not settled on one yet.
    pub fn of(facts: LeadFacts<'_>) -> LeadState {
        let Some(status) = facts.agent else {
            return if facts.reported {
                LeadState::Finished
            } else {
                LeadState::Dead
            };
        };
        if status == AgentStatus::Blocked {
            return LeadState::Blocked;
        }
        if facts.reported && status != AgentStatus::Working {
            return LeadState::Finished;
        }
        if let Some(on) = facts.waiting_on {
            return LeadState::Waiting(on.to_owned());
        }
        match status {
            AgentStatus::Idle | AgentStatus::Done => LeadState::Asking,
            AgentStatus::Working | AgentStatus::Unknown | AgentStatus::Blocked => {
                LeadState::Working
            }
        }
    }

    /// The one word for the state, as `--json` gives it.
    pub fn kind(&self) -> &'static str {
        match self {
            LeadState::Working => "working",
            LeadState::Waiting(_) => "waiting",
            LeadState::Blocked => "blocked",
            LeadState::Asking => "asking",
            LeadState::Finished => "finished",
            LeadState::Dead => "dead",
        }
    }

    /// What a wait on the lead answers in this state: none while it should go on waiting.
    pub fn wait_exit(&self) -> Option<Exit> {
        match self {
            LeadState::Working | LeadState::Waiting(_) => None,
            LeadState::Finished => Some(Exit::Ok),
            LeadState::Blocked | LeadState::Asking | LeadState::Dead => Some(Exit::NeedsAttention),
        }
    }

    /// Whether the lead's last pane lines are worth showing: it is waiting on an answer.
    pub fn shows_screen(&self) -> bool {
        matches!(self, LeadState::Blocked | LeadState::Asking)
    }
}

impl fmt::Display for LeadState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LeadState::Waiting(on) => write!(f, "waiting: {on}"),
            other => f.write_str(other.kind()),
        }
    }
}

/// The herdr agent name of the lead an argument names: its slug, or the name itself.
pub fn lead_name(arg: &str) -> Result<String, BadLeadName> {
    let slug = arg.strip_prefix(PREFIX).unwrap_or(arg);
    let mut chars = slug.chars();
    let starts_well = chars.next().is_some_and(|c| c.is_ascii_lowercase());
    let rest_well = chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if starts_well && rest_well && slug.len() <= 27 {
        Ok(format!("{PREFIX}{slug}"))
    } else {
        Err(BadLeadName(arg.to_owned()))
    }
}

/// The transient scope unit a lead runs in, `factory-lead-<repo>-<slug>-<stamp>.scope`. The
/// stamp, from [`next_stamp`], makes the name unique; the repo and slug are for people reading
/// systemd's units. A character of the repo's name that a unit name can't hold is `_`.
pub fn scope_unit(repo: &str, slug: &str, stamp_ms: u64) -> String {
    let repo: String = repo
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':') {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("factory-lead-{repo}-{slug}-{stamp_ms}.scope")
}

/// The stamp of the next lead scope, given the last one handed out and the clock's `now_ms`: the
/// clock's, unless that would repeat or go back on the last, so no two scopes share a name,
/// whatever their repos and slugs; none after the last stamp there is.
pub fn next_stamp(last: u64, now_ms: u64) -> Option<u64> {
    Some(now_ms.max(last.checked_add(1)?))
}

/// The stamp a scope unit [`scope_unit`] named carries; none for a name it did not make.
pub fn scope_stamp(unit: &str) -> Option<u64> {
    let rest = unit.strip_prefix("factory-lead-")?.strip_suffix(".scope")?;
    let (_, stamp) = rest.rsplit_once('-')?;
    if stamp.is_empty() || !stamp.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    stamp.parse().ok()
}

/// What a lead's fresh pane is told before its lead starts: its shell replaces itself, through
/// `systemd-run`, with a shell in the scope `unit` under [`LEADS_SLICE`], so the lead and
/// all it starts are measured as one. The scope is not collected when it fails: one systemd-oomd
/// killed stays loaded, its result `oom-kill`, until the factory has read that and forgets it. The shell keeps its pid, as herdr knows it. A pane without
/// `systemd-run` keeps its shell. The leading space keeps the line out of the shell's history.
///
/// Before the shell, a holder starts in the scope, in a session of its own so the pane's hangup
/// leaves it be, says so in `<hold>.up`, and stays while the file `hold` is there, for a week
/// at most, when `timeout` kills its process group whole: systemd removes a scope's cgroup, `memory.peak` with it, once its last process
/// ends, and the holder keeps it until the factory has read the peak of all the lead ran and
/// removed `hold`.
pub fn scope_command(unit: &str, hold: &str) -> String {
    let hold = hold.replace('\'', r"'\''");
    format!(
        " command -v systemd-run >/dev/null && exec systemd-run --user --scope --quiet \
         --slice={LEADS_SLICE} --unit={unit} -- /bin/sh -c '{HOLDER}; exec \"$1\"' '{hold}' \"$SHELL\""
    )
}

/// The script, run by `/bin/sh -c` with the hold file as `$0`, that starts a scope's holder.
const HOLDER: &str = r#"setsid -f timeout -s KILL 604800 /bin/sh -c "[ -e \"\$0\" ] && : > \"\$0.up\"; while [ -e \"\$0\" ]; do sleep 1; done" "$0" </dev/null >/dev/null 2>&1"#;

/// A cgroup's `memory.peak` (bytes) in whole MB, rounded up; none when it doesn't read as a
/// number.
pub fn peak_mb(memory_peak: &str) -> Option<u64> {
    let bytes: u64 = memory_peak.trim().parse().ok()?;
    Some(bytes.div_ceil(1024 * 1024))
}

/// The integration branch a lead's worktree is cut on, for a lead that works no spec.
pub fn branch(slug: &str) -> String {
    format!("factory/{slug}")
}

/// What the name of each branch of a lead's tickets starts with: `factory/<slug>-`.
pub fn ticket_prefix(slug: &str) -> String {
    format!("{}-", branch(slug))
}

/// The spec a lead is told to work, given as `factory lead spawn` took it: a bare issue number
/// (`83`, the form a shell can't swallow) is the issue ref `#83`; anything else (`#83`, an issue
/// URL, `owner/repo#83`, a file) is kept as it was given.
pub fn spec_ref(spec: &str) -> String {
    if !spec.is_empty() && spec.bytes().all(|b| b.is_ascii_digit()) {
        format!("#{spec}")
    } else {
        spec.to_owned()
    }
}

/// The skill whose leads work a spec: on its spec branch, not on a branch of their own.
pub const SPEC_SKILL: &str = "implement-spec";

/// The branch a spec lands in before it merges into main once, and where its pull request goes.
pub const SPEC_TARGET: &str = "main";

/// The issue number a spec ref names: `#12` or `12`.
pub fn spec_number(spec: &str) -> Option<u64> {
    let digits = spec.strip_prefix('#').unwrap_or(spec);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|number| *number > 0)
}

/// The spec branch a new spec lead cuts: `spec/<number>-<slug>`.
pub fn spec_branch(number: u64, slug: &str) -> String {
    format!("{}{slug}", spec_prefix(number))
}

/// What every branch of the spec `number` starts with.
pub fn spec_prefix(number: u64) -> String {
    format!("spec/{number}-")
}

/// Whether `branch` is in the spec branches' namespace, `spec/`, well formed or not.
pub fn is_spec_branch(branch: &str) -> bool {
    branch.starts_with("spec/")
}

/// The spec a spec branch belongs to; none for any other branch.
pub fn spec_of(branch: &str) -> Option<u64> {
    let (digits, rest) = branch.strip_prefix("spec/")?.split_once('-')?;
    if rest.is_empty() || digits.starts_with('0') {
        return None;
    }
    spec_number(digits)
}

/// The most characters a lead's typed prompt may have. Claude Code takes typed input of about
/// 800 characters or more as a paste, which runs no slash command: a lead sent one never starts
/// its skill. The brief, which grows with every note, goes in a file instead.
pub const PROMPT_BUDGET: usize = 600;

/// What a freshly started lead is typed: run `skill` on `spec`, reading its brief at `brief`
/// first. It stays under [`PROMPT_BUDGET`] for any brief path a spawn makes.
pub fn prompt(skill: &str, spec: &str, brief: &str) -> String {
    format!(
        "/{skill} {spec}. Read your brief before anything else: {brief}. It holds your branch, \
         your report path and your limits."
    )
}

/// What a freshly started lead `slug` reads in its brief: its integration branch, its tickets'
/// branch names, so that its close finds them, that it works unattended unless `attended` says a
/// person is at its pane, and where its final report goes. A spawn adds its notes after it.
pub fn brief(slug: &str, branch: &str, report: &str, attended: bool) -> String {
    let tickets = ticket_prefix(slug);
    let unattended = if attended {
        ""
    } else {
        "You run unattended: wherever a skill says to ask or confirm with the user, decide from \
         the spec and tickets yourself and list each such decision in your report. "
    };
    let draft = draft_of(report);
    format!(
        "Integration branch: {branch}, already checked out here. \
         Name each ticket's branch {tickets}t<its issue number>, such as {tickets}t12. \
         {unattended}When everything is finished, run devlab release (a finished lead must not \
         hold a stack slot or a phone), then write your final report to {report}. Anything you \
         write before then, at a pause or a compaction, goes to {draft}: a file at the report \
         path means finished."
    )
}

/// Where lead `report`'s brief goes: `<slug>.brief.md` beside the report.
pub fn brief_of(report: &str) -> String {
    match report.strip_suffix(".md") {
        Some(stem) => format!("{stem}.brief.md"),
        None => format!("{report}.brief"),
    }
}

/// Where lead `report`'s in-progress state goes (#267): `<slug>.draft.md` beside the report, so
/// a file at the report path only ever means the lead finished.
pub fn draft_of(report: &str) -> String {
    match report.strip_suffix(".md") {
        Some(stem) => format!("{stem}.draft.md"),
        None => format!("{report}.draft"),
    }
}

/// Whether a report file that starts with `text` is a final report: anything but one whose first
/// line's first word, after any leading `#`, is `draft` in any case (#267).
pub fn is_final_report(text: &str) -> bool {
    let first = text.lines().next().unwrap_or_default();
    let word = first
        .trim_start()
        .trim_start_matches('#')
        .trim_start()
        .split(|c: char| !c.is_alphanumeric())
        .next()
        .unwrap_or_default();
    !word.eq_ignore_ascii_case("draft")
}

/// The command that readies a lead's new worktree: the one its repo's config names (an empty
/// one turns setup off), else [`BUN_SETUP`] when the worktree has a `bun.lock`; none otherwise.
pub fn setup_command(configured: Option<&str>, bun_lock: bool) -> Option<String> {
    match configured {
        Some(command) => (!command.trim().is_empty()).then(|| command.to_owned()),
        None => bun_lock.then(|| BUN_SETUP.to_owned()),
    }
}

/// What a lead's prompt adds when its worktree's setup failed, so the lead mends it before its
/// first push rather than meet it there.
pub fn setup_note(command: &str, log: &str) -> String {
    format!(
        "This worktree's setup (`{command}`) failed, so its dependencies may be missing: read \
         {log}, then run it again before your first push."
    )
}

/// What a lead's prompt adds when `factory lead spawn --force` let it in over room (#298), so
/// it keeps its memory down while other leads need theirs.
pub const OVER_ROOM_NOTE: &str = "You were admitted over room: hold one stack at a time, and \
     leave verify:full alone while another lead runs one.";

/// The efforts Claude starts with, as `factory lead spawn --effort` takes them.
pub const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// The arguments Claude starts with: its model and effort, and a settings override that turns
/// each of `disabled_plugins` (`name@marketplace`) off, so their skills stay out of every request.
pub fn claude_args(model: &str, effort: &str, disabled_plugins: &[String]) -> Vec<String> {
    let mut args = vec![
        "--model".to_owned(),
        model.to_owned(),
        "--effort".to_owned(),
        effort.to_owned(),
    ];
    if !disabled_plugins.is_empty() {
        let enabled: serde_json::Map<String, serde_json::Value> = disabled_plugins
            .iter()
            .map(|plugin| (plugin.clone(), serde_json::Value::Bool(false)))
            .collect();
        args.push("--settings".to_owned());
        args.push(serde_json::json!({ "enabledPlugins": enabled }).to_string());
    }
    args
}

/// The slug of a lead's agent name.
pub fn slug(name: &str) -> &str {
    name.strip_prefix(PREFIX).unwrap_or(name)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BadLeadName(pub String);

impl fmt::Display for BadLeadName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "no lead can be named {:?}: give its slug (lowercase letters, digits and -, at most 27) or lead-<slug>",
            self.0
        )
    }
}
