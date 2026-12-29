//! `gantry stats collect` and the daemon's own passes: factory-stats' collection, moved in.
//!
//! `fixtures/stats` holds one machine's worth of inputs: Claude session logs (the bun tool's
//! digest fixtures and the logs of its `sessions.test.ts`), Codex and agy review records (its
//! `codex.test.ts` stream and `agy.test.ts` result), a ledger, two repos as git bundles and,
//! under `github`, App's runs and pull requests as GitHub's REST pages hold the ones the bun
//! tool's `gh run list` and `gh pr list` gave it. `collect.json` is what the bun tool's `factory-stats collect` wrote into the
//! metrics store for those inputs, table by table, the sandbox's path shown as `@ROOT@`.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use rusqlite::Connection;
use rusqlite::types::ValueRef;
use serde_json::{Map, Value, json};

use crate::support::seed;
use crate::support::world::poll_until;
use crate::support::{Sandbox, finish, spawn};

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
    sandbox.path("state/gantry/metrics.db")
}

/// A sandbox laid out as the bun tool's run saw its machine: the logs under
/// ~/.claude/projects, the reviews and the ledger in the state dir, App and DotFiles under
/// ~/Kode, and a gh that serves App's runs and PRs and finds no GitHub remote for DotFiles.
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
        &sandbox.path("state/gantry/reviews"),
        &root,
    );
    // Stands in for review.sh and Gantry builds before this one, which wrote the ledger.
    let ledger = fs::read_to_string(fx.join("events.jsonl")).unwrap();
    seed::rewrite_ledger(&sandbox.path("state/gantry/events.jsonl"), |_| ledger);
    touch_tree(&sandbox.path("home/.claude/projects"));
    touch_tree(&sandbox.path("state/gantry/reviews"));
    touch_tree(&sandbox.path("state/gantry/events.jsonl"));
    fs::create_dir_all(sandbox.path("home/Kode")).unwrap();
    for repo in ["App", "DotFiles"] {
        let bundle = fx.join(format!("{repo}.bundle"));
        sandbox.git(
            &sandbox.path("home/Kode"),
            &["clone", "-q", bundle.to_str().unwrap(), repo],
        );
    }
    fs::create_dir_all(sandbox.path("config/gantry")).unwrap();
    fs::write(
        sandbox.path("config/gantry/config.toml"),
        // The fixtures' files date from T: the daemon's prune leaves them be however long ago that is.
        "[stats]\ngit_days = 100000\n\n[prune]\nkeep_days = 100000\n",
    )
    .unwrap();
    copy_tree(&fx.join("github"), &sandbox.path("github"), &root);
    fake_github(sandbox);
}

/// A gh whose `gh api -i` serves the pages under the sandbox's `github/<parent>-<checkout>/`,
/// as `<listing>-<page>.json`, to the checkout `<parent>/<checkout>` (`Kode-App` for
/// ~/Kode/App): each with an ETag of its content, a 304 (and exit 1, as gh does) when asked with
/// that ETag, an empty page past the last file, and no GitHub remote for a checkout with no
/// folder.
pub fn fake_github(sandbox: &Sandbox) {
    sandbox.fake(
        "gh",
        &format!(
            r#"[ "$1 $2" = "api -i" ] || exit 2
if [ "$3" = -H ]; then sent="${{4#If-None-Match: }}"; path="$5"; else sent=; path="$3"; fi
case "$path" in
  */actions/runs\?*) listing=runs; empty='{{"total_count":0,"workflow_runs":[]}}';;
  */pulls\?*) listing=pulls; empty='[]';;
  *) exit 2;;
esac
checkout="$(basename "$(dirname "$PWD")")-$(basename "$PWD")"
printf '%s\t%s\t%s\n' "$checkout" "$path" "$sent" >> '{asked}'
repo="{pages}/$checkout"
[ -d "$repo" ] || {{ echo 'no git remotes found' >&2; exit 1; }}
page="$repo/$listing-${{path##*page=}}.json"
if [ -f "$page" ]; then body=$(cat "$page"); else body="$empty"; fi
tag="\"$(printf %s "$body" | cksum | cut -d' ' -f1)\""
if [ "$sent" = "$tag" ]; then
  printf 'HTTP/2.0 304 Not Modified\nEtag: %s\n\n' "$tag"
  echo 'gh: HTTP 304' >&2
  exit 1
