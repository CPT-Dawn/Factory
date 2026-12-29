//! What a trial's tickets come to: `gantry trial report`, who is told of its verdict, and the share
//! the draws take from it. The tickets are ledger lines of made-up repos, all long done.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

use gantry_core::timestamp::Timestamp;
use rusqlite::Connection;
use serde_json::{Value, json};

use crate::stats::fake_github;
use crate::support::{Run, Sandbox};
use crate::tiers::Lab;

const DAY: i64 = 24 * 3600;
const OPUS: &str = "claude:opus:medium";
const SONNET: &str = "claude:sonnet:high";

fn config(role: &str, [default, challenger]: [&str; 2]) -> String {
    format!(
        "[[trial]]\nrole = \"{role}\"\ntier = \"standard\"\ndefault = \"{default}\"\nchallenger = \"{challenger}\"\n"
    )
}

fn configure(sandbox: &Sandbox, config: &str) {
    let folder = sandbox.path("config/gantry");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("config.toml"), config).unwrap();
}

fn days_ago(days: i64) -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    i64::try_from(since.as_secs()).unwrap() - days * DAY
}

/// Adds an event of `kind` at `at` to the ledger, before any daemon runs.
fn log(sandbox: &Sandbox, kind: &str, at: i64, fields: Value) {
    let ledger = sandbox.ledger();
    fs::create_dir_all(ledger.parent().unwrap()).unwrap();
    let mut event = json!({"ts": Timestamp::from_unix_millis(at * 1000).to_string(), "type": kind});
    let all = event.as_object_mut().unwrap();
    all.extend(fields.as_object().unwrap().clone());
    let mut file = fs::File::options()
        .create(true)
        .append(true)
        .open(ledger)
        .unwrap();
    writeln!(file, "{event}").unwrap();
}

/// Ticket acme/App#`number` drew `setting` for its builder `days` ago, and its review the same day
/// found `blocking` findings.
fn built(sandbox: &Sandbox, number: i64, setting: &str, days: i64, blocking: i64) {
    let ticket = format!("acme/App#{number}");
    let at = days_ago(days) + number;
    let draw = json!({"repo": "App", "ticket": ticket, "role": "builder", "tier": "standard",
        "outcome": "drawn", "trial": format!("{OPUS} vs {SONNET}"), "setting": setting,
        "probability": 0.5, "session": "lead"});
    log(sandbox, "trial-draw", at, draw);
    let review = json!({"repo": "App", "label": format!("t{number}-r1"), "spec_issue": ticket,
        "branch": format!("t{number}"), "outcome": "ok", "tier": "standard", "reviewer": "codex",
        "model": "gpt-6.2-sol", "effort": "medium", "duration_s": 60, "blocking": blocking,
        "bundle_bytes": 1000 + number, "session": "lead"});
    log(sandbox, "review", at + 60, review);
}

/// The log of the session that built acme/App#`number` on `model`, `output` tokens long.
fn session(sandbox: &Sandbox, number: i64, model: &str, days: i64, output: i64) {
    let at = Timestamp::from_unix_millis((days_ago(days) + number) * 1000).to_string();
    let usage = json!({"input_tokens": 0, "output_tokens": output});
    let lines = [
        json!({"type": "user", "isSidechain": true, "timestamp": at, "cwd": "/x/App", "message":
               {"role": "user", "content": format!("Trial key: acme/App#{number}")}}),
        json!({"type": "assistant", "timestamp": at, "requestId": "r1",
               "message": {"model": model, "usage": usage, "content": []}}),
    ];
    let folder = sandbox.path("home/.claude/projects/-x-App/lead/subagents");
    fs::create_dir_all(&folder).unwrap();
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    fs::write(folder.join(format!("agent-b{number}.jsonl")), text).unwrap();
}

/// A builder trial of 60 tickets that took turns: Opus's were all clean, and Sonnet's all had a
/// blocking finding.
fn decided() -> Sandbox {
    let sandbox = Sandbox::new();
    configure(&sandbox, &config("builder", [OPUS, SONNET]));
    for number in 1..=60 {
        if number % 2 == 0 {
            built(&sandbox, number, OPUS, 20, 0);
            session(&sandbox, number, "claude-opus-5-6", 20, 100_000 + number);
        } else {
            built(&sandbox, number, SONNET, 20, 1);
            session(&sandbox, number, "claude-sonnet-5-6", 20, 100_000 + number);
        }
    }
    collect(&sandbox);
    sandbox
}

