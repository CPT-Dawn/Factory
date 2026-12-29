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
pub const COMMANDS: [&str; 15] = [
    "acquire", "check", "each", "env", "exec", "gc", "help", "job", "prep", "release", "reserve",
    "run", "stack", "status", "watch",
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
mod job;
mod jobs;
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

/// What `f` makes of each of `items`, in their order, all at once: each on a thread of its own, and
/// a lone one on this thread. For calls to devices, which wait on the device and not on this PC.
fn at_once<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    if let [item] = items {
        return vec![f(item)];
    }
    std::thread::scope(|scope| {
        let f = &f;
        let running: Vec<_> = items
            .iter()
            .map(|item| scope.spawn(move || f(item)))
            .collect();
        running
            .into_iter()
            .map(|run| {
                run.join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect()
    })
}

pub use cli::main;
pub use context::{ci_slice, machine_config};
pub use native::{COMMANDS as NATIVE_COMMANDS, main as native};
pub use store::leased_worktrees;
pub use wait::wait as wait_lease;
