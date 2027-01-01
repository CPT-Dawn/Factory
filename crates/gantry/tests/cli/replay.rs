//! `gantry trial admit` and the daemon's look for new models (spec #378), on a made-up case set in a
//! made-up repo. Nothing here is of a real set.

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::claude::{hook, statusline_input};
use crate::support::world::poll_until;
use crate::support::{BWRAP_PASSES, Run, Sandbox, lines_of, stop_daemon};

const DEFAULT: &str = "agy:gemini-4-neon-high:high";
const NEW: &str = "agy:gemini-5-neon-high:high";
const OLD_MODELS: &str = "gemini-4-neon-high\tNeon (High)\ngemini-4-neon-medium\tNeon (Medium)\n";
/// What a test looks for wherever a case must not show.
const PRIVATE: &str = "zebra";

/// A sandbox with a case set of three known defects, `d1` to `d3`, and a clean case, `c1`, each a
/// commit of the private repo. The fake agy finds what the file `finds-<model>` lists.
struct World {
    sandbox: Sandbox,
    heads: Vec<String>,
}

const CASES: [&str; 4] = ["zebra-d1", "zebra-d2", "zebra-d3", "zebra-c1"];

impl World {
    fn new() -> World {
        World::of(Sandbox::new())
    }

    fn of(sandbox: Sandbox) -> World {
        let repo = sandbox.kode_repo("Den", "https://example.invalid/Den.git");
        let commit = |id: &str| {
            fs::write(repo.join("case.txt"), format!("{id}\n")).unwrap();
            sandbox.git(&repo, &["add", "-A"]);
            sandbox.git(&repo, &["commit", "-q", "-m", id]);
            sandbox.git(&repo, &["rev-parse", "HEAD"]).trim().to_owned()
        };
        let base = commit("start");
        let heads: Vec<String> = CASES.iter().map(|id| commit(id)).collect();
        let hooks = repo.join(".git/hooks");
        fs::create_dir_all(&hooks).unwrap();
        crate::support::write_executable(
            &hooks.join("post-checkout"),
            format!(
                "#!/bin/sh\necho ran >> '{}'\n",
                sandbox.path("hook").display()
            ),
        );
        let cases: Vec<Value> = CASES
            .iter()
            .zip(&heads)
            .map(|(id, head)| {
                let clean = id.contains("-c");
                json!({"id": id, "kind": if clean { "clean" } else { "defect" }, "issue": 4242,
                "tier": "hard", "base": base, "head": head,
                "defect": if clean { Value::Null } else {
                    json!({"file": "zebra.ts", "line": 3, "what": "the zebra is counted twice"})
                }})
            })
            .collect();
        fs::write(sandbox.path("cases.json"), json!(cases).to_string()).unwrap();
        let skill = sandbox.path("home/.agents/skills/code-review");
        fs::create_dir_all(&skill).unwrap();
        fs::write(skill.join("SKILL.md"), "# Code review\n").unwrap();
        let world = World { sandbox, heads };
        world.usage(0.9);
        world.models(OLD_MODELS);
        world.fakes();
        world.finds("gemini-4-neon-high", &CASES[..3]);
        world.configure(true);
        world.claude_spent(10.0);
        world
    }

    fn path(&self, name: &str) -> PathBuf {
        self.sandbox.path(name)
    }

    fn configure(&self, has_set: bool) {
        let mut config = String::new();
        if has_set {
            config = format!(
                "[replay]\ncases = \"{}\"\nrepo = \"~/Kode/Den\"\n",
                self.path("cases.json").display()
            );
        }
        fs::create_dir_all(self.path("config/gantry")).unwrap();
        fs::write(self.path("config/gantry/config.toml"), config).unwrap();
    }

    /// Leaves `left` of agy's 5-hour window.
    fn usage(&self, left: f64) {
        let bucket = json!({"window": "5h", "remaining_fraction": left, "reset_time": "2099-01-01T00:00:00Z"});
        let usage = json!({"command": {"data": {"groups": [
            {"name": "Gemini Models", "description": "Models within this group: Gemini 4 Neon", "buckets": [bucket]},
        ]}}});
        fs::write(self.path("usage.json"), usage.to_string()).unwrap();
    }

    /// Has Claude's 5-hour window `used` percent spent.
    fn claude_spent(&self, used: f64) {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let resets = i64::try_from(now.as_secs()).unwrap() + 3600;
        hook(&self.sandbox, &statusline_input(used, resets, 12.0));
    }

    fn models(&self, listing: &str) {
        fs::write(self.path("models"), listing).unwrap();
    }

