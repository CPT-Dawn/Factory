//! Whether a phone can run unattended (#55): its **readiness**, judged from what adb's probes
//! print, and the one desktop notification each change of it earns.

use super::devices::{LOCK_PROBE, PREP_KEYS, STAY_ON, prep_settings};
use super::shell::{answers, side_by_side};

/// The shell line that prints which power sources the phone is on.
/// It ends in `head` so that naming no source is an answer, not a failure.
/// A battery a test faked (`dumpsys battery unplug`, `set`) shows `UPDATES STOPPED` first (#84).
pub const BATTERY_PROBE: &str = "dumpsys battery | grep -E 'powered: |UPDATES STOPPED' | head -8";
/// The shell line that prints whether the screen is awake.
pub const POWER_PROBE: &str = "dumpsys power | grep -E 'mWakefulness=' | head -1";

/// The shell line that prints each of the phone's global settings a prep sets, a `key=value` line
/// each, none for one that was never set. It fails when the settings can't be read, and only then.
fn settings_probe() -> String {
    format!(
        "s=$(settings list global) && {{ echo \"$s\" | grep -E '^({})='; true; }}",
        PREP_KEYS.join("|")
    )
}

/// The shell line of one look at a phone: all a [`Look`] holds, in one `adb shell`.
pub fn look_command() -> String {
    let settings = settings_probe();
    side_by_side(&[&settings, BATTERY_PROBE, POWER_PROBE, LOCK_PROBE])
}

/// What one [`look_command`] said of a phone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Look {
    pub probe: Probe,
    /// The settings a prep sets, as the phone has them now; none when they could not be read.
    settings: Option<String>,
}

impl Look {
    /// The look whose shell printed `out` (none: adb failed) at a phone adb lists as `state`.
    pub fn read(state: &str, out: Option<&str>) -> Look {
        let mut parts = answers(out, 4).into_iter();
        let mut next = || parts.next().flatten();
        let settings = next();
        Look {
            probe: Probe {
                state: state.to_owned(),
                stay_on: settings
                    .as_deref()
                    .map(|s| setting(s, STAY_ON).unwrap_or("null").to_owned()),
                battery: next(),
                power: next(),
                lock: next(),
            },
            settings,
        }
    }

    /// What `devlab check` warns of a ready phone: adb's authorization still times out (the prep
    /// turns it off where the phone lets it), so the phone will ask to allow USB debugging again.
    pub fn warning(&self) -> Option<&'static str> {
        let settings = self.settings.as_deref().unwrap_or_default();
        auth_timeout_warning(setting(settings, "adb_allowed_connection_time"))
    }

    /// Whether a prep with these choices would change nothing: the look found the phone ready (its
    /// own battery, awake, unlocked) with every setting the prep puts as it puts it.
    pub fn prepped(&self, stay_awake: bool, animations_off: bool) -> bool {
        let settings = self.settings.as_deref().unwrap_or_default();
        judge(&self.probe) == Readiness::Ready
            && prep_settings(stay_awake, animations_off)
                .iter()
                .all(|(key, value)| setting(settings, key) == Some(value))
    }
}

/// The value of `key` in `settings`, `key=value` lines.
fn setting<'a>(settings: &'a str, key: &str) -> Option<&'a str> {
    settings
        .lines()
        .find_map(|line| line.trim().strip_prefix(key)?.strip_prefix('='))
}

/// What a phone with USB debugging off asks of the owner, on the bar and in `devlab status`.
pub const USB_DEBUGGING_OFF_WORDS: &str = "turn on USB debugging";

/// An instant, in milliseconds since the epoch: what a probe's time is kept in. Its own type so
/// that seconds can't stand in for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct EpochMs(pub i64);

/// How old, in ms, a probe of a ready phone may be for a grant to rest on it.
pub const GRANT_FRESH_MS: i64 = 10_000;

/// Whether a grant probes a phone again: its last probe, which found it `was`, is `age_ms` old.
/// One that is ready is believed for [GRANT_FRESH_MS]; one that is not is always probed, so a
/// request sees the phone its owner has just unlocked.
pub fn probe_again(was: Readiness, age_ms: i64) -> bool {
    was != Readiness::Ready || age_ms > GRANT_FRESH_MS
}

/// How old, in ms, a look that found a phone prepped may be for a grant to hand the phone over
/// without a prep of its own: the time a look made for that very grant takes to reach it. Someone
/// can lock a phone by hand between looks, so an older one is not enough.
pub const PREPPED_FRESH_MS: i64 = 3_000;

