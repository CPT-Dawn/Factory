//! `gantry trial admit`: the one replay a model passes before it touches real work (spec #378), and
//! the daemon's daily look for models no harness listed before.
//!
//! The case set is another repo's private work: its answers stay in `<state>/trials/`, a replayed
//! review logs no event, and the one event of a replay counts cases without naming them.

use std::env;
use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use gantry_adapters::git::{GitRepo, Repo};
use gantry_adapters::process;
use gantry_adapters::question;
use gantry_adapters::reviewer::{AgyModels, AgyModelsCli, ReviewerError, home_of};
use gantry_core::exit::Exit;
use gantry_core::replay::{self, Answer, Case, Model, Pair, Use};
use gantry_core::status::ClaudeState;
use gantry_core::tier::Tier;
use gantry_core::trial::{Role, Setting, Trial, builder_default};
use gantry_core::usage::{UsageReading, WindowKind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::client;
use crate::clock;
use crate::config::{self, ReviewSetup};
use crate::doctor;
use crate::log;
use crate::output::{Done, Failure};
use crate::paths::{Paths, look_every};
use crate::protocol::{
    CLAUDE_QUOTA, CODEX_QUOTA, ClaudeQuotaParams, ClaudeVerdict, CodexQuotaParams, CodexVerdict,
};
use crate::review;
use crate::whole;

/// The share of a 5-hour window, in percent, from which a replay leaves the rest to real work.
const HALF: u32 = 50;

/// The config's case set, and the repo its commits are in.
fn case_set(paths: &Paths) -> Result<(Vec<Case>, PathBuf), Failure> {
    let set = config::replay(paths)?.ok_or_else(|| {
        Failure::precondition(format!(
            "no case set is configured; name its cases and repo under [replay] in {}",
            paths.config_file().display()
        ))
    })?;
    let cases = fs::read_to_string(&set.cases)
        .map_err(|e| e.to_string())
        .and_then(|text| replay::cases(&text))
        .map_err(|e| {
            Failure::precondition(format!(
                "cannot read the case set {}: {e}; fix it or [replay] in the config",
                set.cases.display()
            ))
        })?;
    Ok((cases, set.repo))
}

/// `gantry trial admit`: replays the case set on `candidate` until its result stands.
pub fn admit(candidate: &Setting) -> Result<Done, Failure> {
    let paths = Paths::from_env()?;
    let (cases, repo) = case_set(&paths)?;
    let unknown = |case: &Case| Pair {
        defect: case.defect.is_some(),
        default: None,
        candidate: None,
    };
    let pairs: Vec<Pair> = cases.iter().map(unknown).collect();
    if replay::passes(&pairs).is_some() {
        return Err(Failure::precondition(
            "the case set has too few cases for any model to fail; add known defects",
        ));
    }
    process::end_with_this_process()
        .map_err(|e| Failure::precondition(format!("cannot watch for signals: {e}; retry")))?;
    let _alone = alone(&paths)?;
    let setup = config::review_setup_checked(&paths, &AgyModelsCli)?;
    let trials = config::trials(&paths)?;
    let defaults = cases
        .iter()
        .map(|case| default_of(case.tier, &setup, &trials))
        .collect::<Result<Vec<_>, _>>()?;
    let mut replay = Replay {
        catalog: doctor::catalog(&paths).unwrap_or_default(),
        skill: review::default_skill().unwrap_or_default(),
        paths,
        repo,
        setup,
        cases,
        defaults,
        pairs,
    };
    if replay.defaults.iter().all(|default| {
        replay::resolved(default, &replay.catalog) == replay::resolved(candidate, &replay.catalog)
    }) {
        return Err(Failure::usage(format!(
            "{candidate} is the default the replay compares with; name another setting"
        )));
    }
    replay.recall(candidate);
    let passed = replay.run(candidate)?;
    replay.done(candidate, passed)
}

/// Holds the lock that keeps two replays from running a case twice.
fn alone(paths: &Paths) -> Result<File, Failure> {
    let path = paths.trials().join("replay.lock");
    let cannot = |e: io::Error| {
        Failure::precondition(format!(
            "cannot lock {}: {e}; check GANTRY_STATE",
            path.display()
        ))
    };
    fs::create_dir_all(paths.trials()).map_err(cannot)?;
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(cannot)?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(TryLockError::WouldBlock) => Err(Failure::new(
            Exit::Busy,
            "another replay runs; try again once it has ended",
        )),
        Err(TryLockError::Error(e)) => Err(cannot(e)),
    }
}

