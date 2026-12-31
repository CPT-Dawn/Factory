//! `gantry stats defects`: the fixes that replaced a ticket's lines, found by blame in made-up repos,
//! and the one question to a small model that settles each pair.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::support::world::poll_until;
use crate::support::{Sandbox, stop_daemon};

/// The session that leads the tickets.
const LEAD: &str = "lead-b";

/// Six source lines a ticket wrote.
const FARE: &str = "export function fare(stops: number) {
  const base = 10;
  const perStop = 3;
  const total = base + perStop * stops - 1;
  const capped = Math.min(total, 40);
  const rounded = Math.floor(capped);
  return rounded;
}
";

/// [`FARE`] with three of its lines put right.
const FARE_FIXED: &str = "export function fare(stops: number) {
  const base = 10;
  const perStop = 3;
  const total = base + perStop * stops;
  const capped = Math.min(total, 50);
  const rounded = Math.ceil(capped);
  return rounded;
}
";

/// A made-up repo in `~/Kode`, on main with one commit.
struct App<'a> {
    sandbox: &'a Sandbox,
    dir: PathBuf,
}

impl<'a> App<'a> {
    fn new(sandbox: &'a Sandbox) -> App<'a> {
        let dir = sandbox.kode_repo("App", "https://example.invalid/App.git");
        let app = App { sandbox, dir };
        app.commit("chore: start", &[("README.md", "# App\n")]);
        app
    }

    /// Commits `files` as they are now to be, an empty text for one that goes: the commit's hash.
    fn commit(&self, message: &str, files: &[(&str, &str)]) -> String {
        for (name, text) in files {
            let path = self.dir.join(name);
            if text.is_empty() {
                fs::remove_file(path).unwrap();
            } else {
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, text).unwrap();
            }
        }
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn git(&self, args: &[&str]) -> String {
        self.sandbox.git(&self.dir, args).trim().to_owned()
    }

    /// Logs the review `label` of `base` to `head`, as `gantry review` does.
    fn reviewed(&self, label: &str, base: &str, head: &str) {
        let fields = [
            "repo=App".to_owned(),
            format!("label={label}"),
            format!("base_commit={base}"),
            format!("head={head}"),
            format!("session={LEAD}"),
        ];
        let mut args = vec!["log", "review"];
        args.extend(fields.iter().map(String::as_str));
        let out = self.sandbox.gantry(&args);
        assert_eq!(out.code, 0, "{out:?}");
    }

    /// Ticket t1 draws a setting for its builder and writes `files` in one reviewed commit.
    fn ticket(&self, files: &[(&str, &str)]) -> String {
        self.drew(1, LEAD);
        let base = self.git(&["rev-parse", "HEAD"]);
        let head = self.commit("feat: count the fare\n\nRefs #1", files);
        self.reviewed("t1-r1", &base, &head);
        head
    }

    /// Logs that ticket t`number` of `lead`'s drew a setting, as `gantry trial pick` does.
    fn drew(&self, number: u32, lead: &str) {
        let ticket = format!("ticket=acme/App#{number}");
        let lead = format!("session={lead}");
        let out = self.sandbox.gantry(&[
            "log",
            "trial-draw",
            "repo=App",
            &ticket,
            &lead,
            "role=builder",
            "tier=standard",
            "outcome=drawn",
            "trial=claude:opus:medium vs claude:sonnet:high",
            "setting=claude:sonnet:high",
            "probability=0.5",
        ]);
        assert_eq!(out.code, 0, "{out:?}");
    }

    /// The pairs a stats pass finds.
    fn pairs(&self) -> Vec<Value> {
        let out = self.sandbox.gantry(&["stats", "collect", "--no-gh"]);
        assert_eq!(out.code, 0, "{out:?}");
        listed(self.sandbox)
    }
}

fn listed(sandbox: &Sandbox) -> Vec<Value> {
    let out = sandbox.gantry(&["--json", "stats", "defects"]);
    assert_eq!(out.code, 0, "{out:?}");
    let json: Value = serde_json::from_str(&out.stdout).unwrap();
    json["pairs"].as_array().unwrap().clone()
}

#[test]
fn a_later_fix_is_paired_with_the_ticket_whose_lines_it_replaced() {
    let sandbox = Sandbox::new();
    let app = App::new(&sandbox);
    let origin = app.ticket(&[("src/fare.ts", FARE)]);
    let fix = app.commit("fix: charge the whole fare", &[("src/fare.ts", FARE_FIXED)]);

    let pairs = app.pairs();

    assert_eq!(pairs.len(), 1, "{pairs:?}");
    let pair = &pairs[0];
    assert_eq!(pair["pair"], format!("{}-t1", &fix[..9]));
    assert_eq!(pair["repo"], "App");
    assert_eq!(pair["ticket"], "t1");
    assert_eq!(pair["origin"], origin);
    assert_eq!(pair["fix"], fix);
    assert_eq!(pair["state"], "waiting");
    assert_eq!(
        (&pair["lines"], &pair["removed"], &pair["added"]),
        (&3.into(), &3.into(), &3.into())
    );
    // The line names a file that shows both commits.
    let out = sandbox.gantry(&["stats", "defects"]);
    assert_eq!(out.code, 0, "{out:?}");
    let file = out.stdout.trim().rsplit(" → ").next().unwrap().to_owned();
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains(&origin) && text.contains(&fix), "{text}");
}

