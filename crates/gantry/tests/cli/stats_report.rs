//! `gantry stats report` and `gantry stats scorecard`: factory-stats' reports, moved in.
//!
//! `fixtures/stats/report/metrics.sql` is a metrics store of four weeks of made-up activity
//! (sessions of every kind, reviews, leads, the lab's events, commits, CI runs and PRs), and each
//! `.md` and `.json` beside it is what the bun tool's `factory-stats report` printed for it, with
//! the arguments its test names, in Asia/Kolkata, its DotFiles the `DotFiles.bundle` fixture's,
//! less the lead layer's measures, which retired with it (ADR 0008), and with this build's own
//! lines: the harness version, the costs at list price and where the prices come from (#331),
//! the records folder's name, `gantry-records`, and the plans' shares (#383).

use std::fs;
use std::path::{Path, PathBuf};

use gantry_core::timestamp::Timestamp;
use serde_json::{Value, json};

use crate::claude::{HOUR, hook, now_secs, statusline_input};
use crate::support::Sandbox;
use crate::support::seed;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cli/fixtures/stats")
}

fn golden(name: &str) -> String {
    fs::read_to_string(fixtures().join("report").join(name)).unwrap()
}

/// A sandbox in Asia/Kolkata whose metrics store holds the fixture's rows, with DotFiles at
/// ~/Kode/DotFiles.
fn store() -> Sandbox {
    let sandbox = Sandbox::new().env("TZ", "Asia/Kolkata");
    fs::create_dir_all(sandbox.path("state/gantry")).unwrap();
    // Stands in for an earlier gantry's stats passes (`gantry stats collect` writes these
    // tables, as the bun tool did when it wrote the store the goldens were printed from).
    seed::write(
        &sandbox.path("state/gantry/metrics.db"),
        &golden("metrics.sql"),
    );
    fs::create_dir_all(sandbox.path("home/Kode")).unwrap();
    let bundle = fixtures().join("DotFiles.bundle");
    sandbox.git(
        &sandbox.path("home/Kode"),
        &["clone", "-q", bundle.to_str().unwrap(), "DotFiles"],
    );
    sandbox
}

/// Runs `gantry stats report <args>` and reads the report its one line names.
fn report(sandbox: &Sandbox, args: &[&str]) -> (String, String) {
    let mut argv = vec!["stats", "report"];
    argv.extend(args);
    let run = sandbox.gantry(&argv);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(run.stdout.lines().count(), 1, "{run:?}");
    let line = run.stdout.trim_end().to_owned();
    let path = line.rsplit(" → ").next().unwrap().to_owned();
    (line, fs::read_to_string(path).unwrap())
}

#[test]
fn a_report_is_the_bun_tools_report_on_the_same_store() {
    let sandbox = store();
    for (golden_file, args) in [
        (
            "week.md",
            &["--since", "2026-11-16", "--until", "2026-11-23"][..],
        ),
        (
            "week-app.md",
            &[
                "--since",
                "2026-11-16",
                "--until",
                "2026-11-23",
                "--repo",
                "App",
            ][..],
        ),
        (
            "first.md",
            &["--since", "2026-11-02", "--until", "2026-11-09"][..],
        ),
        (
            "harness.md",
            &["--since", "f620b7b", "--until", "2026-11-30"][..],
        ),
    ] {
        let (_, got) = report(&sandbox, args);
        assert_eq!(got, golden(golden_file), "{golden_file}");
    }
}

