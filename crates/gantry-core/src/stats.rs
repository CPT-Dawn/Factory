//! factory-stats' collection, moved into Gantry: the rules that turn Claude session logs,
//! Codex and agy review records, ledger lines, git logs and gh listings into the rows of the
//! metrics store. Each reads text that comes in as an argument and writes nothing itself, so the
//! rows it makes are the bun tool's rows for the same text, with the usage by model and the noise
//! classes Gantry added (docs/stats.md).

mod answers;
pub mod classify;
pub mod defects;
pub mod digest;
pub mod git;
pub mod js;
pub mod ledger;
pub mod plans;
pub mod prices;
pub mod recall;
pub mod report;
pub mod review;
pub mod session;
pub mod share;
pub mod tickets;