/// How long before its [GRANT_FRESH_MS] are up a grant's refresh probes a ready phone again,
/// so that the probe is still fresh when the grant reads it.
pub const GRANT_MARGIN_MS: i64 = 2_000;

/// Whether a grant's refresh probes a phone again: as [probe_again], and a ready one already
/// once its probe, `age_ms` old, is due within [GRANT_MARGIN_MS].
pub fn refresh_again(was: Readiness, age_ms: i64) -> bool {
    probe_again(was, age_ms.saturating_add(GRANT_MARGIN_MS))
}

/// What a grant takes a phone to be: `state` is how adb shows it now, `probed` what the last
/// probe of it found and how many ms ago it began, on a clock that never steps back, if one
/// was made since adb has shown it so.
/// A phone adb can't use is what adb says, whatever was probed before; one it can use is what
/// its probe found, or offline before any. None: a ready probe more than [GRANT_FRESH_MS] old,
/// which the grant has made again before it believes the phone ready.
pub fn for_grant(state: &str, probed: Option<(Readiness, i64)>) -> Option<Readiness> {
    if state != "device" {
        return Some(judge(&Probe {
            state: state.to_owned(),
            stay_on: None,
            battery: None,
            power: None,
            lock: None,
        }));
    }
    match probed {
        None => Some(Readiness::Offline),
        Some((Readiness::Ready, age_ms)) if probe_again(Readiness::Ready, age_ms) => None,
        Some((readiness, _)) => Some(readiness),
    }
}

/// What a phone is, as far as running unattended goes. Serialized as its [`Readiness::word`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Readiness {
    /// Authorized, kept awake on its power source, awake and unlocked.
    Ready,
    /// The keyguard shows.
    Locked,
    /// The screen is not awake.
    Asleep,
    /// `stay_on_while_plugged_in` doesn't cover the power source it is on.
    #[serde(rename = "stay-awake off")]
    StayAwakeOff,
    /// A test faked its battery (`dumpsys battery unplug`) and never reset it: it says it is
    /// on no power, so the screen sleeps whatever stay-awake says (#84).
    #[serde(rename = "battery faked")]
    BatteryFaked,
    /// adb lists it, but the phone hasn't allowed this computer's USB debugging.
    Unauthorized,
    /// adb lists it but can't reach it.
    Offline,
    /// Plugged in, but adb doesn't list it: its USB debugging is off ([`crate::lab::usb`]).
    #[serde(rename = "usb-debugging-off")]
    UsbDebuggingOff,
}

impl Readiness {
    /// The word the store and `--json` keep.
    pub fn word(self) -> &'static str {
        match self {
            Readiness::Ready => "ready",
            Readiness::Locked => "locked",
            Readiness::Asleep => "asleep",
            Readiness::StayAwakeOff => "stay-awake off",
            Readiness::BatteryFaked => "battery faked",
            Readiness::Unauthorized => "unauthorized",
            Readiness::Offline => "offline",
            Readiness::UsbDebuggingOff => "usb-debugging-off",
        }
    }

    pub fn from_word(word: &str) -> Option<Readiness> {
        [
            Readiness::Ready,
            Readiness::Locked,
            Readiness::Asleep,
            Readiness::StayAwakeOff,
            Readiness::BatteryFaked,
            Readiness::Unauthorized,
            Readiness::Offline,
            Readiness::UsbDebuggingOff,
        ]
        .into_iter()
        .find(|r| r.word() == word)
    }
}

/// What adb said of one phone: its state in adb's list, and what each probe printed (none
/// when adb failed to run it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    pub state: String,
    /// Its `stay_on_while_plugged_in` setting: a bit per power source the screen stays on for (1
    /// AC, 2 USB, 4 wireless, 8 dock).
    pub stay_on: Option<String>,
    /// [BATTERY_PROBE]'s output.
    pub battery: Option<String>,
    /// [POWER_PROBE]'s output.
    pub power: Option<String>,
    /// [crate::lab::devices::LOCK_PROBE]'s output: non-empty while the keyguard shows.
    pub lock: Option<String>,
}

