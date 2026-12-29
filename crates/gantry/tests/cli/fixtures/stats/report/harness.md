# Gantry scorecard: 2026-11-19 → 2026-11-29

Harness: from before the first `harness-v*` tag.

Compared with 2026-11-08 → 2026-11-19. 
n is the sample behind a number; under 10 it is marked *low n*: read it as an anecdote, not a trend. A dash means no data yet.

Activity: 5 attended, 8 lead, 2 headless, 24 subagent, 4 codex, 8 agy sessions; 82 reviews.

## Quality

| metric | now | before | change | n | lever |
|---|---|---|---|---|---|
| Reviews clean on round 1 | 48% | 33% | +14 pts, better | 21 | tdd/implement skills, the repo's CODING_STANDARDS.md and checks |
| Findings per review | 2.4 | 2.3 | +0.1, worse | 66 | same; the recurring tags below name the check or rule to add |
| Round-2 reviews still with findings | 46% | 47% | -1 pts, better | 52 | to-spec/to-tickets (ticket size, clarity) |
| CI runs passing (Dependabot branches apart) | 83% | 65% | +19 pts, better | 24 | run the CI command locally before push (hook or skill step) |
| Branches whose first CI run failed (Dependabot's apart) | 17% | 22% | -6 pts, better | 12 | pre-push hook that matches CI |
| Dependabot branches whose first CI run failed | – | – |  | 0 | dependency bumps that break the build: fix, pin or close the PR |
| Feat commits a week before the window followed by a fix to the same files within 7 days | 100% *low n* | 88% | +13 pts, worse | 8 | review depth, tests at the seam |
| Reverts | 10 | 11 | −1, better | 49 | review, CI |
| PRs opened that merged | 50% *low n* | 33% | +17 pts, better | 8 | spec quality, review |

## Efficiency

| metric | now | before | change | n | lever |
|---|---|---|---|---|---|
| Tokens per attended session incl. subagents (median) | 4292k *low n* | 3552k | +741k, worse | 5 | skill and steering size, tool economy, effort level |
| Tokens per lead session incl. subagents (median) | 1378k *low n* | 4095k | −2717k, better | 6 | skill and steering size, tool economy, effort level |
| Tokens per headless session incl. subagents (median) | 2713k *low n* | 2139k | +575k, worse | 2 | skill and steering size, tool economy, effort level |
| API requests per attended session (median) | 280.0 *low n* | 335.5 | −55.5, better | 5 | tool economy (fewer, fuller calls), effort level, subagent fan-out |
| API requests per lead session (median) | 158.0 *low n* | 163.5 | −5.5, better | 6 | tool economy (fewer, fuller calls), effort level, subagent fan-out |
| API requests per headless session (median) | 33.5 *low n* | 119.0 | −85.5, better | 2 | tool economy (fewer, fuller calls), effort level, subagent fan-out |
| Prompt tokens per request (mean) | 15k | 15k | +0k, worse | 6463 | skill and steering size, context economy (slices, not whole files), compactions |
| Cost per attended session, list price (median) | $1.35 *low n* | $2.53 | −$1.18, better | 5 | the tokens row priced per model: model and effort per role; stable prompts (cache reads are the cheapest tokens) |
| Cost per lead session, list price (median) | $1.08 *low n* | $2.40 | −$1.32, better | 6 | the tokens row priced per model: model and effort per role; stable prompts (cache reads are the cheapest tokens) |
| Cost per headless session, list price (median) | $0.49 *low n* | $1.64 | −$1.15, better | 2 | the tokens row priced per model: model and effort per role; stable prompts (cache reads are the cheapest tokens) |
| Input served from cache | 93% | 92% | +1 pts, better | 37 | stable prompts; fewer model switches and compactions |
| Tool calls that failed (harness failures) | 0% | 1% | 0 pts, better | 6132 | steering files, aliases, CLIs; see recurring errors |
| Red test/check runs per session | 0.8 | 0.8 | −0.0 | 13 | normal in TDD; a jump means flaky tests or a broken loop |
| Interrupts + rejections per attended session | 4.4 *low n* | 3.3 | +1.2, worse | 5 | skill wording, steering files, permissions |
| Prompts per attended session | 15.0 *low n* | 11.8 | +3.3 | 5 | falls as skills carry more of the work |
| Review duration, minutes (median) | 12.7 | 14.5 | −1.8, better | 64 | Codex model/effort in codex/.codex/config.toml, diff size |
| Codex tokens per review run (median) | 2916k *low n* | 3985k | −1070k, better | 4 | codex/code-review skill size, model_reasoning_effort, diff size |
| agy tokens per review run (median) | 3364k *low n* | 2620k | +744k, worse | 8 | codex/code-review skill size, the agy chain in gantry's `[review.chains]`, diff size |
| Stand-in answers and judgements (afk) | 6 | 4 | +2, worse | 13 | to-spec/to-tickets, the night wiki |

Costs are Anthropic's list prices, read 2026-12-22 (https://platform.claude.com/docs/en/about-claude/pricing.md). Not in the price table: an unnamed model as Opus 5.6, claude-haiku-4-5 as Haiku 5.5, claude-opus-4-5 as Opus 5.6, claude-sonnet-4-5 as Sonnet 5.6.

## Reliability

| metric | now | before | change | n | lever |
|---|---|---|---|---|---|
| Reviews that failed to run | 5% | 4% | +1 pts, worse | 77 | review.sh, Codex, herdr |
| Reviews the gantry CLI refused (usage, review cap, missing escalation) | 6% | 8% | -2 pts, better | 82 | the lead's call: flags, `gantry log escalation` before an escalated round, a follow-up issue past the cap |
| Codex commands that failed in reviews | 1% | 0% | +0 pts, worse | 541 | codex/.codex/AGENTS.md, the read-only sandbox, review skill steps |
| Compactions | 19 | 29 | −10, better | 13 | session length, context cost |
| Lab waits that gave up | 30% | 36% | -7 pts, better | 27 | gantry lab (E60), devlab.json caps |
| Phone wait, median seconds (granted waits that asked for a phone) | 637.0 *low n* | 180.0 | +457.0, worse | 1 | gantry lab (E60), devlab.json caps |
| Idle device-hours held while someone waited (a lease's idle time spread evenly over its hold) | 0.0 *low n* | 0.3 | −0.3, better | 6 | gantry lab (E60): leases that end with their work, the idle reclaim |
| Reclaims (devices taken from idle leases; n is leases ended) | 3 *low n* | 1 | +2 | 9 | gantry lab (E60): the idle reclaim minutes; fewer idle leases, fewer reclaims |
| Phone time not ready, hours (n is the stretches) | 480.1 *low n* | 360.4 | +119.8, worse | 5 | gantry lab (E60): phone readiness (stay-awake, unlock), notifications |

## Harness failures by class

aborted 11 · edit-mismatch 10 · gh-not-found 7 · permission 6 · timeout 4 · exit-nonzero 4

Most repeated (drill in with `gantry stats errors --class <class>`):

| class | times | sessions | tool | example |
|---|---|---|---|---|
| aborted | 4 | 3 | Read | short |
| gh-not-found | 4 | 4 | Bash | short |
| aborted | 3 | 3 | Edit | ünïcödé failure — with dash |
| edit-mismatch | 3 | 3 | REPL | fatal: a \| pipe in it |
| edit-mismatch | 2 | 2 | Read | Command failed with exit code 1: cargo test --all-targets -- --nocapture and a long tail of text that goes on |
| aborted | 2 | 2 | Edit | xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx |
| permission | 2 | 2 | Edit | short |
| permission | 2 | 2 | Read | error: no such file |
| edit-mismatch | 2 | 2 | Read | short |
| exit-nonzero | 2 | 2 | Edit | error: no such file |
| permission | 2 | 2 | Edit | ünïcödé failure — with dash |
| edit-mismatch | 2 | 2 | REPL | ünïcödé failure — with dash |

## Recurring review findings

A tag seen in 3+ reviews is a candidate for a lint rule or a CODING_STANDARDS.md line.

naming 24 · error-handling 18 · tests 18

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
| attended |  | low | 1 | 1707k | 0 | – | – | – | – | – |
| attended | claude-haiku-4-5 | ? | 1 | 2912k | 0 | – | – | – | – | – |
| attended | claude-haiku-4-5 | medium | 1 | 3661k | 0 | – | – | – | – | – |
| attended | claude-opus-4-5 | low | 1 | 4922k | 0 | – | – | – | – | – |
| attended | claude-sonnet-4-5 | ? | 1 | 4292k | 0 | – | – | – | – | – |
| Explore | claude-haiku-4-5 | ? | 1 | 4823k | 0 | – | – | – | – | – |
| Explore | claude-haiku-4-5 | high | 1 | 2097k | 0 | – | – | – | – | – |
| Explore | claude-sonnet-4-5 | ? | 1 | 298k | 0 | – | – | – | – | – |
| general-purpose | claude-haiku-4-5 | medium | 1 | 4417k | 0 | – | – | – | – | – |
| general-purpose | claude-opus-4-5 | medium | 1 | 2531k | 0 | – | – | – | – | – |
| general-purpose | claude-sonnet-4-5 | low | 1 | 4036k | 1 | 4036k | $0.52 | – | – | 100% (1) |
| headless | ? | ? | 1 | 3312k | 0 | – | – | – | – | – |
| headless | claude-haiku-4-5 | low | 1 | 2115k | 0 | – | – | – | – | – |
| implementer | ? | low | 2 | 2530k | 0 | – | – | – | – | – |
| implementer | claude-haiku-4-5 | high | 1 | 217k | 0 | – | – | – | – | – |
| implementer | claude-haiku-4-5 | medium | 1 | 1356k | 0 | – | – | – | – | – |
| implementer | claude-opus-4-5 | medium | 1 | 3170k | 0 | – | – | – | – | – |
| implementer | claude-sonnet-4-5 | ? | 1 | 3906k | 1 | 3906k | $1.49 | – | – | 0% (1) |
| implementer | claude-sonnet-4-5 | low | 1 | 4447k | 0 | – | – | – | – | – |
| lead | ? | high | 1 | 3730k | 0 | – | – | – | – | – |
| lead | claude-haiku-4-5 | medium | 1 | 1626k | 0 | – | – | – | – | – |
| lead | claude-opus-4-5 | low | 1 | 895k | 0 | – | – | – | – | – |
| lead | claude-opus-4-5 | medium | 1 | 167k | 0 | – | – | – | – | – |
| lead | claude-sonnet-4-5 | ? | 1 | 1130k | 0 | – | – | – | – | – |
| lead | claude-sonnet-4-5 | high | 1 | 4061k | 0 | – | – | – | – | – |
| merger |  | medium | 1 | 4917k | 0 | – | – | – | – | – |
| merger | ? | ? | 1 | 1302k | 0 | – | – | – | – | – |
| merger | claude-opus-4-5 | high | 1 | 1642k | 0 | – | – | – | – | – |
| merger | claude-sonnet-4-5 | ? | 1 | 3097k | 0 | – | – | – | – | – |
| merger | claude-sonnet-4-5 | low | 1 | 2321k | 0 | – | – | – | – | – |
| subagent |  | medium | 1 | 2051k | 0 | – | – | – | – | – |
| subagent | ? | ? | 1 | 3725k | 0 | – | – | – | – | – |
| subagent | claude-haiku-4-5 | ? | 1 | 2465k | 1 | 2465k | $0.08 | – | – | 100% (1) |
| subagent | claude-haiku-4-5 | low | 1 | 3040k | 0 | – | – | – | – | – |
| subagent | claude-haiku-4-5 | medium | 1 | 2563k | 0 | – | – | – | – | – |
| subagent | claude-sonnet-4-5 | medium | 1 | 489k | 0 | – | – | – | – | – |

Escalations: sonnet-high → opus-high 1 of 4 tickets (25%); sonnet-high → ?-high 2 of 4 tickets (50%); unlabelled → opus-high: 1; unlabelled → ?: 1.

## By reviewer

Reviews by tier, pool, model and effort (E32, E33), then each tier as a whole. Downstream, for branches whose last review was clean: the first CI run after it failed, and (for the same row a week earlier, whose week has passed) a fix touched its files within 7 days; escalations per ticket reviewed. Tier ? is before review-diet.

| tier | pool | model | effort | reviews | tokens per review (median) | blocking per r1 (n) | r2+ clean (n) | first CI failed after clean (n) | fixed within 7 days (n) | escalations (n) |
|---|---|---|---|---|---|---|---|---|---|---|
| ? | agy-gemini | ? | ? | 2 | – | 4.0 (1) | 0% (1) | – | – | 0% (2) |
| ? | agy-gemini | gemini-3-pro | medium | 1 | – | – | 100% (1) | – | – | 0% (1) |
| ? | agy-gemini | gpt-5.2-codex | medium | 1 | 362k | 3.0 (1) | – | – | – | 0% (1) |
| ? | claude | ? | ? | 1 | 547k | – | 0% (1) | – | – | 0% (1) |
| ? | claude | claude-opus-4-5 | ? | 1 | – | 2.0 (1) | – | – | – | 0% (1) |
| ? | claude | claude-opus-4-5 | high | 1 | 367k | – | 0% (1) | – | – | – |
| ? | claude | gpt-5.2-codex | ? | 1 | 73k | 0.0 (1) | – | – | – | 0% (1) |
| ? | claude | gpt-5.2-codex | high | 1 | – | – | 100% (1) | – | – | 0% (1) |
| ? | codex | ? | medium | 1 | – | – | 100% (1) | – | – | 0% (1) |
| ? | codex | claude-opus-4-5 | medium | 2 | 1809k | – | 0% (2) | – | – | 0% (2) |
| ? | codex | gemini-3-pro | ? | 1 | – | 1.0 (1) | – | – | – | 0% (1) |
| ? | codex | gemini-3-pro | medium | 1 | – | – | 100% (1) | – | 100% (1) | 0% (1) |
| ? | codex | gpt-5.2-codex | ? | 1 | – | – | 100% (1) | – | – | 0% (1) |
| ? | codex | gpt-5.2-codex | high | 1 | – | – | 100% (1) | – | – | 0% (1) |
| ? | codex | gpt-5.2-codex | medium | 1 | 703k | – | 100% (1) | – | – | 0% (1) |
| hard | agy-gemini | ? | high | 1 | 771k | – | 100% (1) | – | – | 0% (1) |
| hard | agy-gemini | ? | medium | 1 | – | 3.0 (1) | – | – | – | 0% (1) |
| hard | agy-gemini | claude-opus-4-5 | ? | 1 | – | – | 100% (1) | – | – | 0% (1) |
| hard | agy-gemini | gemini-3-pro | medium | 1 | 344k | – | 100% (1) | – | – | 0% (1) |
| hard | agy-gemini | gpt-5.2-codex | high | 1 | 896k | 2.0 (1) | – | – | – | 0% (1) |
| hard | agy-gemini | gpt-5.2-codex | medium | 1 | – | – | 100% (1) | – | – | 0% (1) |
| hard | claude | ? | high | 2 | 591k | – | 50% (2) | – | – | 0% (2) |
| hard | claude | claude-opus-4-5 | ? | 1 | – | – | 0% (1) | – | – | 0% (1) |
| hard | claude | gemini-3-pro | medium | 1 | – | – | 0% (1) | – | – | 0% (1) |
| hard | claude | gpt-5.2-codex | high | 2 | 641k | 3.0 (1) | 0% (1) | – | – | 0% (1) |
| hard | codex | ? | ? | 1 | – | – | – | – | – | 0% (1) |
| hard | codex | ? | medium | 1 | – | – | 0% (1) | – | – | 0% (1) |
| hard | codex | gemini-3-pro | ? | 2 | – | – | 50% (2) | – | – | 0% (1) |
| hard | codex | gemini-3-pro | medium | 1 | – | – | 100% (1) | – | – | 0% (1) |
| hard | codex | gpt-5.2-codex | high | 1 | 223k | 0.0 (1) | – | – | – | – |
| standard | agy-gemini | ? | ? | 1 | 701k | – | 0% (1) | – | – | 0% (1) |
| standard | agy-gemini | ? | high | 1 | – | 5.0 (1) | – | – | – | – |
| standard | agy-gemini | claude-opus-4-5 | high | 1 | 306k | – | 100% (1) | – | – | 0% (1) |
| standard | agy-gemini | claude-opus-4-5 | medium | 1 | – | 0.0 (1) | – | – | – | 0% (1) |
| standard | agy-gemini | gemini-3-pro | medium | 1 | – | 1.0 (1) | – | – | – | 0% (1) |
| standard | agy-gemini | gpt-5.2-codex | medium | 2 | 463k | – | 50% (2) | – | 100% (1) | 0% (2) |
| standard | claude | ? | medium | 2 | 196k | – | 100% (2) | – | – | 0% (2) |
| standard | claude | claude-opus-4-5 | high | 1 | – | – | 0% (1) | – | – | 0% (1) |
| standard | claude | gpt-5.2-codex | medium | 1 | 855k | – | 0% (1) | – | – | 0% (1) |
| standard | codex | ? | high | 1 | – | – | 100% (1) | – | – | 0% (1) |
| standard | codex | ? | medium | 2 | 288k | – | 0% (2) | – | – | 0% (2) |
| standard | codex | claude-opus-4-5 | ? | 3 | 301k | – | 33% (3) | – | – | 0% (3) |
| standard | codex | claude-opus-4-5 | medium | 3 | 382k | 2.5 (2) | 100% (1) | – | – | 0% (3) |
| standard | codex | gemini-3-pro | medium | 2 | – | 1.0 (1) | 100% (1) | – | – | 0% (2) |
| standard | codex | gpt-5.2-codex | high | 1 | 328k | – | 0% (1) | – | – | 0% (1) |
| trivial | agy-gemini | ? | high | 1 | – | 2.0 (1) | – | – | – | 0% (1) |
| trivial | agy-gemini | ? | medium | 2 | 356k | – | 50% (2) | – | – | 0% (2) |
| trivial | agy-gemini | claude-opus-4-5 | high | 1 | 53k | – | 0% (1) | – | – | 0% (1) |
| trivial | agy-gemini | claude-opus-4-5 | medium | 1 | – | – | 100% (1) | – | – | 0% (1) |
| trivial | agy-gemini | gpt-5.2-codex | medium | 1 | – | – | 0% (1) | – | – | 0% (1) |
| trivial | claude | ? | high | 1 | – | 3.0 (1) | – | – | – | 0% (1) |
| trivial | claude | claude-opus-4-5 | ? | 1 | – | – | 100% (1) | – | – | 0% (1) |
| trivial | claude | gemini-3-pro | ? | 1 | – | 0.0 (1) | – | – | – | 0% (1) |
| trivial | codex | ? | high | 1 | – | 3.0 (1) | – | – | – | 0% (1) |
| trivial | codex | claude-opus-4-5 | medium | 1 | 398k | – | 100% (1) | – | – | 0% (1) |
| trivial | codex | gemini-3-pro | ? | 2 | – | – | 100% (2) | – | 100% (1) | 0% (2) |
| trivial | codex | gemini-3-pro | medium | 1 | 220k | – | 0% (1) | – | – | 0% (1) |
| trivial | codex | gpt-5.2-codex | ? | 1 | 478k | 3.0 (1) | – | – | – | 0% (1) |
| ? | all | all | all | 17 | 457k | 2.0 (5) | 58% (12) | – | 100% (1) | 0% (16) |
| hard | all | all | all | 18 | 591k | 2.0 (4) | 54% (13) | – | – | 0% (14) |
| standard | all | all | all | 23 | 382k | 2.0 (6) | 47% (17) | – | 100% (1) | 0% (22) |
| trivial | all | all | all | 15 | 356k | 2.2 (5) | 60% (10) | – | 100% (2) | 0% (15) |

## By harness version

Sessions grouped by the newest DotFiles harness commit when they started (uncommitted edits count as the commit before).

| harness | change | sessions | tool fail | interrupts/attended | r1 clean (reviews) |
|---|---|---|---|---|---|
| ffffff0 |  | 0 | – | – | 100% (1) |
| ? |  | 6 | 0% | – | – (0) |
| eea3d9e | fix(claude): second harness | 12 | 0% | 5.0 | 56% (9) |
| 0000000 |  | 8 | 1% | 6.0 | – (0) |
| f620b7b | feat(skills): first harness | 11 | 1% | 3.0 | 36% (11) |

