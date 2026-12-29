//! The machine config (`~/.config/devlab/config.json`, optional) and a project's `devlab.json`,
//! read from their text, and the per-owner slot and device caps they set.

use std::time::Duration;

use serde_json::{Map, Value};

/// A config file that can't be used: the line devlab prints, exit 3.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError(pub String);

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

/// What the lab reads from the machine config.
#[derive(Debug, Clone, PartialEq)]
pub struct MachineConfig {
    /// Process names that own a lease: the nearest such ancestor of the caller.
    pub owner_names: Vec<String>,
    /// Default seconds acquire waits for a free slot.
    pub wait_sec: f64,
    /// Stack slots of a project one owner may hold, for projects whose devlab.json sets none.
    pub max_slots_per_owner: Option<u32>,
    /// Phones one owner may hold, for projects whose devlab.json sets none.
    pub max_devices_per_owner: Option<u32>,
    /// RAM a stack is expected to take, and what the host must keep free after it.
    pub stack_ram_mb: i64,
    pub host_floor_mb: i64,
    /// What a `devlab job` books until one of its name in its repo was measured (`jobRamMB`).
    pub job_ram_mb: i64,
    /// Emulators devlab runs at once.
    pub max_emulators: u32,
    /// The system image the slots' own AVDs are made from, and made anew from once it changes; empty
    /// makes new ones from the newest installed and leaves those that exist.
    pub emulator_image: String,
    pub emulator_device: String,
    /// The emulator's `-gpu` (`emulatorGpu`); none, the default, picks `host` on a host whose
    /// GPU works and `swiftshader_indirect` elsewhere.
    pub emulator_gpu: Option<String>,
    /// Console port of emulator 0; emulator i uses base + 2i.
    pub emulator_port_base: u32,
    /// The memory an emulator's guest has (`emulatorGuestMB`), at least [`EMULATOR_GUEST_MB`].
    pub emulator_guest_mb: i64,
    /// What room books for an emulator (`emulatorRamMB`): by default its guest and
    /// [`EMULATOR_OVERHEAD_MB`].
    pub emulator_ram_mb: i64,
    /// Keep the screen on while plugged in.
    pub prep_stay_awake: bool,
    /// Turn animations off, for steadier UI tests.
    pub prep_animations_off: bool,
    /// Minutes a ready emulator no lease holds runs before it is stopped.
    pub emulator_idle_min: f64,
    /// Minutes a stack devlab started runs with no lease on its slot before it is stopped.
    pub stack_idle_min: f64,
    /// Minutes a leased device's lease may run nothing before a waiter for that kind of device
    /// may take it.
    pub device_idle_min: f64,
    /// Post a desktop notification when a phone's readiness changes.
    pub notify: bool,
    /// Seconds between two probes of each free phone's readiness: two minutes (#72).
    pub readiness_check_sec: f64,
    /// The systemd user slice the CI runners run in (`ciSlice`), whose headroom no grant may
    /// count on (#84) and whose processes the kill guard keeps agents off. Empty, the default,
    /// means no CI here: nothing is set aside or guarded.
    pub ci_slice: String,
    /// Devices the lab never touches, by adb serial (`reservedDevices`): left out of adb's list
    /// before anything reads it, so none is listed, granted, prepped, probed, counted toward a
    /// cap or said to be hidden. A desk display that stays plugged in is one.
    pub reserved_devices: Vec<String>,
}

/// The memory of an emulator's guest by default, and the least the config may give it: the emulator
/// raises a smaller `hw.ramSize` to this itself, so room would book less than it takes.
pub const EMULATOR_GUEST_MB: i64 = 2560;

/// What an emulator takes on the host beside its guest's memory: two at once held 8.2 to 9.0 GB
/// resident on 2026-12-22, 1.5 to 2.0 GB each above guests of 2560 MB (PeekaBus#2415).
pub const EMULATOR_OVERHEAD_MB: i64 = 2048;

