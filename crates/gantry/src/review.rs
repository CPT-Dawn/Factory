//! `gantry review [--tier] [--escalation] <base> <label> [spec] [prev]`: review.sh's arguments,
//! a prepared review bundle, a run on the first step of the tier's chain the daemon's router
//! grants a slot, and one line back.
//!
//! The label's round is held to the cap (docs/adr/0002): rounds 1 and 2, 3 and 4 for an
//! escalation (which logs its `escalation` event unless the lead did), then one light review (`-rN-light`); a label with no round runs
//! only `--standalone` or `--eval` (a reviewer tried out, held to no cap), and work a prefix reviewed to its cap gets a new round 1 only for a
//! `--follow-up` issue. A later round finds the round before it among this repo's reviews when
//! the caller names no previous report.
//!
//! The tier picks the chain (spec review spec, on a chain of its own; small or docs-only diff trivial; else the
//! caller's, or standard), and each step names a pool, a model and an effort. The daemon holds
//! each pool's slots and cooldown. A pool's preflight runs before the review is prepared for
//! it: one out of quota is cooled down until its reset, and one that can't review now (agy
//! without an active sandbox or quota above its reserve, or whose usage answer can't be read)
//! is skipped for this run. A pool skipped for its usage answer says so: a line on stderr, and
//! `gantry status` shows its quota unknown with the reason. A step that runs out of quota partway hands the review to the chain's next step: the
//! same pool's next model when that is next, else the next pool, once this one is cooled down.
//! A run that fails or times out (or leaves no report, or one with no verdict) hands it to the
//! next pool too, without a cooldown; one with findings is the verdict and never moves on. A
//! review Claude ran, on Claude Code or on agy, is same-vendor: its event and report say so (ADR
//! 0007, ADR 0010).
//! A ticket's rounds 1 and 2 start with what the ticket drew from its tier's reviewer trial, if
//! there is one ([`crate::reviewer_trial`]), and an eval may name the one step it runs (`--setting`).
//!
//! The standards the bundle carries are the base commit's, so a change can't edit the rules that
//! judge it. A ticket's first round that changes a screen, by the base's `gantry.toml`, is refused
//! while the evidence shows nobody looked at it.
//!
//! Every file of a review is kept in `<state>/reviews/<repo>/` (an eval's in `eval/` under it, where
//! factory-stats reads none), named by its label: the
//! bundle (`.bundle.md`), the prompt (`.prompt`), the report (`.md`), the reviewer's run record
//! (Codex `.jsonl`, agy `.agy.json`, Claude `.claude.json`, which factory-stats reads), the spec an
//! issue ref names (`.spec.md`), the builder's evidence (`.evidence.md`) and the findings ledger
//! read from the report (`.findings.json`, not `.jsonl`, which factory-stats would read as a
//! stream). Each run lands one `review` event in the ledger, with review.sh's fields.

use std::cell::{Cell, RefCell};
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gantry_adapters::gh::Gh;
use gantry_adapters::git::{GitError, GitRepo, Repo};
use gantry_adapters::process;
use gantry_adapters::reviewer::{
    Agy, AgyModelsCli, Claude, Codex, Job, Reviewer, ReviewerError, home_of,
};
use gantry_core::exit::Exit;
use gantry_core::quota::Reset;
use gantry_core::review::{
    self, Asked, Bundle, Doc, Drawn, Finding, Fix, History, Lead, Part, Past, Place, Previous,
    Reading, Record, Standing, Tie, Verdict, short,
};
use gantry_core::screens::{self, Screens};
use gantry_core::tier::{self, Tier};
use gantry_core::timestamp::Timestamp;
use gantry_core::trial::named_effort;
use serde_json::{Value, json};

use crate::buildinfo;
use crate::client;
use crate::clock;
use crate::config::{self, Backend, Cli, ReviewSetup, Step};
use crate::log;
use crate::output::{Done, Failure};
use crate::paths::{Paths, expand_home, renamed};
use crate::protocol::{
    AcquireParams, AcquireResult, BackendSlots, QuotaParam, QuotaParams, REVIEW_ACQUIRE,
    REVIEW_BEGIN, REVIEW_QUOTA, ReviewBegun, ReviewRef,
};
use crate::reviewer_trial::{self, Ask};

/// Lines of context around each change in the bundle's diff, so the reviewer rarely opens a
/// file to see what surrounds a hunk.
const DIFF_CONTEXT: u32 = 15;
/// The files a repo documents its standards in, at its top level: the first there is counts.
const STANDARDS: [&str; 4] = [
    "CODING_STANDARDS.md",
    "CONTRIBUTING.md",
    "CLAUDE.md",
    "AGENTS.md",
];
/// Where the implementer leaves its evidence, in the git dir so it is never committed.
const EVIDENCE: &str = "gantry-evidence.md";
/// What [`EVIDENCE`] was called before #387: read when there is no new one.
const OLD_EVIDENCE: &str = "factory-evidence.md";
/// The longest a review may run, in seconds: a week.
const MAX_TIMEOUT_S: u64 = 7 * 24 * 60 * 60;
/// A touched doc larger than this is named in the bundle, not carried.
const DOC_BYTES: usize = 12 * 1024;
/// The reviewer skill a prompt carries when the caller names none.
const DEFAULT_SKILL: &str = ".agents/skills/code-review/SKILL.md";
/// The reviewer rules the Claude stand-in's prompt carries: the file Codex reads its own from.
const DEFAULT_STEERING: &str = ".codex/AGENTS.md";
/// Where agy reads the reviewer rules itself.
const AGY_STEERING: &str = ".gemini/config/AGENTS.md";
/// The line a report Claude reviewed opens with: Claude's agents write the work, so its
/// review is no second vendor's (spec #215).
const SAME_VENDOR: &str = "> Same-vendor review: Claude reviewed this, not a second vendor.";

pub struct Args {
    pub base: String,
    pub label: String,
    pub spec: Option<String>,
    pub previous: Option<PathBuf>,
    /// Overrides every backend's configured timeout.
    pub timeout: Option<Duration>,
    /// The ticket's tier, as the caller named it.
    pub tier: Option<String>,
    /// The reviewer skill the prompt carries, over the default.
    pub skill: Option<PathBuf>,
    /// The review is an escalation's, which may run rounds 3 and 4.
    pub escalation: bool,
    /// The review is outside a ticket's rounds, its label naming none.
    pub standalone: bool,
    /// The review tries a reviewer out: no round, no cap, and measured nowhere.
    pub eval: bool,
    /// No event says it ran: what it reviews is private.
    pub unlogged: bool,
    /// The one `pool:model:effort` an eval runs, over its tier's chain.
    pub setting: Option<String>,
    /// The follow-up issue a new round 1 reviews, past another prefix's cap.
    pub follow_up: Option<String>,
}

impl Args {
    pub fn asked(&self) -> Asked<'_> {
        Asked {
            escalation: self.escalation,
            standalone: self.standalone,
            eval: self.eval,
            follow_up: self.follow_up.as_deref(),
        }
    }
}

