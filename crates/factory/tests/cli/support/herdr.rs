//! A fake herdr: a server on the sandbox's herdr socket that speaks herdr's socket protocol.
//!
//! herdr answers one request per connection, except `events.subscribe`, whose connection then
//! streams events until either side hangs up. The fake does the same, so the daemon meets the
//! shape it meets in production. Tests script the agents, workspaces and screens it reports,
//! change an agent's status (which it tells its subscribers), and read back every request it got.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{DEADLINE, Sandbox, run};

/// The protocol herdr 0.9.5 speaks, and the one the fake speaks unless told otherwise.
pub const PROTOCOL: u32 = 22;

pub struct FakeHerdr {
    socket: PathBuf,
    shared: Arc<Shared>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    protocol: u32,
    agents: Vec<Value>,
    workspaces: Vec<Value>,
    /// The number of the last workspace `worktree.create` or `.open` made: never given twice.
    last_workspace: usize,
    screens: HashMap<String, String>,
    /// The panes whose agents answer a prompt by working, which herdr tells their subscribers.
    working_when_prompted: HashSet<String>,
    /// The panes whose prompts with a wait are answered once the agent's status is one the
    /// wait names, as herdr answers them; others are answered at once.
    holding_waits: HashSet<String>,
    /// Prompts whose text starts with one of these are held unanswered until released.
    holding_texts: Vec<String>,
    /// The prompts got and not yet answered, by target.
    in_flight: HashMap<String, usize>,
    /// Each prompt (target, text) that came while another to its target was unanswered.
    overlaps: Vec<(String, String)>,
    requests: Vec<Value>,
    /// Refusals scripted by method, each given to the next request of that method.
    refusals: HashMap<String, VecDeque<(String, String)>>,
    subscribers: Vec<Subscriber>,
    next_subscriber: u64,
    /// A status change made, unheard, as the next subscription arrives.
    before_subscribe: Option<(String, String)>,
    /// A status change that overtakes the next agent listing taken while its pane is watched.
    overtake: Option<Overtake>,
    /// Agents still coming up, by name, as herdr 0.9.5 has them after `agent.start`.
    launches: HashMap<String, Launch>,
    /// Whether the next agent started stops at the folder-trust dialog.
    block_next_start: bool,
    /// Where `worktree.create` cuts real git worktrees, and the HOME its git runs with; none
    /// answers with a path nothing is at.
    worktrees: Option<(PathBuf, PathBuf)>,
    /// What becomes of the next `workspace.close` in place of an answer.
    cut_off: Option<(bool, Box<dyn FnOnce() + Send>)>,
    /// The pid of each pane's shell, as `pane.process_info` gives it; none unless a test set one.
    shell_pids: HashMap<String, u32>,
    /// The process herdr started in each pane, as `pane.process_info` names it when no test set
    /// one: a stand-in for the pane's shell, in a process group of its own, which ends with the
    /// pane.
    pane_procs: HashMap<String, Child>,
    /// The panes whose process `pane.process_info` cannot name.
    nameless: HashSet<String>,
    /// How many lines typed into panes have ended.
    lines_ended: Arc<std::sync::atomic::AtomicUsize>,
    /// How long a line typed into a pane may run before it is killed: [`DEADLINE`] unless a
    /// test sets it.
    line_deadline: Duration,
    /// The method after whose first answer herdr answers nothing more, as a herdr that hangs.
    silent_after: Option<String>,
    /// Whether herdr has stopped answering, and the connections it holds unanswered.
    silent: bool,
    unanswered: Vec<UnixStream>,
    /// The environment a line typed into a pane runs in: the sandbox's, with `SHELL` a shell
    /// that exits at once.
    pane_env: Vec<(String, PathBuf)>,
}

/// An agent `agent.start` answered for before it is ready: herdr says `launch_pending` until
/// `agent.get` has been asked `polls` more times, then it is ready, or blocked at the trust
/// dialog until an enter answers it.
struct Launch {
    polls: u32,
    blocked: bool,
}

/// The start of systemd-run's stand-ins: `--scope` makes the scope's cgroup, `$cg`, under the
/// sandbox's cgroup root, in its slice (nested by the dashes of the slice's name, as systemd
/// nests it).
const MAKE_SCOPE: &str = r#"unit=''; slice=''
while [ $# -gt 0 ]; do
  case "$1" in
    --unit=*) unit=${1#--unit=} ;;
    --slice=*) slice=${1#--slice=} ;;
    --) shift; break ;;
  esac
  shift
done
uid=$(id -u)
dir="$DEVLAB_CGROUP_ROOT/user.slice/user-$uid.slice/user@$uid.service"
acc=''
IFS=-
for part in ${slice%.slice}; do acc="${acc:+$acc-}$part"; dir="$dir/$acc.slice"; done
unset IFS
cg="$dir/$unit"
mkdir -p "$cg"
"#;

/// systemd-run's stand-in, once it has made the scope: it runs the command in its place, as
/// systemd-run does, and, as systemd does, removes the cgroup once no process is left in the
/// scope: each process started in it carries `FACTORY_FAKE_SCOPE`.
const RUN_IN_SCOPE: &str = r#"# systemd, which watches the scope, is in no pane's process group: it outlives the pane. It
# stops watching after five minutes, its group killed whole: no test runs that long.
/usr/bin/setsid -f timeout -s KILL 300 /bin/sh -c '
  cg=$1; pid=$2
  # Until the stand-in has become the scope'"'"'s command, or has ended.
  while [ -e "/proc/$pid" ] && ! grep -qszxF "FACTORY_FAKE_SCOPE=$cg" "/proc/$pid/environ"; do
    sleep 0.05
  done
  # A look lists the processes before it reads them: one forked since by one that ended since
  # is in the next look.
  in_scope() { grep -qszxF "FACTORY_FAKE_SCOPE=$cg" /proc/[0-9]*/environ; }
  looks="$DEVLAB_CGROUP_ROOT/../scope-looks"
  mkdir -p "$looks"
  while echo >> "$looks/$(basename "$cg")"; in_scope || { sleep 0.2; in_scope; }; do sleep 0.2; done
  rm -rf "$cg"
