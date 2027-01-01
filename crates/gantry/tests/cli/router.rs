//! `gantry review` across backends: the configured order, quota cooldowns that outlive the
//! daemon, the fallback from Codex to Claude, and each backend's concurrency limit.

use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

use gantry_core::timestamp::Timestamp;
use rustix::process::{Pid, Signal, kill_process};
use serde_json::{Value, json};

use crate::support::{self, Sandbox, world};

pub(crate) const CLEAN_REPORT: &str = r#"## Standards

Nothing.

## Findings ledger

```json
{"findings":[]}
```

FINDINGS: standards_hard=0 standards_judgement=0 spec_findings=0 spec_advisory=0 questions=0 fixed=0 still_present=0 tags=
VERDICT: clean
"#;

/// A fake `codex` body that hits its usage limit, naming `reset` ("12:39 PM") as Codex does.
pub(crate) fn codex_out_of_quota(reset: &str) -> String {
    let message = format!(
        "You\u{2019}ve hit your usage limit. Upgrade to Pro (https://chatgpt.com/explore/pro), visit https://chatgpt.com/settings/usage to purchase more credits or try again at {reset}."
    );
    let error = json!({"type": "error", "message": message});
    let failed = json!({"type": "turn.failed", "error": {"message": message}});
    format!("cat > \"$0.stdin\"\ncat <<'STREAM'\n{error}\n{failed}\nSTREAM\nexit 1")
}

/// A fake `claude` body that keeps its prompt as `bin/claude.stdin` and prints `report` as
/// the result of `--output-format json`.
pub(crate) fn claude_writes(report: &str) -> String {
    let result =
        json!({"type": "result", "subtype": "success", "is_error": false, "result": report});
    format!("cat > \"$0.stdin\"\ncat <<'RESULT'\n{result}\nRESULT")
}

fn now_millis() -> i64 {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis());
    i64::try_from(since).unwrap_or(i64::MAX)
}

fn now_seconds() -> i64 {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    i64::try_from(since).unwrap_or(i64::MAX)
}

/// A minute about two hours from now, as Codex names it on a 12-hour UTC clock ("2:39 PM"),
/// and as the moment it is.
pub(crate) fn reset_in_two_hours() -> (String, Timestamp) {
    let at = (now_seconds() + 7200) / 60 * 60;
    let (hour, minute) = (at / 3600 % 24, at / 60 % 60);
    let half = if hour < 12 { "AM" } else { "PM" };
    let shown = format!("{}:{minute:02} {half}", (hour + 11) % 12 + 1);
    (shown, Timestamp::from_unix_millis(at * 1000))
}

fn event(sandbox: &Sandbox, index: usize) -> Value {
    let lines = sandbox.ledger_lines();
    serde_json::from_str(&lines[index]).unwrap_or(Value::Null)
}

#[test]
fn a_codex_usage_limit_cools_codex_down_to_its_reset_and_reruns_the_review_on_claude() {
    let sandbox = Sandbox::new().env("TZ", "UTC");
    let repo = sandbox.repo();
    // Codex then claude, each on its own model: the default chains are not what this is about.
    configure(
        &sandbox,
        "[[review.backend]]\ncli = \"codex\"\n\n[[review.backend]]\ncli = \"claude\"\nmodel = \"opus\"\neffort = \"high\"\n",
    );
    let (reset, until) = reset_in_two_hours();
    sandbox.fake("codex", &codex_out_of_quota(&reset));
    sandbox.fake("claude", &claude_writes(CLEAN_REPORT));

    let out = sandbox.gantry_in(&repo, &["review", "--json", "main", "t1-r1"]);

    assert_eq!(out.code, 0, "{out:?}");
    let shown: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(shown["verdict"], "clean", "{shown}");
    assert_eq!(shown["backend"], "claude", "{shown}");
    assert_eq!(
        shown["cooled"],
        json!([{"backend": "codex", "until": until.to_string()}]),
        "{shown}"
    );
    let reviews = sandbox.reviews();
    // Claude reviewed it: the report says it is no second vendor's.
    assert_eq!(
        fs::read_to_string(reviews.join("t1-r1.md")).unwrap(),
        format!(
            "> Same-vendor review: Claude reviewed this, not a second vendor.\n\n{CLEAN_REPORT}"
        )
    );
    assert!(
        fs::read_to_string(reviews.join("t1-r1.jsonl"))
            .unwrap()
            .contains("usage limit"),
        "Codex's stream is kept"
    );
    let codex_prompt = fs::read_to_string(sandbox.path("bin/codex.stdin")).unwrap();
    assert!(
        codex_prompt.starts_with("$code-review since main.\n"),
        "{codex_prompt}"
    );
    let claude_prompt = fs::read_to_string(sandbox.path("bin/claude.stdin")).unwrap();
    assert!(
        claude_prompt.starts_with("Review the changes since main.\n"),
        "{claude_prompt}"
    );
    let logged = event(&sandbox, 0);
    assert_eq!(logged["backend"], "claude", "{logged}");
    assert_eq!(logged["model"], "opus", "{logged}");
    assert_eq!(logged["effort"], "high", "{logged}");
    assert_eq!(logged["fallback_from"], "codex", "{logged}");
    assert_eq!(logged["outcome"], "ok", "{logged}");

    let later = sandbox.gantry_in(&repo, &["review", "main", "t2-r1"]);

    assert_eq!(later.code, 0, "{later:?}");
    assert_eq!(
        sandbox.calls("codex").len(),
        1,
        "a later review skips Codex"
    );
    assert_eq!(sandbox.calls("claude").len(), 2);
}

/// Writes the gantry config, `$XDG_CONFIG_HOME/gantry/config.toml`.
pub(crate) fn configure(sandbox: &Sandbox, toml: &str) {
    let dir = sandbox.path("config/gantry");
    fs::create_dir_all(&dir).unwrap_or_default();
    fs::write(dir.join("config.toml"), toml).unwrap_or_default();
}