#[track_caller]
fn passed(out: Run) -> Run {
    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{out:?}");
    out
}

#[track_caller]
fn collect(sandbox: &Sandbox) {
    passed(sandbox.gantry(&["stats", "collect", "--no-gh"]));
}

/// The one trial of `gantry trial report --json`.
#[track_caller]
fn reported(sandbox: &Sandbox) -> Value {
    let out = passed(sandbox.gantry(&["trial", "report", "--json"]));
    let json: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(json["trials"].as_array().unwrap().len(), 1, "{json}");
    json["trials"][0].clone()
}

#[test]
fn a_report_gives_both_settings_the_difference_and_the_verdict() {
    let sandbox = decided();

    let trial = reported(&sandbox);

    assert_eq!(trial["verdict"], "clearly worse", "{trial:#}");
    assert_eq!(trial["recommends"], OPUS);
    assert_eq!(trial["needed"], Value::Null);
    let side = |which: &str| ["setting", "tickets", "good"].map(|key| trial[which][key].clone());
    assert_eq!(side("default"), [json!(OPUS), json!(30), json!(1.0)]);
    assert_eq!(side("challenger"), [json!(SONNET), json!(30), json!(0.0)]);
    let [low, high] = ["low", "high"].map(|key| trial["quality"][key].as_f64().unwrap());
    assert!(low < -0.9 && high < 0.0, "{trial:#}");
    // 100,000 tokens out are $2 on Opus and $1 on Sonnet, and no reading places them in a week.
    let cost = |which: &str| trial[which]["cost"].as_f64().unwrap();
    assert!((cost("default") - 2.0).abs() < 0.01, "{trial:#}");
    assert!((cost("challenger") - 1.0).abs() < 0.01, "{trial:#}");
    assert_eq!(trial["costUnit"], "dollars at list price");
    assert!(trial["cost"]["high"].as_f64().unwrap() < 0.0, "{trial:#}");

    let out = passed(sandbox.gantry(&["trial", "report"]));
    let [line] = out.stdout_lines()[..] else {
        panic!("{out:?}");
    };
    let says = format!("builder at standard: {SONNET} is clearly worse than {OPUS}");
    assert!(line.contains(&says), "{line}");
    let file = fs::read_to_string(line.rsplit(" → ").next().unwrap()).unwrap();
    for part in [
        &says,
        "100% good of 30 tickets",
        "0% good of 30 tickets",
        " points (",
    ] {
        assert!(file.contains(part), "{part}: {file}");
    }
}

#[test]
fn before_a_verdict_the_report_says_how_many_tickets_it_takes() {
    let sandbox = Sandbox::new();
    configure(&sandbox, &config("builder", [OPUS, SONNET]));
    built(&sandbox, 1, OPUS, 20, 0);
    collect(&sandbox);

    let trial = reported(&sandbox);

    assert_eq!(trial["verdict"], "not yet", "{trial:#}");
    let needed = trial["needed"].as_i64().unwrap();
    assert!((100..=400).contains(&needed), "{trial:#}");
    let line = passed(sandbox.gantry(&["trial", "report"])).stdout;
    let says = format!("not yet, about {needed} more tickets needed");
    assert!(line.contains(&says), "{line}");
    let out = sandbox.gantry(&["trial", "report", "--experiment"]);
    assert_eq!((out.code, out.stdout.as_str()), (3, ""), "{out:?}");
}

#[test]
fn a_verdict_is_said_once_by_status_and_once_by_doctor() {
    let sandbox = decided();
    let says = format!("trial: builder at standard: {SONNET} is clearly worse than {OPUS}");

    for command in ["status", "doctor"] {
        let first = sandbox.gantry(&[command]);
        let news: Vec<&str> = first
            .stdout_lines()
            .into_iter()
            .filter(|line| line.starts_with("trial: "))
            .collect();
        assert!(
            matches!(news[..], [line] if line.starts_with(&says)),
            "{first:?}"
        );
        // The next pass finds the same.
        collect(&sandbox);
        let second = sandbox.gantry(&[command]);
        assert!(!second.stdout.contains("trial: "), "{second:?}");
    }
}

