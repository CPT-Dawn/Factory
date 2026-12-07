//! `factory stats collect` and the daemon's own passes: factory-stats' collection, moved in.
//!
//! `fixtures/stats` holds one machine's worth of inputs: Claude session logs (the bun tool's
//! digest fixtures and the logs of its `sessions.test.ts`), Codex and agy review records (its
//! `codex.test.ts` stream and `agy.test.ts` result), a ledger, two repos as git bundles and gh's
//! listings. `collect.json` is what the bun tool's `factory-stats collect` wrote into the
//! metrics store for those inputs, table by table, the sandbox's path shown as `@ROOT@`.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use rusqlite::Connection;
use rusqlite::types::ValueRef;
use serde_json::{Map, Value, json};

use crate::support::Sandbox;
use crate::support::world::poll_until;

/// The moment every input file was last changed; a review's prompt, 100 s before.
const T: u64 = 1_795_400_000;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cli/fixtures/stats")
}

/// Copies `from` into `to`, the sandbox's root in place of `@ROOT@` in each file.
fn copy_tree(from: &Path, to: &Path, root: &str) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target, root);
        } else {
            let text = fs::read(entry.path()).unwrap();
            let text = String::from_utf8(text.clone())
                .map_or(text, |t| t.replace("@ROOT@", root).into_bytes());
            fs::write(&target, text).unwrap();
        }
    }
}

/// Sets the mtime of every file under `dir`: T, or T - 100 for a review's prompt.
fn touch_tree(dir: &Path) {
    if dir.is_file() {
        let prompt = dir.extension().is_some_and(|e| e == "prompt");
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(if prompt { T - 100 } else { T });
        fs::File::options()
            .write(true)
            .open(dir)
            .unwrap()
            .set_modified(at)
            .unwrap();
        return;
    }
    for entry in fs::read_dir(dir).unwrap() {
        touch_tree(&entry.unwrap().path());
    }
}

fn root(sandbox: &Sandbox) -> String {
    sandbox
        .path("")
        .to_str()
        .unwrap()
        .trim_end_matches('/')
        .to_owned()
}

fn metrics(sandbox: &Sandbox) -> PathBuf {
    sandbox.path("state/factory/metrics.db")
}

/// A sandbox laid out as the bun tool's run saw its machine: the logs under
/// ~/.claude/projects, the reviews and the ledger in the state dir, App and DotFiles under
/// ~/Kode, and a gh that knows App's runs and PRs and finds no GitHub remote for DotFiles.
fn machine(sandbox: &Sandbox) {
    let fx = fixtures();
    let root = root(sandbox);
    copy_tree(
        &fx.join("projects"),
        &sandbox.path("home/.claude/projects"),
        &root,
    );
    copy_tree(
        &fx.join("reviews"),
        &sandbox.path("state/factory/reviews"),
        &root,
    );
    fs::copy(
        fx.join("events.jsonl"),
        sandbox.path("state/factory/events.jsonl"),
    )
    .unwrap();
    touch_tree(&sandbox.path("home/.claude/projects"));
    touch_tree(&sandbox.path("state/factory/reviews"));
    touch_tree(&sandbox.path("state/factory/events.jsonl"));
    fs::create_dir_all(sandbox.path("home/Kode")).unwrap();
    for repo in ["App", "DotFiles"] {
        let bundle = fx.join(format!("{repo}.bundle"));
        sandbox.git(
            &sandbox.path("home/Kode"),
            &["clone", "-q", bundle.to_str().unwrap(), repo],
        );
    }
    fs::create_dir_all(sandbox.path("config/factory")).unwrap();
    fs::write(
        sandbox.path("config/factory/config.toml"),
        "[stats]\ngit_days = 100000\n",
    )
    .unwrap();
    sandbox.fake(
        "gh",
        &format!(
            "case \"$(basename \"$PWD\") $1 $2\" in\n\
             \"App run list\") cat '{runs}';;\n\
             \"App pr list\") cat '{prs}';;\n\
             *) echo 'no GitHub remote' >&2; exit 1;;\n\
             esac",
            runs = fx.join("gh-runs.json").display(),
            prs = fx.join("gh-prs.json").display(),
        ),
    );
}

