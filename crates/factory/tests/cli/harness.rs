//! The sandbox's fakes behave as later tests rely on.

use std::fs;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::support::world::{Tracking, World, poll_until};
use rustix::process::Signal;

use crate::support::{
    DEADLINE, Sandbox, SetOnDrop, finish, kill_group, run, spawn, write_executable,
};

#[test]
fn an_unscripted_fake_refuses_and_records_its_call() {
    let sandbox = Sandbox::new();

    let out = run(sandbox.command("gh", &["pr", "checks", "12"]));

    assert_eq!(out.code, 127);
    assert_eq!(out.stderr, "fake gh: no script for: pr checks 12\n");
    assert_eq!(sandbox.calls("gh"), vec![vec!["pr", "checks", "12"]]);
}

#[test]
fn a_scripted_fake_plays_back_its_script_and_records_each_call() {
    let sandbox = Sandbox::new();
    sandbox.fake("adb", "echo \"devices: $#\"; exit 3");

    let first = run(sandbox.command("adb", &["devices", "-l"]));
    let second = run(sandbox.command("adb", &["shell", "echo two words"]));

    assert_eq!((first.code, first.stdout.as_str()), (3, "devices: 2\n"));
    assert_eq!((second.code, second.stdout.as_str()), (3, "devices: 2\n"));
    assert_eq!(
        sandbox.calls("adb"),
        vec![vec!["devices", "-l"], vec!["shell", "echo two words"]]
    );
}

/// A world step is one change: a fake that reads the world meanwhile sees it from before or
/// after, never half-written. A phone plugged in beside another once made the fake adb find
/// no devices at all, so the daemon's prep of the first phone failed (docs/flakes.md).
#[test]
fn a_world_step_never_shows_the_fakes_a_half_written_world() {
    let sandbox = Sandbox::new();
    let world = World::install(&sandbox);
    world
        .apply("plug FAKEPHONE01 device usb:1-1 model:Pixel_8")
        .unwrap();
    let done = AtomicBool::new(false);

    let failed = std::thread::scope(|scope| {
        scope.spawn(|| {
            let deadline = Instant::now() + Duration::from_secs(60);
            while !done.load(Ordering::Relaxed) && Instant::now() < deadline {
                world
                    .apply("plug FAKEPHONE02 device usb:1-2 model:Pixel_8")
                    .unwrap();
                world
                    .apply("setting FAKEPHONE02 stay_on_while_plugged_in 7")
                    .unwrap();
            }
        });
        let _stop = SetOnDrop(&done);
        let failed: Vec<_> = (0..150)
            .map(|_| {
                run(sandbox.command(
                    "adb",
                    &[
                        "-s",
                        "FAKEPHONE01",
                        "shell",
                        "settings get global stay_on_while_plugged_in",
                    ],
                ))
            })
            .filter(|out| out.code != 0)
            .collect();
        failed
    });

    assert!(
        failed.is_empty(),
        "{} of 150 calls failed: {:?}",
        failed.len(),
        failed.first()
    );
}

/// An emulator killed is gone from adb by the time its unit is: the daemon that stops one
/// waits for its unit to end, then boots a new one on the same serial, and a kill that dropped
/// the unit first took the new emulator's line out of the world with it (docs/flakes.md).
#[test]
fn a_killed_emulator_is_gone_from_adb_before_its_unit_is() {
    let sandbox = Sandbox::new();
    let world = World::install(&sandbox);
    let start = || {
        let started = run(sandbox.command(
            "systemd-run",
            &["--user", "--unit=devlab-emu-0", "emulator", "-port", "5580"],
        ));
        assert_eq!(started.code, 0, "{started:?}");
    };
    let mut lost = 0;

    for _ in 0..40 {
        start();
        std::thread::scope(|scope| {
            let kill = scope
                .spawn(|| run(sandbox.command("adb", &["-s", "emulator-5580", "emu", "kill"])));
            // The daemon's own order: its unit ended, it boots the next emulator on the serial.
            let given_up = Instant::now() + DEADLINE;
            while world.read("units").contains("devlab-emu-0") {
                assert!(Instant::now() < given_up, "the kill never ended the unit");
            }
            start();
            assert_eq!(kill.join().unwrap().code, 0);
        });
        if world.read("devices").matches("emulator-5580").count() != 1 {
            lost += 1;
        }
        let killed = run(sandbox.command("adb", &["-s", "emulator-5580", "emu", "kill"]));
        assert_eq!(killed.code, 0, "{killed:?}");
    }

    assert_eq!(
        lost, 0,
        "the next emulator's line was taken out with the killed one's"
    );
}

