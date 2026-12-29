//! Phones and emulators: what adb says is attached, which devices a request is granted, and how
//! the devices show in status. devlab's device planner, kept apart from adb and the store.

use std::collections::BTreeMap;

/// Which devices a request takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// Phones first, then emulators.
    #[default]
    Any,
    Phone,
    Emulator,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Any => "any",
            Mode::Phone => "phone",
            Mode::Emulator => "emulator",
        }
    }

    /// The mode a wire word names; any other word is [Mode::Any].
    pub fn from_word(word: &str) -> Mode {
        match word {
            "phone" => Mode::Phone,
            "emulator" => Mode::Emulator,
            _ => Mode::Any,
        }
    }
}

/// The real phone a request names: `--serial` or `--model`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PhonePick {
    Serial(String),
    /// Text the phone's model contains.
    Model(String),
}

impl PhonePick {
    /// Whether phone `serial` of `model` is one it names. A model's case doesn't count, nor
    /// whether its words are joined by a space, `-` or `_`: adb says `SM M346B` for an SM-M346B.
    pub fn fits(&self, serial: &str, model: &str) -> bool {
        let plain = |text: &str| text.to_lowercase().replace(['-', '_'], " ");
        match self {
            PhonePick::Serial(named) => named == serial,
            PhonePick::Model(text) => plain(model).contains(&plain(text)),
        }
    }
}

impl std::fmt::Display for PhonePick {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PhonePick::Serial(serial) => write!(f, "phone {serial}"),
            PhonePick::Model(text) => write!(f, "phone whose model contains \"{text}\""),
        }
    }
}

/// Why a request that names a phone can never be served: none of `phones`, by serial and
/// model, is the one.
pub fn unknown_phone(pick: &PhonePick, phones: &[(String, String)]) -> String {
    if phones.is_empty() {
        return format!("no {pick} is attached, nor any other: plug it in and allow USB debugging");
    }
    let there: Vec<String> = phones
        .iter()
        .map(|(serial, model)| format!("{serial}{}", in_parens(model)))
        .collect();
    format!("no {pick} is attached; the phones are {}", there.join(", "))
}

/// Where a phone a request names stands, to explain its wait.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Standing {
    /// Its holder: `lease N <worktree> (<owner>)`.
    Leased(String),
    Unplugged,
    /// Free and ready, but an earlier request waits for this phone.
    Promised,
    /// Free, but adb can use it and no probe that a grant believes says how it is.
    Unprobed,
    /// Free, and what its probe says of it.
    Free(super::ready::Readiness),
}

/// Why a request that names a phone waits: each phone that would do, with its model and where it
/// stands.
pub fn named_phone_wait(phones: &[(String, String, Standing)]) -> String {
    use super::ready::Readiness;
    let each: Vec<String> = phones
        .iter()
        .map(|(serial, model, standing)| {
            let what = match standing {
                Standing::Leased(holder) => format!("is held by {holder}"),
                Standing::Unplugged => "is unplugged: plug it in".to_owned(),
                Standing::Unprobed => {
                    "has no fresh probe that says it is ready: run devlab check".to_owned()
                }
                Standing::Promised => "goes to an earlier request first".to_owned(),
                Standing::Free(readiness) => match readiness {
                    Readiness::Ready => "is ready",
                    Readiness::Locked => "is locked: unlock it once",
                    Readiness::Asleep => "is asleep: wake it",
                    Readiness::StayAwakeOff => "has stay-awake off: replug it",
                    Readiness::BatteryFaked => "has a faked battery: run devlab prep",
                    Readiness::Unauthorized => "is unauthorized: tap Allow on the phone",
                    Readiness::Offline | Readiness::UsbDebuggingOff => "is offline: replug it",
                }
                .to_owned(),
            };
            format!("{serial}{} {what}", in_parens(model))
        })
        .collect();
    format!("no free phone: {}", each.join("; "))
}

/// `phone` or `emulator`, by its serial: adb names an emulator `emulator-<port>`.
pub fn kind_of(serial: &str) -> &'static str {
    match serial.strip_prefix("emulator-") {
        Some(port) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => "emulator",
        _ => "phone",
    }
}

/// A device adb lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attached {
    pub serial: String,
    /// adb's word: `device` (usable), `offline`, `unauthorized`, ...
    pub state: String,
    pub kind: &'static str,
    /// The `model:` property with its underscores as spaces; empty when adb gave none.
    pub model: String,
}

