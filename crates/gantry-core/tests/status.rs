//! The status screen's layout: what each section shows, what it cuts, and that the lab the
//! ticket names (three slots, three backends, three waits) fits one terminal screen.

use gantry_core::agy::Group;
use gantry_core::doctor::Tally;
use gantry_core::fleet::Ci;
use gantry_core::lab::memory::Memory;
use gantry_core::lab::room::Room;
use gantry_core::status::{
    Agy, Backend, COLUMNS, Claude, ClaudeState, Codex, Job, Lab, Lease, Queued, QueuedReview,
    QuotaState, Reservation, Slot, StandIn, Status, Wait, screen,
};
use gantry_core::timestamp::Timestamp;
use gantry_core::usage::{GroupWindow, QuotaGroup, UsageReading, WindowKind, WindowState};

/// 2026-11-23 04:13:00 UTC, in seconds.
fn now() -> i64 {
    Timestamp::parse("2026-11-23T04:13:00Z").map_or(0, Timestamp::unix_millis) / 1000
}

fn idle() -> Status {
    Status {
        host: Default::default(),
        now: now() * 1000,
        lab: Lab::default(),
        review: Vec::new(),
        review_queue: Vec::new(),
        claude: Claude::default(),
        codex: Codex::default(),
        agy: Agy::default(),
        waits: Vec::new(),
        ci: Ci::default(),
        doctor: None,
        trials: Vec::new(),
        github: Default::default(),
    }
}

fn lease(id: i64, slot: Option<u32>, worktree: &str, owner: &str, minutes_ago: i64) -> Lease {
    Lease {
        id,
        project: slot.map(|_| "demo".to_owned()),
        slot,
        worktree: format!("/work/{worktree}"),
        owner: owner.to_owned(),
        created: now() - minutes_ago * 60,
        touched: now(),
        devices: Vec::new(),
    }
}

fn slot(n: u32, lease: Option<i64>, last: Option<&str>) -> Slot {
    Slot {
        project: "demo".to_owned(),
        slot: n,
        lease,
        reservation: None,
        last_worktree: last.map(|wt| format!("/work/{wt}")),
        stack_ours: false,
        stopping: false,
        idle_since: None,
    }
}

fn backend(name: &str, quota: QuotaState, resets: Option<&str>, running: u32, of: u32) -> Backend {
    Backend {
        name: name.to_owned(),
        quota,
        resets: resets
            .and_then(Timestamp::parse)
            .map(Timestamp::unix_millis),
        reason: None,
        running,
        tiers: Vec::new(),
        concurrency: of,
    }
}

fn rows(status: &Status) -> Vec<String> {
    screen(status)
}

#[test]
fn an_idle_gantry_has_a_dated_title_and_one_line_per_section() {
    assert_eq!(
        rows(&idle()),
        [
            "gantry status 2026-11-23 04:13Z",
            "lab: idle",
            "review: no backends configured",
            "claude: no plan window seen",
            "codex: no plan window seen",
            "agy: no reading yet",
            "waits: none",
        ]
    );
}

#[test]
fn the_lab_counts_leases_free_slots_and_the_queue_and_lists_each() {
    let mut status = idle();
    status.lab = Lab {
        leases: vec![
            lease(1, Some(0), "demo-a", "claude:123", 4),
            lease(2, None, "demo-b", "codex:77", 90),
        ],
        slots: vec![slot(0, Some(1), None), slot(1, None, Some("demo-c"))],
        queue: vec![Queued {
            id: 9,
            label: "sleep:77 @ demo-d".to_owned(),
            project: Some("demo".to_owned()),
            created: now() - 120,
            deadline_ms: None,
            need_mb: None,
        }],
        ..Lab::default()
    };

    assert_eq!(
        &rows(&status)[1..6],
        [
            "lab: 2 leased, 1 free, 1 queued",
            "  lease 1 demo/0 demo-a claude:123 4m",
            "  lease 2 demo-b codex:77 1.5h",
            "  demo/1 free, last demo-c",
            "  queued sleep:77 @ demo-d 2m",
        ]
    );
}

