//! `gantry doctor` on a temp home: a healthy one is ok on every check, and each test breaks what
//! one check looks at. The shapes a check must tell apart are the core's tests.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use serde_json::{Value, json};

use crate::claude;
use crate::hook::{address_list, private_addresses};
use crate::support::world::poll_until;
use crate::support::{Run, Sandbox, seed, stop_daemon, zone_at_ten};

const DAY: u64 = 86_400;

/// A sandbox whose home, repos, state and daemon are as the checks want them.
struct Home {
    sandbox: Sandbox,
}

fn hook(command: &str) -> Value {
    json!([{"hooks": [{"type": "command", "command": command}]}])
}

fn settings() -> Value {
    json!({
        "modelSettings": {"claude-opus-5-6": {"effortLevel": "medium"}},
        "hooks": {
            "PreToolUse": [{"matcher": "Bash|Monitor|REPL|Edit|Write|NotebookEdit|Agent", "hooks": [
                {"type": "command", "command": "gantry hook pre-tool", "onFailure": "block"}]}],
            "PermissionRequest": hook("gantry hook permission-request"),
            "PostToolUse": hook("gantry hook post-tool"),
            "SubagentStop": hook("gantry hook subagent-stop"),
            "StopFailure": hook("gantry hook stop-failure"),
            "SessionStart": [{"matcher": "compact", "hooks": [
                {"type": "command", "command": "gantry hook after-compact"}]}],
            "Notification": hook("bash ~/.claude/hooks/notify.sh"),
        }
    })
}

/// The local date `days` ago.
fn date(days: i64) -> jiff::civil::Date {
    let today = TimeZone::system().to_datetime(Timestamp::now()).date();
    today.checked_sub(days.days()).unwrap()
}

/// The day `days` ago, as EXPERIMENTS.md writes one.
fn day(days: i64) -> String {
    date(days).to_string()
}

/// The moment `hours` ago, as Claude Code and GitHub write one.
fn moment(hours: i64) -> String {
    let at = Timestamp::now().checked_sub(hours.hours()).unwrap();
    at.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// The last finished ISO week, as the scorecards are named.
fn last_week() -> String {
    let week = date(7).iso_week_date();
    format!("{}-W{:02}", week.year(), week.week())
}

fn reply(model: &str, hours_ago: i64) -> String {
    json!({
        "type": "assistant", "sessionId": "s", "cwd": "/tmp", "timestamp": moment(hours_ago),
        "message": {"id": format!("m{hours_ago}{model}"), "role": "assistant", "model": model,
                    "content": [], "usage": {"input_tokens": 1, "output_tokens": 1}}
    })
    .to_string()
        + "\n"
}

impl Home {
    fn new() -> Home {
        Home::of(Sandbox::new())
    }

    fn of(sandbox: Sandbox) -> Home {
        let home = Home { sandbox };
        home.put("home/.claude/settings.json", &settings().to_string());
        home.put("home/.claude/hooks/notify.sh", "");
        home.put(
            "home/.claude/CLAUDE.md",
            "Run `gantry status` and `devlab run -- x`.\n",
        );
        home.put(
            "home/.claude/agents/builder.md",
            "---\nname: builder\nmodel: sonnet\nskills:\n  - tdd\n---\nWork.\n",
        );
        home.put(
            "home/.claude/cache/model-catalog/a-cc.json",
            r#"{"catalog": {"config": {"models": [{"id": "claude-opus-5-6", "section": "main"},
                {"id": "claude-opus-5-5", "section": "overflow"}]}}}"#,
        );
        // Skills are links into the harness checkout, as on the real machine.
        home.put(
            "home/Kode/DotFiles/skills/tdd/SKILL.md",
            "---\nname: tdd\n---\nTest first.\n",
        );
        fs::create_dir_all(home.path("home/.claude/skills")).unwrap();
        home.link("home/Kode/DotFiles/skills/tdd", "home/.claude/skills/tdd");
        home.put(
            "home/.claude/projects/-tmp/new.jsonl",
            &reply("claude-opus-5-6", 1),
        );
        home.put(
            "home/.claude/projects/-tmp/old.jsonl",
            &reply("claude-opus-5-6", 24 * 8),
        );

        home.repo("DotFiles");
        home.put(
            "home/Kode/DotFiles/gantry-records/EXPERIMENTS.md",
            &open_experiment(3),
        );
        home.put(
            "home/Kode/DotFiles/gantry-records/experiments/2026-01.md",
            &format!("## E1: old  (kept)\n- Result {}: fine.\n", day(5)),
        );
        home.put(
            &format!(
                "home/Kode/DotFiles/gantry-records/scorecards/{}.md",
                last_week()
            ),
            "# Week\n",
        );
        home.commit("DotFiles");

        home.repo("App");
        home.put(
            "home/Kode/App/AGENTS.md",
            "Read `docs/guide.md`; builds land in `dist/`.\n",
        );
        home.put("home/Kode/App/docs/guide.md", "");
        home.put("home/Kode/App/.gitignore", "dist/\n");
        home.put("home/Kode/App/.githooks/pre-push", "");
        home.commit("App");
        home.git("App", &["config", "core.hooksPath", ".githooks"]);

        fs::create_dir_all(home.path("home/.local/bin")).unwrap();
        symlink(
            env!("CARGO_BIN_EXE_gantry"),
            home.path("home/.local/bin/gantry"),
        )
        .unwrap();
        fs::create_dir_all(home.path("state/gantry/scratch/App")).unwrap();
        // A gh that serves App's runs, and nothing once `gh-down` exists.
        home.sandbox.fake(
            "gh",
            &format!(
                r#"[ -e '{down}' ] && {{ echo 'gh: not logged in' >&2; exit 1; }}
for path; do :; done
body='{{"workflow_runs":[]}}'
case "$path" in
  */actions/runs*page=1) [ "$(basename "$PWD")" = App ] && body=$(cat '{runs}');;
  */pulls*) body='[]'; [ "$(basename "$PWD")" = App ] && [ -e '{pulls}' ] && body=$(cat '{pulls}');;