/// Since when adb has shown each device in `now`, a list it showed at `at`, as it shows it
/// now, by serial: `before` is the list it showed before and `since` its answer. A device
/// that appears or changes state is shown from `at` on; a list after a gap in the stream has
/// an empty `before`, since a device may have been plugged in again meanwhile.
pub fn shown_since(
    before: &[Attached],
    since: &BTreeMap<String, i64>,
    now: &[Attached],
    at: i64,
) -> BTreeMap<String, i64> {
    now.iter()
        .map(|a| {
            let kept = before
                .iter()
                .any(|b| b.serial == a.serial && b.state == a.state)
                .then(|| since.get(&a.serial).copied())
                .flatten();
            (a.serial.clone(), kept.unwrap_or(at))
        })
        .collect()
}

/// The devices in `adb devices -l` text, or in a frame of `adb track-devices -l`: one
/// `serial state prop:value...` line each.
pub fn parse_devices_l(text: &str) -> Vec<Attached> {
    let mut out = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() || line.starts_with("List of devices") || line.starts_with('*') {
            continue;
        }
        let mut words = line.split_whitespace();
        let (Some(serial), Some(state)) = (words.next(), words.next()) else {
            continue;
        };
        let model = words
            .find_map(|w| w.strip_prefix("model:"))
            .map_or_else(String::new, |m| m.replace('_', " "));
        out.push(Attached {
            serial: serial.to_owned(),
            state: state.to_owned(),
            kind: kind_of(serial),
            model,
        });
    }
    out
}

/// The complete frames at the start of `buf`, as `adb track-devices` writes them (four hex
/// digits of length, then that many bytes of device lines), and how many bytes they took.
pub fn parse_track(buf: &[u8]) -> (Vec<Vec<Attached>>, usize) {
    let mut frames = Vec::new();
    let mut at = 0;
    while let Some(head) = buf.get(at..at + 4) {
        let Some(len) = list_len(head) else {
            break;
        };
        let Some(body) = buf.get(at + 4..at + 4 + len) else {
            break;
        };
        frames.push(parse_devices_l(&String::from_utf8_lossy(body)));
        at += 4 + len;
    }
    (frames, at)
}

/// The length a list's four hex digits give.
fn list_len(head: &[u8]) -> Option<usize> {
    std::str::from_utf8(head)
        .ok()
        .and_then(|h| usize::from_str_radix(h, 16).ok())
}

/// Whether a list from `adb track-devices -l` names the same devices, in the same states and
/// of the same models, as `adb devices -l` text; their order and other properties do not count.
pub fn same_devices(track_list: &[u8], devices_l: &str) -> bool {
    let key = |text: &str| {
        let mut devices: Vec<(String, String, String)> = parse_devices_l(text)
            .into_iter()
            .map(|a| (a.serial, a.state, a.model))
            .collect();
        devices.sort();
        devices
    };
    key(&String::from_utf8_lossy(track_list)) == key(devices_l)
}

/// How far an `adb track-devices` stream has come through its lists, by their lengths alone
/// (no device row is read): it tells a stream that stopped partway through a list from one
/// that is quiet between lists. A length that is not four hex digits leaves it partway for
/// good, as [`parse_track`] never gets past it either.
#[derive(Debug, Clone, Default)]
pub struct ListFraming {
    /// The digits of the next length read so far.
    head: Vec<u8>,
    /// The bytes still to come of the list under way, and those that came.
    left: usize,
    body: Vec<u8>,
    /// The last whole list.
    last: Option<Vec<u8>>,
    broken: bool,
}

impl ListFraming {
    /// Takes the stream's next bytes; returns how many lists they finished.
    pub fn feed(&mut self, mut bytes: &[u8]) -> usize {
        let mut finished = 0;
        while !bytes.is_empty() && !self.broken {
            if self.left > 0 {
                let take = self.left.min(bytes.len());
                self.left -= take;
                self.body
                    .extend_from_slice(bytes.get(..take).unwrap_or_default());
                bytes = bytes.get(take..).unwrap_or_default();
                if self.left == 0 {
                    self.last = Some(std::mem::take(&mut self.body));
                    finished += 1;
                }
                continue;
            }
            let take = (4 - self.head.len()).min(bytes.len());
            self.head
                .extend_from_slice(bytes.get(..take).unwrap_or_default());
            bytes = bytes.get(take..).unwrap_or_default();
            if self.head.len() == 4 {
                match list_len(&self.head) {
                    Some(0) => {
                        self.last = Some(Vec::new());
                        finished += 1;
                    }
                    Some(len) => self.left = len,
                    None => self.broken = true,
                }
                self.head.clear();
            }
        }
        finished
    }

    /// The device lines of the last whole list, once one came.
    pub fn last_list(&self) -> Option<&[u8]> {
        self.last.as_deref()
    }

    /// Whether the stream stands partway through a list.
    pub fn mid_list(&self) -> bool {
        self.broken || self.left > 0 || !self.head.is_empty()
    }
}