#[test]
fn the_lab_lists_the_jobs_that_run_and_wait_with_their_booking() {
    let mut status = idle();
    let job = |id: i64, held_mb: Option<i64>| Job {
        id,
        name: "build".to_owned(),
        repo: "demo".to_owned(),
        worktree: "/work/demo-a".to_owned(),
        owner: "claude:123".to_owned(),
        need_mb: 4608,
        held_mb,
        peak_mb: held_mb,
        created: now() - 240,
    };
    status.lab = Lab {
        jobs: vec![job(1, Some(1536)), job(2, None)],
        queue: vec![Queued {
            id: 9,
            label: "claude:77 @ demo-d job verify".to_owned(),
            project: None,
            created: now() - 120,
            deadline_ms: None,
            need_mb: Some(2048),
        }],
        ..Lab::default()
    };

    assert_eq!(
        &rows(&status)[1..5],
        [
            "lab: 0 leased, 2 jobs, 0 free, 1 queued",
            "  job 1 build demo-a claude:123 4m, 4.5 GB booked, 1.5 GB held",
            "  job 2 build demo-a claude:123 4m, 4.5 GB booked, 0.0 GB held",
            "  queued claude:77 @ demo-d job verify 2m, books 2.0 GB",
        ]
    );
}

#[test]
fn the_lab_says_what_is_free_after_ci_and_which_free_stack_devlab_owns() {
    let mut status = idle();
    status.lab = Lab {
        mem_after_ci_mb: Some(10 * 1024),
        ..Lab::default()
    };
    assert_eq!(rows(&status)[1], "lab: idle, 10.0 GB free after CI");

    let mut ours = slot(1, None, Some("demo-c"));
    ours.stack_ours = true;
    status.lab = Lab {
        slots: vec![slot(0, None, None), ours],
        mem_after_ci_mb: Some(10 * 1024),
        ..Lab::default()
    };
    assert_eq!(
        &rows(&status)[1..4],
        [
            "lab: 0 leased, 2 free, 0 queued, 10.0 GB free after CI",
            "  demo/0 free",
            "  demo/1 free, last demo-c, stack devlab's",
        ]
    );
}

#[test]
fn the_lab_says_what_room_is_left_once_the_daemon_counts_it() {
    let mut status = idle();
    let room = Room::new(
        Memory {
            available_mb: 20 * 1024,
            ci_headroom_mb: Some(2 * 1024),
            ci_held_mb: 0,
        },
        2,
        2048,
    );
    status.lab = Lab {
        mem_after_ci_mb: Some(18 * 1024),
        room: Some(room),
        ..Lab::default()
    };
    assert_eq!(rows(&status)[1], "lab: idle, 16.0 GB room");

    // Two emulators still booting are owed their RAM.
    status.lab.room = Some(room.with_emulators(2, 9728));
    status.lab.slots = vec![slot(0, Some(1), None)];
    assert_eq!(
        rows(&status)[1],
        "lab: 0 leased, 0 free, 0 queued, 6.5 GB room"
    );
    status.lab.room = Some(room.with_emulators(3, 20 * 1024));
    assert_eq!(
        rows(&status)[1],
        "lab: 0 leased, 0 free, 0 queued, -4.0 GB room"
    );
}