impl Default for MachineConfig {
    fn default() -> MachineConfig {
        MachineConfig {
            owner_names: vec!["claude".to_owned(), "codex".to_owned()],
            wait_sec: 480.0,
            max_slots_per_owner: None,
            max_devices_per_owner: None,
            stack_ram_mb: 1024,
            host_floor_mb: 2048,
            job_ram_mb: 2048,
            max_emulators: 2,
            emulator_image: String::new(),
            emulator_device: "pixel_6".to_owned(),
            emulator_gpu: None,
            emulator_port_base: 5580,
            emulator_guest_mb: EMULATOR_GUEST_MB,
            emulator_ram_mb: EMULATOR_GUEST_MB + EMULATOR_OVERHEAD_MB,
            prep_stay_awake: true,
            prep_animations_off: true,
            emulator_idle_min: 10.0,
            // A lean stack starts in about 12 s: an idle one isn't worth its memory for long.
            stack_idle_min: 10.0,
            device_idle_min: 10.0,
            notify: true,
            readiness_check_sec: 120.0,
            ci_slice: String::new(),
            reserved_devices: Vec::new(),
        }
    }
}

/// The longest wait between two looks the config can ask for: a year, far beyond any period
/// meant, so a wait of days is kept as asked. A longer one (`1e19`) would put the next look
/// past what a clock can say, and the thread that keeps it would die.
pub const LONGEST_CHECK: Duration = Duration::from_secs(365 * 24 * 60 * 60);

impl MachineConfig {
    /// The time between two looks of the phone probes and the stack sweep: `readinessCheckSec`,
    /// at most [`LONGEST_CHECK`].
    #[must_use]
    pub fn readiness_every(&self) -> Duration {
        Duration::try_from_secs_f64(self.readiness_check_sec)
            .unwrap_or(LONGEST_CHECK)
            .min(LONGEST_CHECK)
    }

    /// Whether device `serial` is reserved: the lab never touches it.
    #[must_use]
    pub fn is_reserved(&self, serial: &str) -> bool {
        self.reserved_devices.iter().any(|s| s == serial)
    }
}

/// A project's local Supabase stack: its directory in the worktree and the CLI that runs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Supabase {
    pub dir: String,
    pub cli: String,
    /// Services `supabase start` leaves out (`-x`), for a leaner stack (#84).
    pub exclude: Vec<String>,
}

/// A project's `devlab.json`. Maps keep the order the file wrote them in, which is the order
/// their exports are printed in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectConfig {
    pub name: String,
    /// How many stack slots the project may run at once.
    pub max_slots: u32,
    /// Overrides the machine config's cap.
    pub max_slots_per_owner: Option<u32>,
    /// Overrides the machine config's device cap.
    pub max_devices_per_owner: Option<u32>,
    /// Slot n adds n * slot_stride to every port.
    pub slot_stride: u32,
    /// Host ports the project's own servers use in slot 0, exported under these names.
    pub ports: Vec<(String, u32)>,
    /// Device port -> exported port name (or a port), for `adb reverse`.
    pub reverse: Vec<(String, String)>,
    pub supabase: Option<Supabase>,
    /// Extra exports; `${NAME}` expands to any other exported value.
    pub env: Vec<(String, String)>,
}

