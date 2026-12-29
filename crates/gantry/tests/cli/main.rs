//! Tests at the binary seam: argv in; stdout, stderr and exit code out.
//!
//! Every test builds a [`support::Sandbox`] and drives the built `gantry` binary inside it.
//! Add a module per command here.

// `#[cfg(test)]` marks a module as test code for clippy, so that its helpers may unwrap.
#[cfg(test)]
mod adb_stream;
mod agy;
mod ci;
#[cfg(test)]
mod ci_fleet;
#[cfg(test)]
mod claude;
#[cfg(test)]
mod cockpit;
#[cfg(test)]
mod cockpit_contract;
#[cfg(test)]
mod cockpit_lab;
#[cfg(test)]
mod codex;
#[cfg(test)]
mod commit_msg;
#[cfg(test)]
mod defects;
mod devlab_golden;
mod docket;
#[cfg(test)]
mod doctor;
mod durations;
#[cfg(test)]
mod github_https;
mod harness;
mod help;
#[cfg(test)]
mod history;
#[cfg(test)]
mod hook;
#[cfg(test)]
mod hook_texts;
mod init;
mod install;
#[cfg(test)]
mod lab;
#[cfg(test)]
mod lab_adb_proxy;
#[cfg(test)]
mod lab_api;
#[cfg(test)]
mod lab_avd;
#[cfg(test)]
mod lab_boots;
#[cfg(test)]
mod lab_each;
#[cfg(test)]
mod lab_events;
#[cfg(test)]
mod lab_guards;
mod lab_held;
#[cfg(test)]
mod lab_jobs;
#[cfg(test)]
mod lab_named;
#[cfg(test)]
mod lab_own;
#[cfg(test)]
mod lab_phones;
mod lab_ready;
#[cfg(test)]
mod lab_reclaim;
#[cfg(test)]
mod lab_reserved;
#[cfg(test)]
mod lab_room;
#[cfg(test)]
mod lab_share;
#[cfg(test)]
mod lab_snapshot;
#[cfg(test)]
mod lab_speed;
#[cfg(test)]
mod lab_usb;
mod log;
#[cfg(test)]
mod private_address;
#[cfg(test)]
mod prune;
#[cfg(test)]
mod prune_worktrees;
#[cfg(test)]
mod recall;
#[cfg(test)]
mod rename;
#[cfg(test)]
mod replay;
#[cfg(test)]
mod reserve;
#[cfg(test)]
mod review;
#[cfg(test)]
mod review_eval;
#[cfg(test)]
mod review_screens;
#[cfg(test)]
mod review_trial;
mod router;
#[cfg(test)]
mod standards;
#[cfg(test)]
mod standin;
#[cfg(test)]
mod stats;
#[cfg(test)]
mod stats_digest;
#[cfg(test)]
mod stats_report;
#[cfg(test)]
mod status;
#[cfg(test)]
mod support;
#[cfg(test)]
mod tickets;
mod tiers;
#[cfg(test)]
mod trial;
#[cfg(test)]
mod trial_report;
mod wait_review;
#[cfg(test)]
mod worktree;