/// A script the harness writes runs at once, though other threads fork meanwhile: a fork that
/// held the script's write end until its exec made its exec fail
/// with "Text file busy" (docs/flakes.md).
#[test]
fn a_script_the_harness_writes_runs_at_once_while_other_threads_fork() {
    let sandbox = Sandbox::new();
    let done = AtomicBool::new(false);
    let busy = thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    run(Command::new("/bin/true"));
                }
            });
        }
        let _stop = SetOnDrop(&done);
        (0..300)
            .filter_map(|n| {
                let script = sandbox.path(format!("bin/script-{n}"));
                write_executable(&script, "#!/bin/sh\nexit 0\n");
                let mut cmd = Command::new(&script);
                cmd.process_group(0);
                match cmd.spawn() {
                    Ok(ran) => {
                        assert_eq!(finish(ran).code, 0);
                        None
                    }
                    Err(e) => Some(e),
                }
            })
            .collect::<Vec<_>>()
    });

    assert!(
        busy.is_empty(),
        "{} runs failed: {:?}",
        busy.len(),
        busy.first()
    );
}

/// A command that exits before it reads its stdin still gives the test its run: a test once
/// failed on the BrokenPipe of writing to one (docs/flakes.md).
#[test]
fn a_command_that_exits_without_reading_its_stdin_still_has_its_run() {
    let sandbox = Sandbox::new();

    let refused = sandbox.factory_stdin(&["no-such-command"], &"x".repeat(1 << 20));

    assert_eq!(refused.code, 2, "{refused:?}");
}

/// Once `adb emu kill` returns, the last frame a stream of the world's adb wrote no longer shows
/// the emulator, as real adb tells its streams at once: the daemon that waits for its unit to
/// end may boot the next emulator on the serial at once, and a stale frame would show it booted
/// (docs/flakes.md). The same holds for an emulator whose unit `systemctl stop` ends.
#[test]
fn a_stopped_emulator_is_gone_from_every_adb_stream_when_the_stop_returns() {
    let sandbox = Sandbox::new();
    let world = World::install(&sandbox);
    let stream = world.track_devices_long(&sandbox);
    assert!(
        poll_until(|| !world.streamed().is_empty()),
        "the stream never began"
    );
    let start = || {
        let started = run(sandbox.command(
            "systemd-run",
            &["--user", "--unit=devlab-emu-0", "emulator", "-port", "5580"],
        ));
        assert_eq!(started.code, 0, "{started:?}");
        world.settle_trackers();
    };
    let stops: [&[&str]; 2] = [
        &["adb", "-s", "emulator-5580", "emu", "kill"],
        &["systemctl", "--user", "stop", "devlab-emu-0"],
    ];

    for _ in 0..5 {
        for stop in stops {
            start();
            assert!(stream.last_frame().contains("emulator-5580"));
            let stopped = run(sandbox.command(stop[0], &stop[1..]));
            assert_eq!(stopped.code, 0, "{stopped:?}");
            let shown = stream.last_frame();
            assert!(
                !shown.contains("emulator-5580"),
                "after {stop:?}: {shown:?}"
            );
        }
    }
}

/// A stream that has not read the world since a stop changed it holds the stop up, even when
/// the list it last showed is the world's again: a kill right after a boot the stream never
/// saw finds the stream's old empty list, which once passed for the kill's own.
#[test]
fn a_stop_waits_for_a_stream_that_has_not_read_the_world_since() {
    let sandbox = Sandbox::new();
    let world = World::install(&sandbox);
    let stream = world.track_devices_long(&sandbox);
    assert!(
        poll_until(|| !world.streamed().is_empty()),
        "the stream never began"
    );
    world.settle_trackers();
    stream.freeze();
    let started = run(sandbox.command(
        "systemd-run",
        &["--user", "--unit=devlab-emu-0", "emulator", "-port", "5580"],
    ));
    assert_eq!(started.code, 0, "{started:?}");

    let mut kill = spawn(sandbox.command("adb", &["-s", "emulator-5580", "emu", "kill"]));
    let waited = poll_until(|| world.stop_looks() >= 2);
    let early = kill.try_wait().expect("look at the kill");
    stream.thaw();
    let killed = finish(kill);

    assert!(
        waited,
        "the kill never waited for the frozen stream: {killed:?}"
    );
    assert_eq!(early, None, "the kill returned while the stream was frozen");
    assert_eq!(killed.code, 0, "{killed:?}");
    assert!(!stream.last_frame().contains("emulator-5580"));
}

