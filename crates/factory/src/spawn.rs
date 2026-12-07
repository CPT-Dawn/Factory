//! Starting a lead in herdr: a workspace on a new worktree, Claude in its pane, and the lead's
//! prompt typed and submitted.
//!
//! Claude in a freshly made worktree can stop at the folder-trust dialog, and one that has
//! just come up can take the prompt's keys before its input box submits them, which herdr
//! reports as `agent_prompt_stalled`. Both are handled here, as lead.sh handled them, so a
//! spawn that only needed an enter doesn't come back as a failure. A pane whose shell is still
//! reading its rc is refused `agent_pane_busy`: that is asked again, not read as a dialog.

use std::path::Path;
use std::time::{Duration, Instant};

use factory_adapters::herdr::{HerdrApi, HerdrError, NewWorktree};
use factory_adapters::scope::LeadScopes;
use factory_core::lead::{
    BUSY_PAUSE, BUSY_PAUSE_MAX, KEY_PAUSE, PROMPT_TIMEOUT, SCOPE_TIMEOUT, START_TIMEOUT,
    SUBMIT_TIMEOUT, TRIES, TRUST_TIMEOUT,
};
use std::os::fd::OwnedFd;

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::process::{Pid, PidfdFlags, Signal, kill_process_group, pidfd_open, pidfd_send_signal};
use tokio::time::sleep;

/// How many characters of the prompt identify it on the screen.
const HEAD: usize = 60;
const STALLED: &str = "agent_prompt_stalled";
/// What herdr answers `agent.start` while the pane's shell is still running its rc.
const BUSY: &str = "agent_pane_busy";
/// What the herdr adapter answers a start whose agent never became ready, or is blocked on a
/// dialog: the one error that means Claude is up but stuck, not that herdr refused it.
const NOT_READY: &str = "agent_not_ready";
/// How many characters of herdr's own message a failure line carries.
const MESSAGE_MAX: usize = 160;
const TRUST_TEXT: &str = "Yes, I trust this folder";

/// What to start.
pub struct Plan<'a> {
    /// The agent's herdr name, `lead-<slug>`.
    pub name: &'a str,
    /// The repository the worktree is cut from.
    pub repo: &'a Path,
    pub branch: &'a str,
    pub base: &'a str,
    /// The worktree that has the branch checked out already: opened, not cut.
    pub worktree: Option<&'a str>,
    /// The workspace's label.
    pub label: &'a str,
    /// What Claude starts with.
    pub claude_args: &'a [String],
    pub prompt: &'a str,
    /// How long to wait before looking at a prompt that stalled.
    pub pause: Duration,
    /// How long to keep asking a busy pane to take the agent.
    pub busy_for: Duration,
}

/// A lead that is working.
pub struct Started {
    pub workspace: String,
    pub worktree: String,
    /// How many times the prompt had to be pressed or typed again.
    pub stalls: u32,
    /// How many times a busy pane was asked again before it took the agent.
    pub busy_retries: u32,
}

/// Why a lead did not start, in one line, and how far it got.
pub struct Failed {
    pub message: String,
    pub stalls: u32,
    pub busy_retries: u32,
}

impl Failed {
    fn at(message: String, stalls: u32, busy_retries: u32) -> Failed {
        Failed {
            message,
            stalls,
            busy_retries,
        }
    }
}

/// Opens the workspace on its worktree, cut or opened as `plan` says, with nothing started in it.
pub async fn open<H: HerdrApi>(herdr: &H, plan: &Plan<'_>) -> Result<NewWorktree, Failed> {
    let made = match plan.worktree {
        Some(path) => herdr.open_worktree(plan.repo, path, plan.label).await,
        None => {
            herdr
                .create_worktree(plan.repo, plan.branch, plan.base, plan.label)
                .await
        }
    };
    made.map_err(|e| {
        Failed::at(
            format!(
                "herdr could not open a worktree for {}: {e}; check herdr, then retry",
                plan.branch
            ),
            0,
            0,
        )
    })
}

/// How often the scope's cgroup is looked for while the pane's shell moves into it.
const SCOPE_LOOK: Duration = Duration::from_millis(50);

