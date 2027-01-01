//! Gantry's config file, `${XDG_CONFIG_HOME:-$HOME/.config}/gantry/config.toml`.
//!
//! Its `[[review.backend]]` entries are the review backends, each a pool of quota with its own
//! slots and cooldown (spec #1, "Reviewer router"), and `[review.chains]` names, per tier, the
//! pool, model and effort each step of that tier's chain runs (spec #1, story 31). A tier the
//! chains leave out tries the configured backends in their order, on their own model and
//! effort. Without backends, the pools and chains are review.sh's:
//!
//! - pools `agy-gemini` (with a 20% reserve; every Gemini model, Argon too, draws on agy's one
//!   Gemini group), `codex`, `agy-claude` (agy's Claude models, which draw on agy's other group)
//!   and `claude` (Claude Code), each with 2 slots, or as many for `agy-gemini` as
//!   `[agy] concurrency` says;
//! - every tier walks agy's Gemini, then Codex, then agy's Claude, then Claude Code, at the
//!   tier's effort (ADR 0007, ADR 0010);
//! - hard, and spec (reviews labelled `spec-*`): Gemini 4 Neon high, Codex high, Claude Opus high
//!   on agy, Claude Opus high;
//! - standard: Neon medium, Codex medium, Claude Sonnet medium on agy, Claude Sonnet medium;
//! - trivial: the light Gemini model `agy models` lists (Flash while listed, else Hydrogen, else
//!   the first Gemini family it lists, at high, else medium, else low), Neon low, Codex low, Claude Sonnet
//!   low on agy, Claude Sonnet low.
//!
//! A review checks the models the config names for agy against `agy models` when it loads the
//! config, and refuses one agy doesn't list before any review runs (#174). agy runs Gemini and
//! Claude, each on a quota of its own (ADR 0010): a config that names a GPT model for agy is
//! refused, listed or not, and so is one that gives one agy backend models of both.
//!
//! Argon is in no default chain's fixed steps (trivial's light model is whatever agy lists), but
//! a chain may name it (`agy-gemini:gemini-4-argon-high:high`).
//!
//! A review passes a busy pool for the next one in its chain with room, and waits for a slot when
//! every one is busy. Claude wrote the work, so a review takes a pool that runs Claude at once
//! only when every pool of another vendor before it is out of quota or its run failed. While one
//! is merely busy, the review waits for its slot: 10 minutes, then it takes the first pool
//! in its chain that runs Claude and has room, `agy-claude` before `claude` (#421, ADR 0010).
//!
//! Its `[ci]` table sets how often a wait on CI polls GitHub when it can't listen for events,
//! and which repos the daemon leaves out of the CI it watches for the status screen and the cockpit:
//! it watches the runner fleets, the jobs and main of every git checkout
//! directly in `~/Kode` with a remote on a `CPT-Dawn` repo on github.com, looked for again (with
//! this table) every minute, so a repo cloned meanwhile is watched without a restart.
//! With `[ci.slots]` set, a queued job sets memory aside only while a slot that serves every label
//! it asks for (beside `self-hosted`, `linux`, `x64` and `arm64`) is free, one job a slot and the
//! largest needs first; a running job always does, and holds the slot its runner's name fits. Name
//! every slot of this PC and none of the VPS's: a queued job that no slot here serves sets nothing
//! aside. Without the table, every queued self-hosted job does.
//! Its `[codex]` table's `enabled = false` (default true) turns Codex off: no pool or chain step runs
//! on it and nothing asks its plan. The table also sets `hold_at_percent` (default 90), the share of Codex's 5-hour or weekly
//! window from which reviews hold off Codex (with what the review will spend of it counted), and `timeout_seconds` (default 20, at most 20), how
//! long its `app-server` may take to give the windows. Its `[agy]` table sets `hold_at_percent`
//! (default 90), the share of either bucket of an agy model group from which reviews hold off
//! that group's pools. Its `concurrency` (default 2, at least 1) is how many reviews the built-in
//! `agy-gemini` pool runs at once, and changes nothing else of the default pools and chains. A
//! config that lists its own `[[review.backend]]`s sets it there, and `[agy] concurrency` is refused.
//!
//! ```toml
//! [ci]
//! poll = "30s"             # a duration: 90s, 9m, 2h
//! repos = ["owner/name"]   # on github.com, left unwatched; the rest are read once when found, then
//!                          # every 60s while something needs watching, else once an hour
//! expected = 7             # self-hosted runners the owner runs across the watched repos
//! vps_runners = ["ci-v"]   # name prefixes of the self-hosted runners on the VPS, whose jobs take nothing here
//!
//! [ci.slots]               # this PC's runner slots: each one's runner name prefix, and the labels it serves
//! "ci-1-" = ["kvm", "web", "small"]   # end the prefix where the slot's name ends: "ci-1" also fits ci-10
//! "ci-2-" = ["cpu", "small"]
//!
//! [[review.backend]]
//! cli = "codex"            # which adapter runs it: agy, codex or claude
//! name = "codex"           # its quota's name in the ledger and the daemon (default: cli)
//! model = "gpt-6.2-sol"    # default: the CLI's own
//! effort = "high"          # default: the CLI's own
//! timeout = 1800           # seconds before its process group is killed
//! concurrency = 2          # reviews it runs at once
//!
//! [[review.backend]]
//! cli = "agy"
//! model = "gemini-4-neon"  # default: the model chosen with agy's /model (the label kept
//!                          # under "model" in ~/.gemini/antigravity-cli/settings.json),
//!                          # else agy's default, Gemini 4 Neon; either way its quota is
//!                          # agy's one Gemini group in its /usage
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
//! No backend and no chain step may name the effort `max`, as its effort or at the end of its
//! model's name (the owner's rule): the review setup is refused with the line.
//!
//! The hooks (`gantry hook`, spec #1, "Hooks") read the `[hook]` table. The addresses a commit
//! or push must not add are no config, which is committed: they are in the data dir, in
//! `private-addresses` (see [`paths::private_addresses`]).
//!
//! ```toml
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
//! Its `[worktree.setup]` table names the command `gantry worktree setup` runs in a new
//! worktree, by repo name. A repo it doesn't name gets `bun install --frozen-lockfile` when it
//! has a `bun.lock`; an empty command turns setup off:
//!
//! ```toml
//! [worktree.setup]
//! Api = "cargo fetch"
//! Site = ""   # no setup
//! ```
//!
//! Its `[stats]` table says where a stats pass (`gantry stats collect`, and the daemon's own
//! hourly pass) reads commits, CI and the harness versions:
//!
//! ```toml
//! [stats]
//! repos = ["~/Kode/App"]        # default: every git repo directly under kode_dir
//! kode_dir = "~/Kode"           # default: ~/Kode
//! git_days = 120                # how far back commits are read; default: 120
//! dotfiles = "~/Kode/DotFiles"  # whose harness commits version each session, and which the pre-tool hook guards; default: ~/Kode/DotFiles
//!
//! [stats.renamed]               # a repo's old name and the name it has now: reviews logged under
//! OldApp = "App"                # the old one count as the repo's
//! ```
//!
//! Its `[plan.<harness>]` tables say what the report can't read of each plan (claude, codex, agy):
//!
//! ```toml
//! [plan.claude]
//! price = 10.0          # a month's price, which turns shares of the plan into money; default: none, and no money is shown
//! currency = "USD"      # default: USD
//! since = "2026-12-01"  # when the plan began, a UTC time or date; default: all readings count
//! ```
//!
//! Its `[prune]` table says how long the daemon's daily prune leaves working state alone:
//!
//! ```toml
//! [prune]
//! keep_days = 30   # days nothing in a folder may change before it goes; default and least: 30
//! big_file_days = 7   # days a big build, recording or screenshot, or a logcat, in notes or scratch may go unchanged; default: 7, least: 2
//! ```
//!
//! Each `[[trial]]` runs a challenger against the default on real tickets, one trial per role
//! and tier (spec #378). `gantry review` draws a ticket's reviewer from it, and finds the pool that
//! runs the setting's harness. A trial that is refused stops no review: `gantry doctor` names its line.
//!
//! ```toml
//! [[trial]]
//! role = "builder"                  # builder or reviewer
//! tier = "standard"                 # hard or standard; trivial and spec keep their setting
//! default = "claude:opus:medium"    # harness:model:effort, the effort low, medium, high or xhigh
//! challenger = "claude:opus:high"   # on the default's model, at most one effort step from it
//! lowest_percent = 20               # the least share of tickets either setting keeps, 5 to 50; default: 20
//! proof_percent = 95                # how certain a verdict has to be: 80 to 99.9, default 95; at hard 96 to 99.9, default 99
//! ```
//!
//! Its `[replay]` table names the case set a model no harness listed before is tried on, once, before
//! it touches real work (`gantry trial admit`, spec #378). Without it no model is replayed.
//!
//! ```toml
//! [replay]
//! cases = "~/private/cases.json"   # the finished tickets, as docs/stats.md lists their fields
//! repo = "~/Kode/App"              # a checkout that has their commits
//! ```
//!
//! Its `[doctor]` table says what `gantry doctor` holds the machine to:
//!
//! ```toml
//! [doctor]
//! state_gb = 15   # the state folder's size, in GB, from which it fails; default: 15
//! ```

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gantry_adapters::reviewer::AgyModels;
use gantry_core::agy::{self, Group, Listed};
use gantry_core::hook::{Template, Templates};
use gantry_core::screens::Screens;
use gantry_core::stats::plans::{Plan, PlanPrice};
use gantry_core::stats::prices::HARNESSES;
use gantry_core::tier::Tier;
use gantry_core::timestamp::Timestamp;
use gantry_core::trial::{LowestShare, Proof, Role, Setting, Trial, named_effort, names_max};
use serde::Deserialize;
use serde::de::IgnoredAny;
use toml::Spanned;