esac
printf 'HTTP/2.0 200 OK\n\n%s' "$body""#,
                down = home.path("gh-down").display(),
                runs = home.path("runs.json").display(),
                pulls = home.path("pulls.json").display()
            ),
        );
        home.runs(&[("success", 40)]);
        home.weekly(12.0);
        home
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.sandbox.path(rel)
    }

    fn put(&self, rel: &str, text: &str) {
        let path = self.path(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn link(&self, to: &str, at: &str) {
        symlink(self.path(to), self.path(at)).unwrap();
    }

    fn git(&self, repo: &str, args: &[&str]) -> String {
        self.sandbox.git(&self.path("home/Kode").join(repo), args)
    }

    fn repo(&self, name: &str) {
        self.sandbox
            .kode_repo(name, &format!("git@github.com:CPT-Dawn/{name}.git"));
    }

    fn commit(&self, repo: &str) {
        self.git(repo, &["add", "-A"]);
        self.git(repo, &["commit", "-q", "-m", "chore: a change"]);
    }

    /// Changes the settings with `edit`.
    fn settings(&self, edit: impl FnOnce(&mut Value)) {
        let mut settings = settings();
        edit(&mut settings);
        self.put("home/.claude/settings.json", &settings.to_string());
    }

    /// Gives App's main one push run per (conclusion, hours ago), and has the daemon's stats read them.
    fn runs(&self, runs: &[(&str, i64)]) {
        let runs: Vec<Value> = runs
            .iter()
            .map(|(conclusion, hours)| {
                json!({"id": 1000 - hours, "name": "check", "event": "push", "head_branch": "main",
                       "head_sha": format!("sha{hours}"), "status": "completed",
                       "conclusion": conclusion, "run_attempt": 1, "created_at": moment(*hours)})
            })
            .collect();
        self.put(
            "runs.json",
            &json!({"total_count": runs.len(), "workflow_runs": runs}).to_string(),
        );
        self.collect();
    }

    fn collect(&self) {
        let out = self.sandbox.gantry(&["stats", "collect"]);
        assert_eq!(out.code, 0, "{out:?}");
    }

    /// Has Claude Code's status line report the weekly window as `used` percent spent.
    fn weekly(&self, used: f64) {
        let resets = Timestamp::now().as_second() + 3600;
        claude::hook(&self.sandbox, &claude::statusline_input(5.0, resets, used));
    }

    fn doctor(&self) -> Run {
        self.sandbox.gantry(&["doctor"])
    }

    /// The checks that are not ok, each with its level and what it found first.
    fn found(&self) -> Vec<(String, String, String)> {
        let out = self.sandbox.gantry(&["doctor", "--json"]);
        let seen: Value =
            serde_json::from_str(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"));
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        seen["checks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|check| check["level"] != "ok")
            .map(|c| {
                (
                    text(&c["check"]),
                    text(&c["level"]),
                    text(&c["findings"][0]["what"]),
                )
            })
            .collect()
    }

    /// Asserts that `check` alone is not ok: it is at `level`, and its finding says `words`.
    #[track_caller]
    fn only(&self, check: &str, level: &str, words: &str) {
        let found = self.found();
        assert_eq!(found.len(), 1, "{found:?}");
        let (at, how, what) = &found[0];
        assert_eq!((at.as_str(), how.as_str()), (check, level), "{found:?}");
        assert!(what.contains(words), "{found:?}");
        let code = self.doctor().code;
        assert_eq!(code, if level == "failure" { 10 } else { 0 });
    }
}

/// An EXPERIMENTS.md whose one experiment has been open for `days` days.
fn open_experiment(days: i64) -> String {
    format!(
        "# Experiments\n\n## E2: a try  (open)\n- Change: abc, {}.\n",
        day(days)
    )
}

/// Sets when the file or folder at `path` last changed to `days` days ago.
fn age(path: &Path, days: u64) {
    let at = SystemTime::now() - Duration::from_secs(days * DAY);
    fs::File::open(path).unwrap().set_modified(at).unwrap();
}

#[test]
fn a_healthy_home_is_ok_on_every_check_and_the_line_names_the_report() {
    let home = Home::new();
    let out = home.doctor();
    let report = home.path("state/gantry/doctor.md");
    let line = format!(
        "doctor: 17 ok, 0 warnings, 0 failures, private-address guard off → {}\n",
        report.display()
    );
    let text = fs::read_to_string(&report).unwrap();
    assert_eq!(
        (out.code, out.stdout.as_str()),
        (0, line.as_str()),
        "{out:?}\n{text}"
    );
    assert_eq!(text.matches(": ok\n").count(), 17, "{text}");

    let status = home.sandbox.gantry(&["status"]);
    assert_eq!(
        status.stdout_lines().last(),
        Some(&"doctor: 17 ok, 0 warnings, 0 failures, 0m ago"),
        "{status:?}"
    );
    // A run by hand is no daily run.
    assert_eq!(home.sandbox.events("doctor"), Vec::<Value>::new());
}

/// Writes the owner's list of private addresses, with the given mode.
fn private_list(home: &Home, text: &str, mode: u32) {
    private_addresses(&home.sandbox, text);
    fs::set_permissions(
        address_list(&home.sandbox),
        fs::Permissions::from_mode(mode),
    )
    .unwrap();
}

#[test]
fn the_doctor_counts_the_addresses_the_guard_holds_and_never_names_one() {
    let home = Home::new();
    private_list(
        &home,
        "# mine\nsomeone@example.invalid\nother@example.invalid\n",
        0o600,
    );
    let out = home.doctor();
    let report = fs::read_to_string(home.path("state/gantry/doctor.md")).unwrap();
    assert!(
        out.stdout.contains("17 ok") && out.stdout.contains("guard holds 2 addresses"),
        "{out:?}"
    );
    assert!(report.contains("guard holds 2 addresses"), "{report}");
    let json = home.sandbox.gantry(&["doctor", "--json"]).stdout;
    assert!(json.contains("guard holds 2 addresses"), "{json}");
    for said in [&out.stdout, &report, &json] {
        assert!(!said.contains("example.invalid"), "{said}");
    }

    private_list(&home, "someone@example.invalid\n", 0o600);
    assert!(home.doctor().stdout.contains("guard holds 1 address →"));
}

#[test]
fn a_list_of_private_addresses_others_can_read_or_nobody_can_warns() {
    let home = Home::new();
    for mode in [0o640, 0o604, 0o644] {
        private_list(&home, "someone@example.invalid\n", mode);
        home.only("private-addresses", "warning", "group or others");
    }
    private_list(
        &home,
        "someone@example.invalid\nSome One <other@example.invalid>\n",
        0o600,
    );
    home.only("private-addresses", "warning", "line 2");
    // A folder where the file belongs: not even root reads it as a list.
    let list = address_list(&home.sandbox);
    fs::remove_file(&list).unwrap();
    fs::create_dir(&list).unwrap();
    home.only("private-addresses", "warning", "can't tell");
    let said = home.sandbox.gantry(&["doctor", "--json"]).stdout;
    assert!(!said.contains("example.invalid"), "{said}");
    fs::remove_dir(&list).unwrap();
    std::os::unix::fs::symlink(home.path("gone"), &list).unwrap();
    home.only("private-addresses", "warning", "a link to nothing");
}

#[test]
fn a_config_that_still_lists_the_addresses_fails_the_doctor() {
    let home = Home::new();
    let config = home.path("config/gantry/config.toml");
    let text = fs::read_to_string(&config).unwrap_or_default();
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(&config, format!("{text}\n[hook]\nprivate_addresses = []\n")).unwrap();
    home.only("private-addresses", "failure", "private_addresses");
}

#[test]
fn a_hook_that_is_missing_or_cannot_run_fails() {
    let home = Home::new();
    home.settings(|s| s["hooks"]["StopFailure"] = json!([]));
    home.only("hooks", "failure", "StopFailure");
    home.settings(|_| {});
    fs::remove_file(home.path("home/.claude/hooks/notify.sh")).unwrap();
    home.only("hooks", "failure", "~/.claude/hooks/notify.sh");
}

#[test]
fn a_model_the_catalog_does_not_list_fails_and_an_overflow_one_warns() {
    let home = Home::new();
    home.settings(|s| s["modelSettings"] = json!({"claude-opus-5-5": {}}));
    home.only("models", "warning", "overflow");
    home.settings(|_| {});
    // A review chain's model, from Gantry's own config.
    let chain = "[review.chains]\nhard = [\"claude:claude-gone-1:high\"]\n";
    home.put("config/gantry/config.toml", chain);
    let found = home.found();
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0]
            .2
            .contains("the hard review chain names `claude-gone-1`"),
        "{found:?}"
    );
}

/// A `[[trial]]` of eight lines, its first a blank one.
const TRIAL: &str = r#"
[[trial]]
role = "builder"
tier = "standard"
default = "claude:opus:medium"
challenger = "claude:sonnet:high"
lowest_percent = 20

"#;

/// Asserts that the doctor refuses `config` at `line`, saying `why`.
#[track_caller]
fn refuses_trial(config: &str, line: usize, why: &str) {
    let home = Home::new();
    home.put("config/gantry/config.toml", config);
    home.only(
        "models",
        "warning",
        &format!("config.toml line {line}: {why}"),
    );
}

#[test]
fn a_trial_per_role_and_tier_is_taken_and_its_claude_models_are_checked() {
    let home = Home::new();
    let least = TRIAL.replace("lowest_percent = 20\n", "");
    let other_role = TRIAL.replace("builder", "reviewer");
    let other_tier = TRIAL.replace("standard", "hard");
    home.put(
        "config/gantry/config.toml",
        &format!("{least}{other_role}{other_tier}"),
    );
    assert_eq!(home.found(), []);
    home.put(
        "config/gantry/config.toml",
        &TRIAL.replace("sonnet", "claude-gone-1"),
    );
    home.only(
        "models",
        "failure",
        "the builder trial at standard names `claude-gone-1`",
    );
}

#[test]
fn a_second_trial_for_a_role_and_tier_is_refused() {
    refuses_trial(
        &format!("{TRIAL}{TRIAL}"),
        11,
        "a second trial for builder at standard",
    );
}

#[test]
fn a_trial_for_an_unknown_role_is_refused() {
    refuses_trial(
        &TRIAL.replace("builder", "planner"),
        3,
        "\"planner\" is no role",
    );
}

#[test]
fn a_trial_with_a_lowest_share_outside_5_to_50_percent_is_refused() {
    for percent in ["4.9", "51"] {
        refuses_trial(
            &TRIAL.replace("20", percent),
            7,
            &format!("lowest_percent is {percent}"),
        );
    }
}

#[test]
fn a_trial_with_a_proof_too_weak_for_its_tier_is_refused() {
    for (tier, percent) in [("standard", "79"), ("standard", "100"), ("hard", "95")] {
        let trial = TRIAL.replace("standard", tier);
        refuses_trial(
            &format!("{trial}proof_percent = {percent}\n"),
            9,
            &format!("proof_percent is {percent}"),
        );
    }
}

#[test]
fn a_trial_at_a_tier_that_keeps_its_fixed_setting_is_refused() {
    for tier in ["trivial", "spec", "stnadard"] {
        refuses_trial(
            &TRIAL.replace("standard", tier),
            4,
            &format!("\"{tier}\" has no trials"),
        );
    }
}

#[test]
fn a_trial_with_settings_two_effort_steps_apart_is_refused() {
    refuses_trial(
        &TRIAL.replace("sonnet:high", "opus:xhigh"),
        6,
        "claude:opus:xhigh is more than one effort step",
    );
}

#[test]
fn a_trial_that_names_max_is_refused() {
    refuses_trial(
        &TRIAL.replace("medium", "max"),
        5,
        "\"claude:opus:max\" names max",
    );
    refuses_trial(
        &TRIAL.replace("claude:opus:medium", "claude:claude-opus-max:medium"),
        5,
        "\"claude:claude-opus-max:medium\" names max",
    );
}

#[test]
fn an_agent_definition_or_skill_whose_front_matter_names_max_fails() {
    let home = Home::new();
    for front in ["effort: max", "model: claude-opus-max"] {
        for (file, name) in [
            (
                "home/.claude/agents/builder.md",
                "~/.claude/agents/builder.md",
            ),
            (
                "home/Kode/DotFiles/skills/tdd/SKILL.md",
                "~/.claude/skills/tdd/SKILL.md",
            ),
        ] {
            let was = fs::read_to_string(home.path(file)).unwrap();
            home.put(file, &format!("---\n{front}\n---\nWork.\n"));
            let found = home.found();
            assert!(
                found.iter().any(|(check, level, what)| check == "models"
                    && level == "failure"
                    && what.contains(&format!("{name} names max"))),
                "{front}: {found:?}"
            );
            home.put(file, &was);
        }
    }
}

#[test]
fn the_effort_the_owner_picks_for_their_own_session_is_left_alone() {
    let home = Home::new();
    home.settings(|s| {
        s["effortLevel"] = json!("max");
        s["modelSettings"] = json!({"claude-opus-5-6": {"effortLevel": "max"}});
        s["env"] = json!({"CLAUDE_CODE_EFFORT_LEVEL": "max"});
    });
    assert_eq!(home.found(), []);
}

#[test]
fn a_trial_that_leaves_out_or_misspells_a_key_is_refused() {
    refuses_trial(
        &TRIAL.replace("role = \"builder\"\n", ""),
        2,
        "missing field `role`",
    );
    refuses_trial(
        &TRIAL.replace("lowest_percent", "lowest"),
        7,
        "unknown field `lowest`",
    );
}

#[test]
fn a_dead_skill_link_and_a_missing_preload_fail() {
    let home = Home::new();
    home.link("nowhere", "home/.claude/skills/old");
    home.only("skills", "failure", "~/.claude/skills/old");
    fs::remove_file(home.path("home/.claude/skills/old")).unwrap();
    home.put(
        "home/.claude/agents/builder.md",
        "---\nskills:\n  - gone\n---\n",
    );
    home.only(
        "skills",
        "failure",
        "~/.claude/agents/builder.md preloads the skill `gone`",
    );
}

#[test]
fn a_quoted_command_the_binary_lacks_fails() {
    let home = Home::new();
    // Every command of devlab, as its help lists them, is one.
    let lab = home.sandbox.gantry(&["lab", "help", "--json"]);
    let help = serde_json::from_str::<Value>(&lab.stdout).unwrap()["help"]
        .as_str()
        .unwrap()
        .to_owned();
    let commands: String = help
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("devlab "))
        .filter_map(|line| line.split_whitespace().next())
        .map(|command| format!("`devlab {command}`\n"))
        .collect();
    assert!(commands.contains("devlab acquire"), "{commands}");
    home.put(
        "home/.claude/CLAUDE.md",
        &format!("{commands}`gantry lab reserve`, `gantry quota claude`, `gantry doctor --json`"),
    );
    assert_eq!(home.found(), []);
    // In a skill, reached through its link.
    home.put(
        "home/Kode/DotFiles/skills/tdd/more.md",
        "Run `gantry spawn <label>`.\n",
    );
    home.only(
        "commands",
        "failure",
        "~/.claude/skills/tdd/more.md quotes `gantry spawn`",
    );
}