    /// The cases in which `model` raises a blocking finding: the known defect, or a false alarm.
    fn finds(&self, model: &str, cases: &[&str]) {
        fs::write(
            self.path(&format!("finds-{model}")),
            cases.join("\n") + "\n",
        )
        .unwrap();
    }

    fn fakes(&self) {
        let report = |ledger: &str, verdict: &str| {
            let text = format!(
                "## Standards\nnone\n## Spec\nnone\n## Findings ledger\n\n```json\n{ledger}\n```\n\nFINDINGS: standards_hard=0 standards_judgement=0 spec_findings=0 spec_advisory=0 questions=0 fixed=0 still_present=0 tags=\nVERDICT: {verdict}\n"
            );
            json!({"status": "SUCCESS", "response": text, "usage": {"input_tokens": 1, "output_tokens": 1}})
        };
        let finding = json!({"findings": [{"severity": "blocking", "axis": "standards", "tag": "wrong", "location": "zebra.ts:3", "summary": "KNOWN zebra"}]});
        fs::write(
            self.path("found.json"),
            report(&finding.to_string(), "findings").to_string(),
        )
        .unwrap();
        fs::write(
            self.path("none.json"),
            report("{\"findings\":[]}", "clean").to_string(),
        )
        .unwrap();
        let dir = self.path("");
        let dir = dir.display();
        self.sandbox.fake(
            "agy",
            &format!(
                "if [ \"$1\" = models ]; then cat '{dir}/models'; exit 0; fi\n\
                 if [ \"$2\" = /usage ]; then echo asked >> '{dir}/usage-asked'; while [ -e '{dir}/hang' ]; do sleep 0.02; done; cat '{dir}/usage.json'; exit 0; fi\n\
                 model=; log=; prev=; for a in \"$@\"; do [ \"$prev\" = --model ] && model=$a; [ \"$prev\" = --log-file ] && log=$a; prev=$a; done\n\
                 id=$(cat \"case.txt\")\n\
                 echo \"$model $id\" >> '{dir}/runs'\n\
                 [ -e '{dir}/break' ] && exit 9\n\
                 echo 'I1123 09:37:00.811680 1 session.go:87] Print mode: enabling terminal sandbox for this session' >> \"$log\"\n\
                 if grep -qx \"$id\" \"{dir}/finds-$model\"; then cat '{dir}/found.json'; else cat '{dir}/none.json'; fi"
            ),
        );
        let result = |said: &str| json!({"result": said}).to_string();
        self.sandbox.fake(
            "claude",
            &format!(
                "if grep -q KNOWN; then echo '{}'; else echo '{}'; fi",
                result("FOUND: yes"),
                result("FOUND: no")
            ),
        );
        self.sandbox.fake("gh", "echo 'zebra issue'");
        self.sandbox.fake("unshare", "exit 0");
        self.sandbox.fake("bwrap", BWRAP_PASSES);
    }

    fn admit(&self, setting: &str) -> Run {
        self.sandbox.gantry(&["trial", "admit", setting])
    }

    /// The reviews run so far, each its model and case.
    fn runs(&self) -> Vec<String> {
        lines_of(&self.path("runs"))
    }

    /// The daemon's look at the harnesses, on from now on, with the clock at the file `skew`.
    fn looking(self) -> World {
        stop_daemon(&self.sandbox);
        let skew = self.path("skew");
        let sandbox = self
            .sandbox
            .env("GANTRY_CLOCK_SKEW_FILE", &skew)
            .env("GANTRY_LOOK_MS", "100")
            .env("GANTRY_MODEL_LOOKS", "on");
        World { sandbox, ..self }
    }

    /// Starts the daemon anew, `days` days on, and waits until it has asked for models.
    fn day(&self, days: i64) {
        stop_daemon(&self.sandbox);
        self.set_clock(days);
        self.claude_spent(10.0);
        self.wait_for_check(days);
    }

    /// Waits until the look that made the check of day `days` has ended, with any replay it
    /// started: one thread makes them all, so the next day's check comes after it.
    fn look_ended(&self, days: i64) {
        self.set_clock(days + 1);
        self.wait_for_check(days + 1);
    }

    fn set_clock(&self, days: i64) {
        fs::write(self.path("skew"), (days * 86_400).to_string()).unwrap();
    }

    fn wait_for_check(&self, days: i64) {
        let checked = || self.seen()["checked"].as_i64().unwrap_or_default() / 86_400_000;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let today = i64::try_from(now.as_secs()).unwrap() / 86_400 + days;
        assert!(poll_until(|| checked() >= today), "{}", self.seen());
    }

