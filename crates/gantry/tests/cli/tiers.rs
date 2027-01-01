//! review.sh's acceptance list (its test.sh, as of review-diet), at the binary seam: tiers and
//! their chains of pool, model and effort; the Gemini reserve; agy's usage gating per pool; a
//! quota hit that moves to the next model or the next pool; two slots per pool; the bundle,
//! the one-session prompt and round 2 on the fix with its ledger.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::support::{Run, Sandbox, finish, seed, spawn, world};

/// The report every fake reviewer writes: review.sh's test report, which has the FINDINGS and
/// VERDICT lines and no JSON ledger.
const REPORT: &str = "## Standards\nnone\n## Spec\nnone\nFINDINGS: standards_hard=0 standards_judgement=0 spec_findings=0 spec_advisory=0 questions=0 fixed=0 still_present=0 tags=\nVERDICT: clean\n";

/// A report as [`REPORT`] with one blocking finding: a verdict no other harness is asked about.
const FINDINGS: &str = "## Standards\na lacks a test\n## Spec\nnone\n## Findings ledger\n\n```json\n{\"findings\":[{\"severity\":\"blocking\",\"axis\":\"standards\",\"tag\":\"missing-test\",\"location\":\"a.txt:1\",\"summary\":\"a lacks a test\"}]}\n```\n\nFINDINGS: standards_hard=1 standards_judgement=0 spec_findings=0 spec_advisory=0 questions=0 fixed=0 still_present=0 tags=missing-test\nVERDICT: findings\n";

/// The reviewer skill, as the one-session prompt carries it.
const SKILL: &str = "---\nname: code-review\ndescription: the reviewer\n---\n# Code review\n\n## Severity and tags\n\nBlocking, advisory, question.\n";

/// The models agy's usage answer lists in each group (2026-11-24).
const GEMINI_MODELS: &str = "Models within this group: Gemini 4 Neon, Gemini 4 Carbon, Gemini 4 Argon, Gemini 4 Hydrogen, Orchestrator (Neon), Orchestrator (Carbon), Orchestrator (Argon), Gemini 3.8 Flash";
const CLAUDE_MODELS: &str =
    "Models within this group: Claude Opus 5.5, Claude Sonnet 5.5, GPT-OSS 120B";

/// `agy models` as agy 1.5 answered on 2026-12-04: no Flash, and Hydrogen in its place (#174).
const AGY_MODELS: &str = "Fetching available models...\n\
gemini-4-neon-high\tGemini 4 Neon (High)\n\
gemini-4-neon-medium\tGemini 4 Neon (Medium)\n\
gemini-4-neon-low\tGemini 4 Neon (Low)\n\
gemini-4-hydrogen-high\tGemini 4 Hydrogen (High)\n\
gemini-4-hydrogen-low\tGemini 4 Hydrogen (Low)\n\
claude-opus-5-5-high\tClaude Opus 5.5 (High)\n\
claude-sonnet-5-5-medium\tClaude Sonnet 5.5 (Medium)\n\
claude-sonnet-5-5-low\tClaude Sonnet 5.5 (Low)\n";

/// agy's listing as it was before 2026-12-04, with Argon and Flash, for the tests of chains
/// that name them.
const WITH_ARGON_AND_FLASH: &str = "gemini-4-neon-high\tGemini 4 Neon (High)\n\
gemini-4-neon-medium\tGemini 4 Neon (Medium)\n\
gemini-4-neon-low\tGemini 4 Neon (Low)\n\
gemini-4-argon-high\tGemini 4 Argon (High)\n\
gemini-3.8-flash-high\tGemini 3.8 Flash (High)\n\
claude-opus-5-5-high\tClaude Opus 5.5 (High)\n";

/// review.sh's old hard chain, for the tests that follow an agy review through its pool.
const AGY_FIRST_HARD: &str = "[review.chains]\nhard = [\"agy-gemini:gemini-4-neon-high:high\", \"codex:gpt-6.2-sol:high\", \"claude:opus:high\"]\n";

/// A usage bucket over `window` with `left` of its quota, which resets far off, so an empty
/// one holds.
fn bucket(window: &str, left: f64) -> Value {
    json!({"window": window, "remaining_fraction": left, "reset_time": "2099-01-01T00:00:00Z"})
}

/// What agy logs at startup when its sandbox is in effect.
const SANDBOX_STARTED: &str =
    "I1123 09:37:00.811680 1 session.go:87] Print mode: enabling terminal sandbox for this session";

/// A sandbox with fake agy, codex and claude that play the lines of `plan` in turn, one per
/// review run: `ok` writes the report, `quota` is agy's exit 3 quota error, `limit` Codex's
/// usage limit, `hold` (agy) waits for the file `release` before writing the report, and fails
/// (exit 9) a minute on without it, so a failed test leaves no agy behind, `findings` (agy)
/// writes a report with a blocking finding, and `fail` (or any other word) exits 9. Each
/// run appends a line to `runs`: `agy <model>`, or `codex`/`claude` and its arguments.
pub(crate) struct Lab {
    pub(crate) sandbox: Sandbox,
    repo: PathBuf,
}

impl Lab {
    /// A lab whose repo's branch `work` holds `change` over the branch `base`, whose agy
    /// usage shows the Gemini 5-hour bucket and the Claude 5-hour bucket with these fractions
    /// left, and whose reviewers play `plan`.
    pub(crate) fn new(change: &str, gemini: f64, claude: f64, plan: &[&str]) -> Lab {
        Lab::in_sandbox(Sandbox::new(), change, gemini, claude, plan)
    }

