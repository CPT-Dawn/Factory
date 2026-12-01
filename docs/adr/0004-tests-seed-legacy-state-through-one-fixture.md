# Tests seed legacy and racing state through one fixture

Tests sit at the binary and at the core's pure functions. Some state can come from neither: a row an earlier build wrote (`lead.pending_run`, a chief of staff kept by pane alone), a store at an older schema, devlab's database before the cutover, a crash between two writes, or two callers racing for one ledger line. Reviews kept counting the only way to reach that state as a seam violation, and a migration test was dropped for it (#107, #110, #131). On 2026-12-01 the owner settled it (Factory#134): tests may seed persisted state, the daemon's SQLite stores and the ledger, through one fixture module, `crates/factory/tests/cli/support/seed.rs`, and only to stand in for state no command of this build can make or a race the binary can't make deterministic. Everything else still goes through the binary or the core.

The binary's own unit tests include the same file (`#[path]` in `src/main.rs`), so there is one place to read every direct write, and it uses nothing of the crates it seeds. A test that seeds says in a comment what it stands in for; after the seed it drives the binary as any test does, or for a race the one type that races.

## Considered Options

- **Database files an earlier build made, checked in** (as `ci-main-before-unfinished.db`). Kept for a store whose whole shape matters, and it goes through the fixture too (`seed::copy`). Rejected as the only way: each one is a binary blob a reviewer can't read, made by a build that may no longer compile, and a row added to an existing store (the #107 case) needs the store a test has just made.
- **Building an older commit in the test** and letting it write the state. Rejected: a full build per test, against a toolchain and dependencies that drift.
- **A hidden `factory` command that writes rows.** Rejected: it ships test-only surface in the binary, under the output contract, where any agent can call it.
- **Store and ledger unit tests as a seam of their own**, writing tables in place. Rejected: direct writes spread to every module, with no single place that shows what a test may write or why.
- **No such tests.** Rejected: a migration with no test is how #107's dropped test left `move_pending_runs` unguarded.

## Consequences

- `CODING_STANDARDS.md` ("Seams") lists the third seam and its limits; a direct write outside `seed.rs`, or a seed of state a command could make, is a finding.
- A fault put where persisted state lives (a folder or `/dev/full` in the ledger's place) is environment, not seeding, and stays in the tests that make it.
- #131's legacy-row restart test can seed its row through the fixture.
