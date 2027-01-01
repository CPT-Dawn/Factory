# Gantry

The setup on one Linux workstation: it runs coding agents unattended, paces them against their plans' allowances, and lends them the PC's phones, emulators and local stacks.

## Language

### Usage

**Harness**:
An agent CLI Gantry runs work through, each mainly for one vendor's models: Claude Code for Claude, Codex for GPT, agy for Gemini, and for Claude when Gemini can't review (ADR 0010).
_Avoid_: model, tool, agent (for the CLI itself)

**Usage window**:
One rolling allowance of a harness's plan, such as its 5-hour or its weekly window, with a share used and a reset time.
_Avoid_: usage pool, limit, bucket

**Quota**:
A harness's standing across its usage windows: available, held, or cooling after a refusal.
_Avoid_: usage pool, limit, credits

**Plan share**:
What tokens cost, as the percent of their plan's week they take: the one unit costs are compared in across harnesses.
_Avoid_: weighted tokens, quota cost

### Lab

**Lab**:
This PC's phones, emulators and local stack slots, which Gantry lends to one holder at a time.
_Avoid_: devices, devlab (that is the command)

**Lease**:
One holder's claim on devices, a stack slot or both, held until it is released or its holder exits. An agent's calls from one worktree share one.
_Avoid_: lock, booking, reservation

**Own lease**:
A lease beside the one an agent's calls from a worktree share, made with `--own`. Only the calls that run inside it, or that name it by id, find it.
_Avoid_: private lease, second lease, exclusive lease

**Item**:
One of the things `devlab each` runs its command for, such as one test flow, each on an own lease.
_Avoid_: job, task, shard

**Job**:
A heavy command run under a name by `devlab job`, which waits for the memory that name is known to need. Where CI's are near, a "lab job".
_Avoid_: build, task, run

**Readiness**:
Whether a plugged-in phone can run unattended: ready, locked, asleep, stay-awake off, battery faked (a test's `dumpsys battery` fake left on), unauthorized, offline, or USB debugging off.
_Avoid_: phone state, health

**Reserved device**:
A device plugged into this PC that the lab never touches, named by its adb serial in the machine config's `reservedDevices`: it isn't listed, lent, prepped or probed, counts toward no per-owner cap and raises no USB debugging alert. The CockPit's tablet is one. Unrelated to a stack slot's reservation.
_Avoid_: blocked device, ignored device, excluded phone

**CI headroom**:
What the CI runners' systemd slice, the one the machine config's `ciSlice` names, may still grow by: its `memory.max` less the anonymous and shared memory it holds, cut to what the CI booking adds on top of that while the watched CI is known. With no `ciSlice` it is the CI booking itself while self-hosted runners are watched (`[ci] expected` above 0, or a self-hosted job seen that is not on the VPS), and `gantry status` and the cockpit's Systems show the slice missing; with none watched it is 0. A grant counts only the memory free after it, so idle CI holds none against stacks.
_Avoid_: CI reserve, runner memory

**CI booking**:
What the watched CI's jobs queued or running book: each self-hosted job the learned need of its name in its repo, or its class's default until one is measured, a job on GitHub's runners or running on the VPS nothing. With `[ci.slots]` set, a queued job books only while a runner slot that serves its labels is free, one job a slot and the largest needs first. Unknown while a watched repo has never answered or its latest read failed, and then the CI headroom stays whole.
_Avoid_: CI reserve, CI floor

**Room**:
What memory one more claim may still use: `MemAvailable` less every promise not yet in use, namely CI jobs' bookings, stacks asked for and granted but not yet up, and what running jobs have yet to take. Below 0 when more is promised than there is. A stack, an emulator or a job is let in only while room less its need stays above the host floor.
_Avoid_: free memory, n

**Learned need**:
What one more stack, CI job or lab job is expected to use, learned from the peaks of recent ones of its kind in the same repo, either job's without its page cache, so a claim books what such work really uses rather than a fixed guess.
_Avoid_: stackRamMB, cap

**Host floor**:
The memory room never lends out, so the desktop and the daemon stay responsive however full Gantry runs.
_Avoid_: kvm floor, reserve

### Trials

**Setting**:
A harness, a model and an effort, written `harness:model:effort`. A review chain's step names a pool in the harness's place.
_Avoid_: arm, variant, configuration

**Default**:
The setting a role and tier runs outside a trial. Only the owner changes it.
_Avoid_: baseline, control

**Trial**:
A default and one challenger, for one role (builder or reviewer) and one tier (hard or standard), compared on real tickets. One runs per role and tier at a time. The share of tickets each setting gets moves with the evidence, and neither falls under the trial's lowest share.
_Avoid_: experiment (an entry of the experiment log), A/B test

**Draw**:
Which of a trial's two settings a ticket runs on, with the probability it had to get it. The ticket's key, the trial and the share decide it, so the same ticket draws the same while they stand, and a builder keeps its ticket's first draw after they change. A ticket on work the trials keep out, such as money or access rules, draws nothing.
_Avoid_: assignment, roll, pick

**Outcome**:
What a ticket or a review came to: its cost, first-round blocking findings, findings disputed, rounds, escalations, CI failures, and defects found later.
_Avoid_: result, score

**Verdict**:
What a trial's outcomes say of its two settings: cheaper and not clearly worse, clearly worse, clearly better, or not yet. It recommends a setting, and only the owner changes the default.
_Avoid_: winner, conclusion

**Case set**:
Finished tickets of a private repo whose outcome is known: each has a defect that a later fix proved, or is clean. It stays in the private folder the config names.
_Avoid_: benchmark, eval set

**Replay**:
The one run of a new model over the case set, before it touches real work. It passes when it is not clearly worse than the default there, and is then offered as a challenger.
_Avoid_: benchmark, eval

### Display

**Cockpit feed**:
The one document Gantry gives the CockPit, the owner's at-a-glance display: what is up or down, the harnesses' quotas, the work in counts, the repos whose CI is not green, and the Docket. It names no holder, slot owner or waiter. The machine's load is the CockPit's own to show, and stays on the agent surface.
_Avoid_: bar feed, status feed

**Audit**:
The state of a main where only security checks failed: a security notice about a package, and no broken build or test. A security check is a GitHub Actions job named exactly `audit`, `bun audit` or `cargo-deny advisories`, or any job of a workflow named exactly `bun audit`. A check of any other name counts as a build or a test, so its failure is red (`is_security` in `crates/gantry-core/src/ci.rs`). Main is otherwise red, running (a check is still going and none failed), green, or unknown (GitHub can't be read, or has not answered yet).
_Avoid_: security red, soft red

**Docket**:
The owner's open issues and PRs across all their GitHub repos except archived ones and forks, in counts only: Yours (to triage, to build, to review), Agents' (waiting, in progress), Parked, and what opened and closed today. Agents' in progress reads 0 since the lead layer retired (ADR 0008), and every open PR that is not a draft is Yours to review. Gantry reads it from GitHub every 5 minutes.
_Avoid_: backlog, inbox

**Agent surface**:
What Gantry tells agents and its own tuning: every wait, holder, slot and measured need, in full detail.
_Avoid_: status feed, cockpit feed