/// The value that follows `flag` in `argv`.
pub(crate) fn after<'a>(argv: &'a [String], flag: &str) -> Option<&'a str> {
    let at = argv.iter().position(|arg| arg == flag)?;
    argv.get(at + 1).map(String::as_str)
}

/// `sandbox` as a herdr pane: herdr's pane variables are set.
pub(crate) fn in_a_herdr_pane(sandbox: Sandbox) -> Sandbox {
    let socket = sandbox.path("run/herdr.sock");
    sandbox
        .env("HERDR_ENV", "1")
        .env("HERDR_PANE_ID", "w1-1")
        .env("HERDR_SOCKET_PATH", socket)
}

/// A fake body that notes the herdr pane variables it sees in `bin/<cli>.herdr`, then runs
/// `body`.
pub(crate) fn notes_herdr(body: &str) -> String {
    format!(
        "printf '%s %s %s' \"${{HERDR_ENV-unset}}\" \"${{HERDR_PANE_ID-unset}}\" \"${{HERDR_SOCKET_PATH-unset}}\" > \"$0.herdr\"\n{body}"
    )
}

/// What the fake `cli` noted of herdr's pane variables.
pub(crate) fn herdr_seen_by(sandbox: &Sandbox, cli: &str) -> String {
    fs::read_to_string(sandbox.path(format!("bin/{cli}.herdr"))).unwrap_or_default()
}