/// Puts the shell of the fresh pane `made` opened in the systemd scope `unit` before anything
/// is started in it: the shell replaces itself with one in the scope (see
/// [`LeadScopes::enter_line`]), and the scope is waited for, so herdr types Claude's command into
/// the shell in the scope. A scope that does not come up within [`SCOPE_TIMEOUT`] fails the
/// spawn, so no lead runs unmeasured, and what the pane runs is ended: see [`end_pane`]. The
/// pane's pid is asked before the line is typed, so a herdr that stops answering after it still
/// has the pane's processes killed.
pub async fn scope<H: HerdrApi, S: LeadScopes>(
    herdr: &H,
    scopes: &S,
    name: &str,
    made: &NewWorktree,
    unit: &str,
) -> Result<(), Failed> {
    let (why, pane) = match pane_process(herdr, made).await {
        // Nothing is typed into a pane whose processes could not be found to end.
        Err(why) => (why, None),
        Ok(pane) => match entered(herdr, scopes, made, unit).await {
            None => return Ok(()),
            Some(why) => (why, Some(pane)),
        },
    };
    let ended = end_pane(herdr, made, pane.as_ref()).await;
    Err(Failed::at(
        format!(
            "{name} could not be put in its scope {unit} ({why}); {ended}; check systemd --user, then retry"
        ),
        0,
        0,
    ))
}

/// The process herdr started in the pane of `made`, pinned as it is named; why not, in words for
/// a failure line.
async fn pane_process<H: HerdrApi>(herdr: &H, made: &NewWorktree) -> Result<PaneProcess, String> {
    let pid = herdr
        .pane_pid(&made.pane_id)
        .await
        .map_err(|e| format!("herdr did not name its pane's process: {}", said(&e)))?
        .ok_or_else(|| "herdr names no process in its pane".to_owned())?;
    PaneProcess::pin(pid)
}

/// The process herdr started in a pane (its shell, or what that became by exec), pinned by a
/// pidfd from when herdr named it: its group is signalled only while it is held stopped and
/// still there, and a group's number is not handed out again while its leader lives, so no
/// process that took the number after it ended is reached.
struct PaneProcess {
    pid: u32,
    pidfd: OwnedFd,
}

impl PaneProcess {
    fn pin(pid: u32) -> Result<PaneProcess, String> {
        let pidfd = i32::try_from(pid)
            .ok()
            .and_then(Pid::from_raw)
            .ok_or_else(|| format!("pid {pid} is no pid"))
            .and_then(|raw| {
                pidfd_open(raw, PidfdFlags::empty())
                    .map_err(|e| format!("pid {pid} could not be pinned: {e}"))
            })?;
        Ok(PaneProcess { pid, pidfd })
    }

    /// Whether it has ended: a pidfd reads as ready once its process has.
    fn ended(&self) -> bool {
        let mut fds = [PollFd::new(&self.pidfd, PollFlags::IN)];
        poll(&mut fds, Some(&Timespec::default())).map_or(true, |ready| ready > 0)
    }

    /// Kills the process group it leads, while it still runs. It is stopped first, through its
    /// pidfd, so it can't end on its own between the look and the signal: while it lives, its
    /// group's number is not handed out again. The group's number.
    fn kill_group(&self) -> Result<u32, String> {
        let pid = self.pid;
        let had_ended = || format!("pid {pid} had ended, so no group was signalled");
        if pidfd_send_signal(&self.pidfd, Signal::STOP).is_err() || self.ended() {
            return Err(had_ended());
        }
        let group = i32::try_from(pid)
            .ok()
            .and_then(Pid::from_raw)
            .ok_or_else(|| format!("pid {pid} is no pid"))?;
        kill_process_group(group, Signal::KILL).map_err(|e| format!("pid {pid}: {e}"))?;
        Ok(pid)
    }
}

/// Types the line that puts the pane's shell in the scope `unit` and waits for the scope: why
/// it is not up, or none once it is.
async fn entered<H: HerdrApi, S: LeadScopes>(
    herdr: &H,
    scopes: &S,
    made: &NewWorktree,
    unit: &str,
) -> Option<String> {
    if let Err(e) = herdr
        .run_in_pane(&made.pane_id, &scopes.enter_line(unit))
        .await
    {
        return Some(said(&e));
    }
    let began = Instant::now();
    loop {
        if scopes.entered(unit) {
            return None;
        }
        if began.elapsed() >= SCOPE_TIMEOUT {
            return Some(format!(
                "it did not come up within {}s",
                SCOPE_TIMEOUT.as_secs()
            ));
        }
        sleep(SCOPE_LOOK).await;
    }
}