fi
printf 'HTTP/2.0 200 OK\nEtag: %s\n\n%s' "$tag" "$body""#,
            pages = sandbox.path("github").display(),
            asked = sandbox.path("github-asked").display(),
        ),
    );
}

/// What the fake gh was asked for of `checkout` (`<parent>-<name>`), in order: each listing page, with the ETag sent.
fn github_asks(sandbox: &Sandbox, checkout: &str) -> Vec<(String, Option<String>)> {
    fs::read_to_string(sandbox.path("github-asked"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let mut fields = line.splitn(3, '\t');
            (fields.next()? == checkout).then_some(())?;
            let path = fields.next()?.to_owned();
            let sent = fields.next().filter(|s| !s.is_empty()).map(str::to_owned);
            Some((path, sent))
        })
        .collect()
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
        "prs": query("SELECT repo, number, branch, state, created, merged, closed FROM prs ORDER BY repo, number"),
        // The pass's own bookkeeping: its end, when each repo's CI was read, and GitHub's ETags.
        "meta": query("SELECT * FROM meta WHERE key NOT IN ('last_collect', 'defects_blamed') AND key NOT LIKE 'etag:%' AND key NOT LIKE 'ci_read:%' AND key NOT LIKE 'pulls_read:%' ORDER BY key"),
    });
    let mut tables: Value =
        serde_json::from_str(&tables.to_string().replace(&root(sandbox), "@ROOT@")).unwrap();
    // The ticket of a builder's brief is Gantry's own column.
    for row in tables["sessions"].as_array_mut().unwrap() {
        row.as_object_mut().unwrap().remove("ticket");
    }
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

    let out = sandbox.gantry(&["stats", "collect"]);

    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{out:?}");
    assert_eq!(out.stdout_lines().len(), 1, "{out:?}");
    assert!(out.stdout.len() <= 201, "{out:?}");
    assert_rows(&dump(&sandbox), &golden());
}