/// An emulator on port 5580, and a new `adb track-devices -l` stopped between its first frame,
/// which shows the emulator, and noting it.
fn paused_after_its_first_frame(sandbox: &Sandbox, world: &World) -> Tracking {
    let started = run(sandbox.command(
        "systemd-run",
        &["--user", "--unit=devlab-emu-0", "emulator", "-port", "5580"],
    ));
    assert_eq!(started.code, 0, "{started:?}");
    if let Err(e) = world.apply("break track-devices first-frame") {
        panic!("pause new streams after their first frame: {e}");
    }
    let stream = world.track_devices_long(sandbox);
    assert!(
        poll_until(|| stream.last_frame().contains("emulator-5580")),
        "the stream never showed the emulator"
    );
    // The frame is out before the stream stops itself: a thaw sent before that stop would be
    // lost, and the stream would stay stopped past a stop's wait.
    assert!(poll_until(|| stream.paused()), "the stream never paused");
    stream
}

/// A stream counts from before its first frame: one paused between writing that frame and
/// noting the list it showed holds a stop up as any other does.
#[test]
fn a_stop_waits_for_a_stream_whose_first_frame_is_out_before_its_list_is_noted() {
    let sandbox = Sandbox::new();
    let world = World::install(&sandbox);
    let stream = paused_after_its_first_frame(&sandbox, &world);

    let mut kill = spawn(sandbox.command("adb", &["-s", "emulator-5580", "emu", "kill"]));
    let waited = poll_until(|| world.stop_looks() >= 2);
    let early = kill.try_wait().expect("look at the kill");
    stream.thaw();
    let killed = finish(kill);

    assert!(
        waited,
        "the kill never waited for the paused stream: {killed:?}"
    );
    assert_eq!(early, None, "the kill returned while the stream was paused");
    assert_eq!(killed.code, 0, "{killed:?}");
    assert!(!stream.last_frame().contains("emulator-5580"));
}

/// A serial back in the list before a paused stream looked again was never shown gone by it: the
/// stop's wait on it runs out rather than taking the stream's old frame for the new list.
#[test]
fn a_stop_is_not_answered_by_a_stream_that_never_showed_the_serial_gone() {
    let sandbox = Sandbox::new();
    let world = World::install(&sandbox);
    let stream = paused_after_its_first_frame(&sandbox, &world);
    let devices = sandbox.path("world/devices");
    let listed = fs::read_to_string(&devices).expect("read the devices");

    let kill = spawn(sandbox.command("adb", &["-s", "emulator-5580", "emu", "kill"]));
    assert!(
        poll_until(|| world.stop_looks() >= 2),
        "the kill never waited for the paused stream"
    );
    // The serial is back, on the same row, before the stream looks again.
    let staged = sandbox.path("world/devices.back");
    fs::write(&staged, &listed).expect("stage the old devices");
    fs::rename(&staged, &devices).expect("put the serial back");
    stream.thaw();
    let killed = finish(kill);

    assert_eq!(
        (killed.code, killed.stderr.as_str()),
        (
            1,
            "fake adb: an adb track stream never showed emulator-5580 gone within 10 s\n"
        ),
        "{killed:?}"
    );
}