#[test]
fn a_claude_review_does_not_see_the_callers_herdr_pane() {
    let sandbox = in_a_herdr_pane(Sandbox::new());
    let repo = sandbox.repo();
    configure(&sandbox, "[[review.backend]]\ncli = \"claude\"\n");
    sandbox.fake("claude", &notes_herdr(&claude_writes(CLEAN_REPORT)));

    let out = sandbox.gantry_in(&repo, &["review", "--standalone", "main", "t1"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(herdr_seen_by(&sandbox, "claude"), "unset unset unset");
}

#[test]
fn a_codex_review_does_not_see_the_callers_herdr_pane() {
    let sandbox = in_a_herdr_pane(Sandbox::new());
    let repo = sandbox.repo();
    configure(&sandbox, "[[review.backend]]\ncli = \"codex\"\n");
    sandbox.fake("codex", &notes_herdr(&codex_writes(CLEAN_REPORT)));

    let out = sandbox.gantry_in(&repo, &["review", "--standalone", "main", "t1"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(herdr_seen_by(&sandbox, "codex"), "unset unset unset");
}

#[test]
fn the_config_file_sets_the_backend_order_model_and_effort() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    configure(
        &sandbox,
        "[[review.backend]]\ncli = \"claude\"\nmodel = \"sonnet\"\neffort = \"medium\"\n\n\
         [[review.backend]]\ncli = \"codex\"\n",
    );
    sandbox.fake("claude", &claude_writes(CLEAN_REPORT));

    let out = sandbox.gantry_in(&repo, &["review", "--standalone", "main", "t1"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert!(sandbox.calls("codex").is_empty(), "claude comes first");
    let argv = &sandbox.calls("claude")[0];
    assert_eq!(after(argv, "--model"), Some("sonnet"), "{argv:?}");
    assert_eq!(after(argv, "--effort"), Some("medium"), "{argv:?}");
    let logged = event(&sandbox, 0);
    assert_eq!(logged["backend"], "claude", "{logged}");
    assert_eq!(logged["model"], "sonnet", "{logged}");
    assert_eq!(logged["effort"], "medium", "{logged}");
}

#[test]
fn the_config_file_sets_codexs_model_effort_and_timeout() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    configure(
        &sandbox,
        "[[review.backend]]\ncli = \"codex\"\nmodel = \"gpt-test\"\neffort = \"low\"\ntimeout = 1\n",
    );
    sandbox.fake("codex", "exec sleep 30");

    let out = sandbox.gantry_in(&repo, &["review", "--standalone", "main", "t1"]);

    assert_eq!(out.code, 124, "{out:?}");
    assert!(
        out.stderr
            .starts_with("gantry: code-review: codex timed out after 1s"),
        "{out:?}"
    );
    let argv = &sandbox.calls("codex")[0];
    assert_eq!(after(argv, "-m"), Some("gpt-test"), "{argv:?}");
    assert_eq!(
        after(argv, "-c"),
        Some("model_reasoning_effort=\"low\""),
        "{argv:?}"
    );
}

#[test]
fn a_broken_config_is_refused_in_one_line_naming_the_file() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    configure(
        &sandbox,
        "[[review.backend]]\ncli = \"claude\"\nconcurrency = 0\n",
    );

    let out = sandbox.gantry_in(&repo, &["review", "--standalone", "main", "t1"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(out.stderr_lines().len(), 1, "{out:?}");
    assert!(out.stderr.contains("config.toml"), "{out:?}");
    assert!(sandbox.calls("claude").is_empty());
}

/// A fake `codex` body that notes `start` in `bin/codex.log`, waits for a line on the fifo
/// `gate`, notes `end`, and writes `report`.
pub(crate) fn codex_waits_for(gate: &std::path::Path, report: &str) -> String {
    format!(
        "out=\nwhile [ $# -gt 0 ]; do [ \"$1\" = -o ] && out=$2; shift; done\n\
         cat > /dev/null\n\
         echo start >> \"$0.log\"\n\
         read go < '{gate}'\n\
         echo end >> \"$0.log\"\n\
         cat > \"$out\" <<'REPORT'\n{report}REPORT",
        gate = gate.display()
    )
}

pub(crate) fn gate(sandbox: &Sandbox) -> std::path::PathBuf {
    let gate = sandbox.path("gate");
    let made = std::process::Command::new("mkfifo").arg(&gate).status();
    assert!(made.is_ok_and(|status| status.success()), "mkfifo {gate:?}");
    gate
}

/// Lets one waiting fake through `gate` once it waits there, for up to [`support::DEADLINE`]:
/// a fake that never comes fails the test instead of hanging it. Open it again only once the
/// next fake waits, as the last one may still hold it open.
pub(crate) fn open(gate: &std::path::Path) {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    // Without a reader, a FIFO refuses a writer that will not wait (ENXIO), so each try returns.
    let nonblock = i32::try_from(rustix::fs::OFlags::NONBLOCK.bits()).unwrap_or_default();
    let mut writer = None;
    let waited = world::poll_until(|| {
        writer = fs::OpenOptions::new()
            .write(true)
            .custom_flags(nonblock)
            .open(gate)
            .ok();
        writer.is_some()
    });
    assert!(waited, "no fake waited at {gate:?}");
    let written = writer.map(|mut writer| writer.write_all(b"go\n"));
    assert!(
        matches!(written, Some(Ok(()))),
        "the gate {gate:?} took no go: {written:?}"
    );
}

pub(crate) fn codex_log(sandbox: &Sandbox) -> Vec<String> {
    support::lines_of(&sandbox.path("bin/codex.log"))
}

/// Whether process `pid` has a socket open: a review's CLI has one only while it talks to
/// the daemon, which is where it waits for a slot.
fn holds_a_socket(pid: u32) -> bool {
    fs::read_dir(format!("/proc/{pid}/fd")).is_ok_and(|fds| {
        fds.flatten().any(|fd| {
            fs::read_link(fd.path()).is_ok_and(|to| to.to_string_lossy().starts_with("socket:"))
        })
    })
}

pub(crate) const ONE_CODEX: &str = "[[review.backend]]\ncli = \"codex\"\nconcurrency = 1\n";

const ONE_CODEX_THEN_CLAUDE: &str = "[[review.backend]]\ncli = \"codex\"\nconcurrency = 1\n\n\
     [[review.backend]]\ncli = \"claude\"\n";

/// Codex held by review `t1` at `gate`, in a sandbox that runs Codex, then Claude, and `t2`
/// waiting for Codex's one slot.
fn t2_waits_for_codex(
    sandbox: &Sandbox,
    codex: &str,
) -> (std::process::Child, std::process::Child) {
    let repo = sandbox.repo();
    configure(sandbox, ONE_CODEX_THEN_CLAUDE);
    sandbox.fake("codex", codex);
    sandbox.fake("claude", &claude_writes(CLEAN_REPORT));
    let review = |label: &str| {
        let mut cmd = sandbox.gantry_command(&["review", "--standalone", "main", label, "--json"]);
        cmd.current_dir(&repo);
        support::spawn(cmd)
    };
    let first = review("t1");
    assert!(
        world::poll_until(|| codex_log(sandbox).len() == 1),
        "codex never started"
    );
    let second = review("t2");
    assert!(
        world::poll_until(|| review_queue(sandbox).len() == 1),
        "t2 never queued, with Claude free"
    );
    (first, second)
}

/// The backend a finished review's `--json` names.
fn backend_of(review: std::process::Child) -> Value {
    let run = support::finish(review);
    assert_eq!(run.code, 0, "{run:?}");
    let shown: Value = serde_json::from_str(&run.stdout).unwrap_or_default();
    shown["backend"].clone()
}

#[test]
fn a_review_takes_claude_once_it_has_waited_ten_minutes_for_another_vendors_slot() {
    let sandbox = Sandbox::new();
    let skew = sandbox.path("clock-skew");
    let sandbox = sandbox.env("GANTRY_CLOCK_SKEW_FILE", &skew);
    let gate = gate(&sandbox);
    let (first, second) = t2_waits_for_codex(&sandbox, &codex_waits_for(&gate, CLEAN_REPORT));

    // The next daemon takes t2's ask up again, which counts from when it first asked.
    fs::write(&skew, "601").unwrap();
    support::end_daemon(&sandbox, Signal::TERM);

    assert_eq!(backend_of(second), "claude");
    open(&gate);
    assert_eq!(backend_of(first), "codex");
}

#[test]
fn a_waiting_review_takes_claude_at_once_when_the_other_vendor_runs_out() {
    let sandbox = Sandbox::new();
    let gate = gate(&sandbox);
    let (reset, _) = reset_in_two_hours();
    let codex = format!(
        "echo start >> \"$0.log\"\nread go < '{}'\n{}",
        gate.display(),
        codex_out_of_quota(&reset)
    );
    let (first, second) = t2_waits_for_codex(&sandbox, &codex);

    open(&gate);

    assert_eq!(backend_of(first), "claude");
    assert_eq!(backend_of(second), "claude");
    assert_eq!(codex_log(&sandbox).len(), 1, "t2 never tried codex");
}

#[test]
fn a_review_finding_its_only_backend_full_queues_for_it() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    configure(&sandbox, ONE_CODEX);
    let gate = gate(&sandbox);
    sandbox.fake("codex", &codex_waits_for(&gate, CLEAN_REPORT));
    sandbox.fake("claude", &claude_writes(CLEAN_REPORT));
    let review = |label: &str| {
        let mut cmd = sandbox.gantry_command(&["review", "--standalone", "main", label, "--json"]);
        cmd.current_dir(&repo);
        support::spawn(cmd)
    };
    let first = review("t1");
    assert!(
        world::poll_until(|| codex_log(&sandbox).len() == 1),
        "codex never started"
    );
    let second = review("t2");
    let queued = second.id();
    assert!(
        world::poll_until(|| holds_a_socket(queued)),
        "t2 never asked for a slot"
    );
    assert_eq!(
        codex_log(&sandbox),
        ["start"],
        "t2 waits while t1 holds codex"
    );

    open(&gate);
    assert!(
        world::poll_until(|| codex_log(&sandbox).len() == 3),
        "t2 never got codex: {:?}",
        codex_log(&sandbox)
    );
    open(&gate);
    let (first, second) = (support::finish(first), support::finish(second));

    for run in [&first, &second] {
        assert_eq!(run.code, 0, "{run:?}");
        let shown: Value = serde_json::from_str(&run.stdout).unwrap();
        assert_eq!(shown["backend"], "codex", "{shown}");
    }
    assert_eq!(codex_log(&sandbox), ["start", "end", "start", "end"]);
    assert!(sandbox.calls("claude").is_empty());
}

/// Kills the daemon the way a crash would, and waits until its socket stops answering.
pub(crate) fn kill_daemon(sandbox: &Sandbox) {
    support::end_daemon(sandbox, Signal::KILL);
}

/// How many reviews `gantry status` says run on the pool `name`.
fn running_on(sandbox: &Sandbox, name: &str) -> Option<u64> {
    let status = sandbox.gantry(&["status", "--json"]);
    let status: Value = serde_json::from_str(&status.stdout).ok()?;
    status["review"]
        .as_array()?
        .iter()
        .find(|pool| pool["name"] == name)?["running"]
        .as_u64()
}

#[test]
fn a_running_reviews_slot_outlives_a_daemon_restart_until_the_review_ends() {
    // As systemd stops the daemon for a restart or an upgrade, and as a crash would.
    for signal in [Signal::TERM, Signal::KILL] {
        let sandbox = Sandbox::new();
        let repo = sandbox.repo();
        configure(&sandbox, ONE_CODEX_THEN_CLAUDE);
        let gate = gate(&sandbox);
        sandbox.fake("codex", &codex_waits_for(&gate, CLEAN_REPORT));
        sandbox.fake("claude", &claude_writes(CLEAN_REPORT));
        let mut first = sandbox.gantry_command(&["review", "--standalone", "main", "t1"]);
        first.current_dir(&repo);
        let first = support::spawn(first);
        assert!(
            world::poll_until(|| codex_log(&sandbox).len() == 1),
            "codex never started"
        );

        support::end_daemon(&sandbox, signal);
        let mut second = sandbox.gantry_command(&["review", "--standalone", "main", "t2"]);
        second.current_dir(&repo);
        let second = support::spawn(second);

        assert!(
            world::poll_until(|| review_queue(&sandbox).len() == 1),
            "{signal:?}: t1 still holds codex, so t2 waits"
        );
        assert_eq!(running_on(&sandbox, "codex"), Some(1), "{signal:?}");
        open(&gate);
        assert!(
            world::poll_until(|| codex_log(&sandbox).len() == 3),
            "{signal:?}: t2 never got t1's slot"
        );
        open(&gate);
        let second = support::finish(second);
        assert_eq!(second.code, 0, "{signal:?}: {second:?}");
        let first = support::finish(first);
        assert_eq!(first.code, 0, "{signal:?}: {first:?}");
        assert!(
            world::poll_until(|| running_on(&sandbox, "codex") == Some(0)),
            "{signal:?}: t1's slot outlived t1"
        );
    }
}

#[test]
fn a_review_that_died_while_no_daemon_ran_holds_no_slot() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    configure(&sandbox, ONE_CODEX_THEN_CLAUDE);
    let gate = gate(&sandbox);
    sandbox.fake("codex", &codex_waits_for(&gate, CLEAN_REPORT));
    let mut first = sandbox.gantry_command(&["review", "--standalone", "main", "t1"]);
    first.current_dir(&repo);
    let first = support::spawn(first);
    assert!(
        world::poll_until(|| codex_log(&sandbox).len() == 1),
        "codex never started"
    );
    kill_daemon(&sandbox);

    support::kill_group(first.id(), Signal::KILL);
    support::finish(first);

    assert_eq!(running_on(&sandbox, "codex"), Some(0));
    // The review's codex runs in a group of its own: let it end.
    open(&gate);
}

#[test]
fn a_cooldown_outlives_a_daemon_restart() {
    let sandbox = Sandbox::new().env("TZ", "UTC");
    let repo = sandbox.repo();
    let (reset, _) = reset_in_two_hours();
    sandbox.fake("codex", &codex_out_of_quota(&reset));
    sandbox.fake("claude", &claude_writes(CLEAN_REPORT));
    let first = sandbox.gantry_in(&repo, &["review", "--standalone", "main", "t1"]);
    assert_eq!(first.code, 0, "{first:?}");

    kill_daemon(&sandbox);
    let later = sandbox.gantry_in(&repo, &["review", "--standalone", "main", "t2", "--json"]);

    assert_eq!(later.code, 0, "{later:?}");
    let shown: Value = serde_json::from_str(&later.stdout).unwrap();
    assert_eq!(shown["backend"], "claude", "{shown}");
    assert_eq!(
        sandbox.calls("codex").len(),
        1,
        "codex is still cooling down"
    );
}

#[test]
fn every_backend_out_of_quota_exits_75_naming_when_to_retry() {
    let sandbox = Sandbox::new().env("TZ", "UTC");
    let repo = sandbox.repo();
    configure(&sandbox, "[[review.backend]]\ncli = \"codex\"\n");
    let (reset, until) = reset_in_two_hours();
    sandbox.fake("codex", &codex_out_of_quota(&reset));

    let out = sandbox.gantry_in(&repo, &["review", "--standalone", "main", "t1"]);

    assert_eq!(out.code, 75, "{out:?}");
    assert_eq!(out.stderr_lines().len(), 1, "{out:?}");
    assert_eq!(
        out.stderr,
        format!(
            "gantry: code-review: every review backend is out of quota (codex until {until}); retry after {until}\n"
        )
    );
    let logged = event(&sandbox, 0);
    assert_eq!(logged["outcome"], "error", "{logged}");
    let again = sandbox.gantry_in(&repo, &["review", "--standalone", "main", "t2"]);
    assert_eq!(again.code, 75, "{again:?}");
    assert_eq!(
        sandbox.calls("codex").len(),
        1,
        "a cooling backend is not run"
    );
}

#[test]
fn what_the_config_leaves_unset_is_left_to_codexs_own_config() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    configure(
        &sandbox,
        "[[review.backend]]\ncli = \"codex\"\nmodel = \"gpt-test\"\n",
    );
    fs::create_dir_all(sandbox.path("home/.codex")).unwrap();
    fs::write(
        sandbox.path("home/.codex/config.toml"),
        "model = \"gpt-own\"\nmodel_reasoning_effort = \"xhigh\"\n",
    )
    .unwrap();
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));

    let out = sandbox.gantry_in(&repo, &["review", "--standalone", "main", "t1"]);

    assert_eq!(out.code, 0, "{out:?}");
    let argv = &sandbox.calls("codex")[0];
    assert_eq!(after(argv, "-m"), Some("gpt-test"), "{argv:?}");
    let settings: Vec<&str> = argv
        .windows(2)
        .filter(|pair| pair[0] == "-c")
        .map(|pair| pair[1].as_str())
        .collect();
    assert_eq!(
        settings,
        ["web_search=\"disabled\""],
        "no effort or other setting is passed: {argv:?}"
    );
    let disabled: Vec<&str> = argv
        .windows(2)
        .filter(|pair| pair[0] == "--disable")
        .map(|pair| pair[1].as_str())
        .collect();
    assert_eq!(
        disabled,
        [
            "image_generation",
            "browser_use",
            "computer_use",
            "in_app_browser",
            "plugins",
            "goals",
            "tool_suggest",
            "multi_agent"
        ],
        "{argv:?}"
    );
    let logged = event(&sandbox, 0);
    assert_eq!(logged["model"], "gpt-test", "{logged}");
    assert_eq!(logged["effort"], "xhigh", "{logged}");
}

