//! The emulators devlab runs: AVDs made with avdmanager, each emulator run as a transient
//! systemd user unit (`systemd-run --user`) so it outlives whoever asked for it and can be
//! stopped cleanly.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::adb::{AdbCli, android_home, tool};
use crate::process;
use factory_core::lab::emulator::{
    arg_of_exec_start, avd_name, image_of_config, image_of_level, level_avd_name, level_of_image,
    newest_image, ram_of_config, slot_of_avd,
};
use factory_core::lab::slots::shq;

/// How long `systemctl` and `systemd-run` may take.
const TIMEOUT: Duration = Duration::from_secs(30);
/// How long avdmanager may take to make an AVD.
const AVD_TIMEOUT: Duration = Duration::from_secs(120);
/// How long `systemctl stop` may take on an emulator.
const STOP_TIMEOUT: Duration = Duration::from_secs(60);
/// How many more times a start is tried while a unit of its name still ends.
const NAME_TRIES: u32 = 3;
/// The file in an AVD's folder that says its emulator's last boot began and neither finished
/// nor was discarded: the next start discards it first (#309).
const DISCARD_PENDING: &str = "devlab-discard-pending";

/// One emulator to boot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmulatorSpec {
    pub idx: u32,
    /// `devlab-<idx>`, or [`avd_for`]'s for an API level.
    pub avd: String,
    /// The API level asked for; none takes the machine's image.
    pub api: Option<u32>,
    /// `devlab-emu-<idx>`.
    pub unit: String,
    pub port: u32,
    pub serial: String,
    /// The machine config's system image, which the slot's own AVD follows; empty makes a new one
    /// from the newest installed and leaves one that exists as it is.
    pub image: String,
    /// The guest's memory.
    pub guest_mb: i64,
    pub device: String,
    pub gpu: String,
}

/// The user's systemd and the Android SDK.
pub struct SystemdEmulators {
    /// The pause between two looks at whether a unit has ended.
    pub look_every: Duration,
}

fn systemctl(args: &[&str], timeout: Duration) -> bool {
    systemctl_exit(args, timeout) == Some(0)
}

/// `systemctl --user <args>`'s exit code; none when it gave none: it could not start, outlived
/// `timeout` or was killed by a signal.
fn systemctl_exit(args: &[&str], timeout: Duration) -> Option<i32> {
    let mut cmd = Command::new("systemctl");
    cmd.arg("--user")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    process::run(cmd, timeout).ok()?.status.code()
}

/// Whether the emulator of active unit `unit` runs `avd` with `-gpu` `gpu`; not when systemd doesn't
/// show it.
fn runs_as(unit: &str, avd: &str, gpu: &str) -> bool {
    let mut cmd = Command::new("systemctl");
    cmd.args(["--user", "show", "--property=ExecStart", "--value", unit])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let Ok(out) = process::run(cmd, TIMEOUT) else {
        return false;
    };
    let shown = String::from_utf8_lossy(&out.stdout);
    arg_of_exec_start(&shown, "-gpu") == Some(gpu) && arg_of_exec_start(&shown, "-avd") == Some(avd)
}

/// What `systemctl is-active`'s exit says of a unit: 0 that it runs, 3 (systemd's "program is
/// not running") and 4 ("no such unit", newer systemd's word for one that ended and was
/// collected) that it does not. Any other exit, or none, says nothing of it.
fn is_active_answer(exit: Option<i32>) -> Option<bool> {
    match exit {
        Some(0) => Some(true),
        Some(3 | 4) => Some(false),
        _ => None,
    }
}

/// Whether systemd-run was refused because a unit of the name is still loaded.
fn name_taken(out: &std::process::Output) -> bool {
    !out.status.success() && String::from_utf8_lossy(&out.stderr).contains("already loaded")
}

/// Where avdmanager writes AVDs: `ANDROID_AVD_HOME`, else `ANDROID_USER_HOME/avd`, else
/// (newer SDKs) `$XDG_CONFIG_HOME/.android/avd`, else `~/.android/avd`.
fn avd_homes() -> Vec<PathBuf> {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    let home = PathBuf::from(var("HOME").unwrap_or_default());
    let mut out = Vec::new();
    if let Some(dir) = var("ANDROID_AVD_HOME") {
        out.push(PathBuf::from(dir));
    }
    if let Some(dir) = var("ANDROID_USER_HOME") {
        out.push(PathBuf::from(dir).join("avd"));
    }
    out.push(
        var("XDG_CONFIG_HOME")
            .map_or_else(|| home.join(".config"), PathBuf::from)
            .join(".android/avd"),
    );
    out.push(home.join(".android/avd"));
    out
}