#[test]
fn a_pass_counts_what_it_read_and_a_second_reads_only_what_changed() {
    let sandbox = Sandbox::new();
    machine(&sandbox);

    let first = sandbox.gantry(&["stats", "collect", "--json"]);
    let second = sandbox.gantry(&["stats", "collect", "--json"]);

    // The bun tool said: "10 session logs read; 2 Codex review streams; 2 agy reviews; 4 new
    // events; App: 5 commits, 2 CI runs, 2 PRs; DotFiles: 3 commits", then "0 session logs
    // read; 0 Codex review streams; 0 agy reviews; 0 new events" and the same repos. GitHub's
    // pages are unchanged the second time, so no run or PR is read again.
    let repos = |runs: usize, prs: usize| {
        json!([
            {"name": "App", "commits": 5, "runs": runs, "prs": prs},
            {"name": "DotFiles", "commits": 3, "runs": null, "prs": null},
        ])
    };
    for (out, counts, repos) in [
        (&first, [10, 2, 2, 4], repos(2, 2)),
        (&second, [0, 0, 0, 0], repos(0, 0)),
    ] {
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
fn a_second_pass_asks_github_only_whether_its_pages_changed() {
    let sandbox = Sandbox::new();
    machine(&sandbox);
    let runs = "repos/{owner}/{repo}/actions/runs?per_page=100&page=1";
    let pulls = "repos/{owner}/{repo}/pulls?state=all&per_page=100&page=1";

    let first = sandbox.gantry(&["stats", "collect"]);
    let app = github_asks(&sandbox, "Kode-App");
    let dotfiles = github_asks(&sandbox, "Kode-DotFiles");
    let second = sandbox.gantry(&["stats", "collect"]);

    for out in [&first, &second] {
        assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{out:?}");
    }
    // App's pages once each, then each again with the ETag GitHub gave it, which GitHub (the
    // fake) answers with a 304: nothing is read again.
    let app_again = github_asks(&sandbox, "Kode-App")[app.len()..].to_vec();
    assert_eq!(app, [(runs.to_owned(), None), (pulls.to_owned(), None)]);
    assert_eq!(
        app_again
            .iter()
            .map(|(p, _)| p.as_str())
            .collect::<Vec<_>>(),
        [runs, pulls]
    );
    assert!(
        app_again
            .iter()
            .all(|(_, sent)| sent.as_deref().is_some_and(|s| s.starts_with('"'))),
        "{app_again:?}"
    );
    // DotFiles has no GitHub remote: its runs are asked for, unconditionally, and its PRs never.
    assert_eq!(dotfiles, [(runs.to_owned(), None)]);
    assert_eq!(
        github_asks(&sandbox, "Kode-DotFiles"),
        [(runs.to_owned(), None), (runs.to_owned(), None)]
    );
    assert_rows(&dump(&sandbox), &golden());
}

#[test]
fn a_full_page_leads_to_the_next_and_both_are_asked_again_by_etag() {
    let sandbox = Sandbox::new();
    machine(&sandbox);
    let run = |id: usize| {
        json!({"id": id, "name": "CI", "head_branch": "main", "head_sha": "a", "event": "push",
               "status": "completed", "conclusion": "success", "run_attempt": 1,
               "created_at": "2026-11-20T10:00:00Z"})
    };
    let page = |ids: std::ops::Range<usize>| {
        json!({"total_count": 101, "workflow_runs": ids.map(run).collect::<Vec<_>>()}).to_string()
    };
    fs::write(sandbox.path("github/Kode-App/runs-1.json"), page(1..101)).unwrap();
    fs::write(sandbox.path("github/Kode-App/runs-2.json"), page(101..102)).unwrap();
    let path =
        |page: usize| format!("repos/{{owner}}/{{repo}}/actions/runs?per_page=100&page={page}");
    let runs_asked = |from: usize| -> Vec<(String, bool)> {
        github_asks(&sandbox, "Kode-App")[from..]
            .iter()
            .filter(|(p, _)| p.contains("/actions/runs"))
            .map(|(p, tag)| (p.clone(), tag.is_some()))
            .collect()
    };

    let first = sandbox.gantry(&["stats", "collect", "--json"]);
    let asked = github_asks(&sandbox, "Kode-App").len();
    let second = sandbox.gantry(&["stats", "collect", "--json"]);

    let app_runs = |out: &crate::support::Run| -> Value {
        let got: Value = serde_json::from_str(&out.stdout).unwrap();
        got["repos"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == "App")
            .unwrap()["runs"]
            .clone()
    };
    assert_eq!(
        (app_runs(&first), app_runs(&second)),
        (json!(101), json!(0))
    );
    // Page 2 held one run, so the first pass stops there; the second asks both pages by ETag,
    // page 2 because the pass knows it, and stops where it has no ETag on record.
    assert_eq!(runs_asked(0)[..2], [(path(1), false), (path(2), false)]);
    assert_eq!(runs_asked(asked), [(path(1), true), (path(2), true)]);
    assert_eq!(dump(&sandbox)["ci_runs"].as_array().unwrap().len(), 101);
}

#[test]
fn a_page_that_cannot_be_read_is_asked_again_with_the_one_before_it() {
    let sandbox = Sandbox::new();
    machine(&sandbox);
    let pull = |id: usize| json!({"number": id, "state": "open", "head": {"ref": format!("b{id}")}, "created_at": "2026-11-20T10:00:00Z"});
    let page = |ids: std::ops::Range<usize>| Value::from(ids.map(pull).collect::<Vec<_>>());
    let file = |page: usize| sandbox.path(format!("github/Kode-App/pulls-{page}.json"));
    fs::write(file(1), page(1..101).to_string()).unwrap();
    fs::write(file(2), "<html>502</html>").unwrap();
    let read = || {
        let out = sandbox.gantry(&["stats", "collect"]);
        assert_eq!(out.code, 0, "{out:?}");
        let prs = dump(&sandbox)["prs"].as_array().unwrap().clone();
        prs.iter().filter(|pr| pr["repo"] == "App").count()
    };

    assert_eq!(read(), 100);
    fs::write(file(2), page(101..103).to_string()).unwrap();
    assert_eq!(read(), 102);
}

#[test]
fn two_checkouts_of_one_name_keep_their_own_etags() {
    let sandbox = Sandbox::new();
    machine(&sandbox);
    let bundle = fixtures().join("App.bundle");
    for parent in ["one", "two"] {
        fs::create_dir_all(sandbox.path(format!("home/{parent}"))).unwrap();
        sandbox.git(
            &sandbox.path(format!("home/{parent}")),
            &["clone", "-q", bundle.to_str().unwrap(), "App"],
        );
    }
    copy_tree(
        &sandbox.path("github/Kode-App"),
        &sandbox.path("github/one-App"),
        "",
    );
    // Another GitHub repo: its first page holds one run, so its ETag is another.
    fs::create_dir_all(sandbox.path("github/two-App")).unwrap();
    fs::write(
        sandbox.path("github/two-App/runs-1.json"),
        json!({"total_count": 1, "workflow_runs": [{"id": 7001, "name": "CI", "status": "completed",
               "conclusion": "success", "created_at": "2026-11-20T10:00:00Z"}]})
        .to_string(),
    )
    .unwrap();
    fs::write(
        sandbox.path("config/gantry/config.toml"),
        "[stats]\nrepos = [\"~/one/App\", \"~/two/App\"]\ngit_days = 100000\n",
    )
    .unwrap();
    let runs = |out: &crate::support::Run| -> Vec<Value> {
        let got: Value = serde_json::from_str(&out.stdout).unwrap();
        got["repos"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["runs"].clone())
            .collect()
    };

    let first = sandbox.gantry(&["stats", "collect", "--json"]);
    let second = sandbox.gantry(&["stats", "collect", "--json"]);

    let mut got = runs(&first);
    got.sort_by_key(Value::to_string);
    assert_eq!(got, [json!(1), json!(2)], "{first:?}");
    // Each asks with its own ETag the second time, and GitHub has nothing new for either.
    assert_eq!(runs(&second), [json!(0), json!(0)], "{second:?}");
    for checkout in ["one-App", "two-App"] {
        let asked = github_asks(&sandbox, checkout);
        assert_eq!(asked.len(), 4, "{checkout}: {asked:?}");
        assert!(
            asked[2..].iter().all(|(_, sent)| sent.is_some()),
            "{checkout}: {asked:?}"
        );
    }
}

#[test]
fn no_gh_leaves_github_alone() {
    let sandbox = Sandbox::new();
    machine(&sandbox);

    let out = sandbox.gantry(&["stats", "collect", "--no-gh"]);

    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{out:?}");
    assert!(sandbox.calls("gh").is_empty(), "{:?}", sandbox.calls("gh"));
    let got = dump(&sandbox);
    assert_eq!(got["ci_runs"], json!([]));
    assert_eq!(got["commits"], golden()["commits"]);
}

#[test]
fn a_daemon_in_a_test_sandbox_runs_no_stats_pass_unless_the_test_asks_for_one() {
    // Both machines have what a pass reads; only the second asks for passes.
    let off = Sandbox::new();
    let on = Sandbox::new().env("GANTRY_STATS_PASSES", "on");
    // Thursday 2026-11-26: the last finished week, 2026-W47, holds the machine's sessions.
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    let skew = |sandbox: Sandbox| {
        let file = sandbox.path("clock-skew");
        fs::write(&file, format!("{}", 1_795_464_000.0 - now)).unwrap();
        sandbox.env("GANTRY_CLOCK_SKEW_FILE", &file)
    };
    let (off, on) = (skew(off), skew(on));
    for sandbox in [&off, &on] {
        machine(sandbox);
        // A pass ends by posting that week's scorecard.
        sandbox.fake("notify-send", "exit 0");
    }

    // A status answered is the daemon's readiness: its passes are spawned before it answers.
    for sandbox in [&off, &on] {
        let out = sandbox.gantry(&["status"]);
        assert_eq!(out.code, 0, "{out:?}");
    }
    // The pass the second daemon ran is over; the first one's would have ended about as soon.
    assert!(
        poll_until(|| on.calls("notify-send").len() == 1),
        "the daemon asked for passes ran none"
    );

    assert!(off.calls("notify-send").is_empty(), "a stats pass ran");
    assert!(!metrics(&off).exists(), "a stats pass ran");
    assert!(off.calls("gh").is_empty(), "{:?}", off.calls("gh"));
    // With passes on or off, the daemon says the same about them as it starts: nothing. Its
    // other lines (herdr, adb) come on their own clocks, so only the stats lines are compared.
    let said = |sandbox: &Sandbox| -> Vec<String> {
        fs::read_to_string(sandbox.path("run/gantry/daemon.log"))
            .unwrap_or_default()
            .lines()
            .filter(|line| line.starts_with("gantry: stats"))
            .map(str::to_owned)
            .collect()
    };
    assert_eq!(said(&off), said(&on));
    assert_eq!(said(&off), Vec::<String>::new());
}

#[test]
fn the_daemon_collects_once_it_starts_and_again_an_hour_on() {
    let skew = PathBuf::from("clock-skew");
    let sandbox = Sandbox::new().env("GANTRY_STATS_PASSES", "on");
    let skew = sandbox.path(&skew);
    let sandbox = sandbox
        .env("GANTRY_CLOCK_SKEW_FILE", &skew)
        .env("GANTRY_LOOK_MS", "200");
    machine(&sandbox);

    let out = sandbox.gantry(&["status"]);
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
    // Stands in for review.sh, which appends a review to the ledger between two passes.
    seed::rewrite_ledger(&sandbox.path("state/gantry/events.jsonl"), |ledger| {
        format!("{ledger}{line}\n")
    });
    fs::write(&skew, "3700").unwrap();
    assert!(
        poll_until(|| events() == 5),
        "no second pass: {} events",
        events()
    );
}

/// A metrics store as `sql` leaves it, in the sandbox's state dir, and a connection to read it.
fn old_store(sandbox: &Sandbox, sql: &str) -> Connection {
    // Stands in for factory-stats, the bun tool, which made the store before this build did.
    seed::write(&metrics(sandbox), sql);
    Connection::open(metrics(sandbox)).unwrap()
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
fn a_store_from_before_agent_reviews_and_usage_gains_them_and_its_claude_sessions_are_read_again() {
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
        let out = sandbox.gantry(&["stats", "collect", "--no-gh"]);
        assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{out:?}");
    }

    assert_eq!(
        sizes(&db),
        [("a".to_owned(), -1), ("codex/x".to_owned(), 10)]
    );
    let added: (Option<String>, Option<String>, Option<String>) = db
        .query_row(
            "SELECT agent, reviews, usage FROM sessions WHERE id = 'a'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(added, (None, None, None));
}

#[test]
fn a_store_an_older_parser_wrote_has_its_claude_sessions_read_again_once() {
    let sandbox = Sandbox::new();
    let db = old_store(
        &sandbox,
        "CREATE TABLE sessions (id TEXT PRIMARY KEY, parent TEXT, file TEXT NOT NULL, size INTEGER NOT NULL, mtime INTEGER NOT NULL,
           kind TEXT NOT NULL, repo TEXT, branch TEXT, model TEXT, effort TEXT, started INTEGER, ended INTEGER,
           input INTEGER, cache_read INTEGER, cache_write INTEGER, output INTEGER, agent TEXT, reviews TEXT);
         CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT);
         INSERT INTO meta (key, value) VALUES ('parser', '1');
         INSERT INTO sessions (id, file, size, mtime, kind) VALUES ('a', '/a.jsonl', 10, 1, 'subagent'), ('codex/x', '/x.jsonl', 10, 1, 'codex');",
    );

    let out = sandbox.gantry(&["stats", "collect", "--no-gh"]);
    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{out:?}");
    assert_eq!(
        sizes(&db),
        [("a".to_owned(), -1), ("codex/x".to_owned(), 10)]
    );

    // Stands in for a pass of factory-stats, the bun tool, which shares the store: it records
    // the log as read at its old size.
    seed::write_with(&metrics(&sandbox), "UPDATE sessions SET size = 10", []);
    let out = sandbox.gantry(&["stats", "collect", "--no-gh"]);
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
    assert_eq!(parser, "7");
}

/// A session log `id` under the sandbox's projects, started in `cwd`, with one prompt for each
/// time it is written to.
fn log_in(sandbox: &Sandbox, id: &str, cwd: &str) {
    let dir = sandbox.path("home/.claude/projects/p");
    fs::create_dir_all(&dir).unwrap();
    let line = json!({"type": "user", "cwd": cwd, "timestamp": "2026-11-20T10:00:00Z",
                      "message": {"role": "user", "content": "go"}});
    let file = dir.join(format!("{id}.jsonl"));
    let before = fs::read_to_string(&file).unwrap_or_default();
    fs::write(file, format!("{before}{line}\n")).unwrap();
}

#[test]
fn a_pass_reads_each_checkouts_own_history_whatever_git_dir_it_inherited() {
    let sandbox = Sandbox::new();
    let shop = sandbox.kode_repo("shop", "https://github.com/CPT-Dawn/shop.git");
    sandbox.git(
        &shop,
        &["commit", "-q", "--allow-empty", "-m", "chore: one"],
    );
    // Two commits on main, in a repo no pass watches, as a git hook's GIT_DIR would name it.
    let elsewhere = sandbox.repo();
    sandbox.git(&elsewhere, &["branch", "-q", "-f", "main", "work"]);
    let mut cmd = sandbox.gantry_command(&["stats", "collect", "--no-gh", "--json"]);
    cmd.env("GIT_DIR", elsewhere.join(".git"));

    let out = finish(spawn(cmd));

    assert_eq!(out.code, 0, "{out:?}");
    let got: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(got["repos"][0]["name"], "shop", "{got}");
    assert_eq!(got["repos"][0]["commits"], 1, "{got}");
}

#[test]
fn a_bare_tilde_in_the_config_is_the_home_directory() {
    let sandbox = Sandbox::new();
    let shop = sandbox.path("home/shop");
    fs::create_dir_all(&shop).unwrap();
    sandbox.git(&shop, &["init", "-q", "-b", "main"]);
    sandbox.git(
        &shop,
        &["commit", "-q", "--allow-empty", "-m", "chore: one"],
    );
    let config = sandbox.path("config/gantry");
    fs::create_dir_all(&config).unwrap();
    fs::write(config.join("config.toml"), "[stats]\nkode_dir = \"~\"\n").unwrap();

    let out = sandbox.gantry(&["stats", "collect", "--no-gh", "--json"]);

    assert_eq!(out.code, 0, "{out:?}");
    let got: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(got["repos"][0]["name"], "shop", "{got}");
}

#[test]
fn a_session_keeps_its_repo_once_its_worktree_is_gone() {
    let sandbox = Sandbox::new();
    let root = root(&sandbox);
    let bundle = fixtures().join("App.bundle");
    sandbox.git(
        &sandbox.path(""),
        &["clone", "-q", bundle.to_str().unwrap(), "App"],
    );
    // A worktree whose path names no repo, and two whose path does, gone before any pass.
    let away = format!("{root}/away/scratch");
    sandbox.git(
        &sandbox.path("App"),
        &["worktree", "add", "-q", "-b", "away", &away],
    );
    let claude = format!("{root}/Demo/.claude/worktrees/agent-1");
    let herdr = format!("{root}/.herdr/worktrees/Demo/t9/src");
    let plain = format!("{root}/gone/plain");
    let logs = [
        ("away", &away),
        ("claude", &claude),
        ("herdr", &herdr),
        ("plain", &plain),
    ];
    let pass = || {
        let out = sandbox.gantry(&["stats", "collect", "--no-gh"]);
        assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{out:?}");
        let day = ["--since", "2026-11-20", "--until", "2026-11-21"];
        let out = sandbox.gantry(&[&["stats", "sessions"][..], &day].concat());
        assert_eq!(out.code, 0, "{out:?}");
        let table = out.stdout.trim_end().rsplit(" → ").next().unwrap();
        let mut sessions: Vec<(String, String)> = fs::read_to_string(table)
            .unwrap()
            .lines()
            .skip(1)
            .map(|row| {
                // When it started, its id, its kind and its repo come first.
                let columns: Vec<&str> = row.split_whitespace().collect();
                (columns[1].to_owned(), columns[3].to_owned())
            })
            .collect();
        sessions.sort();
        sessions
    };
    let want = [
        ("away", "App"),
        ("claude", "Demo"),
        ("herdr", "Demo"),
        ("plain", "plain"),
    ]
    .map(|(id, repo)| (id.to_owned(), repo.to_owned()));

    for (id, cwd) in logs {
        log_in(&sandbox, id, cwd);
    }
    assert_eq!(pass(), want);

    sandbox.git(&sandbox.path("App"), &["worktree", "remove", &away]);
    // Stands in for a pass of an earlier gantry, which stored the gone folder's name.
    seed::write_with(
        &metrics(&sandbox),
        "UPDATE sessions SET repo = 'agent-1' WHERE id = 'claude'",
        [],
    );
    for (id, cwd) in logs {
        log_in(&sandbox, id, cwd);
    }
    assert_eq!(pass(), want);
}

#[test]
fn a_store_that_cannot_be_written_fails_with_the_store_named() {
    let sandbox = Sandbox::new();
    fs::create_dir_all(sandbox.path("state/gantry/metrics.db")).unwrap();

    let out = sandbox.gantry(&["stats", "collect", "--no-gh"]);

    assert_eq!(out.code, 3, "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    assert_eq!(out.stderr_lines().len(), 1, "{out:?}");
    assert!(
        out.stderr
            .starts_with("gantry: cannot write the metrics store "),
        "{out:?}"
    );
    assert!(out.stderr.contains("metrics.db"), "{out:?}");
}