#[test]
fn the_experiment_entry_is_printed_and_no_default_changes() {
    let sandbox = decided();
    let config = sandbox.path("config/gantry/config.toml");
    let before = fs::read_to_string(&config).unwrap();

    let out = passed(sandbox.gantry(&["trial", "report", "--experiment"]));

    let lines = out.stdout_lines();
    let starts = [
        &format!("## E<n>: builder at standard runs on {OPUS}  (open)"),
        "- Change: ",
        "- Evidence: ",
        "- Hypothesis: ",
        "- Check after: ",
    ];
    assert_eq!(lines.len(), starts.len(), "{out:?}");
    for (line, start) in lines.iter().zip(starts) {
        assert!(line.starts_with(start), "{line}");
    }
    assert!(lines[2].contains("clearly worse"), "{out:?}");
    assert_eq!(fs::read_to_string(&config).unwrap(), before);
}

#[test]
fn the_scorecard_has_a_line_for_each_trial() {
    let sandbox = decided();

    let out = passed(sandbox.gantry(&["stats", "report", "--since", "30d"]));

    let file = out.stdout.trim().rsplit(" → ").next().unwrap().to_owned();
    let text = fs::read_to_string(file).unwrap();
    let (_, section) = text.split_once("## Trials\n\n").unwrap();
    let lines: Vec<&str> = section
        .lines()
        .take_while(|line| !line.is_empty())
        .collect();
    assert!(
        matches!(lines[..], [line] if line.contains("clearly worse") && line.contains("30 tickets")),
        "{text}"
    );
}

#[test]
fn only_a_ticket_with_a_stored_probability_counts() {
    let sandbox = Sandbox::new();
    configure(&sandbox, &config("builder", [OPUS, SONNET]));
    built(&sandbox, 1, OPUS, 20, 0);
    built(&sandbox, 2, SONNET, 20, 0);
    // Drawn, but no probability was kept.
    let ledger = fs::read_to_string(sandbox.ledger()).unwrap();
    let bare = ledger
        .replace("App#1\"", "App#3\"")
        .replace("\"probability\":0.5,", "")
        .replace("t1-r1", "t3-r1");
    let first_two: String = bare
        .lines()
        .take(2)
        .map(|line| format!("{line}\n"))
        .collect();
    fs::write(sandbox.ledger(), ledger + &first_two).unwrap();
    // Kept out of the trial.
    let clause = json!({"repo": "App", "ticket": "acme/App#4", "role": "builder", "tier": "standard",
        "outcome": "clause", "setting": OPUS, "clause": "money"});
    log(&sandbox, "trial-draw", days_ago(20), clause);
    collect(&sandbox);

    let trial = reported(&sandbox);

    assert_eq!(trial["default"]["tickets"], 1, "{trial:#}");
    assert_eq!(trial["challenger"]["tickets"], 1, "{trial:#}");
    assert_eq!(trial["waiting"], 0, "{trial:#}");
}

