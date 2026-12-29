//! The metrics store's row per ticket and role, which the trials' verdicts read: what
//! `gantry stats collect` makes of the draws, the reviews, the builders' sessions, the pull requests
//! and the CI runs of made-up tickets.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gantry_core::timestamp::Timestamp;
use rusqlite::Connection;
use serde_json::{Value, json};

use crate::stats::fake_github;
use crate::support::Sandbox;

const HOUR: i64 = 3600;
const SONNET: &str = "claude:sonnet:high";
const TRIAL: &str = "claude:opus:medium vs claude:sonnet:high";

/// The repo App in `~/Kode` with a GitHub to it, whose tickets are worked on from `start` on.
struct App {
    sandbox: Sandbox,
    /// Ten hours ago, in unix seconds.
    start: i64,
}

fn unix_now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    i64::try_from(since.as_secs()).unwrap()
}

fn iso(at: i64) -> String {
    Timestamp::from_unix_millis(at * 1000).to_string()
}

fn system_time(at: i64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(at.unsigned_abs())
}

fn write_at(path: &Path, text: &str, at: i64) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(system_time(at)).unwrap();
}

impl App {
    fn new() -> App {
        let sandbox = Sandbox::new();
        let skew = sandbox.path("skew");
        let sandbox = sandbox.env("GANTRY_CLOCK_SKEW_FILE", &skew);
        sandbox.kode_repo("App", "https://example.invalid/acme/App.git");
        fake_github(&sandbox);
        fs::create_dir_all(sandbox.path("github/Kode-App")).unwrap();
        App {
            sandbox,
            start: unix_now() - 10 * HOUR,
        }
    }

    /// Has the binary's clock say `after` seconds from the start.
    fn clock(&self, after: i64) {
        let ahead = self.start + after - unix_now();
        fs::write(self.sandbox.path("skew"), ahead.to_string()).unwrap();
    }