#[test]
fn what_still_calls_gantry_by_its_old_name_warns() {
    let home = Home::new();
    home.put("home/Kode/App/scripts/log.sh", "factory log friction a=b\n");
    home.put("home/Kode/App/scripts/new.sh", "gantry log friction a=b\n");
    home.put("home/Kode/App/docs/guide.md", "It was a factory.\n");
    home.commit("App");
    home.only(
        "alias",
        "warning",
        "App still calls `factory`: scripts/log.sh",
    );
    home.put("home/Kode/App/scripts/log.sh", "gantry log friction a=b\n");
    // Beside the binary: a link leads into a repo, and is that repo's to name.
    home.put(
        "home/.local/bin/nightly",
        "#!/bin/sh\nexec factory stats collect\n",
    );
    home.link("home/.local/bin/nightly", "home/.local/bin/linked");
    home.only(
        "alias",
        "warning",
        "~/.local/bin still calls `factory`: nightly",
    );
    fs::remove_file(home.path("home/.local/bin/nightly")).unwrap();
    // The checkout of Gantry itself keeps the alias, and says so in its tests and docs.
    home.repo("Gantry");
    home.put("home/Kode/Gantry/crates/gantry/a.sh", "factory status\n");
    home.commit("Gantry");
    assert!(
        home.found().iter().all(|(check, ..)| check != "alias"),
        "{:?}",
        home.found()
    );
}