/// How long to wait before restart number `restarts` (0 for the first) of the adb device
/// stream: `base` doubled for each restart before it, at most `cap`.
pub fn restart_delay(
    restarts: u32,
    base: std::time::Duration,
    cap: std::time::Duration,
) -> std::time::Duration {
    base.saturating_mul(1u32.checked_shl(restarts).unwrap_or(u32::MAX))
        .min(cap)
}

/// What the planner knows of the board for one request.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PlanInput {
    /// Devices still wanted, beyond those the lease holds.
    pub want: u32,
    pub mode: Mode,
    /// Phones that are ready and held by nobody, by serial.
    pub free_phones: Vec<String>,
    /// Phones the request's owner may still take under its cap (`maxDevicesPerOwner`).
    pub phone_room: u32,
    /// Emulators devlab booted, attached and held by nobody, on the GPU and of the API level the
    /// request asks for.
    pub idle_emulators: Vec<String>,
    /// Such emulators on another GPU or of another level: one is booted again, as asked, before a
    /// new one.
    pub other_emulators: Vec<String>,
    /// Every devlab emulator: booting, idle or held.
    pub emulators_running: u32,
    pub max_emulators: u32,
    /// Room for one more claim ([`crate::lab::room::Room::free_mb`]): the memory available less
    /// CI's booking, the stacks granted and not up and the emulators still booting.
    pub mem_available_mb: i64,
    /// The CI headroom already taken from `mem_available_mb`, in MB, to explain a wait.
    pub ci_headroom_mb: i64,
    pub host_floor_mb: i64,
    pub emulator_ram_mb: i64,
    /// The free phones that are not ready, to explain a wait.
    pub unready: Unready,
    pub busy_phones: u32,
    /// The free ready phones left out of `free_phones` for earlier requests that name them.
    pub promised_phones: u32,
}

/// How many free phones are attached but not ready, by what is wrong with each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Unready {
    pub locked: u32,
    pub asleep: u32,
    pub stay_awake_off: u32,
    pub battery_faked: u32,
    pub offline: u32,
    pub unauthorized: u32,
}

impl Unready {
    /// What a wait says of them, each kind after the busy phones: `, 1 locked (unlock it once)`.
    fn wait_details(self) -> String {
        [
            (self.locked, "locked (unlock it once)"),
            (self.asleep, "asleep (wake it)"),
            (self.stay_awake_off, "stay-awake off (replug it)"),
            (self.battery_faked, "battery faked (run devlab prep)"),
            (self.offline, "offline"),
            (self.unauthorized, "unauthorized (tap Allow on the phone)"),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!(", {n} {what}"))
        .collect()
    }
}

/// The devices a request is granted.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Plan {
    pub phones: Vec<String>,
    pub reuse: Vec<String>,
    /// Idle emulators to stop and boot again as asked.
    pub reboot: Vec<String>,
    /// New emulators to boot.
    pub boot: u32,
}

/// `phones` in the order a grant takes them: the one granted longest ago first, those never
/// granted before any that was (`last_granted`: serial to when it was last granted), ties by
/// serial. Always the first by serial would leave a phone that sorts late to no one.
pub fn rotate_phones(phones: &mut [String], last_granted: &BTreeMap<String, i64>) {
    phones.sort_by(|a, b| {
        last_granted
            .get(a)
            .cmp(&last_granted.get(b))
            .then_with(|| a.cmp(b))
    });
}

/// All or nothing: free ready phones first, as many as the owner's phone cap leaves it, then
/// idle emulators, then idle ones of another GPU or level booted again, then new ones while the
/// emulator cap and the memory floor allow; else why the request waits.
pub fn plan_devices(p: &PlanInput) -> Result<Plan, String> {
    let take = |from: &[String], n: u32| -> Vec<String> {
        from.iter().take(n as usize).cloned().collect()
    };
    let (phones, past_cap) = if p.mode == Mode::Emulator {
        (Vec::new(), 0)
    } else {
        let free = take(&p.free_phones, p.want);
        let phones = take(&free, p.phone_room);
        let past_cap = free.len() - phones.len();
        (phones, past_cap)
    };
    let mut need = p.want - u32::try_from(phones.len()).unwrap_or(p.want);
    let why = || {
        let past_cap = if past_cap > 0 {
            format!(", {past_cap} free past the owner's cap (maxDevicesPerOwner)")
        } else {
            String::new()
        };
        let promised = if p.promised_phones > 0 {
            format!(
                ", {} free but promised to an earlier request",
                p.promised_phones
            )
        } else {
            String::new()
        };
        format!(
            "{} phone(s) busy{}{past_cap}{promised}",
            p.busy_phones,
            p.unready.wait_details()
        )
    };
    if need > 0 && p.mode == Mode::Phone {
        return Err(format!("no free phone: {}", why()));
    }
    let reuse = take(&p.idle_emulators, need);
    need -= u32::try_from(reuse.len()).unwrap_or(need);
    let reboot = take(&p.other_emulators, need);
    need -= u32::try_from(reboot.len()).unwrap_or(need);
    if need > 0 {
        if p.emulators_running + need > p.max_emulators {
            return Err(format!(
                "no free phone ({}) and the emulator cap ({}) is reached",
                why(),
                p.max_emulators
            ));
        }
        let ram = i64::from(need).saturating_mul(p.emulator_ram_mb);
        if p.mem_available_mb - ram < p.host_floor_mb {
            return Err(format!(
                "no free phone ({}) and too little memory for an emulator ({} MB free, need {}){}",
                why(),
                p.mem_available_mb,
                ram + p.host_floor_mb,
                crate::lab::memory::after_ci(p.ci_headroom_mb)
            ));
        }
    }
    Ok(Plan {
        phones,
        reuse,
        reboot,
        boot: need,
    })
}

