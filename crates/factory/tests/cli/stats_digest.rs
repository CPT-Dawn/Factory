//! `factory stats digest`: factory-stats' session digest, moved in (#255).
//!
//! `fixtures/stats/digest/projects` is the bun tool's own digest fixture: one main session
//! (sess0001-aaaa) with two subagents, a REPL call and its Bash companion, a duplicated API
//! request and a virtual (harness companion) error result, beside an older session. Each `.txt`
//! and `.json` beside it is what the bun tool's `factory-stats digest` printed for it, with the
//! arguments [`CASES`] names, its projects dir shown as `{projects}`; but for their errors, which
//! are `factory stats errors`' own (#357).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};

use crate::support::Sandbox;

const CASES: &[(&str, &[&str])] = &[
    ("summary", &["sess0001"]),
    ("subagents", &["sess0001", "--subagents"]),
    ("grep", &["sess0001", "--grep", "devlab (run|release)"]),
    (
        "grep-agent",
        &["sess0001", "--grep", "devlab", "--agent", "b2y"],
    ),
    (
        "slice",
        &["sess0001", "--from", "10:00", "--to", "10:00:03"],
    ),
    (
        "slice-agent",
        &[
            "sess0001",
            "--agent",
            "agent-a1x",
            "--from",
            "10:01",
            "--to",
            "10:01:02",
        ],
    ),
    ("agent", &["sess0001", "--agent", "b2"]),
    ("polling", &["sess0001", "--polling"]),
    (
        "polling-main",
        &["sess0001", "--polling", "--agent", "main"],
    ),
];

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cli/fixtures/stats/digest")
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// A sandbox whose Claude projects dir holds the fixture, the old session older than the other.
fn sessions() -> (Sandbox, PathBuf) {
    let sandbox = Sandbox::new();
    let projects = sandbox.path("home/.claude/projects");
    copy_tree(&fixtures().join("projects"), &projects);
    age(&projects.join("-tmp-demo/sess0000-old.jsonl"));
    (sandbox, projects)
}

/// Makes the old session older than a copy made now: a checkout or a copy gives both logs one
/// mtime, or near enough that the file system can't tell them apart.
fn age(log: &Path) {
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_795_000_000);
    fs::File::options()
        .write(true)
        .open(log)
        .unwrap()
        .set_modified(old)
        .unwrap();
}

fn golden(name: &str, projects: &Path) -> String {
    fs::read_to_string(fixtures().join(name))
        .unwrap()
        .replace("{projects}", projects.to_str().unwrap())
}

/// Runs `factory stats digest <args>` and reads the digest its one line names.
fn digest(sandbox: &Sandbox, args: &[&str]) -> (String, String) {
    let mut argv = vec!["stats", "digest"];
    argv.extend(args);
    let run = sandbox.factory(&argv);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(run.stdout.lines().count(), 1, "{run:?}");
    let line = run.stdout.trim_end().to_owned();
    let path = line.rsplit(" → ").next().unwrap().to_owned();
    (line, fs::read_to_string(path).unwrap())
}

#[test]
fn a_digest_is_the_bun_tools_digest_of_the_same_logs() {
    let (sandbox, projects) = sessions();
    for (case, args) in CASES {
        let (_, text) = digest(&sandbox, args);
        assert_eq!(text, golden(&format!("{case}.txt"), &projects), "{case}");
    }
}

#[test]
fn a_json_digest_is_the_bun_tools_json() {
    let (sandbox, projects) = sessions();
    for (case, args) in CASES {
        let mut argv = vec!["stats", "digest", "--json"];
        argv.extend(*args);
        let run = sandbox.factory(&argv);
        assert_eq!(run.code, 0, "{case}: {run:?}");
        assert_eq!(run.stdout.lines().count(), 1, "{case}: {run:?}");
        let got: Value = serde_json::from_str(&run.stdout).unwrap();
        let want: Value =
            serde_json::from_str(&golden(&format!("{case}.json"), &projects)).unwrap();
        assert_eq!(got, want, "{case}");
    }
}

