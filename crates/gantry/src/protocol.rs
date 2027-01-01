//! The daemon protocol: newline-delimited JSON over the unix socket.
//!
//! A client writes one request per line, `{"id", "method", "params"}`, and reads one response
//! line per request, `{"id", "result"}` or `{"id", "error": {"code", "message"}}`, where
//! `code` is an exit code from [`gantry_core::exit`]. A request that waits (`lab.acquire`) may
//! send `{"id", "note"}` and `{"id", "queued"}` lines before its answer.

use gantry_core::agy::Group;
use gantry_core::event::Fields;
use gantry_core::exit::Exit;
use gantry_core::quota::Quota;
use gantry_core::timestamp::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncWrite, AsyncWriteExt};

/// What to do when the CLI and the daemon don't speak the same protocol.
pub const MISMATCH: &str = "the daemon may be older than this gantry: restart it";

/// Appends one event to the ledger: [`LogParams`] in, [`LogResult`] out.
pub const LOG: &str = "log";
/// Takes a slot on the first review backend with quota and room, waiting when the router says
/// to: [`AcquireParams`] in, [`AcquireResult`] out. The connection holds the slot until it
/// asks for another or closes.
pub const REVIEW_ACQUIRE: &str = "review.acquire";
/// Notes that a review is under way, from its first step: [`ReviewRef`] in, [`ReviewBegun`]
/// out. A wait on its label from then on waits for this run's `review` event, not an earlier
/// run's; the run's event names the moment, which tells it from another run's.
pub const REVIEW_BEGIN: &str = "review.begin";
/// Records what a review learned of a backend's quota: [`QuotaParams`] in, the same out.
pub const REVIEW_QUOTA: &str = "review.quota";
/// Answered once every check on a pull request's head has finished: [`WaitCiParams`] in,
/// [`WaitCiResult`] out; an error with exit 124 when the time runs out first.
pub const WAIT_CI: &str = "wait.ci";
/// Answered once the review of a label has ended: [`WaitReviewParams`] in, the `review` event
/// as it landed in the ledger out; an error with exit 124 when the time runs out first.
pub const WAIT_REVIEW: &str = "wait.review";
/// Answered once a lab lease is held no more (released, its owner exited, or expired):
/// [`WaitLeaseParams`] in, [`WaitLeaseResult`] out; an error with exit 4 for an id never
/// granted, and with exit 124 when the time runs out first.
pub const WAIT_LEASE: &str = "wait.lease";
/// Records the Claude plan's usage windows a status line saw: [`ClaudeWindowParams`] in,
/// nothing out.
pub const CLAUDE_WINDOW: &str = "claude.window";
/// Records that a turn ended on the plan's limit: [`ClaudeLimitParams`] in, [`ClaudeVerdict`]
/// out.
pub const CLAUDE_LIMIT: &str = "claude.limit";
/// Whether a session may dispatch now: [`ClaudeQuotaParams`] in, [`ClaudeVerdict`] out.
pub const CLAUDE_QUOTA: &str = "claude.quota";
/// Whether a review may dispatch on Codex now, asking `codex app-server` when its reading is
/// older than 5 minutes: [`CodexQuotaParams`] in, [`CodexVerdict`] out.
pub const CODEX_QUOTA: &str = "codex.quota";

/// The usage-window history, oldest first: [`HistoryParams`] in, [`HistoryRows`] out.
pub const QUOTA_HISTORY: &str = "quota.history";
/// agy's quota groups and their windows, from the keeper's reading of its usage query: no
/// params in, [`gantry_core::status::Agy`] out. It waits for a query that is under way.
pub const AGY_QUOTA: &str = "agy.quota";
/// Answered once a session may dispatch: [`WaitClaudeParams`] in, [`ClaudeVerdict`] out; an error
/// with exit 124 when the time runs out first.
pub const WAIT_CLAUDE: &str = "wait.claude";
/// What the daemon holds, as one record, read from its own state; it runs no command but, when
/// agy's reading is stale, the one usage query the quota keeper makes in the background:
/// [`StatusParams`] in, [`gantry_core::status::Status`] out.
pub const STATUS: &str = "status";
/// Everything the cockpit feed shows, in one answer: [`CockpitParams`] in,
/// [`gantry_core::cockpit::Snapshot`] out.
pub const COCKPIT: &str = "cockpit";