/// A device a lease holds, with the state adb shows it in now (none: not attached).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub serial: String,
    pub kind: String,
    pub model: String,
    pub state: Option<String>,
}

/// A device taken off its lease, which ran nothing for `idle_min` minutes, for a waiter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reclaimed {
    pub serial: String,
    pub kind: String,
    pub model: String,
    pub idle_min: i64,
}

/// Why a lease can't be used because a device was taken from it for a waiter; none when none
/// was. Exit 76 says it.
pub fn reclaimed_lost(reclaimed: &[Reclaimed]) -> Option<String> {
    let gone: Vec<String> = reclaimed
        .iter()
        .map(|d| {
            format!(
                "{} {}{} was reclaimed after {} min idle",
                d.kind,
                d.serial,
                in_parens(&d.model),
                d.idle_min
            )
        })
        .collect();
    (!gone.is_empty()).then(|| format!("{}: run devlab acquire to replace it", gone.join("; ")))
}

/// ` (<model>)`, or nothing for no model.
fn in_parens(model: &str) -> String {
    if model.is_empty() {
        String::new()
    } else {
        format!(" ({model})")
    }
}

/// Why a lease can't be used because a device it holds is gone or not usable; none when every
/// device is attached as `device`. Exit 76 says it.
pub fn lost(held: &[Held]) -> Option<String> {
    let gone: Vec<String> = held
        .iter()
        .filter(|d| d.state.as_deref() != Some("device"))
        .map(|d| {
            format!(
                "{} {}{} is {}",
                d.kind,
                d.serial,
                in_parens(&d.model),
                d.state.as_deref().unwrap_or("unplugged")
            )
        })
        .collect();
    (!gone.is_empty()).then(|| format!("{}: run devlab acquire to replace it", gone.join("; ")))
}

/// The setting that keeps the screen on, by power source.
pub const STAY_ON: &str = "stay_on_while_plugged_in";

/// Every global setting a prep may put ([`prep_settings`]).
pub const PREP_KEYS: [&str; 6] = [
    STAY_ON,
    "window_animation_scale",
    "transition_animation_scale",
    "animator_duration_scale",
    "adb_allowed_connection_time",
    "verifier_verify_adb_installs",
];

/// The global settings a prep puts, and to what: the screen stays on while the device has power,
/// animations off when asked, adb's authorization timeout off where the phone allows it, and Play
/// Protect's scan of what adb installs off (it adds about 15 s to an install on some phones).
pub fn prep_settings(stay_awake: bool, animations_off: bool) -> Vec<(&'static str, &'static str)> {
    PREP_KEYS
        .into_iter()
        .filter(|key| match *key {
            STAY_ON => stay_awake,
            key => animations_off || !key.contains("anim"),
        })
        .map(|key| (key, if key == STAY_ON { "7" } else { "0" }))
        .collect()
}

/// The shell line that readies a device for unattended runs: its [`prep_settings`], its own
/// battery again where a test faked it (#84), and its screen woken with a non-secure keyguard
/// lifted, side by side since none needs another. Nothing in it turns a screen off.
pub fn prep_command(stay_awake: bool, animations_off: bool) -> String {
    let mut line = "dumpsys battery reset & ".to_owned();
    for (key, value) in prep_settings(stay_awake, animations_off) {
        line.push_str(&format!("settings put global {key} {value} & "));
    }
    line + "(" + WAKE + ") & wait"
}

/// The shell line that undoes what a battery-measuring run faked, as a lease ends: the real
/// battery back, and doze no longer forced (#84).
pub const RESTORE_POWER: &str = "dumpsys battery reset; dumpsys deviceidle unforce";

/// Wakes a device and lifts a non-secure keyguard.
pub const WAKE: &str = "input keyevent KEYCODE_WAKEUP; wm dismiss-keyguard";