#[test]
fn later_defects_count_over_the_same_seven_days_for_every_ticket() {
    let sandbox = Sandbox::new();
    configure(&sandbox, &config("builder", [OPUS, SONNET]));
    sandbox.kode_repo("App", "https://example.invalid/acme/App.git");
    fake_github(&sandbox);
    let pages = sandbox.path("github/Kode-App");
    fs::create_dir_all(&pages).unwrap();
    // Each ticket's landing, and the day after it on which a fix of it landed.
    let tickets = [
        (1, OPUS, 20, Some(6)),
        (2, SONNET, 20, Some(8)),
        (3, SONNET, 9, Some(8)),
        // Landed too lately to be weighed, whatever is known of them.
        (4, OPUS, 5, Some(2)),
        (5, SONNET, 5, None),
    ];
    let pulls: Vec<Value> = tickets
        .iter()
        .map(|(number, setting, landed, _)| {
            built(&sandbox, *number, setting, landed + 1, 0);
            let at = Timestamp::from_unix_millis(days_ago(*landed) * 1000).to_string();
            json!({"number": number, "state": "closed", "head": {"ref": format!("t{number}")},
                   "created_at": at, "merged_at": at, "closed_at": at})
        })
        .collect();
    fs::write(pages.join("pulls-1.json"), json!(pulls).to_string()).unwrap();
    for (number, _, _, _) in tickets {
        let answer = json!({"repo": "App", "pair": format!("fix-t{number}"), "defect": "yes",
            "visible": "yes"});
        log(&sandbox, "defect", days_ago(1), answer);
    }
    passed(sandbox.gantry(&["stats", "collect"]));
    let db = Connection::open(sandbox.path("state/gantry/metrics.db")).unwrap();
    for (number, _, landed, fixed) in tickets {
        if let Some(fixed) = fixed {
            db.execute(
                "INSERT INTO defects (pair, repo, ticket, origin, fix, landed, files, lines, removed, added)
                 VALUES (?1, 'App', ?2, 'o', 'f', ?3, '[]', 3, 3, 3)",
                (format!("fix-t{number}"), format!("t{number}"), days_ago(landed - fixed)),
            )
            .unwrap();
        }
    }

    let trial = reported(&sandbox);

    let side = |which: &str| ["tickets", "good"].map(|key| trial[which][key].clone());
    assert_eq!(side("default"), [json!(1), json!(0.0)], "{trial:#}");
    assert_eq!(side("challenger"), [json!(2), json!(1.0)], "{trial:#}");
    assert_eq!(trial["waiting"], 2, "{trial:#}");
}

/// The settings and the probabilities 20 new tickets draw.
fn picks(sandbox: &Sandbox) -> BTreeSet<(String, String)> {
    (100..120)
        .map(|number| {
            let ticket = format!("acme/App#{number}");
            let out = sandbox.gantry(&[
                "trial", "pick", &ticket, "--role", "builder", "--tier", "standard", "--json",
            ]);
            let event: Value = serde_json::from_str(&passed(out).stdout).unwrap();
            let setting = event["setting"].as_str().unwrap().to_owned();
            (setting, event["probability"].to_string())
        })
        .collect()
}

fn drawn(shares: [(&str, &str); 2]) -> BTreeSet<(String, String)> {
    shares
        .map(|(setting, share)| (setting.to_owned(), share.to_owned()))
        .into()
}

#[test]
fn builders_move_to_the_better_setting_and_a_ticket_keeps_what_it_drew() {
    let sandbox = decided();
    let pick = |ticket: &str| {
        let args = [
            "trial", "pick", ticket, "--role", "builder", "--tier", "standard",
        ];
        passed(sandbox.gantry(&args)).stdout
    };

    // This one drew at even odds.
    assert!(pick("acme/App#1").contains("probability 0.5 from"));
    assert_eq!(picks(&sandbox), drawn([(OPUS, "0.8"), (SONNET, "0.2")]));
}

#[test]
fn with_too_little_evidence_or_a_store_that_cannot_be_read_builders_draw_at_even_odds() {
    let sandbox = Sandbox::new();
    configure(&sandbox, &config("builder", [OPUS, SONNET]));
    for number in 1..=18 {
        let (setting, blocking) = if number % 2 == 0 {
            (OPUS, 0)
        } else {
            (SONNET, 1)
        };
        built(&sandbox, number, setting, 20, blocking);
    }
    collect(&sandbox);
    let even = drawn([(OPUS, "0.5"), (SONNET, "0.5")]);
    assert_eq!(picks(&sandbox), even);

    let sandbox = decided();
    fs::write(sandbox.path("state/gantry/metrics.db"), "no database").unwrap();
    assert_eq!(picks(&sandbox), even);
}

const NEON: &str = "agy:gemini-4-neon-medium:medium";
const HYDROGEN: &str = "agy:gemini-4-hydrogen-low:low";

