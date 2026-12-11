<div align="center">

<img src="assets/logo.svg" width="96" alt="Factory logo">

# Factory

**The agents write the code. One daemon does the waiting.**

A Rust harness for an agent software factory on one Linux workstation.<br>
Claude Code agents build, a reviewer from another vendor checks their work, and a single daemon<br>
does the polling, pacing and bookkeeping, so no agent burns tokens watching a spinner.

[![CI](https://img.shields.io/github/actions/workflow/status/CPT-Dawn/Factory/ci.yml?branch=main&style=flat-square&label=CI)](https://github.com/CPT-Dawn/Factory/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/rust-stable-orange?style=flat-square&logo=rust)](Cargo.toml)
[![License](https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-blue?style=flat-square)](#licence)

[What it does](#what-it-does) · [How it works](#how-it-works) · [Commands](docs/commands.md) · [Glossary](GLOSSARY.md) · [Decisions](docs/adr/)

</div>

> [!NOTE]
> **This is a personal project.** Factory runs one PC, mine, with its phones, its plans and its opinions built in. It's public for the free CI. Ideas and bug reports are welcome as [issues](https://github.com/CPT-Dawn/Factory/issues), but don't expect it to fit your machine without some surgery.

## What it does

- **Waits so the agents don't.** `factory wait ci|review|lead|lease` blocks on the daemon in silence and prints one line when the thing finishes. A pending CI run costs an agent zero tokens instead of a polling loop.
- **Runs leads unattended.** `factory lead spawn` gives a spec its branch, worktree and herdr workspace and gets the worktree ready. Once the branch merges, it cleans all of that up. A context steward compacts a lead at a natural break, before it runs out of room.
- **Gets a second opinion from another vendor.** `factory review` sends the diff to Gemini (agy), then Codex, then Claude, whichever has quota left first, and holds the round cap so a review can't loop forever.
- **Paces the work to the plans.** The quota keeper tracks each harness's 5-hour and weekly windows and holds new work before the plan runs dry. A surprise 429 once stopped six subagents mid-ticket, and [there's a write-up](docs/claude-quota.md).
- **Lends out the lab.** `factory lab` (also `devlab`) leases phones, emulators and local Supabase stacks to one holder at a time. A new lead, stack or emulator gets in only while there's memory to spare, measured against what similar work actually used.
- **Guards the PC from its own agents.** `factory hook` answers Claude Code's hooks in about 2 ms. Among other things, it refuses `npm`, `killall`, a CPU burner with no quota on it, a commit that adds a private address, and a lead editing the harness it runs on.
- **Feeds the desk display.** The daemon publishes one feed to the [CockPit](https://github.com/CPT-Dawn/CockPit) on the tablet next to the monitor. It holds only counts of quotas, work in flight, red CI and the Docket.

## How it works

```mermaid
flowchart LR
    spec([Spec issue]) --> lead["Lead<br/><sub>Claude Code</sub>"]
    lead -->|tickets| impl["Implementers<br/><sub>one worktree each</sub>"]
    impl -->|diff| review{{factory review}}
    review --> agy[Gemini] & codex[Codex] & claude[Claude]
    impl -. "factory wait ci" .-> daemon[("factory daemon")]
    lead -. "factory wait lead" .-> daemon
    daemon <--> gh[GitHub]
    daemon --> lab["Lab<br/><sub>phones · emulators · stacks</sub>"]
    daemon --> cockpit["CockPit<br/><sub>desk tablet</sub>"]
```

The daemon runs as a systemd user socket that `factory install` sets up, and reads its config from `~/.config/factory/config.toml`. Everything else is a client: it connects, asks, and gets one line back.

## House rules

Every command keeps the same output contract, because its main readers are agents who pay for every byte they read:

- **One line on stdout**, about 200 characters, naming a file when there's more to say. Nothing at all while it waits.
- **`--json` everywhere**, for scripts.
- **Exit codes from one table** in the code:

| Code | Meaning | | Code | Meaning |
| ---: | --- | --- | ---: | --- |
| `0` | ok | | `75` | busy or out of quota |
| `2` | usage | | `76` | device lost |
| `3` | precondition, config or daemon unreachable | | `77` | emulator |
| `4` | no lease | | `78` | stack |
| `10` | needs attention | | `124` | timeout, so wait again |

The hooks are the one exception. They speak Claude Code's hook protocol, not the one-line rule.

## Under the hood

| Crate | What it holds |
| --- | --- |
| [`factory-core`](crates/factory-core) | The pure domain: admission, quotas, leads, reviews, the cockpit feed. No I/O, no clock, no processes. |
| [`factory-adapters`](crates/factory-adapters) | Every external tool (adb, docker, systemd, gh, git, herdr, the reviewers) behind a trait that has a fake. |
| [`factory`](crates/factory) | The CLI, the daemon, and the `devlab` multicall, which matches the old tool byte for byte. |

```sh
cargo build --release
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
```

The tests drive the built binary against scripted fakes of adb, docker, systemctl, gh, herdr, agy, codex and claude. They need no phone, stack or API key. No phones were harmed in the running of this test suite.

## Documentation

| Page | What it covers |
| --- | --- |
| [Command reference](docs/commands.md) | Every command in full detail: leads, worktrees, hooks, waits |
| [Glossary](GLOSSARY.md) | The words the code and docs use, and the ones they avoid |
| [Decisions](docs/adr/) | Why it's built the way it is, one ADR at a time |
| [Quotas](docs/claude-quota.md) | How the Claude and [Codex](docs/codex-quota.md) usage windows are kept |
| [Lab reservations](docs/lab-reserve.md) · [lab events](docs/lab-events.md) | Setting stack slots aside, and what the lab logs |
| [Notify night](docs/notify-night.md) | The checklist for delivering events into live sessions |
| [Stats](docs/stats.md) | What the daemon measures and where it keeps it |

## Licence

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT licence](LICENSE-MIT), at your option.