/// What reviews `tier` by default: its reviewer trial's default, else its chain's first step.
fn default_of(tier: Tier, setup: &ReviewSetup, trials: &[Trial]) -> Result<Setting, Failure> {
    let trial = trials
        .iter()
        .find(|trial| (trial.role, trial.tier) == (Role::Reviewer, tier));
    if let Some(trial) = trial {
        return Ok(trial.default.clone());
    }
    let first = setup.settings(tier).into_iter().next().flatten();
    first.ok_or_else(|| {
        Failure::precondition(format!(
            "the first step of the {tier} review chain names no model and effort to compare with; name both in the config"
        ))
    })
}

struct Replay {
    paths: Paths,
    repo: PathBuf,
    setup: ReviewSetup,
    /// The texts of Claude Code's model catalog.
    catalog: Vec<String>,
    /// The reviewer skill every review of the replay carries.
    skill: String,
    cases: Vec<Case>,
    /// What each case's tier runs by default.
    defaults: Vec<Setting>,
    pairs: Vec<Pair>,
}

impl Replay {
    /// Where the answer of `setting` to a case is kept. The name changes with the reviewer's skill
    /// and rules, so an answer given under others is never taken for one.
    fn answer_file(&self, case: &Case, setting: &Setting) -> PathBuf {
        let rules = review::rules_of(&setting.harness).unwrap_or_default();
        let name = replay::digest(&[
            &case.base,
            &case.head,
            case.issue.as_deref().unwrap_or_default(),
            case.tier.as_str(),
            &replay::resolved(setting, &self.catalog).to_string(),
            &self.skill,
            &rules,
        ]);
        self.paths.trials().join("answers").join(name + ".json")
    }

    /// Fills in what the stored answers say already.
    fn recall(&mut self, candidate: &Setting) {
        for at in 0..self.cases.len() {
            let case = &self.cases[at];
            let known = |setting| stored(&self.answer_file(case, setting))?.right(case);
            let (default, candidate) = (known(&self.defaults[at]), known(candidate));
            self.pairs[at].default = default;
            self.pairs[at].candidate = candidate;
        }
    }

    /// Runs what is missing, case by case, until the result can't change.
    fn run(&mut self, candidate: &Setting) -> Result<bool, Failure> {
        for at in 0..self.cases.len() {
            for of_default in [true, false] {
                if let Some(passed) = replay::passes(&self.pairs) {
                    return Ok(passed);
                }
                let setting = if of_default {
                    &self.defaults[at]
                } else {
                    candidate
                };
                let right = self.answer(&self.cases[at], setting)?;
                if of_default {
                    self.pairs[at].default = Some(right);
                } else {
                    self.pairs[at].candidate = Some(right);
                }
            }
        }
        replay::passes(&self.pairs)
            .ok_or_else(|| Failure::precondition("the replay ended without a result"))
    }

    /// Whether `setting` is right about `case`, asking it only for what is not stored. The review is
    /// stored before the grader reads it, so one that can't be graded now is not run again.
    fn answer(&self, case: &Case, setting: &Setting) -> Result<bool, Failure> {
        let file = self.answer_file(case, setting);
        let mut answer = match stored(&file) {
            Some(answer) => answer,
            None => {
                has_room(&self.paths, &setting.harness)?;
                let findings = self.review(case, setting).map_err(|failure| {
                    let why = format!("case {} on {setting}: {}", case.id, failure.message);
                    Failure::new(failure.exit, why)
                })?;
                let answer = Answer::of(findings);
                store(&file, &answer)?;
                answer
            }
        };
        if let Some(right) = answer.right(case) {
            return Ok(right);
        }
        has_room(&self.paths, "claude")?;
        if let Some(defect) = &case.defect {
            let named = self.grade(&replay::question(defect, &answer.findings))?;
            answer.grade(defect, named);
            store(&file, &answer)?;
        }
        answer.right(case).ok_or_else(|| {
            Failure::precondition(format!("case {} on {setting} has no grade", case.id))
        })
    }

