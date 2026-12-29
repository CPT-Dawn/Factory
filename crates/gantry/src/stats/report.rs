//! `gantry stats report` and `gantry stats scorecard`: factory-stats' reports over the metrics
//! store, in Gantry. A report is written to `<state>/stats/<first day>_<last day>.md` and
//! its line names it; a scorecard goes to DotFiles' `gantry-records/scorecards/<name>.md`, kept when
//! it is there. The daemon writes the last finished week's scorecard after its passes, as the
//! bun tool's timer did.

use std::fs;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

use gantry_adapters::desktop::NotifySend;
use gantry_adapters::stats::GitHistory;
use gantry_core::history::HistoryRow;
use gantry_core::stats::git as stats_git;
use gantry_core::stats::js;
use gantry_core::stats::report::{
    CiRun, Commit, Event, Pr, Report, Session, Store, ToolError, Window,
};
use jiff::civil::{Date, DateTime, ISOWeekDate, Weekday};
use jiff::tz::TimeZone;
use rusqlite::Connection;
use rusqlite::types::ValueRef;
use rustix::fs::{AtFlags, CWD, Mode, OFlags, linkat, mkdirat, openat, renameat, statat, unlinkat};
use rustix::io::Errno;
use serde_json::{Value, json};

use super::{Metrics, cannot};
use crate::clock;
use crate::config;
use crate::output::{Done, Failure};
use crate::paths::Paths;

const DAY: i64 = 86_400;

/// A window as the command line gives it: `--since` and `--until` (an age such as 7d or
/// 36h, a date at local midnight, an ISO moment, or a DotFiles commit), and `--repo`.
#[derive(Clone, Debug, Default)]
pub struct WindowArgs {
    pub since: Option<String>,
    pub until: Option<String>,
    pub repo: Option<String>,
}

impl From<crate::cli::StatsWindow> for WindowArgs {
    fn from(w: crate::cli::StatsWindow) -> WindowArgs {
        WindowArgs {
            since: w.since,
            until: w.until,
            repo: w.repo,
        }
    }
}

/// What the report commands read the clock, the zone and DotFiles through.
pub struct Context {
    pub now_ms: i64,
    pub dotfiles: PathBuf,
}

impl Context {
    pub(super) fn now(&self) -> i64 {
        self.now_ms.div_euclid(1000)
    }

    /// "7d", "36h", "2026-11-01" (local midnight), an ISO moment or a DotFiles commit (its
    /// commit time).
    fn parse_time(&self, s: &str) -> Result<i64, Failure> {
        if let Some(unit) = s
            .strip_suffix('d')
            .map(|n| (n, DAY))
            .or_else(|| s.strip_suffix('h').map(|n| (n, 3600)))
            && !unit.0.is_empty()
            && unit.0.bytes().all(|b| b.is_ascii_digit())
        {
            // An age past the range of a moment is no time at all.
            return unit
                .0
                .parse::<i64>()
                .ok()
                .and_then(|n| n.checked_mul(unit.1))
                .and_then(|ago| self.now().checked_sub(ago))
                .ok_or_else(|| {
                    Failure::usage(format!("not a time, date or DotFiles commit: {s}"))
                });
        }
        let b = s.as_bytes();
        let dated = b.len() >= 10
            && [0, 1, 2, 3, 5, 6, 8, 9]
                .iter()
                .all(|&i| b[i].is_ascii_digit())
            && b[4] == b'-'
            && b[7] == b'-';
        if dated {
            let local = if s.len() == 10 {
                s.parse::<Date>()
                    .ok()
                    .and_then(|d| local_seconds(d.to_datetime(jiff::civil::Time::midnight())))
            } else {
                js::date_ms(s)
                    .map(js::seconds)
                    .or_else(|| s.parse::<DateTime>().ok().and_then(local_seconds))
            };
            if let Some(t) = local {
                return Ok(t);
            }
        }
        GitHistory
            .commit_time(&self.dotfiles, s)
            .ok_or_else(|| Failure::usage(format!("not a time, date or DotFiles commit: {s}")))
    }

