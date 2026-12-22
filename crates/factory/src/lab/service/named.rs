//! A request that names its device: a real phone, with `--serial` or `--model`, or an emulator's API
//! level, with `--api`. Which phones fit, whether it can ever be served, and why it waits.

use std::collections::{BTreeMap, BTreeSet};

use factory_adapters::emulator::avd_for;
use factory_core::exit::Exit;
use factory_core::lab::base_name;
use factory_core::lab::devices::{
    Attached, PhonePick, Standing, kind_of, named_phone_wait, unknown_phone,
};
use factory_core::lab::ready::Readiness;
use rusqlite::Connection;

use super::{Lease, Refused, Sight, activity, grant_readiness, state_of, store};
use crate::lab::readiness::ReadyRow;
use crate::lab::wire::{DeviceAsk, LeaseDevice};

/// Each phone adb lists or a lease holds, by serial, with its model: an offline phone's line
/// names none, so its lease or its last probe does.
fn phones(seen: &[Attached], leases: &[Lease], probed: &[ReadyRow]) -> BTreeMap<String, String> {
    let held = leases.iter().flat_map(|l| &l.devices);
    let mut out: BTreeMap<String, String> = held
        .filter(|d| d.kind == "phone")
        .map(|d| (d.serial.clone(), d.model.clone()))
        .collect();
    for a in seen.iter().filter(|a| a.kind == "phone") {
        let model = out.entry(a.serial.clone()).or_default();
        if !a.model.is_empty() {
            model.clone_from(&a.model);
        }
    }
    for (serial, model) in out.iter_mut().filter(|(_, model)| model.is_empty()) {
        if let Some(row) = probed.iter().find(|r| r.serial == *serial) {
            model.clone_from(&row.model);
        }
    }
    out
}

/// The phones that fit `pick` for waiter `waiter`, whose lease now is `lease`; `seen`: adb's list,
/// none while it is stale. Refused when no phone fits, or when its lease holds another device,
/// which its command would find first. A phone that fit at an earlier look and is unplugged now
/// still does: the request waits for it.
pub(super) fn fitting(
    c: &Connection,
    pick: &PhonePick,
    waiter: i64,
    lease: Option<&Lease>,
    seen: Option<&[Attached]>,
    probed: &[ReadyRow],
) -> rusqlite::Result<Result<BTreeSet<String>, Refused>> {
    let before = activity::named(c)?.remove(&waiter).unwrap_or_default();
    let Some(seen) = seen else {
        return Ok(Ok(before));
    };
    let all = phones(seen, &store::leases(c)?, probed);
    let model_of = |serial: &str| all.get(serial).map_or("", String::as_str);
    let other = lease.and_then(|l| {
        l.devices
            .iter()
            .filter(|d| state_of(seen, &d.serial) == Some("device"))
            .find(|d| kind_of(&d.serial) != "phone" || !pick.fits(&d.serial, model_of(&d.serial)))
            .map(|d| (l, d))
    });
    if let Some((lease, d)) = other {
        return Ok(Err(holds_another(lease, d, &format!("the {pick}"))));
    }
    let fit: BTreeSet<String> = all
        .iter()
        .filter(|(serial, model)| pick.fits(serial, model))
        .map(|(serial, _)| serial.clone())
        .collect();
    if !fit.is_empty() {
        return Ok(Ok(fit));
    }
    if !before.is_empty() {
        return Ok(Ok(before));
    }
    let there: Vec<(String, String)> = all.into_iter().collect();
    Ok(Err(Refused::Never(
        Exit::Usage,
        unknown_phone(pick, &there),
    )))
}

/// Why a request for an emulator of API level `api` is refused: its lease `lease` holds a device that
/// is none, which its command would find first. None when it holds no such device.
pub(super) fn other_level(
    c: &Connection,
    api: u32,
    ask: &DeviceAsk,
    lease: &Lease,
    seen: &[Attached],
) -> rusqlite::Result<Option<Refused>> {
    let rows = store::emulators(c)?;
    let of_level = |serial: &str| {
        rows.iter()
            .any(|e| e.serial == serial && e.avd == avd_for(e.idx, Some(api), &ask.image))
    };
    Ok(lease
        .devices
        .iter()
        .filter(|d| state_of(seen, &d.serial) == Some("device"))
        .find(|d| !of_level(&d.serial))
        .map(|d| holds_another(lease, d, &format!("an API {api} emulator"))))
}

/// Refuses a request for `wanted` whose lease `lease` holds `d` instead.
fn holds_another(lease: &Lease, d: &LeaseDevice, wanted: &str) -> Refused {
    Refused::Never(
        Exit::Usage,
        format!(
            "lease {} of this worktree already holds {} {}, not {wanted}: run devlab release first",
            lease.id, d.kind, d.serial
        ),
    )
}

/// Why a request that names the phones `named` waits; those in `promised` go to earlier requests.
pub(super) fn why_waits(
    c: &Connection,
    named: &BTreeSet<String>,
    promised: &BTreeSet<String>,
    sight: &Sight<'_>,
) -> rusqlite::Result<String> {
    let leases = store::leases(c)?;
    let models = phones(sight.seen, &leases, &sight.probes.rows);
    let each: Vec<(String, String, Standing)> = named
        .iter()
        .map(|serial| {
            let holder = leases
                .iter()
                .find(|l| l.devices.iter().any(|d| d.serial == *serial));
            let attached = sight.seen.iter().find(|a| a.serial == *serial);
            let standing = match (holder, attached) {
                (Some(l), _) => Standing::Leased(format!(
                    "lease {} {} ({})",
                    l.id,
                    base_name(&l.worktree),
                    l.owner_label
                )),
                (None, None) => Standing::Unplugged,
                (None, Some(a)) => match grant_readiness(sight.probes, sight.since, a, sight.now) {
                    // Not looked at for this request: the one it is promised to does that.
                    None | Some(Readiness::Ready) if promised.contains(serial) => {
                        Standing::Promised
                    }
                    None | Some(Readiness::Offline) if a.state == "device" => Standing::Unprobed,
                    readiness => Standing::Free(readiness.unwrap_or(Readiness::Offline)),
                },
            };
            let model = models.get(serial).cloned().unwrap_or_default();
            (serial.clone(), model, standing)
        })
        .collect();
    Ok(named_phone_wait(&each))
}
