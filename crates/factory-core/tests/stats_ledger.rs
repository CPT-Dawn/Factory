//! Ledger lines become rows of the metrics store's `events` table under the ids factory-stats
//! gave them (`Bun.hash(line).toString(16)`), so a pass over a ledger the bun tool already read
//! adds nothing twice.

use factory_core::stats::ledger::event_row;

/// `Bun.hash(s).toString(16)` as bun 1.4.5 printed it.
const BUN_HASHES: &[(&str, &str)] = &[
    ("", "409638ee2bde459"),
    ("a", "28d2053309d28531"),
    ("ab", "bc9ce12eaf0083ec"),
    ("abc", "2a4f1d7cb516c72"),
    ("abcd", "48dfe2b09ab52113"),
    ("hello world", "668d5e431c3b2573"),
    ("0123456789abcdef", "c304e72c387cd229"),
    ("0123456789abcdefg", "b496f8f306600195"),
    ("é", "18c024238894ecca"),
    ("naïve café", "a2731f4e3fafe2da"),
    ("é∑", "4048ba31400e4796"),
    ("emoji 😀 here", "eb33c40420694d54"),
];

#[test]
fn an_event_keeps_the_id_bun_hashed_for_its_line() {
    let line = r#"{"ts":"2026-11-23T05:00:00.000Z","type":"review","label":"t1-r1","harness":"0123456","round":1}"#;
    let row = event_row(line).expect("an event");
    assert_eq!(row.id, "eeca7b9e940e6ee7");
    assert_eq!(row.ts, 1_795_410_000);
    assert_eq!(row.kind, "review");
    assert_eq!(row.repo, None);
    assert_eq!(row.data, line);
}

#[test]
fn ids_match_bun_for_every_length_and_script() {
    for (text, id) in BUN_HASHES {
        assert_eq!(
            factory_core::stats::ledger::bun_hash(text.as_bytes()),
            u64::from_str_radix(id, 16).unwrap(),
            "{text:?}"
        );
    }
    for (n, id) in [
        (47, "4d49acfeb563d7a8"),
        (48, "971f37626c3afdce"),
        (49, "f38f5ae335462355"),
    ] {
        assert_eq!(
            factory_core::stats::ledger::bun_hash("x".repeat(n).as_bytes()),
            u64::from_str_radix(id, 16).unwrap(),
            "x * {n}"
        );
    }
    for (n, id) in [(96, "22c40f58e2f0441e"), (97, "31f5756ce3358217")] {
        assert_eq!(
            factory_core::stats::ledger::bun_hash("y".repeat(n).as_bytes()),
            u64::from_str_radix(id, 16).unwrap(),
            "y * {n}"
        );
    }
    assert_eq!(
        factory_core::stats::ledger::bun_hash("z".repeat(200).as_bytes()),
        0xf90dce1a534c257f
    );
}

#[test]
fn a_line_with_no_moment_or_no_type_is_no_event() {
    for line in [
        "",
        "not json",
        r#"{"type":"review"}"#,
        r#"{"ts":"yesterday","type":"review"}"#,
        r#"{"ts":"2026-11-23T05:00:00.000Z"}"#,
        r#"{"ts":"2026-11-23T05:00:00.000Z","type":""}"#,
    ] {
        assert_eq!(event_row(line), None, "{line:?}");
    }
}

#[test]
fn a_repo_is_kept_only_when_it_is_text() {
    let row =
        event_row(r#"{"ts":"2026-11-23T05:00:00Z","type":"lead-start","repo":"App"}"#).unwrap();
    assert_eq!(row.repo.as_deref(), Some("App"));
    let row = event_row(r#"{"ts":"2026-11-23T05:00:00Z","type":"lead-start","repo":42}"#).unwrap();
    assert_eq!(row.repo, None);
}