#[test]
fn a_repo_doc_that_names_a_path_the_repo_lacks_fails() {
    let home = Home::new();
    home.put(
        "home/Kode/App/CLAUDE.md",
        "See `docs/gone.md` and `guide.md`.\n",
    );
    home.only("paths", "failure", "App: CLAUDE.md names `docs/gone.md`");
}

#[test]
fn a_daemon_that_does_not_run_or_runs_another_version_fails() {
    let home = Home::new();
    stop_daemon(&home.sandbox);
    home.only("daemon", "failure", "the daemon does not run");
    // Asking started none.
    home.only("daemon", "failure", "the daemon does not run");
    assert_eq!(home.sandbox.gantry(&["status"]).code, 0);

    let bin = home.path("home/.local/bin/gantry");
    fs::remove_file(&bin).unwrap();
    crate::support::write_executable(&bin, "#!/bin/sh\necho 'gantry 9.9.9 (new)'\n");
    home.only("daemon", "failure", "the installed binary is 9.9.9 (new)");
}

#[test]
fn a_missing_scorecard_and_an_old_prune_fail() {
    let sandbox = Sandbox::new();
    let skew = sandbox.path("clock-skew");
    let home = Home::of(sandbox.env("GANTRY_CLOCK_SKEW_FILE", &skew));
    let card = home.path(&format!(
        "home/Kode/DotFiles/gantry-records/scorecards/{}.md",
        last_week()
    ));
    let kept = fs::read_to_string(&card).unwrap();
    fs::remove_file(&card).unwrap();
    let found = home.found();
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0]
            .2
            .contains(&format!("the scorecard of {} is missing", last_week())),
        "{found:?}"
    );
    fs::write(&card, kept).unwrap();
    // The daemon that would prune is gone for three days.
    stop_daemon(&home.sandbox);
    fs::write(&skew, (3 * DAY).to_string()).unwrap();
    let report = home.doctor();
    let text = fs::read_to_string(home.path("state/gantry/doctor.md")).unwrap();
    assert!(
        text.contains("the last prune ran 3 days ago"),
        "{report:?}\n{text}"
    );
}

