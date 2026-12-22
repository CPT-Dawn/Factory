//! The JavaScript the bun tool's report leaned on, as its numbers and its sorting show it, and
//! the learned need. Every expected value is what bun printed for the same input.

use std::cmp::Ordering;

use factory_core::stats::report::{
    CiRun, Commit, Event, M, Report, Store, Window, locale_compare, number_string, review_refused,
    round, to_fixed1,
};
use serde_json::{Value, json};

#[test]
fn a_tenth_is_rounded_as_to_fixed_rounds_it_a_tie_going_up() {
    for (x, want) in [
        (0.25, "0.3"),
        (0.35, "0.3"),
        (1.25, "1.3"),
        (2.5, "2.5"),
        (0.75, "0.8"),
        (3.75, "3.8"),
        (0.05, "0.1"),
        (0.15, "0.1"),
        (1.45, "1.4"),
        (10.25, "10.3"),
        (0.125, "0.1"),
    ] {
        assert_eq!(to_fixed1(x), want, "{x}");
    }
}

#[test]
fn a_number_is_written_as_string_writes_it() {
    for (x, want) in [
        (1e21, "1e+21"),
        (1.5e-7, "1.5e-7"),
        (0.000001, "0.000001"),
        (1e-7, "1e-7"),
        (123.456, "123.456"),
        (1.0 / 3.0, "0.3333333333333333"),
        (9007199254740992.0, "9007199254740992"),
        (1e20, "100000000000000000000"),
        (5e-324, "5e-324"),
        (0.1 + 0.2, "0.30000000000000004"),
    ] {
        assert_eq!(number_string(x), want, "{x}");
    }
}

#[test]
fn a_half_rounds_up_as_math_round_does() {
    let got: Vec<f64> = [
        2.5,
        -2.5,
        0.5,
        -0.5,
        1.4999999999999998,
        0.49999999999999994,
    ]
    .into_iter()
    .map(round)
    .collect();
    assert_eq!(got, [3.0, -2.0, 1.0, 0.0, 1.0, 0.0]);
}

#[test]
fn names_sort_as_bun_sorts_them_with_locale_compare() {
    let mut names = vec![
        "a",
        "B",
        "b",
        "A",
        "?",
        "-",
        "_",
        "1",
        "a-b",
        "ab",
        "a_b",
        "a.b",
        "a b",
        "implementer",
        "Explore",
        "general-purpose",
        "claude-opus-4-5",
        "claude-opus-4-5-20251101",
        "gpt-5.2-codex",
        "gpt-5.2",
        "gpt-52",
        "hard\0codex",
        "hard\0agy-gemini",
        "hard",
        "harda",
        "agy-gemini",
        "agy",
        "x,y",
        "x;y",
        "x:y",
        "x!y",
        "x'y",
        "x\"y",
        "x(y",
        "x[y",
        "x{y",
        "x@y",
        "x*y",
        "x/y",
        "x\\y",
        "x&y",
        "x#y",
        "x%y",
        "x`y",
        "x^y",
        "x+y",
        "x<y",
        "x=y",
        "x|y",
        "x~y",
        "x$y",
        "xy",
        "z",
        "Z",
        "10",
        "9",
    ];
    names.sort_by(|a, b| locale_compare(a, b));
    assert_eq!(
        names,
        [
            "_",
            "-",
            "?",
            "1",
            "10",
            "9",
            "a",
            "A",
            "a b",
            "a_b",
            "a-b",
            "a.b",
            "ab",
            "agy",
            "agy-gemini",
            "b",
            "B",
            "claude-opus-4-5",
            "claude-opus-4-5-20251101",
            "Explore",
            "general-purpose",
            "gpt-5.2",
            "gpt-5.2-codex",
            "gpt-52",
            "hard",
            "harda",
            "hard\0agy-gemini",
            "hard\0codex",
            "implementer",
            "x,y",
            "x;y",
            "x:y",
            "x!y",
            "x'y",
            "x\"y",
            "x(y",
            "x[y",
            "x{y",
            "x@y",
            "x*y",
            "x/y",
            "x\\y",
            "x&y",
            "x#y",
            "x%y",
            "x`y",
            "x^y",
            "x+y",
            "x<y",
            "x=y",
            "x|y",
            "x~y",
            "x$y",
            "xy",
            "z",
            "Z",
        ]
    );
    assert_eq!(locale_compare("x\0y", "xy"), Ordering::Equal);
}

#[test]
fn accented_names_sort_beside_their_letter_as_bun_sorts_them() {
    let mut names = vec![
        "équipe", "zebra", "equipe", "Équipe", "eqUipe", "ñandu", "nandu", "nz", "oz", "öz", "Øre",
        "ore", "orf", "ç", "c", "d", "ü", "u", "v", "àb", "ab", "ac", "ÿ", "y", "ž", "z", "ł", "l",
        "m",
    ];
    names.sort_by(|a, b| locale_compare(a, b));
    assert_eq!(
        names,
        [
            "ab", "àb", "ac", "c", "ç", "d", "equipe", "eqUipe", "équipe", "Équipe", "l", "ł", "m",
            "nandu", "ñandu", "nz", "ore", "Øre", "orf", "oz", "öz", "u", "ü", "v", "y", "ÿ", "z",
            "ž", "zebra",
        ]
    );
}