/// A fake `codex` body that writes `report` at once.
fn codex_writes(report: &str) -> String {
    format!(
        "out=\nwhile [ $# -gt 0 ]; do [ \"$1\" = -o ] && out=$2; shift; done\n\
         cat > /dev/null\n\
         cat > \"$out\" <<'REPORT'\n{report}REPORT"
    )
}

/// The places of the reviews `gantry status` says wait for a slot, oldest first: who waits and
/// since when, without what for, which a daemon says only once the review asks it.
fn review_queue(sandbox: &Sandbox) -> Vec<Value> {
    let status = sandbox.gantry(&["status", "--json"]);
    let mut queue = serde_json::from_str::<Value>(&status.stdout)
        .ok()
        .and_then(|status| status["review_queue"].as_array().cloned())
        .unwrap_or_default();
    for place in queue.iter_mut().filter_map(Value::as_object_mut) {
        place.remove("waits_for");
        place.remove("stand_in");
    }
    queue
}

#[test]
fn a_review_queued_when_the_daemon_stops_waits_on_under_the_next_from_its_first_ask() {
    // As systemd stops the daemon for a restart or an upgrade, and as a crash would.
    for signal in [Signal::TERM, Signal::KILL] {
        let sandbox = Sandbox::new();
        let repo = sandbox.repo();
        configure(&sandbox, ONE_CODEX);
        let gate = gate(&sandbox);
        sandbox.fake("codex", &codex_waits_for(&gate, CLEAN_REPORT));
        let review = |label: &str| {
            let mut cmd =
                sandbox.gantry_command(&["review", "--standalone", "main", label, "--json"]);
            cmd.current_dir(&repo);
            support::spawn(cmd)
        };
        let first = review("t1");
        assert!(
            world::poll_until(|| codex_log(&sandbox).len() == 1),
            "codex never started"
        );
        let second = review("t2");
        let mut queued = Vec::new();
        assert!(
            world::poll_until(|| {
                queued = review_queue(&sandbox);
                queued.len() == 1
            }),
            "t2 never queued"
        );

        support::end_daemon(&sandbox, signal);

        assert!(
            world::poll_until(|| review_queue(&sandbox) == queued),
            "t2 no longer waits from when it first asked: {:?} then {:?}",
            queued,
            review_queue(&sandbox)
        );
        open(&gate);
        assert!(
            world::poll_until(|| codex_log(&sandbox).len() == 3),
            "t2 never got codex: {:?}",
            codex_log(&sandbox)
        );
        open(&gate);
        let (first, second) = (support::finish(first), support::finish(second));
        for run in [&first, &second] {
            assert_eq!(run.code, 0, "{signal:?}: {run:?}");
            let shown: Value = serde_json::from_str(&run.stdout).unwrap();
            assert_eq!(shown["backend"], "codex", "{shown}");
        }
        assert_eq!(codex_log(&sandbox), ["start", "end", "start", "end"]);
    }
}

