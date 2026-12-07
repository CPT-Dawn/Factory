//! `factory bar`: the bar feed. One daemon call for the whole snapshot, and no other process;
//! factory-core's feed builder turns it into one line, or with `--json` into Zenith's cockpit v1
//! document. The factory measures, the bar displays (ADR 0001).
//!
//! With the daemon unreachable (nothing listens, it hangs up or it doesn't answer in time),
//! `--json` still prints a valid document, one critical "factory daemon down" chip, and exits 0:
//! the bar says what is wrong rather than going blank. Without `--json`, and for any other
//! failure (a bad config, a daemon that refuses), it follows the exit-code table.

use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use factory_core::bar::{self, Snapshot};
use serde_json::{Value, json};

use crate::admission::Admission;
use crate::client::{self, ANSWER_TIMEOUT, Unanswered};
use crate::clock;
use crate::config;
use crate::fleet::Fleet;
use crate::leads::Leads;
use crate::output::{self, Done, Failure};
use crate::paths::Paths;
use crate::protocol::{BAR, BarParams};
use crate::quotas::QuotaKeeper;
use crate::status;
use crate::steward::Steward;

pub fn run(json: bool) -> ExitCode {
    let (paths, params) = match request() {
        Ok(request) => request,
        Err(failure) => return output::finish(Err(failure), json),
    };
    match client::call_running::<_, Snapshot>(&paths, BAR, &params, ANSWER_TIMEOUT) {
        Ok(snapshot) => {
            let feed = serde_json::to_value(bar::feed(&snapshot))
                .unwrap_or_else(|e| json!({"error": e.to_string()}));
            output::finish(Ok(Done::new(bar::line(&snapshot), feed)), json)
        }
        Err(Unanswered::Down(failure)) if json => {
            let feed = bar::daemon_down(&failure.message, clock::now().unix_millis());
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
fn request() -> Result<(Paths, BarParams), Failure> {
    let paths = Paths::from_env()?;
    let claude_hold_at = config::claude_hold_at(&paths)?;
    let codex = config::codex_params(&paths)?;
    let agy_hold_at = config::agy_hold_at(&paths)?;
    let kvm_floor_mb = config::kvm_floor_mb(&paths)?;
    Ok((
        paths,
        BarParams {
            claude_hold_at,
            codex,
            agy_hold_at,
            kvm_floor_mb,
        },
    ))
}

/// The daemon's side: everything the bar shows, from memory alone. A Codex reading older than
/// 5 minutes, or an agy one, starts an ask in the background that lands for the next run: the
/// bar shows what the keeper holds meanwhile, unknown when it holds nothing.
pub async fn snapshot(
    params: &BarParams,
    leads: &Leads,
    steward: &Steward,
    quotas: &Arc<QuotaKeeper>,
    fleet: &Fleet,
    admission: &Admission,
    mut lab: bar::lab::Lab,
) -> Snapshot {
    let ci = fleet.snapshot();
    lab.room = lab
        .room
        .map(|room| admission.owing(room.with_kvm(params.kvm_floor_mb, ci.kvm_jobs())));
    Snapshot {
        now: clock::now().unix_millis(),
        claude: quotas.claude(params.claude_hold_at),
        codex: quotas.codex_glance(&params.codex),
        agy: quotas.agy(Duration::ZERO).await,
        agy_hold_at: params.agy_hold_at,
        waits: leads.registered(),
        leads: status::leads_seen(leads, steward),
        ci,
        lab,
    }
}
