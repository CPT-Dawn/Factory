//! Tests at the binary seam: argv in; stdout, stderr and exit code out.
//!
//! Every test builds a [`support::Sandbox`] and drives the built `factory` binary inside it.
//! Add a module per command here.

// cfg(test) for the same reason as support: its helpers unwrap.
#[cfg(test)]
mod adb_stream;
mod agy;
// cfg(test) for the same reason as support: its helpers unwrap.
#[cfg(test)]
mod cockpit;
// cfg(test) for the same reason as support: its helpers unwrap.
mod ci;
#[cfg(test)]
mod cockpit_lab;
// cfg(test) for the same reason as support: its helpers unwrap.
#[cfg(test)]
mod cockpit_contract;
// cfg(test) for the same reason as support: its helpers unwrap.
#[cfg(test)]
mod ci_fleet;
// cfg(test) for the same reason as support: its helpers unwrap.
#[cfg(test)]
mod claude;
// cfg(test) for the same reason as support: its helpers unwrap.
#[cfg(test)]
mod codex;
// cfg(test) for the same reason as support: its helpers unwrap.
#[cfg(test)]
// cfg(test) for the same reason as support: its helpers unwrap.
#[cfg(test)]
mod commit_msg;
mod devlab_golden;
mod docket;
// cfg(test) for the same reason as support: its helpers unwrap.
#[cfg(test)]
mod doctor;
mod durations;
mod harness;
mod help;
// cfg(test) for the same reason as support: its helpers unwrap.
#[cfg(test)]
mod history;
// cfg(test) for the same reason as support: its helpers unwrap.
#[cfg(test)]
mod hook_texts;
mod init;
mod install;
// cfg(test) for the same reason as support: its helpers unwrap.
#[cfg(test)]
mod lab;
// cfg(test) for the same reason as support: its helpers unwrap.
#[cfg(test)]
mod lab_adb_proxy;
// cfg(test) for the same reason as support: its helpers unwrap.
#[cfg(test)]
mod lab_guards;
// cfg(test) for the same reason as support: its helpers unwrap.
#[cfg(test)]
mod lab_events;
// cfg(test) for the same reason as support: its helpers unwrap.
#[cfg(test)]
mod lab_phones;
mod lab_ready;
// cfg(test) for the same reason as support: its helpers unwrap.
#[cfg(test)]
mod lab_snapshot;
// cfg(test) for the same reason as support: its helpers unwrap.
#[cfg(test)]
mod lab_reclaim;
// cfg(test) for the same reason as support: its helpers unwrap.
#[cfg(test)]
mod lab_reserved;
// cfg(test) for the same reason as support: its helpers unwrap.
#[cfg(test)]
mod lab_room;
// cfg(test) for the same reason as support: its helpers unwrap.
#[cfg(test)]
mod lab_usb;
// cfg(test) for the same reason as support: its helpers unwrap.
#[cfg(test)]
mod lab_share;
mod log;
// cfg(test) for the same reason as support: its helpers unwrap.
#[cfg(test)]
mod prune;
// cfg(test) for the same reason as support: its helpers unwrap.
#[cfg(test)]
mod recall;
mod reserve;
mod router;
mod wait_review;
// cfg(test) for the same reason as support: its helpers unwrap.
#[cfg(test)]
mod standards;
// cfg(test) for the same reason as support: its helpers unwrap.
#[cfg(test)]
mod standin;
// cfg(test) for the same reason as support: its helpers unwrap.
#[cfg(test)]
mod stats;
// cfg(test) for the same reason as support: its helpers unwrap.
#[cfg(test)]
mod stats_digest;
// cfg(test) for the same reason as support: its helpers unwrap.
#[cfg(test)]
mod stats_report;
// cfg(test) for the same reason as support: its helpers unwrap.
#[cfg(test)]
mod status;
// cfg(test) for the same reason as support: its helpers unwrap.
#[cfg(test)]
mod worktree;
// Marked cfg(test) so clippy treats these as test code and lets their helpers unwrap.
#[cfg(test)]
mod hook;
#[cfg(test)]
mod review;
#[cfg(test)]
mod review_eval;
#[cfg(test)]
mod support;
mod tiers;