/// The machine config in `text`, read from `file` (named in errors).
pub fn machine_config(file: &str, text: &str) -> Result<MachineConfig, ConfigError> {
    let raw = object(file, text)?;
    let mut cfg = MachineConfig::default();
    if let Some(v) = raw.get("ownerNames") {
        cfg.owner_names = v
            .as_array()
            .and_then(|names| {
                names
                    .iter()
                    .map(|n| n.as_str().map(str::to_owned))
                    .collect::<Option<Vec<_>>>()
            })
            .ok_or_else(|| {
                ConfigError(format!("{file}: \"ownerNames\" must be a list of names"))
            })?;
    }
    if let Some(v) = raw.get("waitSec") {
        cfg.wait_sec = v.as_f64().filter(|n| *n >= 0.0).ok_or_else(|| {
            ConfigError(format!("{file}: \"waitSec\" must be a number of seconds"))
        })?;
    }
    for (key, at) in [
        ("emulatorIdleMin", &mut cfg.emulator_idle_min),
        ("stackIdleMin", &mut cfg.stack_idle_min),
        ("deviceIdleMin", &mut cfg.device_idle_min),
    ] {
        if let Some(v) = raw.get(key) {
            *at = v.as_f64().filter(|n| *n >= 0.0).ok_or_else(|| {
                ConfigError(format!("{file}: \"{key}\" must be a number of minutes"))
            })?;
        }
    }
    if let Some(v) = raw.get("emulatorGuestMB") {
        cfg.emulator_guest_mb = v
            .as_i64()
            .filter(|mb| *mb >= EMULATOR_GUEST_MB)
            .ok_or_else(|| {
                ConfigError(format!(
                    "{file}: \"emulatorGuestMB\" must be a whole number of at least {EMULATOR_GUEST_MB}"
                ))
            })?;
        cfg.emulator_ram_mb = cfg.emulator_guest_mb.saturating_add(EMULATOR_OVERHEAD_MB);
    }
    for (key, at) in [
        ("stackRamMB", &mut cfg.stack_ram_mb),
        ("hostFloorMB", &mut cfg.host_floor_mb),
        ("jobRamMB", &mut cfg.job_ram_mb),
        ("emulatorRamMB", &mut cfg.emulator_ram_mb),
    ] {
        if let Some(v) = raw.get(key) {
            *at = v
                .as_f64()
                .map(|n| n as i64)
                .ok_or_else(|| ConfigError(format!("{file}: \"{key}\" must be a number")))?;
        }
    }
    for (key, at) in [
        ("maxEmulators", &mut cfg.max_emulators),
        ("emulatorPortBase", &mut cfg.emulator_port_base),
    ] {
        if let Some(v) = raw.get(key) {
            *at = v
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(|| ConfigError(format!("{file}: \"{key}\" must be a whole number")))?;
        }
    }
    for (key, at) in [
        ("emulatorImage", &mut cfg.emulator_image),
        ("emulatorDevice", &mut cfg.emulator_device),
        ("ciSlice", &mut cfg.ci_slice),
    ] {
        if let Some(v) = raw.get(key) {
            *at = v
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| ConfigError(format!("{file}: \"{key}\" must be a string")))?;
        }
    }
    if let Some(v) = raw.get("emulatorGpu") {
        cfg.emulator_gpu = Some(
            v.as_str()
                .filter(|gpu| !gpu.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| {
                    ConfigError(format!(
                        "{file}: \"emulatorGpu\" must be a -gpu mode of the emulator"
                    ))
                })?,
        );
    }
    if let Some(prep) = raw.get("prep") {
        let prep = prep
            .as_object()
            .ok_or_else(|| ConfigError(format!("{file}: \"prep\" must be an object")))?;
        for (key, at) in [
            ("stayAwake", &mut cfg.prep_stay_awake),
            ("animationsOff", &mut cfg.prep_animations_off),
        ] {
            if let Some(v) = prep.get(key) {
                *at = v.as_bool().ok_or_else(|| {
                    ConfigError(format!("{file}: \"prep.{key}\" must be true or false"))
                })?;
            }
        }
    }
    if let Some(v) = raw.get("notify") {
        cfg.notify = v
            .as_bool()
            .ok_or_else(|| ConfigError(format!("{file}: \"notify\" must be true or false")))?;
    }
    if let Some(v) = raw.get("readinessCheckSec") {
        cfg.readiness_check_sec = v.as_f64().filter(|n| *n > 0.0).ok_or_else(|| {
            ConfigError(format!(
                "{file}: \"readinessCheckSec\" must be a number of seconds above 0"
            ))
        })?;
    }
    if let Some(v) = raw.get("reservedDevices") {
        cfg.reserved_devices = v
            .as_array()
            .and_then(|serials| {
                serials
                    .iter()
                    .map(|s| s.as_str().filter(|s| !s.is_empty()).map(str::to_owned))
                    .collect::<Option<Vec<_>>>()
            })
            .ok_or_else(|| {
                ConfigError(format!(
                    "{file}: \"reservedDevices\" must be a list of adb serials"
                ))
            })?;
    }
    if cfg.ci_slice.contains('/') || cfg.ci_slice.starts_with('.') {
        return Err(ConfigError(format!(
            "{file}: \"ciSlice\" must be a slice's name, such as ci.slice"
        )));
    }
    cfg.max_slots_per_owner = cap(&raw, file, "maxSlotsPerOwner")?;
    cfg.max_devices_per_owner = cap(&raw, file, "maxDevicesPerOwner")?;
    Ok(cfg)
}

/// The serials the machine config in `text` reserves, read alone: an error elsewhere in the
/// config, or a bad entry, drops none of the others, so the lab never touches a reserved device
/// because its config can't be used.
pub fn reserved_devices(text: &str) -> Vec<String> {
    serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|raw| {
            raw.get("reservedDevices")?.as_array().map(|serials| {
                serials
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
        })
        .unwrap_or_default()
}

/// The CI slice the machine config in `text` names (`ciSlice`), read alone for the kill guard,
/// which runs on every tool call: empty when the config names none, can't be read, or names one
/// `machine_config` would refuse.
pub fn ci_slice(text: &str) -> String {
    serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|raw| raw.get("ciSlice")?.as_str().map(str::to_owned))
        .filter(|slice| !slice.contains('/') && !slice.starts_with('.'))
        .unwrap_or_default()
}

