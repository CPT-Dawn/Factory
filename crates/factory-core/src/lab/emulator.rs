//! The life of an emulator devlab boots: AVD `devlab-<i>`, run as the transient user unit
//! `devlab-emu-<i>` on console port `base + 2i` (serial `emulator-<port>`).
//!
//! An emulator is [State::Booting] from the grant that asks for it until the one who boots it
//! sees it boot, and [State::Ready] from then on. It is only ever marked ready by that look
//! ([boot_step]); a booting emulator whose booter died is stopped and forgotten
//! ([after_restart]), never marked ready.

/// Seconds a booting emulator has to finish.
pub const BOOT_TIMEOUT_SEC: u64 = 240;

/// The note acquire writes before it boots `n` emulators.
pub fn booting_note(n: usize) -> String {
    format!("booting {n} emulator(s), about a minute (quick boot) or three (first boot)")
}

pub fn unit_name(idx: u32) -> String {
    format!("devlab-emu-{idx}")
}

pub fn avd_name(idx: u32) -> String {
    format!("devlab-{idx}")
}

/// Emulator `idx`'s console port.
pub fn port_of(idx: u32, base: u32) -> u32 {
    base + 2 * idx
}

pub fn serial_of(idx: u32, base: u32) -> String {
    format!("emulator-{}", port_of(idx, base))
}

/// The index devlab boots the emulator of `serial` at, on console ports from `base`; none for a
/// serial devlab never gives one of its emulators.
pub fn index_of(serial: &str, base: u32) -> Option<u32> {
    let above = serial
        .strip_prefix("emulator-")?
        .parse::<u32>()
        .ok()?
        .checked_sub(base)?;
    (above % 2 == 0).then_some(above / 2)
}

/// The `n` lowest indexes not in `used`.
pub fn free_indexes(used: &[u32], n: u32) -> Vec<u32> {
    (0..)
        .filter(|i| !used.contains(i))
        .take(n as usize)
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Booting,
    Ready,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Booting => "booting",
            State::Ready => "ready",
        }
    }

    pub fn from_word(word: &str) -> State {
        if word == "ready" {
            State::Ready
        } else {
            State::Booting
        }
    }
}

/// One look at a booting emulator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Look {
    /// Its unit is active: the emulator process runs. None: systemd gave no answer, which says
    /// nothing of the emulator.
    pub unit_active: Option<bool>,
    /// adb lists it as `device`.
    pub attached: bool,
    /// `sys.boot_completed` is 1.
    pub boot_completed: bool,
    /// Seconds since its boot began.
    pub elapsed_sec: u64,
}

/// What a look says of a booting emulator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Boot {
    /// Still booting: look again.
    Wait,
    Ready,
    /// It will not boot: why (exit 77). It is stopped and forgotten.
    Failed(String),
}

/// Ready only while its process runs, adb lists it and it says it finished booting.
pub fn boot_step(idx: u32, serial: &str, look: Look) -> Boot {
    let unit = unit_name(idx);
    let log = format!("see: journalctl --user -u {unit} -n 50");
    if look.unit_active == Some(false) {
        return Boot::Failed(format!("{unit} exited while booting; {log}"));
    }
    if look.unit_active == Some(true) && look.attached && look.boot_completed {
        return Boot::Ready;
    }
    if look.elapsed_sec >= BOOT_TIMEOUT_SEC {
        return Boot::Failed(format!(
            "{serial} did not finish booting in {BOOT_TIMEOUT_SEC} s; {log}"
        ));
    }
    Boot::Wait
}

/// The `-gpu` an emulator renders with when the machine config names none and the host has a
/// GPU that works: about half the CPU of software rendering (Factory#306).
pub const HOST_GPU: &str = "host";
/// The `-gpu` an emulator renders with on a host with no GPU that works, or none devlab is sure of.
pub const SOFTWARE_GPU: &str = "swiftshader_indirect";

/// The `-gpu` an emulator boots with: the machine config's `emulatorGpu` when it names one, else
/// [HOST_GPU] when `host_gpu_works` says so, else [SOFTWARE_GPU]. The host is probed only when
/// the config names none.
pub fn pick_gpu(configured: Option<&str>, host_gpu_works: impl FnOnce() -> bool) -> String {
    match configured {
        Some(gpu) => gpu.to_owned(),
        None if host_gpu_works() => HOST_GPU.to_owned(),
        None => SOFTWARE_GPU.to_owned(),
    }
}

/// The `-gpu` a unit's emulator runs with, read from its command line as
/// `systemctl show --property=ExecStart --value` shows it (`{ path=... ; argv[]=... ; ... }`);
/// none when it names none.
pub fn gpu_of_exec_start(shown: &str) -> Option<&str> {
    let (_, argv) = shown.split_once("argv[]=")?;
    let argv = argv.split(" ; ").next()?;
    let mut args = argv.split_whitespace();
    args.find(|a| *a == "-gpu")?;
    args.next()
}