/// A stream that showed the serial gone answers the stop, even when the serial is back before
/// the stop looks again: the removal's frame went out, and a later frame takes nothing back.
#[test]
fn a_stop_is_answered_by_a_stream_that_showed_the_serial_gone_and_back_between_two_looks() {
    let sandbox = Sandbox::new();
    let world = World::install(&sandbox);
    let started = run(sandbox.command(
        "systemd-run",
        &["--user", "--unit=devlab-emu-0", "emulator", "-port", "5580"],
    ));
    assert_eq!(started.code, 0, "{started:?}");
    let stream = world.track_devices_long(&sandbox);
    assert!(
        poll_until(|| stream.last_frame().contains("emulator-5580")),
        "the stream never showed the emulator"
    );
    // The stream holds before counting a look that saw the emulator: its next look begins
    // after the kill's wait does.
    world
        .apply("break track-devices poll")
        .expect("pause the stream before it counts a look");
    assert!(poll_until(|| stream.paused()), "the stream never paused");
    let devices = sandbox.path("world/devices");
    let listed = fs::read_to_string(&devices).expect("read the devices");

    let kill = spawn(sandbox.command("adb", &["-s", "emulator-5580", "emu", "kill"]));
    assert!(
        poll_until(|| world.stop_looks() >= 2),
        "the kill never waited for the paused stream"
    );
    // The kill holds still between two looks while the stream shows the serial gone and back.
    kill_group(kill.id(), Signal::STOP);
    world
        .apply("mend track-devices poll")
        .expect("let the stream run");
    stream.thaw();
    let gone = poll_until(|| !stream.last_frame().contains("emulator-5580"));
    let staged = sandbox.path("world/devices.back");
    fs::write(&staged, &listed).expect("stage the old devices");
    fs::rename(&staged, &devices).expect("put the serial back");
    let back = poll_until(|| stream.last_frame().contains("emulator-5580"));
    kill_group(kill.id(), Signal::CONT);
    let killed = finish(kill);

    assert!(gone, "the stream never showed the serial gone");
    assert!(back, "the stream never showed the serial back");
    assert_eq!(killed.code, 0, "{killed:?}");
}

/// A stop whose wait for the streams runs out fails and leaves the unit running: it never ends
/// the unit while a stream may still show the emulator.
#[test]
fn a_stop_no_stream_answers_fails_and_leaves_the_unit_running() {
    let sandbox = Sandbox::new();
    let world = World::install(&sandbox);
    let stream = world.track_devices_long(&sandbox);
    assert!(
        poll_until(|| !world.streamed().is_empty()),
        "the stream never began"
    );
    let started = run(sandbox.command(
        "systemd-run",
        &["--user", "--unit=devlab-emu-0", "emulator", "-port", "5580"],
    ));
    assert_eq!(started.code, 0, "{started:?}");
    world.settle_trackers();
    stream.freeze();

    let stopped = run(sandbox.command("systemctl", &["--user", "stop", "devlab-emu-0"]));
    let active = run(sandbox.command(
        "systemctl",
        &["--user", "is-active", "--quiet", "devlab-emu-0"],
    ));
    stream.thaw();

    assert_eq!(
        (stopped.code, stopped.stderr.as_str()),
        (
            1,
            "fake systemctl: an adb track stream never showed emulator-5580 gone within 10 s\n"
        ),
        "{stopped:?}"
    );
    assert_eq!(active.code, 0, "the unit ended: {active:?}");
}

/// A process is alive while its /proc entry exists and it isn't a zombie waiting to be reaped.
fn alive(pid: u32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(") ")
            .is_some_and(|(_, rest)| !rest.starts_with('Z'))
    })
}

#[test]
fn a_line_typed_into_a_pane_that_outlives_its_deadline_goes_with_its_whole_group() {
    let sandbox = Sandbox::new();
    let herdr = crate::support::herdr::FakeHerdr::start(&sandbox);
    herdr.line_deadline(Duration::from_millis(500));
    herdr.nameless("nameless");
    for pane in ["p1", "nameless"] {
        let pidfile = sandbox.path(format!("{pane}.pid"));
        let ended = herdr.lines_ended();
        // The line starts a process of its own and waits on it, past the line's deadline.
        herdr.type_line(
            pane,
            &format!("sleep 600 & echo $! > {}; wait", pidfile.display()),
        );

        assert!(
            poll_until(|| herdr.lines_ended() > ended),
            "{pane}: never ended"
        );
        let pid: u32 = fs::read_to_string(&pidfile)
            .unwrap_or_else(|e| panic!("{pane}: no pid: {e}"))
            .trim()
            .parse()
            .unwrap();
        assert!(
            poll_until(|| !alive(pid)),
            "{pane}: the line's own process {pid} outlived it"
        );
    }
}