/// The project config in `text`, read from `file` (named in errors).
pub fn project_config(file: &str, text: &str) -> Result<ProjectConfig, ConfigError> {
    let raw = object(file, text)?;
    let name = raw.get("name").and_then(Value::as_str).unwrap_or_default();
    if !valid_name(name) {
        return Err(ConfigError(format!(
            "{file}: \"name\" must be lowercase letters, digits and -"
        )));
    }
    let max_slots_per_owner = cap(&raw, file, "maxSlotsPerOwner")?;
    let max_devices_per_owner = cap(&raw, file, "maxDevicesPerOwner")?;
    let whole = |key: &str, default: u32, least: u64| -> Result<u32, ConfigError> {
        match raw.get(key) {
            None => Ok(default),
            Some(v) => v
                .as_u64()
                .filter(|n| *n >= least)
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(|| {
                    ConfigError(format!(
                        "{file}: \"{key}\" must be a whole number, {least} or more"
                    ))
                }),
        }
    };
    let max_slots = whole("maxSlots", 3, 1)?;
    let slot_stride = whole("slotStride", 100, 0)?;
    let ports = entries(&raw, "ports", file, |v| {
        v.as_u64().and_then(|n| u32::try_from(n).ok())
    })?;
    let reverse = entries(&raw, "reverse", file, |v| v.as_str().map(str::to_owned))?;
    let env = entries(&raw, "env", file, |v| v.as_str().map(str::to_owned))?;
    let supabase = match raw.get("supabase") {
        None => None,
        Some(Value::String(dir)) => Some(Supabase {
            dir: dir.clone(),
            cli: "bunx supabase".to_owned(),
            exclude: Vec::new(),
        }),
        Some(Value::Object(o)) => {
            let text = |key: &str, default: &str| -> Result<String, ConfigError> {
                match o.get(key) {
                    None => Ok(default.to_owned()),
                    Some(Value::String(s)) => Ok(s.clone()),
                    Some(_) => Err(ConfigError(format!(
                        "{file}: \"supabase.{key}\" must be a string"
                    ))),
                }
            };
            let exclude = match o.get("exclude") {
                None => Vec::new(),
                Some(v) => v
                    .as_array()
                    .and_then(|names| {
                        names
                            .iter()
                            .map(|n| n.as_str().filter(|s| valid_service(s)).map(str::to_owned))
                            .collect::<Option<Vec<_>>>()
                    })
                    .ok_or_else(|| {
                        ConfigError(format!(
                            "{file}: \"supabase.exclude\" must be a list of service names"
                        ))
                    })?,
            };
            Some(Supabase {
                dir: text("dir", "supabase")?,
                cli: text("cli", "bunx supabase")?,
                exclude,
            })
        }
        Some(_) => {
            return Err(ConfigError(format!(
                "{file}: \"supabase\" must be a directory or an object"
            )));
        }
    };
    let last = max_slots - 1;
    for (key, port) in &ports {
        let highest = u64::from(*port) + u64::from(slot_stride) * u64::from(last);
        if *port == 0 || highest > 65535 {
            return Err(ConfigError(format!(
                "{file}: \"ports.{key}\" must stay within 1-65535 in every slot (slot {last} would use {highest})"
            )));
        }
    }
    Ok(ProjectConfig {
        name: name.to_owned(),
        max_slots,
        max_slots_per_owner,
        max_devices_per_owner,
        slot_stride,
        ports,
        reverse,
        supabase,
        env,
    })
}

/// How many stack slots of a project one owner (a lead and every subagent in its process) may
/// hold at once. devlab.json's cap wins over the machine's; the default leaves room for one
/// other owner. Always within 1..=max_slots.
pub fn slot_cap(max_slots: u32, project: Option<u32>, machine: Option<u32>) -> u32 {
    let n = project.or(machine).unwrap_or(if max_slots > 1 {
        max_slots - 1
    } else {
        max_slots
    });
    n.max(1).min(max_slots)
}

/// The cap a project's owners are held to on this machine.
pub fn owner_cap(machine: &MachineConfig, project: &ProjectConfig) -> u32 {
    slot_cap(
        project.max_slots,
        project.max_slots_per_owner,
        machine.max_slots_per_owner,
    )
}