pub fn run(args: &Args) -> Result<Done, Failure> {
    review::check_label(&args.label).map_err(Failure::usage)?;
    review::admit(&args.label, &args.asked()).map_err(Failure::usage)?;
    if args.setting.is_some() && !args.eval {
        return Err(Failure::usage(
            "--setting is for a review that tries a reviewer out: pass --eval too".to_owned(),
        ));
    }
    let caller = args
        .tier
        .as_deref()
        .map(|tier| {
            Tier::parse(tier).ok_or_else(|| {
                Failure::usage(format!("tier must be hard, standard or trivial: {tier}"))
            })
        })
        .transpose()?;
    let paths = Paths::from_env()?;
    // The daemon frees the slot of a review that is gone, so its reviewer must be gone too.
    process::end_with_this_process()
        .map_err(|e| Failure::precondition(format!("cannot watch for signals: {e}; retry")))?;
    let started = Instant::now();
    let mut run = Run::default();
    let result = begin(args, &paths, &mut run).and_then(|(checkout, daemon)| {
        let setup = config::review_setup_checked(&paths, &AgyModelsCli)?;
        review(args, caller, &paths, &setup, &checkout, daemon, &mut run)
    });
    // A skip the spec has reported (an inactive sandbox) stays in the line of a run that fails.
    let result = result.map_err(|failure| match run.notes.is_empty() {
        true => failure,
        false => Failure::new(
            failure.exit,
            format!("{}; {}", failure.message, run.notes.join("; ")),
        ),
    });
    let duration_s = started.elapsed().as_secs();
    let result = result.map(|mut done| {
        done.json["duration_s"] = duration_s.into();
        done
    });
    if args.unlogged {
        return result;
    }
    let failed = result.as_ref().err().map(|failure| failure.message.clone());
    let chosen = run.chosen.as_ref();
    let fallback_from: Vec<&str> = run.cooled.iter().map(|(name, _)| name.as_str()).collect();
    let fallback_from = fallback_from.join(",");
    let skipped: Vec<&str> = run.skipped.iter().map(|(name, _)| name.as_str()).collect();
    let skipped = skipped.join(",");
    let failed_pools: Vec<&str> = run.failed.iter().map(|(name, _)| name.as_str()).collect();
    let failed_pools = failed_pools.join(",");
    let record = Record {
        repo: &run.repo,
        label: &args.label,
        round: review::round(&args.label, args.previous.is_some()),
        base: &args.base,
        base_commit: &run.base_commit,
        head: &run.head,
        spec: &run.spec,
        spec_issue: &run.spec_issue,
        backend: chosen.map_or("", |chosen| chosen.pool.as_str()),
        reviewer: chosen.map_or("", |chosen| config::cli_name(chosen.cli)),
        model: chosen.and_then(|chosen| chosen.model.as_deref()),
        effort: chosen.and_then(|chosen| chosen.effort.as_deref()),
        tier: match run.tier {
            Some(tier) => tier.as_str(),
            None => args.tier.as_deref().unwrap_or_default(),
        },
        tier_source: run.tier_source,
        tokens: run.tokens,
        branch: &run.branch,
        files: &run.files,
        bundle_bytes: run.bundle_bytes,
        duration_s,
        fallback_from: &fallback_from,
        skipped: &skipped,
        failed: &failed_pools,
        same_vendor: chosen.is_some_and(|chosen| chosen.same_vendor) && failed.is_none(),
        report: &run.report,
        stream: &run.stream,
        findings: &run.findings,
        from: &run.from,
        build: buildinfo::BUILD,
        follow_up: &run.follow_up,
        disputed: &run.disputed,
        began: run.began,
        eval: args.eval,
        drawn: run.drawn.as_ref(),
        ran: chosen.map_or("", |chosen| chosen.setting.as_str()),
        refused: run.refused,
        result: match (&run.reading, &failed) {
            (Some(reading), None) => Ok(reading),
            _ => Err(failed
                .as_deref()
                .unwrap_or("the run ended without a reading")),
        },
    };
    let pairs = record.pairs();
    let logged = log::land(&paths, "review", &pairs);
    match (result, logged) {
        (result, Ok(_)) => result,
        (Ok(done), Err(e)) => Err(Failure::precondition(format!(
            "{}; but its event was not logged: {}",
            done.line, e.message
        ))),
        (Err(failure), Err(e)) => Err(Failure::new(
            failure.exit,
            format!(
                "{}; its event was not logged either: {}",
                failure.message, e.message
            ),
        )),
    }
}

/// The adapter that runs a chain's step on its backend, keeping the backend's reserve unless
/// the review is hard or spec, and agy's hold at `agy_hold_at` percent of either bucket. Codex
/// and agy read the reviewer `rules` from their own steering; Claude is given them.
fn reviewer(
    backend: &Backend,
    step: &Step,
    tier: Tier,
    paths: &Paths,
    agy_hold_at: f64,
    rules: Option<&str>,
) -> Box<dyn Reviewer> {
    let model = step.model.clone().or_else(|| backend.model.clone());
    let effort = step.effort.clone().or_else(|| backend.effort.clone());
    match backend.cli {
        Cli::Agy => Box::new(
            Agy::new(
                model,
                effort,
                paths.state.join("agy-usage.json"),
                paths.state.join("checkouts"),
            )
            .reserving(backend.reserve_for(tier))
            .holding_at(agy_hold_at),
        ),
        Cli::Codex => Box::new(Codex::new(model, effort, &home_of("CODEX_HOME", ".codex"))),
        Cli::Claude => Box::new(Claude::new(model, effort, rules.map(str::to_owned))),
    }
}

/// The step that runs (or last ran) the review, as its event names it.
#[derive(Clone)]
struct Chosen {
    pool: String,
    cli: Cli,
    /// Whether Claude's models ran it, on agy or on Claude Code.
    same_vendor: bool,
    model: Option<String>,
    effort: Option<String>,
    /// `harness:model:effort` as asked for: a model the harness names otherwise once it has
    /// answered still reads here as a trial's setting does, and so does an effort that only
    /// the model's name or the step gives. Empty where nothing names one.
    setting: String,
}

/// A harness's failed run, kept in case no other harness is left.
struct LastFailure {
    /// The note that told it.
    note: String,
    failure: Failure,
    /// The model refused the review.
    refused: bool,
    /// The step that failed, and what its run left, which a harness tried after it replaces.
    chosen: Option<Chosen>,
    tokens: Option<u64>,
    report: String,
    stream: String,
}

/// What a run learned on its way, for its event. The report, stream and findings ledger are
/// named once the reviewer starts, as before then they hold nothing of this run.
#[derive(Default)]
struct Run {
    repo: String,
    head: String,
    spec: String,
    /// The issue the spec is, as gh is asked for it; empty for a spec file or none.
    spec_issue: String,
    branch: String,
    files: String,
    tier: Option<Tier>,
    tier_source: &'static str,
    bundle_bytes: Option<u64>,
    tokens: Option<u64>,
    chosen: Option<Chosen>,
    /// What its ticket drew from a reviewer trial.
    drawn: Option<Drawn>,
    /// The pools that ran out of quota on the way, with their reset.
    cooled: Vec<(String, Timestamp)>,
    /// The pools passed over for this run, with why.
    skipped: Vec<(String, String)>,
    /// The pools whose run failed or timed out, with why; the review went on to the next.
    failed: Vec<(String, String)>,
    /// The last of those failures: the run's own when no pool is left to take the review.
    last_failure: Option<LastFailure>,
    /// The run's own failure is the model refusing the review.
    refused: bool,
    /// What the run reports besides its result: a backend whose sandbox is not active.
    notes: Vec<String>,
    report: String,
    stream: String,
    findings: String,
    /// On a fix round, the head the previous round reviewed.
    from: String,
    /// The follow-up issue the review is for, as gh is asked for it.
    follow_up: String,
    /// The earlier findings the evidence disputes, comma-joined, or `none`; empty without evidence.
    disputed: String,
    /// The commit the base named.
    base_commit: String,
    /// When the daemon noted the run's start, which its event names.
    began: Option<Timestamp>,
    reading: Option<Reading>,
}

/// The findings `evidence` disputes, as the review's event names them.
fn disputed(evidence: &str) -> String {
    let ids: Vec<&str> = review::disputed(evidence).into_iter().collect();
    if ids.is_empty() {
        "none".to_owned()
    } else {
        ids.join(",")
    }
}

/// Tells the daemon the review of the repo in the working directory is under way, as soon as
/// the repo is named and before any other step, so a wait on its label from now on waits for
/// this run's end, not an earlier run's (#308). The session it opens holds the review's slot later.
fn begin(
    args: &Args,
    paths: &Paths,
    run: &mut Run,
) -> Result<(Checkout, client::Session), Failure> {
    let cwd = env::current_dir().map_err(|e| {
        Failure::precondition(format!(
            "cannot read the working directory: {e}; cd into the repo under review"
        ))
    })?;
    let repo = GitRepo::at(&cwd);
    run.repo = repo.name().map_err(|e| {
        Failure::precondition(format!(
            "{e}; run gantry review inside the repo under review"
        ))
    })?;
    let mut daemon = client::Session::open(paths)?;
    let begun: ReviewBegun = daemon.call(
        REVIEW_BEGIN,
        &ReviewRef {
            repo: run.repo.clone(),
            label: args.label.clone(),
        },
    )?;
    run.began = Some(Timestamp::from_unix_millis(begun.began_ms));
    run.branch = repo.branch().unwrap_or_default();
    Ok((Checkout { cwd, repo }, daemon))
}

/// The working directory the review runs in, and its repo.
struct Checkout {
    cwd: PathBuf,
    repo: GitRepo,
}