/// A lab whose reviewer trial has 60 reviews behind it: Neon's all found something that stood, and
/// Hydrogen's found nothing, or only what the builder disputed.
fn reviewers(plan: &[&str]) -> Lab {
    let lab = Lab::new("code", 0.9, 1.0, plan);
    lab.configure(&config("reviewer", [NEON, HYDROGEN]));
    lab.sandbox.fake(
        "gh",
        "n=${3##*/}\ncase \"$*\" in\n\
         *'--json url'*) echo \"https://github.com/acme/app/issues/$n\";;\n\
         *) printf '# #%s Add a\\n\\nAdd it.\\n' \"$n\";;\nesac",
    );
    for number in 101..=160 {
        let (setting, blocking) = match number % 4 {
            0 | 2 => (NEON, 1),
            1 => (HYDROGEN, 0),
            _ => (HYDROGEN, 1),
        };
        let review = |round: i64, more: Value| {
            let mut fields = json!({"repo": "app", "label": format!("t{number}-r{round}"),
                "spec_issue": format!("https://github.com/acme/app/issues/{number}"),
                "outcome": "ok", "tier": "standard", "reviewer": "agy", "duration_s": 60,
                "bundle_bytes": 1000, "session": "lead"});
            let all = fields.as_object_mut().unwrap();
            all.extend(more.as_object().unwrap().clone());
            log(
                &lab.sandbox,
                "review",
                days_ago(20) + number + round,
                fields,
            );
        };
        let draw = json!({"trial": format!("{NEON} vs {HYDROGEN}"), "setting": setting,
            "probability": 0.5, "blocking": blocking});
        review(1, draw);
        if setting == HYDROGEN && blocking > 0 {
            review(2, json!({"blocking": 0, "disputed": "f1"}));
        }
    }
    lab
}

#[test]
fn reviewers_move_to_the_better_setting_and_a_ticket_keeps_what_it_drew() {
    let lab = reviewers(&["ok", "ok"]);
    // Its round 1 failed before any ticket was weighed. At the share of now it would draw Neon.
    let failed = json!({"repo": "app", "label": "t1-r1", "outcome": "error", "tier": "standard",
        "spec_issue": "https://github.com/acme/app/issues/1", "session": "lead",
        "trial": format!("{NEON} vs {HYDROGEN}"), "setting": HYDROGEN, "probability": 0.5});
    log(&lab.sandbox, "review", days_ago(1), failed);
    let share = || {
        let event = lab.sandbox.events("review").pop().unwrap();
        (event["setting"].clone(), event["probability"].clone())
    };
    collect(&lab.sandbox);
    let trial = reported(&lab.sandbox);
    assert_eq!(trial["verdict"], "clearly worse", "{trial:#}");

    passed_review(&lab, "t2-r1", "acme/app#2");
    assert_eq!(share(), (json!(NEON), json!(0.8)));

    passed_review(&lab, "t1-r1", "acme/app#1");
    assert_eq!(share(), (json!(HYDROGEN), json!(0.5)));
}

#[test]
fn reviewers_draw_at_even_odds_when_the_store_cannot_be_read() {
    let lab = reviewers(&["ok"]);
    fs::write(lab.sandbox.path("state/gantry/metrics.db"), "no database").unwrap();

    passed_review(&lab, "t2-r1", "acme/app#2");

    let event = lab.sandbox.events("review").pop().unwrap();
    assert_eq!(event["probability"], 0.5, "{event}");
}

#[track_caller]
fn passed_review(lab: &Lab, label: &str, issue: &str) {
    let out = lab.review(&["base", label, issue]);
    assert_eq!(out.code, 0, "{out:?}");
}

#[test]
fn a_hard_trial_asks_for_more_certainty_and_the_config_may_ask_for_more_still() {
    let sandbox = Sandbox::new();
    let trial = config("builder", [OPUS, SONNET]);
    collect(&sandbox);
    let needed = |config: &str| {
        configure(&sandbox, config);
        reported(&sandbox)["needed"].as_i64().unwrap()
    };

    let standard = needed(&trial);
    let hard = needed(&trial.replace("standard", "hard"));
    let harder = needed(&(trial.replace("standard", "hard") + "proof_percent = 99.9\n"));

    assert!(
        standard < hard && hard < harder,
        "{standard}, {hard}, {harder}"
    );
}
