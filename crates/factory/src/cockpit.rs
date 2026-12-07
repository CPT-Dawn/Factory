//! `factory cockpit` (alias `factory bar`, for one release): the cockpit feed. One daemon call
//! for the whole snapshot, and no other process; factory-core's feed builder turns it into one
//! line, or with `--json` into the v2 document the CockPit repo's contract pins (ADR 0005). The
//! factory measures, the cockpit displays (ADR 0001).
//!
//! With the daemon unreachable (nothing listens, it hangs up or it doesn't answer in time),
//! `--json` still prints a valid document that says the daemon is down, and exits 0: the tablet
//! says what is wrong rather than going blank. Without `--json`, and for any other failure (a bad
//! config, a daemon that refuses), it follows the exit-code table.

use std::fs;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use factory_core::cockpit::{self, Host, Snapshot};
use serde_json::{Value, json};

use crate::admission::Admission;
use crate::client::{self, ANSWER_TIMEOUT, Unanswered};
use crate::clock;
use crate::config;
use crate::fleet::Fleet;
use crate::leads::Leads;
use crate::output::{self, Done, Failure};
use crate::paths::{self, Paths};
use crate::protocol::{COCKPIT, CockpitParams};
use crate::quotas::QuotaKeeper;
use crate::status;
use crate::steward::Steward;

pub fn run(json: bool) -> ExitCode {
    let (paths, params) = match request() {
        Ok(request) => request,
        Err(failure) => return output::finish(Err(failure), json),
    };
    match client::call_running::<_, Snapshot>(&paths, COCKPIT, &params, ANSWER_TIMEOUT) {
        Ok(snapshot) => {
            let feed = cockpit::feed(&snapshot);
            let line = cockpit::line(&feed);
            let feed =
                serde_json::to_value(feed).unwrap_or_else(|e| json!({"error": e.to_string()}));
            output::finish(Ok(Done::new(line, feed)), json)
        }
        Err(Unanswered::Down(_)) if json => {
            let feed = cockpit::daemon_down(clock::now().unix_millis());
            let feed = serde_json::to_value(feed).unwrap_or(Value::Null);
            output::finish(Ok(Done::new("factory daemon down", feed)), true)
        }
        Err(Unanswered::Down(failure)) => output::finish(
            Err(Failure::new(
                failure.exit,
                format!("factory daemon down: {}", failure.message),
            )),
            false,
        ),
        // The daemon is up and said no: the exit-code table as usual.
        Err(Unanswered::Refused(failure)) => output::finish(Err(failure), json),
    }
}

/// The request, from the paths and the config: a failure here is no daemon's, and keeps the
/// exit-code table.
fn request() -> Result<(Paths, CockpitParams), Failure> {
    let paths = Paths::from_env()?;
    let claude_hold_at = config::claude_hold_at(&paths)?;
    let codex = config::codex_params(&paths)?;
    let agy_hold_at = config::agy_hold_at(&paths)?;
    let vps_runners = config::vps_runners(&paths)?;
    Ok((
        paths,
        CockpitParams {
            claude_hold_at,
            codex,
            agy_hold_at,
            vps_runners,
        },
    ))
}

/// The daemon's side: everything the feed shows, from memory and `/proc` alone. A Codex reading
/// older than 5 minutes, or an agy one, starts an ask in the background that lands for the next
/// run: the feed shows what the keeper holds meanwhile.
pub async fn snapshot(
    params: &CockpitParams,
    leads: &Leads,
    steward: &Steward,
    quotas: &Arc<QuotaKeeper>,
    fleet: &Fleet,
    admission: &Admission,
    mut lab: cockpit::lab::Lab,
) -> Snapshot {
    let ci = fleet.snapshot();
    lab.room = lab.room.map(|room| admission.owing(room));
    Snapshot {
        now: clock::now().unix_millis(),
        claude: quotas.claude(params.claude_hold_at),
        codex: quotas.codex_glance(&params.codex),
        agy: quotas.agy(Duration::ZERO).await,
        agy_hold_at: params.agy_hold_at,
        leads: status::leads_seen(leads, steward),
        ci,
        vps_runners: params.vps_runners.clone(),
        lab,
        host: host(),
    }
}

/// The host's memory, from `/proc/meminfo`, and its CPU load: the 1-minute load average of
/// `/proc/loadavg` over the CPUs this process may use.
fn host() -> Host {
    let meminfo = fs::read_to_string(paths::meminfo()).unwrap_or_default();
    let field = |name: &str| {
        meminfo
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|kb| kb.parse::<i64>().ok())
            .map_or(0, |kb| kb / 1024)
    };
    let cpus = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    let cpu_percent = fs::read_to_string(paths::loadavg())
        .ok()
        .and_then(|text| text.split_whitespace().next()?.parse::<f64>().ok())
        .filter(|load| load.is_finite() && *load >= 0.0)
        .map(|load| {
            #[allow(
                clippy::cast_precision_loss,
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss
            )]
            let percent = (load / cpus as f64 * 100.0).round() as u32;
            percent
        });
    Host {
        total_mb: field("MemTotal:"),
        available_mb: field("MemAvailable:"),
        cpu_percent,
    }
}
