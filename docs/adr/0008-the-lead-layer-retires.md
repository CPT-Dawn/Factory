# The lead layer retires

On 2026-12-13 the owner's harness dropped the lead layer. No session spawns a lead or waits on one any more, and the `[notify]` table was never switched on. So the factory drops the code that served leads: `factory lead` and its subcommands, the lead registry, briefs, spawn, the close of a merged lead's workspace, worktree and branch, the lead scopes under `factory-leads.slice`, the `--force` squeeze past room, `factory monitor` with the context steward, `factory wait lead`, `factory wait room`, `--notify` on waits, the herdr adapter, lead admission and lead learned needs, the `factory bar` alias, and the parts of `factory status` and `factory stats` that only leads used. Review, the other waits, quotas, hooks, worktree setup, the ledger, stats, the lab and the CI fleet watcher keep their behaviour. This supersedes the lead parts of ADR 0006 and the `factory bar` line of ADR 0005.

## Consequences

- The config loses `[lead]`. `[lead.setup]` moves to `[worktree.setup]` with the same shape.
- Store schema 8 adds a migration that drops the `lead`, `lead_pending`, `lead_promise`, `scope_stamp`, `monitor`, `context` and `notify_wait` tables and the registered waits on leads and room.
- `factory install` removes `factory-leads.slice`, and `factory uninstall` removes it when it is still there.
- The cockpit feed moved to v4 (CockPit#104, Factory#304), which has no leads section and no Docket count of agents in progress. Every open PR that is not a draft is Yours to review. Until the tablet ran v4, the feed stayed v3 with a constant zero leads section.
- A ledger with `lead-start` and `lead-end` events still reads, and stats still counts lead sessions by kind. Room, the host floor and learned needs for stacks and CI jobs stay as ADR 0006 set them.
- Amended 2026-12-22: every store the factory runs on is at schema 8, so that migration, the older ones and the removal of `factory-leads.slice` are gone. A store at an older schema is refused with one line, as one from a newer factory is.