#[test]
fn a_digest_counts_no_synthetic_message_as_a_request() {
    let (sandbox, projects) = sessions();
    fs::write(
        projects.join("-tmp-demo/sess0002-repl.jsonl"),
        [
            r#"{"type":"assistant","timestamp":"2026-12-01T10:00:00.000Z","requestId":"r1","message":{"id":"m1","model":"claude-opus-5-5","usage":{"input_tokens":3,"output_tokens":5},"content":[]}}"#,
            r#"{"type":"assistant","timestamp":"2026-12-01T10:00:01.000Z","message":{"id":"m2","model":"<synthetic>","usage":{"input_tokens":0,"output_tokens":0},"content":[]}}"#,
        ]
        .join("\n"),
    )
    .unwrap();
    let (line, _) = digest(&sandbox, &["sess0002"]);
    assert!(
        line.starts_with("stats digest sess0002-repl: 1 requests, 0 tool calls"),
        "{line}"
    );
}

#[test]
fn a_digest_says_in_one_line_what_it_holds_and_where_it_is() {
    let (sandbox, _) = sessions();
    let (line, _) = digest(&sandbox, &["sess0001"]);
    let state = sandbox.path("state/factory/stats");
    assert_eq!(
        line,
        format!(
            "stats digest sess0001-aaaa: 3 requests, 12 tool calls, 3 errors, 2 subagents → {}",
            state.join("digest_sess0001-aaaa_summary.txt").display()
        )
    );
    let (line, _) = digest(&sandbox, &["sess0001", "--grep", "devlab (run|release)"]);
    assert!(
        line.starts_with("stats digest sess0001-aaaa: 5 matching calls → "),
        "{line}"
    );
    assert!(
        file_name(&line).starts_with("digest_sess0001-aaaa_grep~"),
        "{line}"
    );
    let (line, _) = digest(&sandbox, &["sess0001", "--polling"]);
    assert!(
        line.starts_with("stats digest sess0001-aaaa: 9 polls → "),
        "{line}"
    );
}

/// The file name a digest's one line names.
fn file_name(line: &str) -> &str {
    line.rsplit('/').next().unwrap()
}

#[test]
fn each_query_writes_its_own_file_and_the_same_query_the_same_file() {
    let (sandbox, projects) = sessions();
    let (first, _) = digest(&sandbox, &["sess0001", "--grep", "devlab (run|release)"]);
    let (second, second_text) = digest(&sandbox, &["sess0001", "--grep", "devlab"]);
    let path = |line: &str| line.rsplit(" → ").next().unwrap().to_owned();
    assert_ne!(path(&first), path(&second));
    assert_eq!(
        fs::read_to_string(path(&first)).unwrap(),
        golden("grep.txt", &projects)
    );
    assert_eq!(fs::read_to_string(path(&second)).unwrap(), second_text);
    let (again, _) = digest(&sandbox, &["sess0001", "--grep", "devlab (run|release)"]);
    assert_eq!(path(&again), path(&first));

    let names: Vec<String> = [
        &["sess0001", "--agent", "b2"][..],
        &["sess0001", "--agent", "b2y"],
        &["sess0001", "--from", "10:00", "--to", "10:00:03"],
        &["sess0001", "--from", "10:00", "--to", "10:00:04"],
        &["sess0001", "--from", "10:00"],
        &["sess0001", "--to", "10:00:03"],
        &["sess0001", "--grep", "devlab", "--agent", "b2y"],
        &["sess0001", "--polling"],
        &["sess0001", "--polling", "--agent", "main"],
    ]
    .iter()
    .map(|args| file_name(&digest(&sandbox, args).0).to_owned())
    .collect();
    let mut unique = names.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), names.len(), "{names:?}");
    assert!(names[0].ends_with("+b2.txt"), "{names:?}");
    assert!(names[1].ends_with("+b2y.txt"), "{names:?}");
    assert_eq!(names[7], "digest_sess0001-aaaa_polling.txt");
    assert_eq!(names[8], "digest_sess0001-aaaa_polling+main.txt");
    // A grep pattern or time range shows as a hash after `~`, a mark no agent name carries.
    for name in &names[2..7] {
        let hash = name.rsplit('~').next().unwrap().trim_end_matches(".txt");
        assert_eq!(hash.len(), 24, "{name}");
        assert!(hash.chars().all(|c| c.is_ascii_hexdigit()), "{name}");
    }
    assert!(names[6].contains("+b2y~"), "{names:?}");
}

