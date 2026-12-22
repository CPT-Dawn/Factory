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

/// Emulator `idx`'s AVD for a request of API level `api`, where its own is of another level:
/// `devlab-<idx>-api<level>`.
pub fn level_avd_name(idx: u32, api: u32) -> String {
    format!("{}-api{api}", avd_name(idx))
}

/// The API level an `android-<level>` folder name says, as system images and AVDs name theirs: 36
/// for `android-36` and for its minor release `android-36.1`.
pub fn api_level(name: &str) -> Option<u32> {
    let level = name.strip_prefix("android-")?;
    let end = level
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(level.len());
    level.get(..end)?.parse().ok()
}

/// The slot AVD `name` is of, and its API level when it is one kept for a level: what [avd_name] and
/// [level_avd_name] made it from. None for an AVD that is not devlab's.
pub fn slot_of_avd(name: &str) -> Option<(u32, Option<u32>)> {
    let rest = name.strip_prefix("devlab-")?;
    let (idx, api) = match rest.split_once("-api") {
        Some((idx, api)) => (idx.parse().ok()?, Some(api.parse().ok()?)),
        None => (rest.parse().ok()?, None),
    };
    let made = api.map_or_else(|| avd_name(idx), |api| level_avd_name(idx, api));
    (made == name).then_some((idx, api))
}

/// What the config.ini in `text` sets `key` to.
fn set_in_config<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().find_map(|line| {
        let (k, value) = line.split_once('=')?;
        (k.trim() == key).then(|| value.trim())
    })
}

/// The system image the AVD of the config.ini in `text` was made from, as sdkmanager names it:
/// `system-images;android-35;google_apis;x86_64` for
/// `image.sysdir.1=system-images/android-35/google_apis/x86_64/`.
pub fn image_of_config(text: &str) -> Option<String> {
    let dir = set_in_config(text, "image.sysdir.1")?;
    let at = dir.find("system-images/")?;
    Some(dir.get(at..)?.trim_end_matches('/').replace('/', ";"))
}

/// The guest's memory the config.ini in `text` asks for, as it is written there.
pub fn ram_of_config(text: &str) -> Option<&str> {
    set_in_config(text, "hw.ramSize")
}

/// Part `n` of system image `image`: 1 is its level's folder, 2 its tag.
fn part(image: &str, n: usize) -> &str {
    image.split(';').nth(n).unwrap_or_default()
}

/// The API level of system image `image`.
pub fn level_of_image(image: &str) -> Option<u32> {
    api_level(part(image, 1))
}

/// How well an image of `tag` serves a phone app's tests, best first: with Google's services, then
/// with 4 KB memory pages, since Android 15's 16 KB images crash in ART (PeekaBus#2415). A Play
/// Store image comes after a google_apis one, which is a debug build.
fn tag_rank(tag: &str) -> usize {
    [
        "google_apis",
        "google_apis_playstore",
        "google_apis_ps16k",
        "google_apis_playstore_ps16k",
        "default",
    ]
    .iter()
    .position(|known| *known == tag)
    .unwrap_or(usize::MAX)
}

/// The released API level the folder name `name` says, with its minor release: (37, 0) for
/// `android-37` and `android-37.0`, (35, 0) for `android-35-ext15`. None for a preview, whose
/// folder has a code name (`android-Baklava`).
fn released(name: &str) -> Option<(u32, u32)> {
    let level = name.strip_prefix("android-")?;
    let level = match level.split_once("-ext") {
        Some((level, ext)) if ext.parse::<u32>().is_ok() => level,
        _ => level,
    };
    match level.split_once('.') {
        Some((major, minor)) => Some((major.parse().ok()?, minor.parse().ok()?)),
        None => Some((level.parse().ok()?, 0)),
    }
}

