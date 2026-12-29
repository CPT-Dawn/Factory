//! The JavaScript the bun tool's report leaned on, as its numbers and its sorting show it, and
//! the learned need. Every expected value is what bun printed for the same input.

use std::cmp::Ordering;

use factory_core::stats::git::{HarnessCommit, harness_tags};
use factory_core::stats::report::{
    CiRun, Commit, Event, M, Report, Session, Store, Window, locale_compare, number_string,
    review_refused, round, to_fixed1,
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
fn a_changed_screen_nobody_looked_at_is_a_refusal() {
    for reason in [
        "no screenshot of a changed screen: apps/driver/app/trip.tsx",
        "no screenshot at out/trip.png",
    ] {
        let event = review(json!({
            "label": "t12-r1", "round": 1, "outcome": "error", "duration_s": 6, "reason": reason,
        }));

        assert!(review_refused(&event), "{reason}");
    }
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

#[cfg(test)]
fn session(id: &str, parent: Option<&str>, model: &str, usage: Option<Value>) -> Session {
    Session {
        id: id.into(),
        parent: parent.map(str::to_owned),
        kind: if parent.is_some() {
            "subagent"
        } else {
            "attended"
        }
        .into(),
        repo: Some("Shop".into()),
        model: Some(model.into()),
        started: Some(FROM + 5),
        requests: Some(1.0),
        usage: usage.map(|u| u.to_string()),
        ..Default::default()
    }
}

#[cfg(test)]
fn output_of(model: &str, output: i64) -> Value {
    json!([{"model": model, "long": false, "input": 0, "cache_read": 0,
            "cache_write_5m": 0, "cache_write_1h": 0, "output": output}])
}

#[cfg(test)]
fn scorecard(store: &Store) -> String {
    Report {
        store,
        now_ms: TO * 1000,
    }
    .render(&window(), &|_| "day".into())
}

#[test]
fn a_session_costs_what_it_and_its_subagents_spent_at_list_price() {
    // A row the store held before it split usage: a million tokens of each sort, Opus 5.5's.
    let before = Session {
        input: 1e6,
        cache_read: 1e6,
        cache_write: 1e6,
        output: 1e6,
        ..session("old", None, "claude-opus-5-5", None)
    };
    let store = Store {
        sessions: vec![
            session(
                "a",
                None,
                "claude-opus-5-6",
                Some(output_of("claude-opus-5-6", 100_000)),
            ),
            session(
                "a/1",
                Some("a"),
                "claude-sonnet-5-6",
                Some(output_of("claude-sonnet-5-6", 50_000)),
            ),
            before,
        ],
        ..Store::default()
    };
    // The median of 2.00 + 0.50 and 4 + 0.20 + 5 + 20.
    assert_eq!(measured(&store, "cost:attended").v, Some(15.85));
    assert!(
        scorecard(&store)
            .contains("| Cost per attended session, list price (median) | $15.85 *low n* | – |")
    );
}

#[test]
fn a_models_cost_per_ticket_is_the_dollars_of_the_sessions_that_reviewed_it() {
    let mut builder = session(
        "a",
        None,
        "claude-opus-5-6",
        Some(output_of("claude-opus-5-6", 100_000)),
    );
    builder.reviews = Some(r#"["/r/t1-r1.md"]"#.into());
    let mut review = clean_review(FROM + 10, "t1");
    review.data["report"] = json!("/r/t1-r1.md");
    let store = Store {
        sessions: vec![builder],
        events: vec![review],
        ..Store::default()
    };
    let report = Report {
        store: &store,
        now_ms: TO * 1000,
    };
    let (rows, _) = report.by_model(&window());
    assert_eq!(
        (rows[0].cost_per_ticket.v, rows[0].cost_per_ticket.n),
        (Some(2.0), 1.0)
    );
    assert!(
        scorecard(&store).contains("| 1 | 0k | $2.00 |"),
        "{}",
        scorecard(&store)
    );
}

#[test]
fn the_scorecard_names_once_each_model_priced_as_another() {
    let old = |id| {
        session(
            id,
            None,
            "claude-haiku-4-5",
            Some(output_of("claude-haiku-4-5", 1)),
        )
    };
    let store = Store {
        sessions: vec![
            old("a"),
            old("b"),
            session(
                "c",
                None,
                "claude-opus-5-6",
                Some(output_of("claude-opus-5-6", 1)),
            ),
        ],
        ..Store::default()
    };
    let text = scorecard(&store);
    assert!(
        text.contains("read 2026-12-22 (https://platform.claude.com/docs/en/about-claude/pricing.md). Not in the price table: claude-haiku-4-5 as Haiku 5.5.\n"),
        "{text}"
    );
    assert_eq!(text.matches("as Haiku 5.5").count(), 1);
}

#[test]
fn the_scorecard_names_the_newest_harness_tag_made_by_its_windows_end() {
    let store = Store {
        harness_tags: harness_tags(&format!(
            "{}\tharness-v0.9\n{}\tharness-v1.0\n{}\tharness-v1.1\n",
            FROM - DAY,
            FROM + DAY,
            TO + DAY
        )),
        ..Store::default()
    };
    assert!(scorecard(&store).contains("\n\nHarness: harness-v1.0.\n\n"));
    assert!(
        scorecard(&Store::default()).contains("Harness: from before the first `harness-v*` tag.")
    );
}

#[test]
fn a_light_review_and_a_spec_review_add_no_ticket() {
    let mut builder = session(
        "a",
        None,
        "claude-opus-5-6",
        Some(output_of("claude-opus-5-6", 100_000)),
    );
    builder.reviews =
        Some(r#"["/r/t1-r2.md","/r/t1-r2-light.md","/r/spec-x-r1.md","/r/spec.md"]"#.into());
    let reviewed = |label: &str| {
        let mut review = clean_review(FROM + 10, "t1");
        review.data["label"] = json!(label);
        review.data["report"] = json!(format!("/r/{label}.md"));
        review
    };
    let store = Store {
        sessions: vec![builder],
        events: ["t1-r2", "t1-r2-light", "spec-x-r1", "spec"]
            .map(reviewed)
            .into(),
        ..Store::default()
    };
    let report = Report {
        store: &store,
        now_ms: TO * 1000,
    };
    let (rows, _) = report.by_model(&window());
    assert_eq!(rows[0].tickets, 1);
    assert_eq!(rows[0].cost_per_ticket.n, 1.0);
}

#[test]
fn a_review_with_no_harness_of_its_own_counts_for_the_one_it_ran_on() {
    let mut at = clean_review(FROM + 10, "t1");
    at.data["round"] = json!(1);
    let store = Store {
        events: vec![at],
        harness: vec![HarnessCommit {
            sha: "abc1234".into(),
            ts: FROM - DAY,
            subject: "feat: a harness".into(),
        }],
        ..Store::default()
    };
    let text = scorecard(&store);
    assert!(
        text.contains("| abc1234 | feat: a harness | 0 | – | – | 100% (1) |"),
        "{text}"
    );
}

#[test]
fn phone_time_not_ready_carries_into_the_window_while_the_phone_stayed_plugged_in() {
    let phone = |ts: i64, from: &str, to: &str| Event {
        ts,
        kind: "lab-readiness".into(),
        repo: None,
        data: json!({"phone": "p1", "from": from, "to": to}),
    };
    let asleep = || phone(FROM - DAY, "ready", "asleep");
    let hours = DAY as f64 / 3600.0;
    for (name, events, want) in [
        (
            "woken in the window",
            vec![asleep(), phone(FROM + 3600, "asleep", "ready")],
            (1.0, 1.0),
        ),
        (
            "locked, then woken",
            vec![
                asleep(),
                phone(FROM + 3600, "asleep", "locked"),
                phone(FROM + 7200, "locked", "ready"),
            ],
            (2.0, 1.0),
        ),
        (
            "woken after the window",
            vec![asleep(), phone(TO + 10, "asleep", "ready")],
            (3.0 * hours, 1.0),
        ),
        // An unplug logs nothing: the next the ledger hears of the phone, it is new.
        (
            "unplugged in between",
            vec![asleep(), phone(FROM + 3600, "none", "ready")],
            (0.0, 0.0),
        ),
        ("never heard of again", vec![asleep()], (0.0, 0.0)),
        (
            "ready since before the window",
            vec![
                phone(FROM - DAY, "asleep", "ready"),
                phone(FROM + 3600, "ready", "ready"),
            ],
            (0.0, 0.0),
        ),
    ] {
        let store = Store {
            events,
            ..Store::default()
        };
        let got = measured(&store, "labNotReady");
        // No stretch at all has no hours.
        let hours = (want.1 > 0.0).then_some(want.0);
        assert_eq!((got.v, got.n), (hours, want.1), "{name}");
    }
}

#[test]
fn an_escalation_from_fable_names_its_family() {
    let store = Store {
        events: vec![Event {
            ts: FROM + 10,
            kind: "escalation".into(),
            repo: Some("Shop".into()),
            data: json!({"from": "claude-fable-5-2", "to": "opus-high", "ticket": "t1"}),
        }],
        ..Store::default()
    };
    let report = Report {
        store: &store,
        now_ms: TO * 1000,
    };
    let (_, escalations) = report.by_model(&window());
    assert_eq!(escalations[0].from, "fable-high");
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
        sessions: vec![Session {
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