#[test]
fn a_combining_accent_sorts_as_an_accent_on_its_letter() {
    let mut names = vec!["e\u{301}quipe", "er", "eq", "equipe", "ez"];
    names.sort_by(|a, b| locale_compare(a, b));
    assert_eq!(names, ["eq", "equipe", "e\u{301}quipe", "er", "ez"]);
}

fn review(data: Value) -> Event {
    Event {
        ts: 0,
        kind: "review".into(),
        repo: Some("Shop".into()),
        data,
    }
}

#[test]
fn a_fix_round_with_nothing_committed_is_a_refusal_however_long_git_took() {
    let event = review(json!({
        "label": "t12-r2", "round": 2, "outcome": "error", "duration_s": 5,
        "reason": "no committed changes since the previous review's head 1b97f373 (commit the fix first)",
    }));

    assert!(review_refused(&event));
}

#[test]
fn a_base_that_names_no_commit_is_a_refusal() {
    let event = review(json!({
        "label": "t12-r1", "round": 1, "outcome": "error", "duration_s": 6,
        "reason": "unknown ref: f3400054; name a branch, tag or commit",
    }));

    assert!(review_refused(&event));
}

#[test]
fn an_error_within_a_second_that_no_backend_touched_is_still_a_refusal() {
    let event = review(json!({"label": "t12", "outcome": "error", "duration_s": 0}));

    assert!(review_refused(&event));
}

#[test]
fn a_review_a_backend_ran_and_failed_is_no_refusal_whatever_its_reason() {
    let timed_out = review(json!({
        "label": "t12-r1", "outcome": "error", "duration_s": 300, "pool": "agy-gemini",
        "reason": "agy timed out",
    }));
    let said = review(json!({
        "label": "t12-r1", "outcome": "error", "duration_s": 3, "backend": "codex",
        "reason": "no committed changes since abc (commit first)",
    }));
    let slow = review(json!({"label": "t12-r1", "outcome": "error", "duration_s": 40}));
    let ran = review(json!({"label": "t12-r1", "outcome": "ok", "duration_s": 0}));

    for event in [timed_out, said, slow, ran] {
        assert!(!review_refused(&event), "{event:?}");
    }
}

const DAY: i64 = 86400;
/// A three-day window, starting 30 days into 1970, read the moment it ends.
const FROM: i64 = 30 * DAY;
const TO: i64 = FROM + 3 * DAY;

fn window() -> Window {
    Window {
        from: FROM,
        to: TO,
        repo: None,
    }
}

fn measured(store: &Store, key: &str) -> M {
    let report = Report {
        store,
        now_ms: TO * 1000,
    };
    report
        .measure(&window())
        .into_iter()
        .find(|(k, _)| k == key)
        .map(|(_, m)| m)
        .unwrap_or_else(|| panic!("no {key} in the report"))
}

fn run(branch: &str, conclusion: &str, ts: i64) -> CiRun {
    CiRun {
        repo: "Shop".into(),
        branch: Some(branch.into()),
        conclusion: Some(conclusion.into()),
        ts,
    }
}

#[test]
fn a_review_the_model_refused_counts_as_one_that_failed_to_run() {
    let at = |ts: i64, data: Value| Event { ts, ..review(data) };
    let store = Store {
        events: vec![
            at(FROM + 10, json!({"outcome": "ok", "round": 1})),
            at(
                FROM + 20,
                json!({"outcome": "refused", "round": 1, "pool": "claude", "duration_s": 1}),
            ),
        ],
        ..Store::default()
    };
    let failed = measured(&store, "reviewErr");
    assert_eq!((failed.v, failed.n), (Some(0.5), 2.0));
    let turned_away = measured(&store, "reviewRefused");
    assert_eq!((turned_away.v, turned_away.n), (Some(0.0), 2.0));
}

#[test]
fn dependabot_branches_are_measured_apart_from_the_factorys_pushes() {
    let store = Store {
        ci_runs: vec![
            run("feat/cart", "success", FROM + 10),
            run("fix/tax", "failure", FROM + 20),
            run("fix/tax", "success", FROM + 30),
            run("dependabot/cargo/jiff-1.1.0", "failure", FROM + 40),
            run("dependabot/cargo/serde-2.0.0", "failure", FROM + 50),
            run("dependabot/github_actions/checkout-5", "success", FROM + 60),
        ],
        ..Store::default()
    };
    let first = measured(&store, "ciFirstFail");
    assert_eq!((first.v, first.n), (Some(0.5), 2.0));
    let pass = measured(&store, "ciPass");
    assert_eq!((pass.v, pass.n), (Some(2.0 / 3.0), 3.0));
    let bots = measured(&store, "ciBotFirstFail");
    assert_eq!((bots.v, bots.n), (Some(2.0 / 3.0), 3.0));
}

