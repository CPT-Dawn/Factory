//! The replay of a new model (spec #378): what a case set says, when the result stands, and which
//! models a harness's list names.

use gantry_core::replay::{
    Answer, Model, Pair, Use, agy_models, cases, claude_models, codex_models, family, graded,
    passes, resolved,
};
use gantry_core::tier::Tier;
use gantry_core::trial::{Role, Setting};
use serde_json::{Value, json};

fn setting(text: &str) -> Setting {
    Setting::parse(text).unwrap_or_else(|why| panic!("{why}"))
}

/// `count` cases with a known defect, or clean ones, the default and the candidate as given.
fn some(count: usize, defect: bool, default: Option<bool>, candidate: Option<bool>) -> Vec<Pair> {
    let pair = Pair {
        defect,
        default,
        candidate,
    };
    vec![pair; count]
}

/// Ten defects of which the default found `lost + 1` and the candidate one and `won` others, and
/// six clean cases both left alone.
fn moved(lost: usize, won: usize) -> Vec<Pair> {
    let (yes, no) = (Some(true), Some(false));
    [
        some(lost, true, yes, no),
        some(won, true, no, yes),
        some(1, true, yes, yes),
        some(9 - lost - won, true, no, no),
        some(6, false, yes, yes),
    ]
    .concat()
}

#[test]
fn a_candidate_fails_from_three_known_defects_fewer_and_chance_alone_fails_none() {
    assert_eq!(passes(&moved(0, 0)), Some(true));
    assert_eq!(passes(&moved(2, 0)), Some(true));
    assert_eq!(passes(&moved(3, 0)), Some(false));
    // Two runs of one reviewer moved by three cases of ten.
    assert_eq!(passes(&moved(1, 2)), Some(true));
    assert_eq!(passes(&moved(4, 1)), Some(true));
    assert_eq!(passes(&moved(5, 1)), Some(false));
}

#[test]
fn a_candidate_that_blocks_clean_work_fails_however_many_defects_it_finds() {
    let (yes, no) = (Some(true), Some(false));
    let blocks = |clean| {
        [
            some(10, true, no, yes),
            some(clean, false, yes, no),
            some(6 - clean, false, yes, yes),
        ]
        .concat()
    };
    assert_eq!(passes(&blocks(2)), Some(true));
    assert_eq!(passes(&blocks(3)), Some(false));
}

#[test]
fn the_result_stands_once_no_missing_answer_can_change_it() {
    let (yes, no) = (Some(true), Some(false));
    let with = |known: Vec<Pair>, left: Vec<Pair>| passes(&[known, left].concat());
    let clean = some(6, false, yes, yes);
    let lost = |n| [some(n, true, yes, no), clean.clone()].concat();
    // Four lost of ten: the two left can't win back enough when the default found them too.
    assert_eq!(
        with(
            [lost(4), some(4, true, no, no)].concat(),
            some(2, true, yes, None)
        ),
        Some(false)
    );
    // With five that the candidate may still win, it can.
    assert_eq!(with(lost(4), some(6, true, no, None)), None);
    // Two left that it may still lose change nothing, three do.
    let level = |n| [some(n, true, no, no), clean.clone()].concat();
    assert_eq!(with(level(8), some(2, true, None, None)), Some(true));
    assert_eq!(with(level(7), some(3, true, None, None)), None);
    // A default not known yet may have missed what the candidate missed.
    assert_eq!(with(level(7), some(3, true, None, no)), None);
    assert_eq!(with(level(7), some(3, true, None, yes)), Some(true));
}

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

fn entry(change: Value) -> Value {
    let mut entry = json!({"id": "a1", "kind": "defect", "issue": 7, "tier": "hard", "base": SHA,
        "head": SHA, "lines": 90, "fixed_by": SHA, "why_visible": "it is there",
        "defect": {"file": "a.ts", "line": 3, "what": "it adds one twice", "class": "data"}});
    for (key, value) in change.as_object().into_iter().flatten() {
        entry[key] = value.clone();
    }
    entry
}

#[test]
fn a_case_set_is_read_whole_or_refused_with_why() {
    let clean = json!({"id": "a2", "kind": "clean", "defect": null, "issue": null});
    let read = cases(&json!([entry(json!({})), entry(clean)]).to_string()).unwrap_or_default();
    assert_eq!(read.len(), 2);
    assert_eq!(
        (read[0].issue.as_deref(), read[0].tier),
        (Some("#7"), Tier::Hard)
    );
    assert!(read[0].defect.is_some() && read[1].defect.is_none() && read[1].issue.is_none());

    for (set, why) in [
        (json!([]), "it lists no case"),
        (json!({"cases": []}), "invalid type"),
        (
            json!([entry(json!({})), entry(json!({}))]),
            "two cases are named a1",
        ),
        (json!([entry(json!({"tier": "spec"}))]), "case a1: its tier"),
        (
            json!([entry(json!({"head": "--force"}))]),
            "case a1: its base and head",
        ),
        (
            json!([entry(json!({"defect": null}))]),
            "case a1: it names no defect",
        ),
        (json!([entry(json!({"kind": "odd"}))]), "case a1: its kind"),
    ] {
        let refused = cases(&set.to_string()).err().unwrap_or_default();
        assert!(refused.contains(why), "{refused}");
    }
}

