//! `factory lab`, which also answers to the name `devlab`: leases of this PC's local stack
//! slots (#14). As `devlab` it speaks devlab's own dialect: its commands, its text and its exit
//! codes, byte for byte with the golden transcripts (#13) ([`cli`]). `factory lab` itself takes
//! only `reserve` and `help` ([`native`]).
//!
//! The CLI reads the configs, finds the owner, runs stacks and commands; the daemon keeps the
//! lease store and decides who is granted what ([`service`]). Phones and emulators (#16) are the
//! daemon's too: it follows one `adb track-devices` stream and boots and watches emulators. What
//! devlab's watcher did (#18) is the daemon's keeper now: it frees an exited owner's leases and
//! stops idle emulators and stacks. Reservations (#17) build on these modules beside them.

/// Every command `devlab` takes ([`cli`] answers them).
pub const COMMANDS: [&str; 14] = [
    "acquire", "check", "each", "env", "exec", "gc", "help", "prep", "release", "reserve", "run",
    "stack", "status", "watch",
];

mod activity;
pub mod adb;
mod android;
mod check;
mod cli;
mod context;
mod each;
mod events;
pub(crate) mod host;
mod item;
mod lease;
mod native;
mod owner;
mod readiness;
mod reservations;
mod reserve;
mod run;
pub mod service;
mod stack;
mod status;
mod store;
mod wait;
pub mod wire;

pub use cli::main;
pub use context::{ci_slice, machine_config};
pub use native::{COMMANDS as NATIVE_COMMANDS, main as native};
pub use wait::wait as wait_lease;