    /// The findings of one review of the case's commits, in a checkout of its own.
    fn review(&self, case: &Case, setting: &Setting) -> Result<Vec<Value>, Failure> {
        let step = self
            .setup
            .step_of(case.tier, setting, &AgyModelsCli)
            .map_err(Failure::usage)?;
        let pool = &self.setup.backends[step.backend].name;
        let checkout = GitRepo::at(&self.repo)
            .found_from_dir()
            .without_hooks()
            .checkout(&case.head, &self.paths.trials().join("tree"))
            .map_err(|e| {
                Failure::precondition(format!(
                    "cannot check out its head: {e}; see [replay] repo in the config"
                ))
            })?;
        let enter = |dir: &Path| {
            env::set_current_dir(dir)
                .map_err(|e| Failure::precondition(format!("cannot enter {}: {e}", dir.display())))
        };
        enter(checkout.dir())?;
        let reviewed = review::run(&review::Args {
            base: case.base.clone(),
            label: format!("replay-{}", replay::digest(&[&case.head])),
            spec: case.issue.clone(),
            previous: None,
            timeout: None,
            tier: Some(case.tier.as_str().to_owned()),
            skill: None,
            escalation: false,
            standalone: false,
            eval: true,
            unlogged: true,
            setting: Some(format!(
                "{pool}:{}:{}",
                setting.model,
                setting.effort.as_str()
            )),
            follow_up: None,
        });
        // Out of the checkout before it goes.
        enter(&self.paths.state)?;
        let ledger = reviewed?.json["findings"]
            .as_str()
            .and_then(|path| fs::read_to_string(path).ok())
            .and_then(|text| serde_json::from_str::<Value>(&text).ok());
        ledger
            .and_then(|ledger| ledger["findings"].as_array().cloned())
            .ok_or_else(|| Failure::precondition("its report has no findings ledger"))
    }

    /// Whether the small model finds the known defect among the findings.
    fn grade(&self, question: &str) -> Result<bool, Failure> {
        let file = self.paths.trials().join("question.txt");
        whole::write_private(&file, question.as_bytes()).map_err(cannot_write(&file))?;
        let reply = question::ask(replay::GRADER, &file).map_err(|e| {
            let exit = match e {
                ReviewerError::OutOfQuota(_) => Exit::Busy,
                _ => Exit::Precondition,
            };
            Failure::new(exit, format!("the grader, claude {}: {e}", question::MODEL))
        })?;
        replay::graded(&reply)
            .ok_or_else(|| Failure::precondition("the grader's answer has another form"))
    }

    fn done(&self, candidate: &Setting, passed: bool) -> Result<Done, Failure> {
        let both: Vec<(bool, [bool; 2])> = self
            .pairs
            .iter()
            .filter_map(|pair| Some((pair.defect, [pair.candidate?, pair.default?])))
            .collect();
        let replayed = both.len();
        // The candidate's, then the default's, over the cases both have an answer to.
        let count = |defect: bool, right: bool| {
            [0, 1].map(|of| {
                let is = |(kind, was): &&(bool, [bool; 2])| *kind == defect && was[of] == right;
                both.iter().filter(is).count()
            })
        };
        let (found, blocked) = (count(true, true), count(false, false));
        let lost: Vec<&str> = self
            .cases
            .iter()
            .zip(&self.pairs)
            .filter(|(_, pair)| (pair.default, pair.candidate) == (Some(true), Some(false)))
            .map(|(case, _)| case.id.as_str())
            .collect();
        let numbers = format!(
            "{} known defects found against {}, {} clean cases blocked against {}, {replayed} of {} cases replayed",
            found[0],
            found[1],
            blocked[0],
            blocked[1],
            self.cases.len()
        );
        let outcome = if passed { "pass" } else { "fail" };
        let fields = [
            format!("setting={candidate}"),
            format!("outcome={outcome}"),
            format!("replayed={replayed}"),
            format!("cases={}", self.cases.len()),
            format!("found={}", found[0]),
            format!("default_found={}", found[1]),
            format!("blocked={}", blocked[0]),
            format!("default_blocked={}", blocked[1]),
        ];
        log::land(&self.paths, "trial-admit", &fields)?;
        let says = if passed {
            format!("passes: {numbers}")
        } else {
            format!("fails on {}: {numbers}", lost.join(", "))
        };
        let mut done = Done::new(
            format!("trial admit: {candidate} {says}"),
            json!({
                "setting": candidate.to_string(),
                "passed": passed,
                "lost": lost,
                "replayed": replayed,
                "cases": self.cases.len(),
                "found": found[0],
                "default_found": found[1],
                "blocked": blocked[0],
                "default_blocked": blocked[1],
                "says": says,
            }),
        );
        done.whole = true;
        if !passed {
            done.exit = Exit::NeedsAttention;
        }
        Ok(done)
    }
}