fn review(
    args: &Args,
    caller: Option<Tier>,
    paths: &Paths,
    setup: &ReviewSetup,
    checkout: &Checkout,
    mut daemon: client::Session,
    run: &mut Run,
) -> Result<Done, Failure> {
    bounded(args.timeout, &setup.backends)?;
    let Checkout { cwd, repo } = checkout;
    let files = Files::new(paths, &run.repo, args)?;
    let followed = follow_up(args)?;
    let mut escalate = if args.eval {
        None
    } else {
        held(repo, args, &run.repo, &files.events, followed.as_ref())?
    };
    run.follow_up = match followed {
        Some((issue, _)) => issue,
        None => round_1s_follow_up(args, paths, &run.repo)?,
    };
    let previous = previous_report(args, &files)?;
    let inputs = Inputs::gather(repo, args, previous.as_deref(), &files)?;
    run.base_commit = inputs.base_commit.clone();
    let (tier, source) = tier::tier(&args.label, caller, &inputs.whole);
    run.tier = Some(tier);
    run.tier_source = source.as_str();
    run.files = file_list(&inputs.whole);
    run.head = inputs.head.clone();
    run.notes.extend(inputs.notes.iter().cloned());
    run.from = inputs.from.clone().unwrap_or_default();
    run.disputed = inputs
        .evidence
        .as_ref()
        .map_or_else(String::new, |(_, text)| disputed(text));
    if screens::checked(&args.label, args.previous.is_some()) {
        looked_at(repo, &inputs, &mut run.notes)?;
    }
    let spec = inputs.spec.as_ref().map_or("none", |(name, _)| name);
    run.spec = spec.to_owned();
    run.spec_issue = args
        .spec
        .as_deref()
        .and_then(review::issue_ref)
        .unwrap_or_default();
    let bundle = inputs.bundle(args, &run.repo, tier).render();
    write(&files.bundle, &bundle)?;
    run.bundle_bytes = u64::try_from(bundle.len()).ok();
    let skill = skill(args)?;
    let rules = at_home(DEFAULT_STEERING);
    let chain = chain(args, paths, setup, tier, run)?;
    // The steps tried and done with: one whose model ran out while its pool's next model
    // is next in the chain.
    let mut spent = vec![false; chain.len()];
    let codex = config::codex_params(paths)?;
    // Since when the review has waited, once Claude stood in: the next Claude takes over on the
    // same wait, not after another one.
    let mut since = None;
    let (text, reading) = loop {
        let pools = candidates(&setup.backends, &chain, &spent, run);
        // A failed run ends the review when no harness after it is left: none at all, or only
        // pools cooled earlier in the chain, which are not walked back to.
        let only_cooled = pools.iter().all(|&index| {
            run.cooled
                .iter()
                .any(|(name, _)| *name == setup.backends[index].name)
        });
        if only_cooled && let Some(last) = run.last_failure.take() {
            // The failure's line says it: its own note goes, every other stays.
            if let Some(at) = run.notes.iter().rposition(|said| *said == last.note) {
                run.notes.remove(at);
            }
            run.refused = last.refused;
            run.chosen = last.chosen;
            run.tokens = last.tokens;
            run.report = last.report;
            run.stream = last.stream;
            return Err(last.failure);
        }
        if pools.is_empty() && !run.skipped.is_empty() {
            let why: Vec<String> = run
                .skipped
                .iter()
                .map(|(name, why)| format!("{name} {why}"))
                .collect();
            return Err(Failure::precondition(format!(
                "no review backend can take the {tier} review: {}; fix that or configure another backend",
                why.join(", ")
            )));
        }
        let slots = AcquireParams {
            resume: None,
            since,
            codex,
            agy_hold_at: setup.agy_hold_at,
            claude_hold_at: config::claude_hold_at(paths)?,
            bundle_bytes: run.bundle_bytes,
            tier: Some(tier.as_str().to_owned()),
            review: Some(ReviewRef {
                repo: run.repo.clone(),
                label: args.label.clone(),
            }),
            backends: pools
                .iter()
                .map(|&index| BackendSlots {
                    reserve: setup.backends[index].reserve_for(tier),
                    ..setup.backends[index].slots()
                })
                .collect(),
        };
        // A daemon that stops while the review waits is asked again from the next one, for the
        // place it told the review: it waits on from when it first asked (#209).
        let granted: AcquireResult =
            daemon.wait_resumable(REVIEW_ACQUIRE, |resume| AcquireParams {
                resume,
                ..slots.clone()
            })?;
        let index = setup
            .backends
            .iter()
            .position(|backend| backend.name == granted.backend)
            .ok_or_else(|| {
                Failure::precondition(format!(
                    "the daemon granted an unknown backend {}; restart the daemon",
                    granted.backend
                ))
            })?;
        let backend = &setup.backends[index];
        if backend.same_vendor() {
            since = granted.since;
        }
        // Granted again only once its reset has come and no other backend is left; a backend
        // that runs out twice in one review is not tried a third time.
        if run
            .cooled
            .iter()
            .filter(|(name, _)| *name == backend.name)
            .count()
            > 1
        {
            return Err(Failure::precondition(format!(
                "{} ran out of quota twice in this review; retry after its reset",
                backend.name
            )));
        }
        // The pool's first step not yet spent; once its reset has come, its first.
        let at = (0..chain.len())
            .find(|&at| chain[at].backend == index && !spent[at])
            .or_else(|| (0..chain.len()).find(|&at| chain[at].backend == index))
            .unwrap_or_default();
        // The daemon grants a pool of the chain, so the chain has a step.
        let step = chain[at].clone();
        let reviewer = reviewer(
            backend,
            &step,
            tier,
            paths,
            setup.agy_hold_at,
            rules.as_deref(),
        );
        let (model, effort) = (reviewer.model(), reviewer.effort());
        // agy takes no effort for a model whose name carries it (Flash), so the name says what
        // ran, and a name that leaves it out runs as the step asks.
        let ran_at = effort
            .map(str::to_owned)
            .or_else(|| model.and_then(named_effort))
            .or_else(|| step.effort.clone())
            .or_else(|| backend.effort.clone());
        run.chosen = Some(Chosen {
            pool: backend.name.clone(),
            cli: backend.cli,
            same_vendor: backend.same_vendor(),
            model: model.map(str::to_owned),
            effort: effort.map(str::to_owned),
            setting: format!(
                "{}:{}:{}",
                config::cli_name(backend.cli),
                model.unwrap_or_default(),
                ran_at.unwrap_or_default()
            ),
        });
        match reviewer.preflight() {
            Ok(()) => {}
            // A preflight reads the quota from the harness's usage.
            Err(ReviewerError::OutOfQuota(reset)) => {
                cool(paths, run, &backend.name, reset, true)?;
                continue;
            }
            Err(ReviewerError::NoSandbox(why)) => {
                run.notes.push(format!("{} skipped: {why}", backend.name));
                run.skipped.push((backend.name.clone(), why));
                continue;
            }
            Err(ReviewerError::Unready(why)) => {
                run.skipped.push((backend.name.clone(), why));
                continue;
            }
            // Said, so a pool whose usage can't be read is never passed over unseen: on this
            // review's stderr, and in gantry status until a review learns its quota.
            Err(ReviewerError::NoUsage(why)) => {
                run.notes.push(format!("{} skipped: {why}", backend.name));
                let unknown = QuotaParams {
                    backend: backend.name.clone(),
                    quota: QuotaParam::Unknown {
                        reason: why.clone(),
                    },
                };
                // The review goes on whether or not this lands.
                let _: Result<QuotaParams, _> = client::call(paths, REVIEW_QUOTA, &unknown);
                run.skipped.push((backend.name.clone(), why));
                continue;
            }
            Err(e) => {
                let failure = reviewer_failed(reviewer.as_ref(), &e, &files.prompt);
                failed(run, &backend.name, failure);
                continue;
            }
        }
        let fix_round = inputs.open.is_some();
        let prompt = review::prompt(
            skill.as_deref(),
            &reviewer.opening(inputs.from.as_deref().map_or(args.base.as_str(), short)),
            &files.bundle.display().to_string(),
            spec,
            inputs.previous.as_ref().map(|(name, _)| name.as_str()),
            fix_round,
        );
        write(&files.prompt, &prompt)?;
        let stream = files.stream(reviewer.stream_extension());
        let job = Job {
            cwd: cwd.clone(),
            head: inputs.head.clone(),
            prompt: files.prompt.clone(),
            report: files.report.clone(),
            stream: stream.clone(),
            timeout: args.timeout.unwrap_or(backend.timeout),
            unsaved: args.eval,
        };
        files.clear_outputs(&stream)?;
        // Every refusal, preflight and setup is behind it: the reviewer starts the round, which
        // logs the escalation it is, once.
        if let Some(prefix) = escalate.take() {
            escalated(&args.label, paths, &run.repo, &prefix)?;
        }
        run.report = files.report.display().to_string();
        run.stream = stream.display().to_string();
        let outcome = reviewer.review(&job);
        let record = fs::read_to_string(&stream).unwrap_or_default();
        run.tokens = review::tokens(reviewer.name(), &record);
        // The model asked for may be an alias, which names another model with each release.
        if backend.cli == Cli::Claude
            && let Some(chosen) = &mut run.chosen
            && let Some(model) = review::answered_by(&record)
        {
            chosen.model = Some(model);
        }
        match outcome {
            Ok(()) => {}
            Err(ReviewerError::OutOfQuota(reset)) => {
                spent[at] = true;
                // agy's quota can be one model's: the chain's next model in this pool gets its
                // try before the pool cools.
                if chain.get(at + 1).is_some_and(|next| next.backend == index) && !spent[at + 1] {
                    continue;
                }
                // Codex's and Claude's limits are their plans' windows; agy's errors name limits
                // its usage query does not show.
                cool(paths, run, &backend.name, reset, backend.cli != Cli::Agy)?;
                continue;
            }
            // Its review ran without the sandbox, so it is not kept: the next backend reviews.
            Err(ReviewerError::NoSandbox(why)) => {
                run.notes.push(format!("{} skipped: {why}", backend.name));
                run.skipped.push((backend.name.clone(), why));
                continue;
            }
            Err(e) => {
                failed(
                    run,
                    &backend.name,
                    reviewer_failed(reviewer.as_ref(), &e, &stream),
                );
                if let Some(last) = &mut run.last_failure {
                    last.refused = matches!(e, ReviewerError::Refused);
                }
                continue;
            }
        }
        let text = fs::read_to_string(&files.report).unwrap_or_default();
        if text.trim().is_empty() {
            let failure = Failure::precondition(format!(
                "{} finished without a report ({}); see {}",
                reviewer.name(),
                files.report.display(),
                stream.display()
            ));
            failed(run, &backend.name, failure);
            continue;
        }
        // A report with no verdict is a failed run too; one with findings is the review's
        // verdict, which no other harness is asked to better.
        let reading = match Reading::of(&text) {
            Some(reading) => reading,
            None => {
                let failure = Failure::precondition(format!(
                    "the report has no findings ledger and no VERDICT line: {}; read it there",
                    files.report.display()
                ));
                failed(run, &backend.name, failure);
                continue;
            }
        };
        let available = QuotaParams {
            backend: backend.name.clone(),
            quota: QuotaParam::Available,
        };
        // The review is done whether or not this lands; the next run that cools it down
        // records its quota again. The daemon keeps a cooldown another review hit meanwhile.
        let _: Result<QuotaParams, _> = client::call(paths, REVIEW_QUOTA, &available);
        break (text, reading);
    };
    let Some(chosen) = run.chosen.as_ref() else {
        return Err(Failure::precondition(
            "the review ended with no backend named; retry it".to_owned(),
        ));
    };
    let pool = chosen.pool.clone();
    let same_vendor = chosen.same_vendor;
    if same_vendor {
        write(&files.report, &format!("{SAME_VENDOR}\n\n{text}"))?;
    }
    // A fix round is held to its rules: old findings marked, new ones only on the fix's lines.
    let reading = match inputs.open.as_deref() {
        Some(open) => reading.within(open, &Fix::of_diff(&inputs.diff)),
        None => reading,
    };
    let round = review::round(&args.label, args.previous.is_some());
    let mut ledger = json!({
        "label": args.label,
        "round": round,
        "base": args.base,
        "head": inputs.head,
        "backend": pool,
        "verdict": reading.verdict.to_string(),
        "blocking": reading.counts.blocking,
        "advisory": reading.counts.advisory,
        "question": reading.counts.question,
        "findings": reading
            .findings
            .as_ref()
            .map(|findings| findings.iter().map(Finding::to_value).collect::<Vec<_>>()),
    });
    if !run.from.is_empty() {
        ledger["from"] = run.from.clone().into();
    }
    if !run.from.is_empty() || inputs.open.is_some() {
        ledger["fixed"] = reading.fixed.into();
        ledger["still_present"] = reading.still_present.into();
        ledger["dropped"] = reading.dropped.len().into();
        ledger["dropped_findings"] = reading.dropped.iter().map(Finding::to_value).collect();
    }
    write(&files.findings, &format!("{ledger:#}\n"))?;
    run.findings = files.findings.display().to_string();
    let cooled: Vec<Value> = run
        .cooled
        .iter()
        .map(|(name, until)| json!({"backend": name, "until": until.to_string()}))
        .collect();
    let skipped: Vec<Value> = run
        .skipped
        .iter()
        .map(|(name, why)| json!({"backend": name, "reason": why}))
        .collect();
    let failed: Vec<Value> = run
        .failed
        .iter()
        .map(|(name, why)| json!({"backend": name, "reason": why}))
        .collect();
    let mut done = Done::new(
        reading.summary(&args.label, &run.report),
        json!({
            "label": args.label,
            "backend": pool,
            "reviewer": config::cli_name(chosen.cli),
            "model": chosen.model,
            "effort": chosen.effort,
            "tier": tier.as_str(),
            "tier_source": run.tier_source,
            "cooled": cooled,
            "skipped": skipped,
            "failed": failed,
            "same_vendor": same_vendor,
            "eval": args.eval,
            "tokens": run.tokens,
            "trial": run.drawn.as_ref().map(|drawn| &drawn.trial),
            "setting": run.drawn.as_ref().map(|drawn| drawn.setting.to_string()),
            "probability": run.drawn.as_ref().map(|drawn| drawn.probability),
            "ran": run.drawn.as_ref().map(|_| &chosen.setting),
            "verdict": reading.verdict.to_string(),
            "blocking": reading.counts.blocking,
            "advisory": reading.counts.advisory,
            "question": reading.counts.question,
            "fixed": reading.fixed,
            "still_present": reading.still_present,
            "dropped": reading.dropped.len(),
            "report": run.report,
            "findings": run.findings,
            "blocking_findings": reading.blocking_lines(),
        }),
    );
    // Whole: the line names the report, and a shim reads that path.
    done.whole = true;
    done.more = reading.blocking_lines();
    done.notes = std::mem::take(&mut run.notes);
    if reading.verdict == Verdict::Findings {
        done.exit = Exit::NeedsAttention;
        if reading.findings.is_none() {
            // A precondition (docs/review-shim.md): the fix round reads its open findings from
            // the ledger, so findings with none can't carry a round on.
            done.exit = Exit::Precondition;
            done.more = vec![format!(
                "the report has no findings ledger: read its blocking findings in {}",
                run.report
            )];
        }
    }
    run.reading = Some(reading);
    Ok(done)
}