    fn seen(&self) -> Value {
        let file = self.path("state/gantry/trials/models.json");
        let text = fs::read_to_string(file).unwrap_or_default();
        serde_json::from_str(&text).unwrap_or_default()
    }

    /// What `gantry doctor` says of trials that it has not said before.
    fn told(&self) -> Vec<String> {
        let out = self.sandbox.gantry(&["doctor"]);
        let lines = out.stdout.lines();
        lines
            .filter_map(|line| line.strip_prefix("trial: "))
            .map(str::to_owned)
            .collect()
    }

    /// Makes the metrics store, where who was told what is kept.
    fn collect(&self) {
        let out = self.sandbox.gantry(&["stats", "collect", "--no-gh"]);
        assert_eq!(out.code, 0, "{out:?}");
    }
}

fn on(model: &str, cases: &[&str]) -> Vec<String> {
    cases.iter().map(|case| format!("{model} {case}")).collect()
}

#[test]
fn a_setting_as_good_as_the_default_passes_and_nothing_runs_twice() {
    let world = World::new();
    world.finds("gemini-5-neon-high", &CASES[..3]);
    world.models(&format!("{OLD_MODELS}gemini-5-neon-high\tNeon 5 (High)\n"));

    let out = world.admit(NEW);

    assert_eq!(out.code, 0, "{out:?}");
    let passes = format!("trial admit: {NEW} passes: ");
    assert!(out.stdout.starts_with(&passes), "{out:?}");
    let runs = world.runs();
    // One case after the other, the default first.
    assert_eq!(
        runs[..2],
        [
            format!("gemini-4-neon-high {}", CASES[0]),
            format!("gemini-5-neon-high {}", CASES[0])
        ]
    );
    let event = &world.sandbox.events("trial-admit")[0];
    assert_eq!(
        (&event["setting"], &event["outcome"]),
        (&json!(NEW), &json!("pass"))
    );

    assert_eq!(world.admit(NEW).code, 0);
    assert_eq!(world.runs(), runs);

    // The rules are part of what an answer is kept by.
    let rules = world.path("home/.gemini/config");
    fs::create_dir_all(&rules).unwrap();
    fs::write(rules.join("AGENTS.md"), "Read twice.\n").unwrap();
    assert_eq!(world.admit(NEW).code, 0);
    assert_eq!(world.runs().len(), 2 * runs.len());
    // And so is the skill.
    let skill = world.path("home/.agents/skills/code-review/SKILL.md");
    fs::write(skill, "# Another\n").unwrap();
    assert_eq!(world.admit(NEW).code, 0);
    assert_eq!(world.runs().len(), 3 * runs.len());
}

#[test]
fn a_clearly_worse_setting_fails_with_its_cases_as_soon_as_that_stands() {
    let world = World::new();
    world.finds("gemini-4-neon-medium", &[]);

    let out = world.admit("agy:gemini-4-neon-medium:medium");

    assert_eq!(out.code, 10, "{out:?}");
    assert!(
        out.stdout
            .contains("fails on zebra-d1, zebra-d2: 0 known defects found against 2"),
        "{out:?}"
    );
    // Neither the third defect, which the default found too, nor the clean case can change that.
    let after: Vec<String> = world.runs().split_off(4);
    assert_eq!(after, on("gemini-4-neon-high", &CASES[2..3]));
    assert_eq!(world.sandbox.events("trial-admit")[0]["outcome"], "fail");
}

#[test]
fn nothing_of_the_case_set_reaches_an_event_or_the_repo() {
    let world = World::new();
    world.finds("gemini-4-neon-medium", &[CASES[3]]);
    let repo = world.path("home/Kode/Den");
    let state = |world: &World| {
        ["status --porcelain", "worktree list", "for-each-ref"].map(|command| {
            let args: Vec<&str> = command.split(' ').collect();
            world.sandbox.git(&repo, &args)
        })
    };
    let before = state(&world);

    let out = world.admit("agy:gemini-4-neon-medium:medium");

    assert_eq!(out.code, 10, "{out:?}");
    let ledger = world.sandbox.ledger_lines().join("\n");
    assert!(ledger.contains("trial-admit"), "{ledger}");
    assert!(world.sandbox.events("review").is_empty(), "{ledger}");
    assert!(
        !ledger.contains(PRIVATE) && !ledger.contains("4242"),
        "{ledger}"
    );
    assert!(!ledger.contains("Den"), "{ledger}");
    for head in &world.heads {
        assert!(!ledger.contains(&head[..7]), "{ledger}");
    }
    assert_eq!(state(&world), before);
    // agy's own checkout runs the repo's hooks, as in any review; the replay's runs none.
    assert_eq!(lines_of(&world.path("hook")).len(), world.runs().len());
    assert!(!world.path("state/gantry/trials/tree").exists());
}

