//! The cockpit feed's contract: the pinned copy of the CockPit repo's v2 schema
//! (`contract/cockpit-feed.v2.schema.json`, ADR 0005). The feed's own tests check what the
//! factory prints against it; these check the copy itself.

use std::error::Error;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// The pinned copy, as CockPit published it. Changing it is a contract change.
const SCHEMA: &str = include_str!("../../../contract/cockpit-feed.v2.schema.json");

/// The SHA-256 of CockPit's `contract/cockpit-feed.v2.schema.json` this copy pins
/// (see `contract/README.md`).
const PINNED: &str = "6374f30703a9d5f3d02994357554700a0066651a6a386630a462129bee2c4381";

fn validator() -> Result<jsonschema::Validator, Box<dyn Error>> {
    let schema: Value = serde_json::from_str(SCHEMA)?;
    Ok(jsonschema::options()
        .should_validate_formats(true)
        .build(&schema)?)
}

fn errors(doc: &Value) -> Result<Vec<String>, Box<dyn Error>> {
    Ok(validator()?
        .iter_errors(doc)
        .map(|e| format!("{e} at {}", e.instance_path()))
        .collect())
}

/// A glance feed: every section, one system down, the work in counts.
fn glance() -> Value {
    json!({
        "version": 2,
        "generated": "2026-12-07T18:00:00.000Z",
        "glance": [
            { "id": "systems", "label": "\u{f048b}", "text": "1 down", "tone": "critical" },
            { "id": "leads", "label": "\u{f0207}", "text": "2 running", "tone": "busy" }
        ],
        "sections": [
            { "id": "systems", "title": "Systems", "rows": [
                { "kind": "text", "label": "docker", "text": "down", "tone": "critical" }
            ] },
            { "id": "leads", "title": "Leads", "rows": [
                { "kind": "text", "label": "running", "text": "2", "tone": "busy" },
                { "kind": "text", "label": "waiting on owner", "text": "1", "tone": "warn" }
            ] },
            { "id": "queue", "title": "Queue", "rows": [
                { "kind": "text", "label": "waiting", "text": "3", "tone": "busy" },
                { "kind": "text", "label": "oldest", "text": "14m", "tone": "warn" }
            ] },
            { "id": "harnesses", "title": "Harnesses", "rows": [
                { "kind": "meter", "label": "claude 5h", "value": 0.03, "text": "3%",
                  "tone": "ok", "until": "2026-12-07T20:14:31.250Z" }
            ] },
            { "id": "host", "title": "Host", "rows": [
                { "kind": "meter", "label": "memory", "value": 0.62, "text": "62%", "tone": "ok" }
            ] },
            { "id": "lab", "title": "Lab", "rows": [
                { "kind": "meter", "label": "slots", "value": 0.5, "text": "2/4 active", "tone": "busy" }
            ] },
            { "id": "ci", "title": "CI", "rows": [
                { "kind": "text", "label": "OWNER/REPO", "text": "green", "tone": "ok" }
            ] }
        ]
    })
}

#[test]
fn the_pinned_schema_is_the_copy_cockpit_published() {
    let digest = Sha256::digest(SCHEMA.as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        hex, PINNED,
        "contract/cockpit-feed.v2.schema.json differs from the copy it pins; re-pin it from CockPit"
    );
}

#[test]
fn the_pinned_schema_takes_a_glance_feed() -> Result<(), Box<dyn Error>> {
    let found = errors(&glance())?;
    assert!(found.is_empty(), "{found:?}");
    Ok(())
}

#[test]
fn the_pinned_schema_refuses_a_row_that_names_a_holder_or_waiter() -> Result<(), Box<dyn Error>> {
    let leads_row = |row: Value| {
        let mut doc = glance();
        doc["sections"][1]["rows"][0] = row;
        doc
    };
    for named in [
        leads_row(json!({ "kind": "text", "label": "lead-a", "text": "working", "tone": "busy" })),
        leads_row(json!({ "kind": "text", "label": "running", "text": "lead-a", "tone": "busy" })),
        leads_row(
            json!({ "kind": "text", "label": "running", "text": "2", "tone": "busy",
                          "holder": "lead-a" }),
        ),
        leads_row(
            json!({ "kind": "text", "label": "running", "text": "2", "tone": "busy",
                          "url": "https://github.com/OWNER/REPO/pull/1198" }),
        ),
    ] {
        assert!(
            !errors(&named)?.is_empty(),
            "the schema took {}",
            named["sections"][1]
        );
    }
    Ok(())
}