fn stored(file: &Path) -> Option<Answer> {
    serde_json::from_slice(&fs::read(file).ok()?).ok()
}

fn store(file: &Path, answer: &Answer) -> Result<(), Failure> {
    let text = serde_json::to_vec(answer).unwrap_or_default();
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir).map_err(cannot_write(file))?;
    }
    whole::write_private(file, &text).map_err(cannot_write(file))
}

fn cannot_write(file: &Path) -> impl Fn(io::Error) -> Failure + '_ {
    move |e| {
        Failure::precondition(format!(
            "cannot write {}: {e}; check the disk and GANTRY_STATE",
            file.display()
        ))
    }
}

/// Refuses with exit 75 while `harness` has less than half of its 5-hour window left, holds, or
/// says nothing of it. Its readings are rounded down, so one of 50% may stand for more.
fn has_room(paths: &Paths, harness: &str) -> Result<(), Failure> {
    let now = clock::now().unix_millis();
    let (holds, five_hour) = match harness {
        "agy" => {
            let agy = crate::agy::usage(paths)?;
            let gemini = agy
                .groups
                .iter()
                .find(|group| gantry_core::agy::gemini(&group.name));
            let mut windows = gemini.into_iter().flat_map(|group| &group.windows);
            let window = windows.find(|window| window.window == WindowKind::FiveHour);
            (false, window.and_then(|window| window.used_percent(now)))
        }
        "codex" => {
            let codex = config::codex_params(paths)?;
            let said: CodexVerdict = client::call(paths, CODEX_QUOTA, &CodexQuotaParams { codex })?;
            (
                said.codex.verdict == ClaudeState::Hold,
                spent(&said.codex.windows),
            )
        }
        _ => {
            let hold_at = config::claude_hold_at(paths)?;
            let said: ClaudeVerdict =
                client::call(paths, CLAUDE_QUOTA, &ClaudeQuotaParams { hold_at })?;
            (
                said.claude.verdict == ClaudeState::Hold,
                spent(&said.claude.windows),
            )
        }
    };
    let why = match five_hour {
        _ if holds => "holds",
        None => "does not say how much of its 5-hour window is left",
        Some(used) if used >= HALF => "has less than half of its 5-hour window left",
        Some(_) => return Ok(()),
    };
    Err(Failure::new(
        Exit::Busy,
        format!(
            "{harness} {why}, so the replay stays out; what it has is kept, run it again later"
        ),
    ))
}

/// How much of the 5-hour window is spent: nothing once it has reset, none without a reading.
fn spent(windows: &[UsageReading]) -> Option<u32> {
    let window = windows.iter().find(|w| w.window == WindowKind::FiveHour)?;
    Some(if window.current {
        window.used_percent
    } else {
        0
    })
}

/// How often the harnesses are asked what they list.
const DAY_MS: i64 = 24 * 3_600_000;
/// How often the daemon looks whether that is due, and whether a replay that waits can run.
const LOOK: Duration = Duration::from_secs(600);
/// The longest one replay may take.
const REPLAY_TIMEOUT: Duration = Duration::from_secs(24 * 3600);

/// The models the harnesses listed so far, in `<state>/trials/models.json`, which the daemon alone
/// writes.
#[derive(Default, Deserialize, Serialize)]
struct Seen {
    /// When the harnesses were last asked, in milliseconds since the epoch.
    checked: Option<i64>,
    models: Vec<Known>,
}

