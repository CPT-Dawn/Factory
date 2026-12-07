# Contracts Factory keeps with other repos

## The cockpit feed

`cockpit-feed.v2.schema.json` is a pinned copy of the CockPit repo's `contract/cockpit-feed.v2.schema.json` (ADR 0005): the schema of the v2 document `factory cockpit --json` is to print for the CockPit tablet. CockPit owns it.

- The copy is byte for byte CockPit's. `crates/factory-core/tests/cockpit_contract.rs` holds its SHA-256 and fails when the two part; it also checks that the copy takes a glance feed and refuses a holder, slot owner or waiter.
- No command prints a v2 feed yet. Once `factory cockpit --json` does (#229), its tests check what it prints against this copy.
- Changing the copy is a contract change. Change the schema in CockPit first, then copy it here, update the SHA-256 in that test, and say in the commit that the contract changed.
