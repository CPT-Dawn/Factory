//! What `gantry doctor` reads: files, git and the daemon's stores, none of it changed.

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::io;
use std::num::NonZeroUsize;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, UNIX_EPOCH};

use gantry_adapters::emulator::{self, SystemdEmulators};
use gantry_adapters::git::{GitRepo, Repo as _};
use gantry_adapters::process;
use gantry_adapters::stats::GitHistory;
use gantry_adapters::upkeep::GitUpkeep;
use gantry_core::doctor::{
    self, Avd, Avds, Branch, Callers, Daemon, Diagnosis, Doc, Done, Facts, Files, OldCalls,
    PrivateList, Read, Replies, Repo, Skill, Used, Worktree, quoted_paths,
};
use gantry_core::hook;
use gantry_core::lab::emulator::{free_indexes, index_of, unit_name};
use gantry_core::name::{COMMAND, OLD_COMMAND, is_command};
use gantry_core::tier::Tier;
use gantry_core::timestamp::Timestamp;
use serde_json::Value;

use crate::cli;
use crate::config::{self, Cli};
use crate::lab;
use crate::lock;
use crate::output::Failure;
use crate::paths::{self, Paths, file_name};
use crate::prune::worktree_files;
use crate::stats::{self, Metrics, Pulls};
use crate::store::Store;

const DAY_MS: i64 = 24 * 3_600_000;

/// The watched repos, each with its folder.
type Checkouts = Vec<(String, PathBuf)>;

/// Runs every check on the machine as it is at `now`. What takes longest is read side by side:
/// the state folder's walk, the day's session logs and the repos' git.
pub fn diagnose(paths: &Paths, now: i64) -> Diagnosis {
    let since = now - DAY_MS;
    let metrics = Metrics::read_only(&paths.metrics())
        .map_err(|e| format!("the metrics store {}: {e}", paths.metrics().display()));
    let store = Store::read_only(&paths.database())
        .map_err(|e| format!("the database {}: {e}", paths.database().display()));
    let pulls = with(&metrics, Metrics::branch_pulls);
    let checkouts = config::watched_checkouts(paths).map_err(said);
    let dotfiles = config::stats_sources(paths)
        .map(|sources| sources.dotfiles)
        .map_err(said);

    let records = dotfiles
        .clone()
        .map(|dir| dir.join(config::records_folder(&dir)));

    let (state_bytes, fallbacks, repos, daemon) = std::thread::scope(|scope| {
        let state = scope.spawn(|| disk_bytes(&paths.state));
        let fallbacks = scope.spawn(|| fallbacks(&paths.claude_projects(), since));
        let repos = scope.spawn(|| repos(checkouts.as_ref().map_err(Clone::clone)?, &pulls));
        let daemon = daemon_versions(paths);
        (join(state), join(fallbacks), join(repos), daemon)
    });
    let (running, installed) = daemon;

    let files = Machine {
        bin: paths.bin.clone(),
    };
    doctor::diagnose(&Facts {
        now,
        files: &files,
        clis: cli::trees(),
        settings: text(&paths.claude.join("settings.json")),
        catalog: catalog(paths),
        review_models: review_models(paths),
        trial_models: trial_models(paths),
        instructions: doc(&paths.claude.join("CLAUDE.md"), "~/.claude/CLAUDE.md"),
        agents: agents(&paths.claude.join("agents")),
        skills: skills(&paths.claude.join("skills")),
        broken_links: broken_links(&paths.claude),
        daemon: Daemon {
            running,
            installed,
            last_prune: with(&store, Store::last_prune),
            scorecard: dotfiles.clone().and_then(|dir| scorecard(&dir, now)),
        },
        repos,
        harness_changes: dotfiles.clone().and_then(|dir| changes(&dir)),
        ci_read: checkouts
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|checkouts| with(&metrics, |metrics| ci_read(metrics, checkouts))),
        main_runs: with(&metrics, Metrics::main_runs),
        disk_percent: disk_percent(&paths.state),
        state_bytes,
        state_gb: config::doctor_state_gb(paths).map_err(said),
        avds: avds(),
        weekly: with(&store, Store::claude_quota).map(|quota| quota.weekly),
        experiments: records
            .clone()
            .and_then(|dir| text(&dir.join("EXPERIMENTS.md"))),
        settled: records.and_then(|dir| texts(&dir.join("experiments"), "md")),
        retro_folders: retro_folders(&paths.state.join("scratch")),
        models_used: used(&metrics, now),
        dialogs: dialogs(&paths.ledger(), since),
        fallbacks,
        private_list: private_list(),
        hook_config: config::hook_settings(&paths.config).map(drop).map_err(said),
        old_callers: old_callers(checkouts.as_ref().map_err(Clone::clone), &paths.bin),
    })
}

