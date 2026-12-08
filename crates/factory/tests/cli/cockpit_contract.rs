//! The cockpit feed's contract at the binary seam: what `factory cockpit --json` prints for the
//! CockPit, checked against the pinned copy of the CockPit repo's v3 schema
//! (`contract/cockpit-feed.v3.schema.json`, ADR 0005). Every feed test checks its feed here.

use std::fs;
use std::path::Path;

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::support::Sandbox;

/// The pinned copy, as CockPit published it. Changing it is a contract change.
const SCHEMA: &str = include_str!("../../../../contract/cockpit-feed.v3.schema.json");

/// The SHA-256 of CockPit's `contract/cockpit-feed.v3.schema.json` that the copy pins.
const PINNED: &str = "e02f7dffd71288a5a69abf27c781c23a41d5db5aea78594c34c9b55a81852483";

/// The pinned schema, once the copy is checked to be the one it pins.
fn pinned_schema() -> jsonschema::Validator {
    let digest: String = Sha256::digest(SCHEMA.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(
        digest, PINNED,
        "contract/cockpit-feed.v3.schema.json is not the copy it pins; re-pin it from CockPit (contract/README.md)"
    );
    let schema: Value = serde_json::from_str(SCHEMA).unwrap();
    jsonschema::options()
        .should_validate_formats(true)
        .build(&schema)
        .unwrap()
}

/// Fails unless `feed` is a document the pinned v3 schema takes.
pub(crate) fn assert_valid(feed: &Value) {
    let errors: Vec<String> = pinned_schema()
        .iter_errors(feed)
        .map(|e| format!("{e} at {}", e.instance_path()))
        .collect();
    assert!(errors.is_empty(), "{errors:#?}\n{feed}");
}

/// Each pinned example of `dir` under `contract/examples`, by its file name.
fn examples(dir: &str) -> Vec<(String, Value)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../contract/examples")
        .join(dir);
    let mut found: Vec<(String, Value)> = fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|entry| {
            let path = entry.unwrap().path();
            let text = fs::read_to_string(&path).unwrap();
            (
                path.file_name().unwrap().to_string_lossy().into_owned(),
                serde_json::from_str(&text).unwrap(),
            )
        })
        .collect();
    found.sort_by(|a, b| a.0.cmp(&b.0));
    assert!(!found.is_empty(), "no examples in {}", dir.display());
    found
}

#[test]
fn the_pinned_schema_takes_its_examples_and_refuses_what_it_must() {
    let schema = pinned_schema();
    for (name, example) in examples("cockpit-feed-v3") {
        assert!(schema.is_valid(&example), "{name} refused");
    }
    for (name, example) in examples("cockpit-feed-v3-refused") {
        assert!(!schema.is_valid(&example), "{name} taken");
    }
}

#[test]
fn the_cockpit_feed_passes_the_pinned_v3_schema() {
    let sandbox = Sandbox::new();

    let out = sandbox.factory(&["cockpit", "--json"]);

    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{out:?}");
    let feed: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(feed["version"], 3, "{feed}");
    assert_valid(&feed);
}

#[test]
fn the_running_daemons_feed_passes_the_pinned_v3_schema() {
    let sandbox = Sandbox::new();
    assert_eq!(sandbox.factory(&["monitor", "status"]).code, 0);

    let out = sandbox.factory(&["cockpit", "--json"]);

    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{out:?}");
    let feed: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(feed["version"], 3, "{feed}");
    assert_valid(&feed);
}