#[test]
fn a_replay_stays_out_while_a_harness_has_less_than_half_of_its_window() {
    let world = World::new();
    // A daemon keeps agy's usage for a while.
    stop_daemon(&world.sandbox);
    world.usage(0.4);
    let out = world.admit("agy:gemini-4-neon-medium:medium");
    assert_eq!(out.code, 75, "{out:?}");
    assert!(
        out.stderr
            .contains("agy has less than half of its 5-hour window left"),
        "{out:?}"
    );
    assert_eq!(world.runs(), Vec::<String>::new());
    stop_daemon(&world.sandbox);
    world.usage(0.9);

    // The grader runs on Claude: the review is kept, and only its grade waits.
    world.claude_spent(60.0);
    let out = world.admit("agy:gemini-4-neon-medium:medium");
    assert_eq!(out.code, 75, "{out:?}");
    assert!(out.stderr.contains("claude has less than half"), "{out:?}");
    assert_eq!(world.runs(), on("gemini-4-neon-high", &CASES[..1]));

    world.claude_spent(10.0);
    world.finds("gemini-4-neon-medium", &CASES[..3]);
    assert_eq!(world.admit("agy:gemini-4-neon-medium:medium").code, 0);
    let first = format!("gemini-4-neon-high {}", CASES[0]);
    assert_eq!(world.runs().iter().filter(|run| **run == first).count(), 1);
}

#[test]
fn admit_says_when_there_is_no_case_set_or_none_that_can_be_read() {
    let world = World::new();
    fs::write(world.path("cases.json"), "[{}]").unwrap();
    let out = world.admit(NEW);
    assert_eq!(out.code, 3, "{out:?}");
    assert!(out.stderr.contains("cannot read the case set"), "{out:?}");

    world.configure(false);
    let out = world.admit(NEW);
    assert_eq!(out.code, 3, "{out:?}");
    assert!(out.stderr.contains("no case set is configured"), "{out:?}");
    assert_eq!(world.runs(), Vec::<String>::new());
}

#[test]
fn admit_refuses_the_default_itself() {
    let world = World::new();
    let out = world.admit(DEFAULT);
    assert_eq!(out.code, 2, "{out:?}");
    assert!(out.stderr.contains("is the default"), "{out:?}");
}

#[test]
fn the_first_look_takes_every_listed_model_for_seen_and_replays_none() {
    let world = World::new().looking();
    world.collect();
    world.day(0);
    world.look_ended(0);

    let seen = world.seen();
    assert_eq!(
        seen["models"],
        json!([{"harness": "agy", "name": "gemini-4-neon"}])
    );
    assert_eq!(world.told(), Vec::<String>::new());
    assert_eq!(world.runs(), Vec::<String>::new());
}

#[test]
fn a_harness_that_lists_nothing_at_first_has_its_first_list_taken_for_seen() {
    let world = World::new().looking();
    world.models("");
    world.day(0);
    assert_eq!(world.seen()["models"], json!([]));

    world.models(OLD_MODELS);
    world.day(1);
    world.look_ended(1);

    let seen = world.seen();
    assert_eq!(
        seen["models"],
        json!([{"harness": "agy", "name": "gemini-4-neon"}])
    );
}

#[test]
fn a_new_model_of_a_family_in_use_is_replayed_once_and_offered() {
    let world = World::new().looking();
    let config = world.path("config/gantry/config.toml");
    let trial = format!(
        "[[trial]]\nrole = \"reviewer\"\ntier = \"hard\"\ndefault = \"{DEFAULT}\"\nchallenger = \"agy:gemini-4-neon-medium:medium\"\n"
    );
    fs::write(&config, fs::read_to_string(&config).unwrap() + &trial).unwrap();
    world.collect();
    world.day(0);
    world.models(&format!(
        "{OLD_MODELS}gemini-5-neon-high\tN\ngemini-5-neon-medium\tN\ngemini-5-carbon-high\tC\n"
    ));
    world.finds("gemini-5-neon-high", &CASES[..3]);

    world.day(1);

    let admitted = || world.sandbox.events("trial-admit").len();
    assert!(poll_until(
        || admitted() == 1 && world.seen()["models"][1].get("waits").is_none()
    ));
    let told = world.told();
    assert_eq!(told.len(), 2, "{told:?}");
    let offer = format!(
        "a [[trial]] challenger for the reviewer at hard, the reviewer at standard: {NEW} passes"
    );
    assert!(told[0].starts_with(&offer), "{told:?}");
    assert!(
        told[1].starts_with("new model gemini-5-carbon on agy: no role runs its family"),
        "{told:?}"
    );
    assert_eq!(world.told(), Vec::<String>::new());

    let runs = world.runs();
    assert!(!runs.iter().any(|run| run.contains("carbon")), "{runs:?}");
    world.day(2);
    world.look_ended(2);
    assert_eq!((world.runs(), admitted()), (runs, 1));
}

