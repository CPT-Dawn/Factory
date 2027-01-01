//! `gantry review` under a reviewer trial (spec #378): which reviews draw their setting, what
//! the chain does with it, and what the event says of it.

use std::fs;

use serde_json::{Value, json};

use crate::support::Run;
use crate::tiers::Lab;

const DEFAULT: &str = "agy:gemini-4-neon-medium:medium";
const CHALLENGER: &str = "agy:gemini-4-hydrogen-low:low";
/// What `agy` runs for each.
const DEFAULT_RUN: &str = "agy gemini-4-neon-medium";
const CHALLENGER_RUN: &str = "agy gemini-4-hydrogen-low";
/// The hard chain's own first step, which neither setting is.
const HARD_RUN: &str = "agy gemini-4-neon-high";
const TRIAL: &str = "agy:gemini-4-neon-medium:medium vs agy:gemini-4-hydrogen-low:low";

/// The first 4 bytes of SHA-256 over `reviewer\n<tier>\n<default>\n<challenger>\n<ticket>`, as a
/// share of 2^32, are 0.40 for this ticket at standard (under a half: the challenger) and 0.58
/// for [`DRAWS_DEFAULT`].
const DRAWS_CHALLENGER: &str = "acme/app#1";
const DRAWS_DEFAULT: &str = "acme/app#2";
/// At hard this ticket's place is 0.04.
const HARD_DRAWS_CHALLENGER: &str = "acme/app#2";

/// The config of a reviewer trial at `tier`.
fn trial(tier: &str) -> String {
    format!(
        "[[trial]]\nrole = \"reviewer\"\ntier = \"{tier}\"\ndefault = \"{DEFAULT}\"\nchallenger = \"{CHALLENGER}\"\n"
    )
}

/// A lab with the trial at `tier`, whose reviewers play `plan` and whose gh knows every issue of
/// acme/app, which is also the repo a bare number is taken in.
fn lab(tier: &str, plan: &[&str]) -> Lab {
    lab_with_room(0.9, tier, plan)
}

/// [`lab`] with the fraction `gemini` of agy's 5-hour quota left.
fn lab_with_room(gemini: f64, tier: &str, plan: &[&str]) -> Lab {
    let lab = Lab::new("code", gemini, 1.0, plan);
    lab.configure(&trial(tier));
    lab.sandbox.fake(
        "gh",
        "n=${3##*/}\ncase \"$*\" in\n\
         *'--json url'*) echo \"https://github.com/acme/app/issues/$n\";;\n\
         *) printf '# #%s Add a\\n\\nAdd it.\\n' \"$n\";;\nesac",
    );
    lab
}

fn clean(out: &Run) {
    assert_eq!(out.code, 0, "{out:?}");
}

/// The trial's fields of the last event.
fn drawn(lab: &Lab) -> [Value; 4] {
    let event = lab.last_event();
    ["trial", "setting", "probability", "ran"].map(|key| event[key].clone())
}

/// That the last review ran without a draw, on `who`.
fn undrawn(lab: &Lab, who: &str) {
    assert_eq!(lab.who().last().map(String::as_str), Some(who));
    assert_eq!(drawn(lab), [const { Value::Null }; 4]);
}

/// Logs what `gantry trial pick` does for `ticket`.
fn picked(lab: &Lab, ticket: &str, outcome: &[&str]) {
    let ticket = format!("ticket={ticket}");
    let pick = ["log", "trial-draw", "repo=app", &ticket, "role=builder"];
    clean(&lab.sandbox.gantry(&[&pick, outcome].concat()));
}

/// Adds a commit, another each time, so that a next round has a fix to review.
fn fix(lab: &Lab) {
    let file = lab.sandbox.path("repo/fix.ts");
    let before = fs::read_to_string(&file).unwrap_or_default();
    fs::write(&file, before + "fix\n").unwrap();
    lab.git(&["add", "-A"]);
    lab.git(&["commit", "-q", "-m", "fix: it"]);
}

