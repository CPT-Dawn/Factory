//! The factory's config file, `${XDG_CONFIG_HOME:-$HOME/.config}/factory/config.toml`.
//!
//! Its `[[review.backend]]` entries are the review backends, each a pool of quota with its own
//! slots and cooldown (spec #1, "Reviewer router"), and `[review.chains]` names, per tier, the
//! pool, model and effort each step of that tier's chain runs (spec #1, story 31). A tier the
//! chains leave out tries the configured backends in their order, on their own model and
//! effort. Without backends, the pools and chains are review.sh's:
//!
//! - pools `agy-gemini` (with a 20% reserve; every Gemini model, Argon too, draws on agy's one
//!   Gemini group), `codex` and `claude`, each with 2 slots;
//! - every tier walks agy's Gemini, then Codex, then local Claude, at the tier's effort
//!   (spec #215, ADR 0007);
//! - hard, and spec (reviews labelled `spec-*`): Gemini 4 Neon high, Codex high, Claude Opus high;
//! - standard: Neon medium, Codex medium, Claude Sonnet medium;
//! - trivial: the light Gemini model `agy models` lists (Flash while listed, else Hydrogen, else
//!   the first Gemini family it lists, at high, else medium, else low), Neon low, Codex low, Claude Sonnet
//!   low.
//!
//! A review checks the models the config names for agy against `agy models` when it loads the
//! config, and refuses one agy doesn't list before any review runs (#174). agy runs Gemini only
//! (ADR 0007): a config that names a Claude or GPT model for agy, or the old `agy-claude` pool,
//! is refused, listed or not.
//!
//! Argon is in no default chain's fixed steps (trivial's light model is whatever agy lists), but
//! a chain may name it (`agy-gemini:gemini-4-argon-high:high`).
//! An old config's `agy-argon` pool still works: configured, it is a pool of its own that reads
//! the shared Gemini group; named in a chain over the default pools, it is `agy-gemini`.
//!
//! A pool's `when_busy` left unset passes a busy pool to the next one in the chain, and waits
//! for a slot on the chain's last. An agy pool set to `queue` holds a review only for `[review]
//! step_over` (default 3m), after which a later pool of the chain with room takes it; with every
//! pool busy, the review waits for a slot. Codex and Claude pools set to `queue` hold it until
//! a slot frees.
//!
//! Its `[ci]` table sets how often a wait on CI polls GitHub when it can't listen for events,
//! and which repos the daemon leaves out of the CI it watches for the status screen and the cockpit:
//! it watches the runner fleets, jobs and open `factory/*` pull requests of every git checkout
//! directly in `~/Kode` with a remote on a `CPT-Dawn` repo on github.com, looked for again (with
//! this table) every minute and on each change to the leads, so a repo cloned meanwhile is
//! watched without a restart; its `[monitor]` table the context steward's thresholds.
//! Its `[codex]` table sets `hold_at_percent` (default 90), the share of Codex's 5-hour or weekly
//! window from which reviews hold off Codex (with what the review will spend of it counted), and `timeout_seconds` (default 20, at most 20), how
//! long its `app-server` may take to give the windows. Its `[agy]` table sets `hold_at_percent`
//! (default 90), the share of either bucket of an agy model group from which reviews hold off
//! that group's pools.
//! Its `[notify]` table is the switch for event delivery: whether `factory wait --notify` may
//! post into the sessions that ask. It is off unless the owner switches it on.
//!
//! ```toml
//! [ci]
//! poll = "30s"             # a duration: 90s, 9m, 2h
//! repos = ["owner/name"]   # on github.com, left unwatched; the rest are read once when found, then
//!                          # every 60s while something needs watching
//! expected = 7             # self-hosted runners the owner runs across the watched repos
//! vps_runners = ["ci-v"]   # name prefixes of the self-hosted runners on the VPS, for the cockpit
//!
//! [monitor]
//! ask = 300000             # context at which an idle lead is asked to stop, then compacted
//! grace = "2m"             # how long an asked lead stays idle before it is compacted
//! subagent = 200000        # context at which a subagent is told about to its lead; "off" or false: never
//!
//! [notify]
//! enabled = false          # true lets the daemon post into Claude Code sessions
//!
//! [[review.backend]]
//! cli = "codex"            # which adapter runs it: agy, codex or claude
//! name = "codex"           # its quota's name in the ledger and the daemon (default: cli)
//! model = "gpt-6.2-sol"    # default: the CLI's own
//! effort = "high"          # default: the CLI's own
//! timeout = 1800           # seconds before its process group is killed
//! concurrency = 2          # reviews it runs at once
//! when_busy = "queue"      # at its limit: "queue" for it, or take the "next" backend
//!
//! [[review.backend]]
//! cli = "agy"
//! model = "gemini-4-neon"  # default: the model chosen with agy's /model (the label kept
//!                          # under "model" in ~/.gemini/antigravity-cli/settings.json),
//!                          # else agy's default, Gemini 4 Neon; either way its quota is
//!                          # agy's one Gemini group in its /usage
//! auth = "subscription"    # agy only: its "subscription" login, or an "api-key" in
//!                          # GEMINI_API_KEY (default: subscription)
//! reserve = 0.2            # agy only: below this share of its group's 5-hour bucket, only
//!                          # hard and spec reviews may take it
//!
//! [review]
//! skill = "~/.agents/skills/code-review/SKILL.md"  # the reviewer skill every prompt carries
//! step_over = "3m"         # how long a review queues on a full agy pool set to "queue" before
//!                          # a later pool of its chain with room takes it (default 3m)
//!
//! [review.chains]          # per tier: "pool:model:effort", model and effort optional
//! hard = ["agy:gemini-4-neon-high:high", "codex:gpt-6.2-sol:high"]
//! spec = ["agy:gemini-4-neon-high:high"]   # reviews labelled spec-*; default: hard's chain when
//!                                          # set, else Neon high first (the old hard chain), or
//!                                          # the backends in their order when you list them
//! standard = ["codex:gpt-6.2-sol:medium", "agy"]
//! trivial = ["codex::low"]
//! ```
//!
//! The hooks (`factory hook`, spec #1, "Hooks") read the `[hook]` table:
//!
//! ```toml
//! [hook]
//! private_addresses = ["me@example.invalid"]  # a commit or push adding one is refused
//!
//! [hook.report]                # the template of a subagent's final report; no limit when absent
//! max_lines = 40
//! max_chars = 4000
//!
//! [hook.report.agent.implementer]  # an agent type's own limits, over the ones above
//! max_lines = 5
//! ```
//!
//! The pre-tool hook's push hint reads the `[guard]` table, and only for a call that pushes:
//!
//! ```toml
//! [guard]
//! push_timeout_ms = 900000   # the time a git push is given, as the pre-push verify needs it;
//!                            # default 900000. Past the Bash tool's 600000 cap, a Bash push
//!                            # is sent to run_in_background.
//! ```
//!
//! A `[guard]` the hook cannot read leaves the default in place: a typo in a hint's setting must
//! not cost the guards that run beside it.
//!
//! Its `[lead]` table sets how `factory lead spawn` starts Claude, and whether the daemon closes
//! a finished lead whose branch is merged:
//!
//! ```toml
//! [lead]
//! model = "opus"                                # default: opus
//! effort = "medium"                             # default: medium
//! disable_plugins = ["expo@claude-plugins-official", "cloudflare@cloudflare"]  # the default
//! retry_pause = 2                               # seconds between tries to submit the prompt
//! close_merged = true                           # default: true
//! settle_every = "10m"                          # how often the daemon asks origin again after
//!                                               # a branch a lead-end left pending; default: 10m
//! ```
//!
//! Its `[stats]` table says where a stats pass (`factory stats collect`, and the daemon's own
//! hourly pass) reads commits, CI and the harness versions:
//!
//! ```toml
//! [stats]
//! repos = ["~/Kode/App"]        # default: every git repo directly under kode_dir
//! kode_dir = "~/Kode"           # default: ~/Kode
//! git_days = 120                # how far back commits are read; default: 120
//! dotfiles = "~/Kode/DotFiles"  # whose harness commits version each session, and which the pre-tool hook guards; default: ~/Kode/DotFiles
//! ```
//!
//! Its `[prune]` table says how long the daemon's daily prune leaves working state alone:
//!
//! ```toml
//! [prune]
//! keep_days = 30   # days nothing in a folder may change before it goes; default and least: 30
//! ```

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use factory_adapters::reviewer::{AgyAuth, AgyModels};
use factory_core::agy::{self, Listed};
use factory_core::hook::{Template, Templates};
use factory_core::quota::WhenBusy;
use factory_core::steward::Policy;
use factory_core::tier::Tier;
use serde::Deserialize;