/// The folder of AVD `name`, which holds its config.ini and its snapshots.
fn avd_dir(name: &str) -> Option<PathBuf> {
    avd_ini(name)?.parent().map(Path::to_path_buf)
}

fn avd_ini(name: &str) -> Option<PathBuf> {
    avd_homes()
        .into_iter()
        .map(|h| h.join(format!("{name}.avd/config.ini")))
        .find(|f| f.is_file())
}

/// The x86_64 system images in the folders `apis` of `root`, as sdkmanager names them.
fn images_in(root: &Path, apis: fs::ReadDir) -> Vec<String> {
    let mut found = Vec::new();
    for api in apis.flatten() {
        let api = api.file_name().to_string_lossy().into_owned();
        let Ok(tags) = fs::read_dir(root.join(&api)) else {
            continue;
        };
        for tag in tags.flatten() {
            let tag = tag.file_name().to_string_lossy().into_owned();
            if root.join(&api).join(&tag).join("x86_64").exists() {
                found.push(format!("system-images;{api};{tag};x86_64"));
            }
        }
    }
    found
}

/// The machine's image: the config's `configured`, else the newest installed.
fn machine_image(configured: &str) -> Result<String, String> {
    if configured.is_empty() {
        auto_image()
    } else {
        Ok(configured.to_owned())
    }
}

/// The installed system image an emulator of API level `api` boots, of the tag of the config's image
/// `configured` where there is one. Else why none, with the levels installed.
pub fn level_image(api: u32, configured: &str) -> Result<String, String> {
    let root = android_home().join("system-images");
    let installed = fs::read_dir(&root).map_or_else(|_| Vec::new(), |apis| images_in(&root, apis));
    image_of_level(&installed, api, configured.split(';').nth(2))
}

/// The AVD emulator `idx` boots for a request of API level `api` (none: any): its own,
/// `devlab-<idx>`, when that is of the level once its next start has it follow the config's image
/// `configured` ([`SystemdEmulators::ensure_avd`]); else one kept for the level beside it.
pub fn avd_for(idx: u32, api: Option<u32>, configured: &str) -> String {
    let own = avd_name(idx);
    let Some(api) = api else {
        return own;
    };
    let level = match avd_ini(&own) {
        Some(ini) if configured.is_empty() => avd_level(&ini),
        _ => machine_image(configured)
            .ok()
            .and_then(|image| level_of_image(&image)),
    };
    if level == Some(api) {
        own
    } else {
        level_avd_name(idx, api)
    }
}

/// Whether emulator `idx`, which runs AVD `avd`, is one a request of API level `api` (none: any) may
/// have as it runs. The level is that of the image the AVD was made from: the config may name
/// another by now, which the AVD follows only at its next start.
pub fn serves(idx: u32, avd: &str, api: Option<u32>) -> bool {
    match api {
        None => avd == avd_name(idx),
        Some(_) => avd_ini(avd).and_then(|ini| avd_level(&ini)) == api,
    }
}

/// The API level of the AVD whose config.ini is `ini`: that of its system image.
fn avd_level(ini: &Path) -> Option<u32> {
    level_of_image(&image_of_config(&fs::read_to_string(ini).ok()?)?)
}

/// The newest x86_64 system image installed ([`newest_image`]).
fn auto_image() -> Result<String, String> {
    let root = android_home().join("system-images");
    let Ok(apis) = fs::read_dir(&root) else {
        return Err(format!(
            "no system images under {}: sdkmanager \"system-images;android-35;google_apis;x86_64\"",
            root.display()
        ));
    };
    newest_image(&images_in(&root, apis))
        .ok_or_else(|| "no x86_64 system image of a released Android is installed".to_owned())
}

/// The AVD's config.ini, tuned for headless test runs of a guest of `guest_mb`.
fn tune(ini: &Path, guest_mb: i64) -> Result<(), String> {
    let guest = guest_mb.to_string();
    let tune: [(&str, &str); 5] = [
        ("hw.ramSize", &guest),
        ("hw.keyboard", "yes"),
        ("disk.dataPartition.size", "6G"),
        ("hw.audioInput", "no"),
        ("hw.audioOutput", "no"),
    ];
    let text = fs::read_to_string(ini).unwrap_or_default();
    let mut lines: Vec<String> = text
        .lines()
        .filter(|l| !l.is_empty())
        .filter(|l| {
            let key = l.split('=').next().unwrap_or("").trim();
            !tune.iter().any(|(k, _)| *k == key)
        })
        .map(str::to_owned)
        .collect();
    lines.extend(tune.iter().map(|(k, v)| format!("{k}={v}")));
    fs::write(ini, lines.join("\n") + "\n").map_err(|e| {
        format!(
            "could not write {}: {e}; run: chmod u+w {}",
            ini.display(),
            shq(&ini.to_string_lossy())
        )
    })
}

