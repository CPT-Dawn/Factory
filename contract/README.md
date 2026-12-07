# Contracts Factory keeps with other repos

## The cockpit feed

`cockpit-feed.v2.schema.json` is a pinned copy of the CockPit repo's `contract/cockpit-feed.v2.schema.json` (ADR 0005): the schema of the v2 document `factory cockpit --json` is to print for the CockPit tablet. CockPit owns it.

- The copy is byte for byte CockPit's. `crates/factory/tests/cli/cockpit_contract.rs` holds its SHA-256 and refuses to check anything against a copy that differs.
- That test drives the binary and checks what it prints against the copy. No command prints a v2 feed yet, so today it checks that the copy refuses `factory bar --json`'s version 1; once `factory cockpit --json` prints version 2 (#229), it checks that the feed passes.
- Changing the copy is a contract change. Change the schema in CockPit first, then copy it here, update the SHA-256 in that test, and say in the commit that the contract changed.