#[test]
fn a_ticket_that_draws_the_challenger_is_reviewed_on_it_and_the_event_names_the_draw() {
    let lab = lab("standard", &["ok"]);

    let out = lab.review(&["base", "t1-r1", DRAWS_CHALLENGER, "--json"]);

    clean(&out);
    assert_eq!(lab.who(), [CHALLENGER_RUN]);
    let named = [
        json!(TRIAL),
        json!(CHALLENGER),
        json!(0.5),
        json!(CHALLENGER),
    ];
    assert_eq!(drawn(&lab), named);
    let shown: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(
        ["trial", "setting", "probability", "ran"].map(|key| shown[key].clone()),
        named,
        "{shown}"
    );
    // agy's record counts 100 tokens in and 10 out beside the 50 it read from its cache.
    assert_eq!(shown["tokens"], lab.last_event()["tokens"], "{shown}");
    assert!(shown["tokens"].is_u64(), "{shown}");
    assert_eq!(
        shown["duration_s"],
        lab.last_event()["duration_s"],
        "{shown}"
    );
    assert!(shown["duration_s"].is_u64(), "{shown}");
}

#[test]
fn a_ticket_that_draws_the_default_is_reviewed_on_it_and_counted_too() {
    let lab = lab("standard", &["ok"]);

    clean(&lab.review(&["base", "t1-r1", DRAWS_DEFAULT]));

    assert_eq!(lab.who(), [DEFAULT_RUN]);
    assert_eq!(
        drawn(&lab),
        [json!(TRIAL), json!(DEFAULT), json!(0.5), json!(DEFAULT)]
    );
}

#[test]
fn the_rest_of_the_chain_follows_the_drawn_setting_as_it_stands() {
    let lab = lab("standard", &["quota", "quota", "limit", "quota", "ok"]);

    clean(&lab.review(&["base", "t1-r1", DRAWS_CHALLENGER]));

    assert_eq!(
        lab.who(),
        [
            CHALLENGER_RUN,
            DEFAULT_RUN,
            "codex",
            "agy claude-sonnet-5-5-medium",
            "claude"
        ]
    );
    let [_, setting, _, ran] = drawn(&lab);
    assert_eq!(setting, CHALLENGER);
    assert_eq!(ran, "claude:sonnet:medium");
}

#[test]
fn what_ran_names_its_effort_though_agy_is_given_none() {
    // agy takes no effort for Flash, whether its name has the level or leaves it out. Both
    // settings are the one under test, so any ticket draws it.
    for setting in [
        "agy:gemini-3.8-flash-high:high",
        "agy:Gemini 3.8 Flash (High):high",
        "agy:gemini-3.8-flash:high",
    ] {
        let lab = lab("standard", &["ok"]);
        lab.models("gemini-3.8-flash-high\tGemini 3.8 Flash (High)\n");
        let flash = |side: &str| format!("{side} = \"{setting}\"");
        lab.configure(
            &trial("standard")
                .replace(&format!("default = \"{DEFAULT}\""), &flash("default"))
                .replace(
                    &format!("challenger = \"{CHALLENGER}\""),
                    &flash("challenger"),
                ),
        );

        clean(&lab.review(&["base", "t1-r1", DRAWS_CHALLENGER]));

        let [_, drew, _, ran] = drawn(&lab);
        assert_eq!((drew, ran), (json!(setting), json!(setting)));
        assert_eq!(lab.last_event()["effort"], Value::Null);
    }
}

#[test]
fn a_fallback_with_its_effort_in_its_models_name_alone_ran_at_that_effort() {
    let lab = lab("standard", &["limit", "ok"]);
    lab.models("gemini-3.8-flash-low\tGemini 3.8 Flash (Low)\n");
    lab.configure(&format!(
        "{}\n[review.chains]\nstandard = [\"agy-gemini:gemini-3.8-flash-low\"]\n",
        trial("standard")
            .replace(CHALLENGER, "codex:gpt-6.2-sol:low")
            .replace(DEFAULT, "codex:gpt-6.2-sol:medium")
    ));

    clean(&lab.review(&["base", "t1-r1", DRAWS_CHALLENGER]));

    assert_eq!(lab.who(), ["codex", "agy gemini-3.8-flash-low"]);
    let [.., ran] = drawn(&lab);
    assert_eq!(ran, "agy:gemini-3.8-flash-low:low");
}

#[test]
fn a_drawn_setting_the_chain_already_has_is_tried_once() {
    let lab = lab("standard", &["quota", "ok"]);

    clean(&lab.review(&["base", "t1-r1", DRAWS_DEFAULT]));

    assert_eq!(lab.who(), [DEFAULT_RUN, "codex"]);
}