/// The steps the review walks: the one an eval names, else its tier's chain, which starts with the
/// setting its ticket drew when a reviewer trial gave it one.
fn chain(
    args: &Args,
    paths: &Paths,
    setup: &ReviewSetup,
    tier: Tier,
    run: &mut Run,
) -> Result<Vec<Step>, Failure> {
    if let Some(setting) = &args.setting {
        let step = setup
            .named(setting, &AgyModelsCli)
            .map_err(|why| Failure::usage(format!("--setting: {why}")))?;
        return Ok(vec![step]);
    }
    let asked = Ask {
        lead: Lead::of(&args.label, &args.asked(), args.previous.is_some()),
        repo: &run.repo,
        tier,
        issue: review::ticket_issue(&run.follow_up, &run.spec_issue),
    };
    match reviewer_trial::drawn(&asked, paths, setup, &AgyModelsCli) {
        Ok(Some((drawn, step))) => {
            run.drawn = Some(drawn);
            Ok(setup.chain_from(tier, step))
        }
        Ok(None) => Ok(setup.chain(tier).to_vec()),
        Err(why) => {
            run.notes
                .push(format!("no reviewer drawn, the default runs: {why}"));
            Ok(setup.chain(tier).to_vec())
        }
    }
}

/// Refuses a change to a screen that the evidence names no image of. The base commit's
/// [`config::REPO_FILE`] says which paths are screens; one that can't be read checks nothing and
/// says so, as else no review of the change that repairs it could run.
fn looked_at(repo: &impl Repo, inputs: &Inputs, notes: &mut Vec<String>) -> Result<(), Failure> {
    let mut settings = None;
    for name in [config::REPO_FILE, config::OLD_REPO_FILE] {
        let text = repo.text(&inputs.base_commit, name).map_err(git_failed)?;
        if let Some(text) = text {
            settings = Some((name, text));
            break;
        }
    }
    let Some((name, text)) = settings else {
        return Ok(());
    };
    let screens = config::repo_screens(&text).unwrap_or_else(|why| {
        notes.push(format!(
            "changed screens not checked: the base's {name}: {why}"
        ));
        Screens::default()
    });
    let mut changed = Vec::new();
    for change in inputs.whole.iter().filter(|c| screens.holds(&c.path)) {
        // Nobody can look at a screen the change deletes.
        if repo
            .text(&inputs.head, &change.path)
            .map_err(git_failed)?
            .is_some()
        {
            changed.push(change.path.as_str());
        }
    }
    let file = evidence_file(repo)?;
    let evidence = inputs.evidence.as_ref().map_or("", |(_, text)| text);
    let top = repo.toplevel().map_err(git_failed)?;
    let is_there = |image: &str| top.join(expand_home(image)).is_file();
    screens::looked_at(&changed, evidence, &file.display().to_string(), is_there)
        .map_err(Failure::usage)
}