/// The image of `installed` a machine whose config names none boots: of the highest API level, of
/// the tag that serves best ([tag_rank]), then of the newest minor release. Never a preview; none
/// when there is nothing else.
pub fn newest_image(installed: &[String]) -> Option<String> {
    installed
        .iter()
        .filter_map(|image| Some((released(part(image, 1))?, image)))
        .min_by_key(|((major, minor), image)| {
            (
                std::cmp::Reverse(*major),
                tag_rank(part(image, 2)),
                std::cmp::Reverse(*minor),
                *image,
            )
        })
        .map(|(_, image)| image.clone())
}

/// Which of the system images `installed` (`system-images;android-<level>;<tag>;x86_64`) a request
/// for level `api` boots: one of the tag `tag` the machine config's image has, then of the one that
/// serves best ([tag_rank]), and a whole release before a minor one. Else why there is none, and how
/// to install one.
pub fn image_of_level(installed: &[String], api: u32, tag: Option<&str>) -> Result<String, String> {
    installed
        .iter()
        .filter(|image| level_of_image(image) == Some(api))
        .min_by_key(|image| {
            let of = part(image, 2);
            (
                Some(of) != tag,
                tag_rank(of),
                part(image, 1) != format!("android-{api}"),
                *image,
            )
        })
        .cloned()
        .ok_or_else(|| {
            let levels: std::collections::BTreeSet<u32> =
                installed.iter().filter_map(|image| level_of_image(image)).collect();
            let levels: Vec<String> = levels.iter().map(u32::to_string).collect();
            let have = if levels.is_empty() {
                "none is".to_owned()
            } else {
                format!("installed: {}", levels.join(", "))
            };
            format!(
                "no x86_64 system image of API {api} is installed ({have}); install one with: sdkmanager \"system-images;android-{api};google_apis;x86_64\""
            )
        })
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

/// What a unit's emulator was given for `flag` (`-gpu`, `-avd`), read from its command line as
/// `systemctl show --property=ExecStart --value` shows it (`{ path=... ; argv[]=... ; ... }`);
/// none when it names none.
pub fn arg_of_exec_start<'a>(shown: &'a str, flag: &str) -> Option<&'a str> {
    let (_, argv) = shown.split_once("argv[]=")?;
    let argv = argv.split(" ; ").next()?;
    let mut args = argv.split_whitespace();
    args.find(|a| *a == flag)?;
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
    fn a_level_takes_the_machine_images_tag_then_google_apis_then_any() {
        let images: Vec<String> = [
            "system-images;android-34;google_apis;x86_64",
            "system-images;android-36.1;google_apis;x86_64",
            "system-images;android-36;default;x86_64",
            "system-images;android-36;google_apis_ps16k;x86_64",
            "system-images;android-36;google_apis;x86_64",
        ]
        .map(str::to_owned)
        .to_vec();
        let pick = |api, tag| image_of_level(&images, api, tag);
        assert_eq!(pick(36, Some("google_apis_ps16k")).as_ref(), Ok(&images[3]));
        assert_eq!(pick(36, None).as_ref(), Ok(&images[4]));
        assert_eq!(pick(34, Some("google_apis_ps16k")).as_ref(), Ok(&images[0]));
        assert_eq!(
            pick(33, None).unwrap_err(),
            "no x86_64 system image of API 33 is installed (installed: 34, 36); install one with: sdkmanager \"system-images;android-33;google_apis;x86_64\""
        );
        assert!(
            image_of_level(&[], 34, None)
                .unwrap_err()
                .contains("(none is)")
        );
        assert_eq!(api_level("android-36.1"), Some(36));
        assert_eq!(api_level("android-Baklava"), None);
    }

    #[test]
    fn the_newest_image_is_of_a_released_level_and_has_4_kb_pages_where_one_does() {
        let newest = |images: &[&str]| {
            let images: Vec<String> = images
                .iter()
                .map(|image| format!("system-images;{image};x86_64"))
                .collect();
            newest_image(&images).map(|image| {
                image
                    .trim_start_matches("system-images;")
                    .trim_end_matches(";x86_64")
                    .to_owned()
            })
        };
        for (installed, wanted) in [
            // A level with a minor release is that level, not 0.
            (
                &["android-36;google_apis", "android-37.0;google_apis"][..],
                Some("android-37.0;google_apis"),
            ),
            (
                &["android-36;google_apis", "android-36.1;google_apis"],
                Some("android-36.1;google_apis"),
            ),
            // A preview is never the newest, nor taken alone.
            (
                &["android-34;google_apis", "android-Baklava;google_apis"],
                Some("android-34;google_apis"),
            ),
            (&["android-Baklava;google_apis"], None),
            // 4 KB pages first within a level; a newer level before an older one.
            (
                &["android-35;google_apis_ps16k", "android-35;google_apis"],
                Some("android-35;google_apis"),
            ),
            (
                &["android-36.1;google_apis_ps16k", "android-36;google_apis"],
                Some("android-36;google_apis"),
            ),
            (
                &["android-34;google_apis", "android-35;google_apis_ps16k"],
                Some("android-35;google_apis_ps16k"),
            ),
            (
                &[
                    "android-35;android-wear",
                    "android-35;google_apis_ps16k",
                    "android-35;google_apis_playstore",
                ],
                Some("android-35;google_apis_playstore"),
            ),
            (
                &["android-35-ext15;google_apis", "android-34;google_apis"],
                Some("android-35-ext15;google_apis"),
            ),
            (&[], None),
        ] {
            assert_eq!(newest(installed).as_deref(), wanted, "{installed:?}");
        }
    }

    #[test]
    fn a_level_with_only_a_play_store_image_boots_that() {
        let images = ["system-images;android-29;google_apis_playstore;x86_64".to_owned()];
        assert_eq!(
            image_of_level(&images, 29, Some("google_apis")).as_ref(),
            Ok(&images[0])
        );
    }

    #[test]
    fn a_config_ini_says_the_image_and_the_memory_of_its_avd() {
        let ini = "avd.ini.encoding=UTF-8\nimage.sysdir.1=system-images/android-35/google_apis_ps16k/x86_64/\nhw.ramSize = 2048\n";
        assert_eq!(
            image_of_config(ini).as_deref(),
            Some("system-images;android-35;google_apis_ps16k;x86_64")
        );
        assert_eq!(ram_of_config(ini), Some("2048"));
        assert_eq!(image_of_config("avd.ini.encoding=UTF-8\n"), None);
        assert_eq!(ram_of_config("avd.ini.encoding=UTF-8\n"), None);
    }

    #[test]
    fn an_avds_name_says_its_slot_and_level_only_when_devlab_made_it() {
        assert_eq!(slot_of_avd("devlab-0"), Some((0, None)));
        assert_eq!(slot_of_avd("devlab-12-api34"), Some((12, Some(34))));
        for other in [
            "Pixel_6",
            "devlab-",
            "devlab-a",
            "devlab-01",
            "devlab-0-api",
            "devlab-0-api34x",
        ] {
            assert_eq!(slot_of_avd(other), None, "{other}");
        }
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
    fn a_units_gpu_and_avd_are_read_from_the_command_line_systemd_shows() {
        let shown = "{ path=/sdk/emulator/emulator ; argv[]=/sdk/emulator/emulator -avd devlab-0 -port 5580 -no-window -gpu host ; ignore_errors=no ; start_time=[n/a] ; pid=4242 ; code=(null) ; status=0/0 }\n";
        assert_eq!(arg_of_exec_start(shown, "-gpu"), Some("host"));
        assert_eq!(arg_of_exec_start(shown, "-avd"), Some("devlab-0"));
        let none = "{ path=/sdk/emulator/emulator ; argv[]=/sdk/emulator/emulator -avd devlab-0 ; ignore_errors=no }";
        assert_eq!(arg_of_exec_start(none, "-gpu"), None);
        // A flag past argv[] is no flag of the emulator's.
        assert_eq!(
            arg_of_exec_start("{ argv[]=emulator -gpu ; path=-gpu host }", "-gpu"),
            None
        );
        assert_eq!(arg_of_exec_start("", "-gpu"), None);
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