#[test]
fn a_drawn_setting_whose_pool_is_held_passes_the_review_on_and_stays_the_one_drawn() {
    // agy's reserve keeps the last fifth of its window for hard reviews.
    let lab = lab_with_room(0.1, "standard", &["ok"]);

    clean(&lab.review(&["base", "t1-r1", DRAWS_CHALLENGER]));

    assert_eq!(lab.who(), ["codex"]);
    let [_, setting, _, ran] = drawn(&lab);
    assert_eq!(setting, CHALLENGER);
    assert_eq!(ran, "codex:gpt-6.2-sol:medium");
}

#[test]
fn a_drawn_setting_whose_pool_is_busy_passes_the_review_on() {
    let lab = lab("standard", &["hold", "ok"]);
    lab.configure(&format!(
        "{}\n[[review.backend]]\ncli = \"agy\"\nmodel = \"gemini-4-neon-medium\"\nconcurrency = 1\n\n[[review.backend]]\ncli = \"codex\"\n",
        trial("standard")
    ));
    let mut holding = lab
        .sandbox
        .gantry_command(&["review", "base", "t1-r1", DRAWS_CHALLENGER]);
    holding.current_dir(lab.sandbox.path("repo"));
    let holding = crate::support::spawn(holding);
    assert!(
        crate::support::world::poll_until(|| lab.runs().len() == 1),
        "the first review started"
    );

    clean(&lab.review(&["base", "t2-r1", DRAWS_CHALLENGER]));

    assert_eq!(lab.who(), [CHALLENGER_RUN, "codex"]);
    let [_, setting, _, ran] = drawn(&lab);
    assert_eq!(setting, CHALLENGER);
    assert!(ran.as_str().unwrap().starts_with("codex:"), "{ran}");
    fs::write(lab.sandbox.path("release"), "").unwrap();
    clean(&crate::support::finish(holding));
}

#[test]
fn round_2_and_its_light_review_stay_with_what_round_1_drew() {
    let lab = lab("standard", &["ok", "ok", "ok"]);
    clean(&lab.review(&["base", "t1-r1", DRAWS_CHALLENGER]));
    // The trial ends meanwhile, and the fix rounds name no issue.
    lab.configure("");

    for label in ["t1-r2", "t1-r2-light"] {
        fix(&lab);
        clean(&lab.review(&["base", label]));

        assert_eq!(
            drawn(&lab),
            [
                json!(TRIAL),
                json!(CHALLENGER),
                json!(0.5),
                json!(CHALLENGER)
            ],
            "{label}"
        );
    }
    assert_eq!(lab.who(), [CHALLENGER_RUN; 3]);
}

#[test]
fn a_round_2_whose_round_1_drew_nothing_draws_nothing() {
    let lab = lab("standard", &["ok", "ok"]);
    lab.configure("");
    clean(&lab.review(&["base", "t1-r1", DRAWS_CHALLENGER]));
    lab.configure(&trial("standard"));
    fix(&lab);

    clean(&lab.review(&["base", "t1-r2", DRAWS_CHALLENGER]));

    undrawn(&lab, DEFAULT_RUN);
}

#[test]
fn an_escalation_draws_nothing_and_leaves_what_round_1_drew() {
    let lab = lab("standard", &["ok", "ok", "ok"]);
    clean(&lab.review(&["base", "t1-r1", DRAWS_CHALLENGER]));
    fix(&lab);
    clean(&lab.review(&["base", "t1-r2", DRAWS_CHALLENGER]));
    fix(&lab);

    clean(&lab.review(&["base", "t1-r3", DRAWS_CHALLENGER, "--escalation"]));

    undrawn(&lab, DEFAULT_RUN);
}

#[test]
fn a_light_review_draws_nothing_of_its_own() {
    let lab = lab("standard", &["ok", "ok", "ok"]);
    lab.configure("");
    clean(&lab.review(&["base", "t1-r1", DRAWS_CHALLENGER]));
    fix(&lab);
    clean(&lab.review(&["base", "t1-r2", DRAWS_CHALLENGER]));
    lab.configure(&trial("standard"));
    fix(&lab);

    clean(&lab.review(&["base", "t1-r2-light", DRAWS_CHALLENGER]));

    undrawn(&lab, DEFAULT_RUN);
}

#[test]
fn a_spec_review_draws_nothing() {
    let lab = lab("hard", &["ok"]);
    picked(&lab, HARD_DRAWS_CHALLENGER, &["outcome=drawn"]);

    clean(&lab.review(&["base", "spec-x-r1", HARD_DRAWS_CHALLENGER]));

    undrawn(&lab, HARD_RUN);
}

