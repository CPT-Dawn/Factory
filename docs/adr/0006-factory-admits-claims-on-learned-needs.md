# The factory admits claims on learned needs, with no cap on leads

The goal is maximum throughput: the factory should use the whole machine. So the factory admits every claim on memory itself, whether a lead, a stack or an emulator, with one rule: the claim goes ahead while room less its learned need stays above the host floor. A learned need is the 90th-percentile peak of the last 20 measured claims of the same kind in the same repo (4 GB for a lead with no history). Each lead runs in its own systemd scope under `factory-leads.slice`, so its peak covers everything it starts. Before this, the only lead gate was text in the chief-of-staff skill (3 leads, 4 GB each), stack grants checked a different sum from room, a kvm job was counted twice (an 8 GB booking plus a 9.5 GB floor), and fixed guesses left memory idle while work waited.

## Considered Options

- **Keep a fixed lead cap and fixed per-claim sizes.** Rejected: it either wastes memory (most leads use far less than their guess) or overcommits on heavy ones, and the cap was a number in a skill that nothing enforced.
- **Need from the median, or from the highest peak seen.** Rejected: the median gets OOM kills on heavier work, and the highest peak leaves memory idle. p90 is the chosen balance.
- **Sum lead process trees' RSS instead of using cgroups.** Rejected: it misses children that re-parent and shared pages, and gives the kernel no unit to pick a victim from.

## Consequences

- A lead past its learned need is not throttled. When room falls below the host floor, new claims wait. When memory pressure is sustained, systemd-oomd kills the largest scope in `factory-leads.slice`, and the factory notifies the owner.
- CPU isn't a gate: the lead slice gets a lower `CPUWeight` than the desktop, so contention slows work down without refusing it.
- `factory lead spawn` exits 75 when there is no room, and the skills only call it.
- Amended 2026-12-12 (#298): the owner can still choose to run a lead over room. `factory lead spawn --force` skips only the room check; the lead is promised its need like any other, and its `lead-start` says `forced=true` with the room it overrode, so stats can tell what forced leads cost. Before this, a forced lead was started by hand and skipped the ledger, the scope and the setup.