/// The same usage as `stats_prices.rs` works out by hand: Opus 2.24, Sonnet 1.95 and Haiku 0.21,
/// with 0.55 for its prompt over 100K.
#[test]
fn a_collected_session_costs_its_list_price_in_the_report() {
    let sandbox = Sandbox::new();
    let log = [
        ("claude-opus-5-6", 100_000, 2_000_000, 40_000, 30_000, 50_000),
        ("claude-sonnet-5-6", 200_000, 3_000_000, 100_000, 50_000, 80_000),
        ("claude-haiku-5-5", 20_000, 60_000, 20_000, 0, 400_000),
        ("claude-haiku-5-5", 100_000, 900_000, 0, 200_000, 100_000),
    ]
    .iter()
    .enumerate()
    .map(|(i, (model, input, read, w5m, w1h, output))| {
        json!({"type": "assistant", "timestamp": "2026-12-22T10:00:00.000Z", "entrypoint": "cli",
            "requestId": format!("r{i}"), "message": {"model": model, "content": [], "usage": {
                "input_tokens": input, "cache_read_input_tokens": read,
                "cache_creation_input_tokens": w5m + w1h, "output_tokens": output,
                "cache_creation": {"ephemeral_5m_input_tokens": w5m, "ephemeral_1h_input_tokens": w1h}}}})
        .to_string()
    })
    .collect::<Vec<_>>()
    .join("\n");
    let project = sandbox.path("home/.claude/projects/-w");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("priced.jsonl"), log).unwrap();
    let out = sandbox.gantry(&["stats", "collect", "--no-gh"]);
    assert_eq!(out.code, 0, "{out:?}");

    let (_, got) = report(
        &sandbox,
        &["--since", "2026-12-21", "--until", "2026-12-24"],
    );
    assert!(
        got.contains("| Cost per attended session, list price (median) | $4.94 "),
        "{got}"
    );
}

/// The part of a report on the plans' shares.
fn plan_section(report: &str) -> &str {
    let from = report.find("## Cost as a share of the plan").unwrap();
    let rest = &report[from..];
    &rest[..rest.find("\n## By model").unwrap_or(rest.len())]
}

/// Between two readings 13 hours apart the week went from 10% to 20%, and one session wrote a
/// million tokens on Opus 5.6: $20 at list price, so half a percent of the week a dollar. The
/// hourly passes read what the daemon holds; a reading after the last pass waits for the next.
#[test]
fn a_report_prices_a_session_by_what_the_plan_moved() {
    let sandbox = Sandbox::new();
    let skew = sandbox.path("clock-skew");
    let sandbox = sandbox.env("GANTRY_CLOCK_SKEW_FILE", &skew);
    let hours_on = |hours: i64| fs::write(&skew, (hours * HOUR).to_string()).unwrap();
    let start = now_secs();
    let resets = start + 20 * HOUR;

    hook(&sandbox, &statusline_input(1.0, resets, 10.0));
    let at = Timestamp::from_unix_millis((start + 6 * HOUR) * 1000).to_string();
    let project = sandbox.path("home/.claude/projects/-w");
    fs::create_dir_all(&project).unwrap();
    let log = json!({"type": "assistant", "timestamp": at, "entrypoint": "cli", "requestId": "r1",
        "message": {"model": "claude-opus-5-6", "content": [], "usage": {
            "input_tokens": 0, "output_tokens": 1_000_000}}});
    fs::write(project.join("spent.jsonl"), log.to_string()).unwrap();
    hours_on(13);
    hook(&sandbox, &statusline_input(1.0, resets, 20.0));
    hours_on(14);
    let out = sandbox.gantry(&["stats", "collect", "--no-gh"]);
    assert_eq!(out.code, 0, "{out:?}");

    let (_, got) = report(&sandbox, &["--since", "2d"]);
    let section = plan_section(&got);
    assert!(
        section.contains("| claude | 10.0% | 1 | – | too few readings: list-price ratios of "),
        "{section}"
    );
    assert!(
        section.contains("| Opus 5.6 | 2.0000% | 0.1000% | 2.5000% | 4.0000% | 10.0000% | 10.0% |"),
        "{section}"
    );
    assert!(!section.contains("money"), "{section}");

    // A year of 365.25 days over twelve months: a week of this plan costs 100.
    let config = sandbox.path("config/gantry");
    fs::create_dir_all(&config).unwrap();
    let plan = "[plan.claude]\nprice = 434.8214\ncurrency = \"XTS\"\n";
    fs::write(config.join("config.toml"), plan).unwrap();
    let (_, got) = report(&sandbox, &["--since", "2d"]);
    let section = plan_section(&got);
    assert!(
        section.contains(
            "(https://platform.claude.com/docs/en/about-claude/pricing.md) | 10.00 XTS |"
        ),
        "{section}"
    );

    // The plan began after the first reading: one reading alone places nothing.
    let since = Timestamp::from_unix_millis((start + HOUR) * 1000);
    fs::write(
        config.join("config.toml"),
        format!("{plan}since = \"{since}\"\n"),
    )
    .unwrap();
    let (_, got) = report(&sandbox, &["--since", "2d"]);
    let section = plan_section(&got);
    assert!(section.contains("| claude | – | 0 | – |"), "{section}");
    assert!(
        section.contains("| Opus 5.6 | $4 | $0.2 | $5 | $8 | $20 | – | – |"),
        "{section}"
    );
}

