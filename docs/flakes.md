# Flakes

Each test that failed once and passed again, and what made it.

## 2027-01-01: lab_speed::two_phones_of_one_lease_are_readied_at_once

- **Symptom**: CI failed with "the second phone waited for the first" in run 52578803141 on 2026-12-29, and in both runs of main on 2027-01-01 (53100750612 and 53102756766). Eight runs of the same code on a branch passed.
- **Cause in CI**: the fake, `hold_call`. Each held call took its number with `mkdir began-N`. CI's image, Ubuntu 26.04, has the uutils coreutils, whose `mkdir` 0.10.0 lets two callers that race both succeed: 1,376 of 4,000 pairs did, and none of 2,000 with GNU's 9.12. The two phones were readied at once, both calls took number 1, and the test waited for a number 2. With that `mkdir` bound over `/usr/bin/mkdir`, 11 of 64 runs failed here, 8 at a time.
- **Fix**: `lab::claim` makes the file with the shell's `set -C`, which one caller alone can do in bash and dash. 128 of 128 runs passed with the same `mkdir`. The two clash checks of `lab_each` use it too: with `mkdir` they could miss a clash.
- **Cause under heavy load**: the code. In a 60% CPU scope, 32 at a time, 18 of 64 runs failed with GNU's `mkdir`. The request was refused with "one owner may hold at most 1 (maxDevicesPerOwner)". A phone that was ready and whose new look takes over 2 s counts as offline until it answers, and the refusal counted it as a phone that never could be ready.
- **Fix**: such a phone counts as one that may turn out ready, so the request waits for it. `lab_speed::a_request_for_two_phones_that_both_answer_slowly_waits_for_them` holds both looks, and failed 12 of 12 runs before. 128 of 128 runs of the first test passed in the same scope.

## 2027-01-01: replay::a_replay_that_stays_out_is_started_again_once_there_is_room

