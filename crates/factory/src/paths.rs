//! Where the factory keeps its files.
//!
//! State resolves as factory-stats resolves it (`$FACTORY_STATE`, else
//! `${XDG_STATE_HOME:-$HOME/.local/state}/factory`), so both read and write one ledger. The
//! daemon's socket, locks and pid live in `$XDG_RUNTIME_DIR/factory`, and the config in
//! `${XDG_CONFIG_HOME:-$HOME/.config}/factory`. `factory install` puts the binary in
//! `~/.local/bin` and links the units into systemd's user unit dir.

use std::env;
use std::ffi::OsString;
use std::fs::DirBuilder;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use factory_adapters::https::Api;
use factory_core::ci::Watched;

use crate::output::Failure;

/// Where herdr makes its worktrees, under the home directory.
pub const WORKTREES: &str = ".herdr/worktrees";

/// The daemon's socket, the one systemd's socket unit may hold.
const SOCKET: &str = "factory.sock";
/// The socket only a running daemon binds: no longer a name than [`SOCKET`]'s, so a runtime dir
/// whose socket path fits the kernel's limit fits both.
const LIVE_SOCKET: &str = "live.sock";
const _: () = assert!(LIVE_SOCKET.len() <= SOCKET.len());

#[derive(Clone, Debug)]
pub struct Paths {
    pub state: PathBuf,
    pub runtime: PathBuf,
    pub config: PathBuf,
    /// Claude Code's config dir, where it logs its sessions: `$CLAUDE_CONFIG_DIR`, else
    /// `$HOME/.claude`.
    pub claude: PathBuf,
    /// Where `factory install` puts the binary: `$HOME/.local/bin`, where the service unit
    /// runs it from.
    pub bin: PathBuf,
    /// systemd's user unit dir: `${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user`.
    pub units: PathBuf,
    /// Where herdr makes its worktrees, one folder per repo: `$HOME/.herdr/worktrees`.
    pub worktrees: PathBuf,
    /// The folder of the owner's checkouts, `$HOME/Kode`, whose `CPT-Dawn` repos' CI the daemon
    /// watches.
    pub kode: PathBuf,
}

/// The last part of `path`; empty when it has none.
pub fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// `path` with a leading `~` as the home directory, as a shell reads it: what a command line or
/// the config names.
pub fn expand_home(path: &str) -> PathBuf {
    let home = env::var_os("HOME").map(PathBuf::from);
    factory_core::hook::expand_tilde(path, home.as_deref())
}

/// An environment variable; an empty one counts as unset, as in factory-stats.
fn var(key: &str) -> Option<OsString> {
    env::var_os(key).filter(|value| !value.is_empty())
}

fn home() -> OsString {
    var("HOME").unwrap_or_else(|| OsString::from("/"))
}

/// The XDG base dir `key` names, else `fallback` under the home directory.
pub fn xdg(key: &str, fallback: &str) -> PathBuf {
    var(key).map_or_else(|| Path::new(&home()).join(fallback), PathBuf::from)
}

/// The config dir, `${XDG_CONFIG_HOME:-$HOME/.config}/factory`: all a hook needs of the paths, since
/// it never talks to the daemon.
pub fn config_dir() -> PathBuf {
    xdg("XDG_CONFIG_HOME", ".config").join("factory")
}

/// The data dir, `${XDG_DATA_HOME:-$HOME/.local/share}/factory`: what outlives a reinstall and is
/// no config, so no repo holds it.
pub fn data_dir() -> PathBuf {
    xdg("XDG_DATA_HOME", ".local/share").join("factory")
}

/// The wiki of the repo named `repo`, where the chief of staff keeps its notes.
pub fn wiki_dir(repo: &str) -> PathBuf {
    data_dir().join("wiki").join(repo)
}

/// The owner's private addresses, one a line: the list the hook's commit and push guard reads.
pub fn private_addresses() -> PathBuf {
    data_dir().join("private-addresses")
}