    /// Logs an event of `lead`'s, `after` seconds from the start.
    fn event(&self, kind: &str, lead: &str, after: i64, fields: Value) {
        self.clock(after);
        let mut args = vec!["log".to_owned(), kind.to_owned(), "repo=App".to_owned()];
        args.push(format!("session={lead}"));
        for (key, value) in fields.as_object().unwrap() {
            let value = value
                .as_str()
                .map_or_else(|| value.to_string(), str::to_owned);
            args.push(format!("{key}={value}"));
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = self.sandbox.gantry(&args);
        assert_eq!(out.code, 0, "{out:?}");
    }

    /// Ticket acme/App#`number` draws Sonnet high for its builder.
    fn drew(&self, number: u32, lead: &str) {
        self.event(
            "trial-draw",
            lead,
            0,
            json!({"ticket": format!("acme/App#{number}"), "role": "builder", "tier": "standard",
                   "outcome": "drawn", "trial": TRIAL, "setting": SONNET, "probability": 0.25}),
        );
    }

    /// A clean review of ten minutes, its fields those of `more` where they differ.
    fn reviewed(&self, label: &str, lead: &str, after: i64, more: Value) {
        let mut fields = json!({
            "label": label, "branch": label.rsplit_once("-r").unwrap().0, "outcome": "ok",
            "tier": "standard", "reviewer": "agy", "model": "gemini-4-neon-medium",
            "effort": "medium", "duration_s": 600, "blocking": 0,
        });
        let all = fields.as_object_mut().unwrap();
        all.extend(more.as_object().unwrap().clone());
        self.event("review", lead, after, fields);
    }

    /// agy's record of the review `label`, which started `after` seconds from the start.
    fn agy_record(&self, label: &str, after: i64, [input, cached, output]: [i64; 3]) {
        let usage =
            json!({"input_tokens": input, "cache_read_tokens": cached, "output_tokens": output});
        let record = json!({"status": "SUCCESS", "response": "", "num_turns": 1, "usage": usage});
        let dir = self.sandbox.path("state/gantry/reviews/App");
        let at = self.start + after;
        write_at(&dir.join(format!("{label}.prompt")), "", at);
        write_at(
            &dir.join(format!("{label}.agy.json")),
            &record.to_string(),
            at + 600,
        );
    }

    /// A subagent of `lead` that worked from `from` to `to`, its brief `brief`, on 7 fresh, 100
    /// cached and 5 output tokens, with `seen` in a tool's result.
    fn builder(&self, lead: &str, agent: &str, [from, to]: [i64; 2], brief: &str, seen: &str) {
        let at = |after| iso(self.start + after);
        let usage = json!({"input_tokens": 7, "cache_read_input_tokens": 100, "output_tokens": 5});
        let lines = [
            json!({"type": "user", "isSidechain": true, "timestamp": at(from), "cwd": "/x/App",
                   "message": {"role": "user", "content": brief}}),
            json!({"type": "assistant", "timestamp": at(from + 1), "requestId": "r1", "effort": "high",
                   "message": {"model": "claude-sonnet-5-6", "usage": usage, "content": []}}),
            json!({"type": "user", "timestamp": at(to), "message": {"role": "user", "content":
                   [{"type": "tool_result", "tool_use_id": "b1", "content": seen}]}}),
        ];
        let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
        let log = format!("home/.claude/projects/-x-App/{lead}/subagents/agent-{agent}.jsonl");
        write_at(&self.sandbox.path(log), &text, self.start + to);
    }

    /// GitHub's pull requests, each its branch, its state and when it was merged.
    fn pulls(&self, pulls: &[(&str, &str, Option<i64>)]) {
        let page: Vec<Value> = (1..)
            .zip(pulls)
            .map(|(number, (branch, state, merged))| {
                let merged = merged.map(|after| iso(self.start + after));
                json!({"number": number, "state": state, "head": {"ref": branch},
                       "created_at": iso(self.start), "merged_at": merged, "closed_at": merged})
            })
            .collect();
        let file = self.sandbox.path("github/Kode-App/pulls-1.json");
        fs::write(file, json!(page).to_string()).unwrap();
    }

    /// The rows after a pass, by ticket and role.
    fn rows(&self) -> BTreeMap<(String, String), Value> {
        self.clock(10 * HOUR);
        let out = self.sandbox.gantry(&["stats", "collect"]);
        assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{out:?}");
        let db = Connection::open(self.sandbox.path("state/gantry/metrics.db")).unwrap();
        let mut stmt = db
            .prepare(
                "SELECT ticket, role, json_object('repo', repo, 'labels', json(labels), 'tier', tier,
                     'trial', trial, 'drawn', drawn, 'probability', probability, 'ran', json(ran),
                     'usage', json(usage), 'minutes', minutes, 'blocking', blocking, 'fixed', fixed,
                     'disputed', disputed, 'rounds', rounds, 'escalated', escalated,
                     'ci_failures', ci_failures, 'builders', builders, 'state', state,
                     'started', started, 'ended', ended, 'landed', landed) FROM tickets",
            )
            .unwrap();
        let rows = stmt.query_map([], |r| {
            let row: String = r.get(2)?;
            Ok(((r.get(0)?, r.get(1)?), serde_json::from_str(&row).unwrap()))
        });
        rows.unwrap().map(Result::unwrap).collect()
    }
}

fn brief(number: u32) -> String {
    format!("Ticket: #{number}\nTrial key: acme/App#{number}\nSpec: #1")
}

fn row<'a>(rows: &'a BTreeMap<(String, String), Value>, ticket: &str, role: &str) -> &'a Value {
    rows.get(&(ticket.to_owned(), role.to_owned()))
        .unwrap_or_else(|| panic!("no {role} row of {ticket} in {rows:#?}"))
}

fn assert_fields(row: &Value, want: &Value) {
    for (key, value) in want.as_object().unwrap() {
        assert_eq!(&row[key], value, "{key} in {row:#}");
    }
}

