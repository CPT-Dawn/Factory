//! `devlab job` (#360, ADR 0009): a heavy command waits until room covers what its name needs, the
//! lab's other grants see what it has yet to take, and nothing of it outlives its caller. The
//! world's systemd-run gives each job a cgroup in the sandbox, whose `memory.stat` the tests write.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::Duration;

use rusqlite::Connection;
use rustix::process::{Pid, Signal, kill_process};
use serde_json::Value;

use crate::lab::{
    Agent, FullDemo, Holds, devlab, for_owner, hold, lab_in, owned, write_machine_config,
};
use crate::support::world::{World, poll_until};
use crate::support::{Sandbox, finish, processes_naming, run, spawn, stop_daemon};

/// The lab with a 1 GB host floor, looking at its jobs every 50 ms, on a host with `mb` available.
fn jobs_lab(mb: i64) -> (Sandbox, World) {
    jobs_lab_in(Sandbox::new(), mb)
}

/// [`jobs_lab`] whose requests look again only when a change wakes them.
fn woken_jobs_lab(mb: i64) -> (Sandbox, World) {
    jobs_lab_in(Sandbox::new().env("GANTRY_RECHECK_MS", "600000"), mb)
}

fn jobs_lab_in(sandbox: Sandbox, mb: i64) -> (Sandbox, World) {
    let (sandbox, world) = lab_in(sandbox.env("GANTRY_LOOK_MS", "50"));
    write_machine_config(
        &sandbox,
        r#""hostFloorMB": 1024, "jobRamMB": 4096, "stackRamMB": 1024, "emulatorRamMB": 1024"#,
    );
    sandbox.mem_available_mb(mb);
    (sandbox, world)
}

/// A job whose command says it began and runs until its gate opens.
struct Job {
    child: Child,
    dir: PathBuf,
}

impl Job {
    fn start(sandbox: &Sandbox, wt: &Path, owner: &Agent, name: &str) -> Job {
        let dir = sandbox.path(format!("job-{name}"));
        fs::create_dir(&dir).expect("make the job's dir");
        let command = format!(
            "touch '{0}/began'; while [ ! -e '{0}/gate' ]; do [ -d '{0}' ] || exit 1; sleep 0.02; done",
            dir.display()
        );
        let args = ["job", name, "--wait", "60", "--", "sh", "-c", &command];
        Job {
            child: spawn(for_owner(sandbox, wt, owner.pid(), &args)),
            dir,
        }
    }

    fn began(&self) -> bool {
        self.dir.join("began").exists()
    }

    fn runs(&self) {
        assert!(
            poll_until(|| self.began()),
            "{} never began",
            self.dir.display()
        );
    }

    fn finish(self) -> crate::support::Run {
        fs::write(self.dir.join("gate"), "").expect("open the job's gate");
        finish(self.child)
    }

    fn kill_devlab(&self) {
        let pid = Pid::from_child(&self.child);
        kill_process(pid, Signal::KILL).expect("kill devlab");
    }
}