/// One connection to the daemon asking for a slot as a review does (`review.acquire`).
struct Ask {
    lines: std::io::BufReader<std::os::unix::net::UnixStream>,
}

impl Ask {
    /// Asks for the one codex slot for review `label` of `repo`, again at place `resume`
    /// when it names one, as the review CLI asks; the daemon is the one the sandbox runs.
    fn new(sandbox: &Sandbox, repo: &str, label: &str, resume: Option<i64>) -> Ask {
        use std::io::Write;
        let socket = sandbox.path("run/gantry/gantry.sock");
        let mut stream = std::os::unix::net::UnixStream::connect(&socket)
            .unwrap_or_else(|e| panic!("cannot reach the daemon at {socket:?}: {e}"));
        stream
            .set_read_timeout(Some(support::DEADLINE))
            .unwrap_or_default();
        let request = json!({
            "id": 1,
            "method": "review.acquire",
            "params": {
                "backends": [{"name": "codex", "concurrency": 1}],
                "review": {"repo": repo, "label": label},
                "resume": resume,
            },
        });
        writeln!(stream, "{request}").unwrap_or_default();
        Ask {
            lines: std::io::BufReader::new(stream),
        }
    }

    /// The place the daemon's `queued` line tells this ask, failing the test on any other
    /// line or none within [`support::DEADLINE`].
    fn place(&mut self) -> i64 {
        use std::io::BufRead;
        let mut line = String::new();
        let read = self.lines.read_line(&mut line);
        let said: Value = serde_json::from_str(&line)
            .unwrap_or_else(|e| panic!("no queued line ({read:?}, {e}): {line:?}"));
        said["queued"]
            .as_i64()
            .unwrap_or_else(|| panic!("not a queued line: {said}"))
    }
}