/// A ticket built by one session, reviewed twice and landed.
fn landed_ticket(app: &App) {
    app.drew(12, "lead-a");
    // No review path in the session: its brief alone names the ticket.
    app.builder("lead-a", "b", [60, 60 + 2 * HOUR], &brief(12), "");
    let issue = "https://github.com/acme/App/issues/12";
    app.agy_record("t12-r1", HOUR, [30, 200, 9]);
    app.agy_record("t12-r2", HOUR + 700, [10, 50, 1]);
    let drawn = json!({"spec_issue": issue, "blocking": 3, "tokens": 239,
        "trial": "agy:a:medium vs agy:b:medium", "setting": "agy:b:medium", "probability": 0.5,
        "ran": "agy:gemini-4-neon-medium:medium"});
    app.reviewed("t12-r1", "lead-a", HOUR + 600, drawn);
    // Round 2 names no issue.
    let fixed = json!({"blocking": 1, "fixed": 2, "disputed": "f3", "tokens": 61});
    app.reviewed("t12-r2", "lead-a", HOUR + 1300, fixed);
    app.event(
        "escalation",
        "lead-a",
        HOUR + 1400,
        json!({"prefix": "t12"}),
    );
    app.pulls(&[("t12", "closed", Some(3 * HOUR))]);
    let run = |id: u32, branch: &str, conclusion: &str| {
        json!({"id": id, "name": "CI", "head_branch": branch, "status": "completed",
               "conclusion": conclusion, "created_at": iso(app.start)})
    };
    let runs = json!({"workflow_runs": [
        run(1, "t12", "failure"), run(2, "t12", "success"), run(3, "main", "failure"),
    ]});
    let file = app.sandbox.path("github/Kode-App/runs-1.json");
    fs::write(file, runs.to_string()).unwrap();
}

#[test]
fn a_ticket_has_a_row_for_its_builder_and_one_for_its_reviewer() {
    let app = App::new();
    landed_ticket(&app);

    let rows = app.rows();

    assert_eq!(rows.len(), 2, "{rows:#?}");
    let usage = |model: &str, [input, cached, output]: [i64; 3]| {
        json!([{"model": model, "long": false, "input": input, "cache_read": cached,
                "cache_write_5m": 0, "cache_write_1h": 0, "output": output}])
    };
    let outcome = json!({
        "repo": "App", "labels": ["t12"], "tier": "standard", "blocking": 3, "fixed": 2,
        "disputed": 1, "rounds": 2, "escalated": 1, "ci_failures": 1, "builders": 1,
        "state": "landed", "ended": app.start + 3 * HOUR, "landed": app.start + 3 * HOUR,
    });
    let builder = row(&rows, "acme/App#12", "builder");
    let reviewer = row(&rows, "acme/App#12", "reviewer");
    // The draw's time is the command's own clock, which may tick on while the command starts.
    for role in [builder, reviewer] {
        let late = role["started"].as_i64().unwrap() - app.start;
        assert!((0..60).contains(&late), "started {late} s late: {role:#}");
    }
    assert_fields(builder, &outcome);
    assert_fields(
        builder,
        &json!({
            "trial": TRIAL, "drawn": SONNET, "probability": 0.25,
            "ran": ["claude:claude-sonnet-5-6:high"], "minutes": 120.0,
            "usage": usage("claude-sonnet-5-6", [7, 100, 5]),
        }),
    );
    assert_fields(reviewer, &outcome);
    assert_fields(
        reviewer,
        &json!({
            "trial": "agy:a:medium vs agy:b:medium", "drawn": "agy:b:medium", "probability": 0.5,
            "ran": ["agy:gemini-4-neon-medium:medium"], "minutes": 20.0,
            "usage": usage("gemini-4-neon-medium", [40, 250, 10]),
        }),
    );
}

#[test]
fn a_second_pass_changes_no_row() {
    let app = App::new();
    landed_ticket(&app);

    let first = app.rows();

    assert_eq!(app.rows(), first);
}

