# Gantry

One Rust binary, `gantry`, and the daemon it runs, that runs coding agents on one Linux workstation. The spec is issue #1. Its tickets are sub-issues with native blocked-by edges.

- Layout: a Cargo workspace of three crates. `crates/gantry-core` is the pure domain: no I/O, no clock, no processes. `crates/gantry-adapters` drives each external tool. A tool is a plain type there, and a trait only where the code has more than one implementation or a unit test needs a fake. `crates/gantry` is the CLI, the daemon and the `devlab` multicall. Spec #1, "Workspace of three crates".
- Every command keeps the **output contract**: one line on stdout by default (about 200 characters, naming a file when there is more), silent while waiting, `--json` everywhere, and exit codes from the one table in the code. Spec #1, "Output contract". The exceptions are the hooks, which speak Claude Code's protocol, `gantry recall`, which prints one line per match (spec #328), and `devlab each`, which prints one as each item ends.
- **Parity**: invoked as `devlab`, the binary matches the golden transcripts (#13) byte for byte in stdout, stderr and exit code. Error text that `gantry stats`' classifier (`crates/gantry-core/src/stats/classify.rs`) matches stays exactly as it is. A change to a golden file is a behaviour change: the commit says so.

## Done

- The gate is `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`, as CI runs it. CI also runs one test the gate leaves out, since it builds the binary a second time: `cargo test --test installed_hook -- --ignored`.
- The pre-push hook in `.githooks` runs the gate before every push of the checked-out branch (a push that only deletes branches skips it); enable it with `git config core.hooksPath .githooks`.
- Tests drive the built binary with a temp state and runtime directory, and with scripted fakes of adb, docker, systemctl, gh, agy, codex and claude on PATH. They need no devlab lease, phone or stack. Only #19 and #20 work on the real machine.

## Releases

- Nothing to do: `security-release.yml` releases security fixes the same day and everything else weekly, and merging the release PR (`release-pr.yml` keeps it current) releases that day. A major version waits for the owner to merge that PR: never merge it for them.
- Never bump the version on `main` yourself: an untagged version there is released at once. What a user would notice goes under Unreleased in `CHANGELOG.md` and becomes the release notes.
- `packaging/` holds the units a download installs. DotFiles has the owner's copy, with commit signing added: change both.
- `CONTRIBUTING.md`, Releases, has the undo, the dry run and the release by hand.

## Public repo

- Paths in code, tests, docs and commits use `$HOME`, `~` or a temp dir. Real home directories, usernames, hostnames and device serials stay out of the repo.

## Agent skills

- Issue tracker: GitHub issues on `CPT-Dawn/Gantry` through `gh`. Sub-issues and blocking are described in `docs/agents/issue-tracker.md`.
- Triage labels: the five canonical names, unchanged (`docs/agents/triage-labels.md`).
- Domain docs: single context, with `GLOSSARY.md` and `docs/adr/` at the root (`docs/agents/domain.md`).

<!-- gantry:begin: gantry init writes this section; edit outside it -->
## Gantry

- Agent-first: agents write, review, land and maintain the code here. The owner decides what the product does and does not read the code, so what no check proves, nobody has checked. A rule that matters is a check whose failure says the fix, and prose holds only what a check can't.
- The next agent starts cold and copies the code it finds. Keep one way to do each thing: a change moves every caller, deletes the path it replaces, and corrects the docs and comments that describe it. Keep an old path only for released builds, saved data or outside users that need it, and say which.
- Tests: take the expected value from the spec, never from what the code returns, and see each new test fail without its change. Loosening, skipping or deleting a check to get to green needs a reason from the spec, in the commit.
- Gate: `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`
- Verify: `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`
- Work is done when the gate passes. The verify is the full run: once, after review, before the push.
- Hooks: Gantry's hooks watch every tool call. A command they refuse says why: do what it says, never work around it.
- The repo keeps a pre-push hook in `.githooks`; enable it with `git config core.hooksPath .githooks`.
- Lab: this repo declares no stacks or devices, so it takes no devlab lease.
<!-- gantry:end -->