/// Every table of the metrics store, as the bun tool's dump shows it.
fn dump(sandbox: &Sandbox) -> Value {
    let db = Connection::open(metrics(sandbox)).unwrap();
    let query = |sql: &str| -> Value {
        let mut stmt = db.prepare(sql).unwrap();
        let names: Vec<String> = stmt.column_names().map(str::to_owned).collect();
        let rows = stmt
            .query_map([], |row| {
                let mut object = Map::new();
                for (i, name) in names.iter().enumerate() {
                    let value = match row.get_ref(i).unwrap() {
                        ValueRef::Null => Value::Null,
                        ValueRef::Integer(n) => json!(n),
                        ValueRef::Real(f) => json!(f),
                        ValueRef::Text(t) => json!(String::from_utf8_lossy(t)),
                        ValueRef::Blob(_) => panic!("a blob in {sql}"),
                    };
                    object.insert(name.clone(), value);
                }
                Ok(Value::Object(object))
            })
            .unwrap();
        Value::Array(rows.map(Result::unwrap).collect())
    };
    let tables = json!({
        "sessions": query("SELECT * FROM sessions ORDER BY id"),
        "tool_stats": query("SELECT * FROM tool_stats ORDER BY session, tool"),
        "tool_errors": query("SELECT * FROM tool_errors ORDER BY session, rowid"),
        "events": query("SELECT * FROM events ORDER BY id"),
        "commits": query("SELECT * FROM commits ORDER BY repo, sha"),
        "ci_runs": query("SELECT * FROM ci_runs ORDER BY repo, id"),
        "prs": query("SELECT * FROM prs ORDER BY repo, number"),
        "meta": query("SELECT * FROM meta WHERE key != 'last_collect' ORDER BY key"),
    });
    let mut tables: Value =
        serde_json::from_str(&tables.to_string().replace(&root(sandbox), "@ROOT@")).unwrap();
    // A log that names the root is as long as it would be with the root written as @ROOT@, so
    // the size holds whatever the sandbox's path.
    for row in tables["sessions"].as_array_mut().unwrap() {
        let file = row["file"]
            .as_str()
            .unwrap()
            .replace("@ROOT@", &root(sandbox));
        let named = fs::read_to_string(file)
            .unwrap()
            .matches(&root(sandbox))
            .count();
        let size =
            row["size"].as_i64().unwrap() - (named * (root(sandbox).len() - "@ROOT@".len())) as i64;
        row["size"] = json!(size);
    }
    tables
}

fn golden() -> Value {
    serde_json::from_str(&fs::read_to_string(fixtures().join("collect.json")).unwrap()).unwrap()
}

/// Compares table by table, so a failure names the table that differs.
fn assert_rows(got: &Value, want: &Value) {
    for (table, rows) in want.as_object().unwrap() {
        assert_eq!(&got[table], rows, "table {table}");
    }
}

#[test]
fn a_pass_writes_the_rows_the_bun_tool_wrote_for_the_same_inputs() {
    let sandbox = Sandbox::new();
    machine(&sandbox);

    let out = sandbox.factory(&["stats", "collect"]);

    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{out:?}");
    assert_eq!(out.stdout_lines().len(), 1, "{out:?}");
    assert!(out.stdout.len() <= 201, "{out:?}");
    assert_rows(&dump(&sandbox), &golden());
}

#[test]
fn a_pass_counts_what_it_read_and_a_second_reads_only_what_changed() {
    let sandbox = Sandbox::new();
    machine(&sandbox);

    let first = sandbox.factory(&["stats", "collect", "--json"]);
    let second = sandbox.factory(&["stats", "collect", "--json"]);

    // The bun tool said: "10 session logs read; 2 Codex review streams; 2 agy reviews; 4 new
    // events; App: 5 commits, 2 CI runs, 2 PRs; DotFiles: 3 commits", then "0 session logs
    // read; 0 Codex review streams; 0 agy reviews; 0 new events" and the same repos.
    let repos = json!([
        {"name": "App", "commits": 5, "runs": 2, "prs": 2},
        {"name": "DotFiles", "commits": 3, "runs": null, "prs": null},
    ]);
    for (out, counts) in [(&first, [10, 2, 2, 4]), (&second, [0, 0, 0, 0])] {
        assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{out:?}");
        let mut got: Value = serde_json::from_str(&out.stdout).unwrap();
        got["repos"]
            .as_array_mut()
            .unwrap()
            .sort_by_key(|r| r["name"].as_str().unwrap().to_owned());
        assert_eq!(
            got,
            json!({"sessions": counts[0], "codex": counts[1], "agy": counts[2], "events": counts[3], "repos": repos}),
        );
    }
    assert_rows(&dump(&sandbox), &golden());
}

#[test]
fn no_gh_leaves_github_alone() {
    let sandbox = Sandbox::new();
    machine(&sandbox);

    let out = sandbox.factory(&["stats", "collect", "--no-gh"]);

    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{out:?}");
    assert!(sandbox.calls("gh").is_empty(), "{:?}", sandbox.calls("gh"));
    let got = dump(&sandbox);
    assert_eq!(got["ci_runs"], json!([]));
    assert_eq!(got["commits"], golden()["commits"]);
}