/// The process table the hook's kill guard reads: /proc. Only the test build (the `fake-proc`
/// feature), run from cargo's target dir, reads `$FACTORY_PROC_DIR` instead when it is set, so
/// nothing in an installed hook's environment can hide a CI job's process from the guard.
pub fn proc_dir() -> PathBuf {
    test_path("FACTORY_PROC_DIR").unwrap_or_else(|| PathBuf::from("/proc"))
}

/// The process table the daemon looks for stray adb servers in (#214): /proc. The test build
/// reads only `$FACTORY_PROC_DIR`, and none when it is unset, so a test's daemon never stops a
/// real adb server of the machine it runs on.
pub fn adb_server_procs() -> Option<PathBuf> {
    if cfg!(feature = "fake-proc") {
        test_path("FACTORY_PROC_DIR")
    } else {
        Some(PathBuf::from("/proc"))
    }
}

/// The host's memory figures room is read from: /proc/meminfo. As with [`proc_dir`], only the
/// test build reads `$FACTORY_MEMINFO` instead, so nothing in the environment of an installed
/// factory can make room look bigger than it is.
pub fn meminfo() -> PathBuf {
    test_path("FACTORY_MEMINFO").unwrap_or_else(|| PathBuf::from("/proc/meminfo"))
}

/// How often the daemon looks for stray adb servers after its first look (#214): every minute,
/// but in the test build as often as `$FACTORY_ADB_LOOK_MS` says, so a test sees several looks.
pub fn adb_look_every() -> Duration {
    test_wait("FACTORY_ADB_LOOK_MS", Duration::from_secs(60))
}

/// How long the daemon may take to answer a request that doesn't wait on an event: 10 seconds,
/// but in the test build as long as `$FACTORY_ANSWER_MS` says, so a test need not outwait it.
pub fn answer_timeout() -> Duration {
    test_wait("FACTORY_ANSWER_MS", Duration::from_secs(10))
}

/// How long a stopping daemon gives the connections it holds to finish their requests: 10
/// seconds, but in the test build as long as `$FACTORY_DRAIN_MS` says.
pub fn drain_timeout() -> Duration {
    test_wait("FACTORY_DRAIN_MS", Duration::from_secs(10))
}

/// How long a look waits for Codex's answer before it goes on with what it has: 8 seconds, but
/// in the test build as long as `$FACTORY_CODEX_PATIENCE_MS` says. It stays under the client's
/// own [`answer_timeout`], so a slow Codex never reads as a daemon that is down.
pub fn codex_patience() -> Duration {
    test_wait("FACTORY_CODEX_PATIENCE_MS", Duration::from_secs(8))
}

/// The pause between two looks at whether an emulator's unit has ended: a second, but in the
/// test build as long as `$FACTORY_UNIT_LOOK_MS` says.
pub fn unit_look_every() -> Duration {
    test_wait("FACTORY_UNIT_LOOK_MS", Duration::from_secs(1))
}

/// How long a leased device may be off adb and still count as its lease's: 10 seconds, since a
/// loose cable drops a phone for under 5, but in the test build as long as `$FACTORY_DROP_MS` says.
pub fn drop_grace() -> Duration {
    test_wait("FACTORY_DROP_MS", Duration::from_secs(10))
}

/// How long a look at a phone runs before the phone counts as hanging: 2 seconds, about ten times
/// what one takes, but in the test build as long as `$FACTORY_HANG_MS` says.
pub fn hang_after() -> Duration {
    test_wait("FACTORY_HANG_MS", Duration::from_secs(2))
}

/// How long a request for one phone has the one whose turn it is looked at alone: 400 ms, twice
/// what a look takes, but in the test build as long as `$FACTORY_HEAD_START_MS` says.
pub fn head_start() -> Duration {
    test_wait("FACTORY_HEAD_START_MS", Duration::from_millis(400))
}

/// How long the one look of a request that does not wait gives its phones' probes: 1200 ms, the
/// [`head_start`] of the phone whose turn it is and a few times what a probe takes for the others,
/// but in the test build as long as `$FACTORY_FIRST_PROBES_MS` says.
pub fn first_probes() -> Duration {
    test_wait("FACTORY_FIRST_PROBES_MS", Duration::from_millis(1200))
}