/// Where the evidence is: [`EVIDENCE`], or [`OLD_EVIDENCE`] when only that is there.
fn evidence_file(repo: &impl Repo) -> Result<PathBuf, Failure> {
    let dir = repo.git_dir().map_err(git_failed)?;
    Ok(renamed(&dir, EVIDENCE, OLD_EVIDENCE))
}

/// The reviewer skill the prompt carries: the caller's, which must be readable, else the default
/// when it is there.
fn skill(args: &Args) -> Result<Option<String>, Failure> {
    match &args.skill {
        Some(named) => read_given("reviewer skill", named).map(Some),
        None => Ok(default_skill()),
    }
}

/// The reviewer skill a review carries when its caller names none.
pub fn default_skill() -> Option<String> {
    at_home(DEFAULT_SKILL)
}

/// The reviewer rules a review on `harness` goes by.
pub fn rules_of(harness: &str) -> Option<String> {
    at_home(if harness == config::cli_name(Cli::Agy) {
        AGY_STEERING
    } else {
        DEFAULT_STEERING
    })
}

/// The text of the file `path` in the home folder, when it is there.
fn at_home(path: &str) -> Option<String> {
    let home = PathBuf::from(env::var_os("HOME")?);
    fs::read_to_string(home.join(path)).ok()
}

/// The pools a run may still be granted, in the chain's order: each with a step not yet
/// spent, none it skipped, and none it cooled down while another is left. The daemon decides
/// whether a cooled one's reset has come.
fn candidates(backends: &[Backend], chain: &[Step], spent: &[bool], run: &Run) -> Vec<usize> {
    let skipped = |index: usize| {
        run.skipped
            .iter()
            .chain(&run.failed)
            .any(|(name, _)| *name == backends[index].name)
    };
    let cooled = |index: usize| {
        run.cooled
            .iter()
            .any(|(name, _)| *name == backends[index].name)
    };
    let mut pools: Vec<usize> = Vec::new();
    for (at, step) in chain.iter().enumerate() {
        let open = !spent[at] || cooled(step.backend);
        if open && !skipped(step.backend) && !pools.contains(&step.backend) {
            pools.push(step.backend);
        }
    }
    if pools.iter().all(|&index| cooled(index)) {
        return pools;
    }
    pools.into_iter().filter(|&index| !cooled(index)).collect()
}

/// Refuses a timeout too long to wait on: the wait would have no deadline.
fn bounded(timeout: Option<Duration>, backends: &[Backend]) -> Result<(), Failure> {
    let limit = Duration::from_secs(MAX_TIMEOUT_S);
    if let Some(timeout) = timeout.filter(|timeout| *timeout > limit) {
        return Err(Failure::usage(format!(
            "--timeout {} is longer than a week; give at most {MAX_TIMEOUT_S}",
            timeout.as_secs()
        )));
    }
    match backends.iter().find(|backend| backend.timeout > limit) {
        Some(backend) if timeout.is_none() => Err(Failure::precondition(format!(
            "backend {} has a timeout of {}s, longer than a week; set at most {MAX_TIMEOUT_S} in the gantry config",
            backend.name,
            backend.timeout.as_secs()
        ))),
        _ => Ok(()),
    }
}

/// Records a harness's failed or timed-out run: the review goes on to the next harness, and
/// says on stderr why this one was left; the failure is the review's own if none is left.
fn failed(run: &mut Run, backend: &str, failure: Failure) {
    let note = format!("{backend} failed: {}", failure.message);
    run.notes.push(note.clone());
    run.failed
        .push((backend.to_owned(), failure.message.clone()));
    run.last_failure = Some(LastFailure {
        note,
        failure,
        refused: false,
        chosen: run.chosen.clone(),
        tokens: run.tokens,
        report: run.report.clone(),
        stream: run.stream.clone(),
    });
}

/// Cools `backend` down until its `reset`, in the daemon and in the run's record: a limit
/// `shown_in_usage` lifts once the harness's usage reads room again. It asks on a connection of
/// its own, as the daemon that granted the slot may have stopped while the reviewer ran.
fn cool(
    paths: &Paths,
    run: &mut Run,
    backend: &str,
    reset: Reset,
    shown_in_usage: bool,
) -> Result<(), Failure> {
    let now = clock::now();
    let until = reset.until(now, clock::utc_offset(now));
    let cooling = QuotaParams {
        backend: backend.to_owned(),
        quota: QuotaParam::Cooling {
            until: until.unix_millis(),
            shown_in_usage,
        },
    };
    let _: QuotaParams = client::call(paths, REVIEW_QUOTA, &cooling)?;
    run.cooled.push((backend.to_owned(), until));
    Ok(())
}

/// What the bundle holds, read from the repo and the files the caller named. A text the
/// bundle names comes with its name.
struct Inputs {
    base_commit: String,
    head: String,
    commits: String,
    diff_stat: String,
    diff: String,
    /// The whole diff's files, from the base, whatever the round: what the tier is read from.
    whole: Vec<tier::Change>,
    /// On a fix round, what the previous round's ledger gave: the head it reviewed, where the
    /// diff starts, when that is on this branch.
    from: Option<String>,
    /// On a fix round, the previous round's open findings, from its findings ledger.
    open: Option<Vec<Finding>>,
    /// Why this fix round reviews the whole diff after all.
    notes: Vec<String>,
    spec: Option<(String, String)>,
    previous: Option<(String, String)>,
    /// The Markdown files this round's diff touches: each one's path and its text, none when
    /// it is too long to carry.
    docs: Vec<(String, Option<String>)>,
    standards: Option<(String, String, Standing)>,
    evidence: Option<(String, String)>,
}

impl Inputs {
    /// Gathers the inputs, refusing an unknown base or an empty diff before anything runs.
    fn gather(
        repo: &impl Repo,
        args: &Args,
        previous: Option<&Path>,
        files: &Files,
    ) -> Result<Inputs, Failure> {
        let base = &args.base;
        let base_commit = repo.commit(base).map_err(git_failed)?.ok_or_else(|| {
            Failure::usage(format!("unknown ref: {base}; name a branch, tag or commit"))
        })?;
        // Named once: a commit made while the review is prepared is the next round's.
        let head = repo.commit("HEAD").map_err(git_failed)?.unwrap_or_default();
        let mut notes = Vec::new();
        let report = previous;
        let previous = report
            .map(|path| {
                Ok((
                    path.display().to_string(),
                    read_given("previous report", path)?,
                ))
            })
            .transpose()?;
        let Continued { head: from, open } = match report {
            Some(previous) => fix_start(repo, args, previous, files, &mut notes)?,
            None => Continued::default(),
        };
        let since = from.as_deref().unwrap_or(base.as_str());
        let diff = repo.diff(since, &head, DIFF_CONTEXT).map_err(git_failed)?;
        let touched = tier::numstat(&repo.numstat(since, &head).map_err(git_failed)?);
        if diff.is_empty() && touched.is_empty() {
            return Err(Failure::usage(match &from {
                Some(from) => format!(
                    "no committed changes since the previous review's head {} (commit the fix first)",
                    short(from)
                ),
                None => format!("no committed changes since {base} (commit first)"),
            }));
        }
        let whole = match from {
            Some(_) => tier::numstat(&repo.numstat(base, &head).map_err(git_failed)?),
            None => touched.clone(),
        };
        let spec = match args.spec.as_deref().filter(|spec| *spec != "none") {
            Some(spec) => fetch_spec(spec, &files.spec, &mut notes)?,
            None => None,
        };
        let mut docs = Vec::new();
        for change in touched.iter().filter(|c| c.path.ends_with(".md")) {
            // None is a doc the change deletes.
            if let Some(text) = repo.text(&head, &change.path).map_err(git_failed)? {
                let short = text.len() < DOC_BYTES;
                docs.push((change.path.clone(), short.then_some(text)));
            }
        }
        let standards = standards(repo, &base_commit, &head)?;
        let evidence = evidence_file(repo)?;
        let evidence = fs::read_to_string(&evidence)
            .ok()
            .filter(|text| !text.trim().is_empty())
            .map(|text| (evidence.display().to_string(), text));
        if let Some((_, text)) = &evidence {
            write(&files.evidence, text)?;
        }
        Ok(Inputs {
            base_commit,
            commits: repo.commits(since, &head).map_err(git_failed)?,
            diff_stat: repo.diff_stat(since, &head).map_err(git_failed)?,
            head,
            diff,
            whole,
            from,
            open,
            notes,
            spec,
            previous,
            docs,
            standards,
            evidence,
        })
    }