/// The shell line whose output is non-empty while the lock screen shows.
pub const LOCK_PROBE: &str = "dumpsys window | grep -E 'mDreamingLockscreen=true|isKeyguardShowing=true|mKeyguardShowing=true' | head -1";

/// The warning for a device whose [LOCK_PROBE] printed `probe`.
pub fn lock_warning(probe: &str) -> Option<&'static str> {
    (!probe.trim().is_empty()).then_some("lock screen still showing: unlock the phone once")
}

/// The warning after a prep: whether adb ran its [prep_command], and what its [LOCK_PROBE]
/// printed (none: adb failed). A device adb reached for neither is not ready.
pub fn prep_warning(prepped: bool, probe: Option<&str>) -> Option<&'static str> {
    match probe {
        None if !prepped => {
            Some("adb could not reach it: plug it in and allow USB debugging, then devlab prep")
        }
        probe => lock_warning(probe.unwrap_or_default()),
    }
}

/// One line of status's device table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceRow {
    pub serial: String,
    pub kind: String,
    pub model: String,
    /// `booting`, `ready`, adb's state, or `gone`.
    pub state: String,
    /// `lease N <worktree> (<owner>)`, `idle 3m` or `free`.
    pub holder: String,
}

/// A held device as status sees it: who holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldBy {
    pub serial: String,
    pub kind: String,
    pub model: String,
    /// `lease N <worktree> (<owner>)`.
    pub holder: String,
}

/// A devlab emulator as status sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmulatorView {
    pub serial: String,
    pub booting: bool,
    pub idle_since: Option<i64>,
}

/// Every device adb lists, a lease holds or devlab runs, in that order, once each.
pub fn device_rows(
    attached: &[Attached],
    held: &[HeldBy],
    emulators: &[EmulatorView],
    now: i64,
) -> Vec<DeviceRow> {
    let mut serials: Vec<&str> = Vec::new();
    let serial_lists = [
        attached
            .iter()
            .map(|a| a.serial.as_str())
            .collect::<Vec<_>>(),
        held.iter().map(|h| h.serial.as_str()).collect(),
        emulators.iter().map(|e| e.serial.as_str()).collect(),
    ];
    for s in serial_lists.iter().flatten() {
        if !serials.contains(s) {
            serials.push(s);
        }
    }
    serials
        .into_iter()
        .map(|s| {
            let a = attached.iter().find(|d| d.serial == s);
            let h = held.iter().find(|d| d.serial == s);
            let e = emulators.iter().find(|d| d.serial == s);
            let model = a
                .map(|a| a.model.clone())
                .filter(|m| !m.is_empty())
                .or_else(|| h.map(|h| h.model.clone()))
                .unwrap_or_default();
            let state = if e.is_some_and(|e| e.booting) {
                "booting".to_owned()
            } else {
                match a {
                    Some(a) if a.state == "device" => "ready".to_owned(),
                    Some(a) => a.state.clone(),
                    None => "gone".to_owned(),
                }
            };
            let holder = match (h, e.and_then(|e| e.idle_since)) {
                (Some(h), _) => h.holder.clone(),
                (None, Some(since)) => format!("idle {}", super::ago(now, since)),
                (None, None) => "free".to_owned(),
            };
            DeviceRow {
                serial: s.to_owned(),
                kind: a
                    .map(|a| a.kind.to_owned())
                    .or_else(|| h.map(|h| h.kind.clone()))
                    .unwrap_or_else(|| "emulator".to_owned()),
                model,
                state,
                holder,
            }
        })
        .collect()
}

