# The review.sh shim

The harness repo's `code-review` skill ships `scripts/review.sh`, the command every skill and implementer
calls to get a cross-vendor review. It is a shim: it keeps the arguments it has always had and hands the work to
`gantry review`, so the daemon takes the slot, runs the backend, writes the report files and logs the `review`
event. The shim lives in the harness repo; this page is the contract between the two. Change one side and this
page together.

## Arguments

```
review.sh [--tier hard|standard|trivial] [--escalation] <base> <label> [<spec>] [<previous-report>]
```

(`--escalation` is passed through to gantry; a review.sh older than the round cap, docs/adr/0002, lacks it.
`gantry review` also takes `--standalone`, `--eval` (with `--setting`) and `--follow-up <issue>`, below; a review.sh that does
not pass them through cannot run a retro's review, an eval or a follow-up's.)

The shim checks the label (letters, digits, `_`, `-`) and the tier before it calls gantry, and exits 2 with a
`code-review: ` line on stderr when either is wrong. It runs:

```
gantry review [--tier <tier>] [--escalation] --skill <its checkout's codex/code-review/SKILL.md> <base> <label> <spec or none> [<previous-report>]
```

- The label's `-rN` suffix is the round, and gantry holds the cap (docs/adr/0002): rounds 1 and 2 always run;
  rounds 3 and 4 only with `--escalation` (implement-spec's Opus re-dispatch); after the last round, 2 or 4, one
  light review, `<prefix>-rN-light`, reviews only the last fix, from round N's head, once. Any other round
  (`-r3` without `--escalation`, `-r5`, a light review after round 1 or 3, a second light review) is refused
  with exit 2 and one line saying to report what is still open; `--escalation` on rounds 1 and 2 is refused too.
- A label that names no round (`t1`, `retro-lab-light2`, `t1-r5-light-2`, a zero-padded `t1-r02`, an empty
  prefix `-r1`) is refused unless the review is
  `--standalone`, a review outside a ticket such as a retro's, or `--eval`; either with a `-rN` label is refused.
- `--eval` runs the same review to try a reviewer out. It takes no round and no cap: it reviews work a prefix
  has reviewed to its cap, and the same label may run again. Its files go in `<state>/reviews/<repo>/eval/`, its
  `review` event and `--json` carry `eval` (`true`), `gantry wait review <label>` waits for it as for any
  review, and `gantry stats` counts it nowhere: not its event, and not the reviewer's session. It does not go
  with `--standalone`, `--escalation` or `--follow-up`. `--setting <pool:model:effort>`, which only `--eval` takes,
  runs that one setting in place of the tier's chain, with no fallback.
- A `[[trial]]` with the role reviewer (spec #378) makes a ticket's round 1 at its tier draw one of the trial's two
  settings, the better one more often as the evidence grows ([stats.md](stats.md#trials)). Round 1 run again keeps what it drew. That setting goes first in the chain, and the rest follows as it stands. Round 2 and its light review put the setting
  round 1 drew first, whatever the config says by then. Spec, escalation, `--standalone` and `--eval` reviews draw
  nothing, and neither does a light review of its own. The draw's key is the ticket's issue as `owner/repo#12`, the follow-up's or else the spec's,
  so a review whose spec is a file draws nothing. A ticket whose `trial-draw` event (`gantry trial pick`) has the outcome
  `clause` draws nothing either, and nor does a hard ticket with no `trial-draw` event. When the trial can't be read, one of its settings can't
  run or gh doesn't answer, the chain runs as it is and stderr says why.
- A round past 2 needs an `escalation` event naming the prefix in this repo's ledger. `--escalation` on round 3,
  round 4 or the light review after round 4 logs that event itself (`repo`, `prefix`, `ticket`, `label`) as
  the reviewer starts, once a backend has passed its preflight, so a round refused or with no backend to run it
  logs nothing. When the ledger holds one by then, the lead's (`gantry log escalation repo=<repo>
  prefix=<prefix> …`), it logs no second one: the daemon checks and appends under one lock. `--escalation` on round 2's light review, and round 4's light
  review with no event and no `--escalation`, are refused.
- A new round 1, or a standalone review, of work a prefix has reviewed to its cap (its round 2 with no
  escalation, its round 4, or its light review) is refused, with a line saying to file a follow-up issue for
  what is still open; a spec review (`spec-*`) is held only by its own prefix's cap. The same work is the same head, or the same tree reviewed from the same base commit,
  however spelled (an empty commit on top), or the same patch rebased onto another base. A git lookup that fails
  refuses the review with exit 3. `--follow-up <issue>` names that new issue, which gh must be able
  to view and whose URL must not be the spec's, nor the issue the capped prefix reviewed (its `spec_issue` or
  `follow_up`); only a round 1 takes it. Its round 1 then runs, and its `review` event carries `follow_up`,
  as do the events of its later rounds, so that the whole review counts for that issue and not for its spec's.
- Round N > 1 and a light review continue the round before (`<prefix>-r<N-1>`, or round N for `-rN-light`):
  without a previous report, gantry takes that round's report from `<state>/reviews/<repo>/`, and refuses with
  exit 2, naming the missing report, when there is none. It never reviews such a round fresh.

- The spec is a file, `none`, or an issue ref: `#12`, `12`, `owner/repo#12` or an issue URL. gantry fetches
  an issue with `gh` into `<label>.spec.md`, since the reviewers' sandboxes have no network. A path with no file
  there is no spec: the review runs without one and says so on stderr.
- `--skill` is the reviewer skill every backend's prompt carries, so a worktree's review.sh runs that worktree's
  skill and no backend spends a turn loading it. Without it, gantry takes
  `~/.agents/skills/code-review/SKILL.md` when it is there.
- The bundle's coding standards are the base commit's, so a change can't edit the rules that judge it: the first
  of `CODING_STANDARDS.md`, `CONTRIBUTING.md`, `CLAUDE.md` and `AGENTS.md` the base has, a link followed to its
  file. When the change under review edits that file, a line above it says so. Where the base has none and the
  change adds one, the bundle says the base has none and carries the new file, marked as proposed. A standards
  file nobody committed is not read.
- The tier picks the chain of reviewers, as review.sh's did: a spec review (`spec-*`) is the `spec` tier, whatever the diff or tag, on its own chain; a diff of only
  docs and config (at most 400 lines), or of at most 5 lines and no test, is `trivial` unless tagged hard; else
  the caller's tier, or standard. The chains and pools are gantry's config (`[review.chains]`, `config.rs`),
  review.sh's by default. Each pool has 2 slots, and `[agy] concurrency` gives `agy-gemini` another number. A busy pool passes the review
  to the chain's next, except to Claude: a review waits up to 10 minutes for a slot of another vendor's reviewer that has quota, then takes `agy-claude`, or `claude` when that one is full, out of quota or fails (#421, ADR 0010).
  `gantry status` names each waiting review, the pools it waits for and when Claude takes it. A pool out of quota (agy's free `/usage`, or a quota error mid-run) cools down until its
  reset. A failed `claude -p` counts as out of quota when its `result` or stderr says a plan limit (`You've hit your session limit · resets 3:45pm`, `usage limit reached|<epoch>`), a rate limit (`rate_limit_error`, HTTP 429 as a status) or a message naming a reset (`resets 3:45pm`, `resets Mon 12:00am`): the pool cools until the reset named, else for an hour, and any other failure is a failed run; a mid-run hit tries the same pool's next model first when it is next in the chain. Standard and
  trivial reviews leave the Gemini pool alone while its 5-hour bucket is under 20%. An agy pool holds, as Claude and
  Codex do, once `[agy] hold_at_percent` (default 90, more than 0 and at most 100) of either bucket of its group is
  spent, until that bucket resets: it cools down and the chain's next takes the review. Each reading the daemon takes
  of agy's usage (`gantry status`, `gantry cockpit`, `gantry quota agy`) joins the usage history as harness `agy`,
  one row per touched window of each of its two quota groups, as its whole percent; a review's own usage query runs in the review's
  process and is not the daemon's reading.
- The default pools are `agy-gemini`, `codex`, `agy-claude` and `claude`. agy has two quota groups, one for each of its pools, and one that
  is out never holds the other (ADR 0010): `agy-claude` draws on `Claude and GPT models`. Every Gemini model draws on one group, the one the cockpit shows: `Gemini Models` in agy's `/usage`,
  else the first Gemini group it lists (its older answer listed Argon's apart), so Argon, Carbon and Hydrogen are
  held with Neon and Flash, and the 20% reserve covers them all. Every default chain walks agy (Gemini), then Codex, then agy's Claude, then local Claude, at the tier's effort (ADR 0007, ADR 0010), and the two Claude steps run the same model family and effort: hard and spec (`[review.chains] spec`) are Neon high, Codex high, Claude Opus high; `[codex] enabled = false` takes the Codex steps out of every chain ([codex-quota.md](codex-quota.md)); a config that sets a `hard` chain and no `spec` chain runs spec reviews on its `hard` chain, as before the spec tier existed;
  standard is Neon medium, Codex medium, Claude Sonnet medium; trivial is the light Gemini
  model agy lists (Flash while `agy models` lists it, else Hydrogen, else the first Gemini family with a level it
  lists, whichever that is, Argon too; at high, else medium, else low), then Neon low, Codex low,
  Claude Sonnet low. A default step on a model `agy models` doesn't list is left out, and a model the config names
  for agy that it doesn't list is refused when a review loads the config, before any review runs (#174), as is a GPT model named for agy, listed or not, and an agy backend given both Gemini and Claude models (exit 3, one line naming the fix); a Claude or GPT model chosen in agy's own settings skips the agy pool; agy is asked
  once per review, and nothing is kept. Where agy gives no listing, nothing is checked
  and trivial starts at Neon low. Argon is in none of their fixed steps, but a chain may name it
  (`agy-gemini:gemini-4-argon-high:high`). A review waits for a slot when every pool is busy.
- A run that fails or times out (the CLI exits non-zero, is killed at its timeout, writes no report, or
  a report with no verdict) moves the review to the chain's next harness, with one stderr line,
  `gantry: <pool> failed: <why>`, and the pool in the event's `failed`; a run that fails on the last
  harness left (or with only pools cooled earlier in the chain left, which it never walks back to) is the
  review's failure, its stderr line keeping every other harness's note. A report with findings is the review's verdict: it never moves on.
- A review Claude ran, on Claude Code or on agy, is same-vendor: Claude's agents write the work. Its report opens with
  `> Same-vendor review: Claude reviewed this, not a second vendor.`, and its event and `--json` carry
  `same_vendor` (`true`).
- The Claude stand-in runs on its reviewer instructions alone. Its system prompt says what it is and carries the
  reviewer rules of `~/.codex/AGENTS.md` while that is there, so Codex and the stand-in read one text. It loads no settings, hooks, CLAUDE.md, memory, plugins or MCP servers of the user's or the repo's
  (`--setting-sources ""`), and has the tools Read, Grep, Glob and Bash in the permission mode `dontAsk`, which
  refuses whatever would ask. No rule allows a Bash command: Claude Code runs the ones it can tell only read
  (`git diff`, `git log`, `git show`, `git status`, `sed -n`, `rg`) without one, and refuses the rest, down to
  `git diff --output=<file>`, which a rule such as `Bash(git diff:*)` would let write. It can read the bundle's
  folder, outside the checkout.
- A Claude run's `model`, in the event and `--json`, is the one that answered, by its result's `modelUsage`
  (`claude-opus-5-6`), not the alias it was asked by (`opus`). A run Claude refuses (`stop_reason` `refusal`) is
  a failed run and moves on like any other; when no harness is left, the event's `outcome` is `refused`, not
  `error`, and it has no verdict.
- An agy pool whose usage answer can't be read (the query fails, or the answer shows no buckets for its
  quota group) is skipped with one stderr line, `gantry: <pool> skipped: <why>`, and `gantry status` shows its quota
  as unknown with the reason until a review learns it again.

## Changed screens

A repo says which paths are its screens in a `gantry.toml` it commits at its top level:

```toml
[review]
screens = ['^apps/(rider|driver)/(app|src)/.+\.(tsx|astro)$']
```

Each entry is a regular expression matched against a path from the top of the repo. A test file (`.test.`,
`.spec.`, `_test.`, or one under `test`, `tests`, `__tests__` or `e2e`) is never a screen. The base commit's file
counts, as with the coding standards. A repo without the file or the setting is never refused. A file that can't be
read as this turns the check off for the review, with one line on stderr, so the change that repairs it can be reviewed.

In a ticket's round 1, a follow-up's too, `gantry review` checks the builder's `<git-dir>/gantry-evidence.md` before
it asks for a slot. When the diff changes a screen and leaves it in place, the evidence must hold one of these, or the
review is refused and no reviewer starts:

- The path of an image that is there (`.png`, `.jpg`, `.jpeg`, `.webp` or `.gif`): absolute, under `~/`, or from the
  top of the repo. A path with a space goes in backticks. One image answers for every changed screen.
- For each changed screen, a line with `unshown: <why>` and the screen's path from the top of the repo, for a
  screen that can't be reached. One line may name several.

An image the evidence names that is not there is refused by name, whatever else the evidence holds. A refusal is one
line that names the screens or the missing images, the first three and how many more, and what to add. It exits 2 and
its event has `outcome` `error` with no `pool`, as every refused usage has, and `gantry stats` counts it under refused
reviews by its reason's start, `no screenshot `. Fix rounds, escalations, light reviews, spec reviews, `--standalone`
and `--eval` are not checked.

## What `gantry review` prints

On stdout, with the review done:

1. One line, never cut, even past the 200 characters of the output contract, because it ends in the report's
   path: `review <label>: <verdict> (<n> blocking, <n> advisory, <n> question) → <absolute report path>`.
   The verdict is `clean` or `findings`. A fix round adds what it settled inside the brackets, after a `;`: `; 2 fixed, 1 still present, 1 dropped`, each only when above 0.
2. Then one line per blocking finding, from the report's `FINDINGS:` ledger.

With `--json`, one object: what ran, `tokens`, `duration_s`, the trial's fields, the verdict and its counts, plus `report`, `findings` and `blocking_findings`.

Exit codes are the table in the code: 0 for a clean review, 10 (needs attention) for findings, 2 for usage (a bad
label or tier, a base that is no commit, a missing previous report, a changed screen nobody looked at), 3 for a precondition (not in a git repo, the
last backend left failing, a report with neither findings ledger nor VERDICT line, a report with findings but no
findings ledger (its lines still name the report), the daemon stopping while the review queued), 75 when
every backend is out of quota and 124 for a timeout. A failure prints `gantry: code-review: <message>` on stderr. The `code-review: ` text is what
factory-stats' classifier matches; it stays.

## Files and the event

In `<state>/reviews/<repo>/`, by label, as review.sh kept them: the bundle (`.bundle.md`: commits, diff stat,
diff, spec, previous review, touched docs, coding standards, evidence), the prompt (`.prompt`), the report
(`.md`), the reviewer's run record (Codex `.jsonl`, agy `.agy.json`, Claude `.claude.json`, which factory-stats
reads) and gantry's `.findings.json`. A fix round finds the previous head in `.findings.json`, else in the
`.ledger.json` that review.sh or an earlier gantry left, else in the last ok `review` event naming that report. A
previous head that is not on the branch (an escalation on a new branch) makes the round review the whole diff, with a line
on stderr, but the previous round's open findings still go to the reviewer and its ledger marks them.

Every run, failed ones too, logs one `review` event with review.sh's fields: `repo label round base from head
branch spec outcome verdict reason reviewer tier tier_source pool model effort tokens duration_s report stream
bundle_bytes files` and the report's `FINDINGS:` words, `from` and `head` as 8 characters. `reviewer` is the
CLI (`agy`, `codex`, `claude`), `pool` the backend. gantry adds `backend`, `fallback_from`, `skipped`,
`failed`, `same_vendor`, `eval`, `findings`, `began` (when the daemon noted the run's start) and the counts. A fix
round with evidence adds `disputed`: the findings its lines `f<n> disputed: <reason>` name, as `f1,f3`, or `none`. A review
that drew its reviewer adds `trial` (`<default> vs <challenger>`), `setting` (the one drawn), `probability` (its chance to
be drawn) and `ran` (the one that ran), each setting as `harness:model:effort`. agy is given no effort for a Flash
model, so the event has no `effort` then, and `ran` has the one the model's name ends in, else the one the chain asked for.

## What the shim prints and returns

- gantry's stdout, unchanged, then `report: <path>` on a line of its own. It is the last line and nothing
  follows it. The path is read from the first line, after its last ` → `; a first line without one is a failure
  (exit 3), never a `report:` line naming nothing.
- Exit 10 becomes 0: the review ran, and the verdict is in the report. Every other code passes through.
- gantry's stderr reaches the caller under review.sh's prefix: a line's leading `gantry: ` (or
  `gantry: code-review: `) becomes `code-review: `, so a skipped backend's note and a failure read as they did.
- When `gantry` is not on PATH: `code-review: gantry is not installed; run gantry install`, exit 3.

## `gantry wait review <label> [--timeout <duration>]`

Blocks, silent, until the review `<label>` ends, then prints the same one line `gantry review` printed (for a
review that failed, `review <label>: error (<reason>)`, or `refused` for `error` when the model refused it, plus ` → <report>` when one was written). The default
timeout is 9 minutes.

- Exit 0 for a clean review; 10 for findings or a review that failed; 124 when none ended in time.
  Run it again to keep waiting.
- `--json` prints the `review` event with an `exit` field.
- It waits in the repo of the directory it runs in; from a directory that is no repo it takes the label in any
  repo.
- The wait answers for the latest run of the label as the wait began: that run's `review` event, or a later
  run's, never an earlier run's, across a daemon restart too. A run that already ended answers at once; one still
  running is waited for. A run begins as its first step, once it has named its repo, before any slow step and
  before it asks for a slot; the daemon keeps that moment in its database, each later than the label's last, and
  the run's event names it as `began`. The daemon stamps a `review` event logged without `began` (by hand) with
  the start of its label's latest run as the event lands, or with a start it notes then when its label has none, and
  no run begins until the event is in the ledger. The event so ends the run it landed after by the starts' order,
  whatever the wall clock did.

## Limits

- SIGTERM, SIGINT and SIGHUP to `gantry review` kill its reviewer with it. SIGKILL can't be caught: the reviewer
  then runs on to its end, its slot freed.
- A review whose CLI died before it logged the event leaves a `wait review` blocked until its timeout.
- A wait that begins while a rerun is still starting, before the run has told the daemon it began, answers from
  the label's earlier run. The window is review.sh's shell, the process start, the repo lookup and the socket's
  open: a start is kept per repo, so the daemon can't note it before the repo is named, and review.sh runs before
  gantry does. Each round has a label of its own, so only a rerun under the same label meets it.