use crate::output::Failure;
use crate::paths::Paths;
use crate::protocol::CodexParams;

const DEFAULT_TIMEOUT_S: u64 = 1800;
const DEFAULT_CONCURRENCY: u32 = 2;
const DEFAULT_POLL: Duration = Duration::from_secs(30);
/// How often the daemon asks `origin` after a pending branch, unless `[lead] settle_every` says.
pub const DEFAULT_SETTLE_EVERY: Duration = Duration::from_secs(600);
/// Today's ctx-monitor.sh threshold; Claude Code's own auto-compact near 380k is the backstop.
const DEFAULT_ASK: u64 = 300_000;
const DEFAULT_GRACE: Duration = Duration::from_secs(120);
/// How long a review waits on a busy agy pool that queues before it steps over to a later one.
const DEFAULT_STEP_OVER: Duration = Duration::from_secs(180);
/// Below the spec's target for the largest subagent context, 250k.
const DEFAULT_SUBAGENT: u64 = 200_000;

/// The CLI a backend runs on, which picks its adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Cli {
    Agy,
    Codex,
    Claude,
}

/// One review backend, as configured.
#[derive(Clone, Debug)]
pub struct Backend {
    /// Its quota's name; two entries on one CLI (with models of separate quotas) differ here.
    pub name: String,
    pub cli: Cli,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub timeout: Duration,
    pub concurrency: u32,
    /// What a review does when it is busy; unset, the chain decides: the next pool, or a wait
    /// on the chain's last.
    pub when_busy: Option<WhenBusy>,
    /// How agy signs in; the other CLIs take none.
    pub auth: AgyAuth,
    /// The share of agy's five-hour bucket kept for hard reviews.
    pub reserve: Option<f64>,
}

/// One step of a tier's chain: the backend it runs on, by its index, and the model and effort
/// it runs, else the backend's own.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub backend: usize,
    pub model: Option<String>,
    pub effort: Option<String>,
}

/// The review backends and each tier's chain over them.
#[derive(Clone, Debug)]
pub struct ReviewSetup {
    pub backends: Vec<Backend>,
    pub hard: Vec<Step>,
    pub spec: Vec<Step>,
    pub standard: Vec<Step>,
    pub trivial: Vec<Step>,
    /// The reviewer skill the prompt carries, as configured.
    pub skill: Option<PathBuf>,
    /// `[agy] hold_at_percent`: the share of either bucket of agy's model group from which its
    /// backends hold off, until that bucket resets.
    pub agy_hold_at: f64,
    /// `[review] step_over`: how long a review waits on a busy agy pool that queues before a
    /// later pool of its chain with room takes it.
    pub step_over: Duration,
}

impl ReviewSetup {
    pub fn chain(&self, tier: Tier) -> &[Step] {
        match tier {
            Tier::Hard => &self.hard,
            Tier::Standard => &self.standard,
            Tier::Trivial => &self.trivial,
            Tier::Spec => &self.spec,
        }
    }
}

