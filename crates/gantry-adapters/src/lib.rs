//! Each external tool Gantry drives (adb, docker, systemd, git, gh, agy, codex, claude,
//! notify-send) has its type here, and the binary reaches it only through that. A trait stands in
//! front of one only where the code has more than one implementation or a unit test needs a fake,
//! such as [`git::Repo`] and [`git::FakeRepo`]; the tests that drive the binary put scripted
//! fakes of the tools on PATH.
//!
//! Every tool runs through [`process::run`]: in its own process group, with a timeout that kills
//! the group whole. The one exception is `codex app-server` ([`codex`]): a server that talks until
//! it is stopped, so it is spawned there, in its own process group too, and killed with the group
//! once it has answered or its time is up.
//!
//! The daemon's repeated reads of GitHub start no process: they go over HTTPS ([`https`]), and
//! through gh only when that gets no answer.
pub mod adb;
pub mod cgroup;
pub mod codex;
pub mod desktop;
pub mod docker;
pub mod emulator;
pub mod env;
pub mod gh;
pub mod git;
pub mod gpu;
pub mod guard;
pub mod https;
pub mod process;
pub mod procfs;
pub mod question;
pub mod reviewer;
pub mod setup;
pub mod stats;
pub mod supabase;
pub mod systemd;
pub mod upkeep;
pub mod usb;
