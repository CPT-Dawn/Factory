//! The cockpit feed from a snapshot: the forms a figure takes, and the counts no fake reaches
//! cheaply. The binary's tests check whole feeds against the pinned schema.

use factory_core::cockpit::{self, Docket, DocketRepo, Feed, Row, Snapshot, Tone, age};
use factory_core::docket::Reading;
use factory_core::fleet::{Ci, Job, Main, MainState, RepoCi, Runner, RunnerState};

fn snapshot() -> Snapshot {
    Snapshot {
        now: 1_800_000_000_000,
        claude: Default::default(),
        codex: Default::default(),
        agy: Default::default(),
        agy_hold_at: factory_core::quota::AGY_HOLD_AT_PERCENT,
        ci: Default::default(),
        vps_runners: Vec::new(),
        lab: Default::default(),
        docket: Default::default(),
    }
}

fn texts(feed: &Feed, id: &str) -> Vec<(String, String)> {
    feed.sections
        .iter()
        .find(|s| s.id == id)
        .map(|s| {
            s.rows()
                .iter()
                .map(|row| match row {
                    Row::Meter { label, text, .. } | Row::Text { label, text, .. } => {
                        (label.clone(), text.clone())
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

fn pairs(rows: &[(&str, &str)]) -> Vec<(String, String)> {
    rows.iter()
        .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
        .collect()
}

#[test]
fn an_age_is_its_largest_unit_and_the_next() {
    let cases = [
        (0, "0s"),
        (999, "0s"),
        (45_000, "45s"),
        (14 * 60_000, "14m"),
        (14 * 60_000 + 5_000, "14m 5s"),
        ((2 * 60 + 5) * 60_000, "2h 5m"),
        (3 * 3_600_000, "3h"),
        ((3 * 24 + 4) * 3_600_000, "3d 4h"),
        (-5_000, "0s"),
    ];
    for (ms, want) in cases {
        assert_eq!(age(ms), want, "{ms} ms");
    }
}

#[test]
fn the_feed_has_no_leads_section_since_the_lead_layer_retired() {
    let feed = cockpit::feed(&snapshot());

    assert_eq!(feed.version, 4);
    assert!(feed.sections.iter().all(|s| s.id != "leads"));
    assert!(feed.glance.iter().all(|c| c.id != "leads"));
}

#[test]
fn the_daemon_down_feed_has_every_section_and_only_the_systems_chip() {
    let feed = cockpit::daemon_down(1_800_000_000_000);

    assert_eq!(feed.version, 4);
    let ids: Vec<&str> = feed.sections.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(
        ids,
        ["systems", "queue", "harnesses", "lab", "ci", "docket"]
    );
    assert_eq!(cockpit::line(&feed), "systems daemon down");
    let docket = section(&feed, "docket");
    assert_eq!(
        (docket.error.as_deref(), &docket.docket, &docket.rows),
        (Some("daemon down"), &None, &None)
    );
}

fn section<'a>(feed: &'a Feed, id: &str) -> &'a cockpit::Section {
    feed.sections
        .iter()
        .find(|s| s.id == id)
        .unwrap_or_else(|| panic!("no {id} section"))
}

#[test]
fn the_host_is_no_section_and_has_no_chip() {
    let feed = cockpit::feed(&snapshot());

    assert!(feed.sections.iter().all(|s| s.id != "host"), "{feed:?}");
    assert!(feed.glance.iter().all(|chip| chip.id != "host"), "{feed:?}");
}

#[test]
fn a_docket_not_yet_read_is_a_read_failed_with_no_counts_and_no_chip() {
    let feed = cockpit::feed(&snapshot());

    let docket = section(&feed, "docket");
    assert_eq!(docket.title, "Docket");
    assert_eq!(
        (docket.error.as_deref(), &docket.rows, &docket.docket),
        (Some("read failed"), &None, &None)
    );
    assert!(feed.glance.iter().all(|chip| chip.id != "docket"));
}

fn counts() -> Docket {
    Docket {
        parked: 3,
        repos: vec![DocketRepo {
            repo: "CPT-Dawn/shop".to_owned(),
            yours: 2,
            agents: 1,
        }],
        ..Docket::default()
    }
}

#[test]
fn a_docket_read_whole_carries_its_counts_and_no_chip() {
    let mut snapshot = snapshot();
    snapshot.docket = Reading {
        docket: Some(counts()),
        seen: Some(1_799_999_000_000),
        error: None,
    };

    let feed = cockpit::feed(&snapshot);

    let docket = section(&feed, "docket");
    assert_eq!(
        (&docket.error, &docket.stale_since, &docket.docket),
        (&None, &None, &Some(counts()))
    );
    assert!(feed.glance.iter().all(|chip| chip.id != "docket"));
}

#[test]
fn an_unreadable_github_keeps_the_last_counts_stale_since_the_last_good_read() {
    let mut snapshot = snapshot();
    snapshot.docket = Reading {
        docket: Some(counts()),
        seen: Some(1_799_999_000_000),
        error: Some("gh: HTTP 502".to_owned()),
    };

    let feed = cockpit::feed(&snapshot);

    let docket = section(&feed, "docket");
    assert_eq!(docket.error.as_deref(), Some("github unreachable"));
    assert_eq!(
        docket.stale_since.as_deref(),
        Some("2027-01-15T07:43:20.000Z")
    );
    assert_eq!(docket.docket, Some(counts()));

    snapshot.docket.docket = None;
    snapshot.docket.seen = None;
    let feed = cockpit::feed(&snapshot);
    let docket = section(&feed, "docket");
    assert_eq!(
        (docket.error.as_deref(), &docket.stale_since, &docket.docket),
        (Some("github unreachable"), &None, &None)
    );
}

/// A watched repo as the watcher last read it: answered, failing with `error`, and with `main`.
fn repo(name: &str, error: Option<&str>, main: Option<MainState>) -> RepoCi {
    RepoCi {
        repo: name.to_owned(),
        seen: Some(1_799_999_990_000),
        error: error.map(str::to_owned),
        main: main.map(|state| Main {
            sha: "42fdcd84aa0b1c2d3e4f5a6b7c8d9e0f1a2b3c4d".to_owned(),
            state,
            unfinished: false,
            since: None,
            last: None,
        }),
        ..RepoCi::default()
    }
}

fn chip(feed: &Feed, id: &str) -> Option<(String, Tone)> {
    feed.glance
        .iter()
        .find(|chip| chip.id == id)
        .map(|chip| (chip.text.clone(), chip.tone))
}

#[test]
fn a_repo_that_answered_with_no_ci_on_main_gets_no_row_and_leaves_the_chip_green() {
    let mut snapshot = snapshot();
    snapshot.ci = Ci {
        repos: vec![
            repo("CPT-Dawn/shop", None, Some(MainState::Passing)),
            repo("CPT-Dawn/notes", None, None),
        ],
        ..Ci::default()
    };
    snapshot.lab.docker = Some(true);
    snapshot.lab.adb = Some(true);

    let feed = cockpit::feed(&snapshot);

    assert_eq!(texts(&feed, "ci"), pairs(&[]));
    assert_eq!(section(&feed, "ci").green, Some(1));
    assert_eq!(chip(&feed, "ci"), Some(("all green".to_owned(), Tone::Ok)));
    assert_eq!(texts(&feed, "systems"), pairs(&[]));
    assert_eq!(
        chip(&feed, "systems"),
        Some(("all up".to_owned(), Tone::Ok))
    );
}

#[test]
fn a_repo_whose_read_failed_still_shows_unknown_and_none_with_ci_is_no_chip() {
    let mut snapshot = snapshot();
    snapshot.ci = Ci {
        repos: vec![
            repo("CPT-Dawn/shop", Some("HTTP 403"), None),
            repo("CPT-Dawn/notes", None, None),
        ],
        ..Ci::default()
    };
    let feed = cockpit::feed(&snapshot);
    assert_eq!(texts(&feed, "ci"), pairs(&[("CPT-Dawn/shop", "unknown")]));
    assert_eq!(chip(&feed, "ci"), Some(("unknown".to_owned(), Tone::Muted)));

    snapshot.ci.repos.remove(0);
    let feed = cockpit::feed(&snapshot);
    assert_eq!(texts(&feed, "ci"), pairs(&[]));
    assert_eq!(chip(&feed, "ci"), None);
    assert!(
        !cockpit::line(&feed).contains("ci "),
        "{}",
        cockpit::line(&feed)
    );
}

#[test]
fn green_repos_are_only_a_count_and_every_other_one_keeps_its_row() {
    let mut snapshot = snapshot();
    snapshot.ci = Ci {
        repos: vec![
            repo("CPT-Dawn/shop", None, Some(MainState::Passing)),
            repo("CPT-Dawn/blog", None, Some(MainState::Passing)),
            repo("CPT-Dawn/cart", None, Some(MainState::Failing)),
            repo("CPT-Dawn/pay", None, Some(MainState::Pending)),
            repo("CPT-Dawn/news", None, Some(MainState::Audit)),
            repo("CPT-Dawn/mail", Some("HTTP 502"), None),
        ],
        ..Ci::default()
    };

    let feed = cockpit::feed(&snapshot);

    let ci = section(&feed, "ci");
    assert_eq!(ci.green, Some(2));
    let rows: Vec<(String, String, Tone)> = ci
        .rows()
        .iter()
        .map(|row| match row {
            Row::Text { label, text, tone } => (label.clone(), text.clone(), *tone),
            Row::Meter { .. } => panic!("a CI meter: {row:?}"),
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("CPT-Dawn/cart".to_owned(), "red".to_owned(), Tone::Critical),
            ("CPT-Dawn/pay".to_owned(), "running".to_owned(), Tone::Busy),
            ("CPT-Dawn/news".to_owned(), "audit".to_owned(), Tone::Warn),
            (
                "CPT-Dawn/mail".to_owned(),
                "unknown".to_owned(),
                Tone::Muted
            ),
        ]
    );
    assert_eq!(
        chip(&feed, "ci"),
        Some(("1 red".to_owned(), Tone::Critical))
    );
}

#[test]
fn the_chip_counts_red_mains_then_audits_then_running_ones() {
    let mut snapshot = snapshot();
    snapshot.ci = Ci {
        repos: vec![
            repo("CPT-Dawn/cart", None, Some(MainState::Failing)),
            repo("CPT-Dawn/news", None, Some(MainState::Audit)),
            repo("CPT-Dawn/pay", None, Some(MainState::Pending)),
            repo("CPT-Dawn/mail", Some("HTTP 502"), None),
            repo("CPT-Dawn/shop", None, Some(MainState::Passing)),
        ],
        ..Ci::default()
    };

    for (text, tone) in [
        ("1 red", Tone::Critical),
        ("1 audit", Tone::Warn),
        ("1 running", Tone::Busy),
        ("unknown", Tone::Muted),
        ("all green", Tone::Ok),
    ] {
        let feed = cockpit::feed(&snapshot);
        assert_eq!(chip(&feed, "ci"), Some((text.to_owned(), tone)));
        snapshot.ci.repos.remove(0);
    }
}

#[test]
fn a_running_main_says_how_long_and_how_the_last_one_ended_when_known() {
    const MINUTE: i64 = 60_000;
    let mut snapshot = snapshot();
    let now = snapshot.now;
    let cases = [
        (None, None, None, "running"),
        (Some(now - MINUTE + 1), None, None, "running"),
        (Some(now - 12 * MINUTE - 1), None, None, "running 12m"),
        (
            Some(now - 125 * MINUTE),
            Some(MainState::Passing),
            None,
            "running 2h 5m, was green",
        ),
        (None, Some(MainState::Failing), None, "running, was red"),
        // GitHub went away 10 minutes ago: nobody knows whether it still runs.
        (
            Some(now - 12 * MINUTE),
            Some(MainState::Audit),
            Some(now - 10 * MINUTE),
            "running 2m, was audit",
        ),
    ];
    for (since, last, unreachable, text) in cases {
        let mut pay = repo("CPT-Dawn/pay", None, Some(MainState::Pending));
        if let Some(seen) = unreachable {
            pay.error = Some("unreachable".to_owned());
            pay.seen = Some(seen);
        }
        if let Some(main) = pay.main.as_mut() {
            (main.since, main.last) = (since, last);
        }
        snapshot.ci = Ci {
            repos: vec![pay],
            ..Ci::default()
        };
        let feed = cockpit::feed(&snapshot);
        assert_eq!(texts(&feed, "ci"), pairs(&[("CPT-Dawn/pay", text)]));
    }
}

#[test]
fn github_unreachable_keeps_each_repos_last_main_and_the_green_count_stale_since_the_last_read() {
    let mut snapshot = snapshot();
    let mut shop = repo(
        "CPT-Dawn/shop",
        Some("unreachable"),
        Some(MainState::Passing),
    );
    shop.seen = Some(1_799_999_000_000);
    let mut cart = repo(
        "CPT-Dawn/cart",
        Some("unreachable"),
        Some(MainState::Failing),
    );
    cart.seen = Some(1_799_999_000_000);
    snapshot.ci = Ci {
        repos: vec![shop, cart],
        ..Ci::default()
    };

    let feed = cockpit::feed(&snapshot);

    let ci = section(&feed, "ci");
    assert_eq!(ci.error.as_deref(), Some("github unreachable"));
    assert!(ci.stale_since.is_some(), "{ci:?}");
    assert_eq!(ci.green, Some(1), "{ci:?}");
    assert_eq!(texts(&feed, "ci"), pairs(&[("CPT-Dawn/cart", "red")]));
    assert_eq!(
        chip(&feed, "ci"),
        Some(("1 red".to_owned(), Tone::Critical))
    );
}

#[test]
fn github_unreachable_keeps_a_repo_last_seen_with_no_ci_on_main_out_of_ci() {
    let mut snapshot = snapshot();
    let mut notes = repo("CPT-Dawn/notes", Some("unreachable"), None);
    notes.seen = Some(1_799_999_000_000);
    snapshot.ci = Ci {
        repos: vec![notes],
        ..Ci::default()
    };

    let feed = cockpit::feed(&snapshot);

    let ci = section(&feed, "ci");
    assert_eq!(ci.error.as_deref(), Some("github unreachable"));
    assert_eq!((ci.green, ci.rows()), (Some(0), &[][..]), "{ci:?}");
    assert_eq!(chip(&feed, "ci"), None);
}

#[test]
fn a_repo_whose_name_is_no_github_repos_is_left_out_of_ci() {
    let mut snapshot = snapshot();
    let long = format!("CPT-Dawn/{}", "x".repeat(101));
    snapshot.ci = Ci {
        repos: vec![
            repo("CPT-Dawn/shop", None, Some(MainState::Passing)),
            repo(&long, Some("HTTP 404"), None),
            repo("CPT_Dawn/notes", None, Some(MainState::Failing)),
        ],
        ..Ci::default()
    };

    let feed = cockpit::feed(&snapshot);

    assert_eq!(texts(&feed, "ci"), pairs(&[]));
    assert_eq!(section(&feed, "ci").green, Some(1));
    assert_eq!(chip(&feed, "ci"), Some(("all green".to_owned(), Tone::Ok)));
}

#[test]
fn a_github_repo_is_owner_and_name_in_githubs_forms() {
    let fits = format!("{}/{}", "o".repeat(39), "n".repeat(100));
    for repo in ["CPT-Dawn/Factory", "a/b.c_d-e", fits.as_str()] {
        assert!(cockpit::github_repo(repo), "{repo}");
    }
    let long_owner = format!("{}/name", "o".repeat(40));
    let long_name = format!("owner/{}", "n".repeat(101));
    for repo in [
        "",
        "owner",
        "/name",
        "owner/",
        "own_er/name",
        "owner/na/me",
        "owner/na me",
        long_owner.as_str(),
        long_name.as_str(),
    ] {
        assert!(!cockpit::github_repo(repo), "{repo}");
    }
}

fn runner(id: u64, state: RunnerState) -> Runner {
    Runner {
        id,
        name: format!("ci-{id}"),
        state,
    }
}

/// A job not yet completed: queued at `queued` when it `waits`, else running.
fn job(id: u64, waits: bool, queued: Option<i64>) -> Job {
    Job {
        id,
        run_id: 7,
        name: "test".to_owned(),
        status: if waits { "queued" } else { "in_progress" }.to_owned(),
        conclusion: None,
        runner: None,
        queued,
        started: None,
        finished: None,
        labels: Vec::new(),
    }
}

fn shop_with(runners: Vec<Runner>, jobs: Vec<Job>) -> RepoCi {
    RepoCi {
        runners,
        jobs,
        ..repo("CPT-Dawn/shop", None, Some(MainState::Passing))
    }
}

fn ci_json(feed: &Feed) -> serde_json::Value {
    serde_json::to_value(section(feed, "ci")).unwrap_or_default()
}

#[test]
fn ci_carries_its_queue_with_the_oldest_waits_time_and_its_runner_slots() {
    let mut snapshot = snapshot();
    snapshot.ci = Ci {
        expected: 4,
        repos: vec![
            shop_with(
                vec![runner(1, RunnerState::Busy), runner(2, RunnerState::Busy)],
                vec![job(1, true, Some(1_799_999_000_000)), job(2, false, None)],
            ),
            shop_with(
                vec![runner(3, RunnerState::Idle)],
                vec![
                    job(3, true, Some(1_798_000_000_000)),
                    job(4, true, None),
                    job(5, false, None),
                ],
            ),
        ],
        ..Ci::default()
    };

    let ci = ci_json(&cockpit::feed(&snapshot));

    // Expected 4, listed 3: the missing one still counts in total.
    assert_eq!(
        (ci["jobs"].clone(), ci["runners"].clone()),
        (
            serde_json::json!({
                "queued": 3,
                "queued_since": "2026-12-23T04:26:40.000Z",
                "running": 2
            }),
            serde_json::json!({"busy": 2, "idle": 1, "total": 4})
        ),
        "{ci}"
    );
    let order: Vec<&str> = ci.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(order, ["id", "title", "green", "jobs", "runners", "rows"]);
}

#[test]
fn an_empty_queue_has_no_queued_since_and_an_unknown_queue_time_has_none_either() {
    let mut snapshot = snapshot();
    snapshot.ci = Ci {
        repos: vec![shop_with(Vec::new(), vec![job(1, false, None)])],
        ..Ci::default()
    };
    let ci = ci_json(&cockpit::feed(&snapshot));
    assert_eq!(
        ci["jobs"],
        serde_json::json!({"queued": 0, "running": 1}),
        "{ci}"
    );

    snapshot.ci.repos = vec![shop_with(Vec::new(), vec![job(1, true, None)])];
    let ci = ci_json(&cockpit::feed(&snapshot));
    assert_eq!(
        ci["jobs"],
        serde_json::json!({"queued": 1, "running": 0}),
        "{ci}"
    );
}

#[test]
fn no_runner_watched_is_no_runners_member_but_the_jobs_stay() {
    let mut snapshot = snapshot();
    snapshot.ci = Ci {
        repos: vec![shop_with(Vec::new(), Vec::new())],
        ..Ci::default()
    };

    let ci = ci_json(&cockpit::feed(&snapshot));

    assert_eq!(
        ci["jobs"],
        serde_json::json!({"queued": 0, "running": 0}),
        "{ci}"
    );
    assert!(ci.get("runners").is_none(), "{ci}");

    // Expected runners that none lists are slots all the same.
    snapshot.ci.expected = 2;
    let ci = ci_json(&cockpit::feed(&snapshot));
    assert_eq!(
        ci["runners"],
        serde_json::json!({"busy": 0, "idle": 0, "total": 2}),
        "{ci}"
    );
}

#[test]
fn ci_counts_stop_at_9999() {
    let mut snapshot = snapshot();
    let runners = (0..10_005)
        .map(|id| runner(id, RunnerState::Busy))
        .collect();
    let jobs = (0..10_010)
        .map(|id| job(id, id % 2 == 0, Some(1_799_000_000_000)))
        .chain((20_000..30_000).map(|id| job(id, false, None)))
        .collect();
    snapshot.ci = Ci {
        repos: vec![shop_with(runners, jobs)],
        ..Ci::default()
    };

    let ci = ci_json(&cockpit::feed(&snapshot));

    assert_eq!(ci["jobs"]["running"], 9999, "{ci}");
    assert_eq!(
        ci["runners"],
        serde_json::json!({"busy": 9999, "idle": 0, "total": 9999})
    );
    assert_eq!(ci["jobs"]["queued"], 5005, "{ci}");
}

#[test]
fn a_ci_section_never_read_carries_neither_jobs_nor_runners() {
    let mut snapshot = snapshot();
    snapshot.ci = Ci {
        error: Some("config unreadable".to_owned()),
        ..Ci::default()
    };
    let ci = ci_json(&cockpit::feed(&snapshot));
    assert!(
        ci.get("jobs").is_none() && ci.get("runners").is_none(),
        "{ci}"
    );

    // GitHub never answered for the repo: no green to carry them with.
    let mut shop = shop_with(vec![runner(1, RunnerState::Idle)], Vec::new());
    shop.seen = None;
    shop.error = Some("unreachable".to_owned());
    shop.main = None;
    snapshot.ci = Ci {
        repos: vec![shop],
        ..Ci::default()
    };
    let feed = cockpit::feed(&snapshot);
    let ci = ci_json(&feed);
    assert_eq!(
        section(&feed, "ci").error.as_deref(),
        Some("github unreachable")
    );
    assert!(
        ci.get("jobs").is_none() && ci.get("runners").is_none(),
        "{ci}"
    );
}

#[test]
fn a_stale_ci_section_keeps_the_last_known_jobs_and_runners() {
    let mut snapshot = snapshot();
    let mut shop = shop_with(
        vec![runner(1, RunnerState::Busy), runner(2, RunnerState::Idle)],
        vec![job(1, true, Some(1_799_999_000_000)), job(2, false, None)],
    );
    shop.error = Some("unreachable".to_owned());
    shop.seen = Some(1_799_999_000_000);
    snapshot.ci = Ci {
        repos: vec![shop],
        ..Ci::default()
    };

    let feed = cockpit::feed(&snapshot);
    let ci = ci_json(&feed);

    assert_eq!(ci["error"], "github unreachable", "{ci}");
    assert!(ci["stale_since"].is_string(), "{ci}");
    assert_eq!(
        ci["jobs"],
        serde_json::json!({
            "queued": 1,
            "queued_since": "2027-01-15T07:43:20.000Z",
            "running": 1
        }),
        "{ci}"
    );
    assert_eq!(
        ci["runners"],
        serde_json::json!({"busy": 1, "idle": 1, "total": 2}),
        "{ci}"
    );
}

#[test]
fn the_pinned_examples_read_back_as_the_same_documents() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../contract/examples/cockpit-feed-v4");
    let mut read = 0;
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let example: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let feed: Feed = serde_json::from_value(example.clone())
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert_eq!(
            serde_json::to_value(&feed).unwrap(),
            example,
            "{}",
            path.display()
        );
        read += 1;
    }
    assert!(read > 0, "no examples in {}", dir.display());
}