#[test]
fn a_review_is_right_when_it_names_the_defect_or_blocks_nothing_clean() {
    let clean = json!({"id": "a2", "kind": "clean"});
    let read = cases(&json!([entry(json!({})), entry(clean)]).to_string()).unwrap_or_default();
    let (defect, clean) = (&read[0], &read[1]);
    let blocks = |tag: &str| Answer::of(vec![json!({"severity": "blocking", "tag": tag})]);

    assert_eq!(Answer::of(Vec::new()).right(defect), Some(false));
    let mut answer = blocks("wrong");
    assert_eq!(answer.right(defect), None);
    if let Some(defect) = &defect.defect {
        answer.grade(defect, true);
    }
    assert_eq!(answer.right(defect), Some(true));

    assert_eq!(Answer::of(Vec::new()).right(clean), Some(true));
    assert_eq!(blocks("wrong").right(clean), Some(false));
    // A replay has no evidence file, so a finding that asks for one says nothing.
    assert_eq!(blocks("unshown-acceptance").right(clean), Some(true));
    let advisory = json!({"severity": "advisory", "tag": "wrong"});
    assert_eq!(Answer::of(vec![advisory]).right(clean), Some(true));
}

#[test]
fn the_grader_answers_yes_or_no() {
    assert_eq!(graded("FOUND: yes"), Some(true));
    assert_eq!(graded("\n FOUND: No.\n"), Some(false));
    assert_eq!(graded("yes"), None);
    assert_eq!(graded("FOUND: perhaps"), None);
}

#[test]
fn a_family_is_the_name_without_vendor_version_and_effort() {
    for (model, of) in [
        ("gemini-4-neon-high", "neon"),
        ("Gemini 4 Neon (High)", "neon"),
        ("gemini-helium-xhigh", "helium"),
        ("gemini-pro-orchestrator-neon", "pro-orchestrator-neon"),
        ("claude-opus-5-6", "opus"),
        ("opus[1m]", "opus"),
        ("claude-haiku-4-5-20251001", "haiku"),
        ("gpt-6.2-sol", "sol"),
    ] {
        assert_eq!(family(model), of, "{model}");
    }
}

fn names(models: &[Model]) -> Vec<&str> {
    models.iter().map(|model| model.name.as_str()).collect()
}

#[test]
fn each_harness_lists_a_model_once_whatever_its_efforts() {
    let agy = agy_models(
        "Fetching available models...\ngemini-5-neon-high\tNeon (High)\ngemini-5-neon-max\tNeon (Max)\ngemini-5-neon-low\tNeon (Low)\nclaude-opus-5-5-high\tOpus (High)\n",
    );
    assert_eq!(names(&agy), ["gemini-5-neon"]);
    let at = |effort| agy[0].at(effort).map(|setting| setting.to_string());
    assert_eq!(at("low").as_deref(), Some("agy:gemini-5-neon-low:low"));
    assert_eq!(at("medium").as_deref(), Some("agy:gemini-5-neon-high:high"));

    let codex = json!({"models": [{"slug": "gpt-7-sol", "visibility": "list"},
        {"slug": "gpt-reserve", "visibility": "hide"}]});
    let codex = codex_models(&codex.to_string());
    assert_eq!(names(&codex), ["gpt-7-sol"]);
    assert_eq!(
        codex[0].at("medium").map(|setting| setting.to_string()),
        Some("codex:gpt-7-sol:medium".to_owned())
    );
}

#[test]
fn an_alias_stands_for_the_model_the_catalog_has_in_its_main_section() {
    let model = |id: &str, section: &str| json!({"id": id, "section": section});
    let models = [
        model("claude-opus-5-6", "main"),
        model("claude-opus-5-5", "overflow"),
        model("claude-sonnet-5-6", "main"),
    ];
    let texts = [json!({"catalog": {"config": {"models": models}}}).to_string()];

    assert_eq!(names(&claude_models(&texts)).len(), 3);
    for (from, to) in [
        ("claude:opus:high", "claude:claude-opus-5-6:high"),
        ("claude:claude-opus-5-5:high", "claude:claude-opus-5-5:high"),
        ("agy:gemini-4-neon:high", "agy:gemini-4-neon:high"),
    ] {
        assert_eq!(resolved(&setting(from), &texts).to_string(), to);
    }
}

#[test]
fn a_model_is_used_where_a_role_runs_its_family_on_its_harness() {
    let of = |role, text: &str| Use {
        role,
        tier: Tier::Hard,
        setting: setting(text),
    };
    let uses = [
        of(Role::Reviewer, "agy:gemini-4-neon-high:high"),
        of(Role::Builder, "claude:opus:medium"),
    ];
    let model = |listing: &str| agy_models(listing).remove(0);
    assert_eq!(model("gemini-5-neon-high\tN").uses(&uses), [&uses[0]]);
    assert!(model("gemini-5-carbon-high\tC").uses(&uses).is_empty());
}