' systemd "$cg" $$ </dev/null >/dev/null 2>&1
export FACTORY_FAKE_SCOPE="$cg"
exec "$@""#;

/// systemd-run's stand-in when it hangs with the scope made, as one whose user manager never
/// answers does: it sits in the scope and never runs the command. Its pid goes to
/// `<sandbox>/systemd-run.pid`.
const HANG_IN_SCOPE: &str = r#"echo $$ > "$DEVLAB_CGROUP_ROOT/../systemd-run.pid"
export FACTORY_FAKE_SCOPE="$cg"
exec sleep 30"#;

/// Makes systemd-run hang once it has made the scope, as one whose user manager never answers.
pub fn systemd_run_hangs(sandbox: &Sandbox) {
    sandbox.fake("systemd-run", &format!("{MAKE_SCOPE}{HANG_IN_SCOPE}"));
}

/// How many `agent.get` polls a started agent takes to come up.
const LAUNCH_POLLS: u32 = 2;

struct Overtake {
    pane: String,
    status: String,
    first: Box<dyn FnOnce() + Send>,
}

struct Subscriber {
    id: u64,
    stream: UnixStream,
    subscriptions: Vec<Value>,
}

impl Drop for FakeHerdr {
    /// Ends the panes' stand-in shells: none outlives its test.
    fn drop(&mut self) {
        end_panes(&mut self.shared.lock(), |_| true);
    }
}