#[derive(Deserialize, Default)]
struct ConfigFile {
    #[serde(default)]
    review: Review,
    #[serde(default)]
    lead: LeadSection,
    #[serde(default)]
    ci: CiSection,
    #[serde(default)]
    monitor: MonitorSection,
    #[serde(default)]
    notify: NotifySection,
    #[serde(default)]
    claude: ClaudeSection,
    #[serde(default)]
    codex: CodexSection,
    #[serde(default)]
    agy: AgySection,
    #[serde(default)]
    stats: StatsSection,
    #[serde(default)]
    prune: PruneSection,
}

/// `[prune]`: how long the daemon's prune leaves working state alone.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct PruneSection {
    keep_days: Option<u32>,
}

/// How many days nothing in a folder of working state may change before the prune removes it:
/// `[prune] keep_days`, 30 by default. It can keep things longer, never shorter: a smaller value
/// counts as 30.
pub fn prune_keep_days(paths: &Paths) -> Result<u32, Failure> {
    let (_, file) = load_config(paths)?;
    let least = factory_core::prune::KEEP_DAYS;
    Ok(file.prune.keep_days.map_or(least, |days| days.max(least)))
}

/// `[stats]`: where a stats pass looks, factory-stats' `config.json` moved into the factory's.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct StatsSection {
    #[serde(default)]
    repos: Vec<String>,
    kode_dir: Option<String>,
    git_days: Option<u32>,
    dotfiles: Option<String>,
}

/// Where a stats pass reads repos and the harness versions from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatsSources {
    /// `[stats] repos`: the repos whose commits and CI a pass reads; none to read every git
    /// repo directly under `kode_dir`.
    pub repos: Vec<PathBuf>,
    /// `[stats] kode_dir`, `~/Kode` by default.
    pub kode_dir: PathBuf,
    /// `[stats] git_days`: how far back a pass reads commits, 120 days by default.
    pub git_days: u32,
    /// `[stats] dotfiles`: the DotFiles checkout whose harness commits version each session,
    /// `~/Kode/DotFiles` by default.
    pub dotfiles: PathBuf,
}

/// The `[stats]` section, its defaults filled in.
pub fn stats_sources(paths: &Paths) -> Result<StatsSources, Failure> {
    let (_, file) = load_config(paths)?;
    let stats = file.stats;
    Ok(StatsSources {
        repos: stats.repos.iter().map(|r| expand_home(r)).collect(),
        kode_dir: expand_home(stats.kode_dir.as_deref().unwrap_or("~/Kode")),
        git_days: stats.git_days.unwrap_or(120),
        dotfiles: expand_home(stats.dotfiles.as_deref().unwrap_or(DEFAULT_DOTFILES)),
    })
}

/// The harness checkout `[stats] dotfiles` names when it names none.
const DEFAULT_DOTFILES: &str = "~/Kode/DotFiles";

/// The file as the harness guard reads it: `[stats] dotfiles` alone.
#[derive(Deserialize, Default)]
struct HarnessConfigFile {
    #[serde(default)]
    stats: HarnessStats,
}

#[derive(Deserialize, Default)]
struct HarnessStats {
    dotfiles: Option<String>,
}

