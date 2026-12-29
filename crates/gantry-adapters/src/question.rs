//! One question to a small model, on the Claude plan: text in, text out, with no tools, none of the
//! user's settings and no session log.

use std::fs::File;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use gantry_core::claude;
use serde_json::Value;

use crate::process;
use crate::reviewer::{ReviewerError, exit_of, leave_herdr};

/// The model asked, by the alias that follows its family's newest.
pub const MODEL: &str = "haiku";
/// How long one answer may take.
const TIMEOUT: Duration = Duration::from_secs(180);

/// What the model answers to the file `question`, told `system` first. It runs in the file's folder.
pub fn ask(system: &str, question: &Path) -> Result<String, ReviewerError> {
    let stdin = File::open(question).map_err(ReviewerError::Files)?;
    let mut cmd = Command::new("claude");
    leave_herdr(&mut cmd);
    cmd.args(["-p", "--model", MODEL, "--effort", "medium"])
        .args(["--output-format", "json", "--setting-sources", ""])
        .args(["--strict-mcp-config", "--no-session-persistence"])
        .args(["--tools", "", "--system-prompt", system])
        .env_remove("CLAUDE_CODE_PLUGIN_DIRS")
        .current_dir(question.parent().unwrap_or(Path::new("/")))
        .stdin(Stdio::from(stdin))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = process::run(cmd, TIMEOUT);
    let (said, log) = output.as_ref().map_or_else(
        |_| Default::default(),
        |out| {
            (
                String::from_utf8_lossy(&out.stdout).into_owned(),
                String::from_utf8_lossy(&out.stderr).into_owned(),
            )
        },
    );
    let result: Value = serde_json::from_str(&said).unwrap_or_default();
    let reply = result["result"].as_str().unwrap_or_default();
    match exit_of(output)? {
        None => Ok(reply.to_owned()),
        Some(code) => Err(claude::failure_limit(&format!("{reply}\n{log}"))
            .map_or(ReviewerError::Exited(code), ReviewerError::OutOfQuota)),
    }
}