#[test]
fn a_plan_the_config_gets_wrong_is_refused_by_name() {
    for (plan, says) in [
        (
            "[plan.cluade]\nprice = 1",
            "[plan.cluade] names no harness: use claude, codex, agy",
        ),
        (
            "[plan.agy]\nprice = 0",
            "[plan.agy] price must be more than 0",
        ),
        (
            "[plan.agy]\nsince = \"soon\"",
            "[plan.agy] since = \"soon\" is no time",
        ),
    ] {
        let sandbox = store();
        let config = sandbox.path("config/gantry");
        fs::create_dir_all(&config).unwrap();
        fs::write(config.join("config.toml"), plan).unwrap();
        let run = sandbox.gantry(&["stats", "report"]);
        assert_ne!(run.code, 0, "{run:?}");
        assert!(run.stderr.contains(says), "{run:?}");
    }
}

#[test]
fn a_report_names_the_harness_tag_its_window_ran_on() {
    let sandbox = store();
    let dotfiles = sandbox.path("home/Kode/DotFiles");
    // A tag is as old as its commit: 19 and 21 November.
    sandbox.git(&dotfiles, &["tag", "harness-v0.9", "f620b7b"]);
    sandbox.git(&dotfiles, &["tag", "harness-v1.0", "eea3d9e"]);
    for (until, tag) in [("2026-11-20", "v0.9"), ("2026-11-23", "v1.0")] {
        let (_, got) = report(&sandbox, &["--since", "2026-11-16", "--until", until]);
        assert!(
            got.contains(&format!("\nHarness: harness-{tag}.\n")),
            "{got}"
        );
    }
}

#[test]
fn a_report_says_in_one_line_what_it_covers_and_where_it_is() {
    let sandbox = store();
    let (line, _) = report(
        &sandbox,
        &[
            "--since",
            "2026-11-16",
            "--until",
            "2026-11-23",
            "--repo",
            "App",
        ],
    );
    let path = sandbox.path("state/gantry/stats/2026-11-16_2026-11-22_App.md");
    assert_eq!(
        line,
        format!(
            "stats report 2026-11-16 → 2026-11-22 (App): 9 sessions, 12 reviews → {}",
            path.display()
        )
    );
}