#[test]
fn idle_ci_leaves_room_the_memory_its_headroom_held_and_queued_jobs_take_it_back() {
    // 2026-12-04 07:23Z: 11563 MB available, 19414 MB of CI headroom, no CI job at all.
    let memory = Memory {
        available_mb: 11_563,
        ci_headroom_mb: Some(19_414),
        ci_held_mb: 0,
    };
    let mut status = idle();
    status.lab.room = Some(Room::new(memory, 0, 0));
    assert_eq!(rows(&status)[1], "lab: idle, -7.7 GB room");

    let mut ci = Ci {
        repos: vec![gantry_core::fleet::RepoCi {
            repo: "acme/shop".to_owned(),
            seen: Some(1),
            ..gantry_core::fleet::RepoCi::default()
        }],
        ..Ci::default()
    };
    status.lab.room = Some(Room::new(memory.with_ci_booked(ci.ci_booked_mb()), 0, 0));
    assert_eq!(rows(&status)[1], "lab: idle, 11.3 GB room");

    // A PR's kvm job queues: it claims its 8 GB booking again.
    ci.repos[0].jobs = vec![gantry_core::fleet::Job {
        id: 1,
        run_id: 7,
        name: "e2e-mobile".to_owned(),
        status: "queued".to_owned(),
        conclusion: None,
        runner: None,
        queued: Some(0),
        started: None,
        finished: None,
        labels: vec!["self-hosted".to_owned(), "kvm".to_owned()],
    }];
    status.lab.room = Some(Room::new(memory.with_ci_booked(ci.ci_booked_mb()), 0, 0));
    assert_eq!(rows(&status)[1], "lab: idle, 3.3 GB room");

    // Running, it keeps its booking; done, CI is idle again.
    ci.repos[0].jobs[0].status = "in_progress".to_owned();
    status.lab.room = Some(Room::new(memory.with_ci_booked(ci.ci_booked_mb()), 0, 0));
    assert_eq!(rows(&status)[1], "lab: idle, 3.3 GB room");
    ci.repos[0].jobs[0].status = "completed".to_owned();
    status.lab.room = Some(Room::new(memory.with_ci_booked(ci.ci_booked_mb()), 0, 0));
    assert_eq!(rows(&status)[1], "lab: idle, 11.3 GB room");
}

#[test]
fn a_lease_names_the_devices_it_holds() {
    let mut status = idle();
    let mut held = lease(1, Some(0), "demo-a", "claude:123", 4);
    held.devices = vec!["emulator-5554".to_owned(), "R5CT".to_owned()];
    status.lab = Lab {
        leases: vec![held],
        slots: vec![slot(0, Some(1), None)],
        queue: Vec::new(),
        ..Lab::default()
    };

    assert_eq!(
        rows(&status)[2],
        "  lease 1 demo/0 demo-a claude:123 4m, 2 devices"
    );
}

#[test]
fn a_slot_whose_stack_is_being_stopped_says_so_instead_of_free() {
    let mut status = idle();
    let mut stopping = slot(1, None, Some("demo-c"));
    stopping.stopping = true;
    status.lab.slots = vec![stopping];

    assert_eq!(
        &rows(&status)[1..3],
        [
            "lab: 0 leased, 0 free, 0 queued",
            "  demo/1 stopping, last demo-c"
        ]
    );
}

#[test]
fn a_backend_held_by_a_plan_says_why_under_its_row() {
    let mut status = idle();
    let mut held = backend(
        "codex",
        QuotaState::Cooling,
        Some("2026-11-23T06:13:00Z"),
        0,
        2,
    );
    held.reason = Some("held at weekly 92%".to_owned());
    status.review = vec![held];

    assert_eq!(
        &rows(&status)[2..5],
        [
            "review quota",
            "  codex  cooling, resets 06:13Z (in 2h), 0/2 running",
            "    held at weekly 92%"
        ]
    );
}

#[test]
fn a_backend_shows_its_quota_its_reset_and_its_load() {
    let mut status = idle();
    status.review = vec![
        backend(
            "codex",
            QuotaState::Cooling,
            Some("2026-11-23T06:13:00Z"),
            0,
            2,
        ),
        backend("claude", QuotaState::Available, None, 1, 2),
        backend("agy", QuotaState::Unknown, None, 0, 1),
        backend(
            "old",
            QuotaState::Cooling,
            Some("2026-11-24T01:00:00Z"),
            0,
            1,
        ),
    ];

    assert_eq!(
        &rows(&status)[2..7],
        [
            "review quota",
            "  codex   cooling, resets 06:13Z (in 2h), 0/2 running",
            "  claude  available, 1/2 running",
            "  agy     unknown, 0/1 running",
            "  old     cooling, resets 11-24 01:00Z (in 20.8h), 0/1 running",
        ]
    );
}

