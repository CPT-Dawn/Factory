//! `factory lead list|status` and `factory wait lead`: what the leads in herdr are doing, from
//! the daemon, which follows herdr's events.

use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use factory_adapters::git::{Cleanup, GitRepo, Repo};
use factory_core::duration;
use factory_core::exit::Exit;
use factory_core::lead::{self, lead_name};
use factory_core::wait;
use serde_json::{Value, json};

use crate::admission::Verdict;
use crate::client;
use crate::config;
use crate::notify;
use crate::output::{Done, Failure, LINE_LIMIT};
use crate::paths::Paths;
use crate::protocol::{
    LEAD_COMPACT, LEAD_LIST, LEAD_SPAWN, LEAD_STATUS, LeadCompactParams, LeadCompacted, LeadList,
    LeadParams, LeadReport, NotifyOn, Refusal, SpawnParams, SpawnResult, SpecLead, WAIT_LEAD,
    WAIT_ROOM, WaitLeadParams, WaitLeadResult, WaitRoomParams,
};
use crate::whole;

/// What the daemon asks of herdr around a spawn, beyond the spawn's own steps: its ping, and
/// the listings and subscription before and after.
const DAEMON_SLACK: Duration = Duration::from_secs(60);

pub struct SpawnArgs {
    pub slug: String,
    pub spec: String,
    pub base: String,
    pub skill: String,
    pub repo: Option<PathBuf>,
    /// Overrides `[lead] model`.
    pub model: Option<String>,
    /// Overrides `[lead] effort`.
    pub effort: Option<String>,
    /// Whether a person is at the lead's pane, so its prompt need not say it runs unattended.
    pub attended: bool,
    /// Admit the lead over room (#298).
    pub force: bool,
}

/// Starts the lead `args.slug` and says where it is. Everything that can be refused is refused
/// here, against the repo, before herdr is asked for anything.
pub fn spawn(args: &SpawnArgs) -> Result<Done, Failure> {
    let name = lead_name(&args.slug).map_err(|e| Failure::usage(e.to_string()))?;
    let paths = Paths::from_env()?;
    let setup = config::lead_setup(&paths)?;
    let model = args.model.clone().unwrap_or(setup.model);
    let effort = args.effort.clone().unwrap_or(setup.effort);
    let dir = match &args.repo {
        Some(dir) => dir.clone(),
        None => env::current_dir().map_err(|e| {
            Failure::precondition(format!(
                "cannot tell the current directory: {e}; pass --repo"
            ))
        })?,
    };
    let git = GitRepo::at(&dir);
    let no_repo = |why: &dyn std::fmt::Display| {
        Failure::precondition(format!(
            "{} is not a git repository ({why}); run from the repo or pass --repo",
            dir.display()
        ))
    };
    if !dir.is_dir() {
        return Err(no_repo(&"no such directory"));
    }
    let top = git.toplevel().map_err(|e| no_repo(&e))?;
    let repo_name = git.name().map_err(|e| no_repo(&e))?;
    let git_failed = |e: factory_adapters::git::GitError| {
        Failure::precondition(format!(
            "{e}; check the repository at {} and retry",
            top.display()
        ))
    };
    let unknown_base = || {
        Failure::usage(format!(
            "unknown base: {}; name a branch, tag or commit of {}",
            args.base,
            top.display()
        ))
    };
    let slug = lead::slug(&name);
    let spec_lead = if args.skill == lead::SPEC_SKILL {
        let number = lead::spec_number(&args.spec).ok_or_else(|| {
            Failure::usage(format!(
                "{} works a spec by its issue number, such as #12, not {}",
                lead::SPEC_SKILL,
                args.spec
            ))
        })?;
        let found = spec_branch(&git, &top, &repo_name, number)?;
        // Said by the daemon too, so that a lead running on the spec is named first. A base the
        // repo doesn't have is named before an origin out of reach, as it was before.
        let base_unknown =
            found.branch.is_none() && git.commit(&args.base).map_err(git_failed)?.is_none();
        let refused = if base_unknown {
            Some(unknown_base())
        } else {
            found.refused
        };
        Some(SpecLead {
            number,
            branch: found
                .branch
                .unwrap_or_else(|| lead::spec_branch(number, slug)),
            worktree: found
                .worktree
                .map(|path| path.to_string_lossy().into_owned()),
            refused: refused.map(|failure| Refusal {
                exit: failure.exit.code(),
                message: failure.message,
            }),
        })
    } else {
        let branch = lead::branch(slug);
        if git.branch_exists(&branch).map_err(git_failed)? {
            return Err(Failure::precondition(format!(
                "{branch} already exists in {repo_name}; pick another slug, or delete the branch"
            )));
        }
        if git.commit(&args.base).map_err(git_failed)?.is_none() {
            return Err(unknown_base());
        }
        None
    };
    let worktree_setup = setup.setup.get(&repo_name).cloned();
    let params = SpawnParams {
        lead: name,
        repo_path: top.to_string_lossy().into_owned(),
        repo_name,
        base: args.base.clone(),
        skill: args.skill.clone(),
        spec: lead::spec_ref(&args.spec),
        claude_args: lead::claude_args(&model, &effort, &setup.disable_plugins),
        model,
        effort,
        attended: args.attended,
        retry_pause_ms: u64::try_from(setup.retry_pause.as_millis()).unwrap_or(u64::MAX),
        session: env::var("CLAUDE_CODE_SESSION_ID")
            .ok()
            .filter(|id| !id.is_empty()),
        setup: worktree_setup,
        spec_lead,
        force: args.force,
    };
    // As long as the slowest spawn takes, so the line always comes back.
    let patience = lead::spawn_longest(setup.retry_pause) + DAEMON_SLACK;
    let started: SpawnResult = client::wait(&paths, LEAD_SPAWN, &params, patience)?;
    Ok(spawned(&started))
}