#[test]
fn two_asks_for_one_review_back_from_a_restart_in_reverse_order_each_wait_at_their_own_place() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    configure(&sandbox, ONE_CODEX);
    let gate = gate(&sandbox);
    sandbox.fake("codex", &codex_waits_for(&gate, CLEAN_REPORT));
    let mut cmd = sandbox.gantry_command(&["review", "--standalone", "main", "t1", "--json"]);
    cmd.current_dir(&repo);
    let holder = support::spawn(cmd);
    assert!(
        world::poll_until(|| codex_log(&sandbox).len() == 1),
        "codex never started"
    );
    // Two asks of this one process for one review: the review CLI never makes them (#209).
    let repo_name = repo.display().to_string();
    let mut first = Ask::new(&sandbox, &repo_name, "t2", None);
    let first_at = first.place();
    let mut queued = Vec::new();
    assert!(
        world::poll_until(|| {
            queued = review_queue(&sandbox);
            queued.len() == 1
        }),
        "the first ask never queued"
    );
    // A moment later, so each ask has a first-ask time of its own.
    let since = queued[0]["since"].as_i64().unwrap_or_default();
    assert!(
        world::poll_until(|| now_millis() > since),
        "the clock stood still"
    );
    let mut second = Ask::new(&sandbox, &repo_name, "t2", None);
    let second_at = second.place();
    assert!(
        world::poll_until(|| {
            queued = review_queue(&sandbox);
            queued.len() == 2
        }),
        "the second ask never queued"
    );
    assert_ne!(queued[0]["since"], queued[1]["since"], "{queued:?}");

    kill_daemon(&sandbox);
    drop((first, second));

    assert!(
        world::poll_until(|| review_queue(&sandbox) == queued),
        "the restart lost a place: {queued:?} then {:?}",
        review_queue(&sandbox)
    );
    let mut second = Ask::new(&sandbox, &repo_name, "t2", Some(second_at));
    assert_eq!(second.place(), second_at, "the second lost its place");
    let mut first = Ask::new(&sandbox, &repo_name, "t2", Some(first_at));
    assert_eq!(first.place(), first_at, "the first lost its place");
    assert_eq!(review_queue(&sandbox), queued, "a first ask moved");

    drop(second);

    assert!(
        world::poll_until(|| review_queue(&sandbox) == queued[..1]),
        "settling the second took the first's place: {:?}",
        review_queue(&sandbox)
    );
    drop(first);
    open(&gate);
    let holder = support::finish(holder);
    assert_eq!(holder.code, 0, "{holder:?}");
}

/// A fake `claude` body that fails as `claude -p` does at its limit: the message as the
/// `result` of its JSON on stdout, or on stderr, and exit 1.
fn claude_fails(message: &str, on_stderr: bool) -> String {
    if on_stderr {
        return format!("cat > \"$0.stdin\"\ncat >&2 <<'MESSAGE'\n{message}\nMESSAGE\nexit 1");
    }
    let result =
        json!({"type": "result", "subtype": "success", "is_error": true, "result": message});
    format!("cat > \"$0.stdin\"\ncat <<'RESULT'\n{result}\nRESULT\nexit 1")
}

/// Claude, then Codex, as the backends: Claude fails with `failure`, Codex reviews.
fn claude_fails_then_codex_reviews(sandbox: &Sandbox, failure: &str) -> std::path::PathBuf {
    let repo = sandbox.repo();
    configure(
        sandbox,
        "[[review.backend]]\ncli = \"claude\"\n\n[[review.backend]]\ncli = \"codex\"\n",
    );
    sandbox.fake("claude", failure);
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));
    repo
}

/// Claude's 12-hour clock for a reset, as its limit message writes it: `2:39pm`.
fn claude_clock(reset: &str) -> String {
    reset.replace(' ', "").to_lowercase()
}

#[test]
fn a_claude_quota_failure_cools_the_pool_and_the_chain_moves_to_the_next_backend() {
    let (reset, _) = reset_in_two_hours();
    let clock = claude_clock(&reset);
    let epoch = now_seconds() + 7200;
    let failures = [
        claude_fails(
            &format!("You've hit your session limit \u{b7} resets {clock}"),
            false,
        ),
        claude_fails(
            "You've hit your weekly limit \u{b7} resets Mon 12:00am",
            false,
        ),
        claude_fails(
            &format!("Usage limit reached \u{b7} limit resets {clock}"),
            false,
        ),
        claude_fails(&format!("Claude AI usage limit reached|{epoch}"), true),
        claude_fails(
            "API Error: 429 {\"type\":\"error\",\"error\":{\"type\":\"rate_limit_error\",\"message\":\"This request would exceed your account's rate limit.\"}}",
            false,
        ),
        claude_fails("You've hit your limit", true),
    ];
    for failure in &failures {
        let sandbox = Sandbox::new().env("TZ", "UTC");
        let repo = claude_fails_then_codex_reviews(&sandbox, failure);

        let out = sandbox.gantry_in(&repo, &["review", "--standalone", "--json", "main", "t1"]);

        assert_eq!(out.code, 0, "{failure}: {out:?}");
        let shown: Value = serde_json::from_str(&out.stdout).unwrap();
        assert_eq!(shown["backend"], "codex", "{failure}: {shown}");
        assert_eq!(
            shown["cooled"][0]["backend"], "claude",
            "{failure}: {shown}"
        );
        assert_eq!(event(&sandbox, 0)["fallback_from"], "claude", "{failure}");
        let status = sandbox.gantry(&["status", "--json"]);
        let status: Value = serde_json::from_str(&status.stdout).unwrap();
        let claude = status["review"]
            .as_array()
            .and_then(|pools| pools.iter().find(|pool| pool["name"] == "claude"))
            .unwrap_or(&Value::Null);
        assert_eq!(claude["quota"], "cooling", "{failure}: {status}");
        let later = sandbox.gantry_in(&repo, &["review", "--standalone", "main", "t2"]);
        assert_eq!(later.code, 0, "{later:?}");
        assert_eq!(
            sandbox.calls("claude").len(),
            1,
            "{failure}: claude is cooling down"
        );
    }
}

