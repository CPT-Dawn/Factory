<div align="center">

<img src="assets/logo.svg" width="96" alt="Gantry logo">

# Gantry

**The agents write the code. One daemon does the waiting.**

A Rust harness for coding agents on one Linux workstation.<br>
Claude Code agents build, a reviewer from another vendor checks their work, and a single daemon<br>
does the polling, pacing and bookkeeping, so no agent burns tokens watching a spinner.

[![CI](https://img.shields.io/github/actions/workflow/status/CPT-Dawn/Gantry/ci.yml?branch=main&style=flat-square&label=CI)](https://github.com/CPT-Dawn/Gantry/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/rust-stable-orange?style=flat-square&logo=rust)](Cargo.toml)
[![License](https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-blue?style=flat-square)](#licence)

[What it does](#what-it-does) · [How it works](#how-it-works) · [Commands](docs/commands.md) · [Glossary](GLOSSARY.md) · [Decisions](docs/adr/)

</div>

> [!NOTE]
> **This is a personal project.** Gantry runs one PC, mine, with its phones, its plans and its opinions built in. It's public for the free CI. Ideas and bug reports are welcome as [issues](https://github.com/CPT-Dawn/Gantry/issues), but don't expect it to fit your machine without some surgery.

## What it does

- **Waits so the agents don't.** `gantry wait ci|review|claude|lease` blocks on the daemon in silence and prints one line when the thing finishes. A pending CI run costs an agent zero tokens instead of a polling loop.
- **Readies worktrees.** `gantry worktree setup` runs a repo's install step in a fresh worktree before an agent starts in it.
- **Gets a second opinion from another vendor.** `gantry review` sends the diff to Gemini (agy), then Codex, then Claude (on agy, then Claude Code), whichever has quota left first, and holds the round cap so a review can't loop forever.
- **Paces the work to the plans.** The quota keeper tracks each harness's 5-hour and weekly windows and holds new work before the plan runs dry. A surprise 429 once stopped six subagents mid-ticket, and [there's a write-up](docs/claude-quota.md).
- **Lends out the lab.** `devlab`, the same binary under a second name, leases phones, emulators and local Supabase stacks to one holder at a time. A new stack or emulator gets in only while there's memory to spare, measured against what similar work actually used.
- **Guards the PC from its own agents.** `gantry hook` answers Claude Code's hooks in about 2 ms. Among other things, it refuses `npm`, `killall`, a CPU burner with no quota on it, a commit that adds a private address, and an agent in a herdr worktree editing the harness it runs on. It also answers the approval dialogs that would stall a session nobody is watching.
- **Checks itself every morning.** `gantry doctor` goes over 17 parts of the setup, from the hooks and models to disk space and red main branches, and names the fix for each thing it finds. You hear about it only when something new broke.
- **Remembers what a summary forgot.** When Claude Code compacts a long session, `gantry hook after-compact` puts your own messages back word for word, and `gantry recall` lets the agent search the session's whole log for the rest.
- **Feeds the desk display.** The daemon publishes one feed to the [CockPit](https://github.com/CPT-Dawn/CockPit) on the tablet next to the monitor. It holds only counts of quotas, work in flight, red CI and the Docket.

## How it works

```mermaid
flowchart LR
    spec([Spec issue]) -->|tickets| impl["Implementers<br/><sub>Claude Code, one worktree each</sub>"]
    impl -->|diff| review{{gantry review}}
    review --> agy[Gemini] & codex[Codex] & claude[Claude]
    impl -. "gantry wait ci" .-> daemon[("gantry daemon")]
    daemon <--> gh[GitHub]
    daemon --> lab["Lab<br/><sub>phones · emulators · stacks</sub>"]
    daemon --> cockpit["CockPit<br/><sub>desk tablet</sub>"]
```

The daemon runs as a systemd user socket that `gantry install` sets up, and reads its config from `~/.config/gantry/config.toml`. Everything else is a client: it connects, asks, and gets one line back.

## Install

Each [release](https://github.com/CPT-Dawn/Gantry/releases) has a binary for x86_64 Linux with glibc 2.39 or newer. It needs systemd and the [GitHub CLI](https://cli.github.com/):

```sh
mkdir -p ~/.local/share/gantry-release && cd ~/.local/share/gantry-release
gh release download --repo CPT-Dawn/Gantry --pattern 'gantry-*-x86_64-linux.tar.gz*'
sha256sum -c gantry-*.sha256
tar -xzf gantry-*-x86_64-linux.tar.gz
cd gantry-*-x86_64-linux/ && ./gantry install --units units
```

That copies `gantry` to `~/.local/bin` and starts its socket. The two systemd units are linked from the unpacked folder, so keep it. To upgrade, empty `gantry-release` and run the same commands. [SECURITY.md](SECURITY.md#checking-a-release) says how to check who built a download.

## House rules

Every command keeps the same output contract, because its main readers are agents who pay for every byte they read:

- **One line on stdout**, about 200 characters, naming a file when there's more to say. Nothing at all while it waits.
- **`--json` everywhere**, for scripts.
- **Exit codes from one table** in the code:

| Code | Meaning | | Code | Meaning |
| ---: | --- | --- | ---: | --- |
| `0` | ok | | `75` | busy or out of quota |
| `1` | no match | | `76` | device lost |
| `2` | usage | | `77` | emulator |
| `3` | precondition, config or daemon unreachable | | `78` | stack |
| `4` | no lease | | `124` | timeout, so wait again |
| `10` | needs attention | | | |

Three kinds of command are exceptions. The hooks speak Claude Code's hook protocol, `gantry recall` prints one line per match, as grep does, and `devlab each` prints one line as each item ends.

## Under the hood

| Crate | What it holds |
| --- | --- |
| [`gantry-core`](crates/gantry-core) | The pure domain: admission, quotas, reviews, stats, the cockpit feed. No I/O, no clock, no processes. |
| [`gantry-adapters`](crates/gantry-adapters) | Every external tool (adb, docker, systemd, gh, git, the reviewers), each behind one type. |
| [`gantry`](crates/gantry) | The CLI, the daemon, and the `devlab` multicall, which matches the old tool byte for byte. |

```sh
cargo build --release
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
```

The tests drive the built binary against scripted fakes of adb, docker, systemctl, gh, agy, codex and claude. They need no phone, stack or API key. No phones were harmed in the running of this test suite.

## Documentation

| Page | What it covers |
| --- | --- |
| [Command reference](docs/commands.md) | Every command in full detail: waits, worktrees, hooks |
| [Glossary](GLOSSARY.md) | The words the code and docs use, and the ones they avoid |
| [Decisions](docs/adr/) | Why it's built the way it is, one ADR at a time |
| [Quotas](docs/claude-quota.md) | How the Claude and [Codex](docs/codex-quota.md) usage windows are kept |
| [Lab reservations](docs/lab-reserve.md) · [lab events](docs/lab-events.md) | Setting stack slots aside, and what the lab logs |
| [Stats](docs/stats.md) | What the daemon measures and where it keeps it |
| [Contributing](CONTRIBUTING.md) | The checks, and how releases go out by themselves |

## Licence

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT licence](LICENSE-MIT), at your option.
