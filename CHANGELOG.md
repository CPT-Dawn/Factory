# Changelog

What changes for whoever runs Gantry, called Factory up to 1.1.0, newest first. Versions follow [Semantic Versioning](https://semver.org).

## Unreleased

## [2.1.0] - 2027-01-01

- `[agy] concurrency` in `config.toml` sets how many reviews the built-in `agy-gemini` pool runs at once (default 2), and leaves the default chains, efforts and the 20% reserve as they are.
- A review waits up to 10 minutes for a slot of another vendor's reviewer before it goes to Claude, agy's first and Claude Code last. Before, two running Gemini reviews sent the third to Claude at once, with Gemini's quota left. It still moves on at once when that reviewer is out of quota or its run fails. `gantry status` names each waiting review, what it waits for and when Claude takes it.
- When Gemini (and Codex, while it is on) can't take a review, agy's Claude models review before Claude Code does, as a new pool `agy-claude` with 2 slots and agy's second quota ([ADR 0010](docs/adr/0010-agys-claude-reviews-before-claude-code.md)). Such a review is marked same-vendor like any by Claude. `gantry status` and `gantry quota agy` show both of agy's quotas, and one that is out does not hold the other. An agy backend of your own may run a `claude-*` model; one given both Gemini and Claude models is refused.
- `gantry init` writes three agent-first rules at the top of a repo's section: agents own the code and checks are the proof, one way to do each thing with the old path deleted, and tests whose expected values come from the spec. Run it again in a repo to add them. It keeps the gate and verify the section names.
- A queued CI job books memory only while a runner slot can take it, once `[ci.slots]` in `config.toml` names this PC's slots: each slot's runner name prefix and the labels it serves, as in `"ci-1-" = ["kvm", "small"]`. The largest needs take the free slots first, and running jobs book as before. Two running jobs and two queued behind them held four jobs' memory against stacks. Without the table nothing changes. The daemon reads it within a minute, without a restart.
- A new model's replay that a stop or restart of the daemon cuts short now runs again under the next daemon. Before, `gantry doctor` could say it broke off, and it never ran again by itself.
- A request for several phones now waits when some of them are slow to answer. Before, on a loaded PC, `devlab` could refuse it at once with "one owner may hold at most 1 (maxDevicesPerOwner)", though every phone was ready a moment earlier.
- A release now has a built binary for x86_64 Linux, with a checksum, GitHub's build attestation and the two systemd units `gantry install` needs, so you no longer need a checkout and Rust ([how to install it](https://github.com/CPT-Dawn/Gantry#install)).

## [2.0.0] - 2026-12-31

**Factory is now Gantry.** The command, the daemon, the units, the crates and the `GANTRY_*` variables have the new name. `devlab` keeps its own. With no lease, job, review or wait running, run the new binary's `install --units <folder>` once, from a unit folder that holds `gantry.socket` and `gantry.service`. It moves `~/.config/factory`, `~/.local/state/factory`, `~/.local/share/factory` and the runtime folder to `gantry`, each in one step, and leaves a link at the old path. It refuses while something runs and says what. Run it again if it was stopped.

`factory` stays as a link to `gantry`, and the old variable, file and folder names are read where the new ones are missing. `gantry doctor` names each hook, script and repo that still calls `factory`. A repo's `factory.toml` becomes `gantry.toml`, and its next `gantry init` rewrites the marked sections. DotFiles' `harness/` folder of experiments and scorecards becomes `gantry-records/`; `harness/` is used while it is the only one of the two there.

Delete `[hook] private_addresses` from `config.toml`: commits and pushes are refused while it is there. To turn the guard on, list your private addresses in `~/.local/share/gantry/private-addresses`, one a line, and `chmod 600` it.

Add `Agent` to the `PreToolUse` matcher of `gantry hook pre-tool` in `~/.claude/settings.json`: `Bash|Monitor|REPL|Edit|Write|NotebookEdit|Agent`. `gantry doctor` fails until you do.

### New

- `devlab run` and `acquire` take `--serial` and `--model` to lease the phone they name, and `--api LEVEL` to lease an emulator of that Android API level.
- `devlab check` says which phones have a secure lock, a boot that times out names the journal that says why, and a stack run that never used its phone is told about `--no-device`.
- `devlab each [options] [--jobs N] -- <cmd> ::: <item>...` runs a command once per item on every ready phone at once, each item on a device and slot of its own. It prints a line as each item ends and keeps each one's output in a log.
- `devlab job <name> [--wait <time>] -- <cmd...>` runs a heavy command once the PC has memory for it, and learns what each name needs from its runs. Stacks and emulators wait for memory a running job has yet to take. The machine config's `jobRamMB` is what a name books before its first run, 2048 by default.
- `devlab run --own` and `devlab acquire --own` take a new lease even when the worktree holds one.
- `devlab run` and `devlab exec` give the command `DEVLAB_COMMAND_START`, the epoch second it started, so a deadline need not count the wait in the queue. A value the caller set is kept.
- The machine config's `emulatorGuestMB` sets the memory an emulator's guest has: 2560 by default, which is what every guest had, and 4096 for a 4 GB one.
- `gantry doctor` names each emulator AVD that no slot boots any more: one past `maxEmulators`, or one kept for an API level that went unused for 30 days. It gives the size and the command that deletes it, and deletes none itself.

- `gantry stats report` gives costs as a share of each plan's week, for Claude, Codex and agy alike, with weights fitted to the plan's own usage readings and the error of that fit. `[plan.<harness>]` in `config.toml` takes a monthly `price`, which adds money, and `since`, the day you changed plans (`docs/stats.md`).
- `gantry stats jobs --repo <repo> --since <date>` lists a repo's CI jobs of the last 180 days from the daemon's database, with run, branch, runner, times and conclusion, and asks GitHub nothing. The pre-tool hook names it once to an agent that asks GitHub for the jobs of one run after another.
- The metrics store has a `tickets` table: a row per ticket and role with the setting drawn and run, the tokens by kind, and what the ticket came to (`docs/stats.md`). A fix round's `review` event names the findings the builder disputed, as `disputed`.
- `gantry stats defects` lists the fixes that replaced a ticket's lines. The daemon looks for them once a day by `git blame` and asks Claude's Haiku about those whose ticket drew a trial's setting, at most 20 questions a day. `--reject <pair>` takes one out for good.
- `gantry status` has a `github:` row while the owner's GitHub calls are low or used up, with the local time they come back. `--json` always has the figures, under `github`.
- `gantry review` refuses a ticket's first round that changes a screen when its evidence names no image. A repo names its screens in a `gantry.toml` it commits, as `[review] screens`, and one that names none is never refused. A line `unshown: <why>` with the screen's path counts as an answer (`docs/review-shim.md`).
- The config takes `[[trial]]` entries, each a default and one challenger for a role and a tier. `gantry doctor` names the line of one it refuses.
- `gantry trial pick <owner/repo#12> --role builder --tier <tier>` prints the model and effort to dispatch a ticket with: what it draws from the builder trial of its tier, else the tier's default. The ledger gets one `trial-draw` event per ticket, and each later call prints the same setting. `--clause <name>` keeps a ticket out of trials and logs why.
- `gantry review` draws a ticket's reviewer from the reviewer trial of its tier. The setting drawn leads the chain, round 2 keeps it, and the `review` event names the trial, the setting, its probability and what ran. The ticket's issue has to be the review's spec, as `owner/repo#12`: a review given a file draws nothing and says so.
- `gantry trial report` gives each trial's quality and cost by setting, with intervals that hold however often it is read, and a verdict: cheaper and not clearly worse, clearly worse, clearly better, or not yet, with the tickets still needed. The draws move toward the better setting, `gantry status` and `gantry doctor` say a verdict once, the scorecard has a line for each trial, and `--experiment` prints the entry for the experiment log. `proof_percent` in a `[[trial]]` sets how certain a verdict has to be: 95 by default, 99 at hard.
- `gantry review --eval --setting <pool:model:effort>` runs that one setting, with no fallback. `gantry review --json` carries `tokens` and `duration_s`.
- The pre-tool hook refuses a `git push` that turns the pre-push hook off, with `--no-verify` or with `git -c core.hooksPath=…`, in a REPL script too. The refusal says to give the push its time and to report a hook that fails for a reason outside the work.
- `[stats.renamed]` in `config.toml` names a renamed repo's old name and the one it has now (`OldApp = "App"`), so `gantry stats defects` and the trials count the reviews logged under the old one without a link in `~/Kode`.

### Changed

- Room sets less memory aside that nobody takes. A lease has a stack booked only from when it asks for one, with `--stack` or `devlab stack up`, until `devlab stack down`. A `devlab job` that has run for 10 minutes holds back at most twice the most memory it has held, and at least a quarter of its booking (ADR 0009).
- `devlab status` adds the room left to its memory line while memory is set aside, with what is set aside for whom, and `--json` gives it as `room`.
- Nothing runs at max effort. A review chain, a `[[review.backend]]` or a `[[trial]]` that names it is refused with its line, the pre-tool hook refuses an `Agent` call with `effort: "max"`, and `gantry doctor` fails an agent definition or a skill whose front matter names it. The effort you pick for your own session is left alone.
- An emulator that starts in a slot whose last one is still ending waits for it. It failed with "was already loaded".
- The daemon asks GitHub nothing while a rate limit holds, across restarts too, and then goes on. A `gantry wait ci` lives through it instead of failing after three reads. With under 1,000 of the hour's 5,000 calls left, only the waits on CI keep their pace.
- The daily prune removes a worktree under `~/.herdr/worktrees` a day after its last use, once its work is merged, it has no uncommitted change or untracked file, and no process or lease uses it. **The files git ignores in it go too.** The `prune` event names each one. `gantry doctor` also reports a worktree with a detached HEAD that is left over.
- Completed CI jobs and usage-window readings are kept for 180 days. They were kept for 7 and 90.
- The daily prune no longer takes a `.txt`, `.log` or `.jsonl` file early for its size: it stays as long as the rest of its entry. A `device-logcat.txt` still goes after `big_file_days`.
- An emulator's AVD follows the machine config when it next starts. Another `emulatorGuestMB` keeps its data and costs one cold boot. **Another `emulatorImage` makes the AVD anew, and every app, login and file on it is gone.** An AVD kept for an API level is made anew the same way when a better image of its level is installed. Every AVD from before this version boots cold once.
- Room books 4608 MB for an emulator that boots, its guest and 2048 MB on the host. It booked 3072 MB, and two emulators at once held 8.2 to 9.0 GB. An emulator now waits for 1536 MB more to be free. Set `emulatorRamMB` to book another amount, and remove it, or raise it, if you give the guest more memory.
- The private-address guard reads its list from `~/.local/share/gantry/private-addresses`, outside git, and `gantry doctor` says how many addresses it holds. A session in a worktree can't edit that file.
- The guard checks what a commit or push really adds, binary files, messages, authors, committers and annotated tags included, and matches an address only as a whole. Its refusal names the repo and the file and line or the commit.
- The guard reads the commits and pushes of a REPL script too, and the npm, `pkill -f` and `killall` rules read its `$` calls. A REPL push from a folder the hook cannot work out is refused: write the folder out, as in `git -C <path> push`.
- A private-address list that is a link to nothing, or no plain file, refuses every commit and push. It turned the guard off, or held the hook.
- Room counts CI's memory once, in what jobs can't give back. A CI job's need no longer includes its page cache, a job on the VPS (`[ci] vps_runners`) books nothing on this PC, and what running jobs hold already is not set aside again. A need is learned by job name, not by class, from the `ci-job-end` events the CI runner logs: `gantry log ci-job-end repo=<owner/name> job=<name> held_mb=<MB>`. The daemon no longer measures jobs itself, `gantry status --json` drops `lab.needs.measuring`, and a CI need names its `job`, not its `class`.
- One owner may lease every phone while no other owner waits for one. Set `maxDevicesPerOwner` to keep a fixed cap.
- A phone lease adds far less to a command. The lab reads a phone in one adb call instead of five, looks only at the phones a request can take and at all of those at once, and asks docker once for all the slots. A waiter gets a phone as soon as the last lease is cleaned off it.
- The phone prep turns off Play Protect's scan of apps installed over adb (`verifier_verify_adb_installs 0`), which took about 15 s an install on some phones. It stays off after the lease.
- `devlab` no longer queues for memory when the stack it asks for runs already.
- A review no longer writes `<label>.ledger.json`, review.sh's ledger of the run. A fix round reads the previous head from `.findings.json`, and still reads an old `.ledger.json`.
- Red CI now means that a build or a test on main is broken. A main where only a security check failed (`audit`, `bun audit` or `cargo-deny advisories`) shows as an amber `audit`. One still being checked shows as `running 12m, was green`: how long, and how the last finished check ended. It was `unknown` on the cockpit and `pending` in `gantry status`. `unknown` is left for when GitHub can't be read. The CI chip counts the red mains, or else the audits, or else the running ones. In `gantry status --json` a main's `state` can be `audit`, and a main still checked has `since` and `last`. The cockpit feed stays at version 4, and an older CockPit app shows the new words as they are.
- The daemon reads GitHub over HTTPS itself, with the token `gh auth token` gives it, instead of starting a `gh api` for each read. 20 reads take under 10 ms of CPU instead of 1.5 s. It goes back to `gh api` for a minute when GitHub can't be reached that way.
- An adb call in a lease costs the daemon 2.5 ms of CPU instead of 6. Its end wakes the lab's keeper only while a request is short of a device, and no longer every waiting request and proxy.
- The Docket is read in three GitHub calls a round, however many repos you have. It took one for each repo before, and another for each with open issues.

### Removed

- `gantry lab` keeps only `reserve` and `help`. Every other lab command is `devlab`'s, and `gantry lab status` now exits 2 and says so.
- The review settings `[review] skill`, `steering` and `step_over`, and `when_busy`, `auth` and `reserve` of a `[[review.backend]]`, are gone, and so are the old pool names `agy-claude` and `agy-argon`. A config that still has one is refused by name. A review passes a busy backend for the next with room, as it did by default, and agy always runs on its subscription login.
- `gantry status --json` no longer gives a backend's `when_busy`.

### Fixed

- `gantry doctor` no longer fails a repo for a CSS class or a file ending its instructions quote, such as `.stage` or `.wav`. A dot and one word is a path only when it is a known dotfile or folder, such as `.env` or `.github`.
- The pre-tool hook's hint about a `git push` timeout fits the call. A push from a REPL script with enough time gets none, one with too little gets the `.timeout(…)` advice once, also when a helper or a variable gives the timeout, and never the Bash tool's `run_in_background`. A push that only deletes refs gets none.
- A `gantry wait ci` makes the CI watcher read the repo it waits on, and no longer every repo in `~/Kode`. Each start of a wait had cost about 40 repos at eight `gh` calls each. A repo nothing watches is read once an hour instead, its main too.
- The CI watcher sends every repo's ETags again. It forgot those of each repo a read left out, so that repo's next read was charged in full.
- An emulator that crashes or is stopped gives its place back at once, and one whose config changed starts again. Newer systemd (seen with 262) answers 4 for a unit that is gone, which the lab did not take for ended: the place stayed taken for up to 10 minutes, and a changed AVD failed with "would not stop".
- An emulator no longer stays `booting` with nothing booting it, its memory booked and every waiter behind it, until `gantry.service` restarts. The daemon stops and forgets such an emulator within a minute.
- An emulator that ends while a lease holds it, as one a flow powers off, is no longer booted for another lease. That boot failed with `UNIQUE constraint failed: lease_devices.serial`, exit 77.
- A leased phone that a loose cable drops off adb keeps its lease when it is back within 10 s. Its reverses are put back, the run does not end in exit 76, and no notification is sent.
- A phone whose shell hangs no longer holds up the lease of another phone.
- A stack that comes up while another request is looked at counts in room. Two stacks could start where memory had room for one.
- A request for several phones right after one was plugged in waits for the first look at it. It was refused at once with exit 75.
- A waiting `devlab reserve` outlives a daemon restart and queues again. It used to hold the restart up for 10 s and then fail.
- With no `emulatorImage`, a new emulator is made from the highest released Android level. A level such as `android-37.0` counted as 0. Among the images of one level, `google_apis` now comes first and those with 16 KB memory pages come after the Play Store ones. `--api` picks its image in the same order.
- `gantry wait ci --branch` waits on the right branch when its name has a `#`. It answered for the branch named by the part before the `#`.
- A session keeps its repo in the metrics store after its worktree is deleted.
- The scorecard no longer counts light and spec reviews as extra tickets, puts each review in the row of the harness it ran on, and counts a phone that was not ready since before the window. Those rows can't be compared with older scorecards.
- `gantry stats report` refuses an empty window and a week that does not exist.
- A review records the commit its diff holds. A commit made while the review is prepared waits for the next round, and a touched doc is carried as committed, not as the working tree has it.
- A review goes on to the next vendor when one hits its limit after a daemon restart.
- A fix round keeps findings on files with non-ASCII names, and on every file when git's `diff.noprefix` or `diff.mnemonicPrefix` is set.
- A pool whose models are all spent cools down again instead of running its first model without end.
- A finding that quotes a Markdown fence no longer cuts the findings ledger short, and an old finding returned without a status counts once.
- The event of a failed review names the reviewer that failed, not one passed over after it.
- An agy usage answer that can't be read is asked again by the next review.
- SIGTERM, SIGINT or SIGHUP to `gantry review` ends its reviewer too.
- A stats pass and the CI watcher read each checkout's own repository when they inherited a git hook's `GIT_DIR`.
- `gantry wait` refuses a `--timeout` over ten years. A huge one used to crash it.
- A bare `~` as a `[stats]` path in the config means the home directory, as `~/` does.
- `gantry stats digest` lists and counts the errors `gantry stats errors` does, each with its class, the ones inside REPL scripts and subagents included. It said 0 for a session with hundreds. It also lists the messages you sent while a turn ran, with their time.

## [1.1.0] - 2026-12-22

Run `factory install`, then add `Monitor` to the `PreToolUse` matcher in `~/.claude/settings.json`: `Bash|Monitor|REPL|Edit|Write|NotebookEdit`. `factory doctor` says so when a tool is missing from it.

### New

- The daily prune deletes a local branch a day after its last use, once `origin/main` has its commits, no worktree has it checked out and no open pull request needs it. The `prune` event names each one with its commit.
- `factory doctor` names the branches of squash-merged and closed pull requests, with the command that deletes them.

### Changed

- The guards of `factory hook pre-tool` also read `Monitor` commands, here-documents fed to a shell, wrappers named by their path (`/usr/bin/env`) and `"$(…)"`.
- A report sent back for its length is told what it must keep: every change, and anything that failed, was assumed or was not checked.
- The Claude stand-in reviewer is told that its Bash only reads, and what to judge by when no review skill is installed.
- The note on a large result counts only the text the model read.

## [1.0.0] - 2026-12-22

The first tagged release, and the first one made for Opus 5.6 and Sonnet 5.6. Run `factory install`, then wire the two new hooks in `~/.claude/settings.json` as [docs/commands.md](docs/commands.md) says.

### New

- `factory recall <pattern>` searches a session's own log for what a compaction's summary dropped. `--owner` prints the messages you typed, word for word.
- `factory hook after-compact` puts your messages back in front of the agent after a compaction.
- `factory hook permission-request` answers the approval dialogs Claude Code opens even with permission prompts off. It refuses the command and says how to write it, so no session waits for someone to click.
- `factory review --eval` runs a review that no number counts, to test the reviewer on work whose outcome is known.
- `factory prune --dry-run` lists what the daily prune would remove.
- `factory doctor` checks the setup agents run on, from hooks and skills to a red main and a full disk, and says how to fix what it finds. The daemon runs it each day after 09:00 and notifies you when a check starts to fail.

### Changed

- A review judges a change by the standards of its base commit, so a change can't soften the rules it is judged by.
- The Claude stand-in reviewer can only read. It loads no settings, hooks, CLAUDE.md or MCP servers, and it reads the same steering file as Codex. One small review took 79,082 tokens this way and 123,132 the old way, one run each.
- A reviewer that refuses is passed over like one that fails, and a review's event names the model that answered.
- `factory stats` prices each request as the model that answered it, and tells a command that answers no (`grep -q`, `git diff --quiet`) or a script's check for a missing file from a failure. The same 7 days read 1,116 failures where they read 2,662.
- The daily prune also removes logs, builds and screenshots larger than 1 MB from `notes` and `scratch` once they are a week old.
- `factory hook pre-tool` refuses a recursive `rm` under a variable that may be empty, and 1Password's `op` from a subagent or a worktree, where nobody sees its approval prompt.

### Removed

- The hook's guards that guessed which spelling of a command would open an approval dialog. `permission-request` answers the dialog itself.

[2.1.0]: https://github.com/CPT-Dawn/Gantry/releases/tag/v2.1.0
[2.0.0]: https://github.com/CPT-Dawn/Gantry/releases/tag/v2.0.0
[1.1.0]: https://github.com/CPT-Dawn/Gantry/releases/tag/v1.1.0
[1.0.0]: https://github.com/CPT-Dawn/Gantry/releases/tag/v1.0.0