#[test]
fn a_named_claude_reset_ends_the_cooldown_and_without_one_it_lasts_an_hour() {
    let (reset, until) = reset_in_two_hours();
    let sandbox = Sandbox::new().env("TZ", "UTC");
    let named = format!(
        "You've hit your session limit \u{b7} resets {}",
        claude_clock(&reset)
    );
    let repo = claude_fails_then_codex_reviews(&sandbox, &claude_fails(&named, false));

    let out = sandbox.gantry_in(&repo, &["review", "--standalone", "--json", "main", "t1"]);

    assert_eq!(out.code, 0, "{out:?}");
    let shown: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(
        shown["cooled"],
        json!([{"backend": "claude", "until": until.to_string()}]),
        "{shown}"
    );

    let sandbox = Sandbox::new().env("TZ", "UTC");
    let repo = claude_fails_then_codex_reviews(
        &sandbox,
        &claude_fails("API Error: 429 rate_limit_error", false),
    );
    let before = i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_millis()),
    )
    .unwrap_or(0);

    let out = sandbox.gantry_in(&repo, &["review", "--standalone", "--json", "main", "t1"]);

    assert_eq!(out.code, 0, "{out:?}");
    let shown: Value = serde_json::from_str(&out.stdout).unwrap();
    let hour = 3_600_000;
    let until = shown["cooled"][0]["until"]
        .as_str()
        .and_then(Timestamp::parse);
    assert!(
        until.is_some_and(
            |until| (before + hour..=before + hour + 60_000).contains(&until.unix_millis())
        ),
        "an hour on: {shown}"
    );
}