#[derive(Deserialize, Serialize)]
struct Known {
    harness: String,
    name: String,
    /// The replay the daemon still has to run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    waits: Option<Waits>,
    /// What the owner is told of it; none for one listed from the start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    says: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct Waits {
    setting: String,
    /// The roles and tiers that run the model's family, as the owner is told them.
    offered_to: String,
}

impl Seen {
    fn file(paths: &Paths) -> PathBuf {
        paths.trials().join("models.json")
    }

    /// Empty before the first check. One that can't be read is an error, as an empty one would have
    /// every model taken for seen.
    fn load(paths: &Paths) -> Result<Seen, String> {
        let file = Seen::file(paths);
        let cannot = |e: &dyn std::fmt::Display| format!("cannot read {}: {e}", file.display());
        match fs::read(&file) {
            Ok(text) => serde_json::from_slice(&text).map_err(|e| cannot(&e)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Seen::default()),
            Err(e) => Err(cannot(&e)),
        }
    }

    fn save(&self, paths: &Paths) -> Result<(), String> {
        let file = Seen::file(paths);
        let text = serde_json::to_vec_pretty(self).unwrap_or_default();
        fs::create_dir_all(paths.trials())
            .and_then(|()| whole::write(&file, &text))
            .map_err(|e| format!("cannot write {}: {e}", file.display()))
    }

    /// Takes in what the harnesses list now. A harness's first list is what it had from the start.
    fn add(&mut self, listed: Vec<Model>, uses: &[Use], has_set: bool) {
        let known: Vec<String> = self.models.iter().map(|m| m.harness.clone()).collect();
        for model in listed {
            let is_it = |seen: &Known| seen.harness == model.harness && seen.name == model.name;
            if self.models.iter().any(is_it) {
                continue;
            }
            let (mut waits, mut says) = (None, None);
            if known.iter().any(|harness| harness == model.harness) {
                let used = model.uses(uses);
                let effort = used.first().map_or("high", |of| of.setting.effort.as_str());
                let setting = model.at(effort).map(|setting| setting.to_string());
                let named = format!("new model {} on {}", model.name, model.harness);
                says = Some(match &setting {
                    Some(setting) if used.is_empty() => format!(
                        "{named}: no role runs its family, so it is not replayed; gantry trial admit {setting} does it"
                    ),
                    Some(_) if has_set => format!(
                        "{named}: its replay runs once the harnesses have half of their 5-hour windows left"
                    ),
                    Some(_) => format!(
                        "{named}: not replayed until [replay] in the config names a case set that can be read"
                    ),
                    None => format!("{named}: it has no effort a trial runs"),
                });
                let mut roles: Vec<String> = used
                    .iter()
                    .map(|of| format!("the {} at {}", of.role, of.tier))
                    .collect();
                // A tier may run the family twice, in its trial and in its chain.
                roles.dedup();
                waits = setting.filter(|_| !used.is_empty()).map(|setting| Waits {
                    setting,
                    offered_to: roles.join(", "),
                });
            }
            self.models.push(Known {
                harness: model.harness.to_owned(),
                name: model.name,
                waits,
                says,
            });
        }
    }
}

/// What there is to tell of the models no harness listed at first, each with a key of its own.
pub fn news(paths: &Paths) -> Vec<(String, String)> {
    let seen = Seen::load(paths).unwrap_or_default();
    let told = |known: Known| {
        Some((
            format!("model:{}:{}", known.harness, known.name),
            known.says?,
        ))
    };
    seen.models.into_iter().filter_map(told).collect()
}

/// Every model the harnesses list. One that can't be asked now lists none.
fn listed(paths: &Paths) -> Vec<Model> {
    let mut models = AgyModelsCli
        .list()
        .map_or_else(|_| Vec::new(), |text| replay::agy_models(&text));
    models.extend(replay::claude_models(
        &doctor::catalog(paths).unwrap_or_default(),
    ));
    if config::codex_params(paths).is_ok_and(|codex| codex.enabled) {
        let cache = home_of("CODEX_HOME", ".codex").join("models_cache.json");
        models.extend(replay::codex_models(
            &fs::read_to_string(cache).unwrap_or_default(),
        ));
    }
    models
}