    fn bundle<'a>(&'a self, args: &'a Args, repo: &'a str, tier: Tier) -> Bundle<'a> {
        let part = |(name, text): &'a (String, String)| Part { name, text };
        Bundle {
            label: &args.label,
            repo,
            round: review::round(&args.label, args.previous.is_some()),
            tier: tier.as_str(),
            base: &args.base,
            base_commit: &self.base_commit,
            head: &self.head,
            fix_from: self.from.as_deref(),
            open: self.open.as_deref(),
            commits: &self.commits,
            diff_stat: &self.diff_stat,
            diff: &self.diff,
            spec: self.spec.as_ref().map(part),
            previous: self.previous.as_ref().map(part),
            docs: self
                .docs
                .iter()
                .map(|(name, text)| match text {
                    Some(text) => Doc::Whole(Part { name, text }),
                    None => Doc::TooLong(name),
                })
                .collect(),
            standards: self
                .standards
                .as_ref()
                .map(|(name, text, standing)| (Part { name, text }, *standing)),
            evidence: self.evidence.as_ref().map(part),
        }
    }
}

/// The standards that judge the change up to `head`: the first of [`STANDARDS`] the base commit
/// has, or, where it has none, the first the change adds. A file the working tree alone holds is
/// neither.
fn standards(
    repo: &impl Repo,
    base_commit: &str,
    head: &str,
) -> Result<Option<(String, String, Standing)>, Failure> {
    let text = |rev: &str, name: &str| {
        let text = repo.text(rev, name).map_err(git_failed)?;
        Ok::<_, Failure>(text.filter(|text| !text.is_empty()))
    };
    let fork = repo.fork(base_commit).map_err(git_failed)?;
    let edited = |name: &str| Ok::<_, Failure>(text(&fork, name)? != text(head, name)?);
    for name in STANDARDS {
        if let Some(base) = text(base_commit, name)? {
            let standing = if edited(name)? {
                Standing::Edited
            } else {
                Standing::Base
            };
            return Ok(Some((name.to_owned(), base, standing)));
        }
    }
    for name in STANDARDS {
        if let Some(added) = text(head, name)?
            && edited(name)?
        {
            return Ok(Some((name.to_owned(), added, Standing::Proposed)));
        }
    }
    Ok(None)
}

/// The follow-up issue the caller named, as gh is asked for it, and its URL: an issue ref
/// gh can view; none without `--follow-up`.
fn follow_up(args: &Args) -> Result<Option<(String, String)>, Failure> {
    let Some(named) = args.follow_up.as_deref() else {
        return Ok(None);
    };
    let issue = review::issue_ref(named).ok_or_else(|| {
        Failure::usage(format!(
            "--follow-up names an issue (#12, 12, owner/repo#12 or an issue URL), got: {named}"
        ))
    })?;
    let url = Gh.issue_url(&issue).map_err(|e| {
        Failure::usage(format!(
            "could not fetch follow-up issue {named} with gh: {e}; file it first (gh issue create), then name it"
        ))
    })?;
    // One issue has one URL, however the follow-up and the spec spell it.
    if let Some(spec) = args.spec.as_deref().and_then(review::issue_ref) {
        let spec_url = Gh.issue_url(&spec).map_err(|e| {
            Failure::usage(format!(
                "could not fetch the spec's issue {spec} with gh: {e}; check gh auth status and the spec's issue ref, then run the review again"
            ))
        })?;
        if spec_url == url {
            return Err(Failure::usage(format!(
                "--follow-up names the new issue filed for what is still open, not the ticket under review ({named})"
            )));
        }
    }
    Ok(Some((issue, url)))
}

/// The follow-up issue round 1 named, for a later round, which is not told of it: a prefix's
/// rounds share their ticket. Empty for a round 1, an eval or a review on its own.
fn round_1s_follow_up(args: &Args, paths: &Paths, repo: &str) -> Result<String, Failure> {
    let prefix = Place::of(&args.label).prefix();
    let later = review::round(&args.label, args.previous.is_some()) > 1;
    let Some(prefix) = prefix.filter(|_| later && !args.eval) else {
        return Ok(String::new());
    };
    let first = reviewer_trial::round_1(paths, repo, prefix).map_err(Failure::precondition)?;
    let follow_up = first.as_ref().and_then(|event| event["follow_up"].as_str());
    Ok(follow_up.unwrap_or_default().to_owned())
}

/// A review the event ledger holds, as `held` reads it.
struct Logged {
    label: String,
    base: String,
    base_commit: String,
    head: String,
    branch: String,
    /// The files its diff changed, as the event lists them.
    files: String,
    /// The path of its report.
    report: String,
    /// The issues it was for: its spec's, its follow-up's, and the spec it saved (an event
    /// older than `spec_issue` names only the file a fetched issue was saved to).
    issues: [String; 3],
}

/// An issue a past review was for: a ref gh can view, or the text of the spec file an older
/// event saved a fetched issue to.
#[derive(Clone, PartialEq)]
enum Named {
    Ref(String),
    Saved(String),
}

/// Logs the `escalation` event of an `--escalation` round of `prefix`, the event the lead
/// used to log before re-dispatching the ticket, unless the ledger holds one by now: `held`
/// read it while preparing the round, and the lead may have logged one since. The daemon
/// checks and appends under one lock, so the prefix never gets two.
fn escalated(label: &str, paths: &Paths, repo: &str, prefix: &str) -> Result<(), Failure> {
    let pairs = [
        format!("repo={repo}"),
        format!("prefix={prefix}"),
        format!("ticket={prefix}"),
        format!("label={label}"),
    ];
    log::land_once_by(paths, "escalation", &pairs, &["repo", "prefix"])
        .map(drop)
        .map_err(|e| {
            Failure::new(
                e.exit,
                format!(
                    "cannot log the escalation event for {prefix}: {}; run {label} again",
                    e.message
                ),
            )
        })
}

/// The paths of `changes` as a review's event lists them.
fn file_list(changes: &[tier::Change]) -> String {
    changes
        .iter()
        .map(|change| change.path.as_str())
        .collect::<Vec<_>>()
        .join(",")
}

/// The event ledger's text, empty while there is none.
pub fn ledger_text(events: &Path) -> Result<String, Failure> {
    // A ledger that is no file (a device) holds no reviews, and reading one may never end.
    let text = match fs::metadata(events).map(|meta| meta.is_file()) {
        Ok(true) => fs::read_to_string(events),
        Ok(false) => Ok(String::new()),
        Err(e) => Err(e),
    };
    match text {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        text => text.map_err(|e| {
            Failure::precondition(format!(
                "cannot read the event ledger {}: {e}; check GANTRY_STATE",
                events.display()
            ))
        }),
    }
}