/// An AVD devlab made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Avd {
    pub name: String,
    pub dir: PathBuf,
    /// The slot it is of, and its API level when it is one kept for a level.
    pub idx: u32,
    pub api: Option<u32>,
}

/// The AVDs devlab made, by name: each the one a slot would boot, when two folders hold one of the
/// name. Else why a folder of them can't be read.
pub fn avds() -> Result<Vec<Avd>, String> {
    let mut found = std::collections::BTreeMap::new();
    for home in avd_homes() {
        let entries = match fs::read_dir(&home) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            entries => entries.map_err(|e| format!("{}: {e}", home.display()))?,
        };
        for entry in entries.flatten() {
            let file = entry.file_name().to_string_lossy().into_owned();
            let Some(name) = file.strip_suffix(".avd") else {
                continue;
            };
            let dir = entry.path();
            if let Some((idx, api)) = slot_of_avd(name)
                && dir.join("config.ini").is_file()
            {
                found.entry(name.to_owned()).or_insert(Avd {
                    name: name.to_owned(),
                    dir,
                    idx,
                    api,
                });
            }
        }
    }
    Ok(found.into_values().collect())
}

/// The command that deletes AVD `name`, its data with it.
pub fn delete_command(name: &str) -> String {
    format!(
        "{} delete avd -n {}",
        shq(&tool("avdmanager").to_string_lossy()),
        shq(name)
    )
}

/// Makes the spec's AVD from system image `image`, in place of one of the name.
fn create_avd(spec: &EmulatorSpec, image: &str) -> Result<(), String> {
    let mut cmd = Command::new(tool("avdmanager"));
    cmd.args(["create", "avd", "-n", &spec.avd, "-k", image, "-d"])
        .arg(&spec.device)
        .arg("--force")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // avdmanager asks whether to make a custom hardware profile: no.
    let out = spawn_answering(cmd, b"no\n");
    let ini = avd_ini(&spec.avd);
    match (out, ini) {
        (Ok((true, _)), Some(ini)) => tune(&ini, spec.guest_mb),
        (out, _) => {
            let said = match out {
                Ok((_, text)) => text,
                Err(e) => e,
            };
            Err(format!(
                "avdmanager could not create {} from {image}: {}",
                spec.avd,
                // It ends some errors with a line that says "null".
                said.trim()
                    .lines()
                    .rfind(|line| line.trim() != "null")
                    .unwrap_or("")
            ))
        }
    }
}

impl SystemdEmulators {
    /// Makes the spec's AVD if it has none, and has one it has follow the config: one made from
    /// another image is made anew, which loses its data, and one whose guest has another memory
    /// gets the new one and boots cold once, since its quick-boot snapshot holds the old. A slot's
    /// own AVD stays as it is while the config names no image. The caller holds the slot, so an
    /// emulator that still runs on it is nobody's, and is stopped before its AVD is touched. Else
    /// why not (exit 77).
    pub fn ensure_avd(&self, spec: &EmulatorSpec) -> Result<(), String> {
        let level = spec.api.filter(|_| spec.avd != avd_name(spec.idx));
        let Some(ini) = avd_ini(&spec.avd) else {
            let image = match level {
                Some(api) => level_image(api, &spec.image)?,
                None => machine_image(&spec.image)?,
            };
            return create_avd(spec, &image);
        };
        let text = fs::read_to_string(&ini)
            .map_err(|e| format!("could not read {}: {e}", ini.display()))?;
        let image = match level {
            Some(api) => level_image(api, &spec.image)?,
            None => spec.image.clone(),
        };
        // An AVD whose image can't be told keeps its data.
        let old = image_of_config(&text).filter(|old| !image.is_empty() && *old != image);
        if let Some(old) = old {
            if !android_home().join(image.replace(';', "/")).is_dir() {
                return Err(format!(
                    "emulatorImage {image} is not installed; install it with: sdkmanager \"{image}\""
                ));
            }
            self.end(spec)?;
            create_avd(spec, &image)?;
            eprintln!(
                "factory: lab: made {} anew from {image}; it was of {old}, and its data is gone",
                spec.avd
            );
        } else if ram_of_config(&text) != Some(spec.guest_mb.to_string().as_str()) {
            self.end(spec)?;
            if let Some(dir) = ini.parent() {
                remove_snapshot(&dir.join("snapshots/default_boot"))?;
            }
            tune(&ini, spec.guest_mb)?;
        }
        Ok(())
    }