#[test]
fn a_fix_that_replaces_too_few_of_a_tickets_lines_is_no_pair() {
    let sandbox = Sandbox::new();
    let app = App::new(&sandbox);
    app.ticket(&[("src/fare.ts", FARE)]);
    let old: String = (0..4).map(|n| format!("const old{n} = {n};\n")).collect();
    app.commit("feat: from before the tickets", &[("src/old.ts", &old)]);
    // Two of the ticket's lines.
    let two = FARE_FIXED.replace("ceil", "floor");
    app.commit("fix: two lines", &[("src/fare.ts", &two)]);
    // Three of the ticket's lines, beside four of no ticket's.
    let three = two
        .replace("10", "11")
        .replace("50", "60")
        .replace("floor", "ceil");
    let new = old.replace("= ", "= 1");
    app.commit(
        "fix: under half",
        &[("src/fare.ts", &three), ("src/old.ts", &new)],
    );
    // Three lines, with 81 new ones.
    let long: String = (0..81).map(|n| format!("const step{n} = {n};\n")).collect();
    let more = three
        .replace("11", "12")
        .replace("60", "70")
        .replace("ceil", "round");
    app.commit(
        "fix: a rewrite",
        &[("src/fare.ts", &more), ("src/steps.ts", &long)],
    );
    // Three lines in a commit that is no fix.
    app.commit("feat: a new fare", &[("src/fare.ts", FARE)]);

    assert_eq!(app.pairs(), Vec::<Value>::new());
}

#[test]
fn a_fix_inside_its_own_ticket_is_no_pair() {
    let sandbox = Sandbox::new();
    let app = App::new(&sandbox);
    app.ticket(&[("src/fare.ts", FARE)]);
    // By its message.
    app.commit(
        "fix: what the review found\n\nRefs #1",
        &[("src/fare.ts", FARE_FIXED)],
    );
    // By the review that covered it, its message naming nothing.
    let base = app.git(&["rev-parse", "HEAD"]);
    app.commit("feat: the way back", &[("src/back.ts", FARE)]);
    let head = app.commit("fix: the way back", &[("src/back.ts", FARE_FIXED)]);
    app.reviewed("t2-r1", &base, &head);
    // By the branch it is on, after the last review.
    app.git(&["checkout", "-q", "-b", "t3"]);
    let base = app.git(&["rev-parse", "HEAD"]);
    let head = app.commit("feat: the night fare", &[("src/night.ts", FARE)]);
    app.reviewed("t3-r1", &base, &head);
    app.commit("fix: the night fare", &[("src/night.ts", FARE_FIXED)]);
    app.git(&["checkout", "-q", "main"]);
    app.git(&["merge", "-q", "--no-ff", "-m", "feat: nights", "t3"]);

    assert_eq!(app.pairs(), Vec::<Value>::new());
}