#[test]
fn a_json_report_is_the_bun_tools_json() {
    let sandbox = store();
    let run = sandbox.gantry(&[
        "stats",
        "report",
        "--since",
        "2026-11-16",
        "--until",
        "2026-11-23",
        "--json",
    ]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(run.stdout.lines().count(), 1, "{run:?}");
    let got: Value = serde_json::from_str(&run.stdout).unwrap();
    let want: Value = serde_json::from_str(&golden("week.json")).unwrap();
    for (key, value) in want.as_object().unwrap() {
        assert_eq!(&got[key], value, "{key}");
    }
}

#[test]
fn a_scorecard_writes_the_weeks_report_into_dotfiles_once() {
    let sandbox = store();
    let path = sandbox.path("home/Kode/DotFiles/gantry-records/scorecards/2026-W47.md");
    let run = sandbox.gantry(&["stats", "scorecard", "--week", "2026-W47"]);
    assert_eq!(
        (run.code, run.stdout.as_str()),
        (0, format!("wrote {}\n", path.display()).as_str()),
        "{run:?}"
    );
    let written = fs::read_to_string(&path).unwrap();
    // The week is the window 2026-11-16 to 2026-11-23, local time.
    assert_eq!(written, golden("week.md"));

    fs::write(&path, "kept by hand\n").unwrap();
    let again = sandbox.gantry(&["stats", "scorecard", "--week", "2026-W47"]);
    assert_eq!(again.stdout, format!("kept {}\n", path.display()));
    assert_eq!(fs::read_to_string(&path).unwrap(), "kept by hand\n");

    let forced = sandbox.gantry(&["stats", "scorecard", "--week", "2026-W47", "--force"]);
    assert_eq!(forced.stdout, format!("wrote {}\n", path.display()));
    assert_eq!(fs::read_to_string(&path).unwrap(), written);
}

#[test]
fn a_scorecard_for_a_window_is_named_by_its_days() {
    let sandbox = store();
    let run = sandbox.gantry(&[
        "stats",
        "scorecard",
        "--since",
        "2026-11-16",
        "--until",
        "2026-11-23",
    ]);
    let path =
        sandbox.path("home/Kode/DotFiles/gantry-records/scorecards/2026-11-16_2026-11-22.md");
    assert_eq!(run.stdout, format!("wrote {}\n", path.display()), "{run:?}");
    assert_eq!(fs::read_to_string(&path).unwrap(), golden("week.md"));
}

/// DotFiles renames `harness/` to `gantry-records/`, and a checkout may be on either side of it.
#[test]
fn a_scorecard_goes_to_the_records_folder_the_checkout_has() {
    for (there, used) in [
        (&["gantry-records"][..], "gantry-records"),
        (&["harness"][..], "harness"),
        (&["harness", "gantry-records"][..], "gantry-records"),
    ] {
        let sandbox = store();
        let dotfiles = sandbox.path("home/Kode/DotFiles");
        for folder in there {
            fs::create_dir_all(dotfiles.join(folder)).unwrap();
        }
        let run = sandbox.gantry(&["stats", "scorecard", "--week", "2026-W47"]);
        let path = dotfiles.join(used).join("scorecards/2026-W47.md");
        assert_eq!(
            run.stdout,
            format!("wrote {}\n", path.display()),
            "{there:?}: {run:?}"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), golden("week.md"));
    }
}

#[test]
fn a_scorecard_for_a_week_with_no_sessions_writes_nothing() {
    let sandbox = store();
    let run = sandbox.gantry(&["stats", "scorecard", "--week", "2026-W40"]);
    assert_eq!(
        (run.code, run.stdout.as_str()),
        (0, "no sessions in 2026-W40; nothing written\n"),
        "{run:?}"
    );
    assert!(
        !sandbox
            .path("home/Kode/DotFiles/gantry-records/scorecards/2026-W40.md")
            .exists()
    );
}

#[test]
fn a_window_that_is_not_a_time_is_a_usage_error() {
    let sandbox = store();
    let run = sandbox.gantry(&["stats", "report", "--since", "yesterday"]);
    assert_eq!(
        (run.code, run.stderr.as_str()),
        (
            2,
            "gantry: not a time, date or DotFiles commit: yesterday\n"
        ),
        "{run:?}"
    );
    let run = sandbox.gantry(&["stats", "scorecard", "--week", "2026-47"]);
    assert_eq!(
        (run.code, run.stderr.as_str()),
        (2, "gantry: week must look like 2026-W47: 2026-47\n"),
        "{run:?}"
    );
}