/// The phone's readiness. adb's own word comes first, then stay-awake (without it the screen
/// sleeps and locks again), then the keyguard, then the screen.
pub fn judge(p: &Probe) -> Readiness {
    match p.state.as_str() {
        "device" => {}
        "unauthorized" => return Readiness::Unauthorized,
        _ => return Readiness::Offline,
    }
    // A probe adb got no answer to leaves the phone unknown, not fine.
    let (Some(stay_on), Some(battery), Some(power), Some(lock)) = (
        p.stay_on.as_deref(),
        p.battery.as_deref(),
        p.power.as_deref(),
        p.lock.as_deref(),
    ) else {
        return Readiness::Offline;
    };
    // A faked battery is why it reads as on no power: that is what to undo.
    if battery.contains("UPDATES STOPPED") {
        return Readiness::BatteryFaked;
    }
    let stay_on: u32 = stay_on.trim().parse().unwrap_or(0);
    // A phone on no power at all sleeps whatever stay-awake says.
    let sources = power_sources(battery);
    if sources == 0 || stay_on & sources != sources {
        return Readiness::StayAwakeOff;
    }
    if !lock.trim().is_empty() {
        return Readiness::Locked;
    }
    let wakefulness = power
        .split_whitespace()
        .find_map(|w| w.strip_prefix("mWakefulness="));
    if wakefulness.is_some_and(|w| w != "Awake") {
        return Readiness::Asleep;
    }
    Readiness::Ready
}

/// The stay-awake bits of the power sources `dumpsys battery` says the phone is on, none when
/// it says each is off; USB when it names no source, as a phone adb reaches over USB is on it.
fn power_sources(battery: &str) -> u32 {
    let mut named = false;
    let on: u32 = battery
        .lines()
        .filter_map(|line| {
            let (source, powered) = line.trim().split_once(" powered:")?;
            named = true;
            (powered.trim() == "true").then_some(match source {
                "AC" => 1,
                "USB" => 2,
                "Wireless" => 4,
                "Dock" => 8,
                _ => 0,
            })
        })
        .fold(0, |bits, bit| bits | bit);
    if named { on } else { 2 }
}

/// The name a phone goes by, in notifications and on the bar: its `model`, else its serial;
/// with the last 4 of its serial when `shared`, another phone being of its model.
pub fn phone_name(model: &str, serial: &str, shared: bool) -> String {
    if model.is_empty() {
        return serial.to_owned();
    }
    if !shared {
        return model.to_owned();
    }
    let chars: Vec<char> = serial.chars().collect();
    let last: String = chars[chars.len().saturating_sub(4)..].iter().collect();
    format!("{model} ({last})")
}

/// How loud a notification is: `notify-send -u`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Urgency {
    Low,
    Normal,
    Critical,
}

impl Urgency {
    pub fn word(self) -> &'static str {
        match self {
            Urgency::Low => "low",
            Urgency::Normal => "normal",
            Urgency::Critical => "critical",
        }
    }
}

/// One desktop notification: its summary line, a body that says what to do, and its urgency.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub summary: String,
    pub body: String,
    pub urgency: Urgency,
}

/// What is kept of a phone from its plug-in to its unplug: its last readiness, and whether it
/// was ready at any point since it was plugged in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Known {
    pub readiness: Readiness,
    pub ever_ready: bool,
}

/// What is kept of a phone once a probe found it `now`; `before` is none for a phone just
/// plugged in.
pub fn after(before: Option<Known>, now: Readiness) -> Known {
    Known {
        readiness: now,
        ever_ready: before.is_some_and(|k| k.ever_ready) || now == Readiness::Ready,
    }
}

const UNLOCK_ONCE: &str = "Unlock it once: it stays awake and unlocked while plugged in.";

/// The notification a phone named `name` earns when a probe finds it `now`; none when its
/// readiness did not change, so no state is said twice.
pub fn notice(name: &str, before: Option<Known>, now: Readiness) -> Option<Notice> {
    if before.is_some_and(|k| k.readiness == now) {
        return None;
    }
    let was_ready = before.is_some_and(|k| k.ever_ready);
    let (summary, body, urgency) = match now {
        Readiness::Ready if was_ready => (
            format!("{name} ready again"),
            "It stays awake and unlocked while plugged in.",
            Urgency::Normal,
        ),
        Readiness::Ready => (
            format!("{name} ready"),
            "It stays awake and unlocked while plugged in.",
            Urgency::Low,
        ),
        Readiness::Locked if was_ready => (
            format!("{name} locked again"),
            "Unlock it once: it stays awake and unlocked while plugged in. If it locks again, check it is on power and run devlab check.",
            Urgency::Critical,
        ),
        Readiness::Locked => (
            format!("{name} needs unlocking"),
            UNLOCK_ONCE,
            Urgency::Critical,
        ),
        Readiness::Asleep => (
            format!("{name} asleep"),
            "Its screen is off: wake it and unlock it once; it stays awake while plugged in.",
            Urgency::Normal,
        ),
        Readiness::StayAwakeOff => (
            format!("{name} won't stay awake"),
            "Stay-awake is off for the power it is on: replug it, or run devlab prep.",
            Urgency::Normal,
        ),
        Readiness::BatteryFaked => (
            format!("{name}'s battery is faked"),
            "A test left dumpsys battery faking its power, so it sleeps: run devlab prep to reset it.",
            Urgency::Normal,
        ),
        Readiness::Unauthorized => (
            format!("{name}: allow USB debugging"),
            "Unlock the phone and tap Allow (tick Always allow from this computer).",
            Urgency::Critical,
        ),
        Readiness::Offline => (
            format!("{name} offline"),
            "adb can't reach it: replug it, or run adb kill-server.",
            Urgency::Normal,
        ),
        Readiness::UsbDebuggingOff => (
            format!("{name}: turn on USB debugging"),
            "Settings > Developer options > USB debugging: adb can't see it until it is on.",
            Urgency::Normal,
        ),
    };
    Some(Notice {
        summary,
        body: body.to_owned(),
        urgency,
    })
}