- **Symptom**: a full gate beside two code reviews waited 30 s for a `trial-admit` event that never came (#414). In a 200% CPU scope 3 of 96 runs failed, 16 at a time.
- **Cause**: the code. The test restarts the daemon while the look of the day before may still run its replay. The stopping daemon hung up on that replay, which ended with "lost the daemon", and the daemon's look, still alive for a moment, saved that as the replay's result. The model no longer waited, so the next daemon ran nothing.
- **Fix**: a replay that ends without a result while the daemon is stopping still waits. `replay::a_replay_cut_short_by_the_daemons_stop_is_started_again_by_the_next_one` stops the daemon in the middle of one, and failed 20 of 20 runs before. 300 of 300 runs of the test passed in the same scope, 24 at a time.

## 2026-12-30: tickets::a_ticket_has_a_row_for_its_builder_and_one_for_its_reviewer

- **Symptom**: a pre-push run found the row's `started` one second after the time the test had set, and the next run passed.
- **Cause**: the test. It sets the command's clock by an offset, and wanted the draw's time to the second. A second that ended while the command started was added to it.
- **Fix**: the test takes a `started` within a minute of the time it set.

## 2026-12-23: lab_speed::a_slow_phone_keeps_its_turn_when_the_one_beside_it_was_slow_too

- **Symptom**: on a loaded PC the request got FAKEPHONE02, not FAKEPHONE01 whose turn it was. In a 200% CPU scope with four busy loops, 20 of 20 runs failed, 4 at once.
- **Cause**: the test. FAKEPHONE01 has three times as long as the look beside it took, about 6 s. The test ended that look, then waited for the lab to ask docker again before it let FAKEPHONE01 answer. The request had often asked docker just before, and was waiting for FAKEPHONE01, so docker was asked again only once those 6 s were over. The lab then gave the other phone away, as it should.
- **Fix**: the test waits for no call. It lets FAKEPHONE01 answer after twice as long as the look beside it took, which is late enough to fail when the lab gives the phone no longer turn. It also finds each phone's held look by its serial, since the two may start in either order. 20 of 20 runs passed in the same scope, and 48 of 48 with 16 at once.
- **Beside it**: `lab_speed::a_request_looks_again_once_its_phone_no_longer_counts_as_hanging` wanted its grant within 2 s, to tell a request that was woken from one whose 3 s recheck was due. It now sets that recheck to 10 minutes (`GANTRY_RECHECK_MS`, in the test build alone), so only a wake can serve it and no time is measured. 20 of 20 and 48 of 48 runs passed.

## 2026-12-23: lab_each::items_that_start_stacks_take_turns_when_memory_has_room_for_one

- **Symptom**: 1 of 6 runs under load, and 1 of 90 with 30 copies at once: two items started a stack where memory had room for one.
- **Cause**: the code. A grant read the host's memory, then asked docker which stacks run. A stack that came up in between was seen running, so room booked nothing for it, while the memory read was still the one from before it.
- **Fix**: the memory is read after docker has answered. `lab_room::a_stack_that_comes_up_during_a_look_is_counted_once_not_never` holds docker's answer, and failed before.

## 2026-12-23: lab_share::a_request_for_more_devices_than_the_phone_cap_takes_emulators_for_the_rest

- **Symptom**: 1 of 30 runs in a 200% CPU scope was refused with "no free phone (0 phone(s) busy, 1 offline)".
- **Cause**: the test. It asked with `--wait 0` right after the phone was plugged in. Such a request gives the phone's first look 1.2 s, and that look took longer.
- **Fix**: the test asks once `devlab check` finds the phone ready, and so do the three beside it that asked the same way.

## 2026-12-23: lab::a_lease_granted_after_its_caller_left_is_given_back

- **Symptom**: "the lease outlived its caller", once in a full run and in 3 of 12 runs under load. The lab had no lease and no slot then, so none was kept.
- **Cause**: the test. It held the first `docker ps`, which could be the daemon's own as it starts. The caller was then killed before its request was looked at, and the slot the test waits for was never made.
- **Fix**: the test waits for the daemon's own call before it holds the next. 96 of 96 runs passed with 24 copies at once.

## 2026-12-23: lab::runs_queued_across_a_daemon_restart_keep_their_places_and_are_granted_in_turn

- **Symptom**: 1 of 6 full runs at 48 test threads on a loaded PC failed with `the second run went before the first`.
- **Cause**: the test. A `devlab run` gives its slot back as it ends, so the second run may start before the test sees the first one's process gone and looks whether the second has run. With 500 ms put before that look, main (82f7180) failed 8 of 8 runs.
- **Fix**: each run appends its name to one file, and the test compares the order.

## 2026-12-23: lab_api::a_failed_boot_of_a_level_loses_that_avds_snapshot_and_boots_cold_again

- **Symptom**: failed once in a full run at 48 threads. Its output was not kept.
- **Cause**: the likely one is the fake `systemd-run`. It noted a start in `world/boots` before it listed the emulator in `world/devices`. The test stops the unit on that note, so the emulator could be listed just after the stop took it away, and the fake `systemctl` then failed after 10 s. Pauses put in the two fakes to force that order failed the test every time; 64 runs under load without them never did.
- **Fix**: the note comes last. With the same pauses the test passes.

## 2026-12-23: lab_share::the_default_cap_counts_only_phones_that_are_ready_or_leased

- **Symptom**: 2 of 14 full runs under load refused with "at most 1" for the whole poll.
- **Cause**: not reproduced in 96 runs under load, before the fix or after. The refusal counted a phone whose look had not ended, or was over 10 s old, as no phone at all. A user met that too: `devlab run --devices 2` right after a plug was refused.
- **Fix**: such a phone counts toward the cap until a look says what it is, and the request waits. `lab_speed::a_phone_plugged_a_moment_ago_is_waited_for_not_ruled_out` holds the look to see it.

## 2026-12-23: lab_each::a_second_owner_who_waits_gets_the_next_phone_given_back

- **Symptom**: "outlived 30s", once in three full runs on the merge of the lease speed work, then 2 of 96 runs under load. The branch it was merged from passed 96 of 96.
- **Cause**: the code. A request counted as waiting for a phone only once its first look had ended, and that look waits for the look at a phone just given back. Meanwhile the owner that already held phones took that one too, as if nobody else waited.
- **Fix**: what a request asks for is recorded as it queues. `lab_speed::a_request_still_at_its_first_look_already_has_a_phone_left_to_it` holds the look, and failed 3 of 3 times before.

## 2026-12-22: docket::a_failed_read_forgets_no_etag_so_the_read_after_it_is_still_conditional

- **Symptom**: a full run at 23:52 local time failed at `docket.rs:185`: one of the three reads sent no `If-None-Match`.
- **Cause**: the test. It moves the clock on by 602 s, which crossed midnight. The Docket asks for the issues closed since midnight, so a new day is a new path, which has no ETag yet. It fails in the 10 minutes before every midnight.
- **Fix**: the Docket's tests run in a zone whose clock reads 10 something, as the doctor's daily test did (`support::zone_at_ten`). They passed at 23:53.

## 2026-12-22: install::install_stops_a_daemon_the_cli_started_so_the_socket_starts_the_next

- **Symptom**: a full run at 48 test threads on a loaded PC never ended: the test hung until its daemon was killed by hand.
- **Cause**: the harness. `SocketUnit` started its daemon first and recorded it second. A test that read the count in between saw one start too few, and its failure then dropped the unit, which found no daemon to stop and waited for it for good. With 300 ms put between the start and the record, four `install` tests hang.
- **Fix**: `SocketUnit` holds its lock over the start and the record, and starts nothing once it is being dropped. All 18 `install` tests pass with the same 300 ms.

## 2026-12-22: lab_snapshot::an_emulator_that_exits_while_booting_loses_its_snapshot_and_the_next_boot_is_cold

- **Symptom**: a full run at 48 test threads on a loaded PC failed with `an adb track stream never showed emulator-5580 gone`.
- **Cause**: the harness. `boot_in_background` returned once the fake systemd-run had noted the emulator's unit, which is before it lists the emulator in adb's devices. A stop in between removed an emulator not listed yet, and the listing then landed for good. With 50 ms put before the listing, this test and `a_snapshot_that_cannot_be_removed_is_logged_and_fails_the_next_start_until_it_is` failed 3 of 3 runs.
- **Fix**: `boot_in_background` waits until adb's devices list the emulator. 0 of 9 runs of the module failed with 50, 100 and 150 ms there.

## 2026-12-22: status::the_room_sets_aside_each_stack_granted_that_does_not_run_yet_and_none_queued

- **Symptom**: a full run at 48 test threads on a loaded PC failed at `status.rs:558`: the room set aside 1 stack, where the test wanted 2.
- **Cause**: the test. Two stacks are granted and one of them starts, so 1 is right. The 2 dates from when a queued request was promised a stack as well, and the test passed only by reading the room before the daemon's next look at the stacks. With 500 ms before the read it failed every time.
- **Fix**: the test wants 1 stack and its 1024 MB.

## 2026-12-22: install::install_stops_a_daemon_the_cli_started_so_the_socket_starts_the_next, install::with_the_units_installed_the_first_log_starts_the_daemon_through_the_socket, install::restarting_the_daemon_mid_run_loses_no_ledger_line

- **Symptom**: a full run at 64 test threads, after 09:00 local time, failed at `install.rs:363` with 3 ledger lines for 2.
- **Cause**: the tests, for the reason of the next entry: a daemon started from the installed copy logs its `doctor` run. These three read the whole ledger before that line usually lands. 40 of 96 runs of the three failed, 24 at a time.
- **Fix**: they read the `review` events they sent. 0 of 96 failed under the same load.

## 2026-12-22: install::an_upgrade_while_the_socket_listens_keeps_the_socket

- **Symptom**: every run on the PC after 09:00 local time failed at `install.rs:448` with 3 ledger lines for 2, main (6965e5c) included. CI had passed at 01:40 UTC.
- **Cause**: the test. The socket starts the installed copy of the binary, which reads none of the test build's variables (`paths::test_path`), `GANTRY_DOCTOR_RUNS=off` among them. The daemon then runs the doctor once it is past 09:00, and the `doctor` event was the third line.
- **Fix**: the test counts the `review` events it sent.

## 2026-12-22: lab::sigterm_while_the_command_runs_reaches_the_command_and_the_ledger

- **Symptom**: the push run of #341 (539639f, run 50943739408) failed at `support/mod.rs:434`: `process 170024 outlived 30s`. The pull_request run of the same commit passed.
- **Cause**: the test's script. It ran `sleep 30 &` and its trap did `kill $!`. In dash, the `sh` of GitHub's runners, a TERM that reaches a child before the child has reset its signal handlers is lost: 85% of 12,000 such kills sent right after the fork, in a container on one CPU, and none of 13,500 in bash, the `sh` of the PC. The sleep then holds the run's output open for its 30 seconds, the test's deadline. The signal itself had reached the command.
- **Fix**: this script and the one of `a_stopped_run_keeps_its_lease_until_its_command_is_gone_then_gives_it_back` start no background child. They loop over `sleep 0.05`, so their trap runs within 50 ms in any shell.
- **Left**: the golden transcripts `slots-run-stopped-running` and `slots-exec-stopped` hold the same kind of script. They have not failed, and they stay as the TypeScript devlab recorded them (AGENTS.md, Parity) until one does.

## 2026-12-22: claude::a_version_5_store_migrates_in_place_keeping_its_reading

- **Symptom**: the pull_request run of #338 (b34d0e2, run 50937717278) failed at `claude.rs:535`: after `kill_daemon`, `gantry quota claude` exited 3 with `lost the daemon … Broken pipe`, not 75. The push run of the same commit passed.
- **Cause**: the test's stop helpers. They waited for the daemon's process to be gone, but in 14 of 1,600 runs at 16 copies in a 200% CPU scope its listening socket was still in `/proc/net/unix` 2 to 100 ms later, with no process found holding it. A client that connected in that time reached the dead daemon's queue and had its connection reset. In real use systemd holds the socket, so no client meets this.
- **Fix**: `support::end_daemon`, which both helpers now call, also waits until the sockets that listened before the signal are gone. The old helper failed 1 of 240 runs under that load, the new one 0 of 1,120.

## 2026-12-14: ci_fleet::an_idle_gantry_reads_github_once_at_start_and_then_nothing_across_minutes

- **Symptom**: the push run of #318 (e251dd3, run 49349432439, attempt 1) failed at `ci_fleet.rs:253`: after `wait ci 12`, the reads did not end with main's two reads (`branches/main`, then `runs?head_sha=<main head>`). The wait's `runs?head_sha=c0ffee…` read came last. The pull_request run of the same commit passed, and #318 touched none of the CI watcher.
- **Cause**: the test, not the watcher. `Pollers::watch` tells the watcher about the wait before it starts the wait's poller, so the read the wait wakes and the poller's read of the pull request's head run side by side. Neither uses the other's answer, so their order means nothing. The test read every `actions/runs?head_sha=` path as the watcher's, though the poller asks the same path for its head, and `FakeGitHub::watcher_reads` said it held no wait's reads. The poller usually wins by a few `gh` calls, so the natural order showed up only on a loaded runner: 180 runs of the old test (12 and 30 copies at once in a 50% CPU scope) passed.
- **Fix**: the test checks the order of the watcher's reads alone, leaving out the reads of the wait's head, and forces the slow order: the fake GitHub holds the poller's read of pull request 12 (`FakeGitHub::hold_pull`) until the woken read has ended whole. With that hold and the old assertion, 60 of 60 runs failed (12 copies at once in a 50% CPU scope); with the new one, 60 of 60 passed. `watcher_reads` now says which wait reads it holds.

## 2026-12-08: adb_stream::a_quiet_stream_whose_adb_answers_at_length_is_left_alone

- **Symptom**: the push run of #273 (d5ab37d, attempt 2) failed at `adb_stream.rs:444`: a second `adb track-devices` started (`pid.2`), and the daemon's log said `adb did not answer in 500ms; restarting`. The pull_request run of the same commit passed.
- **Cause**: the test, not #273. The test sets `GANTRY_ADB_PROBE_MS` to 500, and a question to adb may take no longer than the pace between questions. The fake adb's answer is 200 kB of `yes | head` before its list, from a fresh shell, and on a loaded runner that took more than half a second, so the stream was cut off as stuck. #273's 2 s `ANSWER_TIMEOUT` is only for `host:kill`, which this path doesn't use. The same loop failed 58 of 60 runs on #273's head and 57 of 60 on `origin/main` (30 copies at once in a 50% CPU scope). It failed 0 of 276 runs in 200% scopes.
- **Fix**: the test asks every 2 s, so each answer has 2 s: 0 failures in 60 runs under the same 50% load.

## 2026-12-08: lab_room::a_stack_with_a_container_whose_cgroup_cannot_be_read_is_not_measured_at_its_other_ones

- **Symptom**: the push run of #273 (d5ab37d, attempt 1) failed at `lab_room.rs:381`: the stack wrote a `stack-end` with `peak_mb: 1536`, its db alone, though its rest container could not be read.
- **Cause**: the code. The stack sweep the grant wakes runs on its own thread. On a loaded runner it read the stack after its db had started and before its rest container came, read that part whole, and kept its peak. Later looks that could not read the rest container left that peak as it was, so the `stack-end` passed a part of the stack for all of it, the undercount the test's name rules out. It failed 5 of 60 runs on #273's head and 7 of 60 on `origin/main` in a 100% CPU scope.
- **Fix**: a stack any look could not read whole is not measured until it stops (`Lab::measure_stacks`). The test now forces the order: a sweep reads the db alone before the rest container comes. Before the fix it failed every run, and after it, 0 of 60 under the same load.

## 2026-12-08: agy::each_agy_reading_joins_the_usage_history_by_group_and_window_once

- **Symptom**: the full CI of spec PR #235 (6a53729) failed at `agy.rs:1574`: the usage history had no agy rows (`left: []`), where the two Gemini windows were expected. 1104 other tests passed, and it passed locally.
- **Cause**: the code, not the test. The daemon holds several connections to `gantry.db`, and the prune pass writes through its own one as the daemon starts. `Store::atomically` opened a deferred transaction, and agy's history write looks at the key's last row before it appends. A deferred transaction that has looked holds a snapshot, so when another connection commits between the look and the append, SQLite answers the append `SQLITE_BUSY_SNAPSHOT` at once, without waiting out the busy timeout. The group's rows were lost, and the daemon's log took the only line about it. The store's migration on open had the same deferred look-then-write.
- **Fix**: `atomically` and the migration begin `IMMEDIATE`, as `lab.db` already does, so the other write waits for the lock. `store::tests::a_write_that_looks_first_lands_beside_another_connections_write` failed with extended code 517 (busy snapshot) before the fix. The agy test now also checks what `quota agy` printed, so a history that comes up short says whether the reading failed or only its write. The race was not reproduced in 432 runs of the CLI test under a 100-200% CPU scope.
- **Also**: the same loops turned up `agy::a_reading_is_shown_for_five_minutes_and_asked_again_after`, which failed 39 of 192 runs on the spec branch under load (a second usage query where one was expected). The cause was the test. It moved the clock to 299 s, one second of real time short of the five-minute freshness. It now moves it to 240 s: 0 failures in 192 runs. 10 loops of the agy, codex and history suites at 32 threads in a 200% CPU scope passed.
- **Then**: this fix's own PR (#254, ab2af36) failed CI at `agy.rs:1294` in `agy::a_cached_usage_whose_empty_bucket_has_reset_is_asked_again`: the first review ran on agy, not codex. The cause was the same kind of test margin. The cached usage named a reset 1.5 s ahead, so on a slow runner the reset had passed before the first review routed, and agy had nothing to cool for. The reset is now 6 s ahead: 17 of 192 loaded runs failed before, and 0 of 192 after.

## 2026-12-07: stats_report::scorecards_written_at_once_keep_the_first

- **Symptom**: about half the runs of spec 215's branch failed with `gantry: cannot write the metrics store …/metrics.db: database is locked` (exit 3) from one or more of the four scorecards the test writes at once (5 of 12 runs failed in a loop).
- **Cause**: the code, not the test. Each `gantry stats scorecard` opens `metrics.db` and turns it to WAL mode. The seeded store starts in rollback mode, so the openers race to change its journal: two connections each holding a shared lock and asking for the exclusive one would deadlock, and SQLite answers one of them `SQLITE_BUSY` at once, without waiting out the 5 s busy timeout.
- **Fix**: `Metrics::open` tries the whole open again while SQLite says busy or locked, every 20 ms, until 5 s are up. 40 runs in a loop after the fix had no failure.

## 2026-12-05: tiers::a_review_queued_on_full_agy_pools_steps_over_to_codex_once_its_wait_is_up

- **Symptom**: CI on PR #199 (fdfe83e) failed at `tiers.rs:1070`: the last ledger event was `t1-r1`'s, where the test expected `t3-r1`'s.
- **Cause**: the test, not the router. It releases the held agy reviews (t1, t2) before it reads the ledger's last event, so a held review can end, and log its event, after the stepped-over review it asserts on. `with_both_agy_pools_full_a_spec_review_runs_on_codex_and_says_so` releases its held reviews the same way.
- **Fix**: both tests read the event of the label they assert on (`Lab::review_event`), not the ledger's last line.

## 2026-11-26: lab_ready::two_phones_of_one_model_are_told_apart_by_the_end_of_their_serials

- **Symptom**: CI on PR #76 (2d695b8) failed at `lab_ready.rs:327`: the first phone was said "Pixel 8 won't stay awake" instead of "Pixel 8 needs unlocking", so it never came to "ready".
- **Cause**: the test harness, not the daemon. `World::apply` changed a world file with `fs::write`, which empties the file before it writes the new text, and `plug` changed `devices` in two such writes. The test plugs the second phone while the daemon preps the first: the fake adb read `devices` while it was empty, said the first phone was not found, and its prep (which turns on stay-awake) failed. The daemon ignores a failed prep, so the probe that followed found stay-awake off.
- **Fix**: every world step is one change: the new text is written beside the file and renamed over it, under the same `<file>.lock` the fake adb takes for its settings writes, and `plug` and `setting` replace their line in one rewrite. `harness::a_world_step_never_shows_the_fakes_a_half_written_world` failed 17 times in 150 calls before the fix.

## 2026-11-26: bar::the_bar_runs_no_external_command_and_asks_herdr_nothing, status::a_status_runs_no_external_command_and_asks_herdr_nothing

- **Symptom**: CI on PR #76 (616aef9) failed at `bar.rs:444`: the tools' call counts read `[7, 13, 0, 0, 0, 0, 0, 1]` where the test had taken `[7, 11, 0, 0, 0, 0, 0, 1]`: two docker calls (one sweep) happened while only `gantry bar` and the feed ran.
- **Cause**: the daemon, not the test. `Lab::notify` woke the stack sweep (which asks docker once per slot) as well as the waiting requests, and the phone watcher called it for every phone change: a list from adb, a probe, the end of a stream. The test plugs a phone, waits until the slot row and the bar show it, then counts calls. The phone's probe is written after the row shows, so its notify, and the docker sweep it woke, could land after the counts: a sweep the phone had no business causing, since no stack is one phone's.
- **Fix**: `notify` is split. `notify_waiters` bumps the change channel for waiting requests only and is what the phone watcher calls; `notify` is that plus the stack sweep, for what a stack can feel. A request being queued, which makes no slot, calls `notify_waiters` too, so the lease's grant is the one wake left for the sweep of an `acquire --no-device`. 720 runs under load (single-test loops pinned to one core beside the cli suite) had no failure; before the fix, runs under the same load failed now and then. `status::a_status_runs_no_external_command_and_asks_herdr_nothing` (a sibling test with no phone) failed the same way in r1fix's full runs: the first list adb's stream shows, and the lease just granted, each woke a sweep that could land after the counts. The notify split covers the first; the test now waits, as the bar test does, until the bar shows the slot checked, which ends the sweep the grant woke (1 failure in 192 runs before, none in 480 after both).

## 2026-11-26: lab::an_emulator_a_dead_daemon_left_booting_is_stopped_and_forgotten_never_ready

- **Symptom**: seen once in a full local run of the cli suite (t69), passing on the re-run. Pinned to one core beside parallel loops it failed 4 times in 224 runs, on the resumed acquire being told its emulator was ready while its boot was still held.
- **Cause**: two things, both in the world around the daemon. The fakes: `adb emu kill`, `systemctl stop` and `systemd-run` changed `devices`, `units` and `unit-ports` by plain read-modify-write, so a boot racing a stop lost a line; and a kill ended the unit before adb forgot the device, though real adb drops the device first. The test: it un-stalled the new daemon's boot as soon as the first systemd-run call showed, but the daemon's view of adb (the fake's `track-devices` polls every 50 ms) still held the killed emulator's serial, which the new boot reuses, so the boot's look found the old emulator booted and said ready.
- **Fix**: the golden fakes change those files under `<file>.lock` (`unit-ports` under the units lock, with its unit), `yank` included, and a kill or stop forgets the device first and ends the unit last (internal atomicity and order only; no golden transcript changes). The test waits for the second systemd-run call and for `World::settle_trackers` before it un-stalls the boot. `harness::a_killed_emulator_is_gone_from_adb_before_its_unit_is` failed before the fakes fix. 224 of 224 runs passed on one core after, where 4 had failed before.
- **Open** (fixed 2026-11-29, below): a boot's look may still use a stale frame of the adb stream that shows a killed emulator's serial, if the serial is reused inside the stream's poll window. Real adb pushes a removal at once, so this is not expected outside the fake.
- **Open** (fixed 2026-11-29, below; the cause was not the resume window): once in 20 loaded full runs (35 s instead of 19 s) the test failed waiting for the second systemd-run call. Not reproduced in 300 more runs beside heavy load; the likely cause is the caller's 20 s resume window (`RESUME_TIMEOUT`) running out while the loaded machine drains the old daemon (10 s) and starts the new one, so no acquire is left to boot the emulator.

## 2026-11-26: lab_ready::two_phones_of_one_model_are_told_apart_by_the_end_of_their_serials (second flake)

- **Symptom**: `lab_ready.rs:350`: the two last notices were `["Pixel 8 (NE01) locked again", "Pixel 8 (NE02) unplugged"]`, in the other order; 58 failures in 192 runs pinned to one core, 5 in 24 full runs beside each other.
- **Cause**: the test, not the daemon. It unplugged one phone and locked the other in two steps with nothing between them. The unplug reaches the daemon through adb's stream (polled every 50 ms by the fake) and the lock through the phone's next probe, so the two are told in whichever order the daemon sees them.
- **Fix**: the test waits for the unplug's notice before it locks the other phone. 0 failures in 192 runs after. This failed the same way before the notify split of the bar flake: it is not a product change.

## 2026-11-26: open, not fixed (both fixed 2026-11-29, below)

- `claude::the_statusline_command_is_gone_from_the_cli_and_its_help`: seen once with a BrokenPipe while writing to the command's stdin. Suspected cause: the command exits (unknown subcommand) before the test has written its input. Not looked into.
- `lab::an_emulator_a_dead_daemon_left_booting_is_stopped_and_forgotten_never_ready`: the load-only failure noted in its entry above.

## 2026-11-29: lab::an_emulator_a_dead_daemon_left_booting_is_stopped_and_forgotten_never_ready (the load-only failure)

- **Symptom**: the 2026-11-26 entry's open failure: the test waited 30 s for a second systemd-run call that never came (35 s in all). Reproduced 2 times in 72 runs, 12 at a time in a 25% CPU scope: about a second after the test's SIGTERM, the old daemon ran `adb emu kill` and the caller exited 77, `devlab-emu-0 exited while booting`, so it never asked the next daemon to boot afresh.
- **Cause**: the daemon, not the caller's resume window. The boot's look runs `systemctl --user is-active`, and a tool that gives no answer read as "the unit is not active": the boot failed, stopped the emulator and told the caller. The `is-active` of the failing look never reached the fake's first line (the fake records every call it starts, and had none for it): forked just as the test signalled the daemon's process group, before it had a group of its own, it took the SIGTERM and died. Under systemd the same holds wider: a stop's SIGTERM reaches every process in the daemon's cgroup.
- **Fix**: `Emulators::unit_active` answers only on exit 0 (the unit runs) and exit 3 (systemd's "program is not running"), and says `None` for any other exit or none: a systemctl that could not reach the user's bus, was killed, outlived its timeout or never started. A boot fails only on a unit systemd says is not running and is ready only on one it says runs; the dead-emulator sweep and the stop's wait read it the same way, and `start` starts unless the unit is known to run, as before. `lab::an_emulator_boots_on_through_looks_whose_systemctl_gave_no_answer` (the world's `break systemctl is-active` makes the fake die by SIGTERM before it answers, `break systemctl bus` makes it exit 1 unable to reach the bus) failed with that exit 77 before the fix; 96 runs under the same load passed after.

## 2026-11-29: cutover::the_cutover_says_what_it_did_in_json, cutover::rollback_gives_devlab_back_and_starts_its_watcher_again

- **Symptom**: the first failed once in 24 full runs beside each other ("Text file busy (os error 26)" starting today's devlab). The second failed once in a full run on gantry/sweep-t88 at `cutover.rs:218`, the `gantry cutover` of its setup, and passed alone; its output was not kept, and the setup is the same exec of a script the test just wrote.
- **Cause**: the test harness. It wrote each script it runs, the fakes on PATH included, with `fs::write` in the test process. Another test's thread that forks meanwhile hands its child the open write end until the child execs, and while any process holds a file open for writing, an exec of it fails with ETXTBSY.
- **Fix**: `support::write_executable` writes the script's text beside its path, and a child `sh`, run as the harness runs every command (its own process group, killed past `DEADLINE`), copies it to a new file there and renames that over the path, so the test process never holds the script open; `Sandbox::fake`, the cutover's today's devlab, the golden owners (which retried on ETXTBSY), the replay's stand-in, the install test's old binary and the lead-close tests' git hooks use it. `harness::a_script_the_harness_writes_runs_at_once_while_other_threads_fork` had 7 of 300 runs fail with ETXTBSY the old way, none since.

## 2026-11-29: claude::the_statusline_command_is_gone_from_the_cli_and_its_help

- **Symptom**: the 2026-11-26 open entry: a BrokenPipe writing the command's stdin.
- **Cause**: the test harness. `Sandbox::gantry_stdin` failed the test when the write found the pipe closed, and a command that refuses its arguments exits without reading its stdin.
- **Fix**: a BrokenPipe on that write is no failure; the run's exit code and output are what the test checks. `harness::a_command_that_exits_without_reading_its_stdin_still_has_its_run` (a megabyte of input to a refused command) failed every time before.

## 2026-11-29: bar::the_bar_runs_no_external_command_and_asks_herdr_nothing, status::a_status_runs_no_external_command_and_asks_herdr_nothing (a gap, not a failure seen)

- **Symptom**: none seen since the 2026-11-26 fix; its review (fx1 r1 f2) found the "slot checked" wait does not prove the stack sweep is over.
- **Cause**: the daemon's first look, begun at its start, can read the store after the grant and show the slot checked while the look the grant woke is still to come, and its docker calls land after the test's counts.
- **Fix**: the daemon counts the changes it wakes the sweep for and those its last finished look had seen (`gantry_core::lab::sweep::Sweeps`). A wake for a change the last look saw (one notified just before the look began, its wake still queued) makes no look of its own, so none comes after the count says the sweep is over. `status --json` says `lab.stacks_checking` while the counts differ, and both tests wait, with the slot checked, until it is false. `status::a_status_says_the_stack_sweep_is_checking_until_its_look_is_over` holds the docker call of the sweep a grant woke to see it true, then false; the order of a wake and a look is tested on `Sweeps` itself. A look the `readinessCheckSec` timer starts (every 120 s by default) is not counted.

## 2026-11-29: a boot's look and a stale adb frame (fake adb only)

- **Symptom**: the 2026-11-26 open item: a boot's look could use a frame of the fake adb's stream (polled every 50 ms) that still showed a killed emulator's serial, once a new emulator took the serial.
- **Fix**: the fake's `adb emu kill` and `systemctl stop` wait until every running stream has shown the device gone before the unit ends, as the fake's yank already did; a stop whose wait runs out (10 s) fails and leaves the unit running, so it never ends the unit while a stream may still show the device. A stream writes `polled.<pid>`, how many times it has polled, before its first frame, so it counts from then; it writes `tracked.<pid>`, the list it streamed last, once each frame is out, and `polled.<pid>` again after each poll, each renamed whole into place. A stream has shown a change once it has polled twice since the wait began (so it read the world after the change) and its list is the world's: a list from before the change that happens to match the world again (a kill right after a boot the stream never saw) no longer passes. The harness's `World::settle_trackers` and `restart_trackers` wait the same way. `harness::a_stopped_emulator_is_gone_from_every_adb_stream_when_the_stop_returns` reads the stream's own frames and failed before; `harness::a_stop_waits_for_a_stream_that_has_not_read_the_world_since` freezes the stream and failed on the list-only wait; `harness::a_stop_waits_for_a_stream_whose_first_frame_is_out_before_its_list_is_noted` pauses a stream between its first frame and `tracked.<pid>` and failed while the stops counted streams by `tracked.<pid>`; `harness::a_stop_no_stream_answers_fails_and_leaves_the_unit_running` failed while a stop that ran out went on to end the unit. Each sees a stop wait through `world/stop-looks.<pid>`, the looks it has made, not through a fixed sleep.

## 2026-12-02: hook_timing::a_hook_call_completes_in_under_5_ms

- **Symptom**: the gates of #114 and #126 failed the spec's 5 ms bound at 5.24 ms (load average about 30) and 6.4 ms (load average 23), and passed on a re-run (#135).
- **Cause**: the test, not the hook. It timed the fastest of 25 calls by wall time, and on a machine shared with CI and other leads that measures the load: at twice as many busy threads as cores (four busy loops on two cores, the test pinned beside them), the fastest call took 8 to 18 ms, and the staging check 23 to 44 ms, against 3 and 5 ms idle. Taking the fastest of more calls does not help: under steady load no call runs alone. Taking off the time the call waited on a run queue (`/proc/<pid>/schedstat`) does not either: the git processes the staging check runs are reaped by the hook before their waits can be read, so that check still measured 11 to 14 ms.
- **Fix**: the bound is on what load does not stretch, the call's CPU time and the time it is blocked, each the fastest of 25 runs. CPU time: each call runs under bash's `time`, which takes the user and system time of the call and every git it waited for from the kernel (getrusage). Time blocked: the hook is waited for without being reaped (`waitid` with `WNOWAIT`), and its wall time less what its `schedstat` says it ran and waited on a run queue, less what this thread waited on one, is what it slept or waited on something. Its input comes from a file, so it never waits on the test to feed it. The budgets: spec #1's 5 ms of each for a call that runs no other program; for the staging check, 12 ms of CPU (its four git calls spend 6 to 8 ms side by side and end the call in under 5 ms of wall time idle) and 40 ms blocked (it is blocked while its git calls run, and their own waits for a CPU count: about 1 ms idle, up to 12 ms at twice the cores, 25 ms at four times). Measured CPU time held at 1 to 3 ms (6 to 8 ms for the staging check) idle, at twice and at four times the cores, with the loops on the core's other hyperthread too; the plain calls' time blocked stayed under 0.1 ms. 8 of 8 runs at twice the cores and 3 of 3 at four times passed. Injected in the hook, a sleep of 10 or 50 ms failed the blocked bound and 1000 config reads (13 ms of CPU) the CPU bound. Under CI a debug build keeps a 100 ms CPU bound; time blocked keeps its budget there too, since a debug build does not sleep longer, and a kernel that keeps no `schedstat` fails the test rather than counting load as time blocked. The wait for the hook runs on a thread of its own, so a hook that never ends fails at the harness's deadline with its process group killed.
