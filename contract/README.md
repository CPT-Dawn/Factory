# Contracts Factory keeps with other repos

## The cockpit feed

`cockpit-feed.v3.schema.json` is a pinned copy of the CockPit repo's `contract/cockpit-feed.v3.schema.json` (ADR 0005): the schema of the v3 document `factory cockpit --json` prints for the CockPit tablet. CockPit owns it. `examples/cockpit-feed-v3` holds CockPit's examples of documents it takes, and `examples/cockpit-feed-v3-refused` those it must refuse, copied from the same commit.

- The copy is byte for byte CockPit's. `crates/factory/tests/cli/cockpit_contract.rs` holds its SHA-256 and refuses to check anything against a copy that differs, and checks that the copy takes every example and refuses every refused one.
- That test drives the binary and checks what `factory cockpit --json` prints against the copy, and every other cockpit test checks its feed there too. factory-core's cockpit tests read each example into the feed's types and back, unchanged.
- Changing the copy is a contract change. Change the schema in CockPit first, then copy it and its examples here, update the SHA-256 in that test, and say in the commit that the contract changed.
