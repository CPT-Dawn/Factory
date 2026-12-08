//! `factory status`: one screen of what the daemon holds.
//!
//! The CLI sends the configured review backends (the config is the CLI's to read) and the daemon
//! answers from its own state: the lease store, the router's quotas, the Claude plan's quota, the picture of the leads, the
//! wait registry and the context steward's table. No call to adb, docker or herdr is made.

use std::fs;
use std::sync::Arc;

use factory_core::status::{self, Host, Status};
use serde_json::json;

use crate::client;
use crate::config;
use crate::fleet::Fleet;
use crate::lab::service::Lab;
use crate::leads::Leads;
use crate::output::{Done, Failure};
use crate::paths::{self, Paths};
use crate::protocol::{BackendSlots, LeadContext, STATUS, StatusParams};
use crate::quotas::{AGY_GLANCE, QuotaKeeper};
use crate::router::Router;
use crate::steward::Steward;
use factory_core::quota::WhenBusy;

pub fn run() -> Result<Done, Failure> {
    let paths = Paths::from_env()?;
    let backends = config::review_backends(&paths)?
        .into_iter()
        .map(|backend| BackendSlots {
            step_over_ms: None,
            cli: Some(config::cli_name(backend.cli).to_owned()),
            name: backend.name,
            concurrency: backend.concurrency,
            when_busy: backend.when_busy.unwrap_or(WhenBusy::Queue).into(),
        })
        .collect();
    let claude_hold_at = config::claude_hold_at(&paths)?;
    let codex = config::codex_params(&paths)?;
    let agy_hold_at = config::agy_hold_at(&paths)?;
    let status: Status = client::call(
        &paths,
        STATUS,
        &StatusParams {
            backends,
            claude_hold_at,
            codex,
            agy_hold_at,
        },
    )?;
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
    leads: &Leads,
    steward: &Steward,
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
        waits: leads.registered(),
        leads: leads_seen(leads, steward),
        ci,
        host: host(),
    })
}

/// The leads in herdr as the daemon last pictured them, with what the context steward knows.
pub fn leads_seen(leads: &Leads, steward: &Steward) -> status::Leads {
    let (error, reports) = leads.picture();
    let monitor = steward.status();
    let seen = reports
        .into_iter()
        .map(|report| {
            let context = monitor.leads.iter().find(|ctx| ctx.lead == report.lead);
            lead(report, context)
        })
        .collect();
    status::Leads {
        error,
        monitor: monitor.running,
        leads: seen,
    }
}

fn lead(report: crate::protocol::LeadReport, context: Option<&LeadContext>) -> status::Lead {
    status::Lead {
        name: report.lead,
        state: report.state,
        status: report.status,
        pane: report.pane,
        report: report.report,
        session: context.and_then(|ctx| ctx.session.clone()),
        tokens: context.and_then(|ctx| ctx.tokens),
        asked: context.is_some_and(|ctx| ctx.asked),
        compacting: context.is_some_and(|ctx| ctx.compacting),
        subagents: context.map_or_else(Vec::new, |ctx| {
            ctx.subagents
                .iter()
                .map(|sub| status::Subagent {
                    agent: sub.agent.clone(),
                    description: sub.description.clone(),
                    tokens: sub.tokens,
                    told: sub.told,
                })
                .collect()
        }),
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