#[derive(Debug, Serialize, Deserialize)]
pub struct Request {
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Response {
    /// The request's id; none when the request couldn't be read.
    pub id: Option<u64>,
    #[serde(flatten)]
    pub outcome: Outcome,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Result(Value),
    Error(ErrorBody),
    /// Progress before the result, `{"id", "note"}`: a request that waits may send any number.
    Note(String),
    /// `{"id", "queued": n}`: a request that waits in a queue the daemon keeps across restarts
    /// (`lab.acquire`, `review.acquire`) holds place `n`, which it names to keep it when it
    /// asks again; a
    /// blocking wait (`wait.ci`, `wait.review`, `wait.lease`, `wait.claude`) is
    /// kept as wait `n`, which it names as `resume` to carry on with it.
    Queued(i64),
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: u8,
    pub message: String,
}

/// Writes the line that answers request `id`, or one that comes before its answer; false when
/// the CLI is gone.
pub async fn send<W: AsyncWrite + Unpin>(
    writer: &mut W,
    id: Option<u64>,
    outcome: Outcome,
) -> bool {
    let Ok(mut line) = serde_json::to_string(&Response { id, outcome }) else {
        return false;
    };
    line.push('\n');
    writer.write_all(line.as_bytes()).await.is_ok()
}

impl Outcome {
    /// A refusal with `exit`'s code and a one-line `message`.
    pub fn refused(exit: Exit, message: String) -> Outcome {
        Outcome::Error(ErrorBody {
            code: exit.code(),
            message,
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct LogParams {
    #[serde(rename = "type")]
    pub kind: String,
    pub fields: Fields,
    /// The fields that make the event a repeat: when the ledger holds an event of its type
    /// with the same values of these, none is appended. Empty appends always.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub once_by: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct LogResult {
    /// The ledger's path, lossily UTF-8 so any path can be answered.
    pub ledger: String,
    /// The line as it landed, or for an event logged once that was there already, that line.
    pub event: Fields,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct StatusParams {
    /// The configured review backends, in the order they are tried: the daemon holds quotas, the
    /// config says which backends there are.
    pub backends: Vec<BackendSlots>,
    /// The config's mark for holding Claude dispatches, in percent of either window.
    #[serde(default = "hold_at_default")]
    pub claude_hold_at: f64,
    /// The config's say on Codex: its hold mark, and how long its app-server may take.
    #[serde(default)]
    pub codex: CodexParams,
    /// The config's mark for holding a quota group of agy's, in percent of either window: a
    /// cooled agy pool whose group stands under it again is lifted.
    #[serde(default = "agy_hold_at_default")]
    pub agy_hold_at: f64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct HistoryParams {
    /// The oldest reading wanted, in milliseconds since the epoch; none asks for all.
    #[serde(default)]
    pub since: Option<i64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct HistoryRows {
    pub rows: Vec<gantry_core::history::HistoryRow>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CockpitParams {
    /// The config's mark for holding Claude dispatches, in percent of either window.
    #[serde(default = "hold_at_default")]
    pub claude_hold_at: f64,
    /// The config's say on Codex: its hold mark, and how long its app-server may take.
    #[serde(default)]
    pub codex: CodexParams,
    /// The config's mark for holding a quota group of agy's, in percent of either window.
    #[serde(default = "agy_hold_at_default")]
    pub agy_hold_at: f64,
    /// `[ci] vps_runners`: the name prefixes of the self-hosted runners on the VPS.
    #[serde(default)]
    pub vps_runners: Vec<String>,
}

fn hold_at_default() -> f64 {
    gantry_core::claude::HOLD_AT_PERCENT
}

fn agy_hold_at_default() -> f64 {
    gantry_core::quota::AGY_HOLD_AT_PERCENT
}

/// What the config says of Codex (`[codex]`): the daemon holds the quota, the config holds the
/// marks.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CodexParams {
    /// Whether Codex is used at all: off, its plan is never asked.
    #[serde(default = "codex_enabled_default")]
    pub enabled: bool,
    /// Hold reviews once this share of either window is spent, in percent.
    #[serde(default = "codex_hold_at_default")]
    pub hold_at: f64,
    /// How long `codex app-server` may take to answer, in seconds, before it is killed.
    #[serde(default = "codex_timeout_default")]
    pub timeout_secs: u64,
}

impl Default for CodexParams {
    fn default() -> Self {
        CodexParams {
            enabled: codex_enabled_default(),
            hold_at: codex_hold_at_default(),
            timeout_secs: codex_timeout_default(),
        }
    }
}

fn codex_enabled_default() -> bool {
    true
}

fn codex_hold_at_default() -> f64 {
    gantry_core::codex::HOLD_AT_PERCENT
}

fn codex_timeout_default() -> u64 {
    gantry_adapters::codex::TIMEOUT.as_secs()
}

/// The windows a status line reported; one it left out keeps its last reading.
#[derive(Debug, Serialize, Deserialize)]
pub struct ClaudeWindowParams {
    #[serde(default)]
    pub five_hour: Option<WindowReading>,
    #[serde(default)]
    pub seven_day: Option<WindowReading>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct WindowReading {
    pub used_percent: f64,
    /// When the window resets, in milliseconds since the epoch.
    pub resets: i64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ClaudeLimitParams {
    /// The reset the limit's message names, in milliseconds since the epoch; none when it names
    /// none.
    pub reset: Option<i64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CodexQuotaParams {
    #[serde(default)]
    pub codex: CodexParams,
}

/// Whether a review may dispatch on Codex: `unknown`, `go` or `hold`, with the windows, the plan
/// and what holds.
#[derive(Debug, Serialize, Deserialize)]
pub struct CodexVerdict {
    #[serde(flatten)]
    pub codex: gantry_core::status::Codex,
    pub hold_at: f64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ClaudeQuotaParams {
    /// Hold once this share of either window is spent, in percent.
    pub hold_at: f64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct WaitClaudeParams {
    pub hold_at: f64,
    /// The herdr pane the wait comes from, which `gantry status` names as its waiter.
    pub waiter: Option<String>,
    pub timeout_secs: u64,
    /// The wait an earlier daemon held for this CLI, by the id its `queued` line gave: the
    /// wait carries on with what is left of its time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<i64>,
}

/// Whether a session may dispatch: `unknown`, `go` or `hold`, with the windows and what holds.
#[derive(Debug, Serialize, Deserialize)]
pub struct ClaudeVerdict {
    #[serde(flatten)]
    pub claude: gantry_core::status::Claude,
    pub hold_at: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AcquireParams {
    /// The configured backends, in the order they are tried.
    pub backends: Vec<BackendSlots>,
    /// The review asking, which its place in the queue names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<ReviewRef>,
    /// The review's tier, which `gantry status` names while it holds a slot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
    /// The config's say on Codex, which holds the backends that run on it.
    #[serde(default)]
    pub codex: CodexParams,
    /// The config's mark for holding a quota group of agy's: a cooled agy pool whose group
    /// stands under it again is lifted.
    #[serde(default = "agy_hold_at_default")]
    pub agy_hold_at: f64,
    /// The config's mark for holding Claude: a cooled Claude pool whose windows stand under it
    /// again is lifted.
    #[serde(default = "hold_at_default")]
    pub claude_hold_at: f64,
    /// The length of the review's bundle, in bytes: what the review will spend of Codex's
    /// windows counts toward its hold (#202). None from a CLI that does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_bytes: Option<u64>,
    /// The place an earlier daemon kept for this review, by the id its `queued` line gave: the
    /// review waits on there, from when it first asked (#209). None asks afresh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<i64>,
    /// When the review began the wait it goes on with, in milliseconds since the epoch: the
    /// [`AcquireResult::since`] of a Claude backend that then could not review. None begins one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
}

/// When the daemon noted a review's start, in milliseconds since the epoch.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct ReviewBegun {
    pub began_ms: i64,
}

/// A review by the repo it runs in and its label.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ReviewRef {
    pub repo: String,
    pub label: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackendSlots {
    pub name: String,
    /// The CLI it runs on (`agy`, `codex`, `claude`); a backend of the CLI Codex is held by
    /// the Codex plan's windows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli: Option<String>,
    /// The agy quota an agy backend draws on; none on another CLI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<Group>,
    /// The share of agy's 5-hour window this review may not spend: under it, the backend is out
    /// for the review. None when the review may spend it all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reserve: Option<f64>,
    pub concurrency: u32,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct AcquireResult {
    /// The backend whose slot this connection now holds.
    pub backend: String,
    /// When the review began to wait for it, in milliseconds since the epoch. None from a daemon
    /// that does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct QuotaParams {
    pub backend: String,
    #[serde(flatten)]
    pub quota: QuotaParam,
}

/// What a review learned of a backend's quota: `{"quota": "available"}`,
/// `{"quota": "cooling", "until": <milliseconds since the epoch>}`, or
/// `{"quota": "unknown", "reason": <why>}` when it could not be read.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "quota", rename_all = "lowercase")]
pub enum QuotaParam {
    Available,
    Cooling {
        until: i64,
        /// Whether the harness's own usage readings show the limit hit: a later reading with
        /// room then lifts the cooldown (#279). agy's run-time quota errors are limits its
        /// usage does not show.
        #[serde(default)]
        shown_in_usage: bool,
    },
    Unknown {
        reason: String,
    },
}

impl From<&QuotaParam> for Quota {
    fn from(quota: &QuotaParam) -> Quota {
        match *quota {
            QuotaParam::Available => Quota::Available,
            QuotaParam::Cooling { until, .. } => Quota::CoolingDown {
                until: Timestamp::from_unix_millis(until),
            },
            QuotaParam::Unknown { .. } => Quota::Unknown,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct WaitReviewParams {
    pub label: String,
    /// The repo the caller works in; none when its working directory is no repo, which waits
    /// for the label in any.
    pub repo: Option<String>,
    /// The herdr pane the wait comes from, which `gantry status` names as its waiter.
    pub waiter: Option<String>,
    pub timeout_secs: u64,
    /// The wait an earlier daemon held for this CLI, by the id its `queued` line gave: the
    /// wait carries on with what is left of its time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<i64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct WaitLeaseParams {
    pub lease: i64,
    /// The herdr pane the wait comes from, which `gantry status` names as its waiter.
    pub waiter: Option<String>,
    pub timeout_secs: u64,
    /// The wait an earlier daemon held for this CLI, by the id its `queued` line gave: the
    /// wait carries on with what is left of its time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<i64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct WaitLeaseResult {
    pub lease: i64,
    /// Always false: the wait is answered once the lease is held no more.
    pub held: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct WaitCiParams {
    /// The pull request as the caller named it: a number, a URL or a branch.
    pub pr: String,
    /// The caller's working directory, where `gh` finds the repo a number belongs to.
    pub cwd: String,
    /// The herdr pane the wait comes from, which `gantry status` names as its waiter.
    pub waiter: Option<String>,
    pub timeout_secs: u64,
    /// How often to poll GitHub when it can't listen for events; the first wait on a pull
    /// request sets it for all.
    pub poll_secs: u64,
    /// The wait an earlier daemon held for this CLI, by the id its `queued` line gave: the
    /// wait carries on with what is left of its time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<i64>,
}

/// A pull request whose checks all finished.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WaitCiResult {
    /// `<owner>/<repo>#<number>`.
    pub pr: String,
    pub url: String,
    /// The head commit the checks ran on.
    pub head: String,
    pub passed: usize,
    pub skipped: usize,
    /// The failed checks' names.
    pub failed: Vec<String>,
    /// The cancelled checks' names: the newest run of each, so none a newer run replaced.
    #[serde(default)]
    pub cancelled: Vec<String>,
    /// The file holding each failed and cancelled check's URL and log tail; none when every
    /// check passed or was skipped.
    pub file: Option<String>,
    /// 0 when every check passed or was skipped, 10 when one failed or was cancelled.
    pub exit: u8,
}