fn commit(kind: &str, ts: i64, file: &str) -> Commit {
    Commit {
        repo: "Shop".into(),
        ts,
        kind: Some(kind.into()),
        files: vec![file.into()],
    }
}

#[test]
fn rework_reads_the_feats_of_the_week_before_whose_week_has_passed() {
    let store = Store {
        commits: vec![
            // A week before the window: one reworked, one left alone.
            commit("feat", FROM - 7 * DAY + 10, "cart.rs"),
            commit("fix", FROM - 5 * DAY, "cart.rs"),
            commit("feat", FROM - 6 * DAY, "tax.rs"),
            // In the window itself: too young to say, so not counted.
            commit("feat", FROM + DAY, "cart.rs"),
        ],
        ..Store::default()
    };
    let rework = measured(&store, "rework");
    assert_eq!((rework.v, rework.n), (Some(0.5), 2.0));
}

#[test]
fn reverts_count_only_the_windows_own_commits() {
    let store = Store {
        commits: vec![
            commit("revert", FROM - 6 * DAY, "cart.rs"),
            commit("revert", FROM + DAY, "cart.rs"),
        ],
        ..Store::default()
    };
    assert_eq!(measured(&store, "reverts").v, Some(1.0));
}

fn clean_review(ts: i64, branch: &str) -> Event {
    Event {
        ts,
        kind: "review".into(),
        repo: Some("Shop".into()),
        data: json!({
            "outcome": "ok", "verdict": "clean", "round": 1, "tier": "standard",
            "pool": "agy-gemini", "model": "gemini", "effort": "medium",
            "branch": branch, "files": "cart.rs", "label": "t1-r1",
        }),
    }
}

#[test]
fn a_tiers_fixed_within_7_days_comes_from_its_reviews_a_week_earlier() {
    let store = Store {
        events: vec![
            clean_review(FROM - 6 * DAY, "t1"),
            clean_review(FROM + DAY, "t2"),
        ],
        commits: vec![commit("fix", FROM - 4 * DAY, "cart.rs")],
        ..Store::default()
    };
    let report = Report {
        store: &store,
        now_ms: TO * 1000,
    };
    let (_, tiers) = report.by_reviewer(&window());
    let standard = tiers.iter().find(|r| r.tier == "standard").unwrap();
    assert_eq!(standard.reviews, 1);
    assert_eq!(
        (standard.fix_within_7d.v, standard.fix_within_7d.n),
        (Some(1.0), 1.0)
    );
}

fn friction(ts: i64, what: &str) -> Event {
    Event {
        ts,
        kind: "friction".into(),
        repo: Some("Shop".into()),
        data: json!({"type": "friction", "slug": "cart", "what": what}),
    }
}

#[test]
fn the_scorecard_lists_friction_agents_reported_newest_first() {
    let store = Store {
        events: vec![
            friction(FROM + 10, "docs/setup.md names a script that is gone"),
            friction(FROM + 20, "gh | jq pipe failed with no error"),
            friction(FROM - DAY, "before the window"),
        ],
        ..Store::default()
    };
    let report = Report {
        store: &store,
        now_ms: TO * 1000,
    };
    let text = report.render(&window(), &|_| "day".into());
    let section = text
        .split("## Friction agents reported")
        .nth(1)
        .expect("a friction section");
    let gone = section.find("names a script that is gone").unwrap();
    let pipe = section.find(r"gh \| jq pipe failed").unwrap();
    assert!(pipe < gone, "newest first: {section}");
    assert!(section.starts_with("\n\n2 reports"), "{section}");
    assert!(!section.contains("before the window"));
}

#[test]
fn a_window_with_no_friction_has_no_friction_section() {
    let store = Store::default();
    let report = Report {
        store: &store,
        now_ms: TO * 1000,
    };
    assert!(
        !report
            .render(&window(), &|_| "day".into())
            .contains("Friction")
    );
}

#[test]
fn the_scorecard_counts_the_stand_ins_afk_logged_in_its_window() {
    let standin = |ts: i64| Event {
        ts,
        kind: "standin".into(),
        repo: Some("Shop".into()),
        data: json!({"type": "standin", "slug": "cart", "kind": "answer"}),
    };
    let store = Store {
        sessions: vec![factory_core::stats::report::Session {
            id: "night".into(),
            kind: "attended".into(),
            repo: Some("Shop".into()),
            started: Some(FROM + 5),
            ..Default::default()
        }],
        events: vec![standin(FROM + 10), standin(FROM + 20), standin(FROM - DAY)],
        ..Store::default()
    };
    let report = Report {
        store: &store,
        now_ms: TO * 1000,
    };
    let standins = &report.json(&window())["now"]["standins"];
    assert_eq!(standins["v"], json!(2), "{standins}");
}
