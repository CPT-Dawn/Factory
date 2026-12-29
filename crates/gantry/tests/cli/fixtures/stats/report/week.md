# Gantry scorecard: 2026-11-16 → 2026-11-22

Harness: from before the first `harness-v*` tag.

Compared with 2026-11-09 → 2026-11-15. 
n is the sample behind a number; under 10 it is marked *low n*: read it as an anecdote, not a trend. A dash means no data yet.

Activity: 3 attended, 7 lead, 2 headless, 10 subagent, 3 codex, 6 agy sessions; 34 reviews.

## Quality

| metric | now | before | change | n | lever |
|---|---|---|---|---|---|
| Reviews clean on round 1 | 33% *low n* | 27% | +7 pts, better | 6 | tdd/implement skills, the repo's CODING_STANDARDS.md and checks |
| Findings per review | 2.0 | 2.4 | −0.4, better | 25 | same; the recurring tags below name the check or rule to add |
| Round-2 reviews still with findings | 43% | 47% | -3 pts, better | 23 | to-spec/to-tickets (ticket size, clarity) |
| CI runs passing (Dependabot branches apart) | 80% | 67% | +13 pts, better | 10 | run the CI command locally before push (hook or skill step) |
| Branches whose first CI run failed (Dependabot's apart) | 22% *low n* | 29% | -6 pts, better | 9 | pre-push hook that matches CI |
| Dependabot branches whose first CI run failed | – | – |  | 0 | dependency bumps that break the build: fix, pin or close the PR |
| Feat commits a week before the window followed by a fix to the same files within 7 days | 80% *low n* | 100% | -20 pts, better | 5 | review depth, tests at the seam |
| Reverts | 4 | 10 | −6, better | 36 | review, CI |
| PRs opened that merged | 33% *low n* | 25% | +8 pts, better | 6 | spec quality, review |

## Efficiency

| metric | now | before | change | n | lever |
|---|---|---|---|---|---|
| Tokens per attended session incl. subagents (median) | 4922k *low n* | 3538k | +1384k, worse | 3 | skill and steering size, tool economy, effort level |
| Tokens per lead session incl. subagents (median) | 3891k *low n* | 3957k | −66k, better | 7 | skill and steering size, tool economy, effort level |
| Tokens per headless session incl. subagents (median) | 1524k *low n* | 2592k | −1068k, better | 2 | skill and steering size, tool economy, effort level |
| API requests per attended session (median) | 265.0 *low n* | 335.5 | −70.5, better | 3 | tool economy (fewer, fuller calls), effort level, subagent fan-out |
| API requests per lead session (median) | 233.0 *low n* | 128.5 | +104.5, worse | 7 | tool economy (fewer, fuller calls), effort level, subagent fan-out |
| API requests per headless session (median) | 208.5 *low n* | 11.0 | +197.5, worse | 2 | tool economy (fewer, fuller calls), effort level, subagent fan-out |
| Prompt tokens per request (mean) | 12k | 16k | −5k, better | 5162 | skill and steering size, context economy (slices, not whole files), compactions |
| Cost per attended session, list price (median) | $2.30 *low n* | $2.40 | −$0.09, better | 3 | the tokens row priced per model: model and effort per role; stable prompts (cache reads are the cheapest tokens) |
| Cost per lead session, list price (median) | $2.38 *low n* | $2.40 | −$0.02, better | 7 | the tokens row priced per model: model and effort per role; stable prompts (cache reads are the cheapest tokens) |
| Cost per headless session, list price (median) | $1.25 *low n* | $1.64 | −$0.39, better | 2 | the tokens row priced per model: model and effort per role; stable prompts (cache reads are the cheapest tokens) |
| Input served from cache | 93% | 92% | +1 pts, better | 21 | stable prompts; fewer model switches and compactions |
| Tool calls that failed (harness failures) | 1% | 1% | +0 pts, worse | 2864 | steering files, aliases, CLIs; see recurring errors |
| Red test/check runs per session | 0.3 | 1.0 | −0.7 | 12 | normal in TDD; a jump means flaky tests or a broken loop |
| Interrupts + rejections per attended session | 4.7 *low n* | 2.0 | +2.7, worse | 3 | skill wording, steering files, permissions |
| Prompts per attended session | 21.3 *low n* | 17.0 | +4.3 | 3 | falls as skills carry more of the work |
| Review duration, minutes (median) | 9.7 | 14.6 | −4.9, better | 25 | Codex model/effort in codex/.codex/config.toml, diff size |
| Codex tokens per review run (median) | 3308k *low n* | 3525k | −218k, better | 3 | codex/code-review skill size, model_reasoning_effort, diff size |
| agy tokens per review run (median) | 2968k *low n* | 2792k | +175k, worse | 6 | codex/code-review skill size, the agy chain in gantry's `[review.chains]`, diff size |
| Stand-in answers and judgements (afk) | 2 | 4 | −2, better | 12 | to-spec/to-tickets, the night wiki |

Costs are Anthropic's list prices, read 2026-12-22 (https://platform.claude.com/docs/en/about-claude/pricing.md). Not in the price table: an unnamed model as Opus 5.6, claude-haiku-4-5 as Haiku 5.5, claude-opus-4-5 as Opus 5.6, claude-sonnet-4-5 as Sonnet 5.6.

## Reliability

| metric | now | before | change | n | lever |
|---|---|---|---|---|---|
| Reviews that failed to run | 6% | 3% | +3 pts, worse | 31 | review.sh, Codex, herdr |
| Reviews the gantry CLI refused (usage, review cap, missing escalation) | 9% | 9% | +0 pts, worse | 34 | the lead's call: flags, `gantry log escalation` before an escalated round, a follow-up issue past the cap |
| Codex commands that failed in reviews | 1% | 0% | +0 pts, worse | 618 | codex/.codex/AGENTS.md, the read-only sandbox, review skill steps |
| Compactions | 11 | 22 | −11, better | 12 | session length, context cost |
| Lab waits that gave up | 47% | 31% | +15 pts, worse | 15 | gantry lab (E60), devlab.json caps |
| Phone wait, median seconds (granted waits that asked for a phone) | 637.0 *low n* | 232.5 | +404.5, worse | 1 | gantry lab (E60), devlab.json caps |
| Idle device-hours held while someone waited (a lease's idle time spread evenly over its hold) | 0.3 *low n* | 0.0 | +0.3, worse | 8 | gantry lab (E60): leases that end with their work, the idle reclaim |
| Reclaims (devices taken from idle leases; n is leases ended) | 1 | 0 | +1 | 12 | gantry lab (E60): the idle reclaim minutes; fewer idle leases, fewer reclaims |
| Phone time not ready, hours (n is the stretches) | 280.5 *low n* | 242.0 | +38.5, worse | 4 | gantry lab (E60): phone readiness (stay-awake, unlock), notifications |

## Harness failures by class

aborted 9 · exit-nonzero 9 · edit-mismatch 8 · gh-not-found 4 · permission 3 · timeout 2

Most repeated (drill in with `gantry stats errors --class <class>`):

| class | times | sessions | tool | example |
|---|---|---|---|---|
| aborted | 5 | 4 | REPL | short |
| edit-mismatch | 3 | 3 | REPL | error: no such file |
| edit-mismatch | 3 | 3 | Edit | fatal: a \| pipe in it |
| aborted | 2 | 2 | Bash | Command failed with exit code 1: cargo test --all-targets -- --nocapture and a long tail of text that goes on |
| exit-nonzero | 2 | 2 | REPL | short |
| permission | 2 | 2 | Edit | short |
| exit-nonzero | 2 | 2 | REPL | error: no such file |
| exit-nonzero | 2 | 2 | REPL | fatal: a \| pipe in it |
| edit-mismatch | 2 | 2 | Bash | Command failed with exit code 1: cargo test --all-targets -- --nocapture and a long tail of text that goes on |
| timeout | 2 | 2 | Read | Command failed with exit code 1: cargo test --all-targets -- --nocapture and a long tail of text that goes on |
| gh-not-found | 2 | 2 | Read | fatal: a \| pipe in it |
| aborted | 1 | 1 | Edit | xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx |

## Recurring review findings

A tag seen in 3+ reviews is a candidate for a lint rule or a CODING_STANDARDS.md line.

naming 12 · tests 8 · error-handling 7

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
| Sonnet 5.6 | $2 | $0.1 | $2.5 | $4 | $10 | – |
| Haiku 5.5 | $0.1 | $0.01 | $0.125 | $0.2 | $0.5 | – |
| GPT-6.2 Sol | $2 | $0.1 | $2.5 | $5 | $10 | – |
| Gemini 4 Neon | $3 | $0.15 | $3 | $3 | $15 | – |

## By model

Builder sessions by role, model and effort (gantry-records/EXPERIMENTS.md, model tiers). A review counts for the session that ran it; blocking = hard Standards + Spec findings, per round-1 review (n).

| role | model | effort | sessions | tokens (median) | tickets | tokens per ticket (median) | cost per ticket, list price (median) | blocking per r1 (n) | r1 clean | r2+ clean (n) |
|---|---|---|---|---|---|---|---|---|---|---|
| attended | claude-opus-4-5 | low | 1 | 4922k | 0 | – | – | – | – | – |
| attended | claude-sonnet-4-5 | ? | 2 | 3009k | 0 | – | – | – | – | – |
| Explore | claude-sonnet-4-5 | ? | 1 | 298k | 0 | – | – | – | – | – |
| general-purpose | claude-opus-4-5 | medium | 1 | 2531k | 0 | – | – | – | – | – |
| headless |  | medium | 1 | 1474k | 0 | – | – | – | – | – |
| headless | claude-haiku-4-5 | low | 1 | 1575k | 0 | – | – | – | – | – |
| implementer | claude-haiku-4-5 | high | 1 | 217k | 0 | – | – | – | – | – |
| lead |  | ? | 1 | 3891k | 0 | – | – | – | – | – |
| lead |  | low | 2 | 3387k | 0 | – | – | – | – | – |
| lead |  | medium | 1 | 4922k | 0 | – | – | – | – | – |
| lead | ? | high | 1 | 3730k | 0 | – | – | – | – | – |
| lead | claude-sonnet-4-5 | high | 1 | 4061k | 0 | – | – | – | – | – |
| lead | claude-sonnet-4-5 | low | 1 | 3016k | 0 | – | – | – | – | – |
| merger |  | high | 1 | 2052k | 0 | – | – | – | – | – |
| merger | claude-opus-4-5 | high | 1 | 3453k | 0 | – | – | – | – | – |
| subagent | ? | ? | 2 | 2183k | 0 | – | – | – | – | – |
| subagent | claude-haiku-4-5 | medium | 1 | 2523k | 0 | – | – | – | – | – |
| subagent | claude-sonnet-4-5 | ? | 1 | 4704k | 0 | – | – | – | – | – |

Escalations: sonnet-high → opus-high 2 of 4 tickets (50%); sonnet-high → ?-high 2 of 4 tickets (50%); unlabelled → opus-high: 2; unlabelled → ?: 2.

## By reviewer

Reviews by tier, pool, model and effort (E32, E33), then each tier as a whole. Downstream, for branches whose last review was clean: the first CI run after it failed, and (for the same row a week earlier, whose week has passed) a fix touched its files within 7 days; escalations per ticket reviewed. Tier ? is before review-diet.

| tier | pool | model | effort | reviews | tokens per review (median) | blocking per r1 (n) | r2+ clean (n) | first CI failed after clean (n) | fixed within 7 days (n) | escalations (n) |
|---|---|---|---|---|---|---|---|---|---|---|
| ? | agy-gemini | gemini-3-pro | medium | 1 | – | – | 100% (1) | – | – | 0% (1) |
| ? | claude | ? | medium | 1 | 362k | 3.0 (1) | – | – | – | 0% (1) |
| ? | codex | claude-opus-4-5 | medium | 1 | 1809k | – | 0% (1) | – | – | 0% (1) |
| ? | codex | gemini-3-pro | medium | 1 | – | – | 100% (1) | – | – | 0% (1) |
| ? | codex | gpt-5.2-codex | ? | 1 | – | – | 100% (1) | – | – | 0% (1) |
| hard | agy-gemini | ? | ? | 1 | 130k | – | 0% (1) | – | – | 0% (1) |
| hard | agy-gemini | claude-opus-4-5 | ? | 1 | – | – | 100% (1) | – | – | 0% (1) |
| hard | agy-gemini | gemini-3-pro | medium | 1 | 344k | – | 100% (1) | – | 100% (1) | 0% (1) |
| hard | claude | ? | high | 2 | 591k | – | 50% (2) | – | – | 0% (2) |
| hard | claude | claude-opus-4-5 | ? | 1 | – | – | 0% (1) | – | – | 0% (1) |
| standard | agy-gemini | ? | medium | 1 | 507k | – | 100% (1) | – | – | 0% (1) |
| standard | agy-gemini | claude-opus-4-5 | medium | 1 | – | 0.0 (1) | – | – | – | 0% (1) |
| standard | agy-gemini | gemini-3-pro | medium | 1 | – | 1.0 (1) | – | – | – | 0% (1) |
| standard | agy-gemini | gpt-5.2-codex | high | 1 | – | – | 100% (1) | 0% (1) | – | 0% (1) |
| standard | agy-gemini | gpt-5.2-codex | medium | 3 | 463k | – | 50% (2) | 0% (1) | – | 0% (3) |
| standard | claude | ? | medium | 1 | – | – | 100% (1) | – | – | 0% (1) |
| standard | codex | ? | medium | 1 | – | 2.0 (1) | – | – | – | 0% (1) |
| standard | codex | claude-opus-4-5 | medium | 1 | – | 3.0 (1) | – | – | – | 0% (1) |
| standard | codex | gemini-3-pro | high | 1 | – | – | 100% (1) | – | – | 0% (1) |
| standard | codex | gpt-5.2-codex | high | 1 | 328k | – | 0% (1) | – | – | 0% (1) |
| trivial | agy-gemini | ? | medium | 1 | – | – | 0% (1) | – | – | 0% (1) |
| trivial | agy-gemini | claude-opus-4-5 | high | 1 | 53k | – | 0% (1) | – | – | 0% (1) |
| trivial | agy-gemini | gemini-3-pro | high | 1 | – | – | 0% (1) | – | – | 0% (1) |
| trivial | agy-gemini | gpt-5.2-codex | high | 1 | 123k | – | 100% (1) | 0% (1) | – | 0% (1) |
| trivial | claude | gpt-5.2-codex | ? | 1 | 743k | – | 0% (1) | – | – | 0% (1) |
| trivial | codex | gemini-3-pro | ? | 1 | – | – | 100% (1) | 0% (1) | – | 0% (1) |
| ? | all | all | all | 5 | 1085k | 3.0 (1) | 75% (4) | – | 100% (1) | 0% (5) |
| hard | all | all | all | 6 | 344k | – | 50% (6) | – | 100% (2) | 0% (6) |
| standard | all | all | all | 12 | 447k | 1.5 (4) | 71% (7) | 0% (2) | 0% (1) | 0% (12) |
| trivial | all | all | all | 6 | 123k | – | 33% (6) | 0% (2) | 100% (1) | 0% (6) |

## By harness version

Sessions grouped by the newest DotFiles harness commit when they started (uncommitted edits count as the commit before).

| harness | change | sessions | tool fail | interrupts/attended | r1 clean (reviews) |
|---|---|---|---|---|---|
| ffffff0 |  | 0 | – | – | 0% (1) |
| eea3d9e | fix(claude): second harness | 3 | 1% | – | – (0) |
| 0000000 |  | 4 | 1% | 6.0 | – (0) |
| f620b7b | feat(skills): first harness | 8 | 1% | 3.0 | 40% (5) |
| ? |  | 6 | 1% | 5.0 | – (0) |

