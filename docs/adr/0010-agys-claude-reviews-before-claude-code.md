# agy's Claude reviews before Claude Code does

ADR 0007 had agy run Gemini only. The owner reversed that part on 2027-01-01: when Gemini can't take a review, it goes to agy's Claude models, and to Claude Code only after them. agy's subscription has a second quota, `Claude and GPT models`, that was going unused while the stand-in reviews spent the Claude plan the building sessions run on.

The chain of every tier is agy's Gemini (`agy-gemini`), Codex, agy's Claude (`agy-claude`), Claude Code (`claude`). Codex keeps its place, and its steps drop out while `[codex] enabled` is false. Claude Opus high reviews hard and spec work, Sonnet medium standard, Sonnet low trivial, on agy as on Claude Code.

ADR 0007's reason against it was that a review could land on the author's own vendor without anyone noticing. So whose models ran it marks a review, not which harness: a review by agy's Claude has `same_vendor=true` in its event and the same-vendor line in its report, as one by Claude Code has.

The rest of ADR 0007 stands: Gemini reviews first, Codex runs GPT, Claude Code runs Claude, and agy is never asked for a GPT model.

## Consequences

- agy has two quotas, each with its own windows, and each agy pool draws on one of them. One that is out neither holds nor cools the other. A config that gives one agy backend models of both is refused.
- A Gemini pool that is out of quota, held, cooling, kept for hard reviews by the reserve, or whose run failed passes the review on at once. One that is only busy is waited for, and after 10 minutes the review takes agy's Claude, or Claude Code when agy's Claude can't take it: Claude Code is last in every case (#421). It first went to Claude Code from a busy Gemini, which the owner corrected the same day. A review whose agy Claude turns out to be empty or fails goes on to Claude Code without a second wait.
- A model chosen in agy's own settings still has to be Gemini, since no config says it is Claude's.