impl FakeHerdr {
    /// Starts a fake herdr on the socket herdr uses by default under the sandbox's config dir.
    pub fn start(sandbox: &Sandbox) -> FakeHerdr {
        let dir = sandbox.path("config/herdr");
        fs::create_dir_all(&dir).expect("create the herdr config dir");
        let socket = dir.join("herdr.sock");
        let listener = UnixListener::bind(&socket).expect("bind the fake herdr socket");
        let shared = Arc::new(Shared::default());
        shared.lock().protocol = PROTOCOL;
        shared.lock().line_deadline = DEADLINE;
        // A pane's shell runs what is typed into it, and finds systemd's stand-in there.
        sandbox.fake("systemd-run", &format!("{MAKE_SCOPE}{RUN_IN_SCOPE}"));
        shared.lock().pane_env = vec![
            (
                "PATH".to_owned(),
                PathBuf::from(format!("{}:/usr/bin:/bin", sandbox.path("bin").display())),
            ),
            ("HOME".to_owned(), sandbox.path("home")),
            ("DEVLAB_CGROUP_ROOT".to_owned(), sandbox.path("cgroup")),
            ("SHELL".to_owned(), PathBuf::from("true")),
        ];
        let serving = Arc::clone(&shared);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let shared = Arc::clone(&serving);
                thread::spawn(move || serve(&shared, stream));
            }
        });
        FakeHerdr { socket, shared }
    }

    /// Makes `worktree.create` cut a real git worktree, on its new branch, at
    /// `<sandbox>/worktrees/<repo>/<label>`.
    pub fn real_worktrees(&self, sandbox: &Sandbox) {
        self.shared.lock().worktrees = Some((sandbox.path("worktrees"), sandbox.path("home")));
    }

    /// The ids of the workspaces herdr lists, asked as any client of its socket asks.
    pub fn listed_workspace_ids(&self) -> Vec<String> {
        self.listed_workspaces()
            .into_iter()
            .map(|(id, _)| id)
            .collect()
    }

    /// The workspaces herdr lists, each with the worktree folder it sits on, if any, asked as
    /// any client of its socket asks.
    pub fn listed_workspaces(&self) -> Vec<(String, Option<String>)> {
        let answer = self.ask("workspace.list", &json!({}));
        let workspaces = answer["result"]["workspaces"]
            .as_array()
            .unwrap_or_else(|| panic!("no workspace list in {answer}"));
        workspaces
            .iter()
            .filter_map(|workspace| {
                let id = workspace["workspace_id"].as_str()?.to_owned();
                let checkout = workspace["worktree"]["checkout_path"]
                    .as_str()
                    .map(str::to_owned);
                Some((id, checkout))
            })
            .collect()
    }

    /// Sends one request on the socket as any client of it does, and returns the answer,
    /// failing the test when it takes longer than [`DEADLINE`] to send or answer.
    fn ask(&self, method: &str, params: &Value) -> Value {
        // A Unix socket's connect has no timeout of its own: it waits in a thread of its own.
        let (connected, connection) = mpsc::channel();
        let socket = self.socket.clone();
        thread::spawn(move || connected.send(UnixStream::connect(socket)));
        let mut stream = connection
            .recv_timeout(DEADLINE)
            .unwrap_or_else(|_| panic!("no connection to the fake herdr within {DEADLINE:?}"))
            .expect("connect to the fake herdr");
        stream
            .set_read_timeout(Some(DEADLINE))
            .and_then(|()| stream.set_write_timeout(Some(DEADLINE)))
            .expect("set a deadline on the fake herdr's answer");
        let request = json!({"id": "test", "method": method, "params": params});
        writeln!(stream, "{request}").unwrap_or_else(|e| panic!("send {method}: {e}"));
        let mut answer = String::new();
        BufReader::new(&stream)
            .read_line(&mut answer)
            .unwrap_or_else(|e| panic!("no answer to {method} within {DEADLINE:?}: {e}"));
        serde_json::from_str(&answer).unwrap_or_else(|e| panic!("{method}: {e}: {answer:?}"))
    }

    /// The socket the fake listens on.
    pub fn socket(&self) -> &PathBuf {
        &self.socket
    }

    /// Makes the fake answer `ping` with another protocol version.
    pub fn protocol(&self, protocol: u32) {
        self.shared.lock().protocol = protocol;
    }

    /// Adds a workspace on a worktree of the repo named `repo`.
    pub fn workspace(&self, id: &str, repo: &str) {
        self.shared.lock().workspaces.push(json!({
            "workspace_id": id,
            "label": id,
            "worktree": {
                "repo_name": repo,
                "repo_key": format!("/repos/{repo}/.git"),
                "repo_root": format!("/repos/{repo}"),
                "checkout_path": format!("/worktrees/{repo}/{id}"),
                "is_linked_worktree": true,
            },
        }));
    }

    /// Adds an agent named `name` (none for an unnamed one) in `pane`, a `<workspace>:<pane>` id.
    pub fn agent(&self, name: Option<&str>, pane: &str, status: &str) {
        let workspace = pane.split(':').next().unwrap_or(pane);
        self.shared.lock().agents.push(json!({
            "name": name,
            "agent": "claude",
            "agent_status": status,
            "pane_id": pane,
            "workspace_id": workspace,
            "tab_id": format!("{workspace}:t1"),
            "terminal_id": format!("term-{pane}"),
            "focused": false,
            "revision": 0,
        }));
    }

    /// Gives the agent in `pane` a working directory and the Claude Code session `id`.
    pub fn session(&self, pane: &str, cwd: &str, id: &str) {
        for agent in self
            .shared
            .lock()
            .agents
            .iter_mut()
            .filter(|a| a["pane_id"] == pane)
        {
            agent["cwd"] = json!(cwd);
            agent["agent_session"] = json!({
                "source": "claude-hook",
                "agent": "claude",
                "kind": "id",
                "value": id,
            });
        }
    }

    /// Every `agent.prompt` the fake got: its target and text, oldest first.
    pub fn prompts(&self) -> Vec<(String, String)> {
        prompts_of(&self.shared.lock())
    }

    /// Waits until the fake has got `n` prompts and returns them, failing the test after
    /// [`DEADLINE`].
    pub fn await_prompts(&self, n: usize) -> Vec<(String, String)> {
        let start = Instant::now();
        let mut state = self.shared.lock();
        loop {
            let prompts = prompts_of(&state);
            if prompts.len() >= n {
                return prompts;
            }
            let left = DEADLINE.checked_sub(start.elapsed()).unwrap_or_else(|| {
                panic!(
                    "got {} of {n} prompts within {DEADLINE:?}: {prompts:?}",
                    prompts.len()
                )
            });
            state = self
                .shared
                .changed
                .wait_timeout(state, left)
                .expect("wait on the fake herdr")
                .0;
        }
    }

    /// What `pane.read` returns for `pane`.
    pub fn screen(&self, pane: &str, text: &str) {
        self.shared
            .lock()
            .screens
            .insert(pane.to_owned(), text.to_owned());
    }

    /// Changes the status of the agent in `pane` and tells every subscriber watching it.
    pub fn status(&self, pane: &str, status: &str) {
        set_status(&mut self.shared.lock(), pane, status, true);
    }

    /// Makes the agent in `pane` answer each prompt by working, as a real agent does, which
    /// herdr tells the subscribers watching the pane. Other agents take a prompt unheard.
    pub fn works_when_prompted(&self, pane: &str) {
        self.shared
            .lock()
            .working_when_prompted
            .insert(pane.to_owned());
    }

    /// Makes herdr answer a prompt with a wait to the agent in `pane` only once its status is
    /// one the wait names, as herdr does: the prompt is recorded at once.
    pub fn holds_prompt_waits(&self, pane: &str) {
        self.shared.lock().holding_waits.insert(pane.to_owned());
    }

    /// Holds every prompt whose text starts with `prefix` unanswered, recorded at once, until
    /// [`FakeHerdr::release_prompts`].
    pub fn holds_prompts_starting(&self, prefix: &str) {
        self.shared.lock().holding_texts.push(prefix.to_owned());
    }

    /// Answers the prompts [`FakeHerdr::holds_prompts_starting`] held, and holds no more.
    pub fn release_prompts(&self) {
        self.shared.lock().holding_texts.clear();
        self.shared.changed.notify_all();
    }

    /// Waits up to `within` for the fake to have got `n` prompts; whether it has.
    pub fn got_prompts_within(&self, n: usize, within: Duration) -> bool {
        let deadline = Instant::now() + within;
        let mut state = self.shared.lock();
        loop {
            if prompts_of(&state).len() >= n {
                return true;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            state = self
                .shared
                .changed
                .wait_timeout(state, left)
                .expect("wait on the fake herdr")
                .0;
        }
    }

    /// Each prompt, as (target, text), that came while an earlier one to its target was still
    /// unanswered: a lead mid-prompt hearing another.
    pub fn overlapping_prompts(&self) -> Vec<(String, String)> {
        self.shared.lock().overlaps.clone()
    }

    /// Prompts the agent named `target` with `text` as another herdr client does, such as the
    /// chief of staff's `herdr agent prompt`: an `agent.prompt` request on the socket, answered
    /// before this returns. It is one of [`FakeHerdr::prompts`] from then on.
    pub fn prompt(&self, target: &str, text: &str) {
        let answer = self.ask("agent.prompt", &json!({"target": target, "text": text}));
        assert!(
            answer["error"].is_null(),
            "herdr refused the prompt: {answer}"
        );
    }

    /// Changes the status of the agent in `pane` when the next subscription arrives, before it
    /// is answered, telling no one: a change that falls between a listing and a subscription.
    pub fn change_before_subscribing(&self, pane: &str, status: &str) {
        self.shared.lock().before_subscribe = Some((pane.to_owned(), status.to_owned()));
    }

    /// The next time the agents are listed while a subscriber watches `pane`: takes the listing,
    /// then runs `first`, changes the pane's status to `status` and tells the subscribers, and
    /// only then answers. The event is newer than the listing, and is sent before it.
    pub fn overtake_listing(
        &self,
        pane: &str,
        status: &str,
        first: impl FnOnce() + Send + 'static,
    ) {
        self.shared.lock().overtake = Some(Overtake {
            pane: pane.to_owned(),
            status: status.to_owned(),
            first: Box::new(first),
        });
    }
}