    pub(super) fn window(&self, args: &WindowArgs) -> Result<Window, Failure> {
        let to = match &args.until {
            Some(u) => self.parse_time(u)?,
            None => self.now() + 1,
        };
        let from = match &args.since {
            Some(s) => self.parse_time(s)?,
            None => to.saturating_sub(7 * DAY),
        };
        if from >= to {
            return Err(Failure::usage(
                "empty window: --since must name a moment before --until (now, if not given)",
            ));
        }
        let repo = args.repo.clone().filter(|r| !r.is_empty());
        if let Some(r) = repo.as_ref().filter(|r| r.chars().any(char::is_control)) {
            return Err(Failure::usage(format!(
                "--repo names a repo: one line with no control character, not {r:?}"
            )));
        }
        Ok(Window { from, to, repo })
    }
}

/// A name a file is named by, as it was given: one plain name, not a path.
fn file_part<'a>(flag: &str, name: &'a str) -> Result<&'a str, Failure> {
    if name.is_empty()
        || name.starts_with('.')
        || name.contains('/')
        || name.chars().any(char::is_control)
    {
        return Err(Failure::usage(format!(
            "{flag} names a file: a plain name with no / and no leading dot, not {name:?}"
        )));
    }
    Ok(name)
}

/// A repo or class as part of a file's name: what isn't a letter, digit, dot, dash or underscore
/// becomes `%` and its UTF-8 bytes in hex, so any repo the store names has a file, none of them
/// is a path, and two names that differ never share one.
pub(super) fn name_part(s: &str) -> String {
    let mut part = String::new();
    for c in s.chars() {
        if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') {
            part.push(c);
        } else {
            let mut bytes = [0; 4];
            for byte in c.encode_utf8(&mut bytes).bytes() {
                part.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    part
}

/// The unix second a local wall time falls on.
fn local_seconds(at: DateTime) -> Option<i64> {
    TimeZone::system()
        .to_ambiguous_timestamp(at)
        .compatible()
        .ok()
        .map(|t| t.as_second())
}

/// A moment's local date, YYYY-MM-DD.
pub fn day(ts: i64) -> String {
    jiff::Timestamp::from_second(ts)
        .map(|t| TimeZone::system().to_datetime(t).date().to_string())
        .unwrap_or_default()
}

/// The ISO week "2026-W47": its Monday at local midnight, and the Monday after.
fn iso_week(name: &str) -> Result<(i64, i64), Failure> {
    let bad = || Failure::usage(format!("week must look like 2026-W47: {name}"));
    let (year, week) = name.split_once("-W").ok_or_else(bad)?;
    if year.len() != 4
        || week.len() != 2
        || !year.bytes().chain(week.bytes()).all(|b| b.is_ascii_digit())
    {
        return Err(bad());
    }
    let (year, week): (i16, i8) = (
        year.parse().map_err(|_| bad())?,
        week.parse().map_err(|_| bad())?,
    );
    let monday = ISOWeekDate::new(year, week, Weekday::Monday)
        .map_err(|_| Failure::usage(format!("no such ISO week: {name}")))?
        .date();
    let next = monday
        .checked_add(jiff::Span::new().days(7))
        .map_err(|_| bad())?;
    let midnight =
        |d: Date| local_seconds(d.to_datetime(jiff::civil::Time::midnight())).ok_or_else(bad);
    Ok((midnight(monday)?, midnight(next)?))
}

/// The ISO week of the local date a week before the moment `ts`: "2026-W47". Counted in days
/// of the calendar, so a week with a daylight-saving change is still seven of them.
pub(crate) fn last_week(ts: i64) -> String {
    let date = jiff::Timestamp::from_second(ts)
        .map(|t| TimeZone::system().to_datetime(t).date())
        .unwrap_or_default();
    let date = date.checked_sub(jiff::Span::new().days(7)).unwrap_or(date);
    let week = date.iso_week_date();
    format!("{}-W{:02}", week.year(), week.week())
}

fn number(row: &rusqlite::Row, column: &str) -> rusqlite::Result<Option<f64>> {
    Ok(match row.get_ref(column)? {
        ValueRef::Integer(n) => Some(n as f64),
        ValueRef::Real(f) => Some(f),
        ValueRef::Text(t) => Some(js::string_number(&String::from_utf8_lossy(t))),
        ValueRef::Null | ValueRef::Blob(_) => None,
    })
}

fn rows<T>(
    db: &Connection,
    sql: &str,
    f: impl Fn(&rusqlite::Row) -> rusqlite::Result<T>,
) -> rusqlite::Result<Vec<T>> {
    let mut stmt = db.prepare(sql)?;
    let found = stmt
        .query_map([], |r| f(r))?
        .collect::<rusqlite::Result<Vec<T>>>()?;
    Ok(found)
}

/// The sessions and their tool errors, in the store's own order: all a listing reads.
fn load_listed(metrics: &Metrics) -> rusqlite::Result<Store> {
    let db = &metrics.db;
    let zero = |row: &rusqlite::Row, c: &str| number(row, c).map(|n| n.unwrap_or(0.0));
    Ok(Store {
        sessions: rows(db, "SELECT * FROM sessions ORDER BY rowid", |r| {
            Ok(Session {
                id: r.get("id")?,
                parent: r.get("parent")?,
                file: r.get("file")?,
                kind: r.get("kind")?,
                repo: r.get("repo")?,
                branch: r.get("branch")?,
                model: r.get("model")?,
                effort: r.get("effort")?,
                harness: r.get("harness")?,
                started: number(r, "started")?.map(|t| t as i64),
                ended: number(r, "ended")?.map(|t| t as i64),
                requests: number(r, "requests")?,
                input: zero(r, "input")?,
                cache_read: zero(r, "cache_read")?,
                cache_write: zero(r, "cache_write")?,
                output: zero(r, "output")?,
                prompts: zero(r, "prompts")?,
                interrupts: zero(r, "interrupts")?,
                rejections: zero(r, "rejections")?,
                compactions: zero(r, "compactions")?,
                tool_calls: zero(r, "tool_calls")?,
                skills: r.get("skills")?,
                agent: r.get("agent")?,
                reviews: r.get("reviews")?,
                usage: r.get("usage")?,
            })
        })?,
        tool_errors: rows(
            db,
            "SELECT session, tool, cls, kind, snippet, ts FROM tool_errors ORDER BY rowid",
            |r| {
                Ok(ToolError {
                    session: r.get(0)?,
                    tool: r.get(1)?,
                    cls: r.get(2)?,
                    kind: r.get(3)?,
                    snippet: r.get(4)?,
                    ts: number(r, "ts")?.map(|t| t as i64),
                })
            },
        )?,
        ..Store::default()
    })
}

/// Every row a report reads, in the store's own order, and the harness commits and tags.
fn load(
    metrics: &Metrics,
    harness: Vec<stats_git::HarnessCommit>,
    harness_tags: Vec<stats_git::HarnessTag>,
) -> rusqlite::Result<Store> {
    let db = &metrics.db;
    Ok(Store {
        events: rows(
            db,
            "SELECT ts, type, repo, data FROM events ORDER BY ts, rowid",
            |r| {
                let data: String = r.get(3)?;
                Ok(Event {
                    ts: r.get(0)?,
                    kind: r.get(1)?,
                    repo: r.get(2)?,
                    data: serde_json::from_str(&data).unwrap_or(Value::Null),
                })
            },
        )?,
        commits: rows(
            db,
            "SELECT repo, ts, type, files FROM commits ORDER BY rowid",
            |r| {
                let files: String = r.get(3)?;
                Ok(Commit {
                    repo: r.get(0)?,
                    ts: r.get(1)?,
                    kind: r.get(2)?,
                    files: serde_json::from_str(&files).unwrap_or_default(),
                })
            },
        )?,
        ci_runs: rows(
            db,
            "SELECT repo, branch, conclusion, ts FROM ci_runs ORDER BY rowid",
            |r| {
                Ok(CiRun {
                    repo: r.get(0)?,
                    branch: r.get(1)?,
                    conclusion: r.get(2)?,
                    ts: r.get(3)?,
                })
            },
        )?,
        prs: rows(
            db,
            "SELECT repo, state, created, merged FROM prs ORDER BY rowid",
            |r| {
                Ok(Pr {
                    repo: r.get(0)?,
                    state: r.get(1)?,
                    created: r.get(2)?,
                    merged: number(r, "merged")?.map(|t| t as i64),
                })
            },
        )?,
        harness,
        harness_tags,
        ..load_listed(metrics)?
    })
}

/// The store and the harness commits and tags, read for a report.
fn open(paths: &Paths, ctx: &Context) -> Result<Store, Failure> {
    let metrics = Metrics::open(&paths.metrics()).map_err(cannot(paths))?;
    let harness = GitHistory
        .harness_log(&ctx.dotfiles)
        .map(|log| stats_git::harness_commits(&log))
        .unwrap_or_default();
    let tags = GitHistory
        .harness_tags(&ctx.dotfiles)
        .map(|refs| stats_git::harness_tags(&refs))
        .unwrap_or_default();
    let mut store = load_whole(paths, &metrics, harness, tags)?;
    store.trials = super::trials::lines(paths, &metrics, &store, ctx.now())?;
    Ok(store)
}

/// [`load`], with the usage history and what the config says of the plans.
pub(super) fn load_whole(
    paths: &Paths,
    metrics: &Metrics,
    harness: Vec<stats_git::HarnessCommit>,
    harness_tags: Vec<stats_git::HarnessTag>,
) -> Result<Store, Failure> {
    let mut store = load(metrics, harness, harness_tags).map_err(cannot(paths))?;
    store.plans = config::plans(paths)?;
    if let Some(collected) = metrics.last_collect().map_err(cannot(paths))? {
        store.readings = readings(paths, collected * 1000)?;
    }
    Ok(store)
}

/// The usage history the daemon keeps, up to `until` in unix milliseconds; none before the
/// daemon's first run.
fn readings(paths: &Paths, until: i64) -> Result<Vec<HistoryRow>, Failure> {
    let database = paths.database();
    if !database.exists() {
        return Ok(Vec::new());
    }
    let mut rows = crate::store::Store::read_only(&database)
        .and_then(|store| store.usage_history(None))
        .map_err(|e| {
            Failure::precondition(format!(
                "cannot read the usage history in {}: {e}; the daemon keeps it: see gantry status",
                database.display()
            ))
        })?;
    rows.retain(|row| row.seen <= until);
    Ok(rows)
}

/// The store as a listing reads it.
fn open_listed(paths: &Paths) -> Result<Store, Failure> {
    let metrics = Metrics::open(&paths.metrics()).map_err(cannot(paths))?;
    load_listed(&metrics).map_err(cannot(paths))
}

pub(crate) fn context(paths: &Paths) -> Result<Context, Failure> {
    Ok(Context {
        now_ms: clock::now().unix_millis(),
        dotfiles: config::stats_sources(paths)?.dotfiles,
    })
}

/// `gantry stats report`: the window against the one before; with `--json`, the measures.
pub fn report(args: &WindowArgs, json: bool) -> Result<Done, Failure> {
    let paths = Paths::from_env()?;
    let ctx = context(&paths)?;
    let w = ctx.window(args)?;
    let store = open(&paths, &ctx)?;
    let report = Report {
        store: &store,
        now_ms: ctx.now_ms,
    };
    if json {
        return Ok(Done::new("", report.json(&w)));
    }
    let dir = Folder::open(&paths.state, &["stats"])?;
    let name = format!(
        "{}_{}{}.md",
        day(w.from),
        day(w.to - 1),
        match &w.repo {
            Some(r) => format!("_{}", name_part(r)),
            None => String::new(),
        }
    );
    let path = dir.path.join(&name);
    dir.write(&name, &report.render(&w, &day))?;
    let (sessions, reviews) = report.activity(&w);
    let mut done = Done::new(
        format!(
            "stats report {} → {}{}: {sessions} sessions, {reviews} reviews → {}",
            day(w.from),
            day(w.to - 1),
            w.repo
                .as_ref()
                .map_or_else(String::new, |r| format!(" ({r})")),
            path.display()
        ),
        json!({"window": w.json(), "sessions": sessions, "reviews": reviews, "path": path}),
    );
    done.whole = true;
    Ok(done)
}

/// A folder the stats commands write in, opened: `base` (made if missing, a link to it
/// followed: the state dir or the DotFiles checkout), then each of `parts` below it, made where
/// missing and opened one name at a time without following a link, so no write lands outside it
/// through a folder swapped for a link.
pub(super) struct Folder {
    fd: OwnedFd,
    pub(super) path: PathBuf,
}

impl Folder {
    pub(super) fn open(base: &Path, parts: &[&str]) -> Result<Folder, Failure> {
        let path = parts
            .iter()
            .fold(base.to_path_buf(), |path, part| path.join(part));
        let failed = |e: std::io::Error| {
            Failure::precondition(format!(
                "cannot write in {}: {e}; make it a folder, not a link",
                path.display()
            ))
        };
        fs::create_dir_all(base).map_err(failed)?;
        let flags = OFlags::DIRECTORY | OFlags::RDONLY | OFlags::CLOEXEC;
        let mut fd = openat(CWD, base, flags, Mode::empty()).map_err(|e| failed(e.into()))?;
        for part in parts {
            match mkdirat(&fd, *part, Mode::from_raw_mode(0o777)) {
                Ok(()) | Err(Errno::EXIST) => {}
                Err(e) => return Err(failed(e.into())),
            }
            fd = openat(&fd, *part, flags | OFlags::NOFOLLOW, Mode::empty())
                .map_err(|e| failed(e.into()))?;
        }
        Ok(Folder { fd, path })
    }

    /// Whether `name` is there, a link included.
    fn has(&self, name: &str) -> bool {
        statat(&self.fd, name, AtFlags::SYMLINK_NOFOLLOW).is_ok()
    }

    fn failed(&self, name: &str) -> impl Fn(std::io::Error) -> Failure {
        let path = self.path.join(name);
        move |e| Failure::precondition(format!("cannot write {}: {e}", path.display()))
    }

    /// Puts `text` at `name` whole, in place of what is there: a rename replaces the name
    /// itself, so a symlink there is replaced, never written through.
    pub(super) fn write(&self, name: &str, text: &str) -> Result<(), Failure> {
        let staged = self.stage(name, text).map_err(self.failed(name))?;
        renameat(&self.fd, &staged, &self.fd, name).map_err(|e| {
            let _ = unlinkat(&self.fd, &staged, AtFlags::empty());
            self.failed(name)(e.into())
        })
    }

    /// Puts `text` at `name` whole, only if nothing is there: false when something is.
    fn write_new(&self, name: &str, text: &str) -> Result<bool, Failure> {
        let staged = self.stage(name, text).map_err(self.failed(name))?;
        // A link makes the name only if it is free, and with the whole scorecard behind it.
        let linked = linkat(&self.fd, &staged, &self.fd, name, AtFlags::empty());
        let _ = unlinkat(&self.fd, &staged, AtFlags::empty());
        match linked {
            Ok(()) => Ok(true),
            Err(Errno::EXIST) => Ok(false),
            Err(e) => Err(self.failed(name)(e.into())),
        }
    }

    /// Writes `text` whole to a new file beside `name`, for a rename or link into place.
    fn stage(&self, name: &str, text: &str) -> std::io::Result<String> {
        let staged = format!(".{name}.{}.tmp", std::process::id());
        let fd = openat(
            &self.fd,
            staged.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o666),
        )?;
        if let Err(e) = std::io::Write::write_all(&mut fs::File::from(fd), text.as_bytes()) {
            let _ = unlinkat(&self.fd, staged.as_str(), AtFlags::empty());
            return Err(e);
        }
        Ok(staged)
    }
}

/// What a scorecard covers: an ISO week (the last finished one by default), or a window.
#[derive(Clone, Debug, Default)]
pub struct ScorecardArgs {
    pub week: Option<String>,
    pub window: WindowArgs,
    pub name: Option<String>,
    pub force: bool,
    pub notify: bool,
}

/// `gantry stats scorecard`.
pub fn scorecard(args: &ScorecardArgs) -> Result<Done, Failure> {
    let paths = Paths::from_env()?;
    let ctx = context(&paths)?;
    write_scorecard(&paths, &ctx, args)
}

/// The daemon's scorecard: the last finished week's, written once, with a notification; none
/// where there is no DotFiles checkout to write it to.
pub fn weekly(paths: &Paths) -> Result<(), Failure> {
    let ctx = context(paths)?;
    if !ctx.dotfiles.is_dir() {
        return Ok(());
    }
    let args = ScorecardArgs {
        notify: true,
        ..ScorecardArgs::default()
    };
    write_scorecard(paths, &ctx, &args).map(|_| ())
}

/// Writes a scorecard into DotFiles' records folder, unless one of its name is there.
pub fn write_scorecard(
    paths: &Paths,
    ctx: &Context,
    args: &ScorecardArgs,
) -> Result<Done, Failure> {
    let windowed = args.window.since.is_some()
        || args.window.until.is_some()
        || args.window.repo.is_some()
        || args.name.is_some();
    let (w, name) = if windowed {
        let w = ctx.window(&args.window)?;
        let name = match &args.name {
            Some(name) => file_part("--name", name)?.to_owned(),
            None => format!("{}_{}", day(w.from), day(w.to - 1)),
        };
        (w, name)
    } else {
        let name = args.week.clone().unwrap_or_else(|| last_week(ctx.now()));
        let (from, to) = iso_week(&name)?;
        (
            Window {
                from,
                to,
                repo: None,
            },
            name,
        )
    };
    let records = config::records_folder(&ctx.dotfiles);
    let dir = Folder::open(&ctx.dotfiles, &[records, "scorecards"])?;
    let file = format!("{name}.md");
    let path = dir.path.join(&file);
    let done = |line: String, written: bool| {
        let mut done = Done::new(
            line,
            json!({"name": name, "path": path, "written": written}),
        );
        done.whole = true;
        done
    };
    let kept = || Ok(done(format!("kept {}", path.display()), false));
    if dir.has(&file) && !args.force {
        return kept();
    }
    let store = open(paths, ctx)?;
    let report = Report {
        store: &store,
        now_ms: ctx.now_ms,
    };
    if report.sessions_in(&w).is_empty() {
        return Ok(done(
            format!("no sessions in {name}; nothing written"),
            false,
        ));
    }
    let text = report.render(&w, &day);
    if args.force {
        dir.write(&file, &text)?;
    } else {
        // Made only if no one made it since the look above: two writers keep the first.
        if !dir.write_new(&file, &text)? {
            return kept();
        }
    }
    if args.notify {
        let body = format!("{}\n{}", report.headline(&w).join("\n"), path.display());
        // A desktop with no notifications still has the scorecard.
        let _ = NotifySend.post(
            "gantry",
            "normal",
            &format!("Harness scorecard {name}"),
            &body,
        );
    }
    Ok(done(format!("wrote {}", path.display()), true))
}

/// What `gantry stats errors` lists.
#[derive(Clone, Debug, Default)]
pub struct ErrorsArgs {
    pub window: WindowArgs,
    pub class: Option<String>,
    pub limit: usize,
}

/// A listing too long for the line, in `<state>/stats/<kind>_<first day>_<last day>[_<repo>][_<class>].txt`.
pub(super) fn listing(
    paths: &Paths,
    kind: &str,
    w: &Window,
    extra: Option<&str>,
    lines: &[String],
) -> Result<PathBuf, Failure> {
    let part = |s: Option<&str>| s.map_or_else(String::new, |s| format!("_{}", name_part(s)));
    let dir = Folder::open(&paths.state, &["stats"])?;
    let name = format!(
        "{kind}_{}_{}{}{}.txt",
        day(w.from),
        day(w.to - 1),
        part(w.repo.as_deref()),
        part(extra)
    );
    let mut text = lines.join("\n");
    if !lines.is_empty() {
        text.push('\n');
    }
    dir.write(&name, &text)?;
    Ok(dir.path.join(name))
}

pub(super) fn span(w: &Window) -> String {
    format!(
        "{} → {}{}",
        day(w.from),
        day(w.to - 1),
        w.repo
            .as_ref()
            .map_or_else(String::new, |r| format!(" ({r})"))
    )
}

/// `gantry stats errors`: the window's harness failures, newest first, in a file its line names.
pub fn errors(args: &ErrorsArgs) -> Result<Done, Failure> {
    let paths = Paths::from_env()?;
    let ctx = context(&paths)?;
    let w = ctx.window(&args.window)?;
    let store = open_listed(&paths)?;
    let report = Report {
        store: &store,
        now_ms: ctx.now_ms,
    };
    let lines = report.errors(&w, args.class.as_deref(), args.limit);
    let path = listing(&paths, "errors", &w, args.class.as_deref(), &lines)?;
    let what = args
        .class
        .as_deref()
        .map_or_else(|| "harness failures".to_owned(), |c| format!("{c} errors"));
    let mut done = Done::new(
        format!(
            "stats errors {}: {} {what} → {}",
            span(&w),
            lines.len(),
            path.display()
        ),
        json!({"window": w.json(), "errors": lines.len(), "path": path}),
    );
    done.whole = true;
    Ok(done)
}

/// `gantry stats sessions`: the window's sessions with their cost and failures, in a file.
pub fn sessions(args: &WindowArgs) -> Result<Done, Failure> {
    let paths = Paths::from_env()?;
    let ctx = context(&paths)?;
    let w = ctx.window(args)?;
    let store = open_listed(&paths)?;
    let report = Report {
        store: &store,
        now_ms: ctx.now_ms,
    };
    let lines = report.sessions_table(&w);
    let path = listing(&paths, "sessions", &w, None, &lines)?;
    let count = lines.len().saturating_sub(1);
    let mut done = Done::new(
        format!(
            "stats sessions {}: {count} sessions → {}",
            span(&w),
            path.display()
        ),
        json!({"window": w.json(), "sessions": count, "path": path}),
    );
    done.whole = true;
    Ok(done)
}