#[test]
fn moved_code_counts_for_its_first_writer_and_not_as_replaced() {
    let sandbox = Sandbox::new();
    let app = App::new(&sandbox);
    let origin = app.ticket(&[("src/fare.ts", FARE)]);
    // A fix that moves the ticket's lines replaces none of them.
    app.commit(
        "fix: the fare has a home of its own",
        &[("src/fare.ts", "export {};\n"), ("lib/fare.ts", FARE)],
    );
    assert_eq!(app.pairs(), Vec::<Value>::new());
    // The next ticket moves them, indented, into a file of its own.
    let base = app.git(&["rev-parse", "HEAD"]);
    let indented = |text: &str| {
        let lines: String = text.lines().map(|line| format!("  {line}\n")).collect();
        format!("namespace Fares {{\n{lines}}}\n")
    };
    let head = app.commit(
        "refactor: one namespace\n\nRefs #2",
        &[("lib/fare.ts", ""), ("lib/fares.ts", &indented(FARE))],
    );
    app.reviewed("t2-r1", &base, &head);
    app.commit(
        "fix: whole fares",
        &[("lib/fares.ts", &indented(FARE_FIXED))],
    );

    // The day after, when fixes are blamed again.
    let skew = sandbox.path("skew");
    fs::write(&skew, "90000").unwrap();
    let out = crate::support::run({
        let mut cmd = sandbox.gantry_command(&["stats", "collect", "--no-gh"]);
        cmd.env("GANTRY_CLOCK_SKEW_FILE", &skew);
        cmd
    });
    assert_eq!(out.code, 0, "{out:?}");
    let pairs = listed(&sandbox);
    assert_eq!(pairs.len(), 1, "{pairs:?}");
    assert_eq!(pairs[0]["ticket"], "t1");
    assert_eq!(pairs[0]["origin"], origin);
}

#[test]
fn tests_and_docs_are_no_source_lines() {
    let sandbox = Sandbox::new();
    let app = App::new(&sandbox);
    let inline =
        |text: &str| format!("pub fn one() {{}}\n\n#[cfg(test)]\nmod tests {{\n{text}}}\n");
    let files = [
        "test/fare.ts",
        "src/fare.test.ts",
        "e2e/.maestro/fare.yaml",
        "docs/fare.ts",
        "README.md",
        "bun.lock",
        "src/en.json",
    ];
    let all = |text: &str| -> Vec<(&str, String)> {
        let mut all: Vec<_> = files.iter().map(|name| (*name, text.to_owned())).collect();
        all.push(("src/lib.rs", inline(text)));
        all
    };
    let write = |message: &str, text: &str| {
        let all = all(text);
        let files: Vec<(&str, &str)> = all.iter().map(|(name, text)| (*name, &**text)).collect();
        app.commit(message, &files)
    };
    let base = app.git(&["rev-parse", "HEAD"]);
    let head = write("feat: words\n\nRefs #1", FARE);
    app.reviewed("t1-r1", &base, &head);
    write("fix: better words", FARE_FIXED);

    assert_eq!(app.pairs(), Vec::<Value>::new());
}