#[test]
fn a_repo_without_its_hooks_or_with_a_merged_worktree_left_over_fails() {
    let home = Home::new();
    home.git("App", &["config", "--unset", "core.hooksPath"]);
    home.only(
        "repos",
        "failure",
        "App has a .githooks folder that git does not use",
    );
    home.git("App", &["config", "core.hooksPath", "/dev/null"]);

    // One worktree just cut from main, and one whose branch was merged two days ago.
    let (fresh, done) = (home.path("wt/fresh"), home.path("wt/done"));
    home.git(
        "App",
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "fresh",
            fresh.to_str().unwrap(),
        ],
    );
    home.git(
        "App",
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "done",
            done.to_str().unwrap(),
        ],
    );
    home.sandbox.git(
        &done,
        &["commit", "-q", "--allow-empty", "-m", "feat: done"],
    );
    assert_eq!(home.found(), []);
    let mut merge = home.sandbox.command(
        "git",
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.invalid",
            "merge",
            "-q",
            "--no-ff",
            "-m",
            "merge: done",
            "done",
        ],
    );
    merge
        .current_dir(home.path("home/Kode/App"))
        .env("GIT_COMMITTER_DATE", moment(49));
    let merged = crate::support::run(merge);
    assert_eq!(merged.code, 0, "{merged:?}");
    home.only("repos", "failure", "its branch done was merged 2 days ago");
}

#[test]
fn a_detached_worktree_at_a_commit_main_has_fails_once_unused_for_a_day() {
    let home = Home::new();
    home.sandbox.github_repo("App");
    home.git("App", &["push", "-q", "origin", "main"]);
    let app = home.path("home/Kode/App");
    let add = |name: &str, hours: u64| {
        let path = home.path(&format!("wt/{name}"));
        let args = ["worktree", "add", "-q", "--detach", path.to_str().unwrap()];
        home.sandbox.git_ago(&app, hours, &args);
        path
    };
    // One HEAD moved within the day, one has a file written within it, and one has a commit that
    // is nowhere else.
    crate::prune::age(&add("resting", 23), 2);
    add("written", 48);
    let own = add("own", 48);
    let commit = ["commit", "-q", "--allow-empty", "-m", "feat: own"];
    home.sandbox.git_ago(&own, 48, &commit);
    crate::prune::age(&own, 2);
    assert_eq!(home.found(), []);

    // The prune leaves this one for the file in it.
    let done = add("done", 48);
    fs::write(done.join("notes.txt"), "mine").unwrap();
    crate::prune::age(&done, 2);
    let words = format!(
        "the worktree {} is left over; main has its commit, and it was last used 2 days ago",
        done.display()
    );
    home.only("repos", "failure", &words);

    // With a folder it can't read, it can't tell whether that one is in use.
    fs::create_dir(done.join("shut")).unwrap();
    let mode = |mode| fs::Permissions::from_mode(mode);
    fs::set_permissions(done.join("shut"), mode(0o000)).unwrap();
    home.only(
        "repos",
        "warning",
        "can't tell: not every file in the worktree can be read",
    );
    fs::set_permissions(done.join("shut"), mode(0o700)).unwrap();
}