#[test]
fn a_review_whose_tokens_have_no_record_leaves_the_cost_unknown() {
    let app = App::new();
    // Claude's run is the headless session of its branch.
    let claude = json!({"reviewer": "claude", "model": "claude-sonnet-5-6", "tokens": 112});
    app.reviewed("t1-r1", "lead-a", HOUR, claude.clone());
    app.reviewed("t2-r1", "lead-a", HOUR, claude);
    let at = iso(app.start + HOUR - 590);
    let usage = json!({"input_tokens": 7, "cache_read_input_tokens": 100, "output_tokens": 5});
    let line = json!({"type": "assistant", "timestamp": at, "requestId": "r1", "gitBranch": "t1",
        "entrypoint": "sdk-cli", "cwd": "/x/App",
        "message": {"model": "claude-sonnet-5-6", "usage": usage, "content": []}});
    let log = app
        .sandbox
        .path("home/.claude/projects/-x-App/review.jsonl");
    write_at(&log, &format!("{line}\n"), app.start + HOUR);

    let rows = app.rows();

    let known = row(&rows, "App:t1@lead-a", "reviewer");
    assert_eq!(known["usage"][0]["cache_read"], 100, "{known:#}");
    let unknown = row(&rows, "App:t2@lead-a", "reviewer");
    assert_eq!(unknown["usage"], Value::Null, "{unknown:#}");
}

#[test]
fn two_tickets_with_one_short_label_under_different_leads_stay_apart() {
    let app = App::new();
    // Both leads call their first ticket t1, and only the draws and the briefs name the issues.
    for (number, lead, blocking) in [(101, "lead-a", 4), (201, "lead-b", 0)] {
        app.drew(number, lead);
        let seen =
            "review t1-r1: clean (0 blocking, 0 advisory, 0 question) → /x/reviews/App/t1-r1.md";
        app.builder(lead, "b", [60, HOUR], &brief(number), seen);
        let more = json!({"blocking": blocking, "branch": format!("{lead}/t1")});
        app.reviewed("t1-r1", lead, HOUR, more);
    }
    app.event("escalation", "lead-b", HOUR + 60, json!({"prefix": "t1"}));
    // Before the trials nothing but the lead told them apart.
    app.reviewed(
        "t2-r1",
        "lead-a",
        HOUR,
        json!({"blocking": 5, "branch": "a"}),
    );
    app.reviewed(
        "t2-r1",
        "lead-b",
        HOUR,
        json!({"blocking": 6, "branch": "b"}),
    );

    let rows = app.rows();

    let told: Vec<(&str, &Value, &Value, &Value)> = rows
        .iter()
        .filter(|((_, role), _)| role == "builder")
        .map(|((ticket, _), row)| {
            (
                ticket.as_str(),
                &row["blocking"],
                &row["escalated"],
                &row["builders"],
            )
        })
        .collect();
    let (none, one, builder) = (json!(0), json!(1), json!(1));
    assert_eq!(
        told,
        [
            ("App:t2@lead-a", &json!(5), &none, &none),
            ("App:t2@lead-b", &json!(6), &none, &none),
            ("acme/App#101", &json!(4), &none, &builder),
            ("acme/App#201", &json!(0), &one, &builder),
        ]
    );
}