/// Changes the status of the agent in `pane`, telling the subscribers watching it if `heard`.
fn set_status(state: &mut State, pane: &str, status: &str, heard: bool) {
    let mut workspace = String::new();
    for agent in state.agents.iter_mut().filter(|a| a["pane_id"] == pane) {
        agent["agent_status"] = json!(status);
        workspace = agent["workspace_id"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
    }
    let event = json!({
        "event": "pane.agent_status_changed",
        "data": {
            "pane_id": pane,
            "workspace_id": workspace,
            "agent_status": status,
            "agent": "claude",
        },
    });
    if heard {
        tell(state, &event, |sub| {
            sub["type"] == "pane.agent_status_changed" && sub["pane_id"] == pane
        });
    }
}

impl FakeHerdr {
    /// Closes `pane`: its agent leaves the list and subscribers to `pane.closed` hear of it.
    pub fn close(&self, pane: &str) {
        let mut state = self.shared.lock();
        end_panes(&mut state, |p| p == pane);
        state.agents.retain(|agent| agent["pane_id"] != pane);
        let workspace = pane.split(':').next().unwrap_or(pane);
        let event = json!({
            "event": "pane.closed",
            "data": {"type": "pane_closed", "pane_id": pane, "workspace_id": workspace},
        });
        tell(&mut state, &event, |sub| sub["type"] == "pane.closed");
    }

    /// Leaves the next `workspace.close` unanswered and runs `then` instead, once the workspace is
    /// gone if `closes`, and with it still there if not.
    pub fn cut_off_close(&self, closes: bool, then: impl FnOnce() + Send + 'static) {
        self.shared.lock().cut_off = Some((closes, Box::new(then)));
    }

    /// Opens a workspace `id` on the worktree at `checkout`, as someone at herdr would.
    pub fn workspace_on(&self, id: &str, checkout: &Path) {
        self.shared.lock().workspaces.push(json!({
            "workspace_id": id,
            "label": id,
            "worktree": {"repo_name": "repo", "checkout_path": checkout},
        }));
    }

    /// Closes the workspace `id` as someone at herdr would.
    pub fn drop_workspace(&self, id: &str) {
        workspace_closed(&mut self.shared.lock(), &json!({"workspace_id": id}));
    }

    /// Hangs up on every subscriber, as a herdr that stops does.
    pub fn hang_up(&self) {
        for subscriber in self.shared.lock().subscribers.drain(..) {
            let _ = subscriber.stream.shutdown(Shutdown::Both);
        }
    }

    /// Makes the next agent started stop at the folder-trust dialog: `agent.get` says it is
    /// blocked during startup until an enter is pressed in it.
    pub fn blocks_at_startup(&self) {
        self.shared.lock().block_next_start = true;
    }

    /// Makes the next request for `method` fail with herdr's error `code` and `message`.
    pub fn refuse(&self, method: &str, code: &str, message: &str) {
        self.shared
            .lock()
            .refusals
            .entry(method.to_owned())
            .or_default()
            .push_back((code.to_owned(), message.to_owned()));
    }

    /// Makes herdr answer the next request for `method`, then no request at all: each is held
    /// open, unanswered, as by a herdr that hangs.
    pub fn silent_after(&self, method: &str) {
        self.shared.lock().silent_after = Some(method.to_owned());
    }

    /// How many lines typed into panes have ended: the processes they started, not what those
    /// left running.
    pub fn lines_ended(&self) -> usize {
        self.shared
            .lock()
            .lines_ended
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Types `text` into `pane` and presses enter, as a client of the socket does.
    pub fn type_line(&self, pane: &str, text: &str) {
        let answer = self.ask(
            "pane.send_input",
            &json!({"pane_id": pane, "text": text, "keys": ["enter"]}),
        );
        assert_eq!(answer["result"]["type"], "ok", "{answer}");
    }

    /// Makes a line typed into a pane that still runs after `deadline` be killed, with its
    /// whole process group, rather than at [`DEADLINE`].
    pub fn line_deadline(&self, deadline: Duration) {
        self.shared.lock().line_deadline = deadline;
    }

    /// Makes `pane.process_info` name no process for `pane`.
    pub fn nameless(&self, pane: &str) {
        self.shared.lock().nameless.insert(pane.to_owned());
    }

    /// Makes `pane.process_info` give `pid` as the shell of `pane`.
    pub fn shell_pid(&self, pane: &str, pid: u32) {
        self.shared.lock().shell_pids.insert(pane.to_owned(), pid);
    }

    /// The params of every request for `method` the fake got, oldest first.
    pub fn requests(&self, method: &str) -> Vec<Value> {
        let state = self.shared.lock();
        state
            .requests
            .iter()
            .filter(|request| request["method"] == method)
            .map(|request| request["params"].clone())
            .collect()
    }

    /// The method of every request the fake got, oldest first.
    pub fn methods(&self) -> Vec<String> {
        let state = self.shared.lock();
        state
            .requests
            .iter()
            .map(|request| request["method"].as_str().unwrap_or("?").to_owned())
            .collect()
    }

    /// How many requests for `method` the fake got.
    pub fn count(&self, method: &str) -> usize {
        self.methods().iter().filter(|m| *m == method).count()
    }

    /// Waits until a live subscriber watches the agent status of `pane`, failing the test after
    /// [`DEADLINE`].
    pub fn await_watch(&self, pane: &str) {
        let start = Instant::now();
        let mut state = self.shared.lock();
        loop {
            let watched = state.subscribers.iter().any(|subscriber| {
                subscriber
                    .subscriptions
                    .iter()
                    .any(|sub| sub["type"] == "pane.agent_status_changed" && sub["pane_id"] == pane)
            });
            if watched {
                return;
            }
            let left = DEADLINE
                .checked_sub(start.elapsed())
                .unwrap_or_else(|| panic!("nobody subscribed to {pane} within {DEADLINE:?}"));
            state = self
                .shared
                .changed
                .wait_timeout(state, left)
                .expect("wait on the fake herdr")
                .0;
        }
    }
}

fn prompts_of(state: &State) -> Vec<(String, String)> {
    state
        .requests
        .iter()
        .filter(|request| request["method"] == "agent.prompt")
        .map(|request| {
            let text = |key: &str| {
                request["params"][key]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned()
            };
            (text("target"), text("text"))
        })
        .collect()
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Writes `event` to every subscriber with a subscription `wanted` matches, dropping the ones
/// that hung up.
fn tell(state: &mut State, event: &Value, wanted: impl Fn(&Value) -> bool) {
    let line = format!("{event}\n");
    state.subscribers.retain_mut(|subscriber| {
        if !subscriber.subscriptions.iter().any(&wanted) {
            return true;
        }
        subscriber.stream.write_all(line.as_bytes()).is_ok()
    });
}

/// Holds a prompt's answer while its agent's status is none its wait names, if its pane is one
/// of [`FakeHerdr::holds_prompt_waits`]; false when the status isn't reached by [`DEADLINE`].
fn held<'a>(
    shared: &'a Shared,
    mut state: MutexGuard<'a, State>,
    params: &Value,
) -> (MutexGuard<'a, State>, bool) {
    let deadline = Instant::now() + DEADLINE;
    let until = params["wait"]["until"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let status = |state: &State| {
        state
            .agents
            .iter()
            .find(|agent| agent["name"] == params["target"])
            .filter(|agent| {
                agent["pane_id"]
                    .as_str()
                    .is_some_and(|pane| state.holding_waits.contains(pane))
            })
            .map(|agent| agent["agent_status"].clone())
    };
    while let Some(now) = status(&state)
        && !until.is_empty()
        && !until.contains(&now)
    {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return (state, false);
        }
        // A status a test sets notifies no one: look again every 50ms.
        state = shared
            .changed
            .wait_timeout(state, left.min(Duration::from_millis(50)))
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .0;
    }
    (state, true)
}

/// Holds a prompt whose `text` starts with one of [`FakeHerdr::holds_prompts_starting`] until
/// they are released; false when they aren't by [`DEADLINE`].
fn held_by_text<'a>(
    shared: &'a Shared,
    mut state: MutexGuard<'a, State>,
    text: &str,
) -> (MutexGuard<'a, State>, bool) {
    let deadline = Instant::now() + DEADLINE;
    while state
        .holding_texts
        .iter()
        .any(|prefix| text.starts_with(prefix.as_str()))
    {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return (state, false);
        }
        state = shared
            .changed
            .wait_timeout(state, left)
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .0;
    }
    (state, true)
}