#[test]
fn an_eval_draws_nothing() {
    let lab = lab("standard", &["ok"]);

    clean(&lab.review(&["base", "eval-a", DRAWS_CHALLENGER, "--eval"]));

    undrawn(&lab, DEFAULT_RUN);
}

#[test]
fn a_standalone_review_draws_nothing() {
    let lab = lab("standard", &["ok"]);

    clean(&lab.review(&["base", "retro", DRAWS_CHALLENGER, "--standalone"]));

    undrawn(&lab, DEFAULT_RUN);
}

#[test]
fn a_ticket_picked_with_a_clause_draws_no_reviewer() {
    let lab = lab("standard", &["ok"]);
    // GitHub takes an owner and a repo in any case, and so may the pick.
    let clause = ["outcome=clause", "clause=money"];
    picked(&lab, &DRAWS_CHALLENGER.replace("acme", "Acme"), &clause);

    clean(&lab.review(&["base", "t1-r1", DRAWS_CHALLENGER]));

    undrawn(&lab, DEFAULT_RUN);
}

#[test]
fn a_hard_ticket_picked_with_no_clause_draws_its_reviewer() {
    for outcome in ["drawn", "no-trial"] {
        let lab = lab("hard", &["ok"]);
        let outcome = format!("outcome={outcome}");
        picked(&lab, HARD_DRAWS_CHALLENGER, &[&outcome]);

        clean(&lab.review(&["--tier", "hard", "base", "t1-r1", HARD_DRAWS_CHALLENGER]));

        assert_eq!(lab.who(), [CHALLENGER_RUN], "{outcome}");
    }
}

#[test]
fn a_hard_ticket_picked_with_a_clause_draws_no_reviewer() {
    let lab = lab("hard", &["ok"]);
    let clause = ["outcome=clause", "clause=locking"];
    picked(&lab, HARD_DRAWS_CHALLENGER, &clause);

    clean(&lab.review(&["--tier", "hard", "base", "t1-r1", HARD_DRAWS_CHALLENGER]));

    undrawn(&lab, HARD_RUN);
}

#[test]
fn a_hard_ticket_nobody_picked_a_builder_for_draws_no_reviewer() {
    let lab = lab("hard", &["ok"]);
    picked(&lab, "acme/app#22", &["outcome=drawn"]);

    clean(&lab.review(&["--tier", "hard", "base", "t1-r1", HARD_DRAWS_CHALLENGER]));

    undrawn(&lab, HARD_RUN);
}

#[test]
fn every_spelling_of_an_issue_is_one_key() {
    let lab = lab("standard", &["ok"; 4]);

    for (n, spec) in ["#1", "1", "https://github.com/ACME/app/issues/1"]
        .into_iter()
        .enumerate()
    {
        clean(&lab.review(&["base", &format!("s{n}-r1"), spec]));
    }
    // A follow-up's first round reviews that issue, whatever its spec is.
    clean(&lab.review(&["base", "f-r1", "none", "--follow-up", "#1"]));

    assert_eq!(lab.who(), [CHALLENGER_RUN; 4]);
}

#[test]
fn a_follow_ups_round_1_run_again_keeps_what_it_drew() {
    // The same ticket would draw the challenger at 0.5 today.
    for spec_issue in ["", "2"] {
        let lab = lab("standard", &["ok"]);
        let fields = [
            "repo=repo",
            "label=f-r1",
            "round=1",
            "follow_up=1",
            "outcome=error",
            "tier=standard",
            "probability=0.8",
            &format!("spec_issue={spec_issue}"),
            &format!("trial={TRIAL}"),
            &format!("setting={DEFAULT}"),
        ];
        clean(
            &lab.sandbox
                .gantry(&[&["log", "review"][..], &fields].concat()),
        );
        let spec = if spec_issue.is_empty() { "none" } else { "#2" };

        clean(&lab.review(&["base", "f-r1", spec, "--follow-up", "#1"]));

        assert_eq!(
            drawn(&lab),
            [json!(TRIAL), json!(DEFAULT), json!(0.8), json!(DEFAULT)],
            "{spec}"
        );
    }
}