/// The branch spec `number` already has, and the worktree that has it checked out; no branch
/// when it has none yet. `origin`'s say which it is, when `origin` has one; else the ones here
/// do. One only on `origin` is made here, tracking it. With `origin` out of reach, a branch here
/// still counts; with none here, the spawn is refused rather than cut a second branch for the
/// spec, by the daemon, so that a lead running on the spec is named first.
fn spec_branch(
    git: &GitRepo,
    top: &Path,
    repo_name: &str,
    number: u64,
) -> Result<SpecFound, Failure> {
    let git_failed = |e: factory_adapters::git::GitError| {
        Failure::precondition(format!(
            "cannot look for the branch of spec #{number}: {e}; check the repository at {} and its origin, then retry",
            top.display()
        ))
    };
    let prefix = lead::spec_prefix(number);
    let of_spec = |branches: Vec<String>| -> BTreeSet<String> {
        branches
            .into_iter()
            .filter(|branch| lead::spec_of(branch) == Some(number))
            .collect()
    };
    let here = of_spec(git.branches_starting(&prefix).map_err(git_failed)?);
    let on_origin = if git.has_origin().map_err(git_failed)? {
        match git.remote_branches_starting(&prefix) {
            Ok(found) => of_spec(found),
            // The daemon gives it, unless a lead running on the spec is to be named first.
            Err(e) if here.is_empty() => {
                return Ok(SpecFound {
                    refused: Some(git_failed(e)),
                    ..SpecFound::default()
                });
            }
            Err(_) => BTreeSet::new(),
        }
    } else {
        BTreeSet::new()
    };
    let mut found = if on_origin.is_empty() {
        here
    } else {
        on_origin
    };
    let branch = match found.len() {
        0 => return Ok(SpecFound::default()),
        1 => found.pop_first(),
        _ => {
            let listed: Vec<&str> = found.iter().map(String::as_str).collect();
            return Err(Failure::precondition(format!(
                "spec #{number} has several branches in {repo_name}: {}; delete all but one, then spawn again",
                listed.join(", ")
            )));
        }
    };
    let Some(branch) = branch else {
        return Ok(SpecFound::default());
    };
    if !git.branch_exists(&branch).map_err(git_failed)? {
        git.track(&branch).map_err(git_failed)?;
    }
    let worktrees = git.worktrees().map_err(git_failed)?;
    // git lists the main checkout first: herdr opens linked worktrees only.
    let main = worktrees.first().map(|main| main.path.clone());
    let worktree = worktrees
        .into_iter()
        .find(|worktree| worktree.branch.as_deref() == Some(branch.as_str()))
        .map(|worktree| worktree.path);
    if let Some(main) = main.filter(|main| worktree.as_ref() == Some(main)) {
        return Err(Failure::precondition(format!(
            "{branch} is checked out in the main checkout, {}; switch it to another branch, then spawn again",
            main.display()
        )));
    }
    Ok(SpecFound {
        branch: Some(branch),
        worktree,
        refused: None,
    })
}

/// What a spawn found of its spec's branch.
#[derive(Default)]
struct SpecFound {
    /// The branch the spec has; none when it has none yet.
    branch: Option<String>,
    /// The worktree that has it checked out.
    worktree: Option<PathBuf>,
    /// Why the spawn can't go on, for the daemon to say once no running lead holds the spec.
    refused: Option<Failure>,
}

