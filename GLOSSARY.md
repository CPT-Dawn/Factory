# Factory

An agent software factory on one Linux workstation: it runs coding agents unattended, paces them against their plans' allowances, and lends them the PC's phones, emulators and local stacks.

## Language

### Usage

**Harness**:
An agent CLI the factory runs work through: Claude Code, Codex or agy.
_Avoid_: model, tool, agent (for the CLI itself)

**Usage window**:
One rolling allowance of a harness's plan, such as its 5-hour or its weekly window, with a share used and a reset time.
_Avoid_: usage pool, limit, bucket

**Quota**:
A harness's standing across its usage windows: available, held, or cooling after a refusal.
_Avoid_: usage pool, limit, credits

**Quota group**:
One agy model group (Gemini models; Claude and GPT models), which has usage windows of its own.
_Avoid_: tier, bucket

### Lab

**Lab**:
This PC's phones, emulators and local stack slots, which the factory lends to one holder at a time.
_Avoid_: devices, devlab (that is the command)

**Readiness**:
Whether a plugged-in phone can run unattended: ready, locked, asleep, stay-awake off, battery faked (a test's `dumpsys battery` fake left on), unauthorized, offline, or USB debugging off.
_Avoid_: phone state, health

**Reserved device**:
A device plugged into this PC that the lab never touches, named by its adb serial in the machine config's `reservedDevices`: it isn't listed, lent, prepped or probed, counts toward no per-owner cap and raises no USB debugging alert. The CockPit's tablet is one. Unrelated to a stack slot's reservation.
_Avoid_: blocked device, ignored device, excluded phone

**CI headroom**:
What the CI runners' systemd slice may still grow by: its `memory.max` less its `memory.current`, cut to the CI booking while the watched CI is known. A grant counts only the memory free after it, so idle CI holds none against stacks and leads.
_Avoid_: CI reserve, runner memory

**CI booking**:
What the watched CI's jobs queued or running book, by class as ci-guard books them: a kvm job 8 GB, a web job 6 GB, any other self-hosted job 2.5 GB, a job on GitHub's runners nothing. Unknown while a watched repo has never answered or its latest read failed, and then the CI headroom stays whole.
_Avoid_: CI reserve, CI floor

**Room for a lead**:
What `factory status` and the bar say one more lead may use: `MemAvailable` less the CI headroom, the kvm runners' host floor while a kvm job waits or runs, and `stackRamMB` for each stack a project's lease, reservation or queued request will start that doesn't run yet. Below 0 when more is promised than there is.
_Avoid_: free memory, n

### Display

**Bar feed**:
The one document the factory gives an at-a-glance display, Zenith's cockpit or the CockPit, through `factory bar --json`: each harness's quota, the factory's work and the lab at a glance.
_Avoid_: cockpit feed, status feed