#[test]
fn a_ticket_open_cut_off_or_built_by_two_sessions_is_marked() {
    let app = App::new();
    let days = |n: i64| -n * 24 * HOUR;
    // Built today, with no pull request yet.
    app.builder("lead-a", "one", [60, HOUR], &brief(1), "");
    // Quiet for three days: one with its pull request open, one without.
    for (number, agent) in [(2, "two"), (3, "three")] {
        let worked = [days(4), days(3)];
        app.builder("lead-a", agent, worked, &brief(number), "");
    }
    app.reviewed("t2-r1", "lead-a", days(3), json!({}));
    // Built by a session of another lead after the first stopped, then landed.
    app.builder("lead-a", "four", [60, HOUR], &brief(4), "");
    app.builder("lead-b", "five", [2 * HOUR, 3 * HOUR], &brief(4), "");
    app.reviewed("t4-r1", "lead-b", 3 * HOUR, json!({}));
    app.pulls(&[("t2", "open", None), ("t4", "closed", Some(4 * HOUR))]);

    let rows = app.rows();

    for (ticket, state, builders) in [
        ("acme/App#1", "open", 1),
        ("acme/App#2", "open", 1),
        ("acme/App#3", "cut-off", 1),
        ("acme/App#4", "landed", 2),
    ] {
        let want = json!({"state": state, "builders": builders});
        assert_fields(row(&rows, ticket, "builder"), &want);
    }
    let both = row(&rows, "acme/App#4", "builder");
    assert_fields(both, &json!({"minutes": 119.0}));
    assert_eq!(both["usage"][0]["input"], 14, "{both:#}");
}

#[test]
fn a_follow_ups_review_is_its_own_issues_whatever_its_spec_is() {
    let app = App::new();
    app.drew(12, "lead-a");
    app.drew(13, "lead-a");
    app.reviewed(
        "t5-r1",
        "lead-a",
        HOUR,
        json!({"spec_issue": "5", "blocking": 1}),
    );
    // Another lead's review, so that its label and its branch lead to no ticket.
    let with_spec = json!({"spec_issue": "5", "follow_up": "12", "blocking": 2});
    app.reviewed("f-r1", "lead-b", 2 * HOUR, with_spec);
    let url = "https://github.com/acme/App/issues/13";
    let without = json!({"follow_up": url, "blocking": 3});
    app.reviewed("g-r1", "lead-b", 2 * HOUR, without);

    let rows = app.rows();

    let reviewers: Vec<(&str, &Value, &Value)> = rows
        .iter()
        .filter(|((_, role), _)| role == "reviewer")
        .map(|((ticket, _), row)| (ticket.as_str(), &row["blocking"], &row["labels"]))
        .collect();
    assert_eq!(
        reviewers,
        [
            ("App#5", &json!(1), &json!(["t5"])),
            ("acme/App#12", &json!(2), &json!(["f", "t12"])),
            ("acme/App#13", &json!(3), &json!(["g", "t13"])),
        ]
    );
    let builder = row(&rows, "acme/App#12", "builder");
    assert_fields(builder, &json!({"blocking": 2, "drawn": SONNET}));
}

#[test]
fn a_ticket_without_a_drawn_setting_has_rows_with_no_draw() {
    let app = App::new();
    // From before the trials: a review names the issue, or nothing does.
    app.reviewed("t5-r1", "lead-a", HOUR, json!({"spec_issue": "5"}));
    app.reviewed("t6-r1", "lead-a", HOUR, json!({}));
    // Kept out of the trials, which logs the default as its setting.
    app.event(
        "trial-draw",
        "lead-a",
        0,
        json!({"ticket": "acme/App#7", "role": "builder", "tier": "hard", "outcome": "clause",
               "setting": "claude:opus:medium", "clause": "money"}),
    );
    // No ticket's: a spec's own review, and one that tried a reviewer out.
    app.reviewed("spec-9-r1", "lead-a", HOUR, json!({}));
    app.reviewed("t8-r1", "lead-a", HOUR, json!({"eval": "true"}));

    let rows = app.rows();

    let named: Vec<(&str, &str)> = rows
        .keys()
        .map(|(ticket, role)| (ticket.as_str(), role.as_str()))
        .collect();
    assert_eq!(
        named,
        [
            ("App#5", "builder"),
            ("App#5", "reviewer"),
            ("App:t6@lead-a", "builder"),
            ("App:t6@lead-a", "reviewer"),
            ("acme/App#7", "builder"),
        ]
    );
    for row in rows.values() {
        assert_fields(
            row,
            &json!({"trial": null, "drawn": null, "probability": null}),
        );
    }
}