/// The AVDs devlab made, with what each takes on the disk.
fn avds() -> Read<Avds> {
    let machine = lab::machine_config().map_err(said)?;
    // devlab never boots an emulator whose serial the config reserves, so its slot is skipped.
    let reserved: Vec<u32> = machine
        .reserved_devices
        .iter()
        .filter_map(|serial| index_of(serial, machine.emulator_port_base))
        .collect();
    let systemd = SystemdEmulators {
        look_every: paths::unit_look_every(),
    };
    let made = emulator::avds()?.into_iter().map(|avd| {
        Ok(Avd {
            slot: avd.idx,
            of_level: avd.api.is_some(),
            // Each start and stop of an emulator makes and removes files in its AVD's folder.
            used: changed(&avd.dir).map_err(cannot(&avd.dir))?,
            bytes: disk_bytes(&avd.dir)?,
            running: systemd.unit_active(&unit_name(avd.idx)) == Some(true),
            delete: emulator::delete_command(&avd.name),
            name: avd.name,
        })
    });
    Ok(Avds {
        max_emulators: machine.max_emulators,
        slots: free_indexes(&reserved, machine.max_emulators),
        made: made.collect::<Read<_>>()?,
    })
}

/// The private-address list: how much it holds and who can read it, never what it says.
fn private_list() -> Read<Option<PrivateList>> {
    let path = paths::private_addresses();
    let Some(text) = crate::hook::private_list(&path).map_err(cannot(&path))? else {
        return Ok(None);
    };
    let list = hook::address_list(&text);
    let mode = fs::metadata(&path).map_err(cannot(&path))?.mode() & 0o777;
    Ok(Some(PrivateList {
        path: path.display().to_string(),
        addresses: list.addresses.len(),
        odd_lines: list.odd_lines,
        open_mode: (mode & 0o044 != 0).then_some(mode),
    }))
}

#[allow(clippy::needless_pass_by_value)] // the shape `map_err` takes
fn said(failure: Failure) -> String {
    failure.message
}

/// Why `path` can't be read.
fn cannot(path: &Path) -> impl Fn(io::Error) -> String + '_ {
    move |e| format!("{}: {e}", path.display())
}

fn join<T>(thread: std::thread::ScopedJoinHandle<'_, Read<T>>) -> Read<T> {
    thread
        .join()
        .unwrap_or_else(|_| Err("its reader stopped".to_owned()))
}

/// What `ask` gets of a store, or why the store can't be read.
fn with<S, T>(store: &Read<S>, ask: impl Fn(&S) -> rusqlite::Result<T>) -> Read<T> {
    let store = store.as_ref().map_err(Clone::clone)?;
    ask(store).map_err(|e| format!("the daemon's store: {e}"))
}

/// `f` of each of `items`, on the machine's CPUs side by side, in no order.
pub fn each<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let done = Mutex::new(Vec::with_capacity(items.len()));
    let cpus = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
    std::thread::scope(|scope| {
        for _ in 0..cpus.min(items.len()) {
            scope.spawn(|| {
                while let Some(item) = items.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let result = f(item);
                    lock(&done).push(result);
                }
            });
        }
    });
    done.into_inner().unwrap_or_else(|p| p.into_inner())
}