/// Cuts `branch` from App's main three days ago, with one commit, and pushes it.
fn pushed(home: &Home, branch: &str) {
    let app = home.path("home/Kode/App");
    let commit = ["commit", "-q", "--allow-empty", "-m", branch];
    home.sandbox
        .git_ago(&app, 72, &["checkout", "-q", "-b", branch, "main"]);
    home.sandbox.git_ago(&app, 72, &commit);
    home.git("App", &["push", "-q", "origin", branch]);
    home.git("App", &["checkout", "-q", "main"]);
}

/// App's pull request of the branch `branch` of `from`, as GitHub lists it: at the commit
/// `rev` names, and open, or merged or closed two days ago.
fn pull(home: &Home, number: u32, from: &str, branch: &str, rev: &str, state: &str) -> Value {
    let ended = (state != "open").then(|| moment(48));
    json!({
        "number": number,
        "state": if state == "open" { "open" } else { "closed" },
        "created_at": moment(72),
        "merged_at": ended.clone().filter(|_| state == "merged"),
        "closed_at": ended,
        "head": {"ref": branch, "sha": home.git("App", &["rev-parse", rev]).trim(),
                 "repo": {"full_name": from}},
        "base": {"repo": {"full_name": APP}},
    })
}

const APP: &str = "CPT-Dawn/App";

/// Has GitHub list `pulls` for App, and the daemon's stats read them.
fn pulls(home: &Home, pulls: &[Value]) {
    home.put("pulls.json", &json!(pulls).to_string());
    home.collect();
}

#[test]
fn a_branch_whose_pull_request_was_squash_merged_is_named_with_its_delete_command() {
    let home = Home::new();
    home.sandbox.github_repo("App");
    home.git("App", &["push", "-q", "origin", "main"]);
    for branch in ["squashed", "closed", "open"] {
        pushed(&home, branch);
    }
    let of = |number, branch, state| pull(&home, number, APP, branch, branch, state);
    let listed = [
        of(1, "squashed", "merged"),
        of(2, "closed", "closed"),
        of(3, "open", "open"),
    ];
    home.git("App", &["branch", "-q", "-D", "squashed"]);
    pulls(&home, &listed);

    home.only(
        "repos",
        "failure",
        "App: 3 branches are left over, the pull request merged or closed over a day ago: \
         closed, origin/closed, origin/squashed",
    );
    let report = fs::read_to_string(home.path("state/gantry/doctor.md")).unwrap();
    let delete = "git branch -D closed && git push origin --delete closed squashed";
    assert!(report.contains(delete), "{report}");

    // The command does what it says.
    home.git("App", &["branch", "-D", "closed"]);
    home.git(
        "App",
        &["push", "-q", "origin", "--delete", "closed", "squashed"],
    );
    assert_eq!(home.found(), []);
}

#[test]
fn a_branch_with_commits_its_pull_request_never_had_is_not_named() {
    let home = Home::new();
    home.sandbox.github_repo("App");
    home.git("App", &["push", "-q", "origin", "main"]);
    for branch in ["dev", "more"] {
        pushed(&home, branch);
    }
    let listed = [
        pull(&home, 1, "someone/App", "dev", "dev", "closed"),
        pull(&home, 2, APP, "more", "more", "merged"),
    ];
    // A commit made before the merge, and never pushed.
    home.git("App", &["checkout", "-q", "more"]);
    home.sandbox.git_ago(
        &home.path("home/Kode/App"),
        60,
        &["commit", "-q", "--allow-empty", "-m", "late"],
    );
    home.git("App", &["checkout", "-q", "main"]);
    pulls(&home, &listed);

    home.only("repos", "failure", "App: 1 branch is left over");
    home.only("repos", "failure", ": origin/more");
}

#[test]
fn a_merged_branch_the_prune_cannot_date_is_named() {
    let home = Home::new();
    home.sandbox.github_repo("App");
    pushed(&home, "dated");
    pushed(&home, "undated");
    let listed = [
        pull(&home, 1, APP, "dated", "dated", "merged"),
        pull(&home, 2, APP, "undated", "undated", "merged"),
    ];
    home.git("App", &["merge", "-q", "-m", "m", "dated", "undated"]);
    home.git("App", &["push", "-q", "origin", "main"]);
    home.git(
        "App",
        &["push", "-q", "origin", "--delete", "dated", "undated"],
    );
    // As `git gc` leaves the reflog of a branch 90 days old.
    home.git(
        "App",
        &["reflog", "expire", "--expire=all", "refs/heads/undated"],
    );
    pulls(&home, &listed);

    home.only("repos", "failure", "App: 1 branch is left over");
    home.only("repos", "failure", ": undated");
}

#[test]
fn a_store_from_before_pull_heads_has_its_pull_requests_read_again() {
    let home = Home::new();
    home.sandbox.github_repo("App");
    home.git("App", &["push", "-q", "origin", "main"]);
    pushed(&home, "squashed");
    // GitHub calls the list unchanged whenever it is sent the ETag it gave.
    home.put(
        "pulls.json",
        &json!([pull(&home, 1, APP, "squashed", "squashed", "merged")]).to_string(),
    );
    home.sandbox.fake(
        "gh",
        &format!(
            r#"for path; do :; done
case "$path" in
  */pulls*) case "$*" in *If-None-Match*) printf 'HTTP/2.0 304 Not Modified\n\n'; exit 1;; esac
    printf 'HTTP/2.0 200 OK\nEtag: "p"\n\n%s' "$(cat '{}')";;
  *) printf 'HTTP/2.0 200 OK\n\n{{"workflow_runs":[]}}';;