/// The harness checkout the pre-tool hook guards, `[stats] dotfiles` in the config file in
/// `config_dir`; the default without it, or when the file can't be read. A config with a typo in
/// it still guards the default checkout and every root under the home directory, and stops no
/// write outside them.
pub fn harness_checkout(config_dir: &Path) -> PathBuf {
    let text = read(&config_dir.join("config.toml")).unwrap_or_default();
    let named = toml::from_str::<HarnessConfigFile>(&text)
        .ok()
        .and_then(|file| file.stats.dotfiles);
    expand_home(named.as_deref().unwrap_or(DEFAULT_DOTFILES))
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct AgySection {
    hold_at_percent: Option<f64>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct CodexSection {
    hold_at_percent: Option<f64>,
    timeout_seconds: Option<u64>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct ClaudeSection {
    hold_at_percent: Option<f64>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct NotifySection {
    #[serde(default)]
    enabled: bool,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct MonitorSection {
    ask: Option<u64>,
    grace: Option<String>,
    subagent: Option<SubagentAt>,
}

/// `[monitor] subagent`: a context size in tokens, or `"off"` (or `false`) for no subagent
/// messages at all.
#[derive(Clone, Copy)]
enum SubagentAt {
    Off,
    At(u64),
}

impl<'de> Deserialize<'de> for SubagentAt {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        const EXPECTED: &str = "monitor.subagent: a context size in tokens, \"off\" or false";
        impl serde::de::Visitor<'_> for Visitor {
            type Value = SubagentAt;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str(EXPECTED)
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<SubagentAt, E> {
                Ok(SubagentAt::At(v))
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<SubagentAt, E> {
                u64::try_from(v)
                    .map(SubagentAt::At)
                    .map_err(|_| E::custom(EXPECTED))
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<SubagentAt, E> {
                match v {
                    "off" => Ok(SubagentAt::Off),
                    _ => Err(E::custom(EXPECTED)),
                }
            }
            fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<SubagentAt, E> {
                if v {
                    Err(E::custom(EXPECTED))
                } else {
                    Ok(SubagentAt::Off)
                }
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct CiSection {
    poll: Option<String>,
    #[serde(default)]
    repos: Vec<String>,
    expected: Option<u32>,
    /// The name prefixes of the self-hosted runners on the VPS; the cockpit feed counts every
    /// other self-hosted runner as the PC's.
    #[serde(default)]
    vps_runners: Vec<String>,
    /// The kvm runners' host floor, which room no longer keeps (#226): a kvm job counts once, in
    /// the CI booking. Still read, and ignored, so a config that names it keeps working.
    #[serde(default, rename = "kvm_floor_mb")]
    _kvm_floor_mb: Option<serde::de::IgnoredAny>,
}

/// The repos whose CI the daemon watches, and the runners the owner expects across them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CiWatch {
    pub repos: Vec<String>,
    pub expected: u32,
}

/// The repos to watch: those of `~/Kode`'s checkouts ([`crate::fleet::kode_repos`]) that `[ci]
/// repos` doesn't name, in any case.
pub fn ci_watch(paths: &Paths) -> Result<CiWatch, Failure> {
    let (path, file) = load_config(paths)?;
    let mut excluded: Vec<String> = Vec::new();
    for repo in file.ci.repos {
        if !factory_core::fleet::is_repo(&repo) {
            return Err(Failure::precondition(format!(
                "{}: ci.repos: {repo:?} is not owner/name; fix the config",
                path.display()
            )));
        }
        excluded.push(repo);
    }
    let repos = crate::fleet::kode_repos(&factory_adapters::git::Git, &paths.kode)
        .into_iter()
        .filter(|repo| !excluded.iter().any(|e| e.eq_ignore_ascii_case(repo)))
        .collect();
    Ok(CiWatch {
        repos,
        expected: file.ci.expected.unwrap_or(0),
    })
}

/// The file as the hooks read it: `[hook]` alone, so a mistake in `[review]` cannot stop a
/// hook and a mistake in `[hook]` cannot stop a review.
#[derive(Deserialize, Default)]
struct HookConfigFile {
    #[serde(default)]
    hook: HookFile,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct HookFile {
    #[serde(default)]
    private_addresses: Vec<String>,
    #[serde(default)]
    report: ReportFile,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct ReportFile {
    max_lines: Option<usize>,
    max_chars: Option<usize>,
    #[serde(default)]
    agent: BTreeMap<String, TemplateFile>,
}

#[derive(Clone, Copy, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct TemplateFile {
    max_lines: Option<usize>,
    max_chars: Option<usize>,
}

impl From<TemplateFile> for Template {
    fn from(file: TemplateFile) -> Template {
        Template {
            max_lines: file.max_lines,
            max_chars: file.max_chars,
        }
    }
}

/// What the hooks read from the config.
#[derive(Debug, Default)]
pub struct HookSettings {
    /// Addresses a commit or push must not add.
    pub private_addresses: Vec<String>,
    pub templates: Templates,
}

/// The hooks' settings from the config file in `config_dir`; defaults without the file.
pub fn hook_settings(config_dir: &Path) -> Result<HookSettings, Failure> {
    let path = config_dir.join("config.toml");
    let text = read(&path)?;
    // The message is left out of the failure: toml quotes the value it choked on, and the value
    // may be the private address the hook is there to keep out of the output.
    let hook = toml::from_str::<HookConfigFile>(&text)
        .map_err(|e| {
            bad(
                &path,
                &text,
                "a value is not what [hook] takes (see the docs in config.rs)",
                &e,
            )
        })?
        .hook;
    Ok(HookSettings {
        private_addresses: hook.private_addresses,
        templates: Templates {
            default: Template {
                max_lines: hook.report.max_lines,
                max_chars: hook.report.max_chars,
            },
            agents: hook
                .report
                .agent
                .into_iter()
                .map(|(agent, template)| (agent, template.into()))
                .collect(),
        },
    })
}

/// The file as the push hint reads it: `[guard]` alone.
#[derive(Deserialize, Default)]
struct GuardConfigFile {
    #[serde(default)]
    guard: GuardFile,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct GuardFile {
    push_timeout_ms: Option<u64>,
}

/// The time a `git push` is given, `[guard] push_timeout_ms` in the config file in
/// `config_dir`; the default without it, or when the file or table can't be read or the value
/// is 0.
pub fn push_timeout_ms(config_dir: &Path) -> u64 {
    let text = read(&config_dir.join("config.toml")).unwrap_or_default();
    toml::from_str::<GuardConfigFile>(&text)
        .ok()
        .and_then(|file| file.guard.push_timeout_ms)
        .filter(|&ms| ms > 0)
        .unwrap_or(factory_core::hook::DEFAULT_PUSH_TIMEOUT_MS)
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct LeadSection {
    model: Option<String>,
    effort: Option<String>,
    disable_plugins: Option<Vec<String>>,
    retry_pause: Option<u64>,
    close_merged: Option<bool>,
    settle_every: Option<String>,
    setup: Option<BTreeMap<String, String>>,
}

/// How a lead's Claude is started, as configured.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeadSetup {
    pub model: String,
    pub effort: String,
    /// Plugins (`name@marketplace`) the lead starts with turned off: the ones the factory never
    /// uses, whose skills would otherwise ride along on every request.
    pub disable_plugins: Vec<String>,
    /// How long to wait between tries to get the lead's prompt submitted.
    pub retry_pause: Duration,
    /// `[lead.setup]`: the command that readies a new worktree, by repo name; an empty one
    /// turns setup off. A repo it doesn't name gets `bun install` when it has a `bun.lock`.
    pub setup: BTreeMap<String, String>,
}

const DEFAULT_LEAD_MODEL: &str = "opus";
const DEFAULT_LEAD_EFFORT: &str = "medium";
const DEFAULT_RETRY_PAUSE_S: u64 = 2;
/// The most a pause may be: a spawn tries the prompt up to five times, and the CLI waits for
/// all of them, so a longer pause only keeps a lead that needs one enter from its work.
const MAX_RETRY_PAUSE_S: u64 = 30;
/// The plugins the 2026-11-23 retro measured at about 6.3k tokens of skill listings per request.
const DEFAULT_DISABLED_PLUGINS: [&str; 2] =
    ["expo@claude-plugins-official", "cloudflare@cloudflare"];

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Review {
    #[serde(default)]
    backend: Vec<Entry>,
    #[serde(default)]
    chains: Chains,
    skill: Option<String>,
    step_over: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Chains {
    hard: Option<Vec<String>>,
    spec: Option<Vec<String>>,
    standard: Option<Vec<String>>,
    trivial: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    cli: Cli,
    name: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    timeout: Option<u64>,
    concurrency: Option<u32>,
    when_busy: Option<Busy>,
    auth: Option<AgyAuth>,
    reserve: Option<f64>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Busy {
    Queue,
    Next,
}

/// How often a wait on CI polls GitHub when it can't listen for events.
pub fn ci_poll(paths: &Paths) -> Result<Duration, Failure> {
    let (path, file) = load_config(paths)?;
    let Some(poll) = file.ci.poll else {
        return Ok(DEFAULT_POLL);
    };
    match factory_core::duration::parse(&poll) {
        Ok(poll) if !poll.is_zero() => Ok(poll),
        Ok(_) => Err(Failure::precondition(format!(
            "{}: ci.poll is 0s; give it 1s or more",
            path.display()
        ))),
        Err(e) => Err(Failure::precondition(format!(
            "{}: ci.poll: {e}; fix the config",
            path.display()
        ))),
    }
}

/// Whether event delivery is switched on, and the file that says so: off without the file.
pub fn notify_enabled(paths: &Paths) -> Result<(bool, PathBuf), Failure> {
    let (path, file) = load_config(paths)?;
    Ok((file.notify.enabled, path))
}

/// The refusal of a `--notify` wait while event delivery is off. Only the owner switches it on.
pub fn notify_off(config: &Path) -> Failure {
    Failure::precondition(format!(
        "--notify is off: event delivery into sessions stays off until the owner sets \
         [notify] enabled = true in {}; wait without --notify",
        config.display()
    ))
}

/// The context steward's thresholds.
pub fn monitor_policy(paths: &Paths) -> Result<Policy, Failure> {
    let (path, file) = load_config(paths)?;
    let monitor = file.monitor;
    let grace = match monitor.grace {
        None => DEFAULT_GRACE,
        Some(grace) => factory_core::duration::parse(&grace).map_err(|e| {
            Failure::precondition(format!(
                "{}: monitor.grace: {e}; fix the config",
                path.display()
            ))
        })?,
    };
    Ok(Policy {
        ask_at: monitor.ask.unwrap_or(DEFAULT_ASK),
        grace,
        subagent_at: match monitor.subagent {
            None => Some(DEFAULT_SUBAGENT),
            Some(SubagentAt::At(at)) => Some(at),
            Some(SubagentAt::Off) => None,
        },
    })
}

/// The config file's path and contents; an absent file is an empty config.
fn load_config(paths: &Paths) -> Result<(PathBuf, ConfigFile), Failure> {
    let path = paths.config_file();
    let file = load(&path)?;
    Ok((path, file))
}

/// The share of the Claude plan's 5-hour window, in percent, past which a lead holds new
/// dispatches: `[claude] hold_at_percent`, more than 0 and at most 100.
pub fn claude_hold_at(paths: &Paths) -> Result<f64, Failure> {
    let (path, file) = load_config(paths)?;
    hold_at(
        &path,
        "claude",
        file.claude.hold_at_percent,
        factory_core::claude::HOLD_AT_PERCENT,
    )
}

/// The config's mark for holding a quota group of agy's: `[agy] hold_at_percent`.
/// `[ci] vps_runners`: the name prefixes of the self-hosted runners on the VPS.
pub fn vps_runners(paths: &Paths) -> Result<Vec<String>, Failure> {
    let (_, file) = load_config(paths)?;
    Ok(file.ci.vps_runners)
}

pub fn agy_hold_at(paths: &Paths) -> Result<f64, Failure> {
    let (path, file) = load_config(paths)?;
    hold_at(
        &path,
        "agy",
        file.agy.hold_at_percent,
        factory_core::quota::AGY_HOLD_AT_PERCENT,
    )
}

/// A harness's `[<table>] hold_at_percent`, more than 0 and at most 100, or `default` unset.
fn hold_at(path: &Path, table: &str, given: Option<f64>, default: f64) -> Result<f64, Failure> {
    match given {
        None => Ok(default),
        Some(at) if at > 0.0 && at <= 100.0 => Ok(at),
        Some(at) => Err(Failure::precondition(format!(
            "{}: [{table}] hold_at_percent is {at}; give it more than 0 and at most 100",
            path.display()
        ))),
    }
}

/// The longest `[codex] timeout_seconds` may be: the spec's bound on one app-server session,
/// 20 s, after which it is killed, whatever waits on it.
const MAX_CODEX_TIMEOUT_SECS: u64 = 20;

/// What `[codex]` says: `hold_at_percent` (more than 0 and at most 100, default 90), the share of
/// either window from which reviews hold off Codex, and `timeout_seconds` (at least 1, default
/// 20, at most 20), how long its app-server may take before it is killed.
pub fn codex_params(paths: &Paths) -> Result<CodexParams, Failure> {
    let (path, file) = load_config(paths)?;
    let defaults = CodexParams::default();
    let hold_at = hold_at(&path, "codex", file.codex.hold_at_percent, defaults.hold_at)?;
    let timeout_secs = match file.codex.timeout_seconds {
        None => defaults.timeout_secs,
        Some(secs) if (1..=MAX_CODEX_TIMEOUT_SECS).contains(&secs) => secs,
        Some(secs) => {
            return Err(Failure::precondition(format!(
                "{}: [codex] timeout_seconds is {secs}; give it from 1 to {MAX_CODEX_TIMEOUT_SECS}",
                path.display()
            )));
        }
    };
    Ok(CodexParams {
        hold_at,
        timeout_secs,
    })
}

/// The review backends, each tier's chain over them, and the reviewer skill, as the config
/// file says, without asking agy which models it lists: what `factory status` shows.
pub fn review_setup(paths: &Paths) -> Result<ReviewSetup, Failure> {
    setup(paths, None)
}

/// The review backends and chains a review runs, checked against the models agy lists
/// (`agy models`, asked once per sign-in a pool uses): a model the config
/// names for agy that agy doesn't list is refused here, before any review runs (#174). The
/// default chains leave out the agy models agy doesn't list, and the trivial chain leads with
/// the light Gemini model agy lists ([`factory_core::agy::light`]). Where agy gives no listing,
/// nothing is checked and the trivial chain starts at its next step.
pub fn review_setup_checked(paths: &Paths, agy: &dyn AgyModels) -> Result<ReviewSetup, Failure> {
    setup(paths, Some(agy))
}

fn setup(paths: &Paths, agy: Option<&dyn AgyModels>) -> Result<ReviewSetup, Failure> {
    let (path, file) = load_config(paths)?;
    let refuse = |what: String| Failure::precondition(format!("{}: {what}", path.display()));
    let agy_hold_at = hold_at(
        &path,
        "agy",
        file.agy.hold_at_percent,
        factory_core::quota::AGY_HOLD_AT_PERCENT,
    )?;
    let review = file.review;
    let step_over = match review.step_over.as_deref() {
        None => DEFAULT_STEP_OVER,
        Some(step_over) => factory_core::duration::parse(step_over)
            .map_err(|e| refuse(format!("review.step_over: {e}; fix the config")))?,
    };
    let configured = !review.backend.is_empty();
    let backends = if configured {
        let mut names = HashSet::new();
        review
            .backend
            .into_iter()
            .map(|entry| {
                let (auth, reserve) = (entry.auth.is_some(), entry.reserve);
                let backend = backend(entry);
                if auth && backend.cli != Cli::Agy {
                    return Err(refuse(format!(
                        "backend {} sets auth, which only agy takes; remove it",
                        backend.name
                    )));
                }
                match reserve {
                    Some(_) if backend.cli != Cli::Agy => {
                        return Err(refuse(format!(
                            "backend {} sets reserve, which only agy takes; remove it",
                            backend.name
                        )));
                    }
                    Some(reserve) if !(0.0..1.0).contains(&reserve) => {
                        return Err(refuse(format!(
                            "backend {} has reserve {reserve}; give a share from 0 to below 1",
                            backend.name
                        )));
                    }
                    _ => {}
                }
                if backend.concurrency == 0 {
                    return Err(refuse(format!(
                        "backend {} has concurrency 0; give it 1 or more",
                        backend.name
                    )));
                }
                if !names.insert(backend.name.clone()) {
                    return Err(refuse(format!(
                        "two backends are named {}; give each its own name",
                        backend.name
                    )));
                }
                Ok(backend)
            })
            .collect::<Result<Vec<_>, _>>()?
    } else {
        default_backends()
    };
    for backend in &backends {
        if backend.name == AGY_CLAUDE {
            return Err(refuse(format!("backend {AGY_CLAUDE_GONE}")));
        }
        if let (Cli::Agy, Some(model)) = (backend.cli, &backend.model)
            && !agy::gemini(model)
        {
            return Err(refuse(format!(
                "backend {}: {}",
                backend.name,
                not_gemini(model)
            )));
        }
    }
    let mut listing = agy.map(Listing::new);
    for backend in &backends {
        let (Cli::Agy, Some(model)) = (backend.cli, &backend.model) else {
            continue;
        };
        if unlisted(&mut listing, backend.auth, model) {
            return Err(refuse(format!(
                "backend {}: agy lists no model {model:?}; {NAME_A_LISTED}",
                backend.name
            )));
        }
    }
    let mut chain = |tier: Tier, given: Option<Vec<String>>| -> Result<Vec<Step>, Failure> {
        let Some(given) = given else {
            return Ok(if configured {
                (0..backends.len())
                    .map(|backend| Step {
                        backend,
                        model: None,
                        effort: None,
                    })
                    .collect()
            } else {
                default_chain(tier, &backends, &mut listing)
            });
        };
        if given.is_empty() {
            return Err(refuse(format!(
                "review.chains.{tier} is empty; name at least one \"pool:model:effort\""
            )));
        }
        given
            .iter()
            .map(|step| {
                if step.split(':').next() == Some(AGY_CLAUDE) {
                    return Err(refuse(format!("review.chains.{tier}: {AGY_CLAUDE_GONE}")));
                }
                let step = parse_step(step, &backends).map_err(|why| {
                    refuse(format!("review.chains.{tier}: {why}; fix the config"))
                })?;
                match &step.model {
                    Some(model)
                        if backends[step.backend].cli == Cli::Agy && !agy::gemini(model) =>
                    {
                        Err(refuse(format!(
                            "review.chains.{tier}: {}",
                            not_gemini(model)
                        )))
                    }
                    Some(model)
                        if backends[step.backend].cli == Cli::Agy
                            && unlisted(&mut listing, backends[step.backend].auth, model) =>
                    {
                        Err(refuse(format!(
                            "review.chains.{tier}: agy lists no model {model:?}; {NAME_A_LISTED}"
                        )))
                    }
                    _ => Ok(step),
                }
            })
            .collect()
    };
    let chains = review.chains;
    Ok(ReviewSetup {
        hard: chain(Tier::Hard, chains.hard.clone())?,
        // A config that sets `hard` and not `spec` keeps its spec reviews on that chain, as before
        // the tier existed.
        spec: chain(Tier::Spec, chains.spec.or_else(|| chains.hard.clone()))?,
        standard: chain(Tier::Standard, chains.standard)?,
        trivial: chain(Tier::Trivial, chains.trivial)?,
        skill: review.skill.map(|skill| expand_home(&skill)),
        backends,
        agy_hold_at,
        step_over,
    })
}

/// The review backends, the pools the chains run on.
pub fn review_backends(paths: &Paths) -> Result<Vec<Backend>, Failure> {
    review_setup(paths).map(|setup| setup.backends)
}

/// A chain's step, `pool:model:effort`, with the model and effort optional. `agy-argon`, when no
/// pool has that name, is `agy-gemini`'s.
fn parse_step(step: &str, backends: &[Backend]) -> Result<Step, String> {
    let mut parts = step.splitn(3, ':');
    let pool = parts.next().unwrap_or_default();
    let given = |part: Option<&str>| part.filter(|part| !part.is_empty()).map(str::to_owned);
    let (model, effort) = (given(parts.next()), given(parts.next()));
    let named = |pool: &str| backends.iter().position(|backend| backend.name == pool);
    let backend = named(pool)
        .or_else(|| (pool == FOLDED.0).then(|| named(FOLDED.1)).flatten())
        .ok_or_else(|| format!("{step:?} names no backend {pool:?}"))?;
    Ok(Step {
        backend,
        model,
        effort,
    })
}

/// A path the config names, with a leading `~/` as the home directory.
fn expand_home(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME").map_or_else(
            || PathBuf::from(path),
            |home| PathBuf::from(home).join(rest),
        ),
        None => PathBuf::from(path),
    }
}

/// Reads the config file at `path`; an absent file is an empty config.
fn load(path: &Path) -> Result<ConfigFile, Failure> {
    let text = read(path)?;
    toml::from_str(&text).map_err(|e| bad(path, &text, e.message().trim(), &e))
}

/// The text of the config file at `path`; an absent file is empty.
fn read(path: &Path) -> Result<String, Failure> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            return Err(Failure::precondition(format!(
                "cannot read {}: {e}; check its permissions",
                path.display()
            )));
        }
    };
    Ok(text)
}

/// Whether the daemon closes a finished lead whose branch is merged: `[lead] close_merged`, on
/// unless it says otherwise.
pub fn close_merged(paths: &Paths) -> Result<bool, Failure> {
    let (_, file) = load_config(paths)?;
    Ok(file.lead.close_merged.unwrap_or(true))
}

/// How often the daemon asks `origin` again after the branches `lead-end`s left pending:
/// `[lead] settle_every`, [`DEFAULT_SETTLE_EVERY`] when it says nothing.
pub fn settle_every(paths: &Paths) -> Result<Duration, Failure> {
    let (path, file) = load_config(paths)?;
    let Some(every) = file.lead.settle_every else {
        return Ok(DEFAULT_SETTLE_EVERY);
    };
    match factory_core::duration::parse(&every) {
        Ok(every) if !every.is_zero() => Ok(every),
        Ok(_) => Err(Failure::precondition(format!(
            "{}: lead.settle_every is 0s; give it 1s or more",
            path.display()
        ))),
        Err(e) => Err(Failure::precondition(format!(
            "{}: lead.settle_every: {e}; fix the config",
            path.display()
        ))),
    }
}

/// How `factory lead spawn` starts Claude.
pub fn lead_setup(paths: &Paths) -> Result<LeadSetup, Failure> {
    let (path, file) = load_config(paths)?;
    let lead = file.lead;
    let pause = lead.retry_pause.unwrap_or(DEFAULT_RETRY_PAUSE_S);
    if pause > MAX_RETRY_PAUSE_S {
        return Err(Failure::usage(format!(
            "{}: [lead] retry_pause is {pause}s, more than the {MAX_RETRY_PAUSE_S}s a stalled \
             prompt is worth; lower it",
            path.display()
        )));
    }
    Ok(LeadSetup {
        model: lead.model.unwrap_or_else(|| DEFAULT_LEAD_MODEL.to_owned()),
        effort: lead
            .effort
            .unwrap_or_else(|| DEFAULT_LEAD_EFFORT.to_owned()),
        disable_plugins: lead.disable_plugins.unwrap_or_else(|| {
            DEFAULT_DISABLED_PLUGINS
                .iter()
                .map(|plugin| (*plugin).to_owned())
                .collect()
        }),
        retry_pause: Duration::from_secs(pause),
        setup: lead.setup.unwrap_or_default(),
    })
}

fn backend(entry: Entry) -> Backend {
    Backend {
        name: entry.name.unwrap_or_else(|| cli_name(entry.cli).to_owned()),
        cli: entry.cli,
        model: entry.model,
        effort: entry.effort,
        timeout: Duration::from_secs(entry.timeout.unwrap_or(DEFAULT_TIMEOUT_S)),
        concurrency: entry.concurrency.unwrap_or(DEFAULT_CONCURRENCY),
        when_busy: entry.when_busy.map(|busy| match busy {
            Busy::Next => WhenBusy::Next,
            Busy::Queue => WhenBusy::Queue,
        }),
        auth: entry.auth.unwrap_or_default(),
        reserve: entry.reserve,
    }
}

/// The pool agy's Claude and GPT models had, before agy ran Gemini only (ADR 0007). A config
/// that still names it is refused.
const AGY_CLAUDE: &str = "agy-claude";
/// What a config naming [`AGY_CLAUDE`] is told.
const AGY_CLAUDE_GONE: &str =
    "agy-claude is gone: agy runs Gemini only (ADR 0007); use agy-gemini, codex or claude";

/// What a config naming `model`, not a Gemini one, for agy is told.
fn not_gemini(model: &str) -> String {
    format!(
        "{model:?} is not Gemini, and agy runs Gemini only (ADR 0007); name a gemini-* model, or run it on codex or claude"
    )
}

/// review.sh's pools: agy's Gemini group, Codex and Claude, two slots each.
fn default_backends() -> Vec<Backend> {
    let pool = |name: &str, cli, reserve| Backend {
        reserve,
        ..backend(Entry {
            cli,
            name: Some(name.to_owned()),
            model: None,
            effort: None,
            timeout: None,
            concurrency: None,
            when_busy: None,
            auth: None,
            reserve: None,
        })
    };
    vec![
        pool("agy-gemini", Cli::Agy, Some(DEFAULT_GEMINI_RESERVE)),
        pool("codex", Cli::Codex, None),
        pool("claude", Cli::Claude, None),
    ]
}

/// The share of Gemini's five-hour bucket kept for hard reviews, whichever Gemini model spends
/// it: Argon draws on the same group as Neon and Flash.
const DEFAULT_GEMINI_RESERVE: f64 = 0.2;

/// The pool an old config's `agy-argon` names when it configures no pool of that name: Argon
/// shares the Gemini group's quota (spec #47).
const FOLDED: (&str, &str) = ("agy-argon", "agy-gemini");

/// review.sh's chains, over [`default_backends`]. Argon left them (owner, 2026-11-24): it
/// shares the Gemini quota, and the replays' known findings went to the models kept. Config can
/// still name it.
///
/// A spec's own review keeps what hard was: Gemini Neon leads.
const DEFAULT_SPEC: [&str; 3] = [
    "agy-gemini:gemini-4-neon-high:high",
    "codex:gpt-6.2-sol:high",
    "claude:opus:high",
];
/// Every tier walks agy's Gemini, then Codex, then local Claude, each at the tier's effort
/// (spec #215, ADR 0007): Gemini reviews first, and each vendor through its own harness.
const DEFAULT_HARD: [&str; 3] = DEFAULT_SPEC;
/// Standard: as hard, at medium.
const DEFAULT_STANDARD: [&str; 3] = [
    "agy-gemini:gemini-4-neon-medium:medium",
    "codex:gpt-6.2-sol:medium",
    "claude:sonnet:medium",
];
/// Trivial leads with the light Gemini model agy lists ([`factory_core::agy::light`]), read
/// from agy and put before these: `gemini-3.8-flash-high` left agy's list (#174).
const DEFAULT_TRIVIAL: [&str; 3] = [
    "agy-gemini:gemini-4-neon-low:low",
    "codex:gpt-6.2-sol:low",
    "claude:sonnet:low",
];
/// The pool the light model runs on.
const LIGHT_POOL: &str = "agy-gemini";

fn default_chain(tier: Tier, backends: &[Backend], listing: &mut Option<Listing>) -> Vec<Step> {
    let steps: &[&str] = match tier {
        Tier::Hard => &DEFAULT_HARD,
        Tier::Spec => &DEFAULT_SPEC,
        Tier::Standard => &DEFAULT_STANDARD,
        Tier::Trivial => &DEFAULT_TRIVIAL,
    };
    let light = match tier {
        Tier::Trivial => backends
            .iter()
            .position(|backend| backend.name == LIGHT_POOL)
            .and_then(|backend| {
                let model = listing.as_mut()?.light(backends[backend].auth)?;
                let effort = agy::takes_effort(&model.id)
                    .then(|| level(&model.id))
                    .flatten();
                Some(Step {
                    backend,
                    model: Some(model.id),
                    effort,
                })
            }),
        _ => None,
    };
    // Every step names a default pool; the acceptance tests run each chain.
    let steps = steps
        .iter()
        .filter_map(|step| parse_step(step, backends).ok())
        .filter(|step| match (&step.model, backends[step.backend].cli) {
            (Some(model), Cli::Agy) => !unlisted(listing, backends[step.backend].auth, model),
            _ => true,
        });
    light.into_iter().chain(steps).collect()
}

/// The effort a model's ID names as its level, as `gemini-4-hydrogen-high` names `high`.
fn level(id: &str) -> Option<String> {
    agy::split_level(id).map(|(_, level)| level.to_owned())
}

/// What a refusal of a model agy doesn't list asks for.
const NAME_A_LISTED: &str = "name one `agy models` lists and fix the config";

/// agy's model listings for one config load, asked of agy once per way of signing in, as
/// each pool signs in: a subscription and an API key may list different models. Not kept
/// between loads, so a model that leaves agy's list leaves the chains at the next review.
struct Listing<'a> {
    agy: &'a dyn AgyModels,
    /// Each sign-in's listing, once asked; empty when agy gave none.
    asked: HashMap<AgyAuth, Vec<Listed>>,
}

impl<'a> Listing<'a> {
    fn new(agy: &'a dyn AgyModels) -> Listing<'a> {
        Listing {
            agy,
            asked: HashMap::new(),
        }
    }

    /// The models agy lists to `auth`; empty when it gives no listing.
    fn models(&mut self, auth: AgyAuth) -> &[Listed] {
        let agy = self.agy;
        self.asked.entry(auth).or_insert_with(|| {
            agy.list(auth)
                .map_or_else(|_| Vec::new(), |text| agy::listed(&text))
        })
    }

    /// Whether agy knows `model` for `auth`: none when agy gives no listing to tell by.
    fn knows(&mut self, auth: AgyAuth, model: &str) -> Option<bool> {
        let models = self.models(auth);
        (!models.is_empty()).then(|| agy::knows(models, model))
    }

    /// The light Gemini model agy lists to `auth`, if any.
    fn light(&mut self, auth: AgyAuth) -> Option<Listed> {
        agy::light(self.models(auth)).cloned()
    }
}

/// Whether agy's listing for `auth`, where there is one, lacks `model`.
fn unlisted(listing: &mut Option<Listing>, auth: AgyAuth, model: &str) -> bool {
    listing
        .as_mut()
        .is_some_and(|listing| listing.knows(auth, model) == Some(false))
}

pub fn cli_name(cli: Cli) -> &'static str {
    match cli {
        Cli::Agy => "agy",
        Cli::Codex => "codex",
        Cli::Claude => "claude",
    }
}

/// A config the file can't be read as: its path, line and toml's reason, in one line.
fn bad(path: &Path, text: &str, message: &str, e: &toml::de::Error) -> Failure {
    let line = e
        .span()
        .map(|span| text[..span.start.min(text.len())].lines().count().max(1));
    let at = line.map_or_else(String::new, |line| format!(" line {line}"));
    Failure::precondition(format!("{}{at}: {message}; fix the config", path.display()))
}