#[test]
fn a_repo_reached_by_its_old_name_too_is_read_once_with_the_reviews_of_both() {
    let sandbox = Sandbox::new();
    let app = App::new(&sandbox);
    app.ticket(&[("src/fare.ts", FARE)]);
    app.commit("fix: whole fares", &[("src/fare.ts", FARE_FIXED)]);
    // The repo was renamed after its reviews were logged, and left a link.
    let kode = sandbox.path("home/Kode");
    fs::rename(kode.join("App"), kode.join("Bus")).unwrap();
    std::os::unix::fs::symlink("Bus", kode.join("App")).unwrap();

    let pairs = app.pairs();

    assert_eq!(pairs.len(), 1, "{pairs:?}");
    assert_eq!(pairs[0]["repo"], "Bus");
}

#[test]
fn a_renamed_repo_with_no_link_left_keeps_the_reviews_of_its_old_name() {
    let sandbox = Sandbox::new();
    let app = App::new(&sandbox);
    app.ticket(&[("src/fare.ts", FARE)]);
    app.commit("fix: whole fares", &[("src/fare.ts", FARE_FIXED)]);
    let kode = sandbox.path("home/Kode");
    fs::rename(kode.join("App"), kode.join("Bus")).unwrap();
    let config = sandbox.path("config/gantry");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("config.toml"),
        "[stats.renamed]\nApp = \"Bus\"\n",
    )
    .unwrap();

    let pairs = app.pairs();

    assert_eq!(pairs.len(), 1, "{pairs:?}");
    assert_eq!(pairs[0]["repo"], "Bus");
}

/// A sandbox whose daemon runs stats passes on the test's clock, and that clock's file.
fn passing() -> (Sandbox, PathBuf) {
    let sandbox = Sandbox::new();
    let skew = sandbox.path("skew");
    let sandbox = sandbox
        .env("GANTRY_CLOCK_SKEW_FILE", &skew)
        .env("GANTRY_LOOK_MS", "100");
    // A pass ends by posting the week's scorecard, and reads GitHub.
    sandbox.fake("notify-send", "exit 0");
    sandbox.fake("gh", "exit 1");
    (sandbox, skew)
}

/// Starts the daemon with its stats passes on, in place of the one the reviews were logged through.
fn start_passes(sandbox: Sandbox) -> Sandbox {
    stop_daemon(&sandbox);
    let sandbox = sandbox.env("GANTRY_STATS_PASSES", "on");
    let out = sandbox.gantry(&["status"]);
    assert_eq!(out.code, 0, "{out:?}");
    sandbox
}

/// Moves the clock on by two hours, one pass each. The passes run one after the other, so once the
/// second reads GitHub, the first is over with the questions it had.
fn a_pass_goes_by(sandbox: &Sandbox, skew: &Path) {
    let reads = || {
        let calls = sandbox.calls("gh");
        let listing = |arg: &String| arg.starts_with("repos/{owner}/{repo}/actions/runs?");
        calls.iter().filter(|call| call.iter().any(listing)).count()
    };
    for ahead in ["3700", "7400"] {
        let before = reads();
        fs::write(skew, ahead).unwrap();
        assert!(poll_until(|| reads() > before), "no pass at {ahead} s");
    }
}

fn unix_now() -> i64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    i64::try_from(since.unwrap().as_secs()).unwrap()
}

/// A fake claude that answers `reply`, as `claude -p --output-format json` prints it.
fn replies(sandbox: &Sandbox, reply: &str) {
    let result = serde_json::json!({"type": "result", "is_error": false, "result": reply});
    let kept = sandbox.path("question");
    sandbox.fake(
        "claude",
        &format!("cat > '{}'\nprintf '%s' '{result}'", kept.display()),
    );
}