#[test]
fn a_ticket_never_takes_what_a_follow_up_with_its_issue_as_the_spec_drew() {
    let lab = lab("standard", &["ok"; 3]);
    clean(&lab.review(&["base", "f-r1", DRAWS_DEFAULT, "--follow-up", "#1"]));
    fix(&lab);
    // Only round 1 is told of the follow-up.
    clean(&lab.review(&["base", "f-r2", DRAWS_DEFAULT]));
    assert_eq!(lab.last_event()["follow_up"], "1");
    fix(&lab);

    clean(&lab.review(&["base", "t2-r1", DRAWS_DEFAULT]));

    assert_eq!(lab.who(), [CHALLENGER_RUN, CHALLENGER_RUN, DEFAULT_RUN]);
    assert_eq!(lab.last_event()["follow_up"], Value::Null);
}

#[test]
fn a_review_with_no_ticket_issue_draws_nothing_and_says_so() {
    let lab = lab("standard", &["ok"]);
    let spec = lab.sandbox.path("t1.md");
    fs::write(&spec, "# Add a\n").unwrap();

    let out = lab.review(&["base", "t1-r1", &spec.display().to_string()]);

    clean(&out);
    undrawn(&lab, DEFAULT_RUN);
    assert!(
        out.stderr.contains("the review names no ticket issue"),
        "{out:?}"
    );
}

#[test]
fn a_trial_that_cannot_run_costs_no_review() {
    let unlisted = trial("standard").replace("hydrogen-low:low", "argon-low:low");
    let refused = trial("standard").replace("reviewer", "judge");
    let no_pool = format!(
        "[codex]\nenabled = false\n{}",
        trial("standard").replace(CHALLENGER, "codex:gpt-6.2-sol:medium")
    );
    for (config, why) in [
        (unlisted, "agy lists no model \"gemini-4-argon-low\""),
        (refused, "is no role"),
        (no_pool, "no review backend runs codex:gpt-6.2-sol:medium"),
    ] {
        let lab = lab("standard", &["ok"]);
        lab.configure(&config);

        let out = lab.review(&["base", "t1-r1", DRAWS_CHALLENGER]);

        clean(&out);
        undrawn(&lab, DEFAULT_RUN);
        assert!(out.stderr.contains(why), "{why}: {out:?}");
    }
}

#[test]
fn a_gh_that_does_not_name_the_issue_costs_no_review() {
    let lab = lab("standard", &["ok"]);
    lab.sandbox.fake(
        "gh",
        "case \"$*\" in *'--json url'*) echo 'no network' >&2; exit 1;; esac\nprintf '# #1 Add a\\n'",
    );

    let out = lab.review(&["base", "t1-r1", DRAWS_CHALLENGER]);

    clean(&out);
    undrawn(&lab, DEFAULT_RUN);
    assert!(out.stderr.contains("no network"), "{out:?}");
}

#[test]
fn an_eval_runs_the_one_setting_it_names_with_no_fallback() {
    let lab = lab("standard", &["ok"]);
    let setting = "agy-gemini:gemini-4-hydrogen-high:high";

    clean(&lab.review(&["base", "eval-a", "--eval", "--setting", setting]));

    assert_eq!(lab.runs(), ["agy gemini-4-hydrogen-high --effort high"]);

    lab.plan(&["fail", "ok"]);
    let failed = lab.review(&["base", "eval-a", "--eval", "--setting", setting]);
    assert_eq!(failed.code, 3, "{failed:?}");
    assert_eq!(lab.who(), ["agy gemini-4-hydrogen-high"]);
}

#[test]
fn a_setting_is_refused_without_eval_and_when_it_names_nothing_to_run() {
    let lab = lab("standard", &[]);

    let plain = lab.review(&["base", "t1-r1", "--setting", "codex:gpt-6.2-sol:medium"]);
    assert_eq!(plain.code, 2, "{plain:?}");
    assert!(plain.stderr.contains("--eval"), "{plain:?}");

    for (setting, why) in [
        ("nobody:m:low", "names no backend \"nobody\""),
        ("codex:gpt-6.2-sol", "is not \"pool:model:effort\""),
        ("agy-gemini:claude-opus:high", "draws on agy's"),
        ("agy-gemini:gemini-9:high", "agy lists no model"),
    ] {
        let out = lab.review(&["base", "eval-a", "--eval", "--setting", setting]);
        assert_eq!(out.code, 2, "{setting}: {out:?}");
        assert!(out.stderr.contains(why), "{setting}: {out:?}");
    }
    assert!(lab.runs().is_empty(), "{:?}", lab.runs());
}
