//! Gantry's pure domain: no I/O, no clock, no processes.
//!
//! Time, files and processes come in as arguments, so every rule here is a plain function
//! that table tests can drive.

pub mod admission;
pub mod agy;
pub mod ci;
pub mod claude;
pub mod cockpit;
pub mod codex;
pub mod docket;
pub mod doctor;
pub mod duration;
pub mod event;
pub mod exit;
pub mod finished;
pub mod fleet;
pub mod git_env;
pub mod github;
pub mod history;
pub mod hook;
pub mod init;
pub mod lab;
pub mod name;
pub mod process;
pub mod prune;
pub mod quota;
pub mod replay;
pub mod review;
pub mod screens;
pub mod setup;
pub mod stats;
pub mod status;
pub mod tier;
pub mod timestamp;
pub mod trial;
pub mod usage;
pub mod verdict;
pub mod wait;
