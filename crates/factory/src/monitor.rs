//! `factory monitor start|stop|status`: the context steward, which runs in the daemon.

use factory_core::steward::kilo;
use serde_json::{Value, json};

use crate::client;
use crate::output::{Done, Failure};
use crate::paths::Paths;
use crate::protocol::{
    MONITOR_START, MONITOR_STATUS, MONITOR_STOP, MonitorStartParams, MonitorStatus, MonitorSwitch,
};

/// Starts the steward, which watches the caller's session too, as the chief of staff's.
pub fn start() -> Result<Done, Failure> {
    let params = MonitorStartParams {
        pane: client::waiter(),
        session: std::env::var("CLAUDE_CODE_SESSION_ID")
            .ok()
            .filter(|session| !session.is_empty()),
    };
    switch(
        MONITOR_START,
        &params,
        "monitor started",
        "monitor already running",
    )
}

pub fn stop() -> Result<Done, Failure> {
    switch(
        MONITOR_STOP,
        &json!({}),
        "monitor stopped",
        "monitor was not running",
    )
}

pub fn status() -> Result<Done, Failure> {
    let paths = Paths::from_env()?;
    let status: MonitorStatus = client::call(&paths, MONITOR_STATUS, &json!({}))?;
    let json = serde_json::to_value(&status).unwrap_or(Value::Null);
    Ok(Done::new(line(&status), json))
}

fn switch(
    method: &str,
    params: &impl serde::Serialize,
    changed: &str,
    unchanged: &str,
) -> Result<Done, Failure> {
    let paths = Paths::from_env()?;
    let switch: MonitorSwitch = client::call(&paths, method, params)?;
    let json = serde_json::to_value(&switch).unwrap_or(Value::Null);
    Ok(Done::new(
        if switch.changed { changed } else { unchanged },
        json,
    ))
}

/// `monitor off`, or whether it watches the chief of staff, how many leads and subagents, and
/// the one with the most context.
fn line(status: &MonitorStatus) -> String {
    if !status.running {
        return "monitor off".to_owned();
    }
    let subagents: usize = status.leads.iter().map(|lead| lead.subagents.len()).sum();
    let leads = status.leads.iter().filter(|lead| !lead.chief).count();
    let chief = if status.leads.iter().any(|lead| lead.chief) {
        "chief of staff, "
    } else {
        ""
    };
    let mut line = format!(
        "monitor on: {chief}{}, {}",
        count(leads, "lead"),
        count(subagents, "subagent")
    );
    let sessions = status.leads.iter().flat_map(|lead| {
        std::iter::once((lead.lead.clone(), lead.tokens)).chain(
            lead.subagents
                .iter()
                .map(|sub| (format!("{}/{}", lead.lead, sub.agent), sub.tokens)),
        )
    });
    let fullest = sessions
        .filter_map(|(name, tokens)| Some((tokens?, name)))
        .max_by_key(|(tokens, _)| *tokens);
    if let Some((tokens, name)) = fullest {
        line.push_str(&format!("; most context: {name} {}", kilo(tokens)));
    }
    if status.subagent_at.is_none() {
        line.push_str("; subagent messages off");
    }
    line
}

fn count(n: usize, what: &str) -> String {
    if n == 1 {
        format!("1 {what}")
    } else {
        format!("{n} {what}s")
    }
}