/// How often the daemon looks at something that tells it of no change, such as whether a day has
/// passed, an emulator has booted or a pull request's checks have finished: as often as `usual`,
/// but in the test build every `$FACTORY_LOOK_MS` when that is sooner. A test sets it only where
/// the look itself is what it waits for: set everywhere, it would hide a change that wakes nobody.
pub fn look_every(usual: Duration) -> Duration {
    test_wait("FACTORY_LOOK_MS", usual).min(usual)
}

/// The least a phone's offline is held back, however short [`drop_grace`] is: a phone being
/// unplugged goes offline first, and its unplug within this is said alone. 3 seconds, but in the
/// test build as long as `$FACTORY_FOLD_MS` says.
pub fn offline_fold() -> Duration {
    test_wait("FACTORY_FOLD_MS", Duration::from_secs(3))
}

/// How much older than it is a probe of a phone is taken to be: no older, but in the test build
/// by `$FACTORY_PROBE_AGED_MS`, so a test need not wait out the 10 seconds one is believed.
pub fn probe_aged() -> Duration {
    test_wait("FACTORY_PROBE_AGED_MS", Duration::ZERO)
}

/// How often a waiting acquire looks again without a change to the board: a port that freed tells
/// no one. An owner that exits does: the keeper watches each one. 3 seconds, but in the test build
/// as long as `$FACTORY_RECHECK_MS` says, so a test can tell a request that was woken.
pub fn recheck() -> Duration {
    test_wait("FACTORY_RECHECK_MS", Duration::from_secs(3))
}

/// How long the daemon waits for another writer to let go of its database: 5 seconds, but in the
/// test build as long as `$FACTORY_BUSY_MS` says.
pub fn busy_timeout() -> Duration {
    test_wait("FACTORY_BUSY_MS", Duration::from_secs(5))
}

/// The milliseconds the tests give in `var` in place of `usual`, read as [`test_path`] reads one.
fn test_wait(var: &str, usual: Duration) -> Duration {
    test_path(var)
        .and_then(|ms| ms.to_str()?.parse().ok())
        .map_or(usual, Duration::from_millis)
}

/// Whether the daemon runs its stats passes (#231): always, but in the test build whose
/// `$FACTORY_STATS_PASSES` is `off`, as the test sandbox sets it unless a test asks for them: a
/// pass reads GitHub when the daemon starts, which races any test that counts gh calls.
pub fn stats_passes() -> bool {
    test_path("FACTORY_STATS_PASSES").is_none_or(|value| value != Path::new("off"))
}

/// Whether the daemon searches GitHub for the Docket (#265): always, but in the test build whose
/// `$FACTORY_DOCKET_SEARCHES` is `off`, as the test sandbox sets it unless a test asks for them,
/// for the reason [`stats_passes`] gives.
pub fn docket_searches() -> bool {
    test_path("FACTORY_DOCKET_SEARCHES").is_none_or(|value| value != Path::new("off"))
}

/// Where the daemon reads GitHub over HTTPS: api.github.com; in the test build the port of
/// 127.0.0.1 that `$FACTORY_GITHUB_PORT` gives, or nowhere, so that gh reads, when it is `off`, as
/// the test sandbox sets it. It takes no host, so no environment can send the token to another.
pub fn github_api() -> Option<Api> {
    match test_path("FACTORY_GITHUB_PORT") {
        None => Some(Api::GitHub),
        Some(port) => port.to_str()?.parse().ok().map(Api::Loopback),
    }
}

/// How long gh reads GitHub after a read over HTTPS got no answer: a minute, but in the test build
/// as long as `$FACTORY_HTTPS_AGAIN_MS` says.
pub fn https_again() -> Duration {
    test_wait("FACTORY_HTTPS_AGAIN_MS", Duration::from_secs(60))
}