esac"#,
            home.path("pulls.json").display()
        ),
    );
    home.collect();
    // Stands in for the store of gantry 1.0.0, which kept no head of a pull request.
    seed::write(
        &home.path("state/gantry/metrics.db"),
        "ALTER TABLE prs DROP COLUMN head;",
    );

    home.collect();

    home.only("repos", "failure", "squashed, origin/squashed");
}

#[test]
fn a_harness_change_left_uncommitted_for_over_a_day_fails() {
    let home = Home::new();
    home.put("home/Kode/DotFiles/notes.md", "x");
    assert_eq!(home.found(), []);
    age(&home.path("home/Kode/DotFiles/notes.md"), 2);
    home.only("repos", "failure", "notes.md uncommitted for 2 days");
}

#[test]
fn a_full_disk_a_big_state_folder_and_a_spent_week_fail() {
    let home = Home::of(Sandbox::new().env("GANTRY_DISK_PERCENT", "91"));
    home.only("room", "failure", "the disk is 91% full");

    let home = Home::new();
    home.put(
        "config/gantry/config.toml",
        "[doctor]\nstate_gb = 0.00001\n",
    );
    home.only("room", "failure", "over its 0.00001 GB");
    home.put("config/gantry/config.toml", "");
    home.weekly(95.0);
    home.only("room", "failure", "weekly window is 95% used");
}

