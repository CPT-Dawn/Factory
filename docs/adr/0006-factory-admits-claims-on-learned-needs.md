# The factory admits claims on learned needs

The goal is maximum throughput: the factory should use the whole machine. So the factory admits every claim on memory itself, whether a stack or an emulator, with one rule: the claim goes ahead while room less its need stays at or above the host floor. A stack's need, and what a CI job books, is learned: the 90th-percentile peak of the last 20 measured ones of the same kind in the same repo, or a default while none was measured. Before this, stack grants checked a different sum from room, a kvm job was counted twice (an 8 GB booking plus a 9.5 GB floor), and fixed guesses left memory idle while work waited.

## Considered Options

- **Keep fixed per-claim sizes.** Rejected: they either waste memory, since most claims use far less than their guess, or overcommit on heavy ones.
- **Need from the median, or from the highest peak seen.** Rejected: the median gets OOM kills on heavier work, and the highest peak leaves memory idle. p90 is the chosen balance.

## Consequences

- A stack past its learned need is not throttled. When room falls below the host floor, new claims wait.
- CPU isn't a gate: `factory.slice` gets a lower `CPUWeight` than the desktop, so contention slows work down without refusing it.
- Leads were admitted by the same rule, each in a systemd scope of its own, until the lead layer retired (ADR 0008).