#[test]
fn a_long_session_or_agent_name_still_fits_one_file_name() {
    let (sandbox, projects) = sessions();
    let demo = projects.join("-tmp-demo");
    let stem = "é".repeat(120);
    fs::copy(
        demo.join("sess0001-aaaa.jsonl"),
        demo.join(format!("{stem}.jsonl")),
    )
    .unwrap();
    let subagents = demo.join(format!("{stem}/subagents"));
    fs::create_dir_all(&subagents).unwrap();
    let long = |tail: &str| format!("{}{tail}", "a".repeat(220));
    for id in [long("1"), long("2")] {
        fs::copy(
            demo.join("sess0001-aaaa/subagents/agent-b2y.jsonl"),
            subagents.join(format!("agent-{id}.jsonl")),
        )
        .unwrap();
    }
    let session = demo.join(format!("{stem}.jsonl"));
    let session = session.to_str().unwrap();
    let mut names = Vec::new();
    for args in [
        vec![session],
        vec![session, "--agent", &long("1")],
        vec![session, "--agent", &long("2")],
    ] {
        let (line, _) = digest(&sandbox, &args);
        let name = file_name(&line).to_owned();
        assert!(name.len() <= 255, "{} bytes: {name}", name.len());
        names.push(name);
    }
    assert_ne!(names[1], names[2]);
}