#[test]
fn a_claude_failure_that_is_no_quota_moves_to_the_next_harness_with_no_cooldown() {
    let sandbox = Sandbox::new().env("TZ", "UTC");
    let repo = claude_fails_then_codex_reviews(
        &sandbox,
        &claude_fails(
            "API Error: 500 internal server error; request 429 failed",
            false,
        ),
    );

    let out = sandbox.gantry_in(&repo, &["review", "--standalone", "main", "t1"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(sandbox.calls("codex").len(), 1, "codex takes the review");
    let event = event(&sandbox, 0);
    assert_eq!(event["outcome"], "ok", "{event}");
    assert_eq!(event["failed"], "claude", "{event}");
    let status = sandbox.gantry(&["status", "--json"]);
    assert!(!status.stdout.contains("cooling"), "{status:?}");
}

#[test]
fn status_forgets_the_cooldown_of_a_pool_the_config_no_longer_has() {
    let sandbox = Sandbox::new().env("TZ", "UTC");
    let repo = sandbox.repo();
    let (reset, _) = reset_in_two_hours();
    sandbox.fake("codex", &codex_out_of_quota(&reset));
    sandbox.fake("claude", &claude_writes(CLEAN_REPORT));
    let first = sandbox.gantry_in(&repo, &["review", "--standalone", "main", "t1"]);
    assert_eq!(first.code, 0, "{first:?}");

    configure(&sandbox, "[[review.backend]]\ncli = \"claude\"\n");
    let status = sandbox.gantry(&["status"]);
    assert_eq!(status.code, 0, "{status:?}");
    fs::remove_file(sandbox.path("config/gantry/config.toml")).expect("drop the config");
    let later = sandbox.gantry_in(&repo, &["review", "--standalone", "main", "t2"]);

    assert_eq!(later.code, 0, "{later:?}");
    assert_eq!(
        sandbox.calls("codex").len(),
        2,
        "codex's cooldown went with its pool"
    );
}

/// The quota `gantry status` shows for the pool `name`.
fn pool_quota(sandbox: &Sandbox, name: &str) -> Value {
    let out = sandbox.gantry(&["status", "--json"]);
    assert_eq!(out.code, 0, "{out:?}");
    let status: Value = serde_json::from_str(&out.stdout).unwrap_or(Value::Null);
    status["review"]
        .as_array()
        .and_then(|pools| pools.iter().find(|pool| pool["name"] == name))
        .map_or(Value::Null, |pool| pool["quota"].clone())
}

#[test]
fn a_cooled_codex_pool_is_lifted_once_its_plan_reads_room_again() {
    let sandbox = Sandbox::new().env("TZ", "UTC");
    let clock = sandbox.path("clock-skew");
    let sandbox = sandbox.env("GANTRY_CLOCK_SKEW_FILE", &clock);
    let repo = sandbox.repo();
    configure(
        &sandbox,
        "[[review.backend]]\ncli = \"codex\"\n\n[[review.backend]]\ncli = \"claude\"\n",
    );
    let (reset, _) = reset_in_two_hours();
    sandbox.fake("codex", &codex_out_of_quota(&reset));
    sandbox.fake("claude", &claude_writes(CLEAN_REPORT));
    let first = sandbox.gantry_in(&repo, &["review", "--standalone", "main", "t1"]);
    assert_eq!(first.code, 0, "{first:?}");
    assert_eq!(pool_quota(&sandbox, "codex"), "cooling");

    // The plan is reset early; the keeper asks again once its last ask is five minutes old.
    crate::codex::answers(&sandbox, &crate::codex::reply(3.0, 4.0));
    fs::write(&clock, "360").unwrap();

    assert_ne!(pool_quota(&sandbox, "codex"), "cooling");
    sandbox.fake("codex", &codex_writes(CLEAN_REPORT));
    let later = sandbox.gantry_in(&repo, &["review", "--standalone", "--json", "main", "t2"]);
    assert_eq!(later.code, 0, "{later:?}");
    let shown: Value = serde_json::from_str(&later.stdout).unwrap();
    assert_eq!(shown["backend"], "codex", "{shown}");
}

#[test]
fn a_cooled_claude_pool_is_lifted_once_its_status_line_reads_room_again() {
    let sandbox = Sandbox::new().env("TZ", "UTC");
    let repo =
        claude_fails_then_codex_reviews(&sandbox, &claude_fails("You've hit your limit", true));
    let first = sandbox.gantry_in(&repo, &["review", "--standalone", "main", "t1"]);
    assert_eq!(first.code, 0, "{first:?}");
    assert_eq!(pool_quota(&sandbox, "claude"), "cooling");

    crate::claude::statusline(&sandbox, 5.0, now_seconds() + 3600);

    assert_ne!(pool_quota(&sandbox, "claude"), "cooling");
}

#[test]
fn a_codex_limit_hit_after_a_daemon_restart_passes_the_review_on() {
    for signal in [Signal::TERM, Signal::KILL] {
        let sandbox = Sandbox::new().env("TZ", "UTC");
        let repo = sandbox.repo();
        configure(&sandbox, ONE_CODEX_THEN_CLAUDE);
        let gate = gate(&sandbox);
        let (reset, _) = reset_in_two_hours();
        let limit = codex_out_of_quota(&reset);
        sandbox.fake(
            "codex",
            &format!(
                "echo start >> \"$0.log\"\nread go < '{}'\n{limit}",
                gate.display()
            ),
        );
        sandbox.fake("claude", &claude_writes(CLEAN_REPORT));
        let mut review =
            sandbox.gantry_command(&["review", "--standalone", "main", "t1", "--json"]);
        review.current_dir(&repo);
        let review = support::spawn(review);
        assert!(
            world::poll_until(|| codex_log(&sandbox).len() == 1),
            "codex never started"
        );

        support::end_daemon(&sandbox, signal);
        open(&gate);
        let review = support::finish(review);

        assert_eq!(review.code, 0, "{signal:?}: {review:?}");
        let shown: Value = serde_json::from_str(&review.stdout).unwrap();
        assert_eq!(shown["backend"], "claude", "{signal:?}: {shown}");
        assert_eq!(
            shown["cooled"][0]["backend"], "codex",
            "{signal:?}: {shown}"
        );
        assert_eq!(pool_quota(&sandbox, "codex"), "cooling", "{signal:?}");
    }
}

#[test]
fn a_review_that_ends_after_a_daemon_restart_still_reports_its_quota() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    configure(&sandbox, ONE_CODEX_THEN_CLAUDE);
    let gate = gate(&sandbox);
    sandbox.fake("codex", &codex_waits_for(&gate, CLEAN_REPORT));
    let mut review = sandbox.gantry_command(&["review", "--standalone", "main", "t1"]);
    review.current_dir(&repo);
    let review = support::spawn(review);
    assert!(
        world::poll_until(|| codex_log(&sandbox).len() == 1),
        "codex never started"
    );
    assert_eq!(pool_quota(&sandbox, "codex"), "unknown");

    support::stop_daemon(&sandbox);
    open(&gate);
    let review = support::finish(review);

    assert_eq!(review.code, 0, "{review:?}");
    assert_eq!(pool_quota(&sandbox, "codex"), "available");
}

#[test]
fn a_signal_to_the_review_alone_ends_its_reviewer_too() {
    for signal in [Signal::TERM, Signal::INT, Signal::HUP] {
        let sandbox = Sandbox::new();
        let repo = sandbox.repo();
        configure(&sandbox, "[[review.backend]]\ncli = \"codex\"\n");
        sandbox.fake("codex", "echo $$ > \"$0.pid\"\nexec sleep 60");
        let mut review = sandbox.gantry_command(&["review", "--standalone", "main", "t1"]);
        review.current_dir(&repo);
        let review = support::spawn(review);
        let pid = world::wait_until(&sandbox.path("bin/codex.pid"), |pid| pid.ends_with('\n'));

        signal_alone(&review, signal);
        let review = support::finish(review);

        assert_ne!(review.code, 0, "{signal:?}: {review:?}");
        assert!(
            crate::agy::died(pid.trim()),
            "{signal:?}: codex {} still runs",
            pid.trim()
        );
    }
}

#[test]
fn a_review_started_to_ignore_a_hangup_outlives_one() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    configure(&sandbox, "[[review.backend]]\ncli = \"codex\"\n");
    let gate = gate(&sandbox);
    sandbox.fake("codex", &codex_waits_for(&gate, CLEAN_REPORT));
    // As nohup starts it.
    let gantry = sandbox.gantry_command(&[]);
    let mut review = sandbox.command("/bin/sh", &["-c", "trap '' HUP; exec \"$@\"", "sh"]);
    review
        .arg(gantry.get_program())
        .args(["review", "--standalone", "main", "t1"])
        .current_dir(&repo);
    let review = support::spawn(review);
    assert!(
        world::poll_until(|| codex_log(&sandbox).len() == 1),
        "codex never started"
    );

    signal_alone(&review, Signal::HUP);
    open(&gate);
    let review = support::finish(review);

    assert_eq!(review.code, 0, "{review:?}");
}

/// Sends `signal` to the process `child` and to nothing else of its group.
fn signal_alone(child: &std::process::Child, signal: Signal) {
    let pid = i32::try_from(child.id()).ok().and_then(Pid::from_raw);
    let sent = pid.map(|pid| kill_process(pid, signal));
    assert!(matches!(sent, Some(Ok(()))), "{signal:?}: {sent:?}");
}
