# One vendor per harness, and review starts with agy

Superseded in part by [ADR 0010](0010-agys-claude-reviews-before-claude-code.md): agy also runs Claude, on a quota of its own, before Claude Code does. The rest stands.

Each harness runs one vendor's models: Claude Code runs Claude, Codex runs GPT, and agy runs Gemini only. Every review tier walks agy (Gemini) first, then Codex, then local Claude, and moves on only when a harness's quota is held or cooling, or its run fails or times out. agy's Claude and GPT models were a second route to vendors the owner already has their own harness for. They mixed two quota groups into one harness and let a "second-vendor" review land on the author's own vendor without anyone noticing.

## Consequences

- agy has one quota, and the term "quota group" is retired.
- When the chain falls through to Claude, the review still runs, but its event and report mark it same-vendor.