/// The status line of one device row.
pub fn device_line(r: &DeviceRow) -> String {
    let model: String = if r.model.is_empty() {
        "-".to_owned()
    } else {
        r.model.chars().take(14).collect()
    };
    format!(
        "  {:<18} {:<8} {:<14} {:<12} {}",
        r.serial, r.kind, model, r.state, r.holder
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lab::ready::Readiness;

    #[test]
    fn a_model_fits_by_part_whatever_its_case_and_joiners_and_a_serial_only_whole() {
        let model = |text: &str| PhonePick::Model(text.to_owned());
        for text in ["SM-M346B", "sm m346b", "m346", "SM_M346B"] {
            assert!(model(text).fits("R1", "SM M346B"), "{text}");
        }
        assert!(model("VIVO").fits("V1", "vivo 1907"));
        assert!(!model("vivo").fits("vivo", "SM M346B"));
        let serial = PhonePick::Serial("R1".to_owned());
        assert!(serial.fits("R1", ""));
        assert!(!serial.fits("R12", "R1"));
    }

    #[test]
    fn a_named_phone_nobody_has_lists_the_phones_there_are() {
        let pick = PhonePick::Serial("R9".to_owned());
        let phones = [
            ("R1".to_owned(), "SM M346B".to_owned()),
            ("V1".to_owned(), String::new()),
        ];
        assert_eq!(
            unknown_phone(&pick, &phones),
            "no phone R9 is attached; the phones are R1 (SM M346B), V1"
        );
        assert_eq!(
            unknown_phone(&PhonePick::Model("pixel".to_owned()), &[]),
            "no phone whose model contains \"pixel\" is attached, nor any other: plug it in and allow USB debugging"
        );
    }

    #[test]
    fn a_wait_for_a_named_phone_says_who_holds_it_or_what_is_wrong_with_it() {
        let phone = |serial: &str, standing| (serial.to_owned(), "SM M346B".to_owned(), standing);
        assert_eq!(
            named_phone_wait(&[
                phone("R1", Standing::Leased("lease 3 demo (claude:1)".to_owned())),
                phone("R2", Standing::Free(Readiness::Locked)),
            ]),
            "no free phone: R1 (SM M346B) is held by lease 3 demo (claude:1); R2 (SM M346B) is locked: unlock it once"
        );
    }

    fn base() -> PlanInput {
        PlanInput {
            want: 1,
            phone_room: u32::MAX,
            max_emulators: 2,
            mem_available_mb: 32000,
            host_floor_mb: 5120,
            emulator_ram_mb: 3072,
            ..PlanInput::default()
        }
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }

    #[test]
    fn phones_are_taken_least_recently_granted_first_never_granted_before_any() {
        let mut phones = s(&["A", "B", "C", "D"]);
        let last = BTreeMap::from([
            ("A".to_owned(), 300),
            ("B".to_owned(), 100),
            ("D".to_owned(), 100),
        ]);
        rotate_phones(&mut phones, &last);
        // C was never granted; B and D tie, and go by serial; A was granted last.
        assert_eq!(phones, s(&["C", "B", "D", "A"]));
        let mut none = s(&["Z", "M", "A"]);
        rotate_phones(&mut none, &BTreeMap::new());
        assert_eq!(none, s(&["A", "M", "Z"]));
    }

    #[test]
    fn phones_past_the_owners_cap_are_left_for_emulators() {
        let capped = |mode, phone_room| PlanInput {
            want: 2,
            mode,
            phone_room,
            free_phones: s(&["P1", "P2"]),
            idle_emulators: s(&["emulator-5554"]),
            ..base()
        };
        assert_eq!(
            plan_devices(&capped(Mode::Any, 1)),
            Ok(Plan {
                phones: s(&["P1"]),
                reuse: s(&["emulator-5554"]),
                ..Plan::default()
            })
        );
        assert_eq!(
            plan_devices(&PlanInput {
                max_emulators: 0,
                ..capped(Mode::Any, 0)
            }),
            Err("no free phone (0 phone(s) busy, 2 free past the owner's cap (maxDevicesPerOwner)) and the emulator cap (0) is reached".into())
        );
        assert_eq!(
            plan_devices(&capped(Mode::Phone, 1)),
            Err(
                "no free phone: 0 phone(s) busy, 1 free past the owner's cap (maxDevicesPerOwner)"
                    .into()
            )
        );
    }

    #[test]
    fn phones_go_first_then_idle_emulators_then_a_boot() {
        let plan = |p: PlanInput| plan_devices(&p).unwrap();
        assert_eq!(
            plan(PlanInput {
                free_phones: s(&["P1"]),
                idle_emulators: s(&["emulator-5580"]),
                ..base()
            }),
            Plan {
                phones: s(&["P1"]),
                reuse: vec![],
                boot: 0,
                ..Plan::default()
            }
        );
        assert_eq!(
            plan(PlanInput {
                idle_emulators: s(&["emulator-5580"]),
                emulators_running: 1,
                ..base()
            }),
            Plan {
                phones: vec![],
                reuse: s(&["emulator-5580"]),
                boot: 0,
                ..Plan::default()
            }
        );
        assert_eq!(
            plan(base()),
            Plan {
                phones: vec![],
                reuse: vec![],
                boot: 1,
                ..Plan::default()
            }
        );
        assert_eq!(
            plan(PlanInput {
                want: 2,
                free_phones: s(&["P1"]),
                ..base()
            }),
            Plan {
                phones: s(&["P1"]),
                reuse: vec![],
                boot: 1,
                ..Plan::default()
            }
        );
        assert_eq!(plan(PlanInput { want: 0, ..base() }), Plan::default());
    }

    #[test]
    fn an_idle_emulator_on_another_gpu_boots_again_before_a_new_one_boots() {
        let plan = |p: PlanInput| plan_devices(&p).unwrap();
        // It counts toward the cap already: booting it again needs no room under it.
        assert_eq!(
            plan(PlanInput {
                want: 2,
                idle_emulators: s(&["emulator-5580"]),
                other_emulators: s(&["emulator-5582"]),
                emulators_running: 2,
                ..base()
            }),
            Plan {
                reuse: s(&["emulator-5580"]),
                reboot: s(&["emulator-5582"]),
                ..Plan::default()
            }
        );
        assert_eq!(
            plan(PlanInput {
                want: 2,
                other_emulators: s(&["emulator-5580"]),
                emulators_running: 1,
                ..base()
            }),
            Plan {
                reboot: s(&["emulator-5580"]),
                boot: 1,
                ..Plan::default()
            }
        );
    }

    #[test]
    fn a_mode_keeps_to_its_kind() {
        assert_eq!(
            plan_devices(&PlanInput {
                mode: Mode::Emulator,
                free_phones: s(&["P1"]),
                ..base()
            })
            .unwrap()
            .boot,
            1
        );
        assert_eq!(
            plan_devices(&PlanInput {
                mode: Mode::Phone,
                busy_phones: 2,
                unready: Unready {
                    unauthorized: 1,
                    ..Unready::default()
                },
                ..base()
            }),
            Err("no free phone: 2 phone(s) busy, 1 unauthorized (tap Allow on the phone)".into())
        );
    }

    #[test]
    fn a_phone_wait_counts_each_kind_of_phone_that_is_not_ready_apart() {
        assert_eq!(
            plan_devices(&PlanInput {
                mode: Mode::Phone,
                busy_phones: 1,
                unready: Unready {
                    locked: 1,
                    asleep: 2,
                    stay_awake_off: 1,
                    battery_faked: 1,
                    offline: 1,
                    unauthorized: 1,
                },
                ..base()
            }),
            Err(
                "no free phone: 1 phone(s) busy, 1 locked (unlock it once), 2 asleep (wake it), \
                 1 stay-awake off (replug it), 1 battery faked (run devlab prep), 1 offline, \
                 1 unauthorized (tap Allow on the phone)"
                    .into()
            )
        );
    }

    #[test]
    fn a_locked_phone_is_skipped_by_default_and_an_emulator_stands_in() {
        // The caller leaves a phone that is not ready out of `free_phones`.
        let plan = plan_devices(&PlanInput {
            mode: Mode::Any,
            unready: Unready {
                locked: 1,
                ..Unready::default()
            },
            ..base()
        })
        .unwrap();
        assert_eq!((plan.phones.len(), plan.boot), (0, 1));
        assert_eq!(
            plan_devices(&PlanInput {
                mode: Mode::Any,
                emulators_running: 2,
                unready: Unready {
                    locked: 1,
                    ..Unready::default()
                },
                ..base()
            }),
            Err("no free phone (0 phone(s) busy, 1 locked (unlock it once)) and the emulator cap (2) is reached".into())
        );
    }

    #[test]
    fn a_pair_is_all_or_nothing_within_the_cap_and_the_memory_floor() {
        assert_eq!(
            plan_devices(&PlanInput {
                want: 2,
                emulators_running: 1,
                busy_phones: 3,
                ..base()
            }),
            Err("no free phone (3 phone(s) busy) and the emulator cap (2) is reached".into())
        );
        assert_eq!(
            plan_devices(&PlanInput {
                mem_available_mb: 7000,
                ..base()
            }),
            Err("no free phone (0 phone(s) busy) and too little memory for an emulator (7000 MB free, need 8192)".into())
        );
        // CI's headroom was taken from the free memory before the plan: the wait says so.
        assert_eq!(
            plan_devices(&PlanInput {
                mem_available_mb: 7000,
                ci_headroom_mb: 4096,
                ..base()
            }),
            Err("no free phone (0 phone(s) busy) and too little memory for an emulator (7000 MB free, need 8192): too little memory after CI's headroom (4096 MB)".into())
        );
    }

    #[test]
    fn a_device_adb_reaches_for_nothing_is_not_called_ready() {
        let locked = "isKeyguardShowing=true";
        assert_eq!(prep_warning(true, Some("")), None);
        assert_eq!(prep_warning(false, Some("")), None);
        assert_eq!(prep_warning(true, None), None);
        assert_eq!(prep_warning(true, Some(locked)), lock_warning(locked));
        assert_eq!(
            prep_warning(false, None),
            Some("adb could not reach it: plug it in and allow USB debugging, then devlab prep")
        );
    }

    #[test]
    fn the_emulators_to_boot_need_their_ram_above_the_floor_of_room() {
        // Room already counts the emulators still booting (#226): only the new ones are asked.
        let ask = |want, mem_available_mb| PlanInput {
            want,
            mem_available_mb,
            emulators_running: 2,
            max_emulators: 4,
            ..base()
        };
        assert_eq!(plan_devices(&ask(2, 11_264)).map(|p| p.boot), Ok(2));
        assert_eq!(
            plan_devices(&ask(2, 11_263)),
            Err("no free phone (0 phone(s) busy) and too little memory for an emulator (11263 MB free, need 11264)".into())
        );
    }

    #[test]
    fn device_lines_carry_their_model_and_state() {
        let text = "List of devices attached\nFAKEPHONE01            device usb:1-1 product:shiba model:Pixel_8 device:shiba\nemulator-5580          offline\n\n";
        assert_eq!(
            parse_devices_l(text),
            vec![
                Attached {
                    serial: "FAKEPHONE01".into(),
                    state: "device".into(),
                    kind: "phone",
                    model: "Pixel 8".into()
                },
                Attached {
                    serial: "emulator-5580".into(),
                    state: "offline".into(),
                    kind: "emulator",
                    model: String::new()
                },
            ]
        );
        assert_eq!(kind_of("emulator-x"), "phone");
    }

    #[test]
    fn track_frames_include_an_empty_list_and_leave_a_split_frame() {
        let buf = b"0013FAKEPHONE01\tdevice\n00000013FAKE";
        let (frames, used) = parse_track(buf);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0][0].serial, "FAKEPHONE01");
        assert!(frames[1].is_empty());
        assert_eq!(used, 27);
    }

    #[test]
    fn a_held_device_not_attached_as_device_is_lost() {
        let held = |state: Option<&str>| Held {
            serial: "FAKEPHONE01".into(),
            kind: "phone".into(),
            model: "Pixel 8".into(),
            state: state.map(str::to_owned),
        };
        assert_eq!(lost(&[held(Some("device"))]), None);
        assert_eq!(
            lost(&[held(None)]).unwrap(),
            "phone FAKEPHONE01 (Pixel 8) is unplugged: run devlab acquire to replace it"
        );
        assert_eq!(
            lost(&[held(Some("offline"))]).unwrap(),
            "phone FAKEPHONE01 (Pixel 8) is offline: run devlab acquire to replace it"
        );
    }

    #[test]
    fn a_device_reclaimed_for_a_waiter_is_lost_saying_how_long_its_lease_idled() {
        let gone = Reclaimed {
            serial: "FAKEPHONE01".into(),
            kind: "phone".into(),
            model: "Pixel 8".into(),
            idle_min: 12,
        };
        assert_eq!(
            reclaimed_lost(&[gone]).unwrap(),
            "phone FAKEPHONE01 (Pixel 8) was reclaimed after 12 min idle: run devlab acquire to replace it"
        );
        assert_eq!(reclaimed_lost(&[]), None);
    }

    #[test]
    fn rows_join_what_adb_lists_what_leases_hold_and_what_devlab_runs() {
        let attached = parse_devices_l(
            "FAKEPHONE01 offline usb:1-1\nemulator-5580 device model:sdk_gphone64_x86_64\n",
        );
        let held = vec![HeldBy {
            serial: "FAKEPHONE01".into(),
            kind: "phone".into(),
            model: "Pixel 8".into(),
            holder: "lease 1 plain-a (claude:9)".into(),
        }];
        let emus = vec![
            EmulatorView {
                serial: "emulator-5580".into(),
                booting: false,
                idle_since: Some(1000),
            },
            EmulatorView {
                serial: "emulator-5582".into(),
                booting: true,
                idle_since: None,
            },
        ];
        let lines: Vec<String> = device_rows(&attached, &held, &emus, 1000)
            .iter()
            .map(device_line)
            .collect();
        assert_eq!(
            lines,
            vec![
                "  FAKEPHONE01        phone    Pixel 8        offline      lease 1 plain-a (claude:9)",
                "  emulator-5580      emulator sdk gphone64 x ready        idle 0m",
                "  emulator-5582      emulator -              booting      free",
            ]
        );
    }

    #[test]
    fn prep_lifts_the_keyguard_and_reads_the_lock_screen() {
        assert_eq!(
            prep_command(true, false),
            "dumpsys battery reset & settings put global stay_on_while_plugged_in 7 & settings put global adb_allowed_connection_time 0 & settings put global verifier_verify_adb_installs 0 & (input keyevent KEYCODE_WAKEUP; wm dismiss-keyguard) & wait"
        );
        // adb's authorization timeout goes off whether or not the screen is kept on.
        assert_eq!(
            prep_command(false, false),
            "dumpsys battery reset & settings put global adb_allowed_connection_time 0 & settings put global verifier_verify_adb_installs 0 & (input keyevent KEYCODE_WAKEUP; wm dismiss-keyguard) & wait"
        );
        assert!(!prep_command(true, true).contains("KEYCODE_POWER"));
        assert_eq!(lock_warning("\n"), None);
        assert!(lock_warning("  mDreamingLockscreen=true").is_some());
    }
}