pub fn list() -> Result<Done, Failure> {
    let paths = Paths::from_env()?;
    let list: LeadList = client::call(&paths, LEAD_LIST, &json!({}))?;
    let json = serde_json::to_value(&list).unwrap_or(Value::Null);
    let mut lines = list.leads.iter().map(line);
    let Some(first) = lines.next() else {
        return Ok(Done::new("no leads in herdr", json));
    };
    let mut done = Done::new(first, json);
    done.more = lines.collect();
    Ok(done)
}

pub fn status(lead: &str) -> Result<Done, Failure> {
    let params = LeadParams {
        lead: lead_name(lead).map_err(|e| Failure::usage(e.to_string()))?,
    };
    let paths = Paths::from_env()?;
    let report: LeadReport = client::call(&paths, LEAD_STATUS, &params)?;
    Ok(shown(&report, Exit::Ok))
}

/// `factory lead compact`: the daemon compacts the lead as the steward does, and this waits up
/// to `timeout` for it to be told to continue.
pub fn compact(lead: &str, timeout: Duration) -> Result<Done, Failure> {
    let params = LeadCompactParams {
        lead: lead_name(lead).map_err(|e| Failure::usage(e.to_string()))?,
        timeout_secs: timeout.as_secs(),
    };
    let paths = Paths::from_env()?;
    let compacted: LeadCompacted = client::wait(&paths, LEAD_COMPACT, &params, timeout)?;
    let line = if compacted.paused {
        format!("{} paused, compacted and told to continue", compacted.lead)
    } else {
        format!("{} compacted and told to continue", compacted.lead)
    };
    Ok(Done::new(
        line,
        serde_json::to_value(&compacted).unwrap_or(Value::Null),
    ))
}

/// `factory wait room <repo>`: blocks, silent, until a lead of `repo` would be admitted.
pub fn wait_room(repo: &str, timeout: Duration) -> Result<Done, Failure> {
    let paths = Paths::from_env()?;
    let waiter = client::waiter();
    let params = |resume, timeout_secs| WaitRoomParams {
        repo: repo.to_owned(),
        waiter: waiter.clone(),
        timeout_secs,
        resume,
    };
    let verdict: Verdict = client::hold(&paths, WAIT_ROOM, params, timeout)?;
    Ok(Done::new(
        verdict.fits(),
        serde_json::to_value(&verdict).unwrap_or(Value::Null),
    ))
}

pub fn wait(lead: &str, timeout: Duration) -> Result<Done, Failure> {
    let (lead, waiter) = (
        lead_name(lead).map_err(|e| Failure::usage(e.to_string()))?,
        client::waiter(),
    );
    let params = |resume, timeout_secs| WaitLeadParams {
        lead: lead.clone(),
        waiter: waiter.clone(),
        timeout_secs,
        resume,
    };
    let paths = Paths::from_env()?;
    let answer: WaitLeadResult = client::hold(&paths, WAIT_LEAD, params, timeout)?;
    let exit = Exit::from_code(answer.exit).unwrap_or(Exit::NeedsAttention);
    let mut done = Done::new(
        screened(&paths.lead_screen(&lead), &answer.lead),
        serde_json::to_value(&answer).unwrap_or(Value::Null),
    );
    done.exit = exit;
    // The point of the line is the file it names: a cut path is no path.
    done.whole = !answer.lead.lines.is_empty();
    Ok(done)
}

/// A settled lead's one line: when it is blocked or asking, its pane's last lines go to
/// `file`, which the line names. A file that can't be written loses the lines, not the answer.
pub fn screened(file: &Path, report: &LeadReport) -> String {
    let line = line(report);
    if report.lines.is_empty() {
        return line;
    }
    match write_whole(file, &format!("{}\n", report.lines.join("\n"))) {
        Ok(()) => format!("{line}; last lines in {}", file.display()),
        Err(e) => format!(
            "{line}; cannot write its last lines to {}: {e}; see factory lead status {}",
            file.display(),
            lead::slug(&report.lead)
        ),
    }
}

/// Writes `file` whole or not at all, so a reader never sees half a screen. Each write stages
/// in a file of its own: the daemon's notified waits on one lead write the same screen at once.
fn write_whole(file: &Path, content: &str) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    whole::write(file, content.as_bytes())
}