/// Holds the review to what the event ledger says of this repo's reviews: a round past the
/// cap needs an `escalation` event, the lead's or the one `--escalation` logs (the prefix it
/// returns), and a new round 1 or a standalone review may not re-review work a prefix
/// reviewed to its cap. The same work is the same head, or the same tree reviewed from the
/// same base commit (a commit that changes nothing).
fn held(
    repo: &impl Repo,
    args: &Args,
    name: &str,
    events: &Path,
    follow_up: Option<&(String, String)>,
) -> Result<Option<String>, Failure> {
    let text = ledger_text(events)?;
    // The ledger logs a value of digits (a repo, a prefix, a short sha) as a number.
    let field = |event: &Value, key: &str| match &event[key] {
        Value::String(text) => Some(text.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    };
    let mut reviews: Vec<Logged> = Vec::new();
    let mut escalated: Vec<String> = Vec::new();
    for event in text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
    {
        if field(&event, "repo").as_deref() != Some(name) {
            continue;
        }
        match event["type"].as_str() {
            Some("review") if event["outcome"] == "ok" => {
                if let (Some(label), Some(head)) = (field(&event, "label"), field(&event, "head"))
                    && !head.is_empty()
                {
                    let base = field(&event, "base").unwrap_or_default();
                    let base_commit = field(&event, "base_commit").unwrap_or_default();
                    let [spec_issue, follow_up, spec] = ["spec_issue", "follow_up", "spec"]
                        .map(|key| field(&event, key).unwrap_or_default());
                    // The saved spec stands in for the issue only where the event names none.
                    let spec = if spec_issue.is_empty() {
                        spec
                    } else {
                        String::new()
                    };
                    reviews.push(Logged {
                        label,
                        base,
                        base_commit,
                        head,
                        branch: field(&event, "branch").unwrap_or_default(),
                        files: field(&event, "files").unwrap_or_default(),
                        report: field(&event, "report").unwrap_or_default(),
                        issues: [spec_issue, follow_up, spec],
                    });
                }
            }
            Some("escalation") => escalated.extend(field(&event, "prefix")),
            _ => {}
        }
    }
    let history = History {
        repo: name,
        reviews: reviews
            .iter()
            .map(|logged| Past {
                label: &logged.label,
                base: &logged.base,
                base_commit: &logged.base_commit,
                head: &logged.head,
                branch: &logged.branch,
                files: &logged.files,
            })
            .collect(),
        escalated: escalated.iter().map(String::as_str).collect(),
    };
    let head = repo.commit("HEAD").map_err(git_failed)?.unwrap_or_default();
    let tree = repo.tree("HEAD").map_err(git_failed)?;
    let base = repo.commit(&args.base).map_err(git_failed)?;
    let patch: RefCell<Option<String>> = RefCell::new(None);
    let changed: RefCell<Option<String>> = RefCell::new(None);
    // A lookup git fails (a timeout) refuses the review: it cannot tell new work from capped.
    let lost = Cell::new(false);
    let lookup = |found: Result<Option<String>, GitError>| {
        found.map_err(|e| {
            lost.set(true);
            e.to_string()
        })
    };
    // The same work is the same head; or the same tree from the same base commit, however the
    // base is spelled (an event older than `base_commit` has only the name, read as the commit
    // it names now); or the same patch on any base. A past head or base git no longer has
    // is other work.
    let same = |past: &Past<'_>| -> Result<bool, String> {
        if head.starts_with(past.head) {
            return Ok(true);
        }
        let Some(base) = &base else {
            return Ok(false);
        };
        let Some(past_head) = lookup(repo.commit(past.head))? else {
            return Ok(false);
        };
        let past_base = match past.base_commit {
            "" if past.base == args.base => Some(base.clone()),
            "" => lookup(repo.commit(past.base))?,
            from => lookup(repo.commit(from))?,
        };
        let Some(past_base) = past_base else {
            return Ok(false);
        };
        if past_base == *base && tree.is_some() && lookup(repo.tree(&past_head))? == tree {
            return Ok(true);
        }
        // A patch names the files it changes, so a review that logged other files cannot have
        // seen this one, and its diff need not be run. That takes an event whose files are
        // those of `base_commit...head`, and none quoted, as gantry once logged some names.
        if !past.base_commit.is_empty() && !past.files.is_empty() && !past.files.contains('"') {
            if changed.borrow().is_none() {
                let numstat = lookup(repo.numstat(base, "HEAD").map(Some))?;
                *changed.borrow_mut() = numstat.map(|text| file_list(&tier::numstat(&text)));
            }
            if changed.borrow().as_deref() != Some(past.files) {
                return Ok(false);
            }
        }
        if patch.borrow().is_none() {
            let current = lookup(repo.patch(base, "HEAD").map(Some))?;
            *patch.borrow_mut() = current;
        }
        let current = patch.borrow();
        let current = current.as_deref().unwrap_or_default();
        Ok(!current.is_empty()
            && lookup(repo.patch(&past_base, &past_head).map(Some))?.as_deref() == Some(current))
    };
    let refused = |e: String| {
        if lost.get() {
            Failure::precondition(e)
        } else {
            Failure::usage(e)
        }
    };
    let escalate = review::hold(&args.label, &args.asked(), &history, |past| same(past))
        .map_err(refused)?
        .map(str::to_owned);
    if args.standalone {
        // The report given is a past review's when the ledger names its path, or when it reads
        // the same as that review's report (a copy under another name), a capped prefix's
        // before any other; else its file name names its label.
        let previous = args.previous.as_ref().and_then(|given| {
            let path = given.display().to_string();
            let text = fs::read(given).ok().filter(|text| !text.is_empty());
            let found: Vec<&str> = reviews
                .iter()
                .rev()
                .filter(|logged| {
                    !logged.report.is_empty()
                        && (logged.report == path
                            || text.is_some() && fs::read(&logged.report).ok() == text)
                })
                .map(|logged| logged.label.as_str())
                .collect();
            let capped = |label: &str| Place::of(label).prefix().is_some_and(|p| history.capped(p));
            found
                .iter()
                .find(|label| capped(label))
                .or(found.first())
                .map(|label| (*label).to_owned())
                .or_else(|| {
                    given
                        .file_stem()
                        .map(|stem| stem.to_string_lossy().into_owned())
                })
        });
        let branch = repo.branch().map_err(git_failed)?;
        let holds = |rev: &str, commit: &str| {
            repo.holds(rev, commit).map_err(|e| {
                lost.set(true);
                e.to_string()
            })
        };
        // Tied work runs on from what the capped review reviewed: from its head or a commit of
        // the branch it ran on that holds it; on that branch, whatever it holds now (an amend
        // drops the head); or on a branch that holds its head when the base does not.
        let tied = |past: &Past<'_>| -> Result<Option<Tie>, String> {
            // The base's own branch is where the work goes, not the work.
            let on_branch = !branch.is_empty() && branch == past.branch && past.branch != args.base;
            // A head git no longer has (a rewrite, then a prune) leaves only the branch's name.
            let Some(past_head) = lookup(repo.commit(past.head))? else {
                return Ok(on_branch.then_some(Tie::Branch));
            };
            let Some(base) = &base else {
                return Ok((on_branch || holds("HEAD", &past_head)?).then_some(Tie::Branch));
            };
            let later =
                !past.branch.is_empty() && holds(base, &past_head)? && holds(past.branch, base)?;
            if *base == past_head || later {
                return Ok(Some(Tie::Base));
            }
            if on_branch {
                return Ok(Some(Tie::Branch));
            }
            Ok((!holds(base, &past_head)? && holds("HEAD", &past_head)?).then_some(Tie::Branch))
        };
        review::hold_standalone(&args.label, previous.as_deref(), &history, tied)
            .map_err(refused)?;
    }
    // A follow-up is a new issue: never the ticket a capped prefix reviewed this work for.
    let Some((followed, url)) = follow_up else {
        return Ok(escalate);
    };
    let named = args.follow_up.as_deref().unwrap_or_default();
    // A prefix's rounds share its issue, which round 1 alone may name as the follow-up.
    let issues_of = |prefix: &str| -> Vec<Named> {
        let mut found: Vec<Named> = Vec::new();
        for logged in &reviews {
            if Place::of(&logged.label).prefix() != Some(prefix) {
                continue;
            }
            for named in logged.issues.iter().filter(|named| !named.is_empty()) {
                let issue = review::issue_ref(named)
                    .map(|_| Named::Ref(named.clone()))
                    .or_else(|| {
                        // A spec file gone from disk names no issue any more.
                        let path = Path::new(named.as_str());
                        let small = fs::metadata(path)
                            .is_ok_and(|meta| meta.is_file() && meta.len() < 1 << 20);
                        small
                            .then(|| fs::read_to_string(path).ok())
                            .flatten()
                            .map(Named::Saved)
                    });
                if let Some(issue) = issue
                    && !found.contains(&issue)
                {
                    found.push(issue);
                }
            }
        }
        found
    };
    let mut checked: Vec<Named> = Vec::new();
    // The follow-up as gh gives it, to set beside a saved spec: fetched once, when one is.
    let mut fetched: Option<String> = None;
    for past in &history.reviews {
        let Some(prefix) = Place::of(past.label).prefix() else {
            continue;
        };
        if !history.capped(prefix) {
            continue;
        }
        let unchecked: Vec<Named> = issues_of(prefix)
            .into_iter()
            .filter(|issue| !checked.contains(issue))
            .collect();
        if unchecked.is_empty() {
            continue;
        }
        let spent = same(past).map_err(|e| {
            refused(format!(
                "{}: cannot tell whether {} reviewed this work: {e}; run the review again once git answers",
                args.label, past.label
            ))
        })?;
        if !spent {
            continue;
        }
        for issue in unchecked {
            checked.push(issue.clone());
            let reused = match &issue {
                Named::Ref(issue) => {
                    let Some(asked) = review::issue_ref(issue) else {
                        continue;
                    };
                    let past_url = Gh.issue_url(&asked).map_err(|e| {
                        Failure::usage(format!(
                            "could not fetch {issue}, the issue {prefix} reviewed, with gh: {e}; check gh auth status, then run the review again"
                        ))
                    })?;
                    past_url == *url
                }
                // A saved heading names a number but no repo: the follow-up is that issue only
                // if gh gives it as the same issue.
                Named::Saved(text) => {
                    if fetched.is_none() {
                        fetched = Some(Gh.issue(followed).map_err(|e| {
                            Failure::usage(format!(
                                "could not fetch follow-up issue {named} with gh: {e}; check gh auth status, then run the review again"
                            ))
                        })?);
                    }
                    review::saved_issue_is(text, fetched.as_deref().unwrap_or_default())
                }
            };
            if reused {
                return Err(Failure::usage(format!(
                    "--follow-up names the new issue filed for what is still open, not the ticket {prefix} reviewed ({named})"
                )));
            }
        }
    }
    Ok(escalate)
}