    /// A lab as [`Lab::new`], in `sandbox`.
    pub(crate) fn in_sandbox(
        sandbox: Sandbox,
        change: &str,
        gemini: f64,
        claude: f64,
        plan: &[&str],
    ) -> Lab {
        let sandbox = sandbox.env("TZ", "UTC");
        let repo = sandbox.path("repo");
        must(fs::create_dir(&repo), "create the repo");
        let git = |args: &[&str]| sandbox.git(&repo, args);
        git(&["init", "-q", "-b", "base"]);
        git(&["commit", "-q", "--allow-empty", "-m", "init"]);
        git(&["checkout", "-q", "-b", "work"]);
        let lines = |n: usize| (1..=n).map(|i| format!("{i}\n")).collect::<String>();
        let (path, text) = match change {
            "code" => ("src/a.ts", lines(40)),
            "docs" => ("notes.md", lines(100)),
            "tiny" => ("src.ts", lines(5)),
            "small" => ("src.ts", lines(6)),
            "tests" => ("test/a.test.ts", lines(3)),
            other => panic!("no change {other}"),
        };
        let file = repo.join(path);
        must(
            fs::create_dir_all(file.parent().unwrap_or(&repo)),
            "create the change's dir",
        );
        must(fs::write(&file, text), "write the change");
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "feat: work"]);
        let skill = sandbox.path("home/.agents/skills/code-review/SKILL.md");
        let skills = sandbox.path("home/.agents/skills/code-review");
        must(fs::create_dir_all(&skills), "create the skill's dir");
        must(fs::write(&skill, SKILL), "write the skill");
        let lab = Lab { sandbox, repo };
        lab.usage(gemini, claude);
        lab.models(AGY_MODELS);
        lab.plan(plan);
        lab.fakes();
        lab
    }

    fn file(&self, name: &str) -> PathBuf {
        self.sandbox.path(name)
    }

    /// agy's usage, as in [`Lab::new`], in the shape of its 2026-11-24 answer: each group lists
    /// its models, Argon among the Gemini ones.
    fn usage(&self, gemini: f64, claude: f64) {
        self.usage_is(&json!({"command": {"data": {"groups": [
            {"name": "Gemini Models", "description": GEMINI_MODELS, "buckets": [bucket("weekly", 0.8), bucket("5h", gemini)]},
            {"name": "Claude and GPT models", "description": CLAUDE_MODELS, "buckets": [bucket("5h", claude)]},
        ]}}}));
    }

    /// What `agy models` answers.
    pub(crate) fn models(&self, listing: &str) {
        must(fs::write(self.file("models"), listing), "write the models");
    }

    /// agy's usage answer, whole.
    fn usage_is(&self, usage: &Value) {
        must(
            fs::write(self.file("usage.json"), usage.to_string()),
            "write the usage",
        );
    }

    /// Gantry's config file.
    pub(crate) fn configure(&self, toml: &str) {
        let dir = self.file("config/gantry");
        must(fs::create_dir_all(&dir), "create the config's dir");
        must(fs::write(dir.join("config.toml"), toml), "write the config");
    }

    pub(crate) fn plan(&self, plan: &[&str]) {
        let text: String = plan.iter().map(|line| format!("{line}\n")).collect();
        must(fs::write(self.file("plan"), text), "write the plan");
        let _ = fs::remove_file(self.file("runs"));
    }

    fn fakes(&self) {
        let (plan, runs, release) = (self.file("plan"), self.file("runs"), self.file("release"));
        let (plan, runs, release) = (plan.display(), runs.display(), release.display());
        let pop = format!("step=$(head -n1 '{plan}'); sed -i 1d '{plan}'");
        let agy_result = json!({"status": "SUCCESS", "response": REPORT, "usage": {"input_tokens": 100, "cache_read_tokens": 50, "output_tokens": 10}});
        let agy_findings = json!({"status": "SUCCESS", "response": FINDINGS, "usage": {"input_tokens": 100, "cache_read_tokens": 50, "output_tokens": 10}});
        let agy_quota = json!({"status": "ERROR", "response": "", "error": "Individual quota reached. Resets in 2h0m0s"});
        self.sandbox.fake(
            "agy",
            &format!(
                "if [ \"$1\" = models ]; then cat '{models}'; exit 0; fi\n\
                 if [ \"$2\" = /usage ]; then cat '{usage}'; exit 0; fi\n\
                 printf '%s' \"$2\" > \"$0.prompt\"\n\
                 model=; effort=; log=; prev=; for a in \"$@\"; do [ \"$prev\" = --model ] && model=$a; [ \"$prev\" = --effort ] && effort=$a; [ \"$prev\" = --log-file ] && log=$a; prev=$a; done\n\
                 echo \"agy $model${{effort:+ --effort $effort}}\" >> '{runs}'\n\
                 [ -n \"$log\" ] && echo '{SANDBOX_STARTED}' >> \"$log\"\n\
                 {pop}\n\
                 case $step in\n\
                 hold) timeout 60 sh -c 'until [ -e \"$1\" ]; do sleep 0.05; done' hold '{release}' || exit 9; cat <<'R'\n{agy_result}\nR\n;;\n\
                 ok) cat <<'R'\n{agy_result}\nR\n;;\n\
                 findings) cat <<'R'\n{agy_findings}\nR\n;;\n\
                 quota) cat <<'R'\n{agy_quota}\nR\n\
                 echo 'AGY_ERROR: Individual quota reached. Resets in 2h0m0s' >&2; exit 3;;\n\
                 *) exit 9;;\n\
                 esac",
                usage = self.file("usage.json").display(),
                models = self.file("models").display(),
            ),
        );
        let limit = json!({"type": "turn.failed", "error": {"message": "You have hit your usage limit. Upgrade or try again at 11:59 PM."}});
        self.sandbox.fake(
            "codex",
            &format!(
                "echo \"codex $*\" >> '{runs}'\n\
                 out=; prev=; for a in \"$@\"; do [ \"$prev\" = -o ] && out=$a; prev=$a; done\n\
                 cat > \"$0.stdin\"\n\
                 {pop}\n\
                 case $step in\n\
                 ok) cat > \"$out\" <<'R'\n{REPORT}R\n\
                 echo '{{\"type\":\"turn.completed\",\"usage\":{{\"input_tokens\":1000,\"cached_input_tokens\":900,\"output_tokens\":20}}}}';;\n\
                 limit) echo '{limit}'; exit 1;;\n\
                 sleep) sleep 30;;\n\
                 *) exit 9;;\n\
                 esac"
            ),
        );
        let claude_result = json!({"result": REPORT, "usage": {"input_tokens": 5, "cache_read_input_tokens": 5, "cache_creation_input_tokens": 5, "output_tokens": 5}});
        self.sandbox.fake(
            "claude",
            &format!(
                "echo \"claude $*\" >> '{runs}'\ncat > \"$0.stdin\"\n{pop}\n[ \"$step\" = fail ] && exit 9\ncat <<'R'\n{claude_result}\nR"
            ),
        );
        self.sandbox.fake("unshare", "exit 0");
        self.sandbox.fake("bwrap", crate::support::BWRAP_PASSES);
    }

    pub(crate) fn review(&self, args: &[&str]) -> Run {
        let mut all = vec!["review"];
        all.extend_from_slice(args);
        self.sandbox.gantry_in(&self.repo, &all)
    }

    /// The runs since the plan was last set, one per line.
    pub(crate) fn runs(&self) -> Vec<String> {
        fs::read_to_string(self.file("runs"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// The model of each agy run, `codex` or `claude` for the others.
    pub(crate) fn who(&self) -> Vec<String> {
        self.runs()
            .iter()
            .map(|run| match run.strip_prefix("agy ") {
                Some(model) => format!("agy {}", model.split(' ').next().unwrap_or_default()),
                None => run.split(' ').next().unwrap_or_default().to_owned(),
            })
            .collect()
    }

    /// The review event of `label`: what a test reads when other reviews may end after it.
    fn review_event(&self, label: &str) -> Value {
        let events = self.sandbox.events("review");
        let found = events.into_iter().find(|e| e["label"] == label);
        must(found.ok_or("none"), "find the review's event")
    }

    pub(crate) fn last_event(&self) -> Value {
        let lines = self.sandbox.ledger_lines();
        let last = lines.last().map_or("", String::as_str);
        must(serde_json::from_str(last), "read the last event")
    }

    fn reviews(&self) -> PathBuf {
        self.sandbox.reviews()
    }

    pub(crate) fn git(&self, args: &[&str]) -> String {
        self.sandbox.git(&self.repo, args)
    }
}

/// The value of `result`, failing the test with `what` when there is none.
fn must<T, E: std::fmt::Display>(result: Result<T, E>, what: &str) -> T {
    result.unwrap_or_else(|e| panic!("{what}: {e}"))
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn hard_runs_gemini_4_neon_high_first() {
    let lab = Lab::new("code", 0.9, 1.0, &["ok"]);

    let out = lab.review(&["--tier", "hard", "base", "t1-r1"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(lab.who(), ["agy gemini-4-neon-high"]);
    assert!(lab.runs()[0].contains("--effort high"), "{:?}", lab.runs());
}

#[test]
fn a_spec_review_runs_gemini_4_neon_high_first_and_names_the_spec_tier() {
    let lab = Lab::new("code", 0.9, 1.0, &["ok"]);

    let out = lab.review(&["base", "spec-x-r1", "--json"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(lab.who(), ["agy gemini-4-neon-high"]);
    let shown: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(shown["tier"], "spec", "{shown}");
    assert_eq!(shown["tier_source"], "spec", "{shown}");
}

#[test]
fn status_names_the_tier_of_each_review_running_on_a_pool() {
    let lab = Lab::new("code", 0.9, 1.0, &["hold", "hold"]);
    lab.configure(AGY_FIRST_HARD);
    let holding = |args: &[&str]| {
        let mut all = vec!["review"];
        all.extend_from_slice(args);
        let mut cmd = lab.sandbox.gantry_command(&all);
        cmd.current_dir(&lab.repo);
        spawn(cmd)
    };
    let spec = holding(&["base", "spec-x-r1"]);
    assert!(
        world::poll_until(|| lab.runs().len() == 1),
        "the spec review started"
    );
    let ticket = holding(&["--tier", "hard", "base", "t1-r1"]);
    assert!(
        world::poll_until(|| lab.runs().len() == 2),
        "the ticket review started"
    );

    let json = lab.sandbox.gantry(&["status", "--json"]);
    let screen = lab.sandbox.gantry(&["status"]);
    fs::write(lab.file("release"), "").unwrap();

    let shown: Value = serde_json::from_str(&json.stdout).unwrap();
    let pool = |name: &str| {
        shown["review"]
            .as_array()
            .and_then(|pools| pools.iter().find(|pool| pool["name"] == name))
            .unwrap_or_else(|| panic!("no {name} in {shown}"))
            .clone()
    };
    assert_eq!(
        pool("agy-gemini")["tiers"],
        json!(["hard", "spec"]),
        "{shown}"
    );
    assert_eq!(pool("codex")["tiers"], json!([]), "{shown}");
    let lines = screen.stdout_lines();
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("  agy-gemini")
                && line.ends_with("2/2 running (hard, spec)")),
        "{screen:?}"
    );
    assert_eq!(finish(spec).code, 0);
    assert_eq!(finish(ticket).code, 0);
    // The daemon frees a slot when it sees the review's connection close, a moment after the
    // review exits.
    assert!(
        world::poll_until(|| {
            let after: Value =
                serde_json::from_str(&lab.sandbox.gantry(&["status", "--json"]).stdout)
                    .unwrap_or_default();
            after["review"][0]["running"] == 0 && after["review"][0]["tiers"] == json!([])
        }),
        "the slots went back"
    );
}

#[test]
fn a_spec_review_runs_neon_high_then_codex_high_then_claude_opus_high() {
    let lab = Lab::new("code", 0.9, 1.0, &["quota", "limit", "quota", "ok"]);

    let out = lab.review(&["base", "spec-x-r1"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(
        lab.who(),
        [
            "agy gemini-4-neon-high",
            "codex",
            "agy claude-opus-5-5-high",
            "claude"
        ]
    );
}

#[test]
fn the_spec_chain_is_configured_apart_from_the_hard_one() {
    let lab = Lab::new("code", 0.9, 1.0, &["ok", "ok"]);
    lab.configure("[review.chains]\nspec = [\"codex:gpt-6.2-sol:medium\"]\n");

    let spec = lab.review(&["base", "spec-x-r1"]);
    let hard = lab.review(&["--tier", "hard", "base", "t1-r1"]);

    assert_eq!((spec.code, hard.code), (0, 0), "{spec:?} {hard:?}");
    let runs = lab.runs();
    assert!(
        runs[0].contains("model_reasoning_effort=\"medium\""),
        "{runs:?}"
    );
    assert_eq!(runs[1], "agy gemini-4-neon-high --effort high", "{runs:?}");
    assert_eq!(runs.len(), 2, "{runs:?}");
}

#[test]
fn a_spec_review_follows_a_hard_chain_the_config_sets_until_it_sets_a_spec_one() {
    let lab = Lab::new("code", 0.9, 1.0, &["ok", "ok"]);
    lab.configure("[review.chains]\nhard = [\"codex:gpt-6.2-sol:medium\"]\n");

    let spec = lab.review(&["base", "spec-x-r1"]);
    let hard = lab.review(&["--tier", "hard", "base", "t1-r1"]);

    assert_eq!((spec.code, hard.code), (0, 0), "{spec:?} {hard:?}");
    let runs = lab.runs();
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert!(runs.iter().all(|run| run.starts_with("codex ")), "{runs:?}");
    assert!(
        runs.iter()
            .all(|run| run.contains("model_reasoning_effort=\"medium\"")),
        "{runs:?}"
    );
}

#[test]
fn an_empty_spec_chain_is_refused_like_the_other_tiers() {
    for tier in ["hard", "standard", "trivial", "spec"] {
        let lab = Lab::new("code", 0.9, 1.0, &["ok"]);
        lab.configure(&format!("[review.chains]\n{tier} = []\n"));

        let out = lab.review(&["base", "t1-r1"]);

        assert_eq!(out.code, 3, "{tier}: {out:?}");
        assert!(
            out.stderr.contains(&format!(
                "review.chains.{tier} is empty; name at least one \"pool:model:effort\""
            )),
            "{tier}: {out:?}"
        );
        assert!(lab.runs().is_empty(), "{tier}");
    }
}

/// Asserts that a review refuses `config` for the max it names on `line`, and runs nobody.
#[track_caller]
fn refuses_max(config: &str, line: usize) {
    let lab = Lab::new("code", 0.9, 1.0, &["ok"]);
    lab.configure(config);

    let out = lab.review(&["base", "t1-r1"]);

    assert_eq!(out.code, 3, "{config}: {out:?}");
    let why = format!("config.toml line {line}: ");
    assert!(out.stderr.contains(&why), "{config}: {out:?}");
    assert!(out.stderr.contains("names max"), "{config}: {out:?}");
    assert!(lab.runs().is_empty(), "{config}");
}

#[test]
fn a_review_chain_that_names_max_is_refused_at_its_line() {
    for step in [
        "claude:opus:max",
        "claude:claude-opus-max",
        "claude:Claude Opus (Max):high",
    ] {
        refuses_max(
            &format!("[review.chains]\nhard = [\n  \"codex\",\n  \"{step}\",\n]\n"),
            4,
        );
    }
}

#[test]
fn a_review_backend_that_names_max_is_refused_at_its_line() {
    for key in ["effort = \"max\"", "model = \"claude-opus-max\""] {
        refuses_max(&format!("[[review.backend]]\ncli = \"claude\"\n{key}\n"), 3);
    }
}

#[test]
fn a_spec_chain_naming_an_unknown_pool_is_refused() {
    let lab = Lab::new("code", 0.9, 1.0, &["ok"]);
    lab.configure("[review.chains]\nspec = [\"nowhere\"]\n");

    let out = lab.review(&["base", "t1-r1"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert!(out.stderr.contains("review.chains.spec: "), "{out:?}");
}

#[test]
fn a_tiny_diff_never_downgrades_a_spec_review() {
    let lab = Lab::new("tiny", 0.9, 1.0, &["ok", "ok"]);

    let named = lab.review(&["base", "spec-x-r1", "none", "--tier", "trivial", "--json"]);
    let unnamed = lab.review(&["base", "spec-y-r1", "--json"]);

    assert_eq!((named.code, unnamed.code), (0, 0), "{named:?} {unnamed:?}");
    assert_eq!(
        lab.who(),
        ["agy gemini-4-neon-high", "agy gemini-4-neon-high"]
    );
    for out in [&named, &unnamed] {
        let shown: Value = serde_json::from_str(&out.stdout).unwrap();
        assert_eq!(shown["tier"], "spec", "{shown}");
    }
}

#[test]
fn the_event_names_tier_pool_reviewer_model_effort_and_tokens() {
    let lab = Lab::new("code", 0.9, 1.0, &["ok"]);
    lab.configure(AGY_FIRST_HARD);

    let out = lab.review(&["--tier", "hard", "base", "t1-r1"]);

    assert_eq!(out.code, 0, "{out:?}");
    let event = lab.last_event();
    for (field, want) in [
        ("tier", json!("hard")),
        ("tier_source", json!("caller")),
        ("pool", json!("agy-gemini")),
        ("reviewer", json!("agy")),
        ("model", json!("gemini-4-neon-high")),
        ("effort", json!("high")),
        ("tokens", json!(160)),
        ("branch", json!("work")),
        ("files", json!("src/a.ts")),
    ] {
        assert_eq!(event[field], want, "{field}: {event}");
    }
    assert!(event["bundle_bytes"].as_u64().unwrap_or(0) > 0, "{event}");
}

#[test]
fn the_ledger_keeps_the_reviewed_head() {
    let lab = Lab::new("code", 0.9, 1.0, &["ok"]);
    lab.configure(AGY_FIRST_HARD);

    let out = lab.review(&["--tier", "hard", "base", "t1-r1"]);

    assert_eq!(out.code, 0, "{out:?}");
    let ledger: Value =
        serde_json::from_str(&read(&lab.reviews().join("t1-r1.findings.json"))).unwrap();
    assert_eq!(ledger["head"], lab.git(&["rev-parse", "HEAD"]).trim());
    assert_eq!(ledger["backend"], "agy-gemini");
    assert_eq!(ledger["verdict"], "clean");
}

#[test]
fn the_bundle_holds_commits_stat_diff_spec_touched_docs_standards_and_evidence() {
    let lab = Lab::new("code", 0.9, 1.0, &["ok"]);
    lab.configure(AGY_FIRST_HARD);

    let out = lab.review(&["--tier", "hard", "base", "t1-r1"]);

    assert_eq!(out.code, 0, "{out:?}");
    let bundle = read(&lab.reviews().join("t1-r1.bundle.md"));
    for section in [
        "Commits",
        "Diff stat",
        "Diff",
        "Spec",
        "Touched docs",
        "Coding standards",
        "Evidence",
    ] {
        assert!(
            bundle.lines().any(|line| line == format!("## {section}")),
            "{section}: {bundle}"
        );
    }
    assert!(bundle.lines().any(|line| line == "+40"), "{bundle}");
    assert!(
        bundle.contains("test@example.invalid 10 feat: work"),
        "{bundle}"
    );
}

#[test]
fn the_prompt_carries_the_skill_and_the_bundle() {
    let lab = Lab::new("code", 0.9, 1.0, &["ok"]);
    lab.configure(AGY_FIRST_HARD);

    let out = lab.review(&["--tier", "hard", "base", "t1-r1"]);

    assert_eq!(out.code, 0, "{out:?}");
    let prompt = read(&lab.file("bin/agy.prompt"));
    let bundle = lab.reviews().join("t1-r1.bundle.md");
    assert!(prompt.contains("## Severity and tags"), "{prompt}");
    assert!(
        !prompt.contains("name: code-review"),
        "the front matter is left out: {prompt}"
    );
    assert!(
        prompt.contains(&format!("Review the bundle at {}", bundle.display())),
        "{prompt}"
    );
}

#[test]
fn a_touched_doc_travels_whole() {
    let lab = Lab::new("docs", 0.9, 1.0, &["ok"]);

    let out = lab.review(&["base", "t1b-r1"]);

    assert_eq!(out.code, 0, "{out:?}");
    let bundle = read(&lab.reviews().join("t1b-r1.bundle.md"));
    assert!(
        bundle.lines().any(|line| line == "### notes.md"),
        "{bundle}"
    );
}

#[test]
fn standard_skips_gemini_under_the_20_percent_reserve_and_takes_codex_medium() {
    let lab = Lab::new("code", 0.15, 1.0, &["ok"]);

    let out = lab.review(&["base", "t2-r1"]);

    assert_eq!(out.code, 0, "{out:?}");
    let runs = lab.runs();
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert!(
        runs[0].contains("-m gpt-6.2-sol -c model_reasoning_effort=\"medium\""),
        "{runs:?}"
    );
    let event = lab.last_event();
    assert_eq!(
        (event["tier"].as_str(), event["tier_source"].as_str()),
        (Some("standard"), Some("default")),
        "{event}"
    );
}

#[test]
fn standard_with_codex_at_its_limit_and_gemini_under_its_reserve_takes_claude_on_agy() {
    let lab = Lab::new("code", 0.15, 1.0, &["limit", "ok"]);

    let out = lab.review(&["base", "t2b-r1", "--json"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(lab.who(), ["codex", "agy claude-sonnet-5-5-medium"]);
    let shown: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(shown["cooled"][0]["backend"], "codex", "{shown}");
}

#[test]
fn a_spec_review_is_hard_and_may_spend_the_reserve() {
    let lab = Lab::new("code", 0.15, 1.0, &["ok"]);

    let out = lab.review(&["base", "spec-r1", "--json"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(lab.who(), ["agy gemini-4-neon-high"]);
    let shown: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(shown["tier_source"], "spec", "{shown}");
    assert_eq!(shown["tier"], "spec", "{shown}");
}

#[test]
fn an_agy_quota_hit_cools_its_pool_and_the_next_review_skips_it() {
    let lab = Lab::new("code", 0.9, 1.0, &["quota", "limit", "ok"]);

    let out = lab.review(&["--tier", "standard", "base", "t3-r1", "--json"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(
        lab.who(),
        [
            "agy gemini-4-neon-medium",
            "codex",
            "agy claude-sonnet-5-5-medium"
        ]
    );
    let shown: Value = serde_json::from_str(&out.stdout).unwrap();
    let cooled: Vec<&str> = shown["cooled"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["backend"].as_str())
        .collect();
    assert_eq!(cooled, ["agy-gemini", "codex"], "{shown}");

    lab.plan(&["ok"]);
    let next = lab.review(&["base", "t3b-r1"]);

    assert_eq!(next.code, 0, "{next:?}");
    assert_eq!(
        lab.who(),
        ["agy claude-sonnet-5-5-medium"],
        "the cooled pools are skipped, and agy's Claude is not one of them"
    );
}

#[test]
fn a_quota_hit_tries_the_chains_next_model_in_the_same_pool_before_cooling_the_pool() {
    let lab = Lab::new("docs", 0.9, 1.0, &["quota", "ok"]);

    let out = lab.review(&["base", "t3c-r1", "--json"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(
        lab.who(),
        ["agy gemini-4-hydrogen-high", "agy gemini-4-neon-low"]
    );
    let shown: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(shown["cooled"], json!([]), "{shown}");
}

#[test]
fn the_pools_last_model_hitting_its_quota_cools_the_pool() {
    let lab = Lab::new("docs", 0.9, 1.0, &["quota", "quota", "ok"]);

    let out = lab.review(&["base", "t3d-r1", "--json"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(
        lab.who(),
        [
            "agy gemini-4-hydrogen-high",
            "agy gemini-4-neon-low",
            "codex"
        ]
    );
    let shown: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(shown["cooled"][0]["backend"], "agy-gemini", "{shown}");
}

#[test]
fn a_spec_path_that_is_no_file_still_reviews() {
    let lab = Lab::new("code", 0.9, 1.0, &["ok"]);

    let out = lab.review(&["--tier", "hard", "base", "t4-r1", "x"]);

    assert_eq!(out.code, 0, "{out:?}");
    let bundle = read(&lab.reviews().join("t4-r1.bundle.md"));
    assert!(bundle.contains("## Spec\n\nnone"), "{bundle}");
}

#[test]
fn an_empty_bucket_skips_its_pool() {
    let lab = Lab::new("code", 0.0, 1.0, &["ok"]);
    lab.configure(AGY_FIRST_HARD);

    let out = lab.review(&["--tier", "hard", "base", "t4-r1", "--json"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(lab.who(), ["codex"]);
    let shown: Value = serde_json::from_str(&out.stdout).unwrap();
    let cooled: Vec<&str> = shown["cooled"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["backend"].as_str())
        .collect();
    assert_eq!(cooled, ["agy-gemini"], "{shown}");
}

#[test]
fn a_bucket_at_the_hold_mark_skips_its_pool_and_the_mark_is_the_configs() {
    for (left, config) in [
        (0.1, String::new()),
        (0.5, "[agy]\nhold_at_percent = 40\n\n".to_owned()),
    ] {
        let lab = Lab::new("code", left, 1.0, &["ok"]);
        lab.configure(&format!("{config}{AGY_FIRST_HARD}"));

        let out = lab.review(&["--tier", "hard", "base", "t4-r1", "--json"]);

        assert_eq!(out.code, 0, "{left}: {out:?}");
        assert_eq!(lab.who(), ["codex"], "{left}: Gemini held");
    }
}

#[test]
fn an_agy_hold_mark_out_of_range_is_a_precondition() {
    let lab = Lab::new("code", 1.0, 1.0, &["ok"]);
    lab.configure(&format!("[agy]\nhold_at_percent = 0\n\n{AGY_FIRST_HARD}"));

    let out = lab.review(&["--tier", "hard", "base", "t4-r1"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert!(
        out.stderr
            .contains("[agy] hold_at_percent is 0; give it more than 0 and at most 100"),
        "{out:?}"
    );
    assert!(lab.runs().is_empty(), "no reviewer ran");
}

#[test]
fn a_docs_only_diff_is_trivial_and_under_the_reserve_goes_to_codex_at_low() {
    let lab = Lab::new("docs", 0.15, 0.0, &["ok"]);

    let out = lab.review(&["base", "t5-r1"]);

    assert_eq!(out.code, 0, "{out:?}");
    let runs = lab.runs();
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert!(
        runs[0].contains("-m gpt-6.2-sol -c model_reasoning_effort=\"low\""),
        "{runs:?}"
    );
    let event = lab.last_event();
    assert_eq!(
        (event["tier"].as_str(), event["tier_source"].as_str()),
        (Some("trivial"), Some("detected")),
        "{event}"
    );
    assert_eq!(event["tokens"], 1020, "Codex's tokens are counted: {event}");
}

#[test]
fn codex_runs_without_web_search_or_sub_agents() {
    let lab = Lab::new("docs", 0.15, 0.0, &["ok"]);

    let out = lab.review(&["base", "t5-r1"]);

    assert_eq!(out.code, 0, "{out:?}");
    let runs = lab.runs();
    assert!(runs[0].contains("-c web_search=\"disabled\""), "{runs:?}");
    assert!(runs[0].contains("--disable multi_agent"), "{runs:?}");
}

#[test]
fn a_5_line_diff_is_trivial_and_leads_with_the_light_gemini_agy_lists() {
    let lab = Lab::new("tiny", 0.9, 1.0, &["ok"]);

    let out = lab.review(&["base", "t6-r1"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(lab.runs(), ["agy gemini-4-hydrogen-high --effort high"]);
}

#[test]
fn a_chain_model_agy_doesnt_list_fails_at_config_load_before_any_review() {
    let lab = Lab::new("tiny", 0.9, 1.0, &["ok"]);
    lab.configure(
        "[review.chains]\ntrivial = [\"agy-gemini:gemini-3.8-flash-high\", \"codex::low\"]\n",
    );

    let out = lab.review(&["base", "t174-r1"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert!(
        out.stderr.contains(
            "review.chains.trivial: agy lists no model \"gemini-3.8-flash-high\"; name one `agy models` lists"
        ),
        "{out:?}"
    );
    assert!(lab.runs().is_empty(), "no reviewer ran: {:?}", lab.runs());
}

#[test]
fn a_backend_model_agy_doesnt_list_fails_at_config_load() {
    let lab = Lab::new("tiny", 0.9, 1.0, &["ok"]);
    lab.configure("[[review.backend]]\ncli = \"agy\"\nmodel = \"gemini-3.8-flash\"\n");

    let out = lab.review(&["base", "t174-r1"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert!(
        out.stderr
            .contains("backend agy: agy lists no model \"gemini-3.8-flash\""),
        "{out:?}"
    );
    assert!(lab.runs().is_empty(), "no reviewer ran: {:?}", lab.runs());
}

#[test]
fn a_model_that_leaves_agys_list_leaves_the_trivial_chain_at_the_next_review() {
    let lab = Lab::new("tiny", 0.9, 1.0, &["ok"]);
    lab.models(&format!(
        "{AGY_MODELS}gemini-3.8-flash-high\tGemini 3.8 Flash (High)\n"
    ));
    let first = lab.review(&["base", "t174-r1"]);
    assert_eq!(first.code, 0, "{first:?}");
    assert_eq!(lab.who(), ["agy gemini-3.8-flash-high"]);

    lab.models(AGY_MODELS);
    lab.plan(&["ok"]);
    let next = lab.review(&["base", "t175-r1"]);

    assert_eq!(next.code, 0, "{next:?}");
    assert_eq!(lab.who(), ["agy gemini-4-hydrogen-high"]);
}

#[test]
fn without_agys_listing_the_trivial_chain_starts_past_the_light_model() {
    let lab = Lab::new("tiny", 0.9, 1.0, &["ok"]);
    lab.models("");

    let out = lab.review(&["base", "t174-r1"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(lab.who(), ["agy gemini-4-neon-low"]);
}

#[test]
fn the_trivial_chain_gives_flash_no_effort_as_agy_refuses_one() {
    let lab = Lab::new("tiny", 0.9, 1.0, &["ok"]);
    lab.models(&format!(
        "{AGY_MODELS}gemini-3.8-flash-high\tGemini 3.8 Flash (High)\n"
    ));

    let out = lab.review(&["base", "t148-r1"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(lab.runs(), ["agy gemini-3.8-flash-high"]);
    let logged = lab.last_event();
    assert!(logged.get("effort").is_none(), "no effort logged: {logged}");
}

#[test]
fn a_chain_entry_giving_flash_an_effort_runs_it_without_one() {
    let lab = Lab::new("tiny", 0.9, 1.0, &["quota", "ok"]);
    lab.models(WITH_ARGON_AND_FLASH);
    lab.configure(
        "[review.chains]\ntrivial = [\"agy-gemini:gemini-3.8-flash-high:high\", \"agy-gemini:gemini-4-neon-medium:medium\"]\n",
    );

    let out = lab.review(&["base", "t148b-r1"]);

    assert_eq!(out.code, 0, "{out:?}");

    assert_eq!(
        lab.runs(),
        [
            "agy gemini-3.8-flash-high",
            "agy gemini-4-neon-medium --effort medium"
        ],
        "a model that takes an effort keeps its own"
    );
}

#[test]
fn a_6_line_diff_or_a_tests_only_diff_is_standard() {
    for change in ["small", "tests"] {
        let lab = Lab::new(change, 0.9, 1.0, &["ok"]);

        let out = lab.review(&["base", "t6b-r1"]);

        assert_eq!(out.code, 0, "{change}: {out:?}");
        assert_eq!(lab.who(), ["agy gemini-4-neon-medium"], "{change}");
        assert_eq!(lab.last_event()["tier"], "standard", "{change}");
    }
}

#[test]
fn the_callers_hard_tag_wins_over_detection_even_given_last() {
    let lab = Lab::new("tiny", 0.9, 1.0, &["ok"]);
    lab.configure(AGY_FIRST_HARD);

    let out = lab.review(&["base", "t7-r1", "none", "--tier", "hard"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(lab.who(), ["agy gemini-4-neon-high"]);
}

#[test]
fn codex_at_its_limit_hands_a_standard_review_to_claude_sonnet_medium() {
    let lab = Lab::new("code", 0.0, 0.0, &["limit", "ok"]);

    let out = lab.review(&["base", "t8-r1"]);

    assert_eq!(out.code, 0, "{out:?}");
    let runs = lab.runs();
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert!(
        runs[1].starts_with("claude -p --model sonnet --effort medium"),
        "{runs:?}"
    );
    assert_eq!(lab.last_event()["pool"], "claude");
}

#[test]
fn a_pool_with_both_slots_taken_passes_to_the_next() {
    let lab = Lab::new("code", 0.9, 1.0, &["hold", "hold", "ok", "ok", "ok"]);
    lab.configure(AGY_FIRST_HARD);
    let holding = |label: &str| {
        let mut cmd = lab
            .sandbox
            .gantry_command(&["review", "--tier", "hard", "base", label]);
        cmd.current_dir(&lab.repo);
        spawn(cmd)
    };
    let first = holding("t9a-r1");
    assert!(
        world::poll_until(|| lab.runs().len() == 1),
        "the first review started"
    );
    let second = holding("t9b-r1");
    assert!(
        world::poll_until(|| lab.runs().len() == 2),
        "the second review started"
    );

    let out = lab.review(&["--tier", "hard", "base", "t9-r1"]);
    fs::write(lab.file("release"), "").unwrap();

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(lab.who()[2], "codex", "{:?}", lab.who());
    assert_eq!(finish(first).code, 0);
    assert_eq!(finish(second).code, 0);
}

#[test]
fn with_the_agy_pool_full_a_spec_review_runs_on_codex_and_says_so() {
    // The default spec chain leads with agy's Neon, then Codex and Claude.
    let lab = Lab::new("code", 0.9, 1.0, &["hold", "hold", "ok"]);
    let holding = |label: &str| {
        let mut cmd = lab.sandbox.gantry_command(&["review", "base", label]);
        cmd.current_dir(&lab.repo);
        spawn(cmd)
    };
    let mut held = Vec::new();
    for (at, label) in ["spec-a-r1", "spec-b-r1"].into_iter().enumerate() {
        held.push(holding(label));
        assert!(
            world::poll_until(|| lab.runs().len() == at + 1),
            "{label} started: {:?}",
            lab.runs()
        );
    }

    let out = lab.review(&["base", "spec-e-r1"]);
    fs::write(lab.file("release"), "").unwrap();

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(
        lab.who(),
        ["agy gemini-4-neon-high", "agy gemini-4-neon-high", "codex"]
    );
    // The held reviews end as they are released, maybe after this one.
    let event = lab.review_event("spec-e-r1");
    assert_eq!(event["label"], "spec-e-r1", "{event}");
    assert_eq!(event["pool"], "codex", "{event}");
    assert_eq!(event["model"], "gpt-6.2-sol", "{event}");
    for review in held {
        assert_eq!(finish(review).code, 0);
    }
}

#[test]
fn with_every_pool_full_a_review_queues_for_a_slot() {
    let lab = Lab::new("code", 0.9, 1.0, &["hold", "hold", "ok"]);
    lab.configure(
        "[[review.backend]]\ncli = \"agy\"\nname = \"agy-gemini\"\nmodel = \"gemini-4-neon-high\"\nconcurrency = 1\n\n\
         [[review.backend]]\ncli = \"agy\"\nname = \"agy-hydrogen\"\nmodel = \"gemini-4-hydrogen-high\"\nconcurrency = 1\n",
    );
    let review = |label: &str| {
        let mut cmd = lab
            .sandbox
            .gantry_command(&["review", "--tier", "hard", "base", label]);
        cmd.current_dir(&lab.repo);
        spawn(cmd)
    };
    let gemini = review("t1-r1");
    assert!(world::poll_until(|| lab.runs().len() == 1), "t1 started");
    let second = review("t2-r1");
    assert!(world::poll_until(|| lab.runs().len() == 2), "t2 started");

    let queued = review("t3-r1");
    // t1 and t2 hold their slots: gantry status shows t3 waiting for one.
    let mut shown = serde_json::Value::Null;
    let waiting = world::poll_until(|| {
        shown = serde_json::from_str(&lab.sandbox.gantry(&["status", "--json"]).stdout)
            .unwrap_or_default();
        shown["review_queue"][0]["label"] == "t3-r1"
    });
    let ran = lab.runs();
    fs::write(lab.file("release"), "").unwrap();

    assert!(waiting, "t3 never showed as waiting for a slot: {shown}");
    assert_eq!(shown["review_queue"][0]["tier"], "hard", "{shown}");
    assert!(shown["review_queue"][0]["since"].is_i64(), "{shown}");
    assert_eq!(
        ran.len(),
        2,
        "t3 ran nothing while every pool was full: {ran:?}"
    );
    assert_eq!(finish(queued).code, 0);
    assert_eq!(lab.runs().len(), 3, "{:?}", lab.runs());
    assert_eq!(finish(gemini).code, 0);
    assert_eq!(finish(second).code, 0);
}

#[test]
fn hard_runs_neon_high_then_codex_high_then_claude_opus_high() {
    let lab = Lab::new("code", 0.9, 1.0, &["quota", "limit", "quota", "ok"]);

    let out = lab.review(&["--tier", "hard", "base", "t12-r1"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(
        lab.who(),
        [
            "agy gemini-4-neon-high",
            "codex",
            "agy claude-opus-5-5-high",
            "claude"
        ]
    );
    let runs = lab.runs();
    assert!(runs[0].contains("--effort high"), "{runs:?}");
    assert!(
        runs[1].contains("-m gpt-6.2-sol -c model_reasoning_effort=\"high\""),
        "{runs:?}"
    );
    assert!(
        runs[2].starts_with("agy claude-opus-5-5-high --effort high"),
        "{runs:?}"
    );
    assert!(
        runs[3].starts_with("claude -p --model opus --effort high"),
        "{runs:?}"
    );
}

#[test]
fn a_spec_review_runs_neon_high_then_codex_high_then_claude_opus_high_too() {
    let lab = Lab::new("code", 0.9, 1.0, &["quota", "limit", "quota", "ok"]);

    let out = lab.review(&["base", "spec-y-r1"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(
        lab.who(),
        [
            "agy gemini-4-neon-high",
            "codex",
            "agy claude-opus-5-5-high",
            "claude"
        ]
    );
    let runs = lab.runs();
    assert!(
        runs[1].contains("-m gpt-6.2-sol -c model_reasoning_effort=\"high\""),
        "{runs:?}"
    );
    assert!(
        runs[2].starts_with("agy claude-opus-5-5-high --effort high"),
        "{runs:?}"
    );
    assert!(
        runs[3].starts_with("claude -p --model opus --effort high"),
        "{runs:?}"
    );
}

#[test]
fn standard_runs_neon_medium_then_codex_medium_then_claude_sonnet_medium() {
    let lab = Lab::new("code", 0.9, 1.0, &["quota", "limit", "quota", "ok"]);

    let out = lab.review(&["base", "t12b-r1"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(
        lab.who(),
        [
            "agy gemini-4-neon-medium",
            "codex",
            "agy claude-sonnet-5-5-medium",
            "claude"
        ]
    );
    let runs = lab.runs();
    assert!(runs[0].contains("--effort medium"), "{runs:?}");
    assert!(
        runs[1].contains("-m gpt-6.2-sol -c model_reasoning_effort=\"medium\""),
        "{runs:?}"
    );
    assert!(
        runs[2].starts_with("agy claude-sonnet-5-5-medium --effort medium"),
        "{runs:?}"
    );
    assert!(
        runs[3].starts_with("claude -p --model sonnet --effort medium"),
        "{runs:?}"
    );
}

#[test]
fn trivial_runs_the_light_gemini_neon_low_codex_low_then_claude_sonnet_low() {
    let lab = Lab::new(
        "docs",
        0.9,
        1.0,
        &["quota", "quota", "limit", "quota", "ok"],
    );

    let out = lab.review(&["base", "t12c-r1"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(
        lab.who(),
        [
            "agy gemini-4-hydrogen-high",
            "agy gemini-4-neon-low",
            "codex",
            "agy claude-sonnet-5-5-low",
            "claude"
        ]
    );
    let runs = lab.runs();
    assert!(
        runs[2].contains("-m gpt-6.2-sol -c model_reasoning_effort=\"low\""),
        "{runs:?}"
    );
    assert!(
        runs[4].starts_with("claude -p --model sonnet --effort low"),
        "{runs:?}"
    );
}

#[test]
fn a_failed_run_moves_the_review_to_the_next_harness_and_says_so() {
    let lab = Lab::new("code", 0.9, 1.0, &["fail", "ok"]);

    let out = lab.review(&["base", "t13-r1"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(lab.who(), ["agy gemini-4-neon-medium", "codex"]);
    assert!(
        out.stderr
            .starts_with("gantry: agy-gemini failed: agy exited 9; see "),
        "{out:?}"
    );
    let event = lab.review_event("t13-r1");
    assert_eq!(event["failed"], "agy-gemini", "{event}");
    assert_eq!(event["pool"], "codex", "{event}");
    assert_eq!(event["outcome"], "ok", "{event}");
}

#[test]
fn a_timed_out_run_moves_the_review_to_the_next_harness() {
    let lab = Lab::new("code", 0.9, 1.0, &["quota", "sleep", "ok"]);

    let out = lab.review(&["--timeout", "1", "base", "t13b-r1", "--json"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(
        lab.who(),
        [
            "agy gemini-4-neon-medium",
            "codex",
            "agy claude-sonnet-5-5-medium"
        ]
    );
    let shown: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(shown["failed"][0]["backend"], "codex", "{shown}");
    let reason = shown["failed"][0]["reason"].as_str().unwrap_or_default();
    assert!(reason.starts_with("codex timed out after 1s"), "{shown}");
    assert_eq!(lab.review_event("t13b-r1")["failed"], "codex");
}

#[test]
fn a_run_that_writes_no_report_moves_the_review_to_the_next_harness() {
    let lab = Lab::new("code", 0.9, 1.0, &["limit", "ok", "ok"]);
    lab.sandbox.fake(
        "codex",
        &format!(
            "echo \"codex $*\" >> '{}'; exit 0",
            lab.file("runs").display()
        ),
    );
    lab.plan(&["fail", "ok"]);

    let out = lab.review(&["base", "t13c-r1"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(
        lab.who(),
        [
            "agy gemini-4-neon-medium",
            "codex",
            "agy claude-sonnet-5-5-medium"
        ]
    );
    assert_eq!(lab.review_event("t13c-r1")["failed"], "agy-gemini,codex");
}

#[test]
fn a_review_with_findings_never_moves_on() {
    let lab = Lab::new("code", 0.9, 1.0, &["findings", "ok", "ok"]);

    let out = lab.review(&["base", "t13d-r1"]);

    assert_eq!(out.code, 10, "{out:?}");
    assert_eq!(lab.who(), ["agy gemini-4-neon-medium"]);
    let event = lab.review_event("t13d-r1");
    assert_eq!(event["verdict"], "findings", "{event}");
    assert_eq!(event.get("failed"), None, "{event}");
}

#[test]
fn a_review_every_harness_fails_ends_on_the_last_failure_after_trying_each() {
    let lab = Lab::new("code", 0.9, 1.0, &["fail", "fail", "fail", "fail"]);

    let out = lab.review(&["base", "t13e-r1"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(
        lab.who(),
        [
            "agy gemini-4-neon-medium",
            "codex",
            "agy claude-sonnet-5-5-medium",
            "claude"
        ]
    );
    assert!(
        out.stderr
            .starts_with("gantry: code-review: claude exited 9"),
        "{out:?}"
    );
    let event = lab.review_event("t13e-r1");
    assert_eq!(event["outcome"], "error", "{event}");
    assert_eq!(
        event["failed"], "agy-gemini,codex,agy-claude,claude",
        "{event}"
    );
}

#[test]
fn a_last_failure_keeps_every_other_harness_note_and_drops_only_its_own() {
    let lab = Lab::new("code", 0.9, 1.0, &["fail"]);
    lab.configure("[review.chains]\nstandard = [\"codex:gpt-6.2-sol:medium\", \"agy-gemini:gemini-4-neon-medium:medium\"]\n");
    lab.usage_is(&json!({"command": {"data": {"groups": []}}}));

    let out = lab.review(&["base", "t13f-r1"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(lab.who(), ["codex"]);
    assert!(
        out.stderr
            .starts_with("gantry: code-review: codex exited 9"),
        "{out:?}"
    );
    assert!(out.stderr.contains("; agy-gemini skipped: "), "{out:?}");
    assert!(!out.stderr.contains("codex failed"), "said once: {out:?}");
}

#[test]
fn a_harness_cooled_earlier_in_the_chain_is_not_tried_again_after_a_later_one_fails() {
    let lab = Lab::new("code", 0.9, 1.0, &["quota", "fail", "fail", "fail", "ok"]);

    let out = lab.review(&["base", "t13g-r1"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(
        lab.who(),
        [
            "agy gemini-4-neon-medium",
            "codex",
            "agy claude-sonnet-5-5-medium",
            "claude"
        ]
    );
    assert!(
        out.stderr
            .starts_with("gantry: code-review: claude exited 9"),
        "{out:?}"
    );
    let event = lab.review_event("t13g-r1");
    assert_eq!(event["fallback_from"], "agy-gemini", "{event}");
    assert_eq!(event["failed"], "codex,agy-claude,claude", "{event}");
}

#[test]
fn a_review_claude_ran_is_flagged_same_vendor_in_its_event_and_report() {
    // Claude on agy, then Claude Code with agy's Claude quota out too (ADR 0010).
    for (claude_left, ran) in [(1.0, "agy claude-sonnet-5-5-medium"), (0.0, "claude")] {
        let lab = Lab::new("code", 0.9, claude_left, &["quota", "limit", "ok"]);

        let out = lab.review(&["base", "t14-r1", "--json"]);

        assert_eq!(out.code, 0, "{out:?}");
        assert_eq!(lab.who(), ["agy gemini-4-neon-medium", "codex", ran]);
        let event = lab.review_event("t14-r1");
        assert_eq!(event["same_vendor"], "true", "{event}");
        let shown: Value = serde_json::from_str(&out.stdout).unwrap();
        assert_eq!(shown["same_vendor"], true, "{shown}");
        let report = read(&lab.reviews().join("t14-r1.md"));
        assert!(
            report.starts_with("> Same-vendor review: Claude reviewed this, not a second vendor."),
            "{report}"
        );
        assert!(report.trim_end().ends_with("VERDICT: clean"), "{report}");
    }

    // agy's own review carries no flag.
    let other = Lab::new("code", 0.9, 1.0, &["ok"]);
    let out = other.review(&["base", "t14c-r1"]);
    assert_eq!(out.code, 0, "{out:?}");
    let event = other.review_event("t14c-r1");
    assert_eq!(event.get("same_vendor"), None, "{event}");
    let report = read(&other.reviews().join("t14c-r1.md"));
    assert!(!report.contains("Same-vendor"), "{report}");
}

#[test]
fn a_configured_agy_argon_pool_draws_on_the_shared_gemini_quota() {
    let config = "[[review.backend]]\ncli = \"agy\"\nname = \"agy-argon\"\nmodel = \"gemini-4-argon-high\"\n\n[[review.backend]]\ncli = \"codex\"\n";
    let left = Lab::new("code", 0.9, 1.0, &["ok"]);
    left.models(WITH_ARGON_AND_FLASH);
    left.configure(config);
    let empty = Lab::new("code", 0.0, 1.0, &["ok"]);
    empty.models(WITH_ARGON_AND_FLASH);
    empty.configure(config);

    let reviewed = left.review(&["--tier", "hard", "base", "t14-r1"]);
    let passed = empty.review(&["--tier", "hard", "base", "t14-r1", "--json"]);

    assert_eq!(reviewed.code, 0, "{reviewed:?}");
    assert_eq!(left.who(), ["agy gemini-4-argon-high"]);
    assert_eq!(left.last_event()["pool"], "agy-argon");
    assert_eq!(passed.code, 0, "{passed:?}");
    assert_eq!(empty.who(), ["codex"]);
    let shown: Value = serde_json::from_str(&passed.stdout).unwrap();
    assert_eq!(shown["cooled"][0]["backend"], "agy-argon", "{shown}");
}

#[test]
fn standard_and_trivial_skip_an_argon_step_under_the_20_percent_reserve_and_hard_spends_it() {
    let chains = "[review.chains]\n\
        hard = [\"agy-gemini:gemini-4-argon-high:high\", \"codex:gpt-6.2-sol:high\"]\n\
        standard = [\"agy-gemini:gemini-4-argon-high:high\", \"codex:gpt-6.2-sol:medium\"]\n\
        trivial = [\"agy-gemini:gemini-4-argon-high:high\", \"codex:gpt-6.2-sol:low\"]\n";
    for (change, tier, who) in [
        ("code", "standard", "codex"),
        ("docs", "trivial", "codex"),
        ("code", "hard", "agy gemini-4-argon-high"),
    ] {
        let lab = Lab::new(change, 0.15, 1.0, &["ok"]);
        lab.models(WITH_ARGON_AND_FLASH);
        lab.configure(chains);
        let mut args = vec!["base", "t15-r1", "--json"];
        if tier == "hard" {
            args.extend(["--tier", "hard"]);
        }

        let out = lab.review(&args);

        assert_eq!(out.code, 0, "{tier}: {out:?}");
        assert_eq!(lab.who(), [who], "{tier}");
        let shown: Value = serde_json::from_str(&out.stdout).unwrap();
        assert_eq!(shown["tier"], tier, "{shown}");
        if tier != "hard" {
            assert_eq!(shown["skipped"][0]["backend"], "agy-gemini", "{shown}");
            let reason = shown["skipped"][0]["reason"].as_str().unwrap_or_default();
            assert!(reason.contains("under 20%"), "{tier}: {reason}");
        }
    }
}

#[test]
fn a_pool_skipped_for_an_unreadable_usage_answer_says_so_on_stderr_and_in_status() {
    let lab = Lab::new("code", 0.9, 1.0, &["ok"]);
    lab.configure(AGY_FIRST_HARD);
    lab.usage_is(&json!({"command": {"data": {"groups": [
        {"name": "Claude and GPT models", "description": CLAUDE_MODELS, "buckets": [bucket("5h", 1.0)]},
    ]}}}));
    let why = "its usage query is unreadable: it shows no Gemini Models quota";

    let out = lab.review(&["--tier", "hard", "base", "t16-r1"]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(lab.who(), ["codex"]);
    assert_eq!(
        out.stderr_lines(),
        [format!("gantry: agy-gemini skipped: {why}")],
        "{out:?}"
    );
    let status = lab.sandbox.gantry(&["status", "--json"]);
    assert_eq!(status.code, 0, "{status:?}");
    let shown: Value = serde_json::from_str(&status.stdout).unwrap();
    let gemini = shown["review"]
        .as_array()
        .and_then(|pools| pools.iter().find(|pool| pool["name"] == "agy-gemini"))
        .unwrap_or_else(|| panic!("no agy-gemini in {shown}"));
    assert_eq!(gemini["quota"], "unknown", "{shown}");
    assert_eq!(gemini["reason"], why, "{shown}");
    let screen = lab.sandbox.gantry(&["status"]);
    let lines = screen.stdout_lines();
    let row = lines
        .iter()
        .position(|line| line.starts_with("  agy-gemini"))
        .unwrap_or_else(|| panic!("no agy-gemini row: {screen:?}"));
    assert!(lines[row].contains("unknown, 0/2 running"), "{screen:?}");
    assert_eq!(lines[row + 1], format!("    {why}"), "{screen:?}");
}

#[test]
fn round_2_reviews_only_the_fix_with_the_previous_report_and_logs_where_it_started() {
    let lab = Lab::new("code", 0.9, 1.0, &["ok", "ok", "ok"]);
    let first = lab.review(&["base", "t10-r1"]);
    assert_eq!(first.code, 0, "{first:?}");
    let r1_head = lab.git(&["rev-parse", "HEAD"]).trim().to_owned();
    fs::write(lab.repo.join("src/b.ts"), "fix\n").unwrap();
    lab.git(&["add", "-A"]);
    lab.git(&["commit", "-q", "-m", "fix: the finding"]);
    let previous = lab.reviews().join("t10-r1.md");

    let out = lab.review(&["base", "t10-r2", "none", previous.to_str().unwrap()]);

    assert_eq!(out.code, 0, "{out:?}");
    let bundle = read(&lab.reviews().join("t10-r2.bundle.md"));
    assert!(bundle.lines().any(|line| line == "+fix"), "{bundle}");
    assert!(!bundle.lines().any(|line| line == "+40"), "{bundle}");
    assert!(
        bundle.contains("fix: the finding") && !bundle.contains("feat: work"),
        "{bundle}"
    );
    assert!(
        bundle.lines().any(|line| line == "## Previous review"),
        "{bundle}"
    );
    assert!(
        bundle
            .lines()
            .any(|line| line.starts_with("FINDINGS: standards_hard=0")),
        "{bundle}"
    );
    let event = lab.last_event();
    assert_eq!(
        (event["round"].as_u64(), event["from"].as_str()),
        (Some(2), Some(&r1_head[..8])),
        "{event}"
    );

    let name = lab.repo.file_name().unwrap().to_str().unwrap().to_owned();
    let logged = lab.sandbox.gantry_in(
        &lab.repo,
        &["log", "escalation", &format!("repo={name}"), "prefix=t10"],
    );
    assert_eq!(logged.code, 0, "{logged:?}");
    let again = lab.review(&[
        "base",
        "t10-r3",
        "none",
        lab.reviews().join("t10-r2.md").to_str().unwrap(),
        "--escalation",
    ]);
    assert_eq!(again.code, 2, "{again:?}");
    assert!(again.stderr.contains("commit the fix first"), "{again:?}");
}

#[test]
fn round_2_finds_the_head_in_a_review_sh_ledger() {
    let lab = Lab::new("code", 0.9, 1.0, &["ok"]);
    let r1_head = lab.git(&["rev-parse", "HEAD"]).trim().to_owned();
    fs::write(lab.repo.join("src/b.ts"), "fix\n").unwrap();
    lab.git(&["add", "-A"]);
    lab.git(&["commit", "-q", "-m", "fix: the finding"]);
    let dir = lab.reviews();
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("old-r1.md"), REPORT).unwrap();
    fs::write(
        dir.join("old-r1.ledger.json"),
        json!({"label": "old-r1", "head": r1_head}).to_string(),
    )
    .unwrap();

    let out = lab.review(&[
        "base",
        "old-r2",
        "none",
        dir.join("old-r1.md").to_str().unwrap(),
    ]);

    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(lab.last_event()["from"], &r1_head[..8]);
}

#[test]
fn a_bad_label_an_unknown_tier_or_a_missing_previous_report_exits_2() {
    let lab = Lab::new("code", 0.9, 1.0, &["ok"]);

    let label = lab.review(&["base", "bad label"]);
    let tier = lab.review(&["--tier", "easy", "base", "t11-r1"]);
    let previous = lab.review(&["base", "t11-r1", "none", "/nope.md"]);

    assert_eq!(label.code, 2, "{label:?}");
    assert_eq!(tier.code, 2, "{tier:?}");
    assert!(tier.stderr.contains("tier must be"), "{tier:?}");
    assert_eq!(previous.code, 2, "{previous:?}");
    assert!(lab.runs().is_empty());
}

#[test]
fn a_pool_granted_again_with_every_step_spent_cools_down_again() {
    let sandbox = Sandbox::new();
    let clock = sandbox.path("clock-skew");
    let sandbox = sandbox.env("GANTRY_CLOCK_SKEW_FILE", &clock);
    let lab = Lab::in_sandbox(sandbox, "code", 0.9, 1.0, &["quota"; 8]);
    lab.configure("[review.chains]\nhard = [\"agy-gemini:gemini-4-neon-high:high\", \"agy-gemini:gemini-4-neon-medium:high\", \"codex:gpt-6.2-sol:high\"]\n");
    // agy's quota resets in 2 h, and Codex runs for 3 before it hits a limit of its own.
    let (reset, _) = crate::router::reset_in_two_hours();
    lab.sandbox.fake(
        "codex",
        &format!(
            "echo codex >> '{}'\necho 10800 > '{}'\n{}",
            lab.file("runs").display(),
            clock.display(),
            crate::router::codex_out_of_quota(&reset)
        ),
    );

    let out = lab.review(&["--tier", "hard", "base", "t1-r1"]);

    assert_eq!(
        lab.who(),
        [
            "agy gemini-4-neon-high",
            "agy gemini-4-neon-medium",
            "codex",
            "agy gemini-4-neon-high"
        ],
        "{out:?}"
    );
    assert_eq!(out.code, 75, "{out:?}");
}

#[test]
fn a_failed_reviews_event_names_the_harness_that_failed_not_one_passed_over_after_it() {
    let lab = Lab::new("code", 0.9, 1.0, &["fail"]);
    lab.configure("[review.chains]\nhard = [\"codex:gpt-6.2-sol:high\", \"agy-gemini:gemini-4-neon-high:high\"]\n");
    lab.usage_is(&json!({}));

    let out = lab.review(&["--tier", "hard", "base", "t1-r1"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(lab.who(), ["codex"]);
    let event = lab.last_event();
    for (key, expected) in [
        ("outcome", "error"),
        ("reviewer", "codex"),
        ("pool", "codex"),
        ("model", "gpt-6.2-sol"),
        ("failed", "codex"),
        ("skipped", "agy-gemini"),
    ] {
        assert_eq!(event[key], expected, "{key} in {event}");
    }
}

#[test]
fn a_failed_reviews_event_names_its_own_stream_when_a_later_harness_ran_out_of_quota() {
    let lab = Lab::new("code", 0.9, 1.0, &["fail", "quota"]);
    lab.configure("[review.chains]\nhard = [\"codex:gpt-6.2-sol:high\", \"agy-gemini:gemini-4-neon-high:high\"]\n");

    let out = lab.review(&["--tier", "hard", "base", "t1-r1"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(lab.who(), ["codex", "agy gemini-4-neon-high"]);
    let event = lab.last_event();
    assert_eq!(event["reviewer"], "codex", "{event}");
    let stream = event["stream"].as_str().unwrap_or_default();
    assert!(stream.ends_with("t1-r1.jsonl"), "{event}");
}

#[test]
fn a_usage_answer_that_cannot_be_read_is_asked_again_by_the_next_review() {
    let lab = Lab::new("code", 0.9, 1.0, &["ok", "ok"]);
    lab.configure(AGY_FIRST_HARD);
    lab.usage_is(&json!({}));
    let first = lab.review(&["--tier", "hard", "base", "t1-r1"]);
    assert_eq!(first.code, 0, "{first:?}");
    lab.usage(0.9, 1.0);

    let second = lab.review(&["--tier", "hard", "base", "t2-r1"]);

    assert_eq!(second.code, 0, "{second:?}");
    assert_eq!(lab.who(), ["codex", "agy gemini-4-neon-high"], "{second:?}");
}

/// A review of `label` started in `lab`, left running.
fn begin(lab: &Lab, label: &str) -> std::process::Child {
    let mut cmd = lab
        .sandbox
        .gantry_command(&["review", "--tier", "hard", "base", label]);
    cmd.current_dir(&lab.repo);
    spawn(cmd)
}

#[test]
fn agy_concurrency_gives_gemini_more_slots_and_changes_nothing_else() {
    let lab = Lab::new("code", 0.9, 1.0, &["hold", "hold", "ok", "limit", "ok"]);
    lab.configure("[agy]\nconcurrency = 3\n");
    let status = lab.sandbox.gantry(&["status", "--json"]);
    let shown: Value = serde_json::from_str(&status.stdout).unwrap();
    let slots: Vec<(&str, u64)> = shown["review"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pool| {
            (
                pool["name"].as_str().unwrap(),
                pool["concurrency"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        slots,
        [
            ("agy-gemini", 3),
            ("codex", 2),
            ("agy-claude", 2),
            ("claude", 2)
        ]
    );

    let held = [begin(&lab, "t1-r1"), begin(&lab, "t2-r1")];
    assert!(world::poll_until(|| lab.runs().len() == 2), "both run");
    let third = lab.review(&["--tier", "hard", "base", "t3-r1"]);
    fs::write(lab.file("release"), "").unwrap();
    assert_eq!(third.code, 0, "{third:?}");
    for review in held {
        assert_eq!(finish(review).code, 0);
    }
    assert_eq!(lab.who(), ["agy gemini-4-neon-high"; 3]);

    // The 20% reserve still keeps Gemini for hard reviews.
    lab.usage(0.15, 1.0);
    fs::remove_file(lab.file("state/gantry/agy-usage.json")).unwrap();
    lab.plan(&["limit", "ok"]);
    let standard = lab.review(&["base", "t4-r1"]);
    assert_eq!(standard.code, 0, "{standard:?}");
    assert_eq!(lab.who(), ["codex", "agy claude-sonnet-5-5-medium"]);
}

#[test]
fn a_bad_agy_concurrency_is_refused_in_one_line() {
    let lab = Lab::new("code", 0.9, 1.0, &[]);
    for (config, why) in [
        (
            "[agy]\nconcurrency = 0\n",
            "[agy] concurrency is 0; give it 1 or more",
        ),
        (
            "[agy]\nconcurrency = 12\n\n[[review.backend]]\ncli = \"agy\"\n",
            "set concurrency on the agy one",
        ),
    ] {
        lab.configure(config);
        let out = lab.review(&["base", "t1-r1"]);
        assert_eq!(out.code, 3, "{out:?}");
        assert_eq!(out.stderr_lines().len(), 1, "{out:?}");
        assert!(out.stderr.contains(why), "{out:?}");
    }
}

#[test]
fn a_busy_gemini_is_waited_for_and_never_passed_over_for_claude() {
    // Codex is off, so only Claude is left after Gemini, on agy and on Claude Code.
    let lab = Lab::new("code", 0.9, 1.0, &["hold", "ok"]);
    lab.configure("[codex]\nenabled = false\n\n[agy]\nconcurrency = 1\n");
    let first = begin(&lab, "t1-r1");
    assert!(world::poll_until(|| lab.runs().len() == 1), "t1 runs");
    let second = begin(&lab, "t2-r1");

    let mut shown = Value::Null;
    let waits = world::poll_until(|| {
        let status = lab.sandbox.gantry(&["status", "--json"]);
        shown = serde_json::from_str(&status.stdout).unwrap_or_default();
        shown["review_queue"][0]["label"] == "t2-r1"
    });
    fs::write(lab.file("release"), "").unwrap();

    assert!(waits, "{shown}");
    let queued = &shown["review_queue"][0];
    assert_eq!(
        queued["waits_for"],
        serde_json::json!(["agy-gemini"]),
        "{shown}"
    );
    assert_eq!(queued["stand_in"]["backend"], "agy-claude", "{shown}");
    assert_eq!(
        queued["stand_in"]["at"].as_i64().unwrap() - queued["since"].as_i64().unwrap(),
        600_000,
        "{shown}"
    );
    assert_eq!(finish(first).code, 0);
    assert_eq!(finish(second).code, 0);
    assert_eq!(lab.who(), ["agy gemini-4-neon-high"; 2]);
}

/// A review that has waited its 10 minutes for a busy Gemini takes Claude on agy, and Claude Code
/// only when agy's Claude is out: at once then, on the same wait.
#[test]
fn a_review_that_waited_its_time_takes_agys_claude_before_claude_code() {
    for (claude_left, then) in [(1.0, "agy claude-opus-5-5-high"), (0.05, "claude")] {
        let lab = Lab::new("code", 0.9, claude_left, &["hold", "ok"]);
        lab.configure("[codex]\nenabled = false\n\n[agy]\nconcurrency = 1\n");
        let first = begin(&lab, "t1-r1");
        assert!(world::poll_until(|| lab.runs().len() == 1), "t1 runs");
        let second = begin(&lab, "t2-r1");
        let queued = world::poll_until(|| {
            let status = lab.sandbox.gantry(&["status"]);
            status.stdout.contains("queued t2-r1")
        });
        assert!(queued, "t2 waits");

        // The next daemon reads that t2 has waited since 10 minutes ago.
        let moved = seed::write_with(
            &lab.sandbox.path("state/gantry/gantry.db"),
            "UPDATE review_queue SET since_ms = since_ms - 600000",
            (),
        );
        assert_eq!(moved, 1);
        crate::router::kill_daemon(&lab.sandbox);

        let ran = world::poll_until(|| lab.runs().len() == 2);
        let who = lab.who();
        fs::write(lab.file("release"), "").unwrap();
        assert_eq!(finish(first).code, 0);
        assert_eq!(finish(second).code, 0);
        assert!(ran, "t2 still waits with Gemini busy: {who:?}");
        assert_eq!(who, ["agy gemini-4-neon-high", then]);
    }
}

#[test]
fn a_standard_review_waits_for_no_slot_of_a_gemini_under_its_reserve() {
    let lab = Lab::new("code", 0.15, 1.0, &["hold", "ok"]);
    lab.configure("[codex]\nenabled = false\n\n[agy]\nconcurrency = 1\n");
    let hard = begin(&lab, "t1-r1");
    assert!(world::poll_until(|| lab.runs().len() == 1), "t1 runs");
    let read = lab.sandbox.gantry(&["quota", "agy"]);
    assert!(read.stdout.contains("Gemini Models: 5h 85%"), "{read:?}");

    let standard = lab.review(&["base", "t2-r1"]);
    fs::write(lab.file("release"), "").unwrap();

    assert_eq!(standard.code, 0, "{standard:?}");
    assert_eq!(finish(hard).code, 0);
    assert_eq!(
        lab.who(),
        ["agy gemini-4-neon-high", "agy claude-sonnet-5-5-medium"]
    );
}

#[test]
fn a_waiting_review_moves_on_once_a_reading_says_gemini_is_out() {
    let mut lab = Lab::new("code", 0.9, 1.0, &["hold", "ok"]);
    let skew = lab.file("clock-skew");
    lab.sandbox = lab.sandbox.env("GANTRY_CLOCK_SKEW_FILE", &skew);
    lab.configure("[codex]\nenabled = false\n\n[agy]\nconcurrency = 1\n");
    let first = begin(&lab, "t1-r1");
    assert!(world::poll_until(|| lab.runs().len() == 1), "t1 runs");
    let second = begin(&lab, "t2-r1");
    let queued = world::poll_until(|| {
        let status = lab.sandbox.gantry(&["status"]);
        status.stdout.contains("queued t2-r1")
    });
    assert!(queued, "t2 waits");

    // The daemon's reading is five minutes old, and the next one has Gemini at 95%.
    lab.usage(0.05, 1.0);
    fs::write(&skew, "301").unwrap();
    let read = lab.sandbox.gantry(&["quota", "agy"]);
    assert!(read.stdout.contains("Gemini Models: 5h 95%"), "{read:?}");

    assert_eq!(finish(second).code, 0);
    assert_eq!(
        lab.who(),
        ["agy gemini-4-neon-high", "agy claude-opus-5-5-high"]
    );
    fs::write(lab.file("release"), "").unwrap();
    assert_eq!(finish(first).code, 0);
}
