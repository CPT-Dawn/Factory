# Tests seed legacy and racing state through one fixture

Tests sit at the binary and at the core's pure functions. Some state can come from neither: a row an earlier build wrote (`lead.pending_run`, a chief of staff kept by pane alone), a store at an older schema, a crash between two writes, or two callers racing for one ledger line. Reviews kept counting the only way to reach that state as a seam violation, and a migration test was dropped for it (#107, #110, #131). On 2026-12-01 the owner settled it (Factory#134): tests may seed persisted state, the daemon's SQLite stores and the ledger, through one fixture module, `crates/factory/tests/cli/support/seed.rs`, and only to stand in for state an older build wrote or a race the binary can't make deterministic. Everything else still goes through the binary or the core.

The two cases cover what the tests already met. "An older build" is read as another build than this one: an earlier factory, and a newer one, whose store a downgrade meets and which this build must refuse. A newer build is no more reachable from this one than an older build, so it falls under the same reason. "A race" is two callers at once, another writer holding a store's lock, or a crash landing between two of the daemon's writes, whose timing a test can't choose either.

The binary's own unit tests include the same file (`#[path]` in `src/main.rs`) for the race of `Ledger::append_once`, so there is one place to read every direct write, and it uses nothing of the crates it seeds. A test that seeds says in a comment what it stands in for; after the seed it drives the binary as any test does, or for a race the one type that races.

## Considered Options

- **Database files an earlier build made, checked in** (as `ci-main-before-unfinished.db`). Kept for a store whose whole shape matters, and it goes through the fixture too (`seed::copy`). Rejected as the only way: each one is a binary blob a reviewer can't read, made by a build that may no longer compile, and a row added to an existing store (the #107 case) needs the store a test has just made.
- **Building an older commit in the test** and letting it write the state. Rejected: a full build per test, against a toolchain and dependencies that drift.
- **A hidden `factory` command that writes rows.** Rejected: it ships test-only surface in the binary, under the output contract, where any agent can call it.
- **Store and ledger unit tests as a seam of their own**, writing tables in place. Rejected: direct writes spread to every module, with no single place that shows what a test may write or why.
- **No such tests.** Rejected: a migration with no test is how #107's dropped test left `move_pending_runs` unguarded.

## Consequences

- `CODING_STANDARDS.md` ("Seams") lists the third seam and its limits; a direct write outside `seed.rs`, or a seed of state a command could make, is a finding.
- Devlab's database is another program's file, as the session logs under `~/.claude/projects` are: a test sets it up as it sets up a fake, and the seam does not cover it.
- A fault put where persisted state lives (a folder or `/dev/full` in the ledger's place) is environment, not seeding, and stays in the tests that make it.
- The pane-only chief of staff row (#126) moved from a store unit test to the binary: seeded, then watched through `monitor status`. #131's restart test can seed its row the same way.
- Amended 2026-12-14 (#316): a race of a store is tested in the store's own module, `crates/factory/src/store.rs`, through `Store`'s public methods. It is "the one type that races" above: it seeds nothing, writes no SQL of its own, says in a comment which race it stands in for, and makes the race happen by the calls it makes, never by sleeping. Two starts of a review label in one millisecond are two calls. Another connection's write meeting a write's lock is seen through SQLite's busy handler on that connection, the one thing such a test may set on a store's connection directly. A unit test of a store for anything else, and any write to its tables from another module, is still the rejected option above. A clock that steps back is not such a race: the test clock (`FACTORY_CLOCK_SKEW_FILE`) makes it, so it goes through the binary, as `wait_review.rs` does.
- Amended 2026-12-22: the factory no longer moves an older store on. `factory.db` below schema 8 and `lab.db` below schema 3 are refused with one line and left as they were, so the migration tests went, and with them `ci-main-before-unfinished.db` and `seed::copy`. What still stands in for an earlier factory is a store it left at the schema this one reads, a store at an older schema, which must be refused, a `metrics.db`, which is still brought up to date, and a ledger line.