/// What the roles run at the tiers that have trials, a reviewer's first, since the replay reviews.
fn uses(paths: &Paths) -> Result<Vec<Use>, Failure> {
    let setup = config::review_setup(paths)?;
    let trials = config::trials(paths)?;
    let mut uses = Vec::new();
    for role in [Role::Reviewer, Role::Builder] {
        for tier in [Tier::Hard, Tier::Standard] {
            let own = trials.iter().filter(|t| (t.role, t.tier) == (role, tier));
            let mut settings: Vec<Setting> = own
                .flat_map(|trial| [trial.default.clone(), trial.challenger.clone()])
                .collect();
            match role {
                Role::Reviewer => settings.extend(setup.settings(tier).into_iter().flatten()),
                Role::Builder => settings.push(builder_default(tier)),
            }
            uses.extend(settings.into_iter().map(|setting| Use {
                role,
                tier,
                setting,
            }));
        }
    }
    Ok(uses)
}

/// Starts the daemon's look for new models on a thread of its own, which outlives the daemon's
/// answers once `stopping` says yes.
pub fn keep(paths: Paths, stopping: impl Fn() -> bool + Send + 'static) {
    thread::spawn(move || {
        let mut said = None;
        loop {
            let failed = look(&paths, &stopping).err();
            if let Some(why) = failed.as_ref().filter(|_| failed != said) {
                eprintln!("gantry: models: {why}");
            }
            said = failed;
            thread::sleep(look_every(LOOK));
        }
    });
}

fn look(paths: &Paths, stopping: &impl Fn() -> bool) -> Result<(), String> {
    let mut seen = Seen::load(paths)?;
    let now = clock::now().unix_millis();
    let has_set = case_set(paths).is_ok();
    if seen.checked.is_none_or(|at| now - at >= DAY_MS) {
        let uses = uses(paths).map_err(|failure| failure.message)?;
        seen.add(listed(paths), &uses, has_set);
        seen.checked = Some(now);
        seen.save(paths)?;
    }
    if !has_set {
        return Ok(());
    }
    let next = seen.models.iter_mut().find_map(|known| {
        let waits = known.waits.take()?;
        Some((known, waits))
    });
    let Some((
        known,
        Waits {
            setting,
            offered_to,
        },
    )) = next
    else {
        return Ok(());
    };
    // Not saved, so it still waits.
    let Some(ended) = replayed(&setting, stopping)? else {
        return Ok(());
    };
    known.says = Some(match (&ended["passed"], ended["says"].as_str()) {
        (Value::Bool(true), Some(says)) => {
            format!("a [[trial]] challenger for {offered_to}: {setting} {says}")
        }
        (_, Some(says)) => format!("{setting} {says}"),
        _ => format!(
            "the replay of {setting} broke off: {}; gantry trial admit {setting} goes on with it",
            ended["error"].as_str().unwrap_or("it gave no answer")
        ),
    });
    seen.save(paths)
}

/// What `gantry trial admit --json` said of `setting`, in a process of its own; none when it stays
/// out for now or was stopped, and is to run again: what it reviewed by then is stored. One that
/// ends without a result while the daemon is stopping was stopped too: the daemon hung up on it.
fn replayed(setting: &str, stopping: &impl Fn() -> bool) -> Result<Option<Value>, String> {
    let exe = env::current_exe().map_err(|e| format!("cannot find the gantry binary: {e}"))?;
    let mut admit = Command::new(exe);
    admit
        .args(["trial", "admit", setting, "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let ended = process::run(admit, REPLAY_TIMEOUT)
        .map_err(|e| format!("gantry trial admit {setting}: {e}"))?;
    let busy = i32::from(Exit::Busy.code());
    if ended.status.code().is_none_or(|code| code == busy) {
        return Ok(None);
    }
    let said: Value = serde_json::from_slice(&ended.stdout).unwrap_or_default();
    if said["passed"].is_null() && stopping() {
        return Ok(None);
    }
    Ok(Some(said))
}
