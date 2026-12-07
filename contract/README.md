# Contracts Factory keeps with other repos

## The cockpit feed

`cockpit-feed.v2.schema.json` is a pinned copy of the CockPit repo's `contract/cockpit-feed.v2.schema.json` (ADR 0005): the schema of the document `factory cockpit --json` prints for the CockPit tablet. CockPit owns it; Factory's tests check the feed against this copy.

- The copy is byte for byte CockPit's. `crates/factory-core/tests/cockpit_contract.rs` holds its SHA-256 and fails when the two part.
- Changing the copy is a contract change. Change the schema in CockPit first, then copy it here, update the SHA-256 in that test, and say in the commit that the contract changed.
