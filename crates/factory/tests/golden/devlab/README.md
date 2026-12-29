# Golden transcripts of devlab

Each `*.golden` file is a scenario played against devlab in a sandbox, and what each devlab call
showed: stdout, stderr and the exit code. They were recorded from the TypeScript devlab;
the Rust one, which replaced it, must reproduce them byte for byte. A change to a transcript is a
change in behaviour, and its commit says so.

Some record behaviour the TypeScript devlab never had: a run stopped by a
signal, or whose command a signal ended, says so on stderr (#24): `slots-run-stopped-queued`,
`slots-run-stopped-running`, `slots-run-killed`, and the two run steps of `slots-run-exit` whose
command kills itself. An exec says the same (#37): `slots-exec-stopped` and the exec step of
`slots-run-exit` whose command kills itself.

Some record behaviour the owner chose to change from the TypeScript devlab (#38): `cli-usage` (other negative waits are refused, and help names the
daemon as the watcher, not a systemd unit), `devices-emulator-failure` (an emulator that fails to boot, exit 77,
gives its lease back: `devlab env` then exits 4) and `slots-release` (`devlab gc` reports only the leases it freed
itself, not those the daemon freed first). `devices-run-lease-end` (#53): a run gives back the
lease it made when its command ends, unless `--keep`, where the TypeScript devlab kept it; `cli-usage`'s
help says so. `devices-settle-lost` (#59): a fresh lease whose phone is unplugged between its
grant and its prep (exit 76) is given back, where the TypeScript devlab kept it: `devlab env` then exits 4.
`devices-lease-status` (#57): `devlab status` and its `--json` show each lease's age, idle time
and running command, and each phone's readiness (#55) where the TypeScript devlab showed `ready`; every
golden with a status step changed with it. `slots-release` (#54): a release names the worktree
of each lease it ends (`released lease 1 (<sandbox>/wt/demo-a)`), where the TypeScript devlab named only
its id; every golden with a release step changed with it. `devices-phone-grant` (#56): only a
ready phone is granted, so the request for the locked one waits, says how many phones are locked
or unauthorized, and gets it once it is unlocked, where the TypeScript devlab granted it at once with a
lock-screen warning. `slots-wait-default` is parity regained: `--wait -1` is the configured
default wait, as in the TypeScript devlab, so the call queues. `cli-usage` (the 2026-11-25 retro):
`release --all-mine` gives back only the caller's leases held from its worktree, and names the
others, since subagents share their lead's owner; `--all-mine --all-worktrees` gives back every
one, as `--all-mine` did; the help says so. `cli-usage`'s help also names what the TypeScript devlab
never had, such as `--own`, `devlab each` and `devlab job`. `slots-queue` (#374): a request that queues
behind another says what that one waits for (`waiting since 0 min for a stack slot`), and `cli-usage`'s help
says which requests pass one that waits for memory.

## Replaying

```sh
cargo test --test cli transcript
cargo test --test cli transcript::slots_
```

Every transcript replays against the built `factory`, linked into the sandbox as `devlab`
(`factory lab`, #14 and #16). A failure names the transcript line, the step, the stream and the first byte that
differs, and shows both outputs. `GOLDEN_RECORD=1` rewrites the transcripts with what the binary showed instead.

Groups: `slots-*` (stack slots, #14; `slots-run-exit` is run and exec passing codes and signals,
#15; `slots-run-stopped-*` and `slots-run-killed` are runs a signal ends, #24;
`slots-exec-stopped` is an exec a signal ends, #37), `devices-*`
(phones and emulators, #16), `cli-*` (usage and help). Every transcript has a test in `tests/cli/devlab_golden.rs`.

## The sandbox

A call runs with a fresh HOME, XDG state, config and runtime dirs inside a temp dir, and a PATH
whose first entry holds fakes of adb, docker, systemctl, systemd-run, avdmanager, supabase, git and
notify-send (`fakes/*.sh`). They play back the state in the sandbox's `world` directory, which
the transcript's world steps change. Nothing reaches a real device, container, unit or devlab
database. `adb track-devices -l` streams `world/devices` and writes what it streamed last to
`world/tracked.<pid>` (and how often it has polled to `world/polled.<pid>`, from before its first
frame); after a `plug` or `unplug` the replay waits until every running stream has
streamed the change, so the daemon's device tracker has seen it before the next call. An
emulator's unit and its adb listing end together, on `systemctl --user stop` or `adb emu kill`.
`systemctl --user show --property=ExecStart --value` shows an active unit's command line with
the `-gpu` its `systemd-run` was given.
The machine config is `machine.json` (one emulator, no memory floor); a worktree whose name
starts with `demo-` holds `project/` (devlab.json and a supabase config), any other is empty.

## Format

One step per line:

- `# ...` and blank lines are notes.
- `$ <owner>@<worktree> <shell>` runs `<shell>` with `sh -c` in worktree `<worktree>`, for
  owner `<owner>` (a live process named `claude`, given to devlab in `DEVLAB_OWNER_PID`).
- `& <tag> <owner>@<worktree> <shell>` starts such a call in the background; `until <tag> <text>`
  waits until its output shows `<text>`; `wait <tag>` waits for it to end; `signal <tag> <sig>`
  sends its process (the shell, or the devlab it `exec`s) `TERM`, `INT`, `HUP` or `KILL`.
- `kill <owner>` ends the owner's process.
- World steps: `plug <serial> <state> [<prop>...]` (adb lists it; plugging again replaces it),
  `unplug <serial>`, `lock <serial>` (its lock screen stays up), `unlock <serial>` (it is unlocked
  again), `stall <serial>` (the emulator
  never finishes booting; for the tests beside the transcripts), `yank <serial>` (the phone is
  unplugged when it is next asked its ABI, as its grant settles), `break <op>` and `mend <op>`
  where `<op>` is `supabase start`, `supabase stop` or `systemd-run`.

After a `$` or `wait` step come the lines it showed: `1> ` per stdout line, `2> ` per stderr
line, `1~ ` or `2~ ` for a last line without a newline, and `? <exit code>`.

What the sandbox cannot fix is normalised: its path shows as `<sandbox>`, owner `a`'s pid as
`claude:<a>`, free memory as `<mem>`, and the seconds in `by SIG<NAME> after <n> s` as `<n>`.

The TypeScript devlab reused the highest lease id once that lease ended; no transcript asks for a lease
after its highest one was released, so ids that only grow replay them too. Slot
ports come from `project/` in the 27000s; a port in use on the machine would move a slot.
Elapsed minutes (`idle 0m`, `for 0m`, `waiting since 0 min`) are recorded as they are: a
scenario runs in seconds, so they stay 0 unless one step takes a minute.
