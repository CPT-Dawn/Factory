//! factory-stats' collection, moved into the factory: the rules that turn Claude session logs,
//! Codex and agy review records, ledger lines, git logs and gh listings into the rows of the
//! metrics store. Each reads text that comes in as an argument and writes nothing itself, so the
//! rows it makes are the bun tool's rows for the same text.

pub mod classify;
pub mod digest;
pub mod git;
pub mod js;
pub mod ledger;
pub mod recall;
pub mod report;
pub mod review;
pub mod session;