/// Answers the one request a connection carries; a subscription keeps its connection.
fn serve(shared: &Shared, stream: UnixStream) {
    let mut reader = BufReader::new(&stream);
    let mut line = String::new();
    if reader.read_line(&mut line).unwrap_or(0) == 0 {
        return;
    }
    let request: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
    let mut state = shared.lock();
    state.requests.push(request.clone());
    if state.silent {
        state.unanswered.push(stream);
        return;
    }
    let id = request["id"].clone();
    let mut cut = None;
    let method = request["method"].as_str().unwrap_or_default();
    if state.silent_after.as_deref() == Some(method) {
        state.silent = true;
    }
    let refused = state.refusals.get_mut(method).and_then(VecDeque::pop_front);
    if let Some((code, message)) = refused {
        let error = json!({"id": id, "error": {"code": code, "message": message}});
        let _ = writeln!(&stream, "{error}");
        return;
    }
    if method == "agent.prompt" && launching(&state, &request["params"]["target"]) {
        let target = request["params"]["target"].as_str().unwrap_or_default();
        let error = json!({"id": id, "error": {
            "code": "agent_not_ready",
            "message": format!("agent {target} is not an active named agent"),
        }});
        let _ = writeln!(&stream, "{error}");
        return;
    }
    if method == "events.subscribe"
        && let Some((pane, status)) = state.before_subscribe.take()
    {
        set_status(&mut state, &pane, &status, false);
    }
    // git runs the checkout's hooks, which take what they take: not under the state's lock.
    if method == "worktree.create"
        && let Some((root, home)) = state.worktrees.clone()
    {
        drop(state);
        cut = Some(cut_worktree(&root, &home, &request["params"]));
        state = shared.lock();
    }
    if method == "workspace.close"
        && let Some((closes, then)) = state.cut_off.take()
    {
        if closes {
            workspace_closed(&mut state, &request["params"]);
        }
        then();
        return;
    }
    let result = match method {
        "ping" => json!({"type": "pong", "version": "0.9.5", "protocol": state.protocol}),
        "agent.list" => json!({"type": "agent_list", "agents": state.agents}),
        "workspace.list" => json!({"type": "workspace_list", "workspaces": state.workspaces}),
        "pane.read" => read(&state, &request["params"]),
        "worktree.create" => worktree_created(&mut state, &request["params"], cut),
        "worktree.open" => worktree_opened(&mut state, &request["params"]),
        "workspace.close" => workspace_closed(&mut state, &request["params"]),
        "agent.start" => agent_started(&mut state, &request["params"]),
        "agent.read" => agent_read(&state, &request["params"]),
        "agent.prompt" => agent_prompted(&mut state, &request["params"]),
        "agent.get" => agent_got(&mut state, &request["params"]),
        "agent.send_keys" => keys_sent(&mut state, &request["params"]),
        "agent.wait" => agent_answered(&state, &request["params"]),
        "pane.send_input" => input_sent(&mut state, &request["params"]),
        "pane.process_info" => {
            let pane = request["params"]["pane_id"].as_str().unwrap_or_default();
            json!({"type": "pane_process_info", "process_info": {
                "pane_id": pane,
                "shell_pid": shell_pid(&mut state, pane),
                "foreground_processes": [],
            }})
        }
        "events.subscribe" => json!({"type": "subscription_started"}),
        other => {
            let error = json!({"id": id, "error": {
                "code": "invalid_request",
                "message": format!("invalid request: unknown variant `{other}`"),
            }});
            let _ = writeln!(&stream, "{error}");
            return;
        }
    };
    if method == "agent.list" {
        let watched = |state: &State, pane: &str| {
            state.subscribers.iter().any(|subscriber| {
                subscriber
                    .subscriptions
                    .iter()
                    .any(|sub| sub["type"] == "pane.agent_status_changed" && sub["pane_id"] == pane)
            })
        };
        let due = state
            .overtake
            .as_ref()
            .is_some_and(|overtake| watched(&state, &overtake.pane));
        if let Some(overtake) = state.overtake.take_if(|_| due) {
            (overtake.first)();
            set_status(&mut state, &overtake.pane, &overtake.status, true);
        }
    }
    if method == "agent.prompt" {
        let target = request["params"]["target"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let text = request["params"]["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if state.in_flight.get(&target).is_some_and(|n| *n > 0) {
            state.overlaps.push((target.clone(), text.clone()));
        }
        *state.in_flight.entry(target.clone()).or_default() += 1;
        shared.changed.notify_all();
        let reached;
        (state, reached) = held(shared, state, &request["params"]);
        let reached = reached && {
            let released;
            (state, released) = held_by_text(shared, state, &text);
            released
        };
        if let Some(n) = state.in_flight.get_mut(&target) {
            *n -= 1;
        }
        if !reached {
            let error = json!({"id": id, "error": {
                "code": "timeout",
                "message": "the fake herdr held a prompt past the test's deadline",
            }});
            let _ = writeln!(&stream, "{error}");
            return;
        }
    }
    let _ = writeln!(&stream, "{}", json!({"id": id, "result": result}));
    shared.changed.notify_all();
    if method != "events.subscribe" {
        return;
    }
    let Ok(writer) = stream.try_clone() else {
        return;
    };
    let subscriptions = request["params"]["subscriptions"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let id = state.next_subscriber;
    state.next_subscriber += 1;
    state.subscribers.push(Subscriber {
        id,
        stream: writer,
        subscriptions,
    });
    shared.changed.notify_all();
    drop(state);
    // herdr resets a subscribed connection that sends anything more; the fake drops it.
    let _ = reader.read_line(&mut line);
    shared
        .lock()
        .subscribers
        .retain(|subscriber| subscriber.id != id);
    shared.changed.notify_all();
}

fn read(state: &State, params: &Value) -> Value {
    let pane = params["pane_id"].as_str().unwrap_or_default();
    let screen = state.screens.get(pane).cloned().unwrap_or_default();
    let lines: Vec<&str> = screen.lines().collect();
    let keep = params["lines"]
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(lines.len())
        .min(lines.len());
    let text = lines[lines.len() - keep..].join("\n");
    json!({"type": "pane_read", "read": {
        "pane_id": pane,
        "workspace_id": pane.split(':').next().unwrap_or(pane),
        "tab_id": "t1",
        "source": params["source"],
        "format": "text",
        "text": text,
        "revision": 0,
        "truncated": false,
    }})
}

/// `worktree.create`: a workspace numbered after the ones there are, on a worktree
/// `/worktrees/<repo>/<label>` of the repo at `cwd`, whose one pane is `<workspace>:p1`.
fn worktree_created(state: &mut State, params: &Value, cut: Option<String>) -> Value {
    let (repo, label) = named(params);
    let workspace = new_workspace(state);
    let pane = format!("{workspace}:p1");
    let path = cut.unwrap_or_else(|| format!("/worktrees/{repo}/{label}"));
    state.workspaces.push(json!({
        "workspace_id": workspace,
        "label": label,
        "worktree": {
            "repo_name": repo,
            "repo_key": format!("/repos/{repo}/.git"),
            "repo_root": format!("/repos/{repo}"),
            "checkout_path": path,
            "is_linked_worktree": true,
        },
    }));
    json!({"type": "worktree_created",
        "workspace": {"workspace_id": workspace, "label": label},
        "tab": {"tab_id": format!("{workspace}:t1")},
        "root_pane": {"pane_id": pane, "workspace_id": workspace},
        "worktree": {"path": path, "label": label, "branch": params["branch"]},
    })
}

/// The id of a new workspace: one never given before, `w<count + 1>` while none has closed.
fn new_workspace(state: &mut State) -> String {
    state.last_workspace = state.last_workspace.max(state.workspaces.len()) + 1;
    format!("w{}", state.last_workspace)
}

/// `worktree.open`: a new workspace on the worktree already at `path`.
fn worktree_opened(state: &mut State, params: &Value) -> Value {
    let (repo, label) = named(params);
    let workspace = new_workspace(state);
    let pane = format!("{workspace}:p1");
    let path = params["path"].clone();
    state.workspaces.push(json!({
        "workspace_id": workspace,
        "label": label,
        "worktree": {
            "repo_name": repo,
            "repo_key": format!("/repos/{repo}/.git"),
            "repo_root": format!("/repos/{repo}"),
            "checkout_path": path,
            "is_linked_worktree": true,
        },
    }));
    json!({"type": "worktree_opened",
        "workspace": {"workspace_id": workspace, "label": label},
        "tab": {"tab_id": format!("{workspace}:t1")},
        "root_pane": {"pane_id": pane, "workspace_id": workspace},
        "worktree": {"path": path, "label": label},
    })
}

/// The repo and label a `worktree.create` names.
fn named(params: &Value) -> (String, &str) {
    let repo = Path::new(params["cwd"].as_str().unwrap_or_default())
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    (repo, params["label"].as_str().unwrap_or("worktree"))
}

/// `git worktree add`, as herdr runs it for `worktree.create`.
fn cut_worktree(root: &Path, home: &Path, params: &Value) -> String {
    let (repo, label) = named(params);
    let path = root.join(repo).join(label).display().to_string();
    let param = |key: &str| params[key].as_str().unwrap_or_default().to_owned();
    let mut git = Command::new("git");
    git.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .current_dir(param("cwd"))
        .stdin(Stdio::null())
        .args(["worktree", "add", "--quiet"]);
    // As herdr does: a branch that is there already is checked out as it is, the base unused.
    let branch = param("branch");
    let mut known = Command::new("git");
    known
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .current_dir(param("cwd"))
        .stdin(Stdio::null())
        .args([
            "rev-parse",
            "-q",
            "--verify",
            &format!("refs/heads/{branch}"),
        ]);
    if run(known).code == 0 {
        git.args([&path, &branch]);
    } else {
        git.args(["-b", &branch, &path]).arg(param("base"));
    }
    // In a process group of its own, which is killed whole if it outlives the deadline.
    let made = run(git);
    assert_eq!(made.code, 0, "git worktree add: {made:?}");
    path
}

/// `workspace.close`: the workspace and the agents in its panes go, and whoever watches panes go
/// hears of each.
/// The pid `pane.process_info` gives as the shell of `pane`: one a test set, or the stand-in
/// started for it the first time it is asked; none for a pane a test made nameless.
fn shell_pid(state: &mut State, pane: &str) -> Option<u32> {
    if state.nameless.contains(pane) {
        return None;
    }
    if let Some(pid) = state.shell_pids.get(pane) {
        return Some(*pid);
    }
    let child = state.pane_procs.entry(pane.to_owned()).or_insert_with(|| {
        Command::new("sleep")
            .arg("600")
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start a pane's stand-in shell")
    });
    Some(child.id())
}

/// Ends the stand-in shells of the panes `gone` picks.
fn end_panes(state: &mut State, gone: impl Fn(&str) -> bool) {
    let panes: Vec<String> = state
        .pane_procs
        .keys()
        .filter(|pane| gone(pane))
        .cloned()
        .collect();
    for pane in panes {
        if let Some(mut child) = state.pane_procs.remove(&pane) {
            // The pane's whole group goes, the lines typed into it with it. The stand-in is
            // unreaped until after, so its group's number is still its own.
            if let Some(group) = i32::try_from(child.id())
                .ok()
                .and_then(rustix::process::Pid::from_raw)
            {
                let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn workspace_closed(state: &mut State, params: &Value) -> Value {
    let id = params["workspace_id"].clone();
    if let Some(workspace) = id.as_str() {
        end_panes(state, |pane| pane.split(':').next() == Some(workspace));
    }
    state
        .workspaces
        .retain(|workspace| workspace["workspace_id"] != id);
    let (gone, stay): (Vec<Value>, Vec<Value>) = std::mem::take(&mut state.agents)
        .into_iter()
        .partition(|agent| agent["workspace_id"] == id);
    state.agents = stay;
    for agent in gone {
        let event = json!({
            "event": "pane.closed",
            "data": {"type": "pane_closed", "pane_id": agent["pane_id"], "workspace_id": id},
        });
        tell(state, &event, |sub| sub["type"] == "pane.closed");
    }
    json!({"type": "ok"})
}

/// `agent.start`: an agent named as asked in the pane asked for, still coming up. herdr answers
/// at once; the CLI's `agent start` is what waits, polling `agent.get`.
fn agent_started(state: &mut State, params: &Value) -> Value {
    let pane = params["pane_id"].as_str().unwrap_or_default();
    let workspace = pane.split(':').next().unwrap_or(pane);
    let name = params["name"].as_str().unwrap_or_default().to_owned();
    let blocked = std::mem::take(&mut state.block_next_start);
    state.launches.insert(
        name,
        Launch {
            polls: LAUNCH_POLLS,
            blocked,
        },
    );
    let agent = json!({
        "name": params["name"],
        "agent": params["kind"],
        "agent_status": "unknown",
        "launch_pending": true,
        "pane_id": pane,
        "workspace_id": workspace,
        "tab_id": format!("{workspace}:t1"),
        "terminal_id": format!("term-{pane}"),
        "focused": false,
        "revision": 0,
    });
    state.agents.push(agent.clone());
    let mut argv = vec![params["kind"].clone()];
    argv.extend(params["args"].as_array().cloned().unwrap_or_default());
    json!({"type": "agent_started", "agent": agent, "argv": argv})
}

/// `agent.read`: the screen of the pane the named agent is in.
fn agent_read(state: &State, params: &Value) -> Value {
    let pane = state
        .agents
        .iter()
        .find(|agent| agent["name"] == params["target"])
        .and_then(|agent| agent["pane_id"].as_str())
        .unwrap_or_default();
    read(state, &json!({"pane_id": pane, "source": params["source"]}))
}

/// `agent.prompt`: the named agent starts working, heard by the subscribers watching its pane
/// if it is one of [`FakeHerdr::works_when_prompted`].
fn agent_prompted(state: &mut State, params: &Value) -> Value {
    let pane = state
        .agents
        .iter()
        .find(|agent| agent["name"] == params["target"])
        .and_then(|agent| agent["pane_id"].as_str())
        .map(ToOwned::to_owned);
    let Some(pane) = pane else {
        return json!({"type": "agent_prompted", "agent": Value::Null});
    };
    let heard = state.working_when_prompted.contains(&pane);
    set_status(state, &pane, "working", heard);
    let agent = state.agents.iter().find(|agent| agent["pane_id"] == pane);
    json!({"type": "agent_prompted", "agent": agent.cloned()})
}

/// Whether the agent `target` names is still coming up.
fn launching(state: &State, target: &Value) -> bool {
    target
        .as_str()
        .is_some_and(|name| state.launches.contains_key(name))
}

/// The agent `name`, ready for input: no longer pending, idle.
fn come_up(state: &mut State, name: &str) {
    state.launches.remove(name);
    if let Some(agent) = state.agents.iter_mut().find(|agent| agent["name"] == name) {
        let fields = agent.as_object_mut().expect("an agent is an object");
        fields.remove("launch_pending");
        fields.insert("agent_status".to_owned(), json!("idle"));
        fields.insert("interactive_ready".to_owned(), json!(true));
    }
}

/// `agent.get`: the named agent, one poll further along if it is coming up.
fn agent_got(state: &mut State, params: &Value) -> Value {
    let name = params["target"].as_str().unwrap_or_default().to_owned();
    if let Some(launch) = state.launches.get_mut(&name) {
        if launch.polls > 0 {
            launch.polls -= 1;
        } else if launch.blocked {
            if let Some(agent) = state.agents.iter_mut().find(|agent| agent["name"] == name) {
                agent["agent_status"] = json!("blocked");
            }
        } else {
            come_up(state, &name);
        }
    }
    agent_answered(state, params)
}

/// `agent.send_keys`: an enter answers the trust dialog of an agent blocked coming up.
fn keys_sent(state: &mut State, params: &Value) -> Value {
    let name = params["target"].as_str().unwrap_or_default().to_owned();
    let enter = params["keys"]
        .as_array()
        .is_some_and(|keys| keys.iter().any(|key| key == "enter"));
    if enter
        && state
            .launches
            .get(&name)
            .is_some_and(|launch| launch.blocked)
    {
        come_up(state, &name);
    }
    agent_answered(state, params)
}

/// `agent.wait`: the named agent, as it is.
fn agent_answered(state: &State, params: &Value) -> Value {
    let agent = state
        .agents
        .iter()
        .find(|agent| agent["name"] == params["target"])
        .cloned()
        .unwrap_or(Value::Null);
    json!({"type": "agent_info", "agent": agent})
}

/// Types `text` into the pane, and with an enter among the keys runs it as the pane's shell
/// would, in the sandbox's environment.
fn input_sent(state: &mut State, params: &Value) -> Value {
    let entered = params["keys"]
        .as_array()
        .is_some_and(|keys| keys.iter().any(|key| key == "enter"));
    if entered {
        let text = params["text"].as_str().unwrap_or_default();
        let pane = params["pane_id"].as_str().unwrap_or_default();
        // The line runs as the pane's shell would run it: among the pane's processes, in its
        // process group, while herdr answers. A line that fails ends the pane's shell, as an
        // exec that fails does: nothing to say.
        let group = shell_pid(state, pane).and_then(|pid| i32::try_from(pid).ok());
        let line = |group: Option<i32>| {
            let mut line = Command::new("sh");
            line.args(["-c", text])
                .env_clear()
                .envs(state.pane_env.iter().map(|(k, v)| (k, v)))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            // A pane with no process named runs the line in a group of its own, never the
            // test's, so a kill of the line's group reaches the line alone.
            line.process_group(group.unwrap_or(0));
            line.spawn().map(|child| {
                let own = i32::try_from(child.id()).unwrap_or(0);
                (child, group.unwrap_or(own))
            })
        };
        // A group whose leader ended takes no one: the line runs in a group of its own.
        let (mut child, line_group) = line(group)
            .or_else(|_| line(None))
            .expect("run the pane's line");
        let ended = Arc::clone(&state.lines_ended);
        let deadline = Instant::now() + state.line_deadline;
        thread::spawn(move || {
            // A line still running at the deadline is killed with its whole process group, what
            // it started too: no test leaves one behind.
            while child.try_wait().ok().flatten().is_none() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(50));
            }
            if child.try_wait().ok().flatten().is_none()
                && let Some(group) = rustix::process::Pid::from_raw(line_group)
            {
                let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
            }
            let _ = child.kill();
            let _ = child.wait();
            ended.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
    }
    json!({"type": "ok"})
}