#[test]
fn the_daemon_writes_the_last_finished_weeks_scorecard_once_with_a_notification() {
    let sandbox = store().env("GANTRY_STATS_PASSES", "on");
    let skew = sandbox.path("clock-skew");
    let sandbox = sandbox.env("GANTRY_CLOCK_SKEW_FILE", &skew);
    // Thursday 2026-11-26, noon in Kolkata: a week back is in 2026-W47.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    fs::write(&skew, format!("{}", 1_795_464_000.0 - now)).unwrap();
    sandbox.fake("notify-send", "exit 0");

    let out = sandbox.gantry(&["status"]);
    assert_eq!(out.code, 0, "{out:?}");
    let path = sandbox.path("home/Kode/DotFiles/gantry-records/scorecards/2026-W47.md");
    assert!(
        crate::support::world::poll_until(|| sandbox.calls("notify-send").len() == 1),
        "no scorecard posted"
    );
    // The pass read DotFiles' commits into the store, and a week ago is the cut for rework, so
    // only the window is the golden's.
    let written = fs::read_to_string(&path).unwrap();
    assert!(
        written.starts_with("# Gantry scorecard: 2026-11-16 → 2026-11-22\n"),
        "{}",
        written.lines().next().unwrap_or("")
    );
    let post = &sandbox.calls("notify-send")[0];
    assert_eq!(
        post[..5],
        ["-a", "gantry", "-u", "normal", "Harness scorecard 2026-W47"]
    );
    assert_eq!(
        post[5],
        format!(
            "Reviews clean on round 1: 33%\nTool calls that failed (harness failures): 1%\nInterrupts + rejections per attended session: 4.7\n{}",
            path.display()
        )
    );
}

/// Runs `gantry stats <args>` and reads the listing its one line names.
fn listing(sandbox: &Sandbox, args: &[&str]) -> (String, String) {
    let mut argv = vec!["stats"];
    argv.extend(args);
    let run = sandbox.gantry(&argv);
    assert_eq!((run.code, run.stdout.lines().count()), (0, 1), "{run:?}");
    let line = run.stdout.trim_end().to_owned();
    let path = line.rsplit(" → ").next().unwrap().to_owned();
    (line, fs::read_to_string(path).unwrap())
}

#[test]
fn errors_lists_the_bun_tools_failures_newest_first() {
    let sandbox = store();
    let week = ["--since", "2026-11-16", "--until", "2026-11-23"];
    let (line, got) = listing(&sandbox, &[&["errors"][..], &week].concat());
    assert_eq!(got, golden("errors.txt"));
    let path = sandbox.path("state/gantry/stats/errors_2026-11-16_2026-11-22.txt");
    assert_eq!(
        line,
        format!(
            "stats errors 2026-11-16 → 2026-11-22: 30 harness failures → {}",
            path.display()
        )
    );
    let (line, got) = listing(
        &sandbox,
        &[
            &["errors"][..],
            &week,
            &["--class", "aborted", "--limit", "5"],
        ]
        .concat(),
    );
    assert_eq!(got, golden("errors-aborted.txt"));
    assert!(
        line.starts_with("stats errors 2026-11-16 → 2026-11-22: 5 aborted errors → "),
        "{line}"
    );
}

#[test]
fn sessions_lists_the_bun_tools_table() {
    let sandbox = store();
    let week = ["--since", "2026-11-16", "--until", "2026-11-23"];
    let (line, got) = listing(&sandbox, &[&["sessions"][..], &week].concat());
    assert_eq!(got, golden("sessions.txt"));
    let path = sandbox.path("state/gantry/stats/sessions_2026-11-16_2026-11-22.txt");
    assert_eq!(
        line,
        format!(
            "stats sessions 2026-11-16 → 2026-11-22: 21 sessions → {}",
            path.display()
        )
    );
    let (_, got) = listing(
        &sandbox,
        &[&["sessions"][..], &week, &["--repo", "App"]].concat(),
    );
    assert_eq!(got, golden("sessions-app.txt"));
}

#[test]
fn a_window_that_does_not_end_after_it_starts_is_a_usage_error() {
    let sandbox = store();
    for args in [
        ["report", "--since", "1d", "--until", "7d"],
        ["errors", "--since", "2026-11-23", "--until", "2026-11-23"],
    ] {
        let run = sandbox.gantry(&[&["stats"][..], &args[..]].concat());
        assert_eq!(
            (run.code, run.stderr.as_str()),
            (
                2,
                "gantry: empty window: --since must name a moment before --until (now, if not given)\n"
            ),
            "{run:?}"
        );
        assert!(run.stdout.is_empty(), "{run:?}");
    }
}