use crate::fleet::Checkouts;
use crate::output::Failure;
use crate::paths::{self, Paths, expand_home};
use crate::protocol::{BackendSlots, CodexParams};

const DEFAULT_TIMEOUT_S: u64 = 1800;
const DEFAULT_CONCURRENCY: u32 = 2;
const DEFAULT_POLL: Duration = Duration::from_secs(30);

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
    /// The share of agy's five-hour bucket kept for hard and spec reviews.
    pub reserve: Option<f64>,
    /// The agy quota every model it runs draws on; none off agy.
    pub group: Option<Group>,
}

impl Backend {
    /// Whether Claude's models review on it: Claude wrote the work, so such a review is
    /// same-vendor, whichever harness ran it (ADR 0010).
    pub fn same_vendor(&self) -> bool {
        self.cli == Cli::Claude || self.group == Some(Group::Claude)
    }

    /// The share of its five-hour bucket a review of `tier` must leave for hard and spec ones.
    pub fn reserve_for(&self, tier: Tier) -> Option<f64> {
        self.reserve
            .filter(|_| !matches!(tier, Tier::Hard | Tier::Spec))
    }

    /// What the daemon is told of it, whatever the review.
    pub fn slots(&self) -> BackendSlots {
        BackendSlots {
            cli: Some(cli_name(self.cli).to_owned()),
            name: self.name.clone(),
            group: self.group,
            reserve: None,
            concurrency: self.concurrency,
        }
    }

