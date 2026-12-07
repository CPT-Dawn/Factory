//! The cockpit feed from a snapshot: the forms a figure takes, and the counts no fake reaches
//! cheaply. The binary's tests check whole feeds against the pinned schema.

use factory_core::cockpit::{self, Feed, Row, Snapshot, Tone, age};
use factory_core::lab::room::Room;
use factory_core::status::{Lead, Leads};

fn lead(name: &str, state: &str) -> Lead {
    Lead {
        name: name.to_owned(),
        state: state.to_owned(),
        status: state.to_owned(),
        pane: "w1:p1".to_owned(),
        report: None,
        session: None,
        tokens: None,
        asked: false,
        compacting: false,
        subagents: Vec::new(),
    }
}

fn snapshot() -> Snapshot {
    Snapshot {
        now: 1_800_000_000_000,
        claude: Default::default(),
        codex: Default::default(),
        agy: Default::default(),
        agy_hold_at: factory_core::quota::AGY_HOLD_AT_PERCENT,
        leads: Leads {
            error: None,
            monitor: false,
            leads: Vec::new(),
        },
        ci: Default::default(),
        vps_runners: Vec::new(),
        lab: Default::default(),
        host: Default::default(),
    }
}

fn texts(feed: &Feed, id: &str) -> Vec<(String, String)> {
    feed.sections
        .iter()
        .find(|s| s.id == id)
        .map(|s| {
            s.rows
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
fn leads_count_waiting_ones_as_running_finished_ones_as_idle_and_dead_ones_not_at_all() {
    let mut snapshot = snapshot();
    snapshot.leads.leads = vec![
        lead("lead-a", "working"),
        lead("lead-b", "waiting"),
        lead("lead-c", "asking"),
        lead("lead-d", "blocked"),
        lead("lead-e", "finished"),
        lead("lead-f", "dead"),
    ];

    let feed = cockpit::feed(&snapshot);

    assert_eq!(
        texts(&feed, "leads"),
        pairs(&[("running", "2"), ("waiting on owner", "2"), ("idle", "1")])
    );
    assert!(!format!("{feed:?}").contains("lead-"), "{feed:?}");
}

#[test]
fn a_room_below_zero_is_critical_and_a_hair_below_is_no_minus_zero() {
    let mut snapshot = snapshot();
    snapshot.host = cockpit::Host {
        total_mb: 32 * 1024,
        available_mb: 8 * 1024,
        cpu_percent: None,
    };
    snapshot.lab.room = Some(Room {
        free_mb: -1536,
        ..Room::default()
    });
    let feed = cockpit::feed(&snapshot);
    assert_eq!(
        texts(&feed, "host"),
        pairs(&[("memory", "24.0/32.0 GiB"), ("room", "-1.5 GiB")])
    );
    let host = feed.sections.iter().find(|s| s.id == "host");
    let room_tone = host.and_then(|s| {
        s.rows.iter().find_map(|row| match row {
            Row::Text { label, tone, .. } if label == "room" => Some(*tone),
            _ => None,
        })
    });
    assert_eq!(room_tone, Some(Tone::Critical));

    snapshot.lab.room = Some(Room {
        free_mb: -20,
        ..Room::default()
    });
    let feed = cockpit::feed(&snapshot);
    assert!(texts(&feed, "host").contains(&("room".to_owned(), "0.0 GiB".to_owned())));
}

#[test]
fn a_host_whose_memory_cannot_be_read_is_a_read_failed() {
    let feed = cockpit::feed(&snapshot());
    let host = feed.sections.iter().find(|s| s.id == "host");
    assert_eq!(host.and_then(|s| s.error.as_deref()), Some("read failed"));
    assert!(feed.glance.iter().all(|chip| chip.id != "host"));
}

#[test]
fn the_daemon_down_feed_has_every_section_and_only_the_systems_chip() {
    let feed = cockpit::daemon_down(1_800_000_000_000);

    assert_eq!(feed.version, 2);
    let ids: Vec<&str> = feed.sections.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "systems",
            "leads",
            "queue",
            "harnesses",
            "host",
            "lab",
            "ci"
        ]
    );
    assert_eq!(cockpit::line(&feed), "systems daemon down");
}