/// Whether the daemon runs the doctor each day (#333): always, but in the test build whose
/// `$FACTORY_DOCTOR_RUNS` is `off`, as the test sandbox sets it unless a test asks for them: a
/// daemon that starts after 09:00 would log its event into any test that counts the ledger's.
pub fn doctor_runs() -> bool {
    test_path("FACTORY_DOCTOR_RUNS").is_none_or(|value| value != Path::new("off"))
}

/// How full the disk is, in percent, for `factory doctor`: none, so it asks the disk; the test
/// build is told by `$FACTORY_DISK_PERCENT`, as a test can't fill the disk it runs on.
pub fn disk_percent() -> Option<f64> {
    test_path("FACTORY_DISK_PERCENT")?.to_str()?.parse().ok()
}

/// The CPU load `factory status` shows: /proc/loadavg; the test build reads `$FACTORY_LOADAVG`
/// instead, as with [`meminfo`].
pub fn loadavg() -> PathBuf {
    test_path("FACTORY_LOADAVG").unwrap_or_else(|| PathBuf::from("/proc/loadavg"))
}

/// The FIFO `factory init` waits at once its checks have passed, just before it writes, so a
/// test can swap a folder in that moment. Only the test build reads `$FACTORY_INIT_HOLD`, as
/// with [`proc_dir`]; every other build never waits.
pub fn init_hold() -> Option<PathBuf> {
    test_path("FACTORY_INIT_HOLD")
}

/// The FIFO the prune waits at just before it unlinks each file, and before and after it judges a
/// worktree for the second time, so a test can write there in the moment an agent's write would
/// race it. Only the test build reads `$FACTORY_PRUNE_HOLD`, as
/// with [`proc_dir`]; every other build never waits.
pub fn prune_hold() -> Option<PathBuf> {
    test_path("FACTORY_PRUNE_HOLD")
}

/// A path the tests give in `var` in place of the machine's own, read only by the test build
/// started by its own path where cargo built it: a copy installed anywhere else, a symlink to it,
/// or a build without the feature, reads the machine's. A bare name found on PATH counts as
/// started by its path when PATH finds the binary in its own cargo target dir: execve gets that
/// very path, so the build honours the variable, as it does when the tests start it.
#[cfg(feature = "fake-proc")]
fn test_path(var: &str) -> Option<PathBuf> {
    // current_exe resolves symlinks, the path execve was given does not: when the two differ, a
    // link (to the binary or to a dir above it) started it.
    let exe = env::current_exe().ok()?;
    if started_by()? != exe {
        return None;
    }
    // Cargo keeps the build's OUT_DIR under build/ beside the binary it built.
    let in_place = std::path::Path::new(env!("OUT_DIR")).starts_with(exe.parent()?.join("build"));
    if !in_place {
        return None;
    }
    env::var_os(var)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// The path execve was given to start the binary, made absolute: the kernel's `AT_EXECFN`, which
/// unlike `argv[0]` the caller can't set apart from the file it runs.
#[cfg(feature = "fake-proc")]
fn started_by() -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let execfn = Path::new(std::ffi::OsStr::from_bytes(
        rustix::param::linux_execfn().to_bytes(),
    ));
    if execfn.is_absolute() {
        Some(execfn.to_path_buf())
    } else {
        Some(env::current_dir().ok()?.join(execfn))
    }
}

/// None: a build without the `fake-proc` feature reads only the machine's own.
#[cfg(not(feature = "fake-proc"))]
fn test_path(_var: &str) -> Option<PathBuf> {
    None
}

/// The runtime dir, `$XDG_RUNTIME_DIR/factory`, when the variable is set.
pub fn runtime_dir() -> Option<PathBuf> {
    let dir = env::var_os("XDG_RUNTIME_DIR").filter(|value| !value.is_empty())?;
    Some(Path::new(&dir).join("factory"))
}

