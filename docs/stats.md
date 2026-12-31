# Stats collection

The daemon collects what factory-stats collected, into the same metrics store,
`<state>/metrics.db` (`$GANTRY_STATE`, else `${XDG_STATE_HOME:-~/.local/state}/gantry`), with the
same tables and the same rows (#231):

- Claude sessions: every log under `~/.claude/projects/<slug>/` (`$CLAUDE_CONFIG_DIR` moves it),
  subagents under `<session>/subagents/`, read again only when its size or mtime changed.
- Codex and agy reviews: `<state>/reviews/<repo>/<label>.jsonl` and `<label>.agy.json`. An eval's
  (`gantry review --eval`) are a folder down, in `eval/`, and not read; the report leaves its event out.
- The event ledger, `<state>/events.jsonl`: each line keeps the id the bun tool gave it,
  `Bun.hash(line)`, so a line either tool copied is never copied twice.
- Commits of each repo's main, and through `gh api` its completed CI runs (the last 300) and
  PRs (the last 200). Each page is a conditional read: its ETag is kept in the store's `meta`
  under the checkout's path (`etag:<checkout>:<runs|pulls>:<page>`), and GitHub answers an
  unchanged page with a 304 that costs no rate limit, so an hourly pass on a quiet repo reads
  nothing.

The classifier that sorts each tool error into a class and a kind (noise, red, fail) matches the
bun tool's text byte for byte: its patterns are `classify.ts`'s JavaScript sources, read with
JavaScript's meaning of `\d`, `\w`, `\b`, `\s` and the `i` flag. Two classes are Gantry's own,
both noise (#331):

- `exists-probe`: the Read error of a REPL script's own `file(…).exists()` that found no file.
- `answered-no`: exit 1 from a line whose last list ends in a command that answers yes or no:
  `git merge-base --is-ancestor`, `git diff --quiet`, `pgrep`, `test`, `[`, `grep -q`, `rg -q`,
  `diff -q` or `command -v`. It stays a failure when another command of that list may have exited
  1 (`test -f x && bun test`).

A session belongs to the repo of the directory it started in, and a worktree's to its main repo.
Once git can't read that directory, the repo is the one its path names
(`.herdr/worktrees/<repo>/…` or `<repo>/.claude/worktrees/…`), else the one an earlier pass
stored, else the directory's name.

A session's tokens are kept as totals and, in `sessions.usage`, by model, with prompts over 100K
tokens apart and 5-minute cache writes apart from 1-hour ones. When the parser or the classifier
reads an unchanged log differently, `PARSER` in `crates/gantry/src/stats.rs` goes up by one and the
next pass reads every Claude log again.

## When a pass runs

- The daemon runs one when it starts, then once an hour after the last pass ended, whoever ran
  it. A failing pass is said once in the daemon's log.
- `gantry stats collect` runs one by hand (`--no-gh` leaves GitHub alone) and prints what it
  read: `stats collected: 3 session logs, 1 Codex reviews, 0 agy reviews, 12 new events; 4 repos:
  9 commits, 6 CI runs, 2 PRs`. `--json` has the counts per repo.

## Where it looks

`[stats]` in `config.toml`, factory-stats' `config.json` moved in:

```toml
[stats]
repos = ["~/Kode/App"]        # default: every git repo directly under kode_dir
kode_dir = "~/Kode"           # default: ~/Kode
git_days = 120                # how far back commits are read; default: 120
dotfiles = "~/Kode/DotFiles"  # whose harness commits version each session; default: ~/Kode/DotFiles

[stats.renamed]               # a repo's old name and the one it has now
OldApp = "App"
```

## Reports and scorecards

`gantry stats report` measures a window against the window before it, as the bun tool's
`factory-stats report` did, on the same store and, but for what is named below, byte for byte
(#232). The window is
`--since` and `--until`: an age (`7d`, `36h`), a date (`2026-11-01`, local midnight), an ISO
moment or a DotFiles commit (its commit time), 7 days up to now by default; `--repo` narrows it to
one repo. The scorecard goes to `<state>/stats/<first day>_<last day>[_<repo>].md` and the line
names it:

```
stats report 2026-11-16 → 2026-11-22: 31 sessions, 34 reviews → ~/.local/state/gantry/stats/2026-11-16_2026-11-22.md
```

`--json` prints the measures instead (`window`, `now`, `before`, `models`, `reviewers`, the
bun tool's keys, and `plans`).

The header names the harness version the window ran on: the newest `harness-v*` tag in DotFiles
made before the window ends.

Five measures part from the bun tool's, and one section is new, [Cost as a share of the plan](#cost-as-a-share-of-the-plan):

- **Phone time not ready.** A stretch that began before the window counts from the window's
  start when the phone's next event shows it stayed plugged in: an unplug logs no readiness event,
  and what follows one says `from=none`.
- **Outcomes a week back.** A fix within 7 days can only be counted once the 7 days have passed, so
  rework (feat commits followed by a fix to the same files) and each reviewer row's "fixed within
  7 days" measure the same window a week earlier. Read at the end of a window, they then have their
  full week, where the window's own commits would show a dash.
- **Dependabot apart.** CI runs passing and branches whose first CI run failed leave out
  `dependabot/` branches, whose bumps no pre-push hook sees; their first runs get a row of their own.
- **Cost at list price.** "Cost per session, list price (median)" and "By model"'s cost per ticket
  are dollars, in place of the bun tool's weighted tokens. See Prices.
- **Friction agents reported.** `gantry log friction repo=<repo> slug=<who> what="<what got in the
  way>"` is an agent's own report of a missing file, a silent tool failure, a wrong doc or a dead
  credential. A report lists the window's reports, newest first, the first 20 in full.

`gantry stats scorecard` writes the same scorecard to DotFiles' `gantry-records/scorecards/<name>.md`
(`harness/scorecards`, the folder's old name, while a checkout has no `gantry-records`):
the last finished ISO week by default (counted in calendar days), `--week 2026-W47` for another, or a window
(any of `--since`, `--until`, `--repo`; `--name`, a plain file name, names it). A scorecard is written whole beside its name and moved into place, so a symlink there is replaced, never written through. A scorecard already there is kept (`kept <path>`) unless
`--force`; a week with no sessions writes nothing. `--notify` posts the headline numbers to the
desktop. The daemon writes the last finished week's scorecard after its passes, with a
notification, in place of the bun tool's timer.

`gantry stats errors` lists the window's harness failures, newest first, with their session ids
(`--class C` lists that class's noise too, `--limit N`, 30 by default), and `gantry stats sessions`
the window's sessions with their tokens, alone and with their subagents', calls, failures,
interrupts and skills. Each writes the bun tool's lines to `<state>/stats/errors_…` or
`sessions_…` and names the file. The report's hint, "drill in with `gantry stats errors`", names
this command where the bun tool's named its own.

## CI jobs

`gantry stats jobs --repo PeekaBus --since 2026-12-15` lists the CI jobs queued in the window, oldest
first, and asks GitHub nothing: they are the ones the daemon's CI watcher kept in `gantry.db`. The
file, `<state>/stats/jobs_…`, is tab-separated: `repo`, `run`, `job`, `branch`, `name`, `runner`,
`queued`, `started`, `finished`, `status` and `conclusion`, with times in UTC and `-` for what is not
known. `--json` prints the rows instead of writing the file, with `repos`: when the watcher last
read each of them. `--repo` takes `PeekaBus` or `CPT-Dawn/PeekaBus`, and without it every watched
repo is listed.

- A completed job is kept for 180 days, and each repo's latest 10 for longer.
- The watcher reads a repo while its CI runs, when a `gantry wait ci` on it starts, and else once
  an hour. The next read after a quiet time catches up on the latest thousand runs, so the list is
  as old as `read` says.
- The branch comes from the metrics store, by run. A run that no `gantry stats collect` has listed
  yet has none.
- The workflow's name and the run's attempt are not kept with a job.

## Tickets

Each pass makes the store's `tickets` table anew: one row per ticket and role (`builder`, and
`reviewer` once a review ran), which the trials' verdicts read (spec #378). It comes from the store's
other tables alone, so a pass that read nothing new leaves it as it was, but for a ticket gone quiet.

- **Which ticket.** `ticket` is the issue, `owner/repo#12`. A `trial-draw` event names it, a builder's
  brief does on its line `Trial key: owner/repo#12` (kept as `sessions.ticket`), and so does a review
  whose spec is an issue. A follow-up's review names the follow-up issue, whatever its spec is. A review or an escalation that names only a label, such as `t1`, belongs to the
  ticket the same lead had under that label, else to the one on the same branch. With no issue named
  anywhere the ticket is `repo:t1@<lead's session>`. `labels` has all its labels.
- **Setting.** `trial`, `drawn` and `probability` are the draw's. They are empty for a ticket from
  before the trials, or one kept out of them, and a verdict reads no such row. `ran` lists the settings
  that ran.
- **Cost.** `usage` is the role's tokens by model and kind, as in `sessions.usage`, and `minutes` how
  long its sessions or reviews ran, added up. Both are empty for a builder whose brief had no
  `Trial key:` line. `size` is the bytes of round 1's bundle. A reviewer's `usage` is empty when the record of one of its runs is missing. What a builder's own
  subagents spent is not in its row.
- **Outcome**, the same in both rows. `blocking` counts round 1's findings, `fixed` and `disputed` those
  the later rounds settled and the builder's evidence disputed (empty when a fix round's event is from
  before it said so), `rounds` is the last round, `escalated` is 0 or 1, and `ci_failures` counts the
  failed CI runs of the branches its reviews name.
- **Marks.** `state` is `landed` once a pull request of one of its branches was merged, at `landed`. It is
  `open` while one is open, or when the ticket was worked on in the last 24 hours, and else `cut-off`.
  `builders` counts the sessions that built it, 2 or more when it was sent out again. `started` and
  `ended` are the first and last sign of work: its draw, its builders' sessions, its reviews and its landing.

## Trials

`gantry trial report` says what the tickets of each `[[trial]]` in `config.toml` come to (spec #378):
for both settings the share of good tickets and the typical cost, the difference with its interval, the
verdict, and about how many more tickets it takes. It reads what the last stats pass left, writes
`<state>/stats/trials.md` and changes no default. The scorecard has the same line for each trial.

- **Which tickets.** Those whose row names the trial, its tier and a `probability`. One counts 7 days
  after it landed, or after its last sign of work when it was cut off, once the fixes of those days are
  blamed and asked about. Only a fix from those 7 days counts against it, so old and new tickets are
  compared over the same time. The report calls the others `wait`.
- **Good.** A builder's ticket is good when round 1 found nothing blocking, it never escalated, and no
  confirmed fix corrected it. One cut off before its round 1 is not good, and one that landed without a
  round 1 is left out. A reviewer's is good when round 1 had a blocking finding that the builder
  did not dispute, and no confirmed fix corrected what the ticket's diff could show. A review
  that found nothing blocking is not good even when nothing was wrong: later defects are few and not all are confirmed, so
  counting it as good would favour a reviewer that misses faults. The known bias is that a needless
  finding the builder fixed without disputing it counts for the reviewer. A ticket counts
  under the setting it drew, whatever ran.
- **Cost.** The role's `usage`, as money when `[plan.<harness>]` prices every plan the tickets ran on in
  one currency, else as the percent of a plan's week, else in dollars at list price while a plan has no
  reading. A week of one plan is not a week of another, so price both plans before a trial between two
  harnesses. The typical cost is the geometric mean, and a ticket of unknown cost counts for quality only.
- **Weighing.** Each ticket's outcome is compared with what the earlier tickets lead one to expect at its
  size (the bytes of round 1's bundle), and divided by the probability it was drawn with. So neither
  a share that moved nor bigger tickets make a difference. What a builder's setting adds to the size of
  its own change is taken off too.
- **Verdict.** The intervals hold at every reading at once, so the report may be read daily.
  `clearly worse` and `clearly better` are the challenger's, when the whole interval of the share of
  good tickets is on one side of 0. `cheaper and not clearly worse` is either setting's, when its cost is
  clearly lower and the interval rules out that it is good 20 points less often. Else it is `not yet`.
  `proof_percent` of the trial sets the certainty: 95 by default, 99 at `hard`, where 96 is the least.
- **How many tickets.** In 1,000 simulated trials each of two equal settings, read daily for 60 days while
  the share moved, 0.4% to 3.4% were called different at any time. A difference of 20 points (60% good
  against 40%) took about 290 tickets in half of the trials and 640 in nine of ten.
  `crates/gantry-core/tests/verdict.rs` runs both.
- **The share.** A pass also keeps the chance that the challenger has the more good tickets, which
  `gantry trial pick` and `gantry review` draw by. It is 0.5 until 10 tickets of each setting count, and
  when the store can't be read within 0.2 seconds. `lowest_percent` keeps both settings in the draw.
- **News.** `gantry status` and `gantry doctor` each say a verdict once, the first time they run after
  the pass that reached it. `gantry trial report --experiment` prints an entry for `EXPERIMENTS.md` for
  each trial with a verdict; give it the next number in place of `<n>`.

## Replay of a new model

A model no harness listed before is tried once on finished tickets before it touches real work
(spec #378). `gantry trial admit <harness:model:effort>` does it by hand.

- **The case set.** `[replay]` in `config.toml` names it: `cases`, a JSON file, and `repo`, a checkout
  that has the commits. The file is a list. Each case has `id`, `kind` (`defect` or `clean`), `tier`,
  `base` and `head` (commit hashes), `issue` (a number, or none) and, for a `defect`, `defect` with `file`,
  `line` and `what`. Other fields are left alone.
- **The run.** One case after the other, each reviewed by the default and by the setting: `gantry review
  --eval` on a throwaway checkout of `head`. The default is that of the tier's reviewer trial, else the
  first step of the tier's chain. For a known defect, a small model (`claude`, Haiku) is asked whether a
  finding names it. A clean case is right when nothing blocks it, `unverified-acceptance` and
  `unshown-acceptance` aside, since a replay has no evidence file.
- **The result.** The setting fails when it is clearly worse at the known defects or at the clean cases:
  when the one-sided 95% interval of the paired difference is below 0. In a set of ten defects that takes
  3 fewer. The interval does not have to rule out a loss of 20 points, as a trial's verdict does: ten
  cases can't show that even of one reviewer run twice, and the trial on real tickets will. It
  stops as soon as the cases left can't change the result.
- **What is kept.** `<state>/trials/answers/` has a file for each case, setting, reviewer skill and rules,
  so a case runs again only when one of them changes. A Claude alias is kept as the model it stands for.
- **Quota.** It asks before each review and each question, and stays out (exit 75) while the harness has
  less than half of its 5-hour window left or doesn't say. The next run goes on from what is kept.
- **By itself.** Once a day the daemon compares what `agy models`, Claude Code's model catalog and, with
  Codex on, Codex's model cache list with `<state>/trials/models.json`. A harness's first list counts as
  seen. A new model of a family (`neon`, `opus`) that a builder or reviewer runs at `hard` or `standard`
  is replayed once, at the effort its family runs at. A replay that stays out or is stopped goes on later, and
  one that breaks off is left to `gantry trial admit`.
- **News.** `gantry status` and `gantry doctor` each say once that a model is new and what its replay came
  to: a challenger for which roles, or the cases it lost.
- **Privacy.** The answers stay in the state folder. The replay's reviews log no `review` event, and its one
  `trial-admit` event has the setting, the outcome and counts, and no case.

## Later defects

A fix that lands on main counts against the ticket whose lines it replaces (spec #378). Once a day a
stats pass blames each new fix or revert of the last `[stats] git_days` days on each repo's main.
The fix and the ticket are a pair when the ticket wrote at least 3 of the source lines the fix
removed and at least half of them, and the fix adds at most 80 source lines.

- Tests, docs, JSON, translations, lockfiles and generated files hold no source lines, nor does a Rust
  file from its inline `mod tests` on. Blank lines, comments, imports and lone brackets count only as added.
- A line the fix removes and adds elsewhere has moved, and counts as neither. A line that was only
  moved or indented since it was written is its first writer's (`git blame -w -M -C`).
- A commit's ticket is the one its message names (`Refs #12` is `t12`, when a review of `t12` is in the
  ledger), else the first whose review covered it, else the one the other commits of its branch
  belong to, when that is one alone. A fix inside its own ticket is no pair. A repo with no reviews has none.
- A repo's link of another name, such as the one a rename leaves, adds the reviews logged under that name. So does its old name in `[stats.renamed]`, with no link needed.

After each hourly pass the daemon asks Claude's small model (`haiku`) one question about each pair
that waits, the newest fix first. A pair waits when its ticket drew a setting for its builder or its
reviewer ([Tickets](#tickets)), and the others are listed as `not-asked`. When several tickets had the
label, the pair's is the one worked on when the ticket's commit was made, else nearest to then. The
question is whether the fix corrects a defect of that ticket, and whether the ticket's diff could show it.
It asks at most 20 in 24 hours, and none while the Claude plan holds: the pair waits. An answer that
can't be read counts as asked, and its pair waits a day. Each question is a `defect` event in the
ledger with `pair`, `ticket`, `origin`, `fix`, `defect` and `visible` (`yes`, `no` or `unclear`) and `why`.

`gantry stats defects` writes the pairs to `<state>/stats/defects.txt`, tab-separated: `pair`, `repo`,
`ticket`, `state` (`waiting`, `not-asked`, `confirmed` or `not-a-defect`), `visible`, `landed`,
`origin` (the ticket's commit that wrote the most of the lines), `fix` and `why`. `--json` has the counts of lines too.
`--reject <pair>` takes one out for good, as a `defect-reject` event, so it stays out when the store
is made anew.

## Prices

Costs come from one table, `HARNESSES` in `crates/gantry-core/src/stats/prices.rs`: a row per
harness, with its vendor's list prices, the page they come from and the day it was read. The
report's dollars are Claude's row, read on 2026-12-22 from
<https://platform.claude.com/docs/en/about-claude/pricing.md>. Each request is priced as its own
model. A model the table lacks is priced as its family's newest entry, else as Opus, and the
report names it once, under the Efficiency table. A session whose log was gone before the store
kept usage by model is priced from its totals: its last model, short prompts, 5-minute cache writes.

To update the table when a model comes out or a price changes:

1. Read the page its harness's row names. Add the model's line, or change its prices, in dollars
   per million tokens. A family's newest model comes first.
2. Set the row's `read_on` to the day you read the page and, for Claude, the date in this section.
3. Work out a session on the new prices by hand in `crates/gantry-core/tests/stats_prices.rs`.

The store keeps tokens, not dollars, so new prices need no new `PARSER` and also reprice the weeks
before them. Only a prompt length other than 100K that sets a price apart needs the logs read again.

## Cost as a share of the plan

Vendors count tokens differently, so the report has one unit for all of them: the share of a
plan's week. The section gives each plan the window's sessions ran on, the weeks' share they took,
and the weight of a million tokens of each kind on each model.

- **Fit.** The daemon keeps every weekly usage reading that changed. Two readings of one week, 12
  hours or more apart, say how far the week moved, and the sessions between them what was spent: a
  session's tokens count evenly from its start to its end. A model's kinds of token keep their
  list-price ratios, and one scale per model is fitted by least squares, pulled to the harness's
  common scale where the model was used little. Readings after the last pass wait for the next one,
  since no session holds their tokens yet. A harness that listed several quota groups is read in one
  of them, the latest whose name has a family of its models (agy's `Gemini Models`), as each group has a
  week of its own. The fit uses every session and reading the stores hold,
  whatever the window and `--repo`.
- **Error.** `readings` counts the pairs of readings the fit used. A fifth of them at a time is
  predicted by a fit on the rest, and `error` is how far those predictions miss, as a part of what
  was read and in points of the week on average. Work on the plan that Gantry holds no session of
  shows up here.
- **Too few readings.** Under 10 pairs the section says so, and the models weigh as their vendor's
  list prices do, on one scale from the pairs there are. With none, no share is shown and the
  weights are the list prices.
- **Codex and agy** records name no model, so a review's event gives it, by its ID or its label
  (`gemini-4-neon-high`, `Gemini Neon (High)`), in any case. One that no event names,
  and a model the table lacks, counts as the harness's fallback in the table.

`[plan.<harness>]` in `config.toml` says what no reading does. All of it is optional:

```toml
[plan.claude]
price = 10.0          # a month's price; the section then has a money column
currency = "USD"      # default: USD
since = "2026-12-01"  # when the plan began, a UTC time or date
```

Set `since` when you change to a bigger or smaller plan: a percent of the old one is another
amount, and mixing them spoils the fit. Older sessions are then weighed as if they ran on the plan
you have now. A week costs a month's price times 12 × 7 / 365.25. Prices stay in your own
config, never in this repo.

A new harness needs its adapter, which writes its sessions to the metrics store and its weekly
readings to the usage history, and one row in `HARNESSES`.

## Session digests

`gantry stats digest` boils one Claude Code session log and its subagents' logs down for a
retro, as the bun tool's `factory-stats digest` did (#255), but for its errors and the messages
queued mid-turn (#357). It reads the logs, not the store. The session is a log's path, a session id or id prefix (the newest
match under `~/.claude/projects`), or by default the newest session of the working directory.
The digest goes to `<state>/stats/digest_<session>_<mode>[+<agent>][~<hash>].txt` and the line
names it. `<session>` and `<agent>` are the log's name and `--agent`, each character other than
a Unicode letter or number, `.`, `-` or `_` written as one `%XX` per UTF-8 byte, cut to 120 and 64 bytes. `<hash>` is
24 hex digits of a SHA-256 of the whole query. It shows when `--grep`, `--from` or `--to` is
given or a name was cut. The same query writes the same file, and agents that digest one session
in parallel each get their own (#312):

```
stats digest 7f3c…: 412 requests, 388 tool calls, 6 errors, 3 subagents → ~/.local/state/gantry/stats/digest_7f3c…_summary.txt
```

One mode at a time:

- none: tokens per API request, user prompts, tool calls by tool, errors, the largest tool
  results and a line per subagent; `--subagents` is that last section alone.

  An error is what `gantry stats errors` lists for the same log: a failure by its classifier,
  those of a REPL script's own calls included, with neither noise nor red test runs. Each line of
  the errors section, the main thread's, names the tool and the class; a subagent's line counts its
  errors by class. The subagent section's heading counts the errors of every subagent, those past
  its 40 lines too, and the count on the digest's line adds the main thread's.

  The user prompts include each message the owner sent while a turn ran, after the time it was
  sent (`HH:MM:SS`, UTC).
- `--grep <RE>`: the Bash and REPL calls whose command matches a JavaScript regular expression
  (no lookaround or back-references), one line each with its result; a REPL script's result is
  read from the repl-eval event that delivered it, and a command it ran points at it (`(in #N)`).
- `--polling`: per agent, the waits that poll: sleeps of 5 s or more or in a loop, `gh run
  view|watch`, `gh pr checks`, `gantry wait` and Polls that came back empty.
- `--from` and `--to` (`HH:MM[:SS]`, UTC as in the log): the transcript in that time, a line per
  block; `--agent <id>` reads a subagent's log instead (`main`, an id or a prefix), alone its
  whole transcript, and narrows `--grep` and `--polling` to it.

Each section stops at 40 lines and says how many more there were. `--json` prints the bun tool's
JSON, where each error is `{ts, tool, cls, kind, snippet}` and each subagent also has its
`classes` with their counts, and `subagents.errors` counts those of every subagent.