#[test]
fn a_backend_names_the_tiers_of_the_reviews_running_on_it() {
    let mut status = idle();
    let mut busy = backend("codex", QuotaState::Available, None, 2, 2);
    busy.tiers = vec!["hard".to_owned(), "spec".to_owned()];
    let mut one = backend("agy", QuotaState::Available, None, 1, 2);
    one.tiers = vec!["spec".to_owned()];
    status.review = vec![
        busy,
        one,
        backend("claude", QuotaState::Available, None, 0, 2),
    ];

    assert_eq!(
        &rows(&status)[2..6],
        [
            "review quota",
            "  codex   available, 2/2 running (hard, spec)",
            "  agy     available, 1/2 running (spec)",
            "  claude  available, 0/2 running",
        ]
    );
}

#[test]
fn the_review_header_counts_the_reviews_queued_for_a_slot() {
    let mut status = idle();
    status.review = vec![backend("agy", QuotaState::Available, None, 1, 1)];
    status.review_queue = vec![QueuedReview {
        label: Some("t3-r1".to_owned()),
        repo: Some("acme/shop".to_owned()),
        tier: Some("hard".to_owned()),
        since: 0,
        waits_for: Vec::new(),
        stand_in: None,
    }];

    assert_eq!(
        &rows(&status)[2..4],
        [
            "review quota, 1 queued for a slot",
            "  agy  available, 1/1 running",
        ]
    );
}

#[test]
fn a_queued_review_says_whose_slot_it_waits_for_and_when_claude_takes_it() {
    let mut status = idle();
    status.review = vec![backend("agy-gemini", QuotaState::Available, None, 1, 1)];
    let queued = |label: &str, waits_for: &[&str], stand_in| QueuedReview {
        label: Some(label.to_owned()),
        repo: Some("acme/shop".to_owned()),
        tier: Some("hard".to_owned()),
        since: status.now - 240_000,
        waits_for: waits_for.iter().map(|&pool| pool.to_owned()).collect(),
        stand_in,
    };
    let stand_in = StandIn {
        backend: "claude".to_owned(),
        at: Timestamp::parse("2026-11-23T04:19:00Z")
            .unwrap()
            .unix_millis(),
    };
    let queue = vec![
        queued("t3-r1", &["agy-gemini"], Some(stand_in)),
        queued("t4-r1", &["agy-gemini", "claude"], None),
        queued("t5-r1", &[], None),
    ];
    status.review_queue = queue;

    assert_eq!(
        &rows(&status)[4..7],
        [
            "  queued t3-r1 4m, for agy-gemini until 04:19Z, then claude",
            "  queued t4-r1 4m, for agy-gemini, claude",
            "  +1 more queued for a slot",
        ]
    );
}

#[test]
fn a_wait_names_who_waits_and_what_for() {
    let mut status = idle();
    status.waits = vec![
        Wait {
            pane: Some("w1:p1".to_owned()),
            kind: "ci".to_owned(),
            on: "o/r#12".to_owned(),
        },
        Wait {
            pane: Some("w9:p2".to_owned()),
            kind: "review".to_owned(),
            on: "t3-r1".to_owned(),
        },
        Wait {
            pane: None,
            kind: "ci".to_owned(),
            on: "o/r#13".to_owned(),
        },
    ];

    assert_eq!(
        &rows(&status)[6..10],
        [
            "waits: 3",
            "  pane w1:p1 -> ci o/r#12",
            "  pane w9:p2 -> review t3-r1",
            "  outside herdr -> ci o/r#13",
        ]
    );
}