/// Ends what the pane of `made` runs, `systemd-run` included: herdr closes its workspace, and
/// one herdr won't close has the process group of `pane`, the pane's process as herdr named it
/// before anything was typed, killed. What was done, in words for a failure line.
async fn end_pane<H: HerdrApi>(
    herdr: &H,
    made: &NewWorktree,
    pane: Option<&PaneProcess>,
) -> String {
    let workspace = &made.workspace_id;
    let refused = match herdr.close_workspace(workspace).await {
        Ok(()) => return format!("closed workspace {workspace}"),
        Err(e) => said(&e),
    };
    match pane
        .ok_or_else(|| "herdr named no process in it".to_owned())
        .and_then(PaneProcess::kill_group)
    {
        Ok(pid) => format!(
            "workspace {workspace} could not be closed ({refused}), so its pane's process group {pid} was killed"
        ),
        Err(why) => format!(
            "workspace {workspace} could not be closed ({refused}) nor its pane's processes killed ({why}); close it"
        ),
    }
}

/// Starts Claude in the workspace [`open`] made and gets the prompt submitted.
pub async fn launch<H: HerdrApi>(
    herdr: &H,
    plan: &Plan<'_>,
    made: NewWorktree,
) -> Result<Started, Failed> {
    let launched = started(herdr, &made.pane_id, plan).await;
    let at = Spot {
        name: plan.name,
        workspace: &made.workspace_id,
        busy_retries: launched.busy_retries,
    };
    match launched.how {
        Launch::Up => {}
        Launch::StayedBusy(last) => {
            return Err(at.failed(
                &format!(
                    "could not start Claude: its pane stayed busy for {}s ({last})",
                    plan.busy_for.as_secs()
                ),
                0,
            ));
        }
        Launch::Stopped(why) => pass_trust_dialog(herdr, &at, &made.path, &why).await?,
    }
    let stalls = submit(herdr, &at, plan).await?;
    let busy_retries = at.busy_retries;
    Ok(Started {
        workspace: made.workspace_id,
        worktree: made.path,
        stalls,
        busy_retries,
    })
}

/// How Claude's start ended.
enum Launch {
    /// Claude is up and ready for its prompt.
    Up,
    /// The pane stayed busy until `plan.busy_for` ran out; herdr's last words about it.
    StayedBusy(String),
    /// herdr answered the start with an error that is not a busy pane: the trust dialog, if the
    /// screen shows it, or else a failure to report with herdr's own words.
    Stopped(HerdrError),
}

struct Launched {
    /// How many times a busy pane was asked again.
    busy_retries: u32,
    how: Launch,
}

/// Starts Claude in the pane. A pane whose shell is busy is asked again, with a doubling pause,
/// until `plan.busy_for` has gone by; the asks are counted.
async fn started<H: HerdrApi>(herdr: &H, pane: &str, plan: &Plan<'_>) -> Launched {
    let began = Instant::now();
    let mut pause = BUSY_PAUSE;
    let mut busy_retries = 0;
    let how = loop {
        match herdr
            .start_agent(plan.name, pane, plan.claude_args, START_TIMEOUT)
            .await
        {
            Ok(()) => break Launch::Up,
            Err(refusal) if refused(&refusal, BUSY) => {
                let waited = began.elapsed();
                if waited >= plan.busy_for {
                    break Launch::StayedBusy(said(&refusal));
                }
                let nap = pause.min(plan.busy_for - waited);
                sleep(nap).await;
                pause = (pause * 2).min(BUSY_PAUSE_MAX);
                busy_retries += 1;
            }
            Err(why) => break Launch::Stopped(why),
        }
    };
    Launched { busy_retries, how }
}

/// Where a lead is, for the lines that say what went wrong.
struct Spot<'a> {
    name: &'a str,
    workspace: &'a str,
    /// How many times a busy pane was asked again, carried on every failure.
    busy_retries: u32,
}

impl Spot<'_> {
    fn failed(&self, what: &str, stalls: u32) -> Failed {
        Failed::at(
            format!("{} {what}; see workspace {}", self.name, self.workspace),
            stalls,
            self.busy_retries,
        )
    }
}