#[test]
fn one_question_to_a_small_model_settles_a_pair() {
    let (sandbox, _) = passing();
    replies(
        &sandbox,
        "DEFECT: yes\nVISIBLE: no\nWHY: The fare was one short.",
    );
    let app = App::new(&sandbox);
    app.ticket(&[("src/fare.ts", FARE)]);
    app.commit("fix: whole fares", &[("src/fare.ts", FARE_FIXED)]);
    let sandbox = start_passes(sandbox);

    assert!(
        poll_until(|| listed(&sandbox).iter().any(|p| p["state"] != "waiting")),
        "{:?}",
        listed(&sandbox)
    );

    let pair = &listed(&sandbox)[0];
    assert_eq!(pair["state"], "confirmed");
    assert_eq!(pair["visible"], false);
    assert_eq!(pair["why"], "The fare was one short.");
    let calls = sandbox.calls("claude");
    assert_eq!(calls.len(), 1, "{calls:?}");
    let model = calls[0].iter().position(|arg| arg == "--model").unwrap();
    assert_eq!(calls[0][model + 1], "haiku");
    // The question holds both commits.
    let asked = fs::read_to_string(sandbox.path("question")).unwrap();
    assert!(asked.contains("feat: count the fare") && asked.contains("fix: whole fares"));
    assert!(asked.contains("+  const total = base + perStop * stops - 1;"));
}

/// `n` fixes, each three lines of ticket t1's in a file of their own.
fn waiting_pairs(app: &App, n: usize) {
    let names: Vec<String> = (0..n).map(|n| format!("src/fare{n}.ts")).collect();
    let files: Vec<(&str, &str)> = names.iter().map(|name| (&**name, FARE)).collect();
    app.ticket(&files);
    for name in &names {
        app.commit("fix: whole fares", &[(name, FARE_FIXED)]);
    }
}

#[test]
fn at_most_20_questions_are_asked_a_day_and_an_unreadable_answer_is_one() {
    let (sandbox, skew) = passing();
    replies(&sandbox, "I would say so.");
    let app = App::new(&sandbox);
    waiting_pairs(&app, 21);
    let sandbox = start_passes(sandbox);
    let asked = || sandbox.calls("claude").len();
    assert!(poll_until(|| asked() == 20), "{} questions", asked());
    let waiting = listed(&sandbox);
    assert_eq!(waiting.len(), 21);

    // An hour on, another pass: the day's questions are spent.
    a_pass_goes_by(&sandbox, &skew);
    assert_eq!(asked(), 20);

    // A day on, the pairs are asked about again.
    replies(&sandbox, "DEFECT: no\nVISIBLE: no\nWHY: A new rule.");
    fs::write(&skew, "90000").unwrap();
    assert!(poll_until(|| asked() == 40), "{} questions", asked());
}

#[test]
fn with_no_quota_a_pair_waits() {
    let (sandbox, skew) = passing();
    // The plan's limit, as claude -p says it.
    sandbox.fake(
        "claude",
        "echo '{\"is_error\":true,\"result\":\"You have hit your session limit\"}'; echo \"You've hit your session limit · resets 3:45pm\" >&2; exit 1",
    );
    let app = App::new(&sandbox);
    waiting_pairs(&app, 2);
    let sandbox = start_passes(sandbox);
    let asked = || sandbox.calls("claude").len();
    assert!(poll_until(|| asked() == 1));

    // The daemon knows the plan's windows are spent: the next pass asks nothing.
    let resets = unix_now() + 5 * 3600;
    let line = format!(
        r#"{{"rate_limits":{{"five_hour":{{"used_percentage":100,"resets_at":{resets}}}}}}}"#
    );
    let out = sandbox.gantry_stdin(&["hook", "statusline"], &line);
    assert_eq!(out.code, 0, "{out:?}");
    a_pass_goes_by(&sandbox, &skew);
    assert_eq!(asked(), 1);
    let states: Vec<Value> = listed(&sandbox)
        .iter()
        .map(|p| p["state"].clone())
        .collect();
    assert_eq!(states, ["waiting", "waiting"]);

    // The window has reset.
    replies(&sandbox, "DEFECT: yes\nVISIBLE: yes\nWHY: One short.");
    fs::write(&skew, "20000").unwrap();
    assert!(poll_until(|| listed(&sandbox)
        .iter()
        .all(|p| p["state"] == "confirmed")));
}