/// `factory wait lead --any`: one wait per lead, each held by the daemon as `wait` holds it,
/// answered by the first that settles. A lead the daemon refuses fails the whole wait at once;
/// the time runs out once every wait's has. Two leads that settle together answer in the order
/// their workers read them, which may not be the daemon's: the other answers the next wait.
pub fn wait_any(leads: &[String], timeout: Duration) -> Result<Done, Failure> {
    let mut names: Vec<String> = Vec::new();
    for lead in leads {
        let name = lead_name(lead).map_err(|e| Failure::usage(e.to_string()))?;
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let (tx, rx) = mpsc::channel();
    for name in &names {
        let (tx, name) = (tx.clone(), name.clone());
        // Detached: the CLI exits with the first answer, and the others' connections close
        // with it, which the daemon takes as their callers gone.
        let worker = thread::Builder::new().spawn({
            let name = name.clone();
            move || {
                let _ = tx.send(wait(&name, timeout));
            }
        });
        if let Err(e) = worker {
            // A lead that has already answered is the wait's answer, as it would have been had
            // this one started.
            return wait::settled_or(rx.try_iter(), timed_out, || {
                Failure::new(
                    Exit::Precondition,
                    format!("could not start the wait on {name}: {e}; wait on fewer leads"),
                )
            });
        }
    }
    drop(tx);
    let mut timeouts = 0;
    let answers = rx.iter().inspect(|answer| {
        if matches!(answer, Err(failure) if timed_out(failure)) {
            timeouts += 1;
        }
    });
    if let Some(answer) = wait::first_settled(answers, timed_out) {
        return answer;
    }
    let message = if timeouts == names.len() {
        format!(
            "none of {} settled within {}; wait again, or see factory lead list",
            names.join(", "),
            duration::show(timeout)
        )
    } else {
        "a lead's wait ended without an answer; wait again".to_owned()
    };
    Err(Failure::new(Exit::Timeout, message))
}

/// Whether a lead's wait ran out of time rather than answering.
fn timed_out(failure: &Failure) -> bool {
    failure.exit == Exit::Timeout
}

/// `factory wait lead --notify`: registers the wait, and the daemon posts its line when it ends.
pub fn notify(lead: &str, timeout: Duration) -> Result<Done, Failure> {
    let lead = lead_name(lead).map_err(|e| Failure::usage(e.to_string()))?;
    notify::register(NotifyOn::Lead { lead }, timeout)
}

/// A lead's line, then its pane's last lines when it is blocked or asking.
fn shown(report: &LeadReport, exit: Exit) -> Done {
    let mut done = Done::new(
        line(report),
        serde_json::to_value(report).unwrap_or(Value::Null),
    );
    done.more.clone_from(&report.lines);
    done.exit = exit;
    done
}

pub fn line(report: &LeadReport) -> String {
    match &report.report {
        Some(path) if report.state == "finished" => format!("{} finished: {path}", report.lead),
        _ => format!("{} {}", report.lead, report.status),
    }
}

/// The line that says where a lead is. When the paths would push it past the output limit, the
/// worktree and report go to a details file beside the report, and the line names that file
/// whole: a cut path is no path.
fn spawned(lead: &SpawnResult) -> Done {
    let json = serde_json::to_value(lead).unwrap_or(Value::Null);
    let failed = lead.setup.as_ref().filter(|setup| setup.failed());
    let forced = if lead.forced {
        "; forced over room"
    } else {
        ""
    };
    let full = format!(
        "{}: workspace {}, branch {}, worktree {}, report {}{}{forced}",
        lead.lead,
        lead.workspace,
        lead.branch,
        lead.worktree,
        lead.report,
        failed.map_or_else(String::new, |setup| format!(
            "; setup failed ({}), log {}",
            setup.reason.as_deref().unwrap_or("no reason given"),
            setup.log
        ))
    );
    let mut done = Done::new(full, json);
    if done.line.chars().count() <= LINE_LIMIT {
        return done;
    }
    let details = Path::new(&lead.report).with_extension("spawn.json");
    // A details file that can't be written leaves the full line, shown whole.
    if fs::write(&details, format!("{}\n", done.json)).is_ok() {
        done.line = match failed {
            None => format!(
                "{}: workspace {}, branch {}; worktree and report in {}{forced}",
                lead.lead,
                lead.workspace,
                lead.branch,
                details.display()
            ),
            Some(_) => format!(
                "{}: workspace {}, branch {}, setup failed; worktree, report and setup log in {}{forced}",
                lead.lead,
                lead.workspace,
                lead.branch,
                details.display()
            ),
        };
    }
    done.whole = true;
    done
}
