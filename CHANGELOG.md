# Changelog

What changes for whoever runs Factory, newest first. Versions follow [Semantic Versioning](https://semver.org).

## Unreleased

### Fixed

- A review records the commit its diff holds. A commit made while the review is prepared waits for the next round, and a touched doc is carried as committed, not as the working tree has it.
- A review goes on to the next vendor when one hits its limit after a daemon restart.
- A fix round keeps findings on files with non-ASCII names, and on every file when git's `diff.noprefix` or `diff.mnemonicPrefix` is set.
- A pool whose models are all spent cools down again instead of running its first model without end.
- A finding that quotes a Markdown fence no longer cuts the findings ledger short, and an old finding returned without a status counts once.
- The event of a failed review names the reviewer that failed, not one passed over after it.
- An agy usage answer that can't be read is asked again by the next review.
- SIGTERM, SIGINT or SIGHUP to `factory review` ends its reviewer too.

## 1.1.0, 2026-12-22

Run `factory install`, then add `Monitor` to the `PreToolUse` matcher in `~/.claude/settings.json`: `Bash|Monitor|REPL|Edit|Write|NotebookEdit`. `factory doctor` says so when a tool is missing from it.

### New

- The daily prune deletes a local branch a day after its last use, once `origin/main` has its commits, no worktree has it checked out and no open pull request needs it. The `prune` event names each one with its commit.
- `factory doctor` names the branches of squash-merged and closed pull requests, with the command that deletes them.

### Changed

- The guards of `factory hook pre-tool` also read `Monitor` commands, here-documents fed to a shell, wrappers named by their path (`/usr/bin/env`) and `"$(…)"`.
- A report sent back for its length is told what it must keep: every change, and anything that failed, was assumed or was not checked.
- The Claude stand-in reviewer is told that its Bash only reads, and what to judge by when no review skill is installed.
- The note on a large result counts only the text the model read.

## 1.0.0, 2026-12-22

The first tagged release, and the first one made for Opus 5.6 and Sonnet 5.6. Run `factory install`, then wire the two new hooks in `~/.claude/settings.json` as [docs/commands.md](docs/commands.md) says.

### New

- `factory recall <pattern>` searches a session's own log for what a compaction's summary dropped. `--owner` prints the messages you typed, word for word.
- `factory hook after-compact` puts your messages back in front of the agent after a compaction.
- `factory hook permission-request` answers the approval dialogs Claude Code opens even with permission prompts off. It refuses the command and says how to write it, so no session waits for someone to click.
- `factory review --eval` runs a review that no number counts, to test the reviewer on work whose outcome is known.
- `factory prune --dry-run` lists what the daily prune would remove.
- `factory doctor` checks the setup agents run on, from hooks and skills to a red main and a full disk, and says how to fix what it finds. The daemon runs it each day after 09:00 and notifies you when a check starts to fail.

### Changed

- A review judges a change by the standards of its base commit, so a change can't soften the rules it is judged by.
- The Claude stand-in reviewer can only read. It loads no settings, hooks, CLAUDE.md or MCP servers, and it reads the same steering file as Codex. One small review took 79,082 tokens this way and 123,132 the old way, one run each.
- A reviewer that refuses is passed over like one that fails, and a review's event names the model that answered.
- `factory stats` prices each request as the model that answered it, and tells a command that answers no (`grep -q`, `git diff --quiet`) or a script's check for a missing file from a failure. The same 7 days read 1,116 failures where they read 2,662.
- The daily prune also removes logs, builds and screenshots larger than 1 MB from `notes` and `scratch` once they are a week old.
- `factory hook pre-tool` refuses a recursive `rm` under a variable that may be empty, and 1Password's `op` from a subagent or a worktree, where nobody sees its approval prompt.

### Removed

- The hook's guards that guessed which spelling of a command would open an approval dialog. `permission-request` answers the dialog itself.