#[test]
fn the_daemon_collects_once_it_starts_and_again_an_hour_on() {
    let skew = PathBuf::from("clock-skew");
    let sandbox = Sandbox::new();
    let skew = sandbox.path(&skew);
    let sandbox = sandbox.env("FACTORY_CLOCK_SKEW_FILE", &skew);
    machine(&sandbox);

    let out = sandbox.factory(&["status"]);
    assert_eq!(out.code, 0, "{out:?}");
    let count = |sql: &str| -> i64 {
        Connection::open(metrics(&sandbox))
            .and_then(|db| db.query_row(sql, [], |r| r.get(0)))
            .unwrap_or(0)
    };
    let events = || count("SELECT count(*) FROM events");
    // A pass is over once it has marked its end.
    let ended = || count("SELECT count(*) FROM meta WHERE key = 'last_collect'") == 1;
    assert!(poll_until(ended), "no pass: {} events", events());
    assert_rows(&dump(&sandbox), &golden());

    let line = r#"{"ts":"2026-11-25T00:00:00.000Z","type":"review","label":"t2-r1"}"#;
    let mut ledger = fs::read_to_string(sandbox.path("state/factory/events.jsonl")).unwrap();
    ledger.push_str(line);
    ledger.push('\n');
    fs::write(sandbox.path("state/factory/events.jsonl"), ledger).unwrap();
    fs::write(&skew, "3700").unwrap();
    assert!(
        poll_until(|| events() == 5),
        "no second pass: {} events",
        events()
    );
}

/// A metrics store as `sql` leaves it, in the sandbox's state dir.
fn old_store(sandbox: &Sandbox, sql: &str) -> Connection {
    fs::create_dir_all(sandbox.path("state/factory")).unwrap();
    let db = Connection::open(metrics(sandbox)).unwrap();
    db.execute_batch(sql).unwrap();
    db
}

fn sizes(db: &Connection) -> Vec<(String, i64)> {
    let mut stmt = db
        .prepare("SELECT id, size FROM sessions ORDER BY id")
        .unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

// The bun tool's store.test.ts, at the binary's seam.
#[test]
fn a_store_from_before_agent_and_reviews_gains_them_and_its_claude_sessions_are_read_again() {
    let sandbox = Sandbox::new();
    let db = old_store(
        &sandbox,
        "CREATE TABLE sessions (id TEXT PRIMARY KEY, parent TEXT, file TEXT NOT NULL, size INTEGER NOT NULL, mtime INTEGER NOT NULL,
           kind TEXT NOT NULL, repo TEXT, cwd TEXT, branch TEXT, cc_version TEXT, model TEXT, effort TEXT, harness TEXT,
           started INTEGER, ended INTEGER, requests INTEGER, input INTEGER, cache_read INTEGER, cache_write INTEGER, output INTEGER,
           prompts INTEGER, interrupts INTEGER, rejections INTEGER, compactions INTEGER, tool_calls INTEGER, turn_ms INTEGER, skills TEXT);
         INSERT INTO sessions (id, file, size, mtime, kind) VALUES ('a', '/a.jsonl', 10, 1, 'lead'), ('codex/x', '/x.jsonl', 10, 1, 'codex');",
    );

    for _ in 0..2 {
        let out = sandbox.factory(&["stats", "collect", "--no-gh"]);
        assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{out:?}");
    }

    assert_eq!(
        sizes(&db),
        [("a".to_owned(), -1), ("codex/x".to_owned(), 10)]
    );
    let added: (Option<String>, Option<String>) = db
        .query_row(
            "SELECT agent, reviews FROM sessions WHERE id = 'a'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(added, (None, None));
}

#[test]
fn a_store_an_older_parser_wrote_has_its_claude_sessions_read_again_once() {
    let sandbox = Sandbox::new();
    let db = old_store(
        &sandbox,
        "CREATE TABLE sessions (id TEXT PRIMARY KEY, file TEXT NOT NULL, size INTEGER NOT NULL, mtime INTEGER NOT NULL, kind TEXT NOT NULL, agent TEXT, reviews TEXT);
         CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT);
         INSERT INTO meta (key, value) VALUES ('parser', '1');
         INSERT INTO sessions (id, file, size, mtime, kind) VALUES ('a', '/a.jsonl', 10, 1, 'subagent'), ('codex/x', '/x.jsonl', 10, 1, 'codex');",
    );

    let out = sandbox.factory(&["stats", "collect", "--no-gh"]);
    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{out:?}");
    assert_eq!(
        sizes(&db),
        [("a".to_owned(), -1), ("codex/x".to_owned(), 10)]
    );

    db.execute("UPDATE sessions SET size = 10", []).unwrap();
    let out = sandbox.factory(&["stats", "collect", "--no-gh"]);
    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{out:?}");
    assert_eq!(
        sizes(&db),
        [("a".to_owned(), 10), ("codex/x".to_owned(), 10)]
    );
    let parser: String = db
        .query_row("SELECT value FROM meta WHERE key = 'parser'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(parser, "5");
}

#[test]
fn a_store_that_cannot_be_written_fails_with_the_store_named() {
    let sandbox = Sandbox::new();
    fs::create_dir_all(sandbox.path("state/factory/metrics.db")).unwrap();

    let out = sandbox.factory(&["stats", "collect", "--no-gh"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    assert_eq!(out.stderr_lines().len(), 1, "{out:?}");
    assert!(
        out.stderr
            .starts_with("factory: cannot write the metrics store "),
        "{out:?}"
    );
    assert!(out.stderr.contains("metrics.db"), "{out:?}");
}