#[test]
fn a_session_is_found_by_path_id_prefix_or_as_the_newest_of_the_working_directory() {
    let (sandbox, projects) = sessions();
    let file = projects.join("-tmp-demo/sess0001-aaaa.jsonl");
    let want = golden("summary.txt", &projects);
    for arg in [file.to_str().unwrap(), "sess0001-aaaa", "sess0001"] {
        assert_eq!(digest(&sandbox, &[arg]).1, want, "{arg}");
    }
    // No argument: the newest log of the project Claude Code names after the working directory.
    let work = sandbox.path("work.dir");
    fs::create_dir(&work).unwrap();
    let project: String = work
        .to_str()
        .unwrap()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    copy_tree(&projects.join("-tmp-demo"), &projects.join(&project));
    age(&projects.join(&project).join("sess0000-old.jsonl"));
    let run = sandbox.factory_in(&work, &["stats", "digest", "--subagents"]);
    assert_eq!(run.code, 0, "{run:?}");
    let path = run
        .stdout
        .trim_end()
        .rsplit(" → ")
        .next()
        .unwrap()
        .to_owned();
    assert!(fs::read_to_string(path).unwrap().contains("a1x"));
    // A folder named like a log is no session: the log beside it is the newest.
    fs::create_dir(projects.join(&project).join("zz-folder.jsonl")).unwrap();
    let run = sandbox.factory_in(&work, &["stats", "digest", "--subagents"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(
        run.stdout.contains("digest_sess0001-aaaa_subagents.txt"),
        "{run:?}"
    );
    let run = sandbox.factory(&["stats", "digest", "zz-folder"]);
    assert_eq!(run.code, 3, "{run:?}");
    let elsewhere = sandbox.path("home");
    let run = sandbox.factory_in(&elsewhere, &["stats", "digest"]);
    assert_eq!(run.code, 3, "{run:?}");
    assert_eq!(
        run.stderr,
        format!(
            "factory: no session log found in {}/-{}; name one by its id, an id prefix or its path\n",
            projects.display(),
            elsewhere.to_str().unwrap()[1..].replace(|c: char| !c.is_ascii_alphanumeric(), "-")
        )
    );
}

#[test]
fn a_digest_refuses_what_the_bun_tool_refused() {
    let (sandbox, _) = sessions();
    for (args, message) in [
        (
            &["sess0001", "--grep", "("][..],
            "--grep is not a regular expression: (",
        ),
        (
            &["sess0001", "--grep", "x", "--polling"][..],
            "one mode at a time: --grep, --from/--to, --polling or --subagents",
        ),
        (
            &["sess0001", "--from", "9am"][..],
            "times look like HH:MM or HH:MM:SS (UTC, as in the log): 9am",
        ),
        (
            &["sess0001", "--from", "11:00", "--to", "10:00"][..],
            "--from 11:00 is after --to 10:00",
        ),
        (
            &["sess0001", "--subagents", "--agent", "b2y"][..],
            "--subagents lists every subagent; --agent reads one (alone, or with --grep, --polling or --from/--to)",
        ),
        (
            &["sess0001", "--grep", "x", "--agent", "zzz"][..],
            "no subagent zzz in this session (try: factory stats digest sess0001 --subagents)",
        ),
    ] {
        let mut argv = vec!["stats", "digest"];
        argv.extend(args);
        let run = sandbox.factory(&argv);
        assert_eq!(run.code, 2, "{args:?}: {run:?}");
        assert_eq!(run.stderr, format!("factory: {message}\n"), "{args:?}");
    }
    let run = sandbox.factory(&["stats", "digest", "nosuchsession"]);
    assert_eq!(run.code, 3, "{run:?}");
    assert_eq!(
        run.stderr,
        format!(
            "factory: no session log found named nosuchsession under {}; name one by its id, an id prefix or its path\n",
            sandbox.path("home/.claude/projects").display()
        )
    );
}

/// A failing shell command a REPL script ran, and the script's own failure for it, as Claude Code
/// logs them: the command's call and result are virtual, and the script's error arrives as an event.
fn failure_in_a_script(script: &str, eval: u32, command: &str) -> Vec<Value> {
    let nested = format!("repl_{script}");
    let at = "2026-12-01T10:00:05.000Z";
    vec![
        json!({"type": "assistant", "timestamp": "2026-12-01T10:00:00.000Z", "requestId": script,
            "message": {"content": [{"type": "tool_use", "id": script, "name": "REPL", "input": {"code": "await $`x`"}}]}}),
        json!({"type": "assistant", "timestamp": at, "isVirtual": true,
            "message": {"content": [{"type": "tool_use", "id": nested, "name": "Bash", "input": {"command": command}}]}}),
        json!({"type": "user", "timestamp": at, "isVirtual": true,
            "message": {"content": [{"type": "tool_result", "tool_use_id": nested, "is_error": true, "isVirtual": true,
                "content": format!("Exit code 127\n{command}: command not found")}]}}),
        json!({"type": "user", "timestamp": at, "message": {"content": [{"type": "tool_result", "tool_use_id": script,
            "content": format!("<event kind=\"repl-eval\" at=\"{at}\" eval=\"{eval}\">\n<error>ShellError: Command failed with exit code 127</error>\n</event>")}]}}),
    ]
}

fn log_of(rows: &[Value]) -> String {
    rows.iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_digest_counts_the_errors_stats_errors_lists_failures_in_scripts_included() {
    let sandbox = Sandbox::new();
    let project = sandbox.path("home/.claude/projects/-tmp-demo");
    fs::create_dir_all(project.join("sess0003-err/subagents")).unwrap();
    let mut main = failure_in_a_script("s1", 1, "frobnicate");
    // A failed call of the session's own, and a search that matched nothing, which is noise.
    main.extend([
        json!({"type": "assistant", "timestamp": "2026-12-01T10:01:00.000Z", "requestId": "r2", "message": {"content": [
            {"type": "tool_use", "id": "b1", "name": "Read", "input": {"file_path": "/tmp/gone"}},
            {"type": "tool_use", "id": "b2", "name": "Bash", "input": {"command": "rg nothing"}}]}}),
        json!({"type": "user", "timestamp": "2026-12-01T10:01:01.000Z", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "b1", "is_error": true, "content": "File does not exist."},
            {"type": "tool_result", "tool_use_id": "b2", "is_error": true, "content": "Exit code 1"}]}}),
    ]);
    fs::write(project.join("sess0003-err.jsonl"), log_of(&main)).unwrap();
    // More subagents than a digest's section shows.
    for n in 1..=41 {
        fs::write(
            project.join(format!("sess0003-err/subagents/agent-c{n:02}.jsonl")),
            log_of(&failure_in_a_script("s2", 1, "defrobnicate")),
        )
        .unwrap();
    }

    let run = sandbox.factory(&["stats", "collect", "--no-gh"]);
    assert_eq!(run.code, 0, "{run:?}");
    let run = sandbox.factory(&[
        "stats",
        "errors",
        "--since",
        "2026-12-01",
        "--until",
        "2026-12-02",
        "--limit",
        "100",
    ]);
    assert_eq!(run.code, 0, "{run:?}");
    let listing = fs::read_to_string(run.stdout.trim_end().rsplit(" → ").next().unwrap()).unwrap();
    assert_eq!(listing.lines().count(), 43, "{listing}");

    let (line, text) = digest(&sandbox, &["sess0003"]);
    assert!(line.contains(" 43 errors, 41 subagents "), "{line}");
    let section = text.split("## Errors\n").nth(1).unwrap();
    let main_errors: Vec<&str> = section.split("\n\n").next().unwrap().lines().collect();
    assert_eq!(
        main_errors,
        [
            "- Bash  missing-command  Exit code 127 frobnicate: command not found",
            "- Read  missing-path  File does not exist.",
        ]
    );
    assert!(text.contains("## Subagents (41, 41 errors)"), "{text}");
    let sub = text.lines().find(|l| l.starts_with("c01 ")).unwrap();
    assert!(sub.contains("  1 errors (missing-command 1)  "), "{sub}");
    for row in main_errors
        .iter()
        .map(|l| &l[2..])
        .chain(["Bash  missing-command  Exit code 127 defrobnicate"])
    {
        assert!(listing.contains(row), "{row}\n{listing}");
    }
}