#[test]
fn an_avd_past_the_emulator_cap_warns_and_an_old_one_of_a_level_does_too() {
    let home = Home::new();
    let avd = |name: &str| format!("home/.android/avd/{name}.avd");
    for name in ["devlab-0", "devlab-0-api34", "Pixel_6"] {
        home.put(&format!("{}/config.ini", avd(name)), "");
        age(&home.path(&avd(name)), 29);
    }
    assert_eq!(home.found(), []);
    home.put(&format!("{}/config.ini", avd("devlab-2")), "");
    home.only(
        "emulators",
        "warning",
        "no slot boots AVD devlab-2 (0.0 GB): maxEmulators is 2",
    );
    home.put("config/devlab/config.json", r#"{"maxEmulators": 3}"#);
    age(&home.path(&avd("devlab-0-api34")), 31);
    home.only("emulators", "warning", "was last used 31 days ago");
    let report = fs::read_to_string(home.path("state/gantry/doctor.md")).unwrap();
    assert!(
        report.contains("avdmanager delete avd -n devlab-0-api34"),
        "{report}"
    );
    assert!(home.path(&avd("devlab-0-api34")).exists());
}

#[test]
fn a_main_red_for_over_12_hours_fails() {
    let home = Home::new();
    home.runs(&[("failure", 2), ("success", 30)]);
    assert_eq!(home.found(), []);
    home.runs(&[("failure", 2), ("failure", 20), ("success", 30)]);
    home.only(
        "main",
        "failure",
        "App: main is red: check has failed for 20 hours",
    );
}

#[test]
fn a_main_that_gh_cannot_read_warns() {
    let sandbox = Sandbox::new();
    let skew = sandbox.path("clock-skew");
    let home = Home::of(sandbox.env("GANTRY_CLOCK_SKEW_FILE", &skew));
    fs::write(home.path("gh-down"), "").unwrap();
    home.collect();
    assert_eq!(home.found(), []);
    // The pass itself goes on; only its reads of GitHub fail.
    fs::write(&skew, "10800").unwrap();
    home.collect();
    home.only(
        "main",
        "warning",
        "the CI runs of App, DotFiles were not read",
    );
}

#[test]
fn an_experiment_open_for_over_21_days_fails() {
    let home = Home::new();
    let text = open_experiment(23);
    home.put("home/Kode/DotFiles/gantry-records/EXPERIMENTS.md", &text);
    home.only("experiments", "failure", "experiment E2 has been open");
}

/// DotFiles renames `harness/` to `gantry-records/`: the old name is read while it is alone.
#[test]
fn the_records_folder_under_its_old_name_is_read_when_it_is_the_only_one() {
    let home = Home::new();
    let dotfiles = home.path("home/Kode/DotFiles");
    fs::rename(dotfiles.join("gantry-records"), dotfiles.join("harness")).unwrap();
    // The scorecard, the settled experiment and the open one are all found there.
    assert_eq!(home.found(), []);
    let text = format!("## E1: old  (kept)\n- Result {}: fine.\n", day(12));
    home.put("home/Kode/DotFiles/harness/experiments/2026-01.md", &text);
    home.only("retro", "warning", "the last retro was 1");
    let text = open_experiment(23);
    home.put("home/Kode/DotFiles/harness/EXPERIMENTS.md", &text);
    let found = home.found();
    assert!(
        found.iter().any(|(check, ..)| check == "experiments"),
        "{found:?}"
    );
}

#[test]
fn the_new_records_folder_wins_over_the_old_one() {
    let home = Home::new();
    let text = open_experiment(23);
    home.put("home/Kode/DotFiles/harness/EXPERIMENTS.md", &text);
    assert_eq!(home.found(), []);
    // A scorecard left under the old name does not stand for one under the new.
    let card = format!("scorecards/{}.md", last_week());
    home.put(&format!("home/Kode/DotFiles/harness/{card}"), "# Week\n");
    fs::remove_file(home.path(&format!("home/Kode/DotFiles/gantry-records/{card}"))).unwrap();
    home.only("daemon", "failure", "is missing");
}

#[test]
fn a_retro_over_10_days_ago_warns_and_a_fresh_retro_folder_settles_it() {
    let home = Home::new();
    let text = format!("## E1: old  (kept)\n- Result {}: fine.\n", day(12));
    home.put(
        "home/Kode/DotFiles/gantry-records/experiments/2026-01.md",
        &text,
    );
    let folder = home.path("state/gantry/scratch/App/retro-1");
    fs::create_dir(&folder).unwrap();
    age(&folder, 11);
    home.only("retro", "warning", "the last retro was 11 days ago");
    age(&folder, 1);
    assert_eq!(home.found(), []);
}

#[test]
fn a_folder_nothing_was_written_to_yet_holds_nothing_and_is_no_unread_one() {
    let home = Home::new();
    fs::remove_dir_all(home.path("home/.claude/projects")).unwrap();
    fs::remove_dir_all(home.path("state/gantry/scratch")).unwrap();
    assert_eq!(home.found(), []);
    let text = format!("## E1: old  (kept)\n- Result {}: fine.\n", day(12));
    home.put(
        "home/Kode/DotFiles/gantry-records/experiments/2026-01.md",
        &text,
    );
    home.only("retro", "warning", "the last retro was 1");
}

#[test]
fn a_model_newer_than_a_week_ago_warns() {
    let home = Home::new();
    // One byte longer: the collector reads a log again when its size or its second changed.
    home.put(
        "home/.claude/projects/-tmp/old.jsonl",
        &(reply("claude-opus-5-5", 24 * 8) + "\n"),
    );
    home.collect();
    home.only(
        "baselines",
        "warning",
        "claude-opus-5-6; a week ago the newest was claude-opus-5-5",
    );
}

#[test]
fn dialogs_that_no_hook_logs_are_never_ok() {
    let home = Home::new();
    home.settings(|s| s["hooks"]["PermissionRequest"] = json!([]));
    let found = home.found();
    let found: Vec<_> = found.iter().map(|f| (f.0.as_str(), f.1.as_str())).collect();
    assert_eq!(found, [("hooks", "failure"), ("dialogs", "warning")]);
}

#[test]
fn more_than_5_dialogs_in_a_day_fail() {
    let home = Home::new();
    for n in 1..=6 {
        assert_eq!(home.found(), [], "after {} dialogs", n - 1);
        assert_eq!(home.sandbox.gantry(&["log", "dialog", "repo=App"]).code, 0);
    }
    home.only("dialogs", "failure", "6 approval dialogs");
}

#[test]
fn a_subagent_that_fell_back_to_an_older_model_warns() {
    let home = Home::new();
    let log = reply("claude-opus-5-6", 2) + &reply("claude-opus-5-5", 1);
    home.put(
        "home/.claude/projects/-tmp/new/subagents/agent-1.jsonl",
        &log,
    );
    home.only("fallbacks", "warning", "(claude-opus-5-5)");
}

#[test]
fn a_bare_machine_warns_of_what_it_cannot_read_and_is_never_all_ok() {
    let sandbox = Sandbox::new();
    let out = sandbox.gantry(&["doctor"]);
    assert_eq!(out.code, 10, "{out:?}");
    let report = fs::read_to_string(sandbox.path("state/gantry/doctor.md")).unwrap();
    for check in [
        "hooks",
        "skills",
        "commands",
        "main",
        "experiments",
        "retro",
        "baselines",
    ] {
        assert!(
            report.contains(&format!("\n## {check}: warning\n")),
            "{check}: {report}"
        );
    }
}

/// The daily run's events once there are `n`.
fn daily(home: &Home, n: usize) -> Vec<Value> {
    assert!(
        poll_until(|| home.sandbox.events("doctor").len() >= n),
        "{n} doctor events wanted: {:?}",
        home.sandbox.ledger_lines()
    );
    home.sandbox.events("doctor")
}

#[test]
fn the_daemon_runs_it_once_a_day_after_9_and_notifies_of_a_check_that_newly_fails() {
    let sandbox = Sandbox::new();
    let skew = sandbox.path("clock-skew");
    let sandbox = sandbox
        .env("GANTRY_CLOCK_SKEW_FILE", &skew)
        // At 10:00, so the first run is due as the daemon starts.
        .env("TZ", zone_at_ten())
        .env("GANTRY_DOCTOR_RUNS", "on")
        .env("GANTRY_LOOK_MS", "200");
    sandbox.fake("notify-send", "exit 0");
    let home = Home::of(sandbox);
    // The home was still being laid out as the daemon started: what this run found is not told.
    daily(&home, 1);
    assert_eq!(home.sandbox.calls("notify-send"), Vec::<Vec<String>>::new());
    stop_daemon(&home.sandbox);

    // The next day at 10:00, with a hook gone.
    home.settings(|s| s["hooks"]["PreToolUse"] = json!([]));
    fs::write(&skew, DAY.to_string()).unwrap();
    assert_eq!(home.sandbox.gantry(&["status"]).code, 0);
    let second = &daily(&home, 2)[1];
    let failed = second["failed"].as_array().unwrap();
    assert!(failed.contains(&json!("hooks")), "{second}");
    assert_eq!(second["failures"], json!(failed.len()), "{second}");
    assert!(poll_until(|| home.sandbox.calls("notify-send").len() == 1));
    let post = home.sandbox.calls("notify-send")[0].join(" ");
    assert!(
        post.contains("gantry doctor: hooks") && post.contains("doctor.md"),
        "{post}"
    );

    // A restart runs no second one that day; the day after, the same failure is not told again.
    stop_daemon(&home.sandbox);
    assert_eq!(home.sandbox.gantry(&["status"]).code, 0);
    fs::write(&skew, (2 * DAY).to_string()).unwrap();
    let events = daily(&home, 3);
    assert_eq!(events.len(), 3, "{events:?}");
    let told = home.sandbox.calls("notify-send");
    assert!(
        told.iter()
            .skip(1)
            .all(|post| !post.join(" ").contains("hooks")),
        "{told:?}"
    );
}
