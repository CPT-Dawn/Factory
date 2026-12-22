# Coding standards

What review checks that tooling does not. The rules under "Enforced by tooling" fail CI on their own, so review skips them.

## Seams

- `factory-core` stays pure. Time, randomness, files and processes come in as arguments or traits. A planner or rule that reads the clock or spawns a process is a finding.
- External tools are reached only through their types in `factory-adapters`. A tool gets a trait only for more than one implementation or for the fake of a unit test that exists; the tests that drive the binary fake the tool itself, as a script on PATH.
- Tests sit at three seams:
  - The binary: argv in; stdout, stderr and exit code out. State is observed through another command.
  - The core's pure functions: table and property tests.
  - Persisted state, seeded through `crates/factory/tests/cli/support/seed.rs` and nothing else: the daemon's SQLite stores and the ledger. Only to stand in for state another build wrote or a race the binary can't make deterministic. Another build is an earlier factory, or a newer one, whose store a downgrade meets. A race is two callers at once (`Ledger::append_once`'s), another writer holding a store's lock, or a crash landing between two of the daemon's writes. The test then drives the binary, or for a race the one type that races, and observes as the other seams do. Each call says in a comment which build or race it stands in for. A race of a store, such as two starts of a review in one millisecond, is tested in the store's own module (`store.rs`) through `Store`'s public methods, seeding nothing and writing no SQL of its own, with the same comment, and makes the race by the calls it makes, not by sleeping; to see a writer meet the lock it may set SQLite's busy handler on that connection. A clock that steps back is not such a race: the test clock (`FACTORY_CLOCK_SKEW_FILE`) makes it, so it goes through the binary. ADR 0004.

  A test that reaches into the daemon's tables or private types any other way is a finding, and so is a seed of state a command could make.
- Settled, so review does not raise them again:
  - The ledger is a public output (factory-stats reads it), and no command prints every event back, such as a `lead-end`. A test that reads it through `Sandbox::ledger` or `ledger_lines` is intended, as `spawn.rs` and `lead_close.rs` do. The daemon's SQLite tables are not.
  - To see what a test did to the world, ask git as a command (`git worktree list`, `git status`) and herdr over its socket, as any client does (`FakeHerdr::listed_workspace_ids`). The fake's own bookkeeping and `Path::exists` are not enough where such a question can be asked. A file a command writes for the user, such as a lead's report, may be read as the output it is.
  - Another program's files that a command reads, such as the session logs under `~/.claude/projects`, are the world a test sets up, as its fakes are, not the daemon's persisted state.
  - A fault put where persisted state lives, such as a folder or `/dev/full` in the ledger's place, is the environment a test sets up, not seeded state.
  - A fake's own tests (`harness.rs`) run the fake script directly, as its users do; that is the seam for a fake, not a reach around the binary.
  - A failure the binary can't be made to hit on purpose, such as a thread spawn that fails, is tested at the core seam through the pure function that decides the outcome (`wait::settled_or`), not left untested.
  - devlab's `adb` (`AdbCli::hand_over`) runs the real adb as its child in the lease command's process group, with no timeout, and passes the signals that stop it on to adb (#201, the owner's ruling). It is the command's own adb, as `devlab run`'s command is the caller's: an `adb logcat` runs as long as the command wants, and an `adb shell` in a process group of its own would lose its terminal.
  - A reserved `.invalid` address (RFC 6761), such as `test@example.invalid` in `support::COMMITTER`, is a fixture and not an email identity leak. A real address in a test is.
- A test waits on observable state with a deadline. A fixed sleep in a test is a finding.

## Behaviour

- The output contract (AGENTS.md) holds for every command. A new exit code or a second line of output is a finding unless the spec names it.
- Every external process has a timeout and runs in its own process group, which is killed whole on timeout.
- No external command runs while a SQLite write transaction is open.
- The CLI waits by sending the daemon a request that is answered when the event fires. A sleep-and-poll loop in the CLI is a finding. Polling GitHub from the daemon uses conditional requests.
- A daemon restart loses no lease, wait or cooldown: that state lives in SQLite. Lease ids are monotonic and never reused.
- An error is one line the agent can act on: what failed and what to do next.

## Enforced by tooling

- Formatting: `cargo fmt --check`.
- Lints: `cargo clippy --all-targets -- -D warnings`, with the workspace lints in the root `Cargo.toml`.
