# Gantry scorecard: 2026-11-02 → 2026-11-08

Harness: from before the first `harness-v*` tag.

Compared with 2026-10-26 → 2026-11-01. Nothing was recorded in that window, so every before cell is a dash. 
n is the sample behind a number; under 10 it is marked *low n*: read it as an anecdote, not a trend. A dash means no data yet.

Activity: 8 attended, 9 lead, 5 headless, 14 subagent, 2 codex, 3 agy sessions; 55 reviews.

## Quality

| metric | now | before | change | n | lever |
|---|---|---|---|---|---|
| Reviews clean on round 1 | 58% | – |  | 12 | tdd/implement skills, the repo's CODING_STANDARDS.md and checks |
| Findings per review | 2.3 | – |  | 44 | same; the recurring tags below name the check or rule to add |
| Round-2 reviews still with findings | 54% | – |  | 35 | to-spec/to-tickets (ticket size, clarity) |
| CI runs passing (Dependabot branches apart) | 72% | – |  | 18 | run the CI command locally before push (hook or skill step) |
| Branches whose first CI run failed (Dependabot's apart) | 44% *low n* | – |  | 9 | pre-push hook that matches CI |
| Dependabot branches whose first CI run failed | – | – |  | 0 | dependency bumps that break the build: fix, pin or close the PR |
| Feat commits a week before the window followed by a fix to the same files within 7 days | – | – |  | 0 | review depth, tests at the seam |
| Reverts | 4 | – |  | 30 | review, CI |
| PRs opened that merged | 50% *low n* | – |  | 8 | spec quality, review |

## Efficiency

| metric | now | before | change | n | lever |
|---|---|---|---|---|---|
| Tokens per attended session incl. subagents (median) | 2338k *low n* | – |  | 8 | skill and steering size, tool economy, effort level |
| Tokens per lead session incl. subagents (median) | 2815k *low n* | – |  | 9 | skill and steering size, tool economy, effort level |
| Tokens per headless session incl. subagents (median) | 5012k *low n* | – |  | 4 | skill and steering size, tool economy, effort level |
| API requests per attended session (median) | 218.5 *low n* | – |  | 8 | tool economy (fewer, fuller calls), effort level, subagent fan-out |
| API requests per lead session (median) | 193.0 *low n* | – |  | 9 | tool economy (fewer, fuller calls), effort level, subagent fan-out |
| API requests per headless session (median) | 120.5 *low n* | – |  | 4 | tool economy (fewer, fuller calls), effort level, subagent fan-out |
| Prompt tokens per request (mean) | 18k | – |  | 5216 | skill and steering size, context economy (slices, not whole files), compactions |
| Cost per attended session, list price (median) | $2.64 *low n* | – |  | 8 | the tokens row priced per model: model and effort per role; stable prompts (cache reads are the cheapest tokens) |
| Cost per lead session, list price (median) | $1.44 *low n* | – |  | 9 | the tokens row priced per model: model and effort per role; stable prompts (cache reads are the cheapest tokens) |
| Cost per headless session, list price (median) | $1.21 *low n* | – |  | 4 | the tokens row priced per model: model and effort per role; stable prompts (cache reads are the cheapest tokens) |
| Input served from cache | 92% | – |  | 35 | stable prompts; fewer model switches and compactions |
| Tool calls that failed (harness failures) | 0% | – |  | 5736 | steering files, aliases, CLIs; see recurring errors |
| Red test/check runs per session | 0.4 | – |  | 21 | normal in TDD; a jump means flaky tests or a broken loop |
| Interrupts + rejections per attended session | 4.8 *low n* | – |  | 8 | skill wording, steering files, permissions |
| Prompts per attended session | 13.9 *low n* | – |  | 8 | falls as skills carry more of the work |
| Review duration, minutes (median) | 13.4 | – |  | 42 | Codex model/effort in codex/.codex/config.toml, diff size |
| Codex tokens per review run (median) | 976k *low n* | – |  | 2 | codex/code-review skill size, model_reasoning_effort, diff size |
| agy tokens per review run (median) | 4004k *low n* | – |  | 2 | codex/code-review skill size, the agy chain in gantry's `[review.chains]`, diff size |
| Stand-in answers and judgements (afk) | 2 | – |  | 21 | to-spec/to-tickets, the night wiki |

Costs are Anthropic's list prices, read 2026-12-22 (https://platform.claude.com/docs/en/about-claude/pricing.md). Not in the price table: an unnamed model as Opus 5.6, claude-haiku-4-5 as Haiku 5.5, claude-opus-4-5 as Opus 5.6, claude-sonnet-4-5 as Sonnet 5.6.

## Reliability

| metric | now | before | change | n | lever |
|---|---|---|---|---|---|
| Reviews that failed to run | 6% | – |  | 50 | review.sh, Codex, herdr |
| Reviews the gantry CLI refused (usage, review cap, missing escalation) | 9% | – |  | 55 | the lead's call: flags, `gantry log escalation` before an escalated round, a follow-up issue past the cap |
| Codex commands that failed in reviews | 0% | – |  | 360 | codex/.codex/AGENTS.md, the read-only sandbox, review skill steps |
| Compactions | 25 | – |  | 21 | session length, context cost |
| Lab waits that gave up | 25% | – |  | 12 | gantry lab (E60), devlab.json caps |
| Phone wait, median seconds (granted waits that asked for a phone) | 562.0 *low n* | – |  | 6 | gantry lab (E60), devlab.json caps |
| Idle device-hours held while someone waited (a lease's idle time spread evenly over its hold) | 0.0 *low n* | – |  | 5 | gantry lab (E60): leases that end with their work, the idle reclaim |
| Reclaims (devices taken from idle leases; n is leases ended) | 2 *low n* | – |  | 7 | gantry lab (E60): the idle reclaim minutes; fewer idle leases, fewer reclaims |
| Phone time not ready, hours (n is the stretches) | 254.3 *low n* | – |  | 4 | gantry lab (E60): phone readiness (stay-awake, unlock), notifications |

## Harness failures by class

permission 6 · gh-not-found 5 · exit-nonzero 4 · edit-mismatch 4 · timeout 4 · aborted 3

Most repeated (drill in with `gantry stats errors --class <class>`):

| class | times | sessions | tool | example |
|---|---|---|---|---|
| permission | 3 | 3 | REPL | Command failed with exit code 1: cargo test --all-targets -- --nocapture and a long tail of text that goes on |
| gh-not-found | 3 | 3 | REPL | short |
| edit-mismatch | 2 | 2 | Bash | error: no such file |
| exit-nonzero | 1 | 1 | Read | error: no such file |
| exit-nonzero | 1 | 1 | REPL | xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx |
| exit-nonzero | 1 | 1 | REPL | Command failed with exit code 1: cargo test --all-targets -- --nocapture and a long tail of text that goes on |
| timeout | 1 | 1 | Bash | short |
| permission | 1 | 1 | Edit | xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx |
| permission | 1 | 1 | Edit | fatal: a \| pipe in it |
| aborted | 1 | 1 | Bash | ünïcödé failure — with dash |
| timeout | 1 | 1 | REPL | Command failed with exit code 1: cargo test --all-targets -- --nocapture and a long tail of text that goes on |
| edit-mismatch | 1 | 1 | Bash | fatal: a \| pipe in it |

## Recurring review findings

A tag seen in 3+ reviews is a candidate for a lint rule or a CODING_STANDARDS.md line.

naming 16 · tests 13 · error-handling 9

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
| attended | ? | high | 1 | 1817k | 0 | – | – | – | – | – |
| attended | ? | low | 1 | 3137k | 0 | – | – | – | – | – |
| attended | ? | medium | 1 | 5118k | 0 | – | – | – | – | – |
| attended | claude-haiku-4-5 | ? | 1 | 1338k | 0 | – | – | – | – | – |
| attended | claude-opus-4-5 | low | 2 | 1686k | 0 | – | – | – | – | – |
| attended | claude-sonnet-4-5 | ? | 1 | 668k | 0 | – | – | – | – | – |
| attended | claude-sonnet-4-5 | high | 1 | 2261k | 0 | – | – | – | – | – |
| Explore | ? | ? | 1 | 4237k | 0 | – | – | – | – | – |
| Explore | claude-haiku-4-5 | ? | 1 | 2629k | 0 | – | – | – | – | – |
| general-purpose | claude-haiku-4-5 | high | 1 | 2288k | 0 | – | – | – | – | – |
| general-purpose | claude-opus-4-5 | high | 1 | 399k | 0 | – | – | – | – | – |
| general-purpose | claude-sonnet-4-5 | ? | 1 | 4822k | 0 | – | – | – | – | – |
| headless | claude-sonnet-4-5 | high | 1 | 4911k | 0 | – | – | – | – | – |
| headless | claude-sonnet-4-5 | low | 1 | 5242k | 0 | – | – | – | – | – |
| headless | claude-sonnet-4-5 | medium | 2 | 3472k | 0 | – | – | – | – | – |
| implementer | ? | ? | 1 | 621k | 0 | – | – | – | – | – |
| implementer | ? | low | 1 | 931k | 0 | – | – | – | – | – |
| implementer | claude-haiku-4-5 | ? | 1 | 4932k | 0 | – | – | – | – | – |
| implementer | claude-sonnet-4-5 | ? | 1 | 1818k | 0 | – | – | – | – | – |
| implementer | claude-sonnet-4-5 | low | 1 | 1091k | 0 | – | – | – | – | – |
| lead |  | ? | 1 | 1493k | 1 | 1493k | $2.46 | – | – | 0% (1) |
| lead |  | high | 2 | 4622k | 0 | – | – | – | – | – |
| lead | ? | ? | 1 | 1710k | 0 | – | – | – | – | – |
| lead | ? | medium | 2 | 2241k | 0 | – | – | – | – | – |
| lead | claude-haiku-4-5 | ? | 1 | 1341k | 0 | – | – | – | – | – |
| lead | claude-haiku-4-5 | high | 1 | 2715k | 0 | – | – | – | – | – |
| lead | claude-sonnet-4-5 | low | 1 | 3919k | 0 | – | – | – | – | – |
| merger | claude-haiku-4-5 | high | 1 | 4139k | 0 | – | – | – | – | – |
| merger | claude-sonnet-4-5 | low | 1 | 2976k | 0 | – | – | – | – | – |
| subagent | claude-opus-4-5 | medium | 1 | 1946k | 0 | – | – | – | – | – |
| subagent | claude-sonnet-4-5 | medium | 1 | 4432k | 0 | – | – | – | – | – |

Escalations: sonnet-high → ?-high 1 of 2 tickets (50%); sonnet-high → opus-high 1 of 2 tickets (50%).

## By reviewer

Reviews by tier, pool, model and effort (E32, E33), then each tier as a whole. Downstream, for branches whose last review was clean: the first CI run after it failed, and (for the same row a week earlier, whose week has passed) a fix touched its files within 7 days; escalations per ticket reviewed. Tier ? is before review-diet.

| tier | pool | model | effort | reviews | tokens per review (median) | blocking per r1 (n) | r2+ clean (n) | first CI failed after clean (n) | fixed within 7 days (n) | escalations (n) |
|---|---|---|---|---|---|---|---|---|---|---|
| ? | agy-gemini | ? | ? | 1 | – | – | 100% (1) | – | – | 0% (1) |
| ? | agy-gemini | ? | medium | 2 | 156k | – | 100% (2) | – | – | 0% (2) |
| ? | agy-gemini | claude-opus-4-5 | medium | 1 | – | – | 100% (1) | 0% (1) | – | 0% (1) |
| ? | agy-gemini | gemini-3-pro | high | 1 | – | – | 0% (1) | – | – | 0% (1) |
| ? | agy-gemini | gemini-3-pro | medium | 1 | 353k | – | 0% (1) | – | – | 0% (1) |
| ? | agy-gemini | gpt-5.2-codex | ? | 1 | 373k | – | 100% (1) | – | – | 0% (1) |
| ? | agy-gemini | gpt-5.2-codex | high | 1 | 242k | 2.0 (1) | – | – | – | 0% (1) |
| ? | claude | gemini-3-pro | ? | 1 | – | 0.0 (1) | – | – | – | 0% (1) |
| ? | codex | ? | ? | 1 | – | – | – | – | – | 0% (1) |
| ? | codex | claude-opus-4-5 | medium | 1 | 146k | – | 0% (1) | – | – | 0% (1) |
| ? | codex | gemini-3-pro | ? | 1 | 674k | – | 100% (1) | – | – | 0% (1) |
| ? | codex | gemini-3-pro | high | 1 | – | 1.0 (1) | – | – | – | 0% (1) |
| ? | codex | gpt-5.2-codex | ? | 1 | 324k | – | 0% (1) | – | – | 0% (1) |
| ? | codex | gpt-5.2-codex | high | 1 | 654k | – | 0% (1) | – | – | 0% (1) |
| hard | agy-gemini | claude-opus-4-5 | high | 1 | – | – | 100% (1) | 0% (1) | – | 0% (1) |
| hard | agy-gemini | gemini-3-pro | high | 1 | – | – | 100% (1) | – | – | 0% (1) |
| hard | agy-gemini | gemini-3-pro | medium | 1 | – | – | 0% (1) | – | – | 0% (1) |
| hard | claude | claude-opus-4-5 | ? | 1 | – | 1.0 (1) | – | – | – | 0% (1) |
| hard | claude | gemini-3-pro | medium | 1 | – | – | 0% (1) | – | – | 0% (1) |
| hard | codex | gemini-3-pro | ? | 1 | – | – | 100% (1) | 0% (1) | – | 0% (1) |
| hard | codex | gemini-3-pro | high | 1 | – | – | 100% (1) | – | – | 0% (1) |
| hard | codex | gpt-5.2-codex | ? | 1 | – | – | 0% (1) | – | – | 0% (1) |
| hard | codex | gpt-5.2-codex | high | 1 | – | – | 100% (1) | – | – | 0% (1) |
| standard | agy-gemini | ? | ? | 1 | 742k | – | 100% (1) | – | – | 0% (1) |
| standard | agy-gemini | ? | medium | 2 | – | – | 50% (2) | – | – | 0% (1) |
| standard | agy-gemini | gemini-3-pro | ? | 1 | – | – | 0% (1) | – | – | 0% (1) |
| standard | agy-gemini | gemini-3-pro | medium | 1 | 734k | 2.0 (1) | – | – | – | 0% (1) |
| standard | agy-gemini | gpt-5.2-codex | medium | 1 | 409k | – | 100% (1) | 0% (1) | – | 0% (1) |
| standard | claude | ? | high | 1 | – | – | 0% (1) | – | – | 0% (1) |
| standard | claude | claude-opus-4-5 | medium | 1 | – | 3.0 (1) | – | – | – | 0% (1) |
| standard | codex | ? | medium | 2 | 896k | 3.0 (1) | 100% (1) | – | – | 0% (2) |
| standard | codex | claude-opus-4-5 | ? | 1 | – | 3.0 (1) | – | – | – | 0% (1) |
| standard | codex | claude-opus-4-5 | medium | 1 | – | – | 0% (1) | – | – | 0% (1) |
| standard | codex | gemini-3-pro | medium | 1 | – | – | 100% (1) | – | – | 0% (1) |
| standard | codex | gpt-5.2-codex | ? | 1 | 586k | – | 0% (1) | – | – | 0% (1) |
| trivial | agy-gemini | gemini-3-pro | ? | 1 | – | 2.0 (1) | – | – | – | 0% (1) |
| trivial | agy-gemini | gpt-5.2-codex | ? | 1 | – | – | 0% (1) | – | – | 0% (1) |
| trivial | claude | ? | high | 2 | – | 2.0 (1) | 0% (1) | – | – | 0% (2) |
| trivial | claude | ? | medium | 1 | – | – | 0% (1) | – | – | 0% (1) |
| trivial | claude | claude-opus-4-5 | high | 1 | – | 0.0 (1) | – | – | – | 0% (1) |
| trivial | codex | gemini-3-pro | medium | 2 | – | – | 0% (2) | – | – | 0% (2) |
| trivial | codex | gpt-5.2-codex | medium | 1 | – | – | 0% (1) | – | – | 0% (1) |
| ? | all | all | all | 15 | 324k | 1.0 (3) | 55% (11) | 0% (1) | – | 0% (15) |
| hard | all | all | all | 9 | – | 1.0 (1) | 63% (8) | 0% (2) | – | 0% (9) |
| standard | all | all | all | 14 | 734k | 2.8 (4) | 50% (10) | 0% (1) | – | 0% (13) |
| trivial | all | all | all | 9 | – | 1.3 (3) | 0% (6) | – | – | 0% (9) |

## By harness version

Sessions grouped by the newest DotFiles harness commit when they started (uncommitted edits count as the commit before).

| harness | change | sessions | tool fail | interrupts/attended | r1 clean (reviews) |
|---|---|---|---|---|---|
| ffffff0 |  | 0 | – | – | 100% (2) |
| f620b7b | feat(skills): first harness | 8 | 1% | 4.3 | 33% (6) |
| 0000000 |  | 3 | 1% | – | – (0) |
| ? |  | 7 | 0% | 5.0 | 100% (2) |
| eea3d9e | fix(claude): second harness | 17 | 0% | 5.0 | 50% (2) |