    /// Why it can't run `model`: agy runs none but Gemini and Claude, and each of its pools draws
    /// on the quota of one of them.
    fn refuses(&self, model: &str) -> Option<String> {
        if self.cli != Cli::Agy {
            return None;
        }
        let Some(group) = Group::of(model) else {
            return Some(format!(
                "{model:?} is neither Gemini nor Claude, and agy runs only those (ADR 0010); name a gemini-* or claude-* model, or run it on codex"
            ));
        };
        let own = self.group.unwrap_or(Group::Gemini);
        (group != own).then(|| {
            format!(
                "{model:?} draws on agy's {:?} quota, and backend {} on its {:?} one; give it an agy backend of its own",
                group.quota_name(),
                self.name,
                own.quota_name()
            )
        })
    }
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
    /// `[agy] hold_at_percent`: the share of either bucket of agy's model group from which its
    /// backends hold off, until that bucket resets.
    pub agy_hold_at: f64,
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

    /// The setting each step of `tier`'s chain runs; none for one that leaves its model or effort to
    /// the CLI.
    pub fn settings(&self, tier: Tier) -> Vec<Option<Setting>> {
        let setting = |step: &Step| {
            let backend = &self.backends[step.backend];
            let model = self.model(step)?;
            let effort = step.effort.clone().or_else(|| backend.effort.clone());
            let effort = effort.or_else(|| named_effort(model))?;
            Setting::parse(&format!("{}:{model}:{effort}", cli_name(backend.cli))).ok()
        };
        self.chain(tier).iter().map(setting).collect()
    }

    /// The one step `text`, `pool:model:effort` with none left out, names.
    pub fn named(&self, text: &str, agy: &dyn AgyModels) -> Result<Step, String> {
        let step = parse_step(text, &self.backends)?;
        if step.model.is_none() || step.effort.is_none() {
            return Err(format!("{text:?} is not \"pool:model:effort\""));
        }
        self.runnable(step, agy)
    }

    /// The step that runs a trial's `setting` in the chain of `tier`. Its pool is the one the
    /// chain runs that model on, else the chain's first on that harness, else any on it.
    pub fn step_of(
        &self,
        tier: Tier,
        setting: &Setting,
        agy: &dyn AgyModels,
    ) -> Result<Step, String> {
        let on_harness = |backend: usize| {
            let backend = &self.backends[backend];
            cli_name(backend.cli) == setting.harness && backend.refuses(&setting.model).is_none()
        };
        let steps = || self.chain(tier).iter().filter(|s| on_harness(s.backend));
        let backend = steps()
            .find(|step| self.model(step) == Some(&setting.model))
            .or_else(|| steps().next())
            .map(|step| step.backend)
            .or_else(|| (0..self.backends.len()).find(|&backend| on_harness(backend)))
            .ok_or_else(|| format!("no review backend runs {setting}"))?;
        let step = Step {
            backend,
            model: Some(setting.model.clone()),
            effort: Some(setting.effort.as_str().to_owned()),
        };
        self.runnable(step, agy)
    }

    /// The chain of `tier` with `first` before it, and not in it a second time.
    pub fn chain_from(&self, tier: Tier, first: Step) -> Vec<Step> {
        let ran = |step: &Step| {
            let effort = step.effort.as_ref();
            let effort = effort.or(self.backends[step.backend].effort.as_ref());
            (step.backend, self.model(step).cloned(), effort.cloned())
        };
        let rest = self
            .chain(tier)
            .iter()
            .filter(|step| ran(step) != ran(&first));
        let rest: Vec<Step> = rest.cloned().collect();
        [first].into_iter().chain(rest).collect()
    }

    /// The model `step` names, else its backend's.
    fn model<'a>(&'a self, step: &'a Step) -> Option<&'a String> {
        let own = self.backends[step.backend].model.as_ref();
        step.model.as_ref().or(own)
    }

    /// `step`, unless it asks agy for a model its pool doesn't run or that agy doesn't list.
    fn runnable(&self, step: Step, agy: &dyn AgyModels) -> Result<Step, String> {
        if let (Cli::Agy, Some(model)) = (self.backends[step.backend].cli, &step.model) {
            if let Some(why) = self.backends[step.backend].refuses(model) {
                return Err(why);
            }
            if unlisted(&mut Some(Listing::new(agy)), model) {
                return Err(format!(
                    "agy lists no model {model:?}; name one `agy models` lists"
                ));
            }
        }
        Ok(step)
    }
}

#[derive(Deserialize, Default)]
struct ConfigFile {
    #[serde(default)]
    review: Review,
    #[serde(default)]
    worktree: WorktreeSection,
    #[serde(default)]
    ci: CiSection,
    #[serde(default)]
    claude: ClaudeSection,
    #[serde(default)]
    codex: CodexSection,
    #[serde(default)]
    agy: AgySection,
    #[serde(default)]
    stats: StatsSection,
    #[serde(default)]
    plan: BTreeMap<String, PlanSection>,
    #[serde(default)]
    prune: PruneSection,
    #[serde(default)]
    doctor: DoctorSection,
}

/// `[doctor]`: what `gantry doctor` holds the machine to.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct DoctorSection {
    state_gb: Option<f64>,
}

/// `[prune]`: how long the daemon's prune leaves working state alone.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct PruneSection {
    keep_days: Option<u32>,
    big_file_days: Option<u32>,
}