/// How many phones one owner may hold at once, on a machine with `phones` phones attached:
/// `configured` when set, else every phone, but all but one while another owner waits for a phone
/// (`contested`); at least 1. No emulator counts against it.
pub fn device_cap(phones: u32, configured: Option<u32>, contested: bool) -> u32 {
    configured
        .unwrap_or_else(|| phones.saturating_sub(u32::from(contested)))
        .max(1)
}

/// The device cap the configs set, devlab.json's winning over the machine's; none leaves it to
/// [`device_cap`]'s default.
pub fn devices_per_owner(machine: &MachineConfig, project: Option<&ProjectConfig>) -> Option<u32> {
    project
        .and_then(|p| p.max_devices_per_owner)
        .or(machine.max_devices_per_owner)
}

fn object(file: &str, text: &str) -> Result<Map<String, Value>, ConfigError> {
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => Err(ConfigError(format!("{file}: must be a JSON object"))),
        Err(e) => Err(ConfigError(format!("{file}: {e}"))),
    }
}

fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// A service `supabase start -x` names: `studio`, `edge-runtime`, ...
fn valid_service(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn cap(raw: &Map<String, Value>, file: &str, key: &str) -> Result<Option<u32>, ConfigError> {
    match raw.get(key) {
        None => Ok(None),
        Some(v) => v
            .as_u64()
            .or_else(|| {
                v.as_f64()
                    .filter(|n| n.fract() == 0.0 && *n >= 1.0)
                    .map(|n| n as u64)
            })
            .filter(|n| *n >= 1)
            .map(|n| Some(u32::try_from(n).unwrap_or(u32::MAX)))
            .ok_or_else(|| {
                ConfigError(format!(
                    "{file}: \"{key}\" must be a whole number, 1 or more"
                ))
            }),
    }
}

fn entries<T>(
    raw: &Map<String, Value>,
    key: &str,
    file: &str,
    read: impl Fn(&Value) -> Option<T>,
) -> Result<Vec<(String, T)>, ConfigError> {
    let Some(v) = raw.get(key) else {
        return Ok(Vec::new());
    };
    let bad = || ConfigError(format!("{file}: \"{key}\" has a value of the wrong kind"));
    v.as_object()
        .ok_or_else(bad)?
        .iter()
        .map(|(k, v)| read(v).map(|t| (k.clone(), t)).ok_or_else(bad))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_cap_leaves_room_for_one_other_owner() {
        assert_eq!(slot_cap(3, None, None), 2);
        assert_eq!(slot_cap(2, None, None), 1);
        assert_eq!(slot_cap(1, None, None), 1);
    }

    #[test]
    fn devlab_json_wins_over_the_machine_and_the_cap_stays_within_one_and_max() {
        assert_eq!(slot_cap(3, Some(3), Some(1)), 3);
        assert_eq!(slot_cap(3, None, Some(1)), 1);
        assert_eq!(slot_cap(3, Some(9), None), 3);
        assert_eq!(slot_cap(4, Some(0), None), 1);
    }

    #[test]
    fn the_default_device_cap_leaves_one_phone_only_while_another_owner_waits_for_one() {
        assert_eq!(device_cap(3, None, false), 3);
        assert_eq!(device_cap(3, None, true), 2);
        assert_eq!(device_cap(2, None, true), 1);
        assert_eq!(device_cap(1, None, true), 1);
        assert_eq!(device_cap(0, None, false), 1);
    }

    #[test]
    fn a_set_device_cap_holds_however_many_phones_there_are() {
        assert_eq!(device_cap(3, Some(3), false), 3);
        assert_eq!(device_cap(0, Some(2), false), 2);
        assert_eq!(device_cap(5, Some(0), false), 1);
    }

    #[test]
    fn devlab_json_sets_the_device_cap_over_the_machine() {
        let machine = machine_config("m", r#"{"maxDevicesPerOwner":1}"#).unwrap();
        let project = project_config("f", r#"{"name":"demo","maxDevicesPerOwner":3}"#).unwrap();
        let unset = project_config("f", r#"{"name":"demo"}"#).unwrap();
        assert_eq!(machine.max_devices_per_owner, Some(1));
        assert_eq!(devices_per_owner(&machine, Some(&project)), Some(3));
        assert_eq!(devices_per_owner(&machine, Some(&unset)), Some(1));
        assert_eq!(devices_per_owner(&machine, None), Some(1));
        assert_eq!(
            devices_per_owner(&MachineConfig::default(), Some(&unset)),
            None
        );
        assert_eq!(
            machine_config("m", r#"{"maxDevicesPerOwner":0}"#),
            Err(ConfigError(
                "m: \"maxDevicesPerOwner\" must be a whole number, 1 or more".to_owned()
            ))
        );
    }

    #[test]
    fn a_project_config_keeps_its_order_and_takes_devlabs_defaults() {
        let p = project_config(
            "/w/devlab.json",
            r#"{"name":"demo","ports":{"B_PORT":2,"A_PORT":1},"supabase":"db","env":{"Z":"${A_PORT}"}}"#,
        )
        .unwrap();
        assert_eq!(p.max_slots, 3);
        assert_eq!(p.slot_stride, 100);
        assert_eq!(
            p.ports,
            vec![("B_PORT".to_owned(), 2), ("A_PORT".to_owned(), 1)]
        );
        assert_eq!(
            p.supabase,
            Some(Supabase {
                dir: "db".to_owned(),
                cli: "bunx supabase".to_owned(),
                exclude: Vec::new(),
            })
        );
        let object =
            project_config("f", r#"{"name":"demo","supabase":{"cli":"supabase"}}"#).unwrap();
        assert_eq!(
            object.supabase,
            Some(Supabase {
                dir: "supabase".to_owned(),
                cli: "supabase".to_owned(),
                exclude: Vec::new(),
            })
        );
    }

    #[test]
    fn a_port_that_leaves_the_port_range_in_some_slot_is_refused() {
        let at = |port: u32, stride: u32| {
            project_config(
                "f",
                &format!(
                    r#"{{"name":"demo","maxSlots":2,"slotStride":{stride},"ports":{{"API_PORT":{port}}}}}"#
                ),
            )
        };
        assert_eq!(
            at(65535, 100),
            Err(ConfigError(
                "f: \"ports.API_PORT\" must stay within 1-65535 in every slot (slot 1 would use 65635)"
                    .to_owned()
            ))
        );
        assert!(at(0, 100).is_err());
        assert!(at(65435, 100).is_ok());
        assert!(at(80, 4_294_967_295).is_err());
    }

    #[test]
    fn a_bad_name_or_cap_is_named_as_devlab_named_it() {
        assert_eq!(
            project_config("/w/devlab.json", r#"{"name":"Demo"}"#),
            Err(ConfigError(
                "/w/devlab.json: \"name\" must be lowercase letters, digits and -".to_owned()
            ))
        );
        for cap in ["0", "1.5", "\"2\"", "-1"] {
            let text = format!(r#"{{"name":"demo","maxSlotsPerOwner":{cap}}}"#);
            assert_eq!(
                project_config("f", &text),
                Err(ConfigError(
                    "f: \"maxSlotsPerOwner\" must be a whole number, 1 or more".to_owned()
                )),
                "{cap}"
            );
        }
        assert_eq!(
            machine_config("m", r#"{"maxSlotsPerOwner":0}"#),
            Err(ConfigError(
                "m: \"maxSlotsPerOwner\" must be a whole number, 1 or more".to_owned()
            ))
        );
    }

    #[test]
    fn reserved_devices_are_serials_the_lab_leaves_alone_and_none_by_default() {
        let cfg = machine_config("m", r#"{"reservedDevices":["TABLET0001"]}"#).unwrap();
        assert!(cfg.is_reserved("TABLET0001"));
        assert!(!cfg.is_reserved("FAKEPHONE01"));
        assert!(!machine_config("m", "{}").unwrap().is_reserved("TABLET0001"));
        for bad in [r#""TABLET0001""#, r#"[1]"#, r#"[""]"#] {
            assert_eq!(
                machine_config("m", &format!(r#"{{"reservedDevices":{bad}}}"#)),
                Err(ConfigError(
                    "m: \"reservedDevices\" must be a list of adb serials".to_owned()
                )),
                "{bad}"
            );
        }
    }

    #[test]
    fn reserved_devices_are_read_alone_so_no_error_elsewhere_drops_them() {
        assert_eq!(
            reserved_devices(r#"{"waitSec":"soon","reservedDevices":["TABLET0001",3,""]}"#),
            vec!["TABLET0001".to_owned()]
        );
        assert!(reserved_devices("{}").is_empty());
        assert!(reserved_devices("not json").is_empty());
    }

    #[test]
    fn the_machine_config_overrides_only_what_it_names() {
        let cfg =
            machine_config("m", r#"{"waitSec":30,"ownerNames":["pi"],"hostFloorMB":0}"#).unwrap();
        assert_eq!(cfg.wait_sec, 30.0);
        assert_eq!(cfg.owner_names, vec!["pi".to_owned()]);
        assert_eq!(cfg.host_floor_mb, 0);
        assert_eq!(cfg.stack_ram_mb, 1024);
        assert_eq!(cfg.max_slots_per_owner, None);
    }

    #[test]
    fn the_default_host_floor_and_stack_size_are_the_machine_configs() {
        // The owner's machine config: `"hostFloorMB": 2048, "stackRamMB": 1024` (#226).
        let cfg = MachineConfig::default();
        assert_eq!((cfg.host_floor_mb, cfg.stack_ram_mb), (2048, 1024));
        assert_eq!(cfg.job_ram_mb, 2048);
        let set = machine_config("c.json", r#"{"jobRamMB":3000}"#).map(|cfg| cfg.job_ram_mb);
        assert_eq!(set, Ok(3000));
    }

    #[test]
    fn the_emulator_and_prep_settings_are_read_with_their_defaults() {
        let cfg = machine_config(
            "m",
            r#"{"maxEmulators":1,"emulatorImage":"img","emulatorRamMB":0,"prep":{"animationsOff":false}}"#,
        )
        .unwrap();
        assert_eq!(
            (
                cfg.max_emulators,
                cfg.emulator_image.as_str(),
                cfg.emulator_ram_mb
            ),
            (1, "img", 0)
        );
        // No `emulatorGpu`: devlab picks the GPU from the host.
        assert_eq!((cfg.emulator_port_base, cfg.emulator_gpu), (5580, None));
        let forced = machine_config("m", r#"{"emulatorGpu":"swiftshader_indirect"}"#).unwrap();
        assert_eq!(forced.emulator_gpu.as_deref(), Some("swiftshader_indirect"));
        assert_eq!(
            machine_config("m", r#"{"emulatorGpu":""}"#),
            Err(ConfigError(
                "m: \"emulatorGpu\" must be a -gpu mode of the emulator".to_owned()
            ))
        );
        assert!(cfg.prep_stay_awake && !cfg.prep_animations_off);
        assert_eq!(
            machine_config("m", r#"{"maxEmulators":"two"}"#),
            Err(ConfigError(
                "m: \"maxEmulators\" must be a whole number".to_owned()
            ))
        );
    }

    #[test]
    fn room_books_an_emulators_guest_and_its_overhead_unless_the_config_says_otherwise() {
        let read = |text: &str| {
            machine_config("m", text).map(|cfg| (cfg.emulator_guest_mb, cfg.emulator_ram_mb))
        };
        assert_eq!(read("{}"), Ok((2560, 4608)));
        assert_eq!(read(r#"{"emulatorGuestMB":4096}"#), Ok((4096, 6144)));
        // A booking the config names wins, 0 for none.
        assert_eq!(read(r#"{"emulatorRamMB":0}"#), Ok((2560, 0)));
        assert_eq!(
            read(r#"{"emulatorGuestMB":4096,"emulatorRamMB":5000}"#),
            Ok((4096, 5000))
        );
        for bad in ["2048", "\"4096\"", "4096.5"] {
            assert_eq!(
                read(&format!(r#"{{"emulatorGuestMB":{bad}}}"#)),
                Err(ConfigError(
                    "m: \"emulatorGuestMB\" must be a whole number of at least 2560".to_owned()
                )),
                "{bad}"
            );
        }
    }

    #[test]
    fn the_idle_timers_are_minutes_from_the_config_defaulting_to_ten() {
        let cfg = machine_config("m", "{}").unwrap();
        assert_eq!((cfg.emulator_idle_min, cfg.stack_idle_min), (10.0, 10.0));
        let cfg = machine_config("m", r#"{"emulatorIdleMin":0.5,"stackIdleMin":90}"#).unwrap();
        assert_eq!((cfg.emulator_idle_min, cfg.stack_idle_min), (0.5, 90.0));
        assert_eq!(
            machine_config("m", r#"{"stackIdleMin":-1}"#),
            Err(ConfigError(
                "m: \"stackIdleMin\" must be a number of minutes".to_owned()
            ))
        );
    }

    #[test]
    fn a_stack_leaves_out_the_services_devlab_json_excludes_and_ignores_keys_it_doesnt_know() {
        let p = project_config(
            "f",
            r#"{"name":"demo","supabase":{"exclude":["studio","edge-runtime"],"lean":true}}"#,
        )
        .unwrap();
        assert_eq!(
            p.supabase.map(|s| s.exclude),
            Some(vec!["studio".to_owned(), "edge-runtime".to_owned()])
        );
        assert_eq!(
            project_config("f", r#"{"name":"demo","supabase":{"exclude":"studio"}}"#),
            Err(ConfigError(
                "f: \"supabase.exclude\" must be a list of service names".to_owned()
            ))
        );
        assert!(project_config("f", r#"{"name":"demo","supabase":{"exclude":["a,b"]}}"#).is_err());
    }

    #[test]
    fn the_ci_slice_is_none_unless_the_config_names_one() {
        assert_eq!(machine_config("m", "{}").unwrap().ci_slice, "");
        let cfg = machine_config("m", r#"{"ciSlice":"ci.slice"}"#).unwrap();
        assert_eq!(cfg.ci_slice, "ci.slice");
        assert_eq!(
            machine_config("m", r#"{"ciSlice":""}"#).unwrap().ci_slice,
            ""
        );
        assert_eq!(
            machine_config("m", r#"{"ciSlice":"../ci.slice"}"#),
            Err(ConfigError(
                "m: \"ciSlice\" must be a slice's name, such as ci.slice".to_owned()
            ))
        );
    }

    #[test]
    fn the_kill_guard_reads_the_ci_slice_alone_and_none_from_a_config_it_cant_use() {
        assert_eq!(
            ci_slice(r#"{"ciSlice":"ci.slice","waitSec":"x"}"#),
            "ci.slice"
        );
        for text in [
            "{}",
            "not json",
            r#"{"ciSlice":7}"#,
            r#"{"ciSlice":"../ci.slice"}"#,
            r#"{"ciSlice":".hidden"}"#,
        ] {
            assert_eq!(ci_slice(text), "", "{text}");
        }
    }

    #[test]
    fn a_leased_device_idles_ten_minutes_before_a_waiter_may_take_it_unless_the_config_says() {
        assert_eq!(machine_config("m", "{}").unwrap().device_idle_min, 10.0);
        let cfg = machine_config("m", r#"{"deviceIdleMin":0.05}"#).unwrap();
        assert_eq!(cfg.device_idle_min, 0.05);
        assert_eq!(
            machine_config("m", r#"{"deviceIdleMin":"soon"}"#),
            Err(ConfigError(
                "m: \"deviceIdleMin\" must be a number of minutes".to_owned()
            ))
        );
    }

    #[test]
    fn notifications_are_on_and_phones_probed_every_minute_unless_the_config_says_otherwise() {
        let cfg = machine_config("m", "{}").unwrap();
        assert!(cfg.notify);
        assert_eq!(cfg.readiness_check_sec, 120.0);
        let cfg = machine_config("m", r#"{"notify":false,"readinessCheckSec":0.5}"#).unwrap();
        assert!(!cfg.notify);
        assert_eq!(cfg.readiness_check_sec, 0.5);
        assert_eq!(
            machine_config("m", r#"{"readinessCheckSec":0}"#),
            Err(ConfigError(
                "m: \"readinessCheckSec\" must be a number of seconds above 0".to_owned()
            ))
        );
    }

    #[test]
    fn a_check_too_far_off_for_a_clock_waits_a_year() {
        let year = Duration::from_secs(365 * 24 * 60 * 60);
        let cfg = machine_config("m", r#"{"readinessCheckSec":1e19}"#).unwrap();
        assert_eq!(cfg.readiness_every(), year);
        let cfg = machine_config("m", r#"{"readinessCheckSec":1e300}"#).unwrap();
        assert_eq!(cfg.readiness_every(), year);
        let cfg = machine_config("m", r#"{"readinessCheckSec":0.5}"#).unwrap();
        assert_eq!(cfg.readiness_every(), Duration::from_millis(500));
    }

    #[test]
    fn a_check_asked_for_every_few_days_waits_that_long() {
        let cfg = machine_config("m", r#"{"readinessCheckSec":259200}"#).unwrap();
        assert_eq!(cfg.readiness_every(), Duration::from_secs(3 * 24 * 60 * 60));
    }
}