#[test]
fn a_new_model_that_fails_is_named_with_its_cases() {
    let world = World::new().looking();
    world.collect();
    world.day(0);
    world.models(&format!("{OLD_MODELS}gemini-5-neon-high\tN\n"));
    world.finds("gemini-5-neon-high", &[]);

    world.day(1);

    assert!(poll_until(|| world.seen()["models"][1]
        .get("waits")
        .is_none()));
    let told = world.told();
    assert!(
        told[0].starts_with(&format!("{NEW} fails on zebra-d1, zebra-d2:")),
        "{told:?}"
    );
}

#[test]
fn a_replay_that_breaks_off_is_named_and_not_started_again() {
    let world = World::new().looking();
    world.collect();
    world.day(0);
    world.models(&format!("{OLD_MODELS}gemini-5-neon-high\tN\n"));
    fs::write(world.path("break"), "").unwrap();

    world.day(1);

    assert!(poll_until(|| world.seen()["models"][1]
        .get("waits")
        .is_none()));
    let told = world.told();
    assert!(told[0].contains("broke off"), "{told:?}");
    let runs = world.runs();
    world.day(2);
    world.look_ended(2);
    assert_eq!(world.runs(), runs);
}

#[test]
fn a_replay_that_stays_out_is_started_again_once_there_is_room() {
    let world = World::new().looking();
    world.day(0);
    world.models(&format!("{OLD_MODELS}gemini-5-neon-high\tN\n"));
    world.finds("gemini-5-neon-high", &CASES[..3]);
    world.usage(0.4);
    world.day(1);
    world.look_ended(1);
    assert!(world.seen()["models"][1].get("waits").is_some());
    assert_eq!(world.runs(), Vec::<String>::new());

    world.usage(0.9);
    world.day(3);
    assert!(poll_until(|| !world
        .sandbox
        .events("trial-admit")
        .is_empty()));
}

/// A stopping daemon hangs up on the replay it started, which then ends with an error. That says
/// nothing of the model, so the replay still waits, for the next daemon (#414).
#[test]
fn a_replay_cut_short_by_the_daemons_stop_is_started_again_by_the_next_one() {
    let World { sandbox, heads } = World::new().looking();
    let sandbox = sandbox.env("GANTRY_DRAIN_MS", "200");
    let world = World { sandbox, heads };
    world.day(0);
    world.models(&format!("{OLD_MODELS}gemini-5-neon-high\tN\n"));
    world.finds("gemini-5-neon-high", &CASES[..3]);
    fs::write(world.path("hang"), "").unwrap();
    fs::remove_file(world.path("usage-asked")).ok();
    world.day(1);
    assert!(poll_until(|| world.path("usage-asked").exists()));

    stop_daemon(&world.sandbox);

    let model = &world.seen()["models"][1];
    assert!(model.get("waits").is_some(), "{model}");
    assert_eq!(world.runs(), Vec::<String>::new());
    fs::remove_file(world.path("hang")).unwrap();
    world.set_clock(2);
    world.claude_spent(10.0);
    assert!(poll_until(|| !world
        .sandbox
        .events("trial-admit")
        .is_empty()));
}

#[test]
fn without_a_case_set_that_can_be_read_the_daemon_names_a_new_model_and_starts_nothing() {
    for has_set in [false, true] {
        let world = World::new().looking();
        world.configure(has_set);
        fs::write(world.path("cases.json"), "nothing").unwrap();
        world.collect();
        world.day(0);
        world.models(&format!("{OLD_MODELS}gemini-5-neon-high\tN\n"));

        world.day(1);

        let told = world.told();
        assert!(
            told[0].starts_with("new model gemini-5-neon on agy: not replayed until [replay]"),
            "{told:?}"
        );
        world.look_ended(1);
        assert_eq!(world.runs(), Vec::<String>::new());
        assert!(!world.path("state/gantry/trials/replay.lock").exists());
    }
}
