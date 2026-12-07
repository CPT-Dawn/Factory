//! The cockpit feed's contract at the binary seam: what `factory` prints for the CockPit,
//! checked against the pinned copy of the CockPit repo's v2 schema
//! (`contract/cockpit-feed.v2.schema.json`, ADR 0005). No command prints a v2 feed yet:
//! `factory bar --json` still prints version 1, which the copy refuses. `factory cockpit --json`
//! (#229) turns this into the check that its feed passes.

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::support::Sandbox;

/// The pinned copy, as CockPit published it. Changing it is a contract change.
const SCHEMA: &str = include_str!("../../../../contract/cockpit-feed.v2.schema.json");

/// The SHA-256 of CockPit's `contract/cockpit-feed.v2.schema.json` that the copy pins.
const PINNED: &str = "4f727c7ccabe27eb92e902b612d3b609a8550652a837c143271071ec14fd227d";

/// The pinned schema, once the copy is checked to be the one it pins.
fn pinned_schema() -> jsonschema::Validator {
    let digest: String = Sha256::digest(SCHEMA.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(
        digest, PINNED,
        "contract/cockpit-feed.v2.schema.json is not the copy it pins; re-pin it from CockPit (contract/README.md)"
    );
    let schema: Value = serde_json::from_str(SCHEMA).unwrap();
    jsonschema::options()
        .should_validate_formats(true)
        .build(&schema)
        .unwrap()
}

#[test]
fn the_pinned_v2_schema_refuses_the_bar_feed_for_its_version_1() {
    let sandbox = Sandbox::new();

    let out = sandbox.factory(&["bar", "--json"]);

    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{out:?}");
    let feed: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(feed["version"], 1, "{feed}");
    let errors: Vec<String> = pinned_schema()
        .iter_errors(&feed)
        .map(|e| format!("{e} at {}", e.instance_path()))
        .collect();
    assert!(
        errors.iter().any(|e| e.ends_with(" at /version")),
        "{errors:?}"
    );
}