/// The report a fix round continues: the caller's, else, for round N > 1 and the light review,
/// the round before it in this repo's reviews. A round whose round before has no report is
/// refused, never reviewed fresh. The light review runs once.
fn previous_report(args: &Args, files: &Files) -> Result<Option<PathBuf>, Failure> {
    let place = Place::of(&args.label);
    if matches!(place, Place::Light { .. }) && files.findings.is_file() {
        return Err(Failure::usage(format!(
            "{} has run, and the light review is the last: report what is still open as open in your final report",
            args.label
        )));
    }
    if let Some(given) = &args.previous {
        return Ok(Some(given.clone()));
    }
    let Some(before) = place.previous() else {
        return Ok(None);
    };
    let report = files.dir.join(format!("{before}.md"));
    if report.is_file() {
        return Ok(Some(report));
    }
    Err(Failure::usage(format!(
        "{} continues {before}, which has no report at {}: run {before} first, or pass its report as the previous report",
        args.label,
        report.display()
    )))
}

/// Where a fix round's diff starts: the head the previous round reviewed, when that is on
/// this branch, and the open findings it carries. Its findings ledger (`.findings.json`) names it with the open findings;
/// review.sh's ledger (`.ledger.json`, which only reviews of an earlier gantry left) or the
/// last ok `review` event of that report name it alone. Otherwise the round reviews the whole
/// diff, and says why in `notes`.
fn fix_start(
    repo: &impl Repo,
    args: &Args,
    previous: &Path,
    files: &Files,
    notes: &mut Vec<String>,
) -> Result<Continued, Failure> {
    let read = |extension: &str| {
        fs::read_to_string(previous.with_extension(extension))
            .ok()
            .and_then(|text| Previous::of_ledger(&text))
    };
    let logged = || {
        let report = previous.display().to_string();
        let ledger = fs::read_to_string(&files.events).ok()?;
        ledger
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|event| {
                event["type"] == "review"
                    && event["report"] == report.as_str()
                    && event["outcome"] == "ok"
            })
            // The ledger logs an all-digit short sha as a number.
            .filter_map(|event| match &event["head"] {
                Value::String(head) => Some(head.clone()),
                Value::Number(head) => Some(head.to_string()),
                _ => None,
            })
            .rfind(|head| !head.is_empty())
            .map(|head| Previous { head, open: None })
    };
    let named = read("findings.json")
        .or_else(|| read("ledger.json"))
        .or_else(logged);
    let (head, open) = match named {
        Some(named) => match repo.commit(&named.head).map_err(git_failed)? {
            Some(head) if repo.is_ancestor(&head).map_err(git_failed)? => (Some(head), named.open),
            _ => (None, named.open),
        },
        None => (None, None),
    };
    if head.is_none() {
        notes.push(format!(
            "no reviewed head for {} on this branch; round {} reviews the whole diff",
            previous.display(),
            review::round(&args.label, true)
        ));
    }
    Ok(Continued { head, open })
}

/// What a fix round continues from the round before: the head that round reviewed, where the
/// diff starts when it is on this branch, and its open findings, which carry over either way,
/// so a round on a new branch still marks them.
#[derive(Default)]
struct Continued {
    head: Option<String>,
    open: Option<Vec<Finding>>,
}

/// The files of one review, in `<state>/reviews/<repo>/`, an eval's in its `eval/`.
struct Files {
    bundle: PathBuf,
    /// An issue ref's spec, as fetched.
    spec: PathBuf,
    prompt: PathBuf,
    report: PathBuf,
    /// The findings ledger read from the report.
    findings: PathBuf,
    /// The builder's evidence, as the bundle carried it.
    evidence: PathBuf,
    /// The event ledger, where a fix round may find the head its previous round reviewed.
    events: PathBuf,
    dir: PathBuf,
    label: String,
}

impl Files {
    fn new(paths: &Paths, repo: &str, args: &Args) -> Result<Files, Failure> {
        let label = &args.label;
        let mut dir = paths.state.join("reviews").join(repo);
        if args.eval {
            // A folder down, where factory-stats takes no run record for a session.
            dir.push("eval");
        }
        fs::create_dir_all(&dir).map_err(|e| {
            Failure::precondition(format!(
                "cannot create {}: {e}; check GANTRY_STATE",
                dir.display()
            ))
        })?;
        let file = |ext: &str| dir.join(format!("{label}.{ext}"));
        Ok(Files {
            bundle: file("bundle.md"),
            spec: file("spec.md"),
            prompt: file("prompt"),
            report: file("md"),
            findings: file("findings.json"),
            evidence: file("evidence.md"),
            events: paths.state.join("events.jsonl"),
            dir: dir.clone(),
            label: label.to_owned(),
        })
    }

    /// A backend's event stream, by the extension it names: Codex's is `.jsonl`, which
    /// factory-stats reads.
    fn stream(&self, extension: &str) -> PathBuf {
        self.dir.join(format!("{}.{extension}", self.label))
    }

    /// Removes what an earlier run under the same label left in the report, the findings
    /// ledger and this backend's `stream`, so nothing stale is read.
    fn clear_outputs(&self, stream: &Path) -> Result<(), Failure> {
        // review.sh's ledger of an earlier run would name its head to the next fix round.
        let old = self.report.with_extension("ledger.json");
        for path in [&self.report, stream, &self.findings, &old] {
            match fs::remove_file(path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => {
                    return Err(Failure::precondition(format!(
                        "cannot remove the stale {}: {e}; remove it by hand",
                        path.display()
                    )));
                }
                _ => {}
            }
        }
        Ok(())
    }
}

/// The spec's name for the prompt and its text. An issue ref is fetched with gh and saved to
/// `saved`, since the reviewer's sandbox has no network; anything else names a file. A path
/// with no file there, or an empty one, is no spec, as review.sh had it: the review goes on
/// and says so in `notes`.
fn fetch_spec(
    spec: &str,
    saved: &Path,
    notes: &mut Vec<String>,
) -> Result<Option<(String, String)>, Failure> {
    let Some(issue) = review::issue_ref(spec) else {
        let path = Path::new(spec);
        if !path.is_file() || fs::metadata(path).is_ok_and(|meta| meta.len() == 0) {
            notes.push(format!(
                "spec {spec} is no file with text; the review has no spec"
            ));
            return Ok(None);
        }
        return Ok(Some((spec.to_owned(), read_given("spec", path)?)));
    };
    let text = Gh.issue(&issue).map_err(|e| {
        Failure::usage(format!(
            "could not fetch spec {spec} with gh: {e}; check gh auth status, or pass the spec as a file"
        ))
    })?;
    write(saved, &text)?;
    Ok(Some((saved.display().to_string(), text)))
}

/// Reads a file the caller named, refusing with exit 2 when it can't be read.
fn read_given(what: &str, path: &Path) -> Result<String, Failure> {
    fs::read_to_string(path).map_err(|e| {
        Failure::usage(format!(
            "cannot read the {what} {}: {e}; pass a readable file",
            path.display()
        ))
    })
}

fn write(path: &Path, text: &str) -> Result<(), Failure> {
    fs::write(path, text).map_err(|e: io::Error| {
        Failure::precondition(format!(
            "cannot write {}: {e}; check the disk and GANTRY_STATE",
            path.display()
        ))
    })
}

/// The failure a backend's error is: a timeout exits 124, anything else 3. The line starts
/// `<backend> <what happened>` (`codex exited 1`), which factory-stats' classifier reads.
fn reviewer_failed(reviewer: &dyn Reviewer, e: &ReviewerError, stream: &Path) -> Failure {
    let exit = match e {
        ReviewerError::TimedOut(_) => Exit::Timeout,
        _ => Exit::Precondition,
    };
    let next = match e {
        ReviewerError::Start(_) => {
            format!("check that {} is installed and on PATH", reviewer.name())
        }
        ReviewerError::Checkout(_) => "check the repository and its worktrees".to_owned(),
        ReviewerError::TimedOut(_) => format!(
            "its process group was killed; see {}, then retry or raise --timeout",
            stream.display()
        ),
        _ => format!("see {}", stream.display()),
    };
    Failure::new(exit, format!("{} {e}; {next}", reviewer.name()))
}

fn git_failed(e: GitError) -> Failure {
    Failure::precondition(format!("{e}; check the repository"))
}
