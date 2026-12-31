# Heavy jobs book their learned need

ADR 0006 has the factory admit every claim on memory, but a build or a full test run made none: two that needed 5 GB each could start at once beside a stack, and the PC ran out. `devlab job <name> -- <cmd...>` makes such a command a claim under the same rule. It goes ahead while room less its need stays at or above the host floor. Its need is learned as ADR 0006 says, from the last 20 runs of that name in that repo.

There is no separate measuring mode. A name's first run books the default (`jobRamMB` in the machine config, 2048 MB) and is measured like every other, so the second run already books what the first one held.

While a job runs, room counts what its need leaves over what it holds now, since what it holds is already off `MemAvailable`. The daemon reads that once a second from the systemd scope the command runs in, as anonymous plus shared memory, and keeps the most it saw.

A job that stays far below its need gives most of the rest back (#391). For its first 10 minutes it books its whole need. After that it books twice the most it was seen to hold, never more than its need and never less than a quarter of it. One that grows after all books more again as it grows. Such a job is often one whose containers run under the docker daemon, outside its scope: their memory is off `MemAvailable` already, so the booking counted it twice. Ten minutes leave a build the time to reach its heavy part, and the quarter with the host floor covers one that reaches it later.

## Considered Options

- **A `--measure` mode that books nothing.** Rejected: someone has to run it first, and a run that books nothing takes memory the lab's other claims were promised.
- **Measuring the process tree from `/proc`.** Rejected: a process that leaves the tree, such as a build daemon, is neither counted nor stopped, and shared memory counts once per process. A scope holds every process whatever it does, and the kernel counts it.
- **The scope's `memory.peak`.** Rejected for ADR 0006's reason: it counts page cache, which the kernel gives back.

## Consequences

- A job waits in the one queue, by age, among the claims on memory. A waiting job holds back later claims on memory, so small ones can't starve it, and lets a request that claims none go first. A stack or an emulator that waits for memory alone does the same for a request for phones without a stack, which leaves it the phones and the slot it asks for (#374). A lease has no stack set aside in room until it asks for one, nor once it took its stack down (#391): before, a slot leased for its ports alone held a stack's memory back from everyone. A job in turn waits behind every older request that asks for a stack or may boot an emulator, whether that one waits for memory, waits its turn or has yet to look. It passes one only while that one's last look, made since the lab last changed, found no slot or device for it: such a request takes no memory yet, and holding a job back for it would leave memory idle.
- A caller that holds a lease in its worktree doesn't queue its job behind any of those, since they may wait for what that lease holds, which ends only after the job has run. One that runs a job queues a lease behind those alone that wait for a slot or a device first, since a job holds nothing but memory. Each still waits until room covers its need.
- What a command leaves running in its scope is stopped when it ends. A build daemon that stayed would hold memory nobody booked, and the next build would run in it, outside its own scope, and be measured far too small.
- Every measured run counts, a failed one too, as for a CI job. A job that ends before the daemon's first look leaves no measurement.
- A job inside a job books nothing: the outer one is measured with it, and waiting for memory the outer one holds would never end.
- A job past its need is not throttled. One whose need is more than the PC can ever free waits until `--wait` runs out and exits 75.
- The booking belongs to the `devlab job` process, not to its connection, so a daemon restart keeps a running job's booking and a waiting one's place.
- The CI runner admits its own jobs. Room takes CI's booking off before a job is let in, but nothing holds a CI job back for a running one.