#[test]
fn a_week_the_year_does_not_have_is_a_usage_error() {
    let sandbox = store();
    // 2025 has 52 ISO weeks, 2026 has 53.
    for week in ["2025-W53", "2026-W00"] {
        let run = sandbox.gantry(&["stats", "scorecard", "--week", week]);
        assert_eq!(
            (run.code, run.stderr.as_str()),
            (2, format!("gantry: no such ISO week: {week}\n").as_str()),
            "{run:?}"
        );
    }
    let run = sandbox.gantry(&["stats", "scorecard", "--week", "2026-W53"]);
    assert_eq!(
        (run.code, run.stdout.as_str()),
        (0, "no sessions in 2026-W53; nothing written\n"),
        "{run:?}"
    );
}

#[test]
fn an_age_past_any_moment_is_a_usage_error() {
    let sandbox = store();
    let run = sandbox.gantry(&["stats", "report", "--since", "9223372036854775807d"]);
    assert_eq!(
        (run.code, run.stderr.as_str()),
        (
            2,
            "gantry: not a time, date or DotFiles commit: 9223372036854775807d\n"
        ),
        "{run:?}"
    );
}

#[test]
fn a_scorecard_name_that_is_a_path_is_refused_and_nothing_is_written() {
    let sandbox = store();
    for name in ["../notes", "a/b", ".hidden", "two\nlines"] {
        let run = sandbox.gantry(&[
            "stats",
            "scorecard",
            "--since",
            "2026-11-16",
            "--until",
            "2026-11-23",
            "--name",
            name,
            "--force",
        ]);
        assert_eq!(run.code, 2, "{name}: {run:?}");
        assert!(
            run.stderr.starts_with("gantry: --name names a file"),
            "{run:?}"
        );
    }
    assert!(
        !sandbox
            .path("home/Kode/DotFiles/gantry-records/notes.md")
            .exists()
    );
    // A repo or class is part of a listing's name, never a path out of the stats folder.
    let run = sandbox.gantry(&["stats", "errors", "--class", "../x", "--repo", ".project"]);
    assert_eq!(run.code, 0, "{run:?}");
    let path = PathBuf::from(run.stdout.trim_end().rsplit(" → ").next().unwrap());
    assert_eq!(path.parent().unwrap(), sandbox.path("state/gantry/stats"));
    let run = sandbox.gantry(&["stats", "report", "--repo", ".project"]);
    assert_eq!(run.code, 0, "{run:?}");
}

#[test]
fn a_repo_with_a_line_break_is_a_usage_error_in_one_line() {
    let sandbox = store();
    for command in ["report", "errors", "scorecard"] {
        let run = sandbox.gantry(&["stats", command, "--repo", "App\nwrote everything"]);
        assert_eq!(run.code, 2, "{command}: {run:?}");
        assert_eq!(run.stdout, "", "{command}: {run:?}");
        assert_eq!(run.stderr_lines().len(), 1, "{command}: {run:?}");
        assert!(
            run.stderr.starts_with("gantry: --repo "),
            "{command}: {run:?}"
        );
    }
}

#[test]
fn repos_whose_names_differ_get_reports_whose_files_differ() {
    let sandbox = store();
    let path = |repo: &str| {
        let run = sandbox.gantry(&["stats", "report", "--repo", repo]);
        assert_eq!(run.code, 0, "{repo}: {run:?}");
        let path = PathBuf::from(run.stdout.trim_end().rsplit(" → ").next().unwrap());
        assert_eq!(path.parent().unwrap(), sandbox.path("state/gantry/stats"));
        path
    };
    let names = ["my repo", "my-repo", "my/repo", "my%20repo", "App"];
    let paths: Vec<PathBuf> = names.iter().map(|repo| path(repo)).collect();
    for (i, a) in paths.iter().enumerate() {
        for b in &paths[i + 1..] {
            assert_ne!(a, b, "{paths:?}");
        }
    }
    // A plain name stays as it is.
    assert!(paths[4].to_string_lossy().ends_with("_App.md"), "{paths:?}");
}