/// The machine's files, with `bin` on the PATH: the daemon's service may not have it there, and
/// Claude Code's shell does.
struct Machine {
    bin: PathBuf,
}

impl Files for Machine {
    fn program(&self, name: &str) -> bool {
        if name.contains('/') {
            return self.exists(name);
        }
        let path = env::var_os("PATH").unwrap_or_default();
        env::split_paths(&path)
            .chain([self.bin.clone()])
            .any(|dir| dir.join(name).is_file())
    }

    fn exists(&self, path: &str) -> bool {
        let home = env::var("HOME").unwrap_or_default();
        let under_home = ["~/", "$HOME/", "${HOME}/"]
            .iter()
            .find_map(|start| path.strip_prefix(start));
        match under_home {
            Some(rest) => Path::new(&home).join(rest).exists(),
            None => Path::new(path).exists(),
        }
    }
}

fn text(path: &Path) -> Read<String> {
    let bytes = fs::read(path).map_err(cannot(path))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn doc(path: &Path, name: &str) -> Read<Doc> {
    Ok(Doc {
        name: name.to_owned(),
        text: text(path)?,
    })
}

/// The entries of `dir`, by name.
fn list(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .collect();
    entries.sort();
    Ok(entries)
}

fn entries(dir: &Path) -> Read<Vec<PathBuf>> {
    list(dir).map_err(cannot(dir))
}

/// What was read at `path`, where nothing there means nothing was written yet, or that it went
/// since it was listed.
fn written<T: Default>(path: &Path, read: io::Result<T>) -> Read<T> {
    match read {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        read => read.map_err(cannot(path)),
    }
}

fn has_ending(path: &Path, ending: &str) -> bool {
    path.extension().is_some_and(|e| e == ending)
}

/// The texts of the files in `dir` with this `ending`.
/// The text of each file of Claude Code's model catalog.
pub fn catalog(paths: &Paths) -> Read<Vec<String>> {
    texts(&paths.claude.join("cache/model-catalog"), "json")
}

fn texts(dir: &Path, ending: &str) -> Read<Vec<String>> {
    let files = entries(dir)?;
    files
        .iter()
        .filter(|f| has_ending(f, ending))
        .map(|f| text(f))
        .collect()
}

fn agents(dir: &Path) -> Read<Vec<Doc>> {
    entries(dir)?
        .iter()
        // A dead link is the skills check's to say.
        .filter(|path| has_ending(path, "md") && path.exists())
        .map(|path| doc(path, &format!("~/.claude/agents/{}", file_name(path))))
        .collect()
}

/// The skills in `dir`, each a folder, or a link to one, that holds a SKILL.md.
fn skills(dir: &Path) -> Read<Vec<Skill>> {
    let mut skills = Vec::new();
    for folder in entries(dir)? {
        let main = folder.join("SKILL.md");
        if !main.is_file() {
            continue;
        }
        let name = file_name(&folder);
        let shown = |path: &Path| {
            let inside = path.strip_prefix(&folder).unwrap_or(path);
            format!("~/.claude/skills/{name}/{}", inside.display())
        };
        let mut others = Vec::new();
        let mut folders = vec![folder.clone()];
        while let Some(inside) = folders.pop() {
            for path in entries(&inside)? {
                // A link inside a skill may lead back above it.
                if path.is_dir() && !path.is_symlink() {
                    folders.push(path);
                } else if has_ending(&path, "md") && path.is_file() && path != main {
                    others.push(doc(&path, &shown(&path))?);
                }
            }
        }
        skills.push(Skill {
            main: doc(&main, &shown(&main))?,
            others,
            name,
        });
    }
    Ok(skills)
}

fn broken_links(claude: &Path) -> Read<Vec<String>> {
    let mut broken = Vec::new();
    for folder in ["skills", "agents"] {
        for path in entries(&claude.join(folder))? {
            if path.is_symlink() && !path.exists() {
                broken.push(format!("~/.claude/{folder}/{}", file_name(&path)));
            }
        }
    }
    Ok(broken)
}

/// The models the review chains run on Claude; the other vendors' are not Claude Code's to list.
fn review_models(paths: &Paths) -> Read<Vec<(String, String)>> {
    let setup = config::review_setup(paths).map_err(said)?;
    let mut models = Vec::new();
    for tier in [Tier::Hard, Tier::Spec, Tier::Standard, Tier::Trivial] {
        for step in setup.chain(tier) {
            let backend = &setup.backends[step.backend];
            let model = step.model.as_ref().or(backend.model.as_ref());
            if let (Cli::Claude, Some(model)) = (backend.cli, model) {
                models.push((format!("the {tier} review chain"), model.clone()));
            }
        }
    }
    Ok(models)
}

/// The models the config's trials name for Claude.
fn trial_models(paths: &Paths) -> Read<Vec<(String, String)>> {
    let trials = config::trials(paths).map_err(said)?;
    let mut models = Vec::new();
    for trial in trials {
        let place = format!("the {} trial at {}", trial.role, trial.tier);
        for setting in [trial.default, trial.challenger] {
            if setting.harness == config::cli_name(Cli::Claude) {
                models.push((place.clone(), setting.model));
            }
        }
    }
    Ok(models)
}

/// The running daemon's version, none when none runs, and the installed binary's.
fn daemon_versions(paths: &Paths) -> (Read<Option<String>>, Read<String>) {
    let running = match UnixStream::connect(paths.live_socket()) {
        Err(_) => Ok(None),
        // The kernel keeps the file a process runs, even one an upgrade replaced since.
        Ok(_) => text(&paths.daemon_pid())
            .and_then(|pid| version(&Path::new("/proc").join(pid.trim()).join("exe")))
            .map(Some),
    };
    (
        running,
        version(&paths::renamed(&paths.bin, COMMAND, OLD_COMMAND)),
    )
}

/// What `binary --version` says after the name.
fn version(binary: &Path) -> Read<String> {
    let mut cmd = Command::new(binary);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let out = process::run(cmd, Duration::from_secs(2))
        .map_err(|e| format!("{} --version: {e}", binary.display()))?;
    let said = String::from_utf8_lossy(&out.stdout);
    said.trim()
        .split_once(' ')
        .filter(|(name, _)| is_command(name))
        .map(|(_, version)| version.to_owned())
        .ok_or_else(|| format!("{} --version says no version", binary.display()))
}

/// The last finished week, and whether the harness checkout has its scorecard.
fn scorecard(dotfiles: &Path, now: i64) -> Read<(String, bool)> {
    let folder = dotfiles
        .join(config::records_folder(dotfiles))
        .join("scorecards");
    if !folder.is_dir() {
        return Err(format!("{}: no such folder", folder.display()));
    }
    let week = stats::report::last_week(now / 1000);
    let written = folder.join(format!("{week}.md")).is_file();
    Ok((week, written))
}

/// When `path` itself last changed, links not followed, in milliseconds since the epoch.
fn changed(path: &Path) -> io::Result<i64> {
    let at = fs::symlink_metadata(path)?.modified()?;
    let since = at.duration_since(UNIX_EPOCH).unwrap_or_default();
    Ok(i64::try_from(since.as_millis()).unwrap_or(i64::MAX))
}

/// The uncommitted files of the checkout at `dir`, each with when it changed.
fn changes(dir: &Path) -> Read<Vec<(String, i64)>> {
    let when = |file: &str| {
        let path = dir.join(file);
        // A deleted file's folder changed when it went.
        path.ancestors()
            .find_map(|path| changed(path).ok())
            .unwrap_or_default()
    };
    let files = GitUpkeep.uncommitted(dir)?;
    Ok(files
        .into_iter()
        .map(|file| (file.clone(), when(&file)))
        .collect())
}

/// The pull requests of each branch, by its repo's name and its own.
type BranchPulls = HashMap<(String, String), Pulls>;

/// Each watched repo's upkeep. `pulls` says when each repo's branches were merged by a pull
/// request, which a squash leaves no trace of in git.
fn repos(checkouts: &Checkouts, pulls: &Read<BranchPulls>) -> Read<Vec<Repo>> {
    let mut repos = each(checkouts, |(_, dir)| {
        let name = file_name(dir);
        Repo {
            dead_paths: dead_paths(dir),
            githooks: dir.join(".githooks").is_dir(),
            hooks_path: GitUpkeep.hooks_path(dir),
            worktrees: worktrees(dir, |branch| {
                let pulls = pulls.as_ref().ok()?;
                pulls.get(&(name.clone(), branch.to_owned()))?.merged
            }),
            branches: branches(dir, &name, pulls),
            name,
        }
    });
    repos.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(repos)
}

fn worktrees(repo: &Path, pull_merged: impl Fn(&str) -> Option<i64>) -> Read<Vec<Worktree>> {
    let mut worktrees = Vec::new();
    for worktree in GitUpkeep.worktrees(repo)? {
        let path = worktree.path.display().to_string();
        let done = match worktree.branch {
            // One that can't be read says so alone, and hides no other.
            None => unused_since(repo, &worktree.path, &worktree.head)
                .map(|since| since.map(|since| Done::Unused { since })),
            Some(branch) => {
                // A pull request of an earlier branch of the same name merged before this one's
                // commits.
                let by_pull = || {
                    let made = GitHistory.commit_time(repo, &worktree.head)?;
                    pull_merged(&branch).filter(|merged| *merged >= made)
                };
                let merged = GitUpkeep.merged(repo, &worktree.head)?.or_else(by_pull);
                Ok(merged.map(|secs| Done::Merged {
                    branch,
                    at: secs * 1000,
                }))
            }
        };
        worktrees.push(Worktree { path, done });
    }
    Ok(worktrees)
}

/// When the detached worktree at `path` was last used, in milliseconds since the epoch, by its
/// HEAD's reflog and its files; none when `origin/main` lacks its commit `head`, or the worktree is
/// gone from the disk.
fn unused_since(repo: &Path, path: &Path, head: &str) -> Read<Option<i64>> {
    if !path.exists() || !GitUpkeep.in_origin_main(repo, head)? {
        return Ok(None);
    }
    let moved = GitUpkeep.head_moved(path)?.map(|secs| secs * 1000);
    Ok(moved.max(Some(worktree_files(path)?.newest_ms)))
}

/// The branches of the repo `name` at `dir` that had a pull request, local ones and its origin's.
fn branches(dir: &Path, name: &str, pulls: &Read<BranchPulls>) -> Read<Vec<Branch>> {
    let pulls = pulls.as_ref().map_err(Clone::clone)?;
    let git = GitRepo::at(dir).found_from_dir();
    let mut branches = Vec::new();
    for branch in GitUpkeep.branches(dir)? {
        let Some(pulls) = pulls.get(&(name.to_owned(), branch.name.clone())) else {
            continue;
        };
        // A branch with commits the pull request never had holds other work: a later branch of
        // the same name, or commits nobody pushed.
        let pull_ended = match &pulls.ended {
            Some((at, head)) if git.holds(head, &branch.head).map_err(|e| e.0)? => Some(at * 1000),
            _ => None,
        };
        // The prune keeps a branch whose reflog can't say when it was last used.
        let pruned = !branch.on_origin
            && branch.in_main
            && GitUpkeep.last_moved(dir, &branch.name)?.is_some();
        branches.push(Branch {
            name: branch.name,
            on_origin: branch.on_origin,
            pruned,
            checked_out: branch.checked_out,
            pull_open: pulls.open,
            pull_ended,
        });
    }
    Ok(branches)
}

/// The files of each of `checkouts` that call the binary by its old name, and the scripts beside
/// it in `bin` that no repo holds. Gantry's own checkout is left out: it keeps the alias.
fn old_callers(checkouts: Result<&Checkouts, String>, bin: &Path) -> Read<Vec<Callers>> {
    let trees = cli::trees();
    let calls = OldCalls::of(&trees[0]);
    let mut found = Vec::new();
    for (_, dir) in checkouts? {
        if dir.join("crates").join(COMMAND).is_dir() {
            continue;
        }
        let mut files = GitUpkeep.naming(dir, OLD_COMMAND)?;
        files.retain(|file| {
            // One deleted since it was committed calls nothing.
            text(&dir.join(file)).is_ok_and(|text| calls.in_file(file, &text))
        });
        found.push(Callers {
            place: file_name(dir),
            files,
        });
    }
    found.sort_by(|a, b| a.place.cmp(&b.place));
    let mut scripts = Vec::new();
    for path in written(bin, list(bin))? {
        // A link leads into a repo; a program is no text.
        let is_script = !path.is_symlink()
            && fs::read(&path).is_ok_and(|bytes| bytes.starts_with(b"#!"))
            && text(&path).is_ok_and(|text| calls.in_file(&file_name(&path), &text));
        if is_script {
            scripts.push(file_name(&path));
        }
    }
    found.push(Callers {
        place: "~/.local/bin".to_owned(),
        files: scripts,
    });
    Ok(found)
}

/// The paths AGENTS.md and CLAUDE.md quote that the repo at `dir` has nowhere: not in its working
/// tree, not as the end of a tracked file's path, and not as something git ignores, which a
/// build or a person puts there.
fn dead_paths(dir: &Path) -> Read<Vec<(String, String)>> {
    let mut absent: Vec<(String, String)> = Vec::new();
    for name in ["AGENTS.md", "CLAUDE.md"] {
        let file = dir.join(name);
        if !file.is_file() || file.is_symlink() {
            continue;
        }
        let quoted = quoted_paths(&text(&file)?, |folder| dir.join(folder).is_dir());
        let gone = quoted.into_iter().filter(|path| !dir.join(path).exists());
        absent.extend(gone.map(|path| (name.to_owned(), path)));
    }
    if absent.is_empty() {
        return Ok(absent);
    }
    let tracked = GitUpkeep.tracked(dir)?;
    absent.retain(|(_, path)| {
        let part = format!("/{path}/");
        !tracked
            .iter()
            .any(|file| format!("/{file}/").contains(&part))
    });
    // An ignore rule may name a folder only, which a path without its slash is not.
    let asked: Vec<String> = absent
        .iter()
        .flat_map(|(_, path)| [path.clone(), format!("{path}/")])
        .collect();
    let ignored = GitUpkeep.ignored(dir, &asked)?;
    absent.retain(|(_, path)| !ignored.iter().any(|i| i.trim_end_matches('/') == path));
    Ok(absent)
}

/// When the CI runs of each of `checkouts` were last read.
fn ci_read(
    metrics: &Metrics,
    checkouts: &Checkouts,
) -> rusqlite::Result<Vec<(String, Option<i64>)>> {
    checkouts
        .iter()
        .map(|(_, dir)| Ok((file_name(dir), metrics.ci_read(dir)?.map(|at| at * 1000))))
        .collect()
}

/// How full the disk that holds `path` is, as `df` says it: of what a user may fill.
fn disk_percent(path: &Path) -> Read<f64> {
    if let Some(told) = paths::disk_percent() {
        return Ok(told);
    }
    let disk = rustix::fs::statvfs(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let used = disk.f_blocks.saturating_sub(disk.f_bfree);
    #[allow(clippy::cast_precision_loss)]
    Ok(used as f64 * 100.0 / (used + disk.f_bavail).max(1) as f64)
}

/// The bytes everything under `top` takes on the disk, a file with several names counted once.
/// What goes while it is read counts as gone.
fn disk_bytes(top: &Path) -> Read<u64> {
    let linked: Mutex<HashSet<(u64, u64)>> = Mutex::default();
    let list = |dir: &PathBuf| -> io::Result<(u64, Vec<PathBuf>)> {
        let (mut bytes, mut folders) = (0, Vec::new());
        for entry in fs::read_dir(dir)?.filter_map(Result::ok) {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                folders.push(entry.path());
            } else if meta.nlink() > 1 {
                let id = (meta.dev(), meta.ino());
                if !lock(&linked).insert(id) {
                    continue;
                }
            }
            bytes += meta.blocks() * 512;
        }
        Ok((bytes, folders))
    };
    let (mut total, mut folders) = list(&top.to_owned()).map_err(cannot(top))?;
    while !folders.is_empty() {
        let mut deeper = Vec::new();
        for (dir, listed) in each(&folders, |dir| (dir.clone(), list(dir))) {
            match listed {
                Ok((bytes, inside)) => {
                    total += bytes;
                    deeper.extend(inside);
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(cannot(&dir)(e)),
            }
        }
        folders = deeper;
    }
    Ok(total)
}

/// When each `retro-*` folder of a repo's scratch folder last changed.
fn retro_folders(scratch: &Path) -> Read<Vec<i64>> {
    let mut found = Vec::new();
    for repo in written(scratch, list(scratch))? {
        if !repo.is_dir() {
            continue;
        }
        for path in written(&repo, list(&repo))? {
            if path.is_dir() && file_name(&path).starts_with("retro-") {
                found.extend(written(&path, changed(&path).map(Some))?);
            }
        }
    }
    Ok(found)
}

/// The sessions of the last 60 days: enough to find the last day with one before a week ago.
fn used(metrics: &Read<Metrics>, now: i64) -> Read<Vec<Used>> {
    with(metrics, |metrics| {
        metrics.models_used((now - 60 * DAY_MS) / 1000)
    })
}

/// How many `dialog` events the ledger has from `since` on; a machine with no ledger had none.
fn dialogs(ledger: &Path, since: i64) -> Read<usize> {
    let counts = |line: &str| {
        let event: Value = serde_json::from_str(line).unwrap_or_default();
        event["type"] == "dialog"
            && event["ts"]
                .as_str()
                .and_then(Timestamp::parse)
                .is_some_and(|at| at.unix_millis() >= since)
    };
    let mut found = 0;
    each_line(ledger, |line| found += usize::from(counts(line)))?;
    Ok(found)
}

/// Hands each line of `path` to `feed`, one in memory at a time; a file not there has none.
fn each_line(path: &Path, mut feed: impl FnMut(&str)) -> Read<()> {
    let fed = fs::File::open(path).and_then(|file| {
        stats::lossy_lines(file).try_for_each(|line| line.map(|line| feed(&line)))
    });
    written(path, fed)
}

/// The older model each session or subagent fell back to in a reply from `since` on.
fn fallbacks(projects: &Path, since: i64) -> Read<Vec<String>> {
    written(projects, list(projects))?;
    let mut logs: Vec<PathBuf> = stats::log_files(projects)
        .into_iter()
        .map(|(file, _, _)| file)
        .collect();
    logs.retain(|log| changed(log).is_ok_and(|at| at >= since));
    let older = each(&logs, |log| -> Read<Option<String>> {
        let mut replies = Replies::new(since);
        each_line(log, |line| replies.feed(line))?;
        Ok(replies.older())
    });
    let older: Read<Vec<Option<String>>> = older.into_iter().collect();
    Ok(older?.into_iter().flatten().collect())
}