/// How long the prune leaves working state alone, from `[prune]`. Either can keep things longer
/// than its least, never shorter: a smaller value counts as the least.
pub struct PruneDays {
    /// `keep_days`, 30 by default and at least: how long nothing in a folder may change before
    /// it goes.
    pub keep: u32,
    /// `big_file_days`, 7 by default, 2 at least: how long a big file may go unchanged.
    pub big_file: u32,
}

pub fn prune_days(paths: &Paths) -> Result<PruneDays, Failure> {
    use gantry_core::prune::{BIG_FILE_DAYS, KEEP_DAYS, LEAST_BIG_FILE_DAYS};
    let (_, file) = load_config(paths)?;
    Ok(PruneDays {
        keep: file.prune.keep_days.map_or(KEEP_DAYS, |d| d.max(KEEP_DAYS)),
        big_file: file
            .prune
            .big_file_days
            .map_or(BIG_FILE_DAYS, |d| d.max(LEAST_BIG_FILE_DAYS)),
    })
}

/// `[stats]`: where a stats pass looks, factory-stats' `config.json` moved into Gantry's.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct StatsSection {
    #[serde(default)]
    repos: Vec<String>,
    kode_dir: Option<String>,
    git_days: Option<u32>,
    dotfiles: Option<String>,
    #[serde(default)]
    renamed: BTreeMap<String, String>,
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
    /// `[stats.renamed]`: the name each renamed repo has now, by its old one.
    pub renamed: BTreeMap<String, String>,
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
        renamed: stats.renamed,
    })
}

/// `[plan.<harness>]`: the owner's plan on one harness.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanSection {
    price: Option<f64>,
    currency: Option<String>,
    since: Option<String>,
}

/// The `[plan.<harness>]` tables.
pub fn plans(paths: &Paths) -> Result<Vec<Plan>, Failure> {
    let (path, file) = load_config(paths)?;
    let bad = |what: String| Failure::precondition(format!("{}: {what}", path.display()));
    file.plan
        .into_iter()
        .map(|(harness, plan)| {
            if !HARNESSES.iter().any(|h| h.name == harness) {
                let known = HARNESSES.map(|h| h.name).join(", ");
                return Err(bad(format!("[plan.{harness}] names no harness: use {known}")));
            }
            if plan.price.is_some_and(|p| !(p.is_finite() && p > 0.0)) {
                return Err(bad(format!(
                    "[plan.{harness}] price must be more than 0; leave it out to show no money"
                )));
            }
            let since = plan
                .since
                .map(|text| {
                    Timestamp::parse(&text)
                        .or_else(|| Timestamp::parse(&format!("{text}T00:00:00Z")))
                        .ok_or_else(|| {
                            bad(format!(
                                "[plan.{harness}] since = {text:?} is no time: use one such as 2026-12-01 or 2026-12-01T09:30:00Z"
                            ))
                        })
                })
                .transpose()?;
            Ok(Plan {
                harness,
                since: since.map(Timestamp::unix_millis),
                price: plan.price.map(|amount| PlanPrice {
                    amount,
                    currency: plan.currency.unwrap_or_else(|| "USD".to_owned()),
                }),
            })
        })
        .collect()
}

/// The DotFiles folder of experiments and scorecards: `gantry-records`, or `harness`, its old
/// name, where that is the only one of the two there.
pub fn records_folder(dotfiles: &Path) -> &'static str {
    if !dotfiles.join("gantry-records").is_dir() && dotfiles.join("harness").is_dir() {
        "harness"
    } else {
        "gantry-records"
    }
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
    /// The slots of the built-in agy pool.
    concurrency: Option<u32>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct CodexSection {
    enabled: Option<bool>,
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
struct CiSection {
    poll: Option<String>,
    #[serde(default)]
    repos: Vec<String>,
    expected: Option<u32>,
    /// The name prefixes of the self-hosted runners on the VPS; the cockpit feed counts every
    /// other self-hosted runner as the PC's.
    #[serde(default)]
    vps_runners: Vec<String>,
    /// This PC's runner slots: the name prefix of each slot's runners, and the labels they serve.
    #[serde(default)]
    slots: BTreeMap<String, Vec<String>>,
}

/// The repos whose CI the daemon watches, and the runners the owner expects across them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CiWatch {
    pub repos: Vec<String>,
    pub expected: u32,
    /// [`vps_runners`].
    pub vps_runners: Vec<String>,
    /// [`gantry_core::fleet::Ci::slots`].
    pub slots: BTreeMap<String, Vec<String>>,
}

/// The repos to watch: those of [`watched_checkouts`], as `checkouts` finds them.
pub fn ci_watch(paths: &Paths, checkouts: &Checkouts) -> Result<CiWatch, Failure> {
    let (path, file) = load_config(paths)?;
    let repos = watched(paths, &path, &file, checkouts)?;
    Ok(CiWatch {
        repos: repos.into_iter().map(|(repo, _)| repo).collect(),
        expected: file.ci.expected.unwrap_or(0),
        vps_runners: file.ci.vps_runners,
        slots: file.ci.slots,
    })
}

/// The watched repos, each with its folder: `~/Kode`'s checkouts
/// ([`Checkouts::find`]) that `[ci] repos` doesn't name, in any case.
pub fn watched_checkouts(paths: &Paths) -> Result<Vec<(String, PathBuf)>, Failure> {
    let (path, file) = load_config(paths)?;
    watched(paths, &path, &file, &Checkouts::default())
}

