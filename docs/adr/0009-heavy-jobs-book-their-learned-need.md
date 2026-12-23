# Heavy jobs book their learned need

ADR 0006 has the factory admit every claim on memory, but a build or a full test run made none: two that needed 5 GB each could start at once beside a stack, and the PC ran out. `devlab job <name> -- <cmd...>` makes such a command a claim under the same rule. It goes ahead while room less its need stays at or above the host floor. Its need is learned as ADR 0006 says, from the last 20 runs of that name in that repo.

There is no separate measuring mode. A name's first run books the default (`jobRamMB` in the machine config, 2048 MB) and is measured like every other, so the second run already books what the first one held.

While a job runs, room counts what its need leaves over what it holds now, since what it holds is already off `MemAvailable`. The daemon reads that once a second from the systemd scope the command runs in, as anonymous plus shared memory, and keeps the most it saw.

## Considered Options

- **A `--measure` mode that books nothing.** Rejected: someone has to run it first, and a run that books nothing takes memory the lab's other claims were promised.
- **Measuring the process tree from `/proc`.** Rejected: a process that leaves the tree, such as a build daemon, is neither counted nor stopped, and shared memory counts once per process. A scope holds every process whatever it does, and the kernel counts it.
- **The scope's `memory.peak`.** Rejected for ADR 0006's reason: it counts page cache, which the kernel gives back.

## Consequences

- A job waits in the one queue, by age. A waiting job holds back later claims on memory, so small ones can't starve it, and lets a request that claims none go first. The device queue has the same rule for phones. An owner whose job runs doesn't wait behind another job for a stack or an emulator: its own job may be what asks, and the waiting one may be waiting for that job to end.
- What a command leaves running in its scope is stopped when it ends. A build daemon that stayed would hold memory nobody booked, and the next build would run in it, outside its own scope, and be measured far too small.
- Every measured run counts, a failed one too, as for a CI job. A job that ends before the daemon's first look leaves no measurement.
- A job inside a job books nothing: the outer one is measured with it, and waiting for memory the outer one holds would never end.
- A job past its need is not throttled. One whose need is more than the PC can ever free waits until `--wait` runs out and exits 75.
- The booking belongs to the `devlab job` process, not to its connection, so a daemon restart keeps a running job's booking and a waiting one's place.
- The CI runner admits its own jobs. Room takes CI's booking off before a job is let in, but nothing holds a CI job back for a running one.
