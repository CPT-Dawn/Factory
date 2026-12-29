//! `gantry status`: one screen of what the daemon holds.
//!
//! The CLI sends the configured review backends (the config is the CLI's to read) and the daemon
//! answers from its own state: the lease store, the router's quotas, the Claude plan's quota and
//! the wait registry. No call to adb or docker is made.

use std::fs;
use std::sync::Arc;

use gantry_core::status::{self, Host, Status};
use serde_json::json;

use crate::client;
use crate::config;
use crate::fleet::Fleet;
use crate::lab::service::Lab;
use crate::output::{Done, Failure};
use crate::paths::{self, Paths};
use crate::protocol::{BackendSlots, STATUS, StatusParams};
use crate::quotas::{AGY_GLANCE, QuotaKeeper};
use crate::router::Router;
use crate::waits::Registry;

pub fn run() -> Result<Done, Failure> {
    let paths = Paths::from_env()?;
    let backends = config::review_backends(&paths)?
        .into_iter()
        .map(|backend| BackendSlots {
            cli: Some(config::cli_name(backend.cli).to_owned()),
            name: backend.name,
            concurrency: backend.concurrency,
        })
        .collect();
    let claude_hold_at = config::claude_hold_at(&paths)?;
    let codex = config::codex_params(&paths)?;
    let agy_hold_at = config::agy_hold_at(&paths)?;
    let mut status: Status = client::call(
        &paths,
        STATUS,
        &StatusParams {
            backends,
            claude_hold_at,
            codex,
            agy_hold_at,
        },
    )?;
    status.doctor = crate::doctor::last(&paths);
    status.trials = crate::stats::trials::news(&paths, "status");
    let mut rows = status::screen(&status).into_iter();
    let mut done = Done::new(
        rows.next().unwrap_or_default(),
        serde_json::to_value(&status).unwrap_or_else(|e| json!({"error": e.to_string()})),
    );
    done.more = rows.collect();
    Ok(done)
}

/// The daemon's side: every section from memory or the lease store.
pub async fn gather(
    params: &StatusParams,
    router: &Router,
    lab: &std::sync::Arc<Lab>,
    waits: &Registry,
    quotas: &Arc<QuotaKeeper>,
    fleet: &Fleet,
) -> Result<Status, Failure> {
    let now = crate::clock::now();
    let lab = lab
        .overview()
        .await
        .map_err(|e| Failure::precondition(e.message))?;
    let ci = fleet.snapshot();
    // Both looks wait at once, so their patience together stays under the client's.
    let (codex, agy) = tokio::join!(quotas.codex(&params.codex), quotas.agy(AGY_GLANCE));
    // What each harness's own usage says lifts a cooldown before it is shown, so status and the
    // bar agree within one poll (#279).
    router.see_agy(&params.backends, &agy, params.agy_hold_at);
    router.see_plans(
        quotas,
        &params.backends,
        &params.codex,
        params.claude_hold_at,
    );
    router.forget_unconfigured(&params.backends);
    let (review, review_queue) = router.snapshot(&params.backends, now, &codex);
    Ok(Status {
        now: now.unix_millis(),
        lab,
        review,
        review_queue,
        claude: quotas.claude(params.claude_hold_at),
        codex,
        agy,
        waits: waits.registered(),
        ci,
        github: fleet
            .github()
            .shown(now.unix_millis(), crate::clock::utc_offset(now)),
        host: host(),
        // The CLI reads it from the report's own file.
        doctor: None,
        // And these from the metrics store.
        trials: Vec::new(),
    })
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