#[test]
fn a_digest_lists_a_message_queued_in_the_middle_of_a_turn_with_its_time() {
    let sandbox = Sandbox::new();
    let project = sandbox.path("home/.claude/projects/-tmp-demo");
    fs::create_dir_all(&project).unwrap();
    let queued = |at: &str, mode: &str, from: &str, prompt: Value| {
        json!({"type": "attachment", "timestamp": format!("2026-12-22T{at}.198Z"), "isSidechain": false,
            "attachment": {"type": "queued_command", "commandMode": mode, "origin": {"kind": from}, "prompt": prompt}})
    };
    let log = [
        json!({"type": "user", "timestamp": "2026-12-22T00:10:00.000Z", "message": {"content": "check the nightly"}}),
        queued(
            "00:12:57",
            "prompt",
            "human",
            json!("no need to look at\nthe nightly"),
        ),
        queued(
            "00:13:00",
            "task-notification",
            "task-notification",
            json!("<task-notification></task-notification>"),
        ),
        queued(
            "00:13:10",
            "prompt",
            "peer",
            json!("a sibling session says hi"),
        ),
        queued(
            "00:13:59",
            "prompt",
            "human",
            json!([{"type": "text", "text": "<pasted_content id=\"1\">the log</pasted_content>"}]),
        ),
    ];
    fs::write(project.join("sess0004-queued.jsonl"), log_of(&log)).unwrap();
    let (_, text) = digest(&sandbox, &["sess0004"]);
    let prompts = text
        .split("## User prompts\n")
        .nth(1)
        .unwrap()
        .split("\n\n")
        .next()
        .unwrap();
    assert_eq!(
        prompts,
        "- check the nightly\n\
         - 00:12:57  no need to look at the nightly\n\
         - 00:13:59  <pasted_content id=\"1\">the log</pasted_content>"
    );
}