impl Paths {
    pub fn from_env() -> Result<Paths, Failure> {
        let state = var("FACTORY_STATE").map_or_else(
            || xdg("XDG_STATE_HOME", ".local/state").join("factory"),
            PathBuf::from,
        );
        let config = config_dir();
        let claude = var("CLAUDE_CONFIG_DIR")
            .map_or_else(|| Path::new(&home()).join(".claude"), PathBuf::from);
        let runtime = runtime_dir().ok_or_else(|| {
            Failure::precondition("XDG_RUNTIME_DIR is not set; run factory inside a user session")
        })?;
        Ok(Paths {
            state,
            runtime,
            config,
            claude,
            bin: Path::new(&home()).join(".local/bin"),
            units: xdg("XDG_CONFIG_HOME", ".config").join("systemd/user"),
            worktrees: Path::new(&home()).join(WORKTREES),
            kode: Path::new(&home()).join("Kode"),
        })
    }

    /// The event ledger factory-stats reads.
    pub fn ledger(&self) -> PathBuf {
        self.state.join("events.jsonl")
    }

    /// The metrics store factory-stats made, which a stats pass writes.
    pub fn metrics(&self) -> PathBuf {
        self.state.join("metrics.db")
    }

    /// Where review.sh and `factory review` keep each review's files, one dir per repo.
    pub fn reviews(&self) -> PathBuf {
        self.state.join("reviews")
    }

    /// The lab's lease store, which the daemon alone writes.
    pub fn lab_db(&self) -> PathBuf {
        self.state.join("lab.db")
    }

    /// The daemon's database: reviewer quotas, and later leases and waits.
    pub fn database(&self) -> PathBuf {
        self.state.join("factory.db")
    }

    /// The last `factory doctor` report, the daemon's daily one included.
    pub fn doctor_report(&self) -> PathBuf {
        self.state.join("doctor.md")
    }

    /// The same run as `factory doctor --json` printed it, which `factory status` reads.
    pub fn doctor_json(&self) -> PathBuf {
        self.state.join("doctor.json")
    }

    /// `factory quota agy`'s listing of every quota group, when it is too long for the line.
    pub fn agy_quota(&self) -> PathBuf {
        self.state.join("agy-quota.txt")
    }

    /// The failed checks of a pull request's or branch's head, with their URLs and log tails:
    /// one file per head, so a late read of an old head never overwrites a newer one's. A
    /// branch's `/` is a `-` there, as a number never is.
    pub fn ci_failures(&self, pr: &Watched, head: &str) -> PathBuf {
        let name = match pr {
            Watched::Pull(pr) => pr.number.to_string(),
            Watched::Branch(branch) => branch.name.replace('/', "-"),
        };
        self.state
            .join("ci")
            .join(pr.host())
            .join(pr.owner())
            .join(pr.repo())
            .join(format!("{name}-{}.md", head.get(..12).unwrap_or(head)))
    }

    /// Where Claude Code keeps one directory of session logs per working directory.
    pub fn claude_projects(&self) -> PathBuf {
        self.claude.join("projects")
    }

    pub fn config_file(&self) -> PathBuf {
        self.config.join("config.toml")
    }

    pub fn socket(&self) -> PathBuf {
        self.runtime.join(SOCKET)
    }

    /// The socket the running daemon binds itself, beside the one systemd may hold: a call here
    /// reaches a daemon that runs, or nothing, and never makes systemd start one.
    pub fn live_socket(&self) -> PathBuf {
        self.runtime.join(LIVE_SOCKET)
    }

    /// Held by the running daemon for its whole life, so only one runs.
    pub fn daemon_lock(&self) -> PathBuf {
        self.runtime.join("daemon.lock")
    }

    pub fn daemon_pid(&self) -> PathBuf {
        self.runtime.join("daemon.pid")
    }

    /// The stderr of a daemon the CLI started.
    pub fn daemon_log(&self) -> PathBuf {
        self.runtime.join("daemon.log")
    }

    /// Held by a CLI while it starts the daemon, so only one starts it.
    pub fn start_lock(&self) -> PathBuf {
        self.runtime.join("start.lock")
    }

    /// Creates the runtime dir, readable by the user alone.
    pub fn create_runtime(&self) -> Result<(), Failure> {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.runtime)
            .map_err(|e| {
                Failure::precondition(format!(
                    "cannot create the runtime dir {}: {e}; check XDG_RUNTIME_DIR",
                    self.runtime.display()
                ))
            })
    }
}