/// [`watched_checkouts`] by the config `file` read at `path`, as `checkouts` finds them.
fn watched(
    paths: &Paths,
    path: &Path,
    file: &ConfigFile,
    checkouts: &Checkouts,
) -> Result<Vec<(String, PathBuf)>, Failure> {
    let excluded = &file.ci.repos;
    if let Some(repo) = excluded.iter().find(|r| !gantry_core::fleet::is_repo(r)) {
        return Err(Failure::precondition(format!(
            "{}: ci.repos: {repo:?} is not owner/name; fix the config",
            path.display()
        )));
    }
    let mut repos = checkouts.find(&paths.kode);
    repos.retain(|(repo, _)| !excluded.iter().any(|e| e.eq_ignore_ascii_case(repo)));
    Ok(repos)
}

/// The most the state folder may hold, in GB, when `[doctor] state_gb` doesn't say.
const DEFAULT_STATE_GB: f64 = 15.0;

/// `[doctor] state_gb`: the size from which `gantry doctor` fails the state folder.
pub fn doctor_state_gb(paths: &Paths) -> Result<f64, Failure> {
    let (path, file) = load_config(paths)?;
    let gb = file.doctor.state_gb.unwrap_or(DEFAULT_STATE_GB);
    if gb > 0.0 && gb.is_finite() {
        Ok(gb)
    } else {
        Err(Failure::precondition(format!(
            "{}: doctor.state_gb: {gb} is no size; give the GB it may hold, such as 15",
            path.display()
        )))
    }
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
    /// The list's old place: a config that still has it is refused, whatever its value.
    private_addresses: Option<IgnoredAny>,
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
    if hook.private_addresses.is_some() {
        return Err(Failure::precondition(format!(
            "{}: [hook] private_addresses is gone: list the addresses in {}, one a line, and delete the key.",
            path.display(),
            paths::private_addresses().display()
        )));
    }
    Ok(HookSettings {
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
        .unwrap_or(gantry_core::hook::DEFAULT_PUSH_TIMEOUT_MS)
}

/// `[worktree]`: how `gantry worktree setup` readies a new worktree.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct WorktreeSection {
    setup: Option<BTreeMap<String, String>>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Review {
    #[serde(default)]
    backend: Vec<Entry>,
    #[serde(default)]
    chains: Chains,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Chains {
    hard: Option<Vec<Spanned<String>>>,
    spec: Option<Vec<Spanned<String>>>,
    standard: Option<Vec<Spanned<String>>>,
    trivial: Option<Vec<Spanned<String>>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    cli: Cli,
    name: Option<String>,
    model: Option<Spanned<String>>,
    effort: Option<Spanned<String>>,
    timeout: Option<u64>,
    concurrency: Option<u32>,
}

/// How often a wait on CI polls GitHub when it can't listen for events.
pub fn ci_poll(paths: &Paths) -> Result<Duration, Failure> {
    let (path, file) = load_config(paths)?;
    let Some(poll) = file.ci.poll else {
        return Ok(DEFAULT_POLL);
    };
    match gantry_core::duration::parse(&poll) {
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

/// The config file's path and contents; an absent file is an empty config.
fn load_config(paths: &Paths) -> Result<(PathBuf, ConfigFile), Failure> {
    let path = paths.config_file();
    let file = load(&path)?;
    Ok((path, file))
}

/// The share of the Claude plan's 5-hour window, in percent, past which new dispatches hold: `[claude] hold_at_percent`, more than 0 and at most 100.
pub fn claude_hold_at(paths: &Paths) -> Result<f64, Failure> {
    let (path, file) = load_config(paths)?;
    hold_at(
        &path,
        "claude",
        file.claude.hold_at_percent,
        gantry_core::claude::HOLD_AT_PERCENT,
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
        gantry_core::quota::AGY_HOLD_AT_PERCENT,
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

/// The part of the config `[replay]` is, read apart from the rest, as `[[trial]]` is.
#[derive(Deserialize)]
struct ReplayConfigFile {
    replay: Option<ReplaySection>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReplaySection {
    cases: String,
    repo: String,
}

/// Where the case set of a new model's replay is.
pub struct ReplaySet {
    /// `[replay] cases`: the JSON file that lists them.
    pub cases: PathBuf,
    /// `[replay] repo`: a checkout of the repo that has their commits.
    pub repo: PathBuf,
}

/// The `[replay]` section; none without one.
pub fn replay(paths: &Paths) -> Result<Option<ReplaySet>, Failure> {
    let path = paths.config_file();
    let text = read(&path)?;
    let file: ReplayConfigFile =
        toml::from_str(&text).map_err(|e| bad(&path, &text, e.message().trim(), &e))?;
    Ok(file.replay.map(|set| ReplaySet {
        cases: expand_home(&set.cases),
        repo: expand_home(&set.repo),
    }))
}

/// The part of the config `[[trial]]` is, read apart from the rest: a trial that is refused must
/// not stop a review.
#[derive(Deserialize)]
struct TrialConfigFile {
    #[serde(default)]
    trial: Vec<TrialEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TrialEntry {
    role: Spanned<String>,
    tier: Spanned<String>,
    default: Spanned<String>,
    challenger: Spanned<String>,
    lowest_percent: Option<Spanned<f64>>,
    proof_percent: Option<Spanned<f64>>,
}

/// The `[[trial]]` entries: at most one for each role and tier.
pub fn trials(paths: &Paths) -> Result<Vec<Trial>, Failure> {
    let path = paths.config_file();
    let text = read(&path)?;
    let file: TrialConfigFile =
        toml::from_str(&text).map_err(|e| bad(&path, &text, e.message().trim(), &e))?;
    let mut trials: Vec<Trial> = Vec::new();
    for entry in file.trial {
        let trial = trial(&entry, &trials).map_err(|(at, why)| bad_at(&path, &text, at, &why))?;
        trials.push(trial);
    }
    Ok(trials)
}

/// The trial `entry` sets, beside those `before` it; else where in the file it is wrong, and why.
fn trial(entry: &TrialEntry, before: &[Trial]) -> Result<Trial, (usize, String)> {
    let role = checked(&entry.role, |word| Role::parse(word))?;
    let tier = checked(&entry.tier, |word| match Tier::parse(word) {
        Some(tier @ (Tier::Hard | Tier::Standard)) => Ok(tier),
        _ => Err(format!("{word:?} has no trials; name hard or standard")),
    })?;
    if before.iter().any(|t| (t.role, t.tier) == (role, tier)) {
        let why = format!("a second trial for {role} at {tier}; one runs at a time");
        return Err((entry.role.span().start, why));
    }
    let default = checked(&entry.default, |text| Setting::parse(text))?;
    let lowest = match &entry.lowest_percent {
        Some(percent) => checked(percent, |percent| LowestShare::percent(*percent))?,
        None => LowestShare::default(),
    };
    let proof = match &entry.proof_percent {
        Some(percent) => checked(percent, |percent| Proof::percent(*percent, tier))?,
        None => Proof::of(tier),
    };
    let trial = checked(&entry.challenger, |text| {
        Trial::new(role, tier, default, Setting::parse(text)?, lowest)
    })?;
    Ok(Trial { proof, ..trial })
}

/// What `check` makes of a value, or the value's place in the file and why it is refused.
fn checked<T, V>(
    value: &Spanned<T>,
    check: impl FnOnce(&T) -> Result<V, String>,
) -> Result<V, (usize, String)> {
    check(value.get_ref()).map_err(|why| (value.span().start, why))
}

/// The longest `[codex] timeout_seconds` may be: the spec's bound on one app-server session,
/// 20 s, after which it is killed, whatever waits on it.
const MAX_CODEX_TIMEOUT_SECS: u64 = 20;

/// What `[codex]` says: `enabled` (default true), `hold_at_percent` (more than 0 and at most 100, default 90), the share of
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
        enabled: file.codex.enabled.unwrap_or(true),
        hold_at,
        timeout_secs,
    })
}

/// The review backends and each tier's chain over them, as the config file says, without asking agy
/// which models it lists: what `gantry status` shows.
pub fn review_setup(paths: &Paths) -> Result<ReviewSetup, Failure> {
    setup(paths, None)
}

/// The review backends and chains a review runs, checked against the models `agy models` lists: a
/// model the config names for agy that agy doesn't list is refused here, before any review runs
/// (#174). The default chains leave out the agy models agy doesn't list, and the trivial chain
/// leads with the light Gemini model agy lists ([`gantry_core::agy::light`]). Where agy gives no
/// listing, nothing is checked and the trivial chain starts at its next step.
pub fn review_setup_checked(paths: &Paths, agy: &dyn AgyModels) -> Result<ReviewSetup, Failure> {
    setup(paths, Some(agy))
}

fn setup(paths: &Paths, agy: Option<&dyn AgyModels>) -> Result<ReviewSetup, Failure> {
    let path = paths.config_file();
    let text = read(&path)?;
    let file = parse(&path, &text)?;
    let refuse = |what: String| Failure::precondition(format!("{}: {what}", path.display()));
    let agy_hold_at = hold_at(
        &path,
        "agy",
        file.agy.hold_at_percent,
        gantry_core::quota::AGY_HOLD_AT_PERCENT,
    )?;
    let agy_slots = file.agy.concurrency;
    if agy_slots == Some(0) {
        return Err(refuse(
            "[agy] concurrency is 0; give it 1 or more".to_owned(),
        ));
    }
    let codex_on = file.codex.enabled.unwrap_or(true);
    let review = file.review;
    let configured = !review.backend.is_empty();
    if configured && agy_slots.is_some() {
        return Err(refuse(
            "[agy] concurrency sets the slots of the built-in agy pool, and this config lists its own [[review.backend]]s; set concurrency on the agy one and delete it from [agy]".to_owned(),
        ));
    }
    let mut backends = if configured {
        let mut names = HashSet::new();
        review
            .backend
            .into_iter()
            .map(|entry| {
                let model = entry.model.as_ref();
                let effort = entry.effort.as_ref();
                let max = model
                    .filter(|model| names_max(Some(model.get_ref()), None))
                    .map(|model| ("model", model))
                    .or_else(|| {
                        effort
                            .filter(|effort| names_max(None, Some(effort.get_ref())))
                            .map(|effort| ("effort", effort))
                    });
                if let Some((key, max)) = max {
                    let why = format!("review.backend {key} {:?} {NAMES_MAX}", max.get_ref());
                    return Err(bad_at(&path, &text, max.span().start, &why));
                }
                let backend = backend(entry);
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
        default_backends(agy_slots)
    };
    let chains = review.chains;
    if configured {
        let steps = [
            &chains.hard,
            &chains.spec,
            &chains.standard,
            &chains.trivial,
        ];
        let steps: Vec<Step> = steps
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|step| parse_step(step.get_ref(), &backends).ok())
            .collect();
        for (index, backend) in backends.iter_mut().enumerate() {
            if backend.cli != Cli::Agy {
                continue;
            }
            // Its own model says which quota it draws on, else the first its steps name; with
            // none named it runs the one chosen in agy, which has to be Gemini.
            let of_steps = steps.iter().filter(|step| step.backend == index);
            let model = backend
                .model
                .as_ref()
                .or_else(|| of_steps.clone().find_map(|step| step.model.as_ref()));
            backend.group = Some(
                model
                    .and_then(|model| Group::of(model))
                    .unwrap_or(Group::Gemini),
            );
            if let Some(why) = backend
                .model
                .as_ref()
                .and_then(|model| backend.refuses(model))
            {
                return Err(refuse(format!("backend {}: {why}", backend.name)));
            }
            // A tier the chains leave out runs every backend on its own model; `spec` left out
            // takes the hard chain.
            let left_out =
                chains.hard.is_none() || chains.standard.is_none() || chains.trivial.is_none();
            let chosen_in_agy = backend.model.is_none()
                && (left_out || of_steps.clone().any(|step| step.model.is_none()));
            if chosen_in_agy && backend.group != Some(Group::Gemini) {
                return Err(refuse(format!(
                    "backend {} runs Claude in one step, and in another step or a tier the chains leave out the model chosen in agy; set the backend's model",
                    backend.name
                )));
            }
        }
    }
    let mut listing = agy.map(Listing::new);
    for backend in &backends {
        let (Cli::Agy, Some(model)) = (backend.cli, &backend.model) else {
            continue;
        };
        if unlisted(&mut listing, model) {
            return Err(refuse(format!(
                "backend {}: agy lists no model {model:?}; {NAME_A_LISTED}",
                backend.name
            )));
        }
    }
    let mut chain =
        |tier: Tier, given: Option<Vec<Spanned<String>>>| -> Result<Vec<Step>, Failure> {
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
                let at = step.span().start;
                let step = parse_step(step.get_ref(), &backends).map_err(|why| {
                    bad_at(&path, &text, at, &format!("review.chains.{tier}: {why}"))
                })?;
                match &step.model {
                    Some(model) if let Some(why) = backends[step.backend].refuses(model) => {
                        Err(refuse(format!("review.chains.{tier}: {why}")))
                    }
                    Some(model)
                        if backends[step.backend].cli == Cli::Agy
                            && unlisted(&mut listing, model) =>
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
    let setup = ReviewSetup {
        hard: chain(Tier::Hard, chains.hard.clone())?,
        // A config that sets `hard` and not `spec` keeps its spec reviews on that chain, as before
        // the tier existed.
        spec: chain(Tier::Spec, chains.spec.or_else(|| chains.hard.clone()))?,
        standard: chain(Tier::Standard, chains.standard)?,
        trivial: chain(Tier::Trivial, chains.trivial)?,
        backends,
        agy_hold_at,
    };
    if codex_on {
        Ok(setup)
    } else {
        without_codex(setup).map_err(refuse)
    }
}

/// `setup` with `[codex] enabled = false`: no pool that runs on Codex, and no step on one. A tier
/// that only Codex reviews would have nobody left, so it is refused.
fn without_codex(mut setup: ReviewSetup) -> Result<ReviewSetup, String> {
    let kept: Vec<usize> = (0..setup.backends.len())
        .filter(|&backend| setup.backends[backend].cli != Cli::Codex)
        .collect();
    for (tier, chain) in [
        (Tier::Hard, &mut setup.hard),
        (Tier::Spec, &mut setup.spec),
        (Tier::Standard, &mut setup.standard),
        (Tier::Trivial, &mut setup.trivial),
    ] {
        chain.retain_mut(|step| {
            let at = kept.iter().position(|&backend| backend == step.backend);
            step.backend = at.unwrap_or_default();
            at.is_some()
        });
        if chain.is_empty() {
            return Err(format!(
                "the {tier} chain runs only on Codex, and [codex] enabled is false; name another pool"
            ));
        }
    }
    setup.backends.retain(|backend| backend.cli != Cli::Codex);
    Ok(setup)
}

/// The review backends, the pools the chains run on.
pub fn review_backends(paths: &Paths) -> Result<Vec<Backend>, Failure> {
    review_setup(paths).map(|setup| setup.backends)
}

/// What a refusal of an effort of max says after naming it.
const NAMES_MAX: &str = "names max, which nothing runs at; name low, medium, high or xhigh";

/// A chain's step, `pool:model:effort`, with the model and effort optional.
fn parse_step(step: &str, backends: &[Backend]) -> Result<Step, String> {
    let mut parts = step.splitn(3, ':');
    let pool = parts.next().unwrap_or_default();
    let given = |part: Option<&str>| part.filter(|part| !part.is_empty()).map(str::to_owned);
    let (model, effort) = (given(parts.next()), given(parts.next()));
    if names_max(model.as_deref(), effort.as_deref()) {
        return Err(format!("{step:?} {NAMES_MAX}"));
    }
    let backend = backends
        .iter()
        .position(|backend| backend.name == pool)
        .ok_or_else(|| format!("{step:?} names no backend {pool:?}"))?;
    Ok(Step {
        backend,
        model,
        effort,
    })
}

/// Reads the config file at `path`; an absent file is an empty config.
fn load(path: &Path) -> Result<ConfigFile, Failure> {
    parse(path, &read(path)?)
}

/// The config `text` of the file at `path` holds.
fn parse(path: &Path, text: &str) -> Result<ConfigFile, Failure> {
    toml::from_str(text).map_err(|e| bad(path, text, e.message().trim(), &e))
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

/// `[worktree.setup]`: the command that readies a new worktree, by repo name; an empty one
/// turns setup off. A repo it doesn't name gets `bun install` when it has a `bun.lock`.
pub fn worktree_setup(paths: &Paths) -> Result<BTreeMap<String, String>, Failure> {
    let (_, file) = load_config(paths)?;
    Ok(file.worktree.setup.unwrap_or_default())
}

/// The settings a repo commits for gantry, at its top level.
pub const REPO_FILE: &str = "gantry.toml";
/// What [`REPO_FILE`] was called before #387: read in a repo that has no new one.
pub const OLD_REPO_FILE: &str = "factory.toml";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RepoFile {
    #[serde(default)]
    review: RepoReview,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RepoReview {
    /// Regular expressions, each matched against a path from the top of the repo.
    #[serde(default)]
    screens: Vec<String>,
}

/// `[review] screens` of a [`REPO_FILE`]'s `text`: the paths the repo calls screens.
pub fn repo_screens(text: &str) -> Result<Screens, String> {
    let file: RepoFile = toml::from_str(text).map_err(|e| e.message().to_owned())?;
    Screens::new(&file.review.screens).map_err(|e| e.to_string())
}

fn backend(entry: Entry) -> Backend {
    Backend {
        name: entry.name.unwrap_or_else(|| cli_name(entry.cli).to_owned()),
        cli: entry.cli,
        model: entry.model.map(Spanned::into_inner),
        effort: entry.effort.map(Spanned::into_inner),
        timeout: Duration::from_secs(entry.timeout.unwrap_or(DEFAULT_TIMEOUT_S)),
        concurrency: entry.concurrency.unwrap_or(DEFAULT_CONCURRENCY),
        reserve: None,
        group: None,
    }
}

/// The default pools: agy's Gemini models, with `agy_slots` slots when the config says, Codex,
/// agy's Claude models and Claude Code; [`DEFAULT_CONCURRENCY`] slots each otherwise.
fn default_backends(agy_slots: Option<u32>) -> Vec<Backend> {
    let pool = |name: &str, cli, group, concurrency, reserve| Backend {
        reserve,
        group,
        ..backend(Entry {
            cli,
            name: Some(name.to_owned()),
            model: None,
            effort: None,
            timeout: None,
            concurrency,
        })
    };
    vec![
        pool(
            "agy-gemini",
            Cli::Agy,
            Some(Group::Gemini),
            agy_slots,
            Some(DEFAULT_GEMINI_RESERVE),
        ),
        pool("codex", Cli::Codex, None, None, None),
        pool("agy-claude", Cli::Agy, Some(Group::Claude), None, None),
        pool("claude", Cli::Claude, None, None, None),
    ]
}

/// The share of Gemini's five-hour bucket kept for hard reviews, whichever Gemini model spends
/// it: Argon draws on the same group as Neon and Flash.
const DEFAULT_GEMINI_RESERVE: f64 = 0.2;

/// review.sh's chains, over [`default_backends`]. Argon left them (owner, 2026-11-24): it
/// shares the Gemini quota, and the replays' known findings went to the models kept. Config can
/// still name it.
///
/// A spec's own review keeps what hard was: Gemini Neon leads.
const DEFAULT_SPEC: [&str; 4] = [
    "agy-gemini:gemini-4-neon-high:high",
    "codex:gpt-6.2-sol:high",
    "agy-claude:claude-opus-5-5-high:high",
    "claude:opus:high",
];
/// Every tier walks agy's Gemini, then Codex, then Claude through agy, then Claude Code, each at
/// the tier's effort (ADR 0007, ADR 0010): Gemini reviews first, and Claude, which wrote the
/// work, reviews on agy's quota before it spends its own plan's.
const DEFAULT_HARD: [&str; 4] = DEFAULT_SPEC;
/// Standard: as hard, at medium.
const DEFAULT_STANDARD: [&str; 4] = [
    "agy-gemini:gemini-4-neon-medium:medium",
    "codex:gpt-6.2-sol:medium",
    "agy-claude:claude-sonnet-5-5-medium:medium",
    "claude:sonnet:medium",
];
/// Trivial leads with the light Gemini model agy lists ([`gantry_core::agy::light`]), read
/// from agy and put before these: `gemini-3.8-flash-high` left agy's list (#174).
const DEFAULT_TRIVIAL: [&str; 4] = [
    "agy-gemini:gemini-4-neon-low:low",
    "codex:gpt-6.2-sol:low",
    "agy-claude:claude-sonnet-5-5-low:low",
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
                let model = listing.as_mut()?.light()?;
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
            (Some(model), Cli::Agy) => !unlisted(listing, model),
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

/// agy's model listing for one config load, asked of agy once, when a chain first needs it. Not
/// kept between loads, so a model that leaves agy's list leaves the chains at the next review.
struct Listing<'a> {
    agy: &'a dyn AgyModels,
    /// The listing, once asked; empty when agy gave none.
    asked: Option<Vec<Listed>>,
}

impl<'a> Listing<'a> {
    fn new(agy: &'a dyn AgyModels) -> Listing<'a> {
        Listing { agy, asked: None }
    }

    /// The models agy lists; empty when it gives no listing.
    fn models(&mut self) -> &[Listed] {
        let agy = self.agy;
        self.asked.get_or_insert_with(|| {
            agy.list()
                .map_or_else(|_| Vec::new(), |text| agy::listed(&text))
        })
    }

    /// The light Gemini model agy lists, if any.
    fn light(&mut self) -> Option<Listed> {
        agy::light(self.models()).cloned()
    }
}

/// Whether agy's listing, where there is one, lacks `model`.
fn unlisted(listing: &mut Option<Listing>, model: &str) -> bool {
    listing.as_mut().is_some_and(|listing| {
        let models = listing.models();
        !models.is_empty() && !agy::knows(models, model)
    })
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
    match e.span() {
        Some(span) => bad_at(path, text, span.start, message),
        None => Failure::precondition(format!("{}: {message}; fix the config", path.display())),
    }
}

/// A config that is wrong at the byte `at`: its path, line and why, in one line.
fn bad_at(path: &Path, text: &str, at: usize, why: &str) -> Failure {
    let line = 1 + text.bytes().take(at).filter(|&byte| byte == b'\n').count();
    Failure::precondition(format!(
        "{} line {line}: {why}; fix the config",
        path.display()
    ))
}