    /// Stops what still runs on the spec's slot; an error while its unit may run on.
    fn end(&self, spec: &EmulatorSpec) -> Result<(), String> {
        if self.unit_active(&spec.unit) == Some(false) {
            return Ok(());
        }
        AdbCli.emu_kill(&spec.serial);
        if self.await_end(&spec.unit) {
            return Ok(());
        }
        Err(format!(
            "{} would not stop, so {} can't follow the config; run: systemctl --user stop {}",
            spec.unit,
            spec.avd,
            shq(&spec.unit)
        ))
    }

    /// Starts the spec's unit, unless it runs; else why not (exit 77).
    pub fn start(&self, spec: &EmulatorSpec) -> Result<(), String> {
        // A boot that began and neither finished nor was discarded left its mark: its discard
        // finishes before the AVD boots again, so the start neither takes the half-booted
        // emulator as it runs nor loads its snapshot. The mark is made before the boot begins,
        // so a cleanup that can write nothing still leaves it.
        let avd = avd_dir(&spec.avd);
        if let Some(dir) = &avd {
            let mark = dir.join(DISCARD_PENDING);
            if mark.exists() {
                self.discard(&spec.unit, &spec.avd)
                    .map_err(|why| format!("could not start {}: {why}", spec.unit))?;
            }
            fs::write(&mark, "").map_err(|e| {
                format!(
                    "could not start {}: could not write {}: {e}; run: chmod u+w {}",
                    spec.unit,
                    mark.display(),
                    shq(&dir.to_string_lossy())
                )
            })?;
        }
        if self.unit_active(&spec.unit) == Some(true) {
            // One that runs another AVD or GPU, or one systemd doesn't show, boots again.
            if runs_as(&spec.unit, &spec.avd, &spec.gpu) {
                return Ok(());
            }
            self.stop(&spec.unit, &spec.serial, &AdbCli);
        }
        systemctl(&["reset-failed", &spec.unit], TIMEOUT);
        let sdk = android_home().to_string_lossy().into_owned();
        // The emulator looks only in ANDROID_AVD_HOME and ~/.android/avd: name the folder
        // avdmanager used.
        let avd_home = avd
            .as_ref()
            .and_then(|dir| dir.parent().map(Path::to_path_buf))
            .map(|dir| dir.to_string_lossy().into_owned())
            .unwrap_or_default();
        let run = || {
            let mut cmd = Command::new("systemd-run");
            cmd.args([
                "--user".to_owned(),
                "--quiet".to_owned(),
                "--collect".to_owned(),
                format!("--unit={}", spec.unit),
                format!("--description=devlab emulator {}", spec.idx),
                format!("--setenv=ANDROID_HOME={sdk}"),
                format!("--setenv=ANDROID_SDK_ROOT={sdk}"),
                format!("--setenv=ANDROID_AVD_HOME={avd_home}"),
            ])
            .arg(tool("emulator"))
            .args([
                "-avd".to_owned(),
                spec.avd.clone(),
                "-port".to_owned(),
                spec.port.to_string(),
                "-no-window".to_owned(),
                "-no-audio".to_owned(),
                "-no-boot-anim".to_owned(),
                "-gpu".to_owned(),
                spec.gpu.clone(),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
            process::run(cmd, TIMEOUT)
        };
        // `is-active` says no of a unit that is still ending, and systemd keeps its name until it
        // has ended. `stop` waits for that.
        let mut ran = run();
        for _ in 0..NAME_TRIES {
            if !ran.as_ref().is_ok_and(name_taken) {
                break;
            }
            systemctl(&["stop", &spec.unit], STOP_TIMEOUT);
            std::thread::sleep(self.look_every);
            ran = run();
        }
        match ran {
            Ok(out) if out.status.success() => Ok(()),
            Ok(out) => {
                // systemd-run said no: the boot never began, so its snapshot stays. A mark left
                // behind costs only a cold boot.
                if let Some(dir) = &avd {
                    let _ = fs::remove_file(dir.join(DISCARD_PENDING));
                }
                Err(format!(
                    "could not start {}: {}",
                    spec.unit,
                    one_line(&String::from_utf8_lossy(&out.stderr))
                ))
            }
            Err(e) => Err(format!("could not start {}: systemd-run: {e}", spec.unit)),
        }
    }

    /// Whether the unit runs; none when systemd gave no answer: its `systemctl` could not ask
    /// (as without the user's bus), could not start, outlived its timeout or was killed, as the
    /// stop of the daemon that ran it can.
    pub fn unit_active(&self, unit: &str) -> Option<bool> {
        is_active_answer(systemctl_exit(&["is-active", "--quiet", unit], TIMEOUT))
    }

    /// Stops the emulator: `emu kill` first, so it saves its snapshot, then the unit.
    pub fn stop(&self, unit: &str, serial: &str, adb: &AdbCli) {
        adb.emu_kill(serial);
        self.await_end(unit);
    }

    /// Stops the emulator of a boot that never finished: its process is killed, so it saves no
    /// snapshot, and AVD `avd`'s quick-boot snapshot is removed, so its next start boots cold
    /// instead of loading the state that failed to boot (#309). Else why not: the unit would
    /// not stop, or the snapshot stays.
    pub fn discard(&self, unit: &str, avd: &str) -> Result<(), String> {
        systemctl(&["kill", "--signal=SIGKILL", unit], TIMEOUT);
        let mut why = Vec::new();
        if !self.await_end(unit) {
            why.push(format!(
                "{unit} would not stop; run: systemctl --user kill --signal=SIGKILL {}",
                shq(unit)
            ));
        }
        if let Some(dir) = avd_dir(avd) {
            if let Err(e) = remove_snapshot(&dir.join("snapshots/default_boot")) {
                why.push(e);
            }
            // The start's mark stays until a discard finishes: the AVD's next start finishes it.
            if why.is_empty()
                && let Err(e) = remove_mark(&dir)
            {
                why.push(e);
            }
        }
        if why.is_empty() {
            Ok(())
        } else {
            Err(why.join("; "))
        }
    }

    /// AVD `avd`'s emulator finished booting: its snapshot is worth keeping again, so its next
    /// start loads it. Else why it could not say so; that next start then boots cold.
    pub fn booted(&self, avd: &str) -> Result<(), String> {
        avd_dir(avd).map_or(Ok(()), |dir| remove_mark(&dir))
    }
}

impl SystemdEmulators {
    /// Waits for `unit` to end, ten looks long, then stops it; whether it ended.
    fn await_end(&self, unit: &str) -> bool {
        for _ in 0..10 {
            if self.unit_active(unit) == Some(false) {
                return true;
            }
            std::thread::sleep(self.look_every);
        }
        systemctl(&["stop", unit], STOP_TIMEOUT)
    }
}

/// Removes quick-boot snapshot `dir`; one that is not there is removed already.
fn remove_snapshot(dir: &Path) -> Result<(), String> {
    match fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!(
            "could not remove {}: {e}; run: chmod -R u+w {} && rm -r {}",
            dir.display(),
            shq(&dir.parent().unwrap_or(dir).to_string_lossy()),
            shq(&dir.to_string_lossy())
        )),
        _ => Ok(()),
    }
}