/// The notification for a phone named `name` that was unplugged; `holder` names the lease
/// that held it (`lease 3 (demo-a)`), if one did.
pub fn unplugged(name: &str, holder: Option<&str>) -> Notice {
    Notice {
        summary: format!("{name} unplugged"),
        body: holder.map_or_else(String::new, |h| {
            format!("{h} was using it; its runs fail until it is back.")
        }),
        urgency: if holder.is_some() {
            Urgency::Critical
        } else {
            Urgency::Low
        },
    }
}

/// What `devlab check` says of phone `serial`: ready, or what is wrong and what to do.
/// `readiness` is none for a phone adb doesn't list; `warning` is said after a ready.
pub fn check_line(
    serial: &str,
    model: &str,
    readiness: Option<Readiness>,
    warning: Option<&str>,
) -> String {
    let name = if model.is_empty() {
        serial.to_owned()
    } else {
        format!("{serial} ({model})")
    };
    let what = match readiness {
        None => "not attached: plug it in and allow USB debugging".to_owned(),
        Some(Readiness::Ready) => match warning {
            Some(w) => format!("ready; {w}"),
            None => "ready".to_owned(),
        },
        Some(Readiness::Locked) => {
            "locked: unlock it once; it then stays awake and unlocked while plugged in".to_owned()
        }
        Some(Readiness::Asleep) => {
            "asleep: wake it and unlock it once; it then stays awake while plugged in".to_owned()
        }
        Some(Readiness::StayAwakeOff) => {
            format!("stay-awake off: replug it, or run devlab prep {serial}")
        }
        Some(Readiness::BatteryFaked) => format!(
            "battery faked: a test left dumpsys battery faking its power; run devlab prep {serial}"
        ),
        Some(Readiness::Unauthorized) => {
            "unauthorized: unlock it and tap Allow on the USB debugging prompt (tick Always allow)"
                .to_owned()
        }
        Some(Readiness::Offline) => "offline: replug it, or run adb kill-server".to_owned(),
        Some(Readiness::UsbDebuggingOff) => {
            "USB debugging off: turn it on in Developer options, then replug it".to_owned()
        }
    };
    format!("{name}: {what}")
}

/// The shell line that says whether a phone has a secure lock: `secure=true` or `secure=false`.
pub const SECURE_LOCK_PROBE: &str = "dumpsys window policy | grep -E '^ *secure=' | head -1";

/// Whether the phone whose [SECURE_LOCK_PROBE] printed `out` has a PIN, pattern or password;
/// none when it didn't say.
pub fn secure_lock(out: Option<&str>) -> Option<bool> {
    match out?.trim() {
        "secure=true" => Some(true),
        "secure=false" => Some(false),
        _ => None,
    }
}

/// What `devlab check` adds for a phone with a secure lock.
pub const SECURE_LOCK_NOTE: &str =
    "secure lock: once it reboots or locks, the lab loses it until a person unlocks it";

/// The warning for a phone whose `adb_allowed_connection_time` setting is `out`: adb's authorization
/// still times out (the prep turns it off where the phone lets it), so the phone will ask to
/// allow USB debugging again.
pub fn auth_timeout_warning(out: Option<&str>) -> Option<&'static str> {
    (out.map(str::trim) != Some("0")).then_some(
        "adb authorization may time out: turn on Developer options > Disable adb authorization timeout",
    )
}