#[test]
fn three_slots_three_backends_and_three_waits_fit_one_terminal_screen() {
    let mut status = idle();
    status.lab = Lab {
        leases: (0..3)
            .map(|n| {
                lease(
                    n + 1,
                    Some(u32::try_from(n).unwrap_or(0)),
                    "demo-a-long-worktree",
                    "claude:1234567",
                    125,
                )
            })
            .collect(),
        slots: (0..3)
            .map(|n| slot(n, Some(i64::from(n) + 1), None))
            .collect(),
        queue: (0..2)
            .map(|n| Queued {
                id: n,
                label: "claude:99 @ demo-queued".to_owned(),
                project: Some("demo".to_owned()),
                created: now() - 60,
                deadline_ms: None,
                need_mb: None,
            })
            .collect(),
        ..Lab::default()
    };
    status.review = vec![
        backend(
            "codex",
            QuotaState::Cooling,
            Some("2026-11-23T06:13:00Z"),
            0,
            2,
        ),
        backend("claude", QuotaState::Available, None, 1, 2),
        backend("agy", QuotaState::Unknown, None, 0, 1),
    ];
    status.waits = (0..3)
        .map(|n| Wait {
            pane: Some(format!("w{n}:p1")),
            kind: "ci".to_owned(),
            on: "CPT-Dawn/Gantry#123".to_owned(),
        })
        .collect();
    status.agy = Agy {
        groups: vec![
            gemini(
                used(30, "2026-11-23T07:00:00Z"),
                used(7, "2026-11-30T02:00:00Z"),
            ),
            QuotaGroup {
                name: "Gemini 4 Argon".to_owned(),
                ..gemini(
                    used(24, "2026-11-23T06:30:00Z"),
                    used(63, "2026-11-30T01:00:00Z"),
                )
            },
        ],
        error: None,
        seen: Some(now() * 1000),
        guard: None,
    };
    status.doctor = Some(Tally {
        at: (now() - 3 * 3600) * 1000,
        ok: 10,
        warnings: 2,
        failures: 2,
    });
    let shown = rows(&status);

    assert_eq!(
        shown.last().map(String::as_str),
        Some("doctor: 10 ok, 2 warnings, 2 failures, 3h ago")
    );
    assert!(
        shown.len() <= 24,
        "{} rows:\n{}",
        shown.len(),
        shown.join("\n")
    );
    assert!(
        shown.iter().all(|row| row.chars().count() <= COLUMNS),
        "{}",
        shown.join("\n")
    );
    for name in ["codex", "claude", "agy", "pane w2:p1"] {
        assert!(
            shown.iter().any(|row| row.contains(name)),
            "{name}: {}",
            shown.join("\n")
        );
    }
    assert_eq!(
        shown
            .iter()
            .filter(|row| row.starts_with("  lease "))
            .count(),
        3
    );
}

#[test]
fn a_section_with_more_rows_than_its_cap_says_how_many_it_left_out() {
    let mut status = idle();
    status.lab.queue = (0..7)
        .map(|n| Queued {
            id: n,
            label: format!("claude:{n} @ wt"),
            project: None,
            created: now() - 60,
            deadline_ms: None,
            need_mb: None,
        })
        .collect();

    let shown = rows(&status);

    assert_eq!(
        shown
            .iter()
            .filter(|row| row.starts_with("  queued "))
            .count(),
        2,
        "{}",
        shown.join("\n")
    );
    assert!(
        shown.contains(&"  +5 more queued".to_owned()),
        "{}",
        shown.join("\n")
    );
}

#[test]
fn a_row_wider_than_the_screen_ends_in_an_ellipsis() {
    let mut status = idle();
    status.lab.queue = vec![Queued {
        id: 1,
        label: "x".repeat(200),
        project: None,
        created: now(),
        deadline_ms: None,
        need_mb: None,
    }];

    let row = &rows(&status)[2];

    assert_eq!(row.chars().count(), COLUMNS);
    assert!(row.ends_with('…'), "{row}");
}

