# Gantry scorecard: 2026-11-16 → 2026-11-22 (App)

Harness: from before the first `harness-v*` tag.

Compared with 2026-11-09 → 2026-11-15. 
n is the sample behind a number; under 10 it is marked *low n*: read it as an anecdote, not a trend. A dash means no data yet.

Activity: 0 attended, 0 lead, 2 headless, 2 subagent, 1 codex, 4 agy sessions; 12 reviews.

## Quality

| metric | now | before | change | n | lever |
|---|---|---|---|---|---|
| Reviews clean on round 1 | 50% *low n* | 25% | +25 pts, better | 2 | tdd/implement skills, the repo's CODING_STANDARDS.md and checks |
| Findings per review | 2.2 *low n* | 2.0 | +0.2, worse | 5 | same; the recurring tags below name the check or rule to add |
| Round-2 reviews still with findings | 33% *low n* | 56% | -22 pts, better | 6 | to-spec/to-tickets (ticket size, clarity) |
| CI runs passing (Dependabot branches apart) | 67% *low n* | 100% | -33 pts, worse | 3 | run the CI command locally before push (hook or skill step) |
| Branches whose first CI run failed (Dependabot's apart) | 33% *low n* | 0% | +33 pts, worse | 3 | pre-push hook that matches CI |
| Dependabot branches whose first CI run failed | – | – |  | 0 | dependency bumps that break the build: fix, pin or close the PR |
| Feat commits a week before the window followed by a fix to the same files within 7 days | 100% *low n* | 100% | +0 pts | 2 | review depth, tests at the seam |
| Reverts | 0 | 3 | −3, better | 11 | review, CI |
| PRs opened that merged | 40% *low n* | – |  | 5 | spec quality, review |

## Efficiency

| metric | now | before | change | n | lever |
|---|---|---|---|---|---|
| Tokens per attended session incl. subagents (median) | – | 5377k |  | 0 | skill and steering size, tool economy, effort level |
| Tokens per lead session incl. subagents (median) | – | 3309k |  | 0 | skill and steering size, tool economy, effort level |
| Tokens per headless session incl. subagents (median) | 1524k *low n* | 2594k | −1069k, better | 2 | skill and steering size, tool economy, effort level |
| API requests per attended session (median) | – | 342.0 |  | 0 | tool economy (fewer, fuller calls), effort level, subagent fan-out |
| API requests per lead session (median) | – | 0.0 |  | 0 | tool economy (fewer, fuller calls), effort level, subagent fan-out |
| API requests per headless session (median) | 208.5 *low n* | 11.0 | +197.5, worse | 2 | tool economy (fewer, fuller calls), effort level, subagent fan-out |
| Prompt tokens per request (mean) | 6k | 17k | −11k, better | 593 | skill and steering size, context economy (slices, not whole files), compactions |
| Cost per attended session, list price (median) | – | $3.55 |  | 0 | the tokens row priced per model: model and effort per role; stable prompts (cache reads are the cheapest tokens) |
| Cost per lead session, list price (median) | – | $1.09 |  | 0 | the tokens row priced per model: model and effort per role; stable prompts (cache reads are the cheapest tokens) |
| Cost per headless session, list price (median) | $1.25 *low n* | $1.67 | −$0.43, better | 2 | the tokens row priced per model: model and effort per role; stable prompts (cache reads are the cheapest tokens) |
| Input served from cache | 83% *low n* | 92% | -8 pts, worse | 3 | stable prompts; fewer model switches and compactions |
| Tool calls that failed (harness failures) | 0% | 1% | 0 pts, better | 417 | steering files, aliases, CLIs; see recurring errors |
| Red test/check runs per session | 1.0 *low n* | 1.2 | −0.2 | 2 | normal in TDD; a jump means flaky tests or a broken loop |
| Interrupts + rejections per attended session | – | 1.0 |  | 0 | skill wording, steering files, permissions |
| Prompts per attended session | – | 8.0 |  | 0 | falls as skills carry more of the work |
| Review duration, minutes (median) | 9.6 *low n* | 13.5 | −3.9, better | 7 | Codex model/effort in codex/.codex/config.toml, diff size |
| Codex tokens per review run (median) | 3308k *low n* | – |  | 1 | codex/code-review skill size, model_reasoning_effort, diff size |
| agy tokens per review run (median) | 3848k *low n* | – |  | 4 | codex/code-review skill size, the agy chain in gantry's `[review.chains]`, diff size |
| Stand-in answers and judgements (afk) | 1 *low n* | 0 | +1, worse | 2 | to-spec/to-tickets, the night wiki |

Costs are Anthropic's list prices, read 2026-12-22 (https://platform.claude.com/docs/en/about-claude/pricing.md). Not in the price table: an unnamed model as Opus 5.6, claude-haiku-4-5 as Haiku 5.5, claude-opus-4-5 as Opus 5.6, claude-sonnet-4-5 as Sonnet 5.6.

## Reliability

| metric | now | before | change | n | lever |
|---|---|---|---|---|---|
| Reviews that failed to run | 20% | 0% | +20 pts, worse | 10 | review.sh, Codex, herdr |
| Reviews the gantry CLI refused (usage, review cap, missing escalation) | 17% | 0% | +17 pts, worse | 12 | the lead's call: flags, `gantry log escalation` before an escalated round, a follow-up issue past the cap |
| Codex commands that failed in reviews | 1% | – |  | 257 | codex/.codex/AGENTS.md, the read-only sandbox, review skill steps |
| Compactions | 1 *low n* | 7 | −6, better | 2 | session length, context cost |
| Lab waits that gave up | 47% | 31% | +15 pts, worse | 15 | gantry lab (E60), devlab.json caps |
| Phone wait, median seconds (granted waits that asked for a phone) | 637.0 *low n* | 232.5 | +404.5, worse | 1 | gantry lab (E60), devlab.json caps |
| Idle device-hours held while someone waited (a lease's idle time spread evenly over its hold) | 0.3 *low n* | 0.0 | +0.3, worse | 8 | gantry lab (E60): leases that end with their work, the idle reclaim |
| Reclaims (devices taken from idle leases; n is leases ended) | 1 | 0 | +1 | 12 | gantry lab (E60): the idle reclaim minutes; fewer idle leases, fewer reclaims |
| Phone time not ready, hours (n is the stretches) | 280.5 *low n* | 242.0 | +38.5, worse | 4 | gantry lab (E60): phone readiness (stay-awake, unlock), notifications |

## Harness failures by class

edit-mismatch 3 · permission 2 · exit-nonzero 2 · aborted 2 · gh-not-found 1

Most repeated (drill in with `gantry stats errors --class <class>`):

| class | times | sessions | tool | example |
|---|---|---|---|---|
| permission | 2 | 2 | Edit | short |
| edit-mismatch | 2 | 2 | Bash | error: no such file |
| edit-mismatch | 1 | 1 | Edit | fatal: a \| pipe in it |
| exit-nonzero | 1 | 1 | Bash | ünïcödé failure — with dash |
| aborted | 1 | 1 | Read | Command failed with exit code 1: cargo test --all-targets -- --nocapture and a long tail of text that goes on |
| exit-nonzero | 1 | 1 | REPL | fatal: a \| pipe in it |
| aborted | 1 | 1 | Edit | short |
| gh-not-found | 1 | 1 | Read | fatal: a \| pipe in it |

## Recurring review findings

A tag seen in 3+ reviews is a candidate for a lint rule or a CODING_STANDARDS.md line.

tests 5 · naming 4 · error-handling 1

## Cost as a share of the plan

What the window's tokens take of one week of their plan. A plan's weights are fitted to its weekly usage readings, 12 hours or more apart, once there are 10; the error is how far they miss readings left out of the fit.

| plan | weeks' share | readings | error | weights |
|---|---|---|---|---|
| claude | – | 0 | – | too few readings: list-price ratios of 2026-12-22 (https://platform.claude.com/docs/en/about-claude/pricing.md) |
| codex | – | 0 | – | too few readings: list-price ratios of 2026-12-29 (https://developers.openai.com/api/docs/pricing) |
| agy | – | 0 | – | too few readings: list-price ratios of 2026-12-29 (https://aistudio.google.com/docs/pricing) |

Per million tokens, as a share of the week, or at list price where no reading can place it:

| model | input | cache read | cache write, 5 min | cache write, 1 h | output | weeks' share |
|---|---|---|---|---|---|---|
| Opus 5.6 | $4 | $0.2 | $5 | $8 | $20 | – |
| Haiku 5.5 | $0.1 | $0.01 | $0.125 | $0.2 | $0.5 | – |
| GPT-6.2 Sol | $2 | $0.1 | $2.5 | $5 | $10 | – |
| Gemini 4 Neon | $3 | $0.15 | $3 | $3 | $15 | – |

## By model

Builder sessions by role, model and effort (gantry-records/EXPERIMENTS.md, model tiers). A review counts for the session that ran it; blocking = hard Standards + Spec findings, per round-1 review (n).

| role | model | effort | sessions | tokens (median) | tickets | tokens per ticket (median) | cost per ticket, list price (median) | blocking per r1 (n) | r1 clean | r2+ clean (n) |
|---|---|---|---|---|---|---|---|---|---|---|
| headless |  | medium | 1 | 1474k | 0 | – | – | – | – | – |
| headless | claude-haiku-4-5 | low | 1 | 1575k | 0 | – | – | – | – | – |
| subagent | ? | ? | 1 | 640k | 0 | – | – | – | – | – |

Escalations: sonnet-high → opus-high 1 of 1 tickets (100%); unlabelled → opus-high: 1; unlabelled → ?: 1.

## By reviewer

Reviews by tier, pool, model and effort (E32, E33), then each tier as a whole. Downstream, for branches whose last review was clean: the first CI run after it failed, and (for the same row a week earlier, whose week has passed) a fix touched its files within 7 days; escalations per ticket reviewed. Tier ? is before review-diet.

| tier | pool | model | effort | reviews | tokens per review (median) | blocking per r1 (n) | r2+ clean (n) | first CI failed after clean (n) | fixed within 7 days (n) | escalations (n) |
|---|---|---|---|---|---|---|---|---|---|---|
| ? | agy-gemini | gemini-3-pro | medium | 1 | – | – | 100% (1) | – | – | 0% (1) |
| ? | claude | ? | medium | 1 | 362k | 3.0 (1) | – | – | – | 0% (1) |
| standard | agy-gemini | ? | medium | 1 | 507k | – | 100% (1) | – | – | 0% (1) |
| standard | agy-gemini | gpt-5.2-codex | medium | 2 | 463k | – | 50% (2) | 0% (1) | – | 0% (2) |
| standard | codex | claude-opus-4-5 | medium | 1 | – | 3.0 (1) | – | – | – | 0% (1) |
| trivial | agy-gemini | ? | medium | 1 | – | – | 0% (1) | – | – | 0% (1) |
| trivial | codex | gemini-3-pro | ? | 1 | – | – | 100% (1) | 0% (1) | – | 0% (1) |
| ? | all | all | all | 2 | 362k | 3.0 (1) | 100% (1) | – | – | 0% (2) |
| standard | all | all | all | 4 | 507k | 3.0 (1) | 67% (3) | 0% (1) | 0% (1) | 0% (4) |
| trivial | all | all | all | 2 | – | – | 50% (2) | 0% (1) | – | 0% (2) |

## By harness version

Sessions grouped by the newest DotFiles harness commit when they started (uncommitted edits count as the commit before).

| harness | change | sessions | tool fail | interrupts/attended | r1 clean (reviews) |
|---|---|---|---|---|---|
| f620b7b | feat(skills): first harness | 0 | – | – | 50% (2) |
| eea3d9e | fix(claude): second harness | 1 | 0% | – | – (0) |
| ? |  | 2 | 1% | – | – (0) |

