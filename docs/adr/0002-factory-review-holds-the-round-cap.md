# factory review holds the round cap and finds the round before

`factory review` decides which round a label may run and what that round continues from; callers no longer can. For a label `<prefix>-rN` with N > 1 it reads the round before (`<prefix>-r<N-1>` in the same repo's reviews: its report, its findings ledger and the head it reviewed) unless the caller names a previous report, and refuses the round when that report is missing. Rounds 1 and 2 always run; rounds 3 and 4 only with `--escalation`, which implement-spec's Opus re-dispatch passes; after the last round (2, or 4 for an escalation) one light review, `<prefix>-rN-light`, reviews only the last fix from round N's head. Anything past that is refused with one line telling the agent to report what is open. A round whose previous head is not on its branch (an escalation that starts a new branch) reviews the whole diff but still carries the previous round's open findings, so its ledger marks them `fixed` or `still_present` instead of starting fresh.

The 2026-11-27 harness retro found the cap and the fix-round scoping were the callers' to keep, and they didn't: one implementer ran eight rounds of one ticket, rounds 2 to 8 each re-reviewing the whole branch with no ledger, so every round found new blockers, and 82% of round-2 reviews still had findings.

## Considered Options

- **Keep the cap in the skills' text** (`code-review` says "two rounds is the cap"). Rejected: that is what failed; a caller that leaves out `<previous-report>` gets a fresh review in silence, and nothing stops round 3.
- **Refuse any round past 2, escalations included.** Rejected: implement-spec's escalation to Opus needs its own two rounds to show whether the stronger model settled the findings.
- **A `--light` flag.** Rejected for the label suffix: the label already names the round and the report file, and review.sh passes labels through unchanged.

## Consequences

- review.sh must pass `--escalation` through to `factory review`; until it does, an escalation's round 3 is refused.
- A light review's event has `round` N + 1 and a label ending `-light`; factory-stats tells it from an escalation's round 3 by the label.
- A label with no `-rN` suffix (`t1`) finds no previous round, and runs only as `--standalone` (amended below).

## Amendment, 2026-11-29: no way around the cap (Factory#85)

After the cap went live, leads went around it: a new prefix on the refused diff (`t182fix-ece1f305-r1` after
`t182-r5-light` was refused, `t511fix-845b-r1` after `t511-r5`), a label the cap could not parse
(`t434-r5-light-2`, `retro-lab-light2`), which it held to no cap, and `--escalation` on rounds no lead had
escalated. So `factory review` now refuses, each time in one line that says what to do instead:

- **A label that names no round**, unless the review is `--standalone` (a review outside a ticket, such as a
  retro's). `--standalone` with a `-rN` label, or with `--escalation`, is refused.
- **`--escalation` without the lead's word.** The lead that re-dispatches a ticket logs
  `factory log escalation repo=<repo> prefix=<prefix>`; rounds 3 and 4, their light review and any
  `--escalation` need that event in the ledger.
- **A fresh review of capped work.** A prefix has used its cap once it ran its light review, its round 4, or its
  round 2 with no escalation event. A new round 1 (any prefix) or a standalone review of work such a prefix
  reviewed is refused: the line says to file a follow-up issue for what is still open and review it with
  `--follow-up <issue>`, which must name an issue gh can view with a URL other than the spec's, however either is
  spelled, nor the issue (spec or follow-up) the capped prefix reviewed that work for; a follow-up names only a
  round 1. The same work is the same head, or the same tree reviewed from the same base commit, however the base
  is spelled (an event older than `base_commit` reads its base name as the commit it names now), so an empty
  commit does not make it new, or the same patch on another base (a rebase that changes nothing in it). A past
  head or base git no longer has is other work; a lookup git fails (a timeout) refuses the review, exit 3, as it
  cannot tell. The follow-up issue lands in the `review` events of all the prefix's rounds as `follow_up`, a spec that is an issue as
  `spec_issue`; an event older than `spec_issue` names its issue by the spec file it saved (`# #12 Title`).
  The same patch counts a binary change by its contents.

- **A standalone review tied to a capped prefix** (Factory#109). After the amendment, three post-cap fix
  reviews ran as `--standalone` with fresh labels (`t550-fixdiff`, `t290-fixdiff`, `t104-f7f8-check`): new work,
  so not the same work, yet a round of a capped ticket that no count saw. A standalone review is now refused when
  its previous report is a capped prefix's (by the path the ledger logged, or the same text under another name),
  when its base is a head the prefix reviewed or a commit of the branch that review ran on holding that head, when
  it runs on that branch (unless it is the base's own name), rewritten or not, or when its branch holds such a
  head and its base does not. The line names the prefix and the escalation event and `--escalation` it
  needs (or, past an escalation's rounds, says to report what is open). It exits 2 as every cap refusal does: 75
  means out of quota, which a caller waits out. A standalone review of work no capped prefix reviewed still runs.

The ledger is the record because it is what the daemon already keeps per repo and what factory-stats reads; the
reviews directory alone would forget a review whose files were removed. Rejected: checking that a follow-up issue
is younger than the capped review (one more gh field for a rule the owner reads in the event anyway).

## Amendment, 2026-12-02: `--escalation` logs its own event (Factory#110)

Leads ran the escalated round first, were refused for the missing event, then logged it and ran the round again:
5 refusals over 3 nights, each a wasted turn. Now `--escalation` on a round past 2 (rounds 3 and 4, and round
4's light review) logs the prefix's `escalation` event itself when the ledger has none, as the reviewer starts
(after a backend passes its preflight), so a round refused, or with no backend to run it, logs nothing. A lead's
event, logged beforehand with factory-stats' `from`, `to` and `reason`, still counts, and the review logs no
second one: the daemon reads the ledger and appends under its one lock (`once_by` in the `log` request), so a
lead's event that lands while the round is being prepared still wins. A round past 2 without the flag is refused as before.
Rejected: `--escalation <reason>`, as review.sh passes the bare flag right before `<base>`, which a value would
swallow; the reason stays in the lead's event. This drops the "lead's word"
check from the 2026-11-29 amendment: the flag is now the word, and the event records who passed it, through its
`label` and the session it was logged from.

## Amendment, 2026-12-03: a spec review answers only to its own cap (Factory#165)

A spec branch holds every ticket's reviewed commits by design, so the "fresh review of capped work" rule refused
spec-wide reviews whenever any ticket had used its cap: across 2026-12-01..03, 3 of 6 specs landed with no
spec-wide review. A spec review (a label `spec-*`, the labels that run at the spec tier) is now held only by its
own prefix's cap: `spec-x-r1` runs on work `t1-r2` reviewed, and is refused on work `spec-x-r2` reviewed. A
ticket's prefix keeps the rule as it was, a spec's capped work included. Only a round 1 needs the exemption: the
rule holds only fresh reviews (a round 1, or a standalone one), and a later round continues the round before it.
A standalone review is no spec's round, whatever its label, and keeps the rule. Rejected: exempting every label
`spec-*`, standalone ones included, which would let a standalone review run on any capped work.