#[test]
fn a_reservation_holds_its_slot_and_is_listed_with_its_lead() {
    let mut status = idle();
    let mut reserved = slot(1, None, Some("demo-c"));
    reserved.reservation = Some(7);
    status.lab = Lab {
        leases: vec![lease(1, Some(0), "demo-a", "claude:123", 4)],
        slots: vec![slot(0, Some(1), None), reserved, slot(2, None, None)],
        reservations: vec![Reservation {
            id: 7,
            project: "demo".to_owned(),
            slot: 1,
            worktree: "/work/demo-lead".to_owned(),
            owner: "claude:77".to_owned(),
            created: now() - 180,
        }],
        ..Lab::default()
    };

    assert_eq!(
        &rows(&status)[1..5],
        [
            "lab: 1 leased, 1 reserved, 1 free, 0 queued",
            "  lease 1 demo/0 demo-a claude:123 4m",
            "  reserved demo/1 demo-lead claude:77 3m",
            "  demo/2 free",
        ]
    );
}

fn reading(window: WindowKind, used: u32, resets: &str, seen: &str) -> UsageReading {
    let at = |t: &str| Timestamp::parse(t).map_or(0, Timestamp::unix_millis);
    UsageReading {
        window,
        used_percent: used,
        resets: at(resets),
        seen: at(seen),
        current: at(resets) > now() * 1000,
    }
}

#[test]
fn the_claude_row_shows_both_windows_or_what_holds() {
    let mut status = idle();
    let at = |t: &str| Timestamp::parse(t).map(Timestamp::unix_millis);
    let five = reading(
        WindowKind::FiveHour,
        41,
        "2026-11-23T07:00:00Z",
        "2026-11-23T04:10:00Z",
    );
    let weekly = |used| {
        reading(
            WindowKind::Weekly,
            used,
            "2026-11-30T02:00:00Z",
            "2026-11-23T04:10:00Z",
        )
    };
    status.claude = Claude {
        verdict: ClaudeState::Go,
        used_percent: Some(41),
        resets: at("2026-11-23T07:00:00Z"),
        until: None,
        hold: None,
        windows: vec![five.clone(), weekly(12)],
    };
    assert_eq!(
        rows(&status)[3],
        "claude: 5h 41% resets 07:00Z, weekly 12% resets 11-30 02:00Z"
    );

    status.claude = Claude {
        verdict: ClaudeState::Hold,
        until: at("2026-11-30T02:00:00Z"),
        hold: Some("weekly 91%".to_owned()),
        windows: vec![five.clone(), weekly(91)],
        ..status.claude.clone()
    };
    assert_eq!(
        rows(&status)[3],
        "claude: hold: weekly 91% until 11-30 02:00Z; 5h 41%, weekly 91%"
    );

    status.claude = Claude {
        verdict: ClaudeState::Hold,
        used_percent: None,
        resets: None,
        until: at("2026-11-24T01:30:00Z"),
        hold: Some("limit hit".to_owned()),
        windows: Vec::new(),
    };
    assert_eq!(
        rows(&status)[3],
        "claude: hold: limit hit until 11-24 01:30Z"
    );
}

#[test]
fn a_window_past_its_reset_shows_as_unknown_with_its_age() {
    let mut status = idle();
    status.claude = Claude {
        verdict: ClaudeState::Go,
        windows: vec![
            reading(
                WindowKind::FiveHour,
                80,
                "2026-11-23T03:00:00Z",
                "2026-11-23T01:13:00Z",
            ),
            reading(
                WindowKind::Weekly,
                12,
                "2026-11-30T02:00:00Z",
                "2026-11-23T04:10:00Z",
            ),
        ],
        ..Claude::default()
    };
    assert_eq!(
        rows(&status)[3],
        "claude: 5h unknown (seen 3h ago), weekly 12% resets 11-30 02:00Z"
    );
}

fn at(text: &str) -> i64 {
    Timestamp::parse(text).map_or(0, Timestamp::unix_millis) / 1000
}

fn codex_window(window: WindowKind, used: u32, resets: &str, current: bool) -> UsageReading {
    UsageReading {
        window,
        used_percent: used,
        resets: at(resets) * 1000,
        seen: now() * 1000 - 180_000,
        current,
    }
}

fn gemini(five: WindowState, weekly: WindowState) -> QuotaGroup {
    QuotaGroup {
        name: "Gemini Models".to_owned(),
        windows: vec![
            GroupWindow {
                window: WindowKind::FiveHour,
                state: five,
            },
            GroupWindow {
                window: WindowKind::Weekly,
                state: weekly,
            },
        ],
    }
}