fn status(sandbox: &Sandbox) -> Value {
    let out = sandbox.gantry(&["status", "--json"]);
    assert_eq!(out.code, 0, "{out:?}");
    serde_json::from_str(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"))
}

fn counts(sandbox: &Sandbox) -> (usize, usize) {
    let lab = &status(sandbox)["lab"];
    let count = |key: &str| lab[key].as_array().map_or(0, Vec::len);
    (count("jobs"), count("queue"))
}

fn holds(sandbox: &Sandbox, jobs: usize, queued: usize) {
    assert!(
        poll_until(|| counts(sandbox) == (jobs, queued)),
        "not {jobs} jobs and {queued} queued: {}",
        status(sandbox)["lab"]
    );
}

/// The cgroups of the jobs' scopes there are now.
fn scopes(sandbox: &Sandbox) -> Vec<PathBuf> {
    let uid = rustix::process::getuid().as_raw();
    let slice = sandbox.path(format!(
        "cgroup/user.slice/user-{uid}.slice/user@{uid}.service/gantry.slice"
    ));
    fs::read_dir(slice).map_or_else(
        |_| Vec::new(),
        |dir| dir.filter_map(|entry| Some(entry.ok()?.path())).collect(),
    )
}

/// Has the one running job hold `mb`, a quarter of it shared, with page cache the kernel would
/// take back beside it.
fn grow(sandbox: &Sandbox, mb: u64) {
    let [scope] = &scopes(sandbox)[..] else {
        panic!("not one scope: {:?}", scopes(sandbox));
    };
    let bytes = |mb: u64| mb * 1024 * 1024;
    let stat = format!(
        "anon {}\nfile {}\nshmem {}\n",
        bytes(mb - mb / 4),
        bytes(9000),
        bytes(mb / 4)
    );
    fs::write(sandbox.path("memory.stat.new"), stat).expect("write a memory.stat");
    fs::rename(sandbox.path("memory.stat.new"), scope.join("memory.stat"))
        .expect("put the memory.stat in place");
}

fn held(sandbox: &Sandbox) -> Value {
    status(sandbox)["lab"]["jobs"][0]["held_mb"].clone()
}

/// Has the job `name` of the worktree demo-a measured at `held_mb`, as a daemon before this one
/// logged it.
fn measure(sandbox: &Sandbox, name: &str, held_mb: u64) {
    let args = [
        "log",
        "job-end",
        "repo=demo-a",
        &format!("job={name}"),
        &format!("held_mb={held_mb}"),
    ];
    let out = sandbox.gantry(&args);
    assert_eq!(out.code, 0, "{out:?}");
}

/// The one `job-end` there is by now.
fn job_end(sandbox: &Sandbox) -> Value {
    assert!(poll_until(|| sandbox.events("job-end").len() == 1));
    sandbox.events("job-end").remove(0)
}

#[test]
fn two_jobs_that_each_need_more_than_half_of_the_room_run_one_after_the_other() {
    // 7 GB over the floor, and each job books 4.
    let (sandbox, world) = jobs_lab(8192);
    let wt = world.worktree("demo-a");
    let (a, b) = (Agent::start(), Agent::start());
    let first = Job::start(&sandbox, &wt, &a, "build");
    first.runs();
    let second = Job::start(&sandbox, &wt, &b, "verify");
    holds(&sandbox, 1, 1);
    assert!(!second.began());

    let first = first.finish();
    second.runs();
    let second = second.finish();

    assert_eq!((first.code, first.stderr.as_str()), (0, ""), "{first:?}");
    assert_eq!(second.code, 0, "{second:?}");
    // It says once what it waits for.
    assert_eq!(
        second.stderr.trim_end(),
        "devlab: waiting: too little memory for job verify (4096 MB free, need 5120)"
    );
    holds(&sandbox, 0, 0);
}

#[test]
fn two_jobs_that_fit_run_together() {
    let (sandbox, world) = jobs_lab(9216);
    let wt = world.worktree("demo-a");
    let (a, b) = (Agent::start(), Agent::start());
    let first = Job::start(&sandbox, &wt, &a, "build");
    let second = Job::start(&sandbox, &wt, &b, "verify");

    first.runs();
    second.runs();
    holds(&sandbox, 2, 0);

    assert_eq!(first.finish().code, 0);
    assert_eq!(second.finish().code, 0);
}

#[test]
fn a_stack_or_an_emulator_is_not_granted_memory_a_running_job_has_yet_to_take() {
    // Less the job's 4 GB, 1 MB short of the floor and a stack or an emulator.
    let (sandbox, world) = jobs_lab(6143);
    let (wt, other) = (world.worktree("demo-a"), world.worktree("demo-b"));
    let agent = Agent::start();
    let job = Job::start(&sandbox, &wt, &agent, "build");
    job.runs();
    let ask = |device: &str| {
        let mut args = vec!["acquire", device, "--wait", "0"];
        if device == "--no-device" {
            args.push("--stack");
        }
        owned(&sandbox, &other, &args)
    };

    let stack = ask("--no-device");
    let emulator = ask("--emulator");

    assert_eq!(stack.code, 75, "{stack:?}");
    assert!(
        stack
            .stderr
            .contains("too little memory to start a stack (2047 MB free, need 2048)"),
        "{stack:?}"
    );
    assert_eq!(emulator.code, 75, "{emulator:?}");
    assert!(
        emulator
            .stderr
            .contains("too little memory for an emulator (2047 MB free, need 2048)"),
        "{emulator:?}"
    );

    // What the job took is off MemAvailable already: only the rest of its need is still booked.
    grow(&sandbox, 3072);
    sandbox.mem_available_mb(3071);
    assert_eq!(ask("--no-device").code, 75);
    sandbox.mem_available_mb(3072);
    let fits = ask("--no-device");
    assert_eq!(fits.code, 0, "{fits:?}");
    assert_eq!(job.finish().code, 0);
}

#[test]
fn a_name_needs_what_its_runs_held_and_the_default_before_the_first() {
    let (sandbox, world) = jobs_lab(20_000);
    let wt = world.worktree("demo-a");
    let agent = Agent::start();
    let need = |job: &Job| {
        job.runs();
        status(&sandbox)["lab"]["jobs"][0]["need_mb"].clone()
    };

    let first = Job::start(&sandbox, &wt, &agent, "build");
    assert_eq!(need(&first), 4096);
    // The most it held is what counts, not what it held last, and its page cache doesn't.
    grow(&sandbox, 6000);
    assert!(poll_until(
        || status(&sandbox)["lab"]["jobs"][0]["peak_mb"] == 6000
    ));
    grow(&sandbox, 100);
    assert!(poll_until(|| held(&sandbox) == 100));
    assert_eq!(first.finish().code, 0);

    let end = job_end(&sandbox);
    assert_eq!(
        (
            &end["repo"],
            &end["job"],
            &end["held_mb"],
            &end["need_mb"],
            &end["outcome"]
        ),
        (
            &"demo-a".into(),
            &"build".into(),
            &6000.into(),
            &4096.into(),
            &"exit 0".into()
        ),
        "{end}"
    );
    fs::remove_dir_all(sandbox.path("job-build")).expect("clear the first run");
    let again = Job::start(&sandbox, &wt, &agent, "build");
    assert_eq!(need(&again), 6000);
    assert_eq!(again.finish().code, 0);
    // Another name of the repo has no runs yet.
    let other = Job::start(&sandbox, &wt, &agent, "verify");
    assert_eq!(need(&other), 4096);
    assert_eq!(other.finish().code, 0);
}

/// Starts a job whose command leaves its session, has `end` end its caller, and checks that no
/// process and no booking of it is left.
fn a_job_leaves_nothing(end: impl FnOnce(&Job, &mut Agent)) {
    let (sandbox, world) = jobs_lab(8192);
    let wt = world.worktree("demo-a");
    let mut agent = Agent::start();
    let mark = sandbox.path("detached");
    let detach = format!("setsid sh -c 'touch {}; exec sleep 300' &", mark.display());
    let dir = sandbox.path("job-build");
    fs::create_dir(&dir).expect("make the job's dir");
    let command = format!("{detach} exec sleep 300");
    let args = ["job", "build", "--", "sh", "-c", &command];
    let job = Job {
        child: spawn(for_owner(&sandbox, &wt, agent.pid(), &args)),
        dir,
    };
    assert!(poll_until(|| mark.exists()), "the job never began");
    let sleeps = || {
        processes_naming(sandbox.path("").as_path())
            .into_iter()
            .filter(|pid| {
                fs::read(format!("/proc/{pid}/cmdline"))
                    .is_ok_and(|line| line == b"sleep\x00300\x00")
            })
            .count()
    };
    assert!(poll_until(|| sleeps() == 2), "{}", sleeps());

    end(&job, &mut agent);

    holds(&sandbox, 0, 0);
    assert!(poll_until(|| sleeps() == 0), "{} left", sleeps());
    assert_eq!(scopes(&sandbox), Vec::<PathBuf>::new());
    finish(job.child);
    assert_eq!(job_end(&sandbox)["job"], "build");
}

#[test]
fn a_job_whose_devlab_is_killed_leaves_no_process_and_no_booking() {
    a_job_leaves_nothing(|job, _| job.kill_devlab());
}

#[test]
fn a_job_whose_agent_exits_leaves_no_process_and_no_booking() {
    a_job_leaves_nothing(|_, agent| agent.exit());
}

#[test]
fn a_waiting_job_whose_devlab_is_killed_leaves_the_queue() {
    let (sandbox, world) = jobs_lab(1024);
    let wt = world.worktree("demo-a");
    let agent = Agent::start();
    let job = Job::start(&sandbox, &wt, &agent, "build");
    holds(&sandbox, 0, 1);

    job.kill_devlab();

    holds(&sandbox, 0, 0);
    finish(job.child);
}

#[test]
fn output_and_exit_code_pass_through_and_what_the_command_left_running_is_stopped() {
    let (sandbox, world) = jobs_lab(8192);
    let wt = world.worktree("demo-a");
    let left = sandbox.path("left");
    let script = format!(
        "setsid sleep 300 >/dev/null 2>&1 & echo $! > '{}'; echo out; echo err >&2; cat; exit 7",
        left.display()
    );
    let mut cmd = devlab(&sandbox, &wt, &["job", "build", "--", "sh", "-c", &script]);
    cmd.env("DEVLAB_OWNER_PID", std::process::id().to_string());
    cmd.stdin(fs::File::open(wt.join("devlab.json")).expect("open some input"));

    let out = run(cmd);

    let input = fs::read_to_string(wt.join("devlab.json")).expect("read the input");
    assert_eq!(
        (out.code, out.stdout.as_str(), out.stderr.as_str()),
        (7, format!("out\n{input}").as_str(), "err\n")
    );
    // By the time it answers, its booking and its processes are gone.
    assert_eq!(counts(&sandbox), (0, 0));
    assert_eq!(scopes(&sandbox), Vec::<PathBuf>::new());
    assert_eq!(job_end(&sandbox)["outcome"], "exit 7");

    let missing = owned(&sandbox, &wt, &["job", "build", "--", "no-such-tool"]);
    assert_eq!(missing.code, 127, "{missing:?}");
}

#[test]
fn a_wait_that_runs_out_gives_the_code_the_other_waits_give() {
    let (sandbox, world) = jobs_lab(5119);
    let wt = world.worktree("demo-a");
    let ask = |wait: &str| {
        let args = ["job", "build", "--wait", wait, "--", "echo", "ran"];
        owned(&sandbox, &wt, &args)
    };

    let (at_once, waited) = (ask("0"), ask("1"));

    let why = "too little memory for job build (5119 MB free, need 5120)";
    assert_eq!(
        (
            at_once.code,
            at_once.stdout.as_str(),
            at_once.stderr.trim_end()
        ),
        (75, "", format!("devlab: gave up after 0 s: {why}").as_str())
    );
    assert_eq!(waited.code, 75, "{waited:?}");
    assert!(
        waited
            .stderr
            .ends_with(&format!("gave up after 1 s: {why}\n")),
        "{waited:?}"
    );
    assert_eq!(counts(&sandbox), (0, 0));
    sandbox.mem_available_mb(5120);
    assert_eq!(ask("0").stdout, "ran\n");
}

#[test]
fn a_job_runs_inside_a_lease_and_a_job_inside_it_books_nothing_more() {
    // Room for the lease's stack and one job.
    let (sandbox, world) = jobs_lab(6144);
    let wt = world.worktree("demo-a");
    let nested = "devlab job inner --wait 0 -- sh -c 'gantry status --json; exit 3'";
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_gantry"), sandbox.path("bin/gantry"))
        .expect("link gantry");

    let out = owned(
        &sandbox,
        &wt,
        &[
            "run",
            "--no-device",
            "--",
            "devlab",
            "job",
            "outer",
            "--",
            "sh",
            "-c",
            nested,
        ],
    );

    assert_eq!(out.code, 3, "{out:?}");
    let shown: Value = serde_json::from_str(&out.stdout).expect("a status");
    let names: Vec<&Value> = shown["lab"]["jobs"]
        .as_array()
        .expect("the jobs")
        .iter()
        .map(|job| &job["name"])
        .collect();
    assert_eq!(names, ["outer"]);
}

/// A request of `agent`'s for `what`, once it said that it waits for `why`.
pub(crate) fn waiting(sandbox: &Sandbox, wt: &Path, agent: &Agent, what: &str, why: &str) -> Child {
    let said = sandbox.path(format!("said-{}", agent.pid()));
    let script = format!(
        "exec devlab acquire {what} --wait 60 2>'{}'",
        said.display()
    );
    let mut cmd = sandbox.command("sh", &["-c", &script]);
    cmd.current_dir(wt)
        .env("DEVLAB_OWNER_PID", agent.pid().to_string());
    let child = spawn(cmd);
    let read = || fs::read_to_string(&said).unwrap_or_default();
    assert!(poll_until(|| read().contains(why)), "{}", read());
    child
}

const STACK: &str = "--no-device --stack";

/// Holds every look at the stacks until it is dropped or opened.
struct StackLooks(Holds);

impl StackLooks {
    const MOST: u32 = 60;

    fn hold(sandbox: &Sandbox) -> StackLooks {
        StackLooks(hold(sandbox, "docker", "ps", StackLooks::MOST))
    }

    /// [`StackLooks::hold`], with each of the `waiting` requests in a look it holds: a job of
    /// `agent`'s that comes and gives up is the change that has them look.
    fn hold_waiting(sandbox: &Sandbox, waiting: u32, wt: &Path, agent: &Agent) -> StackLooks {
        let looks = StackLooks::hold(sandbox);
        a_job_waits_its_turn(sandbox, wt, agent);
        assert!(poll_until(|| (1..=waiting).all(|n| looks.0.began(n))));
        looks
    }

    fn open(&self) {
        (1..=StackLooks::MOST).for_each(|n| self.0.open(n));
    }
}

/// Asserts that `agent`'s job, which has room for its need, waits its turn behind another.
fn a_job_waits_its_turn(sandbox: &Sandbox, wt: &Path, agent: &Agent) {
    let args = ["job", "build", "--wait", "0", "--", "echo", "ran"];
    let job = run(for_owner(sandbox, wt, agent.pid(), &args));
    assert_eq!((job.code, job.stdout.as_str()), (75, ""), "{job:?}");
    assert!(job.stderr.contains("queued behind"), "{job:?}");
}

#[test]
fn a_job_does_not_overtake_a_stack_request_that_was_queued_behind_another() {
    a_job_stays_behind_one_that_was_queued_behind_another(STACK);
}

#[test]
fn a_job_does_not_overtake_an_emulator_request_that_was_queued_behind_another() {
    a_job_stays_behind_one_that_was_queued_behind_another("--emulator");
}

fn a_job_stays_behind_one_that_was_queued_behind_another(what: &str) {
    let (sandbox, world) = woken_jobs_lab(1500);
    let [a, b, c] = ["demo-a", "demo-b", "demo-c"].map(|name| world.worktree(name));
    let (first, second, third) = (Agent::start(), Agent::start(), Agent::start());
    // A job, so that its end is seen at once: no look of its own is held.
    let ahead = Job::start(&sandbox, &a, &first, "verify");
    holds(&sandbox, 0, 1);
    let behind = "job verify (waiting since 0 min for memory)";
    let older = waiting(&sandbox, &b, &second, what, behind);
    let looks = StackLooks::hold_waiting(&sandbox, 1, &c, &third);
    ahead.kill_devlab();
    finish(ahead.child);
    holds(&sandbox, 0, 1);
    // Room for what the older request asks for or for the job, not for both.
    sandbox.mem_available_mb(6143);

    a_job_waits_its_turn(&sandbox, &c, &third);

    looks.open();
    assert_eq!(finish(older).code, 0);
}

#[test]
fn a_job_does_not_overtake_a_stack_request_that_has_yet_to_look() {
    let (sandbox, world) = woken_jobs_lab(6143);
    let [a, b] = ["demo-a", "demo-b"].map(|name| world.worktree(name));
    let (first, second) = (Agent::start(), Agent::start());
    let looks = StackLooks::hold(&sandbox);
    let ask = ["acquire", "--no-device", "--stack", "--wait", "60"];
    let older = spawn(for_owner(&sandbox, &a, first.pid(), &ask));
    holds(&sandbox, 0, 1);

    a_job_waits_its_turn(&sandbox, &b, &second);

    looks.open();
    assert_eq!(finish(older).code, 0);
}

#[test]
fn a_job_goes_before_a_request_that_waits_for_a_slot_until_the_slot_is_free() {
    let (sandbox, world) = woken_jobs_lab(8192);
    let demo = FullDemo::hold(&sandbox, &world);
    let [c, d] = ["demo-c", "demo-d"].map(|name| world.worktree(name));
    let (first, second) = (Agent::start(), Agent::start());
    let older = waiting(&sandbox, &c, &first, STACK, "stack slots");
    let args = ["job", "build", "--wait", "0", "--", "echo", "ran"];
    let job = run(for_owner(&sandbox, &d, second.pid(), &args));
    assert_eq!((job.code, job.stdout.as_str()), (0, "ran\n"), "{job:?}");

    // The slot goes free while the older request is in a look that began before.
    let looks = StackLooks::hold_waiting(&sandbox, 1, &d, &second);
    demo.free_one(&sandbox);
    a_job_waits_its_turn(&sandbox, &d, &second);

    looks.open();
    assert_eq!(finish(older).code, 0);
}

/// The sandbox's home folder is `home`, a name no event may show.
#[test]
fn a_job_is_logged_and_learned_without_the_name_of_the_user_or_their_home() {
    let (sandbox, _world) = jobs_lab(8192);
    let home = sandbox.path("home");
    let agent = Agent::start();
    let job = Job::start(&sandbox, &home, &agent, "deploy home");
    job.runs();
    grow(&sandbox, 2000);
    let peak = || status(&sandbox)["lab"]["jobs"][0]["peak_mb"].clone();
    assert!(poll_until(|| peak() == 2000));
    assert_eq!(job.finish().code, 0);

    let end = job_end(&sandbox);
    assert_eq!(
        (&end["repo"], &end["job"]),
        (&"~".into(), &"deploy ~".into()),
        "{end}"
    );
    fs::remove_dir_all(sandbox.path("job-deploy home")).expect("clear the first run");
    let again = Job::start(&sandbox, &home, &agent, "deploy home");
    again.runs();
    assert_eq!(status(&sandbox)["lab"]["jobs"][0]["need_mb"], 2000);
    assert_eq!(again.finish().code, 0);
}

/// The other owner waits for the slot of the lease the job runs in, so it can't go first.
#[test]
fn a_job_inside_a_lease_does_not_wait_behind_a_request_for_that_leases_slot() {
    let (sandbox, world) = jobs_lab(8192);
    let demo = FullDemo::hold(&sandbox, &world);
    let (wt, agent) = demo.holder(0);
    let waiter = Agent::start();
    let other = world.worktree("demo-c");
    let ask = ["run", "--no-device", "--wait", "60", "--", "true"];
    let queued = spawn(for_owner(&sandbox, &other, waiter.pid(), &ask));
    holds(&sandbox, 0, 1);

    let args = ["job", "build", "--wait", "0", "--", "echo", "ran"];
    let job = run(for_owner(&sandbox, wt, agent.pid(), &args));

    assert_eq!((job.code, job.stdout.as_str()), (0, "ran\n"), "{job:?}");
    demo.free_one(&sandbox);
    assert_eq!(finish(queued).code, 0);
}

/// The first waiter's stack needs the memory the lease's stack holds, so it can't go first.
#[test]
fn a_job_inside_a_lease_does_not_wait_behind_a_request_for_memory() {
    let (sandbox, world) = jobs_lab(8192);
    let (wt, other) = (world.worktree("demo-a"), world.worktree("demo-b"));
    let (a, b, c) = (Agent::start(), Agent::start(), Agent::start());
    let args = ["acquire", "--no-device", "--stack", "--quiet"];
    let lease = run(for_owner(&sandbox, &wt, a.pid(), &args));
    assert_eq!(lease.code, 0, "{lease:?}");
    // A look at the stacks after the lease's came up: room then books nothing more for it.
    assert_eq!(owned(&sandbox, &other, &["acquire", "--no-device"]).code, 0);
    assert_eq!(owned(&sandbox, &other, &["release"]).code, 0);
    assert!(poll_until(|| status(&sandbox)["lab"]["room"]["stacks"] == 0));
    // Room for a small job and none for a stack.
    measure(&sandbox, "small", 100);
    sandbox.mem_available_mb(1500);
    let ask = ["acquire", "--no-device", "--stack", "--wait", "60"];
    let queued = spawn(for_owner(&sandbox, &other, b.pid(), &ask));
    holds(&sandbox, 0, 1);
    let job = |agent: &Agent| {
        let args = ["job", "small", "--wait", "0", "--", "echo", "ran"];
        run(for_owner(&sandbox, &wt, agent.pid(), &args))
    };
    // One outside the lease takes its turn behind the stack, which waits for memory.
    assert!(poll_until(|| job(&c).stderr.contains("queued behind")));

    let inside = job(&a);

    assert_eq!(
        (inside.code, inside.stdout.as_str()),
        (0, "ran\n"),
        "{inside:?}"
    );
    sandbox.mem_available_mb(8192);
    assert_eq!(finish(queued).code, 0);
}

/// The waiting job needs what the running one holds, so it can't go first.
#[test]
fn a_stack_a_running_job_asks_for_does_not_wait_behind_a_waiting_job() {
    let (sandbox, world) = jobs_lab(8192);
    let wt = world.worktree("demo-a");
    let (a, b) = (Agent::start(), Agent::start());
    let gate = sandbox.path("gate");
    let inside = format!(
        "while [ ! -e '{}' ]; do sleep 0.02; done; devlab run --no-device --stack --wait 0 -- echo up",
        gate.display()
    );
    let args = ["job", "verify", "--", "sh", "-c", &inside];
    let outer = spawn(for_owner(&sandbox, &wt, a.pid(), &args));
    holds(&sandbox, 1, 0);
    let waiting = Job::start(&sandbox, &wt, &b, "build");
    holds(&sandbox, 1, 1);

    fs::write(gate, "").expect("open the gate");
    let outer = finish(outer);

    assert_eq!(
        (outer.code, outer.stdout.as_str()),
        (0, "up\n"),
        "{outer:?}"
    );
    assert_eq!(waiting.finish().code, 0);
}

#[test]
fn a_daemon_restart_keeps_a_running_job_and_a_waiting_ones_place() {
    let (sandbox, world) = jobs_lab(8192);
    let wt = world.worktree("demo-a");
    let (a, b) = (Agent::start(), Agent::start());
    let first = Job::start(&sandbox, &wt, &a, "build");
    first.runs();
    let second = Job::start(&sandbox, &wt, &b, "verify");
    holds(&sandbox, 1, 1);

    stop_daemon(&sandbox);

    holds(&sandbox, 1, 1);
    assert!(!second.began());
    // The new daemon measures the first job on.
    grow(&sandbox, 1000);
    sandbox.mem_available_mb(7192);
    assert!(poll_until(
        || status(&sandbox)["lab"]["jobs"][0]["peak_mb"] == 1000
    ));
    sandbox.mem_available_mb(8192);
    assert_eq!(first.finish().code, 0);
    second.runs();
    assert_eq!(second.finish().code, 0);
    let ends = sandbox.events("job-end");
    assert_eq!(ends[0]["held_mb"], 1000, "{ends:?}");
    assert_eq!(ends[0]["outcome"], "exit 0", "{ends:?}");
}

#[test]
fn a_job_that_cannot_be_stopped_keeps_its_booking() {
    let (sandbox, world) = jobs_lab(8192);
    let wt = world.worktree("demo-a");
    let agent = Agent::start();
    let job = Job::start(&sandbox, &wt, &agent, "build");
    job.runs();
    world
        .apply("break systemctl kill")
        .expect("break systemctl");

    job.kill_devlab();
    let log = || fs::read_to_string(sandbox.path("run/gantry/daemon.log")).unwrap_or_default();
    assert!(
        poll_until(|| log().contains("cannot stop devlab-job-")),
        "{}",
        log()
    );
    assert_eq!(counts(&sandbox), (1, 0));

    world.apply("mend systemctl kill").expect("mend systemctl");
    holds(&sandbox, 0, 0);
    finish(job.child);
}

#[test]
fn both_statuses_show_the_running_and_waiting_jobs_with_their_booking() {
    let (sandbox, world) = jobs_lab(8192);
    let wt = world.worktree("demo-a");
    let (a, b) = (Agent::start(), Agent::start());
    let first = Job::start(&sandbox, &wt, &a, "build");
    first.runs();
    sandbox.mem_available_mb(7168);
    grow(&sandbox, 1024);
    let second = Job::start(&sandbox, &wt, &b, "verify");
    holds(&sandbox, 1, 1);
    let owner = |agent: &Agent| format!("sleep:{}", agent.pid());

    let lab = owned(&sandbox, &wt, &["status"]).stdout;
    let gantry = sandbox.gantry(&["status"]).stdout;

    let running = "4.0 GB booked, 1.0 GB held";
    assert!(
        lab.contains(&format!(
            "jobs\n  job 1 build demo-a ({}): {running}, age 0m",
            owner(&a)
        )),
        "{lab}"
    );
    let waiting = format!("{} @ demo-a job verify for ", owner(&b));
    assert!(
        lab.contains(&waiting) && lab.contains(", books 4.0 GB"),
        "{lab}"
    );
    assert!(gantry.contains("lab: 0 leased, 1 job, "), "{gantry}");
    assert!(
        gantry.contains(&format!("job 1 build demo-a {}", owner(&a))) && gantry.contains(running),
        "{gantry}"
    );
    assert!(
        gantry.contains(&format!("queued {} @ demo-a job verify", owner(&b)))
            && gantry.contains(", books 4.0 GB"),
        "{gantry}"
    );
    assert_eq!(first.finish().code, 0);
    assert_eq!(second.finish().code, 0);
}

/// On 25 December two jobs whose containers ran outside their scopes held back 5.2 GB for as long
/// as they ran, and another waited for it (#391).
#[test]
fn a_job_that_stays_far_below_its_booking_gives_most_of_it_back_and_status_shows_the_room() {
    let (sandbox, world) = jobs_lab(8192);
    let wt = world.worktree("demo-a");
    let (a, b) = (Agent::start(), Agent::start());
    let first = Job::start(&sandbox, &wt, &a, "verify");
    first.runs();
    grow(&sandbox, 0);
    let second = Job::start(&sandbox, &wt, &b, "build");
    holds(&sandbox, 1, 1);
    let shown = owned(&sandbox, &wt, &["status"]).stdout;
    assert!(
        shown.contains(" GB free, 4.0 GB room (4.0 GB set aside for 1 job); watcher active"),
        "{shown}"
    );
    assert!(!second.began());

    // Ten minutes on, a quarter of its 4 GB is held back: 7 GB of room, and the other needs 5.
    let db = Connection::open(sandbox.path("state/gantry/lab.db")).expect("open the lab store");
    db.busy_timeout(Duration::from_secs(5))
        .expect("wait for the daemon's writes");
    db.execute("UPDATE jobs SET created = created - 600", [])
        .expect("age the job");

    second.runs();
    assert_eq!(first.finish().code, 0);
    assert_eq!(second.finish().code, 0);
}