#[test]
fn a_pair_whose_ticket_drew_no_setting_is_listed_and_never_asked_about() {
    let (sandbox, skew) = passing();
    replies(&sandbox, "DEFECT: yes\nVISIBLE: yes\nWHY: One short.");
    let app = App::new(&sandbox);
    app.ticket(&[("src/fare.ts", FARE)]);
    let base = app.git(&["rev-parse", "HEAD"]);
    let head = app.commit("feat: the way back\n\nRefs #2", &[("src/back.ts", FARE)]);
    app.reviewed("t2-r1", &base, &head);
    app.commit("fix: whole fares", &[("src/fare.ts", FARE_FIXED)]);
    app.commit("fix: whole fares back", &[("src/back.ts", FARE_FIXED)]);
    let sandbox = start_passes(sandbox);
    let states = || {
        let pairs = listed(&sandbox).into_iter();
        let mut states: Vec<_> = pairs
            .map(|p| (p["ticket"].to_string(), p["state"].to_string()))
            .collect();
        states.sort();
        states
    };
    let state = |ticket: &str, state: &str| (format!("\"{ticket}\""), format!("\"{state}\""));
    let settled = [state("t1", "confirmed"), state("t2", "not-asked")];
    assert!(poll_until(|| states() == settled), "{:?}", states());

    a_pass_goes_by(&sandbox, &skew);

    assert_eq!(states(), settled);
    assert_eq!(sandbox.calls("claude").len(), 1);
    let out = sandbox.gantry(&["stats", "defects"]);
    assert!(out.stdout.contains("0 waiting, 1 not asked"), "{out:?}");
}

#[test]
fn a_pair_is_not_asked_about_for_an_older_ticket_that_had_the_same_label() {
    let sandbox = Sandbox::new();
    let skew = sandbox.path("skew");
    let sandbox = sandbox.env("GANTRY_CLOCK_SKEW_FILE", &skew);
    let app = App::new(&sandbox);
    // A month ago another ticket, #101, went by t1 too and drew a setting.
    fs::write(&skew, "-2592000").unwrap();
    app.drew(101, "lead-a");
    let args = [
        "repo=App",
        "label=t1-r1",
        "spec_issue=101",
        "session=lead-a",
    ];
    let out = sandbox.gantry(&[&["log", "review"], &args[..]].concat());
    assert_eq!(out.code, 0, "{out:?}");
    // This t1 is known by its review alone, an hour after its commit.
    let base = app.git(&["rev-parse", "HEAD"]);
    let head = app.commit("feat: count the fare", &[("src/fare.ts", FARE)]);
    fs::write(&skew, "3600").unwrap();
    app.reviewed("t1-r1", &base, &head);
    app.commit("fix: whole fares", &[("src/fare.ts", FARE_FIXED)]);

    let pairs = app.pairs();

    assert_eq!(pairs.len(), 1, "{pairs:?}");
    assert_eq!(pairs[0]["state"], "not-asked");
}

#[test]
fn a_rejected_pair_is_out_for_good() {
    let sandbox = Sandbox::new();
    let app = App::new(&sandbox);
    waiting_pairs(&app, 2);
    let pairs = app.pairs();
    assert_eq!(pairs.len(), 2);
    let id = pairs[0]["pair"].as_str().unwrap();

    let out = sandbox.gantry(&["stats", "defects", "--reject", id]);
    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(listed(&sandbox), pairs[1..]);

    // The store can be deleted and read anew: the pair stays out.
    for file in ["metrics.db", "metrics.db-wal", "metrics.db-shm"] {
        let _ = fs::remove_file(sandbox.path("state/gantry").join(file));
    }
    assert_eq!(app.pairs(), pairs[1..]);

    let out = sandbox.gantry(&["stats", "defects", "--reject", "123456789-t9"]);
    assert_eq!(out.code, 2, "{out:?}");
}