fn used(percent: u32, resets: &str) -> WindowState {
    WindowState::Used {
        used_percent: percent,
        resets: Timestamp::parse(resets).map_or(0, Timestamp::unix_millis),
    }
}

#[test]
fn the_codex_row_shows_each_window_and_when_it_resets() {
    let mut status = idle();
    status.codex = Codex {
        verdict: ClaudeState::Go,
        windows: vec![
            codex_window(WindowKind::FiveHour, 18, "2026-11-23T07:00:00Z", true),
            codex_window(WindowKind::Weekly, 62, "2026-11-30T02:00:00Z", true),
        ],
        plan: Some("plus".to_owned()),
        reset_credits: 2,
        ..Codex::default()
    };

    assert_eq!(
        rows(&status)[4],
        "codex: 5h 18% resets 07:00Z, weekly 62% resets 11-30 02:00Z"
    );
}

#[test]
fn agys_row_names_each_quota_group_and_its_worst_window() {
    let mut status = idle();
    status.agy = Agy {
        groups: vec![
            gemini(
                used(30, "2026-11-23T07:00:00Z"),
                used(7, "2026-11-30T02:00:00Z"),
            ),
            QuotaGroup {
                name: "Gemini 4 Argon".to_owned(),
                ..gemini(WindowState::Unused, WindowState::Unknown)
            },
        ],
        error: None,
        seen: Some(now() * 1000),
        guard: None,
    };

    let shown = rows(&status);

    assert!(
        shown.contains(&"agy: Gemini Models 30%; Gemini 4 Argon 0%".to_owned()),
        "{}",
        shown.join("\n")
    );
    assert_eq!(
        shown.iter().filter(|row| row.starts_with("agy")).count(),
        1,
        "one row, whatever the groups"
    );
}

#[test]
fn a_codex_hold_says_what_holds_and_until_when() {
    let mut status = idle();
    status.codex = Codex {
        verdict: ClaudeState::Hold,
        until: Some(at("2026-11-30T02:00:00Z") * 1000),
        hold: Some("weekly 92%".to_owned()),
        windows: vec![
            codex_window(WindowKind::FiveHour, 18, "2026-11-23T07:00:00Z", true),
            codex_window(WindowKind::Weekly, 92, "2026-11-30T02:00:00Z", true),
        ],
        ..Codex::default()
    };

    assert_eq!(
        rows(&status)[4],
        "codex: hold: weekly 92% until 11-30 02:00Z; 5h 18%, weekly 92%"
    );
}

#[test]
fn agys_unreadable_answer_is_said_in_one_row_never_as_a_share() {
    let mut status = idle();
    status.agy = Agy {
        groups: Vec::new(),
        error: Some("its usage query exited 127".to_owned()),
        seen: Some(now() * 1000),
        guard: None,
    };

    let shown = rows(&status);

    assert!(
        shown.contains(&"agy usage unreadable: its usage query exited 127".to_owned()),
        "{}",
        shown.join("\n")
    );
    assert!(
        shown.iter().all(|row| !row.contains('%')),
        "{}",
        shown.join("\n")
    );
}

#[test]
fn an_unreadable_codex_says_why_and_never_reads_as_zero() {
    let mut status = idle();
    status.codex = Codex {
        unreadable: Some("it did not answer within 20s".to_owned()),
        ..Codex::default()
    };
    assert_eq!(
        rows(&status)[4],
        "codex usage unreadable: it did not answer within 20s"
    );

    // A hold from an earlier reading is not forgotten while Codex can't be read.
    status.codex.verdict = ClaudeState::Hold;
    status.codex.hold = Some("5h 93%".to_owned());
    status.codex.until = Some(at("2026-11-23T07:00:00Z") * 1000);
    assert_eq!(
        rows(&status)[4],
        "codex usage unreadable: it did not answer within 20s; held: 5h 93% until 07:00Z"
    );
}