/// Removes the discard mark of the AVD in folder `avd`; one that is not there is removed already.
fn remove_mark(avd: &Path) -> Result<(), String> {
    let mark = avd.join(DISCARD_PENDING);
    match fs::remove_file(&mark) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!(
            "could not remove {}: {e}; run: chmod u+w {} && rm {}",
            mark.display(),
            shq(&avd.to_string_lossy()),
            shq(&mark.to_string_lossy())
        )),
        _ => Ok(()),
    }
}

/// A tool's message on one line: its non-blank lines, trimmed and joined with `; `.
fn one_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("; ")
}

/// Runs `cmd` with `input` on its stdin: whether it succeeded, and its stderr (else stdout).
fn spawn_answering(cmd: Command, input: &'static [u8]) -> Result<(bool, String), String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut cmd = cmd;
    // process::run spawns; the answer is written by a thread that owns a pipe of its own.
    let (reader, mut writer) = std::io::pipe().map_err(|e| e.to_string())?;
    cmd.stdin(reader);
    std::thread::spawn(move || {
        let _ = writer.write_all(input);
        let _ = tx.send(());
    });
    let out = process::run(cmd, AVD_TIMEOUT).map_err(|e| e.to_string())?;
    let _ = rx.recv_timeout(Duration::from_secs(1));
    let text = if out.stderr.is_empty() {
        String::from_utf8_lossy(&out.stdout).into_owned()
    } else {
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    Ok((out.status.success(), text))
}
