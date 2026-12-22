---
status: superseded by ADR-0008
---

# Closing a worktree accepts the window between its scan and git's removal

When the daemon closes a merged lead, it looks for a repository in the worktree's ignored folders right before it asks `git worktree remove`, and keeps the worktree if it finds one. A repository made there after that look, before git removes the folder, goes with the worktree. That window is accepted: the close does not try to close it (Factory#107, left from #105).

git has no option that makes `worktree remove` refuse ignored content: without `--force` it refuses untracked files, a lock, a submodule or a nested repository with a working tree, but deletes ignored files, a bare repository among them. Whatever the daemon checks first, git deletes what it finds at the moment it gets there.

By the time of the look, the lead's herdr workspace is closed and no agent of the worktree runs anywhere (the close keeps everything otherwise). A repository made in the window would come from a process the lead left running with the worktree as its folder, which is rare. And the look takes one `git ls-files` right before the removal, so the window is short.

## Considered Options

- **Remove it ourselves**: move the worktree aside, look again, then delete it and prune git's record. Rejected: it only moves the window from before the move to after it, since a process already inside still writes to the moved folder. It also gives up git's own refusals (untracked files, locks, submodules), which would then have to be written again and kept in step with git.
- **Refuse while any process has its folder or an open file in the worktree** (`/proc/*/cwd`, `/proc/*/fd`). Rejected for now: the window it would close is rare, and a scan of every process on a shared machine, which can fail on processes the daemon may not read, adds a new way for a close to stall.

## Consequences

- The command reference (`docs/commands.md`) says that a nested repository in an ignored folder keeps the worktree when it is there at the close's last look.
- If a lead is ever found to have lost a repository this way, the `/proc` check is the next step.