#[test]
fn a_status_record_from_before_codex_still_reads() {
    let mut value = serde_json::to_value(idle()).unwrap_or_default();
    if let Some(object) = value.as_object_mut() {
        object.remove("codex");
    }
    let old: Status = serde_json::from_value(value).unwrap_or_else(|_| idle());
    assert_eq!(old.codex, Codex::default());
}

#[test]
fn agy_with_no_reading_yet_says_so() {
    let shown = rows(&idle());
    assert!(
        shown.contains(&"agy: no reading yet".to_owned()),
        "{}",
        shown.join("\n")
    );
}

const USAGE: &str = r#"{"command":{"data":{"groups":[{"name":"Gemini Models","buckets":[
    {"window":"5h","remaining_fraction":0.7,"reset_time":"2099-01-01T00:00:00Z"},
    {"window":"weekly","remaining_fraction":0.93,"reset_time":"2099-01-07T00:00:00Z"}]}]}}}"#;

#[test]
fn an_answer_that_reads_is_a_reading_of_its_groups_taken_when_it_landed() {
    let agy = Agy::read(Ok(USAGE.to_owned()), 1_700_000_000_000);

    assert_eq!(agy.error, None);
    assert_eq!(agy.seen, Some(1_700_000_000_000));
    assert_eq!(agy.groups.len(), 1);
    assert_eq!(agy.groups[0].name, "Gemini Models");
}

#[test]
fn a_failed_query_and_a_garbled_answer_are_each_a_reading_with_a_reason_and_no_group() {
    let failed = Agy::read(Err("exited 127".to_owned()), 5);
    assert_eq!(failed.error.as_deref(), Some("exited 127"));
    assert!(failed.groups.is_empty());
    assert_eq!(failed.seen, Some(5));

    let garbled = Agy::read(Ok("not json".to_owned()), 5);
    assert_eq!(garbled.error.as_deref(), Some("its answer is not JSON"));
    assert!(garbled.groups.is_empty());
}

#[test]
fn a_reading_is_fresh_for_the_time_it_is_given_from_when_it_was_taken() {
    let agy = Agy::read(Ok(USAGE.to_owned()), 1_000_000);
    let five_minutes = 300_000;

    assert!(agy.fresh(1_000_000, five_minutes));
    assert!(agy.fresh(1_000_000 + five_minutes - 1, five_minutes));
    assert!(!agy.fresh(1_000_000 + five_minutes, five_minutes));
    // A clock that went back does not make an old reading new.
    assert!(!agy.fresh(1_000_000 - 1, five_minutes));
    assert!(!Agy::default().fresh(1_000_000, five_minutes), "none taken");
}

#[test]
fn agys_quota_is_back_once_every_window_stands_under_the_mark() {
    let now = 1_000_000;
    let window = |window, state| GroupWindow { window, state };
    let used = |used_percent, resets| WindowState::Used {
        used_percent,
        resets,
    };
    let read = |weekly| Agy {
        groups: vec![QuotaGroup {
            name: "Gemini Models".to_owned(),
            windows: vec![
                window(WindowKind::FiveHour, WindowState::Unused),
                window(WindowKind::Weekly, weekly),
            ],
        }],
        seen: Some(900_000),
        ..Agy::default()
    };
    assert_eq!(
        read(used(0, now + 1)).back(Group::Gemini, now, 90.0),
        Some(900_000)
    );
    assert_eq!(
        read(used(89, now + 1)).back(Group::Gemini, now, 90.0),
        Some(900_000)
    );
    assert_eq!(read(used(95, now + 1)).back(Group::Gemini, now, 90.0), None);
    assert_eq!(
        read(used(95, now)).back(Group::Gemini, now, 90.0),
        Some(900_000),
        "reset since"
    );
    assert_eq!(
        read(WindowState::Unknown).back(Group::Gemini, now, 90.0),
        None
    );
    let failed = Agy::read(Err("exited 127".to_owned()), 5);
    assert_eq!(failed.back(Group::Gemini, now, 90.0), None);
}
