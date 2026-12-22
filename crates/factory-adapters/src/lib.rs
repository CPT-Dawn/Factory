//! Each external tool the factory drives (adb, docker, systemd, git, gh, agy, codex, claude,
//! notify-send) sits behind a trait here, and each trait has a fake beside it, such as
//! [`desktop::Desktop`] and [`desktop::FakeDesktop`].
//!
//! The binary reaches external tools only through these traits. Every tool runs through
//! [`process::run`]: in its own process group, with a timeout that kills the group whole. The one
//! exception is `codex app-server` ([`codex`]): a server that talks until it is stopped, so it
//! is spawned there, in its own process group too, and killed with the group once it has
//! answered or its time is up.
pub mod adb;
pub mod cgroup;
pub mod codex;
pub mod desktop;
pub mod docker;
pub mod emulator;
pub mod gh;
pub mod git;
pub mod gpu;
pub mod guard;
pub mod process;
pub mod procfs;
pub mod reviewer;
pub mod setup;
pub mod stats;
pub mod supabase;
pub mod systemd;
pub mod upkeep;
pub mod usb;