/// What a daemon that starts does with an emulator an earlier daemon left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settle {
    Keep,
    /// Its booter died with that daemon: stop its unit and forget it.
    StopAndForget,
}

pub fn after_restart(state: State) -> Settle {
    match state {
        State::Ready => Settle::Keep,
        State::Booting => Settle::StopAndForget,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_serial_names_the_index_devlab_boots_it_at_if_any() {
        assert_eq!(index_of("emulator-5580", 5580), Some(0));
        assert_eq!(index_of("emulator-5584", 5580), Some(2));
        assert_eq!(index_of("emulator-5581", 5580), None);
        assert_eq!(index_of("emulator-5554", 5580), None);
        assert_eq!(index_of("FAKETABLET01", 5580), None);
    }

    fn look(
        unit_active: Option<bool>,
        attached: bool,
        boot_completed: bool,
        elapsed_sec: u64,
    ) -> Look {
        Look {
            unit_active,
            attached,
            boot_completed,
            elapsed_sec,
        }
    }

    #[test]
    fn emulators_are_named_by_index() {
        assert_eq!(
            (unit_name(0), avd_name(1), serial_of(1, 5580)),
            (
                "devlab-emu-0".to_owned(),
                "devlab-1".to_owned(),
                "emulator-5582".to_owned()
            )
        );
        assert_eq!(free_indexes(&[0, 2], 2), vec![1, 3]);
    }

    #[test]
    fn a_boot_ends_ready_dead_or_late() {
        assert_eq!(
            boot_step(0, "emulator-5580", look(Some(true), true, true, 3)),
            Boot::Ready
        );
        assert_eq!(
            boot_step(0, "emulator-5580", look(Some(true), true, false, 3)),
            Boot::Wait
        );
        assert_eq!(
            boot_step(0, "emulator-5580", look(Some(false), true, true, 3)),
            Boot::Failed(
                "devlab-emu-0 exited while booting; see: journalctl --user -u devlab-emu-0 -n 50"
                    .into()
            )
        );
        assert_eq!(
            boot_step(0, "emulator-5580", look(Some(true), false, false, 240)),
            Boot::Failed(
                "emulator-5580 did not finish booting in 240 s; see: journalctl --user -u devlab-emu-0 -n 50"
                    .into()
            )
        );
    }

    #[test]
    fn a_look_systemd_gave_no_answer_to_waits_for_the_next() {
        assert_eq!(
            boot_step(0, "emulator-5580", look(None, true, true, 3)),
            Boot::Wait
        );
        assert_eq!(
            boot_step(0, "emulator-5580", look(None, true, false, 240)),
            Boot::Failed(
                "emulator-5580 did not finish booting in 240 s; see: journalctl --user -u devlab-emu-0 -n 50"
                    .into()
            )
        );
    }

    #[test]
    fn the_configured_gpu_wins_else_the_host_gpu_when_it_works_else_software() {
        let unasked = || -> bool { panic!("the host was probed although the config names a GPU") };
        assert_eq!(
            pick_gpu(Some("swiftshader_indirect"), unasked),
            "swiftshader_indirect"
        );
        assert_eq!(pick_gpu(Some("host"), unasked), "host");
        assert_eq!(pick_gpu(None, || true), "host");
        assert_eq!(pick_gpu(None, || false), "swiftshader_indirect");
    }

    #[test]
    fn a_units_gpu_is_read_from_the_command_line_systemd_shows() {
        let shown = "{ path=/sdk/emulator/emulator ; argv[]=/sdk/emulator/emulator -avd devlab-0 -port 5580 -no-window -gpu host ; ignore_errors=no ; start_time=[n/a] ; pid=4242 ; code=(null) ; status=0/0 }\n";
        assert_eq!(gpu_of_exec_start(shown), Some("host"));
        let none = "{ path=/sdk/emulator/emulator ; argv[]=/sdk/emulator/emulator -avd devlab-0 ; ignore_errors=no }";
        assert_eq!(gpu_of_exec_start(none), None);
        // A flag past argv[] is no flag of the emulator's.
        assert_eq!(
            gpu_of_exec_start("{ argv[]=emulator -gpu ; path=-gpu host }"),
            None
        );
        assert_eq!(gpu_of_exec_start(""), None);
    }

    #[test]
    fn a_booting_emulator_left_by_a_dead_daemon_is_stopped_not_kept() {
        assert_eq!(after_restart(State::Booting), Settle::StopAndForget);
        assert_eq!(after_restart(State::Ready), Settle::Keep);
    }

    proptest! {
        #[test]
        fn an_emulator_not_known_to_run_is_never_ready(
            active in any::<Option<bool>>(), attached in any::<bool>(), done in any::<bool>(), t in 0u64..500
        ) {
            if boot_step(0, "emulator-5580", look(active, attached, done, t)) == Boot::Ready {
                prop_assert!(active == Some(true) && attached && done);
            }
        }
    }
}