#[test]
fn a_scorecard_never_writes_through_a_linked_scorecards_folder() {
    let sandbox = store();
    let outside = sandbox.path("outside");
    fs::create_dir_all(&outside).unwrap();
    let records = sandbox.path("home/Kode/DotFiles/gantry-records");
    fs::create_dir_all(&records).unwrap();
    let _ = fs::remove_dir_all(records.join("scorecards"));
    std::os::unix::fs::symlink(&outside, records.join("scorecards")).unwrap();

    for force in [false, true] {
        let mut args = vec!["stats", "scorecard", "--week", "2026-W47"];
        if force {
            args.push("--force");
        }
        let run = sandbox.gantry(&args);
        assert_eq!(run.code, 3, "force {force}: {run:?}");
        assert_eq!(run.stderr_lines().len(), 1, "{run:?}");
        assert!(run.stderr.contains("scorecards"), "{run:?}");
    }
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0, "wrote outside");
}

#[test]
fn a_report_never_writes_through_a_linked_stats_folder() {
    let sandbox = store();
    let outside = sandbox.path("outside");
    fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, sandbox.path("state/gantry/stats")).unwrap();

    let run = sandbox.gantry(&["stats", "report"]);

    assert_eq!(run.code, 3, "{run:?}");
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0, "wrote outside");
}

#[test]
fn a_scorecard_with_only_an_end_measures_the_week_before_it() {
    let sandbox = store();
    let run = sandbox.gantry(&["stats", "scorecard", "--until", "2026-11-23"]);
    let path =
        sandbox.path("home/Kode/DotFiles/gantry-records/scorecards/2026-11-16_2026-11-22.md");
    assert_eq!(run.stdout, format!("wrote {}\n", path.display()), "{run:?}");
    assert_eq!(fs::read_to_string(&path).unwrap(), golden("week.md"));
    let run = sandbox.gantry(&[
        "stats",
        "scorecard",
        "--week",
        "2026-W47",
        "--until",
        "2026-11-23",
    ]);
    assert_eq!(run.code, 2, "{run:?}");
}

#[test]
fn scorecards_written_at_once_keep_the_first() {
    let sandbox = store();
    let runs = seed::race(4, |_| {
        sandbox.gantry(&["stats", "scorecard", "--week", "2026-W47"])
    });
    let wrote = runs
        .iter()
        .filter(|r| r.stdout.starts_with("wrote "))
        .count();
    let kept = runs
        .iter()
        .filter(|r| r.stdout.starts_with("kept "))
        .count();
    assert_eq!((wrote, kept), (1, 3), "{runs:?}");
}

#[test]
fn the_last_finished_week_counts_calendar_days_across_a_clock_change() {
    // 00:30 on Monday 2026-03-09 in New York, a day after its clocks went forward: the week
    // just finished is 2026-W10, though 168 hours back is Sunday 2026-03-01, in W09.
    let sandbox = store().env("TZ", "America/New_York");
    let skew = sandbox.path("clock-skew");
    let sandbox = sandbox.env("GANTRY_CLOCK_SKEW_FILE", &skew);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    fs::write(&skew, format!("{}", 1773030600.0 - now)).unwrap();
    let run = sandbox.gantry(&["stats", "scorecard"]);
    assert_eq!(
        run.stdout, "no sessions in 2026-W10; nothing written\n",
        "{run:?}"
    );
}

#[test]
fn a_forced_scorecard_replaces_a_symlink_and_leaves_its_target_alone() {
    let sandbox = store();
    let dir = sandbox.path("home/Kode/DotFiles/gantry-records/scorecards");
    fs::create_dir_all(&dir).unwrap();
    let outside = sandbox.path("outside.md");
    fs::write(&outside, "not a scorecard\n").unwrap();
    std::os::unix::fs::symlink(&outside, dir.join("2026-W47.md")).unwrap();
    let run = sandbox.gantry(&["stats", "scorecard", "--week", "2026-W47", "--force"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(fs::read_to_string(&outside).unwrap(), "not a scorecard\n");
    let written = dir.join("2026-W47.md");
    assert!(
        !fs::symlink_metadata(&written)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read_to_string(&written).unwrap(), golden("week.md"));
}