/// A repo Claude has never opened stops at the folder-trust dialog. Answers it, but only when
/// the screen names the worktree made for this lead: any other stop is not ours to answer.
async fn pass_trust_dialog<H: HerdrApi>(
    herdr: &H,
    at: &Spot<'_>,
    worktree: &str,
    stopped: &HerdrError,
) -> Result<(), Failed> {
    let screen = herdr.read_agent(at.name).await.unwrap_or_default();
    if !(screen.contains(worktree) && screen.contains(TRUST_TEXT)) {
        return Err(match stopped {
            HerdrError::Refused { code, message } if code == NOT_READY => at.failed(
                &format!(
                    "is stuck at startup on something other than folder trust ({code}: {})",
                    one_line(message)
                ),
                0,
            ),
            other => at.failed(
                &format!("could not start Claude: {}", one_line(&other.to_string())),
                0,
            ),
        });
    }
    let answered = async {
        herdr.send_keys(at.name, &["down"]).await?;
        sleep(KEY_PAUSE).await;
        herdr.send_keys(at.name, &["enter"]).await?;
        herdr
            .wait_agent(at.name, &["idle", "done"], TRUST_TIMEOUT)
            .await
    };
    answered.await.map_err(|e| {
        at.failed(
            &format!("did not come up after the trust dialog ({})", said(&e)),
            0,
        )
    })
}

/// Types the prompt. A lead that stalls with the prompt still typed gets an enter, and one
/// whose prompt is gone gets it typed again, up to [`TRIES`] times. Returns how many tries it took.
async fn submit<H: HerdrApi>(herdr: &H, at: &Spot<'_>, plan: &Plan<'_>) -> Result<u32, Failed> {
    let Some(mut last) = typed(herdr, at, plan.prompt, 0).await? else {
        return Ok(0);
    };
    let head = flat(&plan.prompt.chars().take(HEAD).collect::<String>());
    for stalls in 1..=TRIES {
        sleep(plan.pause).await;
        let screen = herdr.read_agent(at.name).await.unwrap_or_default();
        if flat(&screen).contains(&head) {
            let pressed = herdr.send_keys(at.name, &["enter"]).await;
            let working = match pressed {
                Ok(()) => {
                    herdr
                        .wait_agent(at.name, &["working", "blocked"], SUBMIT_TIMEOUT)
                        .await
                }
                Err(e) => Err(e),
            };
            match working {
                Ok(()) => return Ok(stalls),
                Err(e) => last = said(&e),
            }
        } else if let Some(still) = typed(herdr, at, plan.prompt, stalls).await? {
            last = still;
        } else {
            return Ok(stalls);
        }
    }
    Err(at.failed(
        &format!("took the prompt but never started working ({STALLED}, {TRIES} retries: {last})"),
        TRIES,
    ))
}

/// Types the prompt: none once the lead is working, or herdr's words when it says it stalled.
async fn typed<H: HerdrApi>(
    herdr: &H,
    at: &Spot<'_>,
    prompt: &str,
    stalls: u32,
) -> Result<Option<String>, Failed> {
    match herdr
        .prompt_agent(at.name, prompt, &["working", "blocked"], PROMPT_TIMEOUT)
        .await
    {
        Ok(()) => Ok(None),
        Err(refusal) if refused(&refusal, STALLED) => Ok(Some(said(&refusal))),
        Err(e) => Err(at.failed(&format!("did not start working ({})", said(&e)), stalls)),
    }
}

/// Whether herdr refused with the error `code`.
fn refused(error: &HerdrError, wanted: &str) -> bool {
    matches!(error, HerdrError::Refused { code, .. } if code == wanted)
}

/// What herdr said, on one line: its code and message, or what went wrong reaching it.
fn said(error: &HerdrError) -> String {
    match error {
        HerdrError::Refused { code, message } => one_line(&format!("{code}: {message}")),
        other => one_line(&other.to_string()),
    }
}

/// herdr's words on one line, cut to [`MESSAGE_MAX`] characters.
fn one_line(text: &str) -> String {
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if words.chars().count() <= MESSAGE_MAX {
        return words;
    }
    let cut: String = words.chars().take(MESSAGE_MAX).collect();
    format!("{cut}…")
}

/// The text with its whitespace removed: Claude wraps its input box anywhere, even inside a path.
fn flat(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}
