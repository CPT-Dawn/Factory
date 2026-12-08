//! The append-only event ledger, `<state>/events.jsonl`: the file factory-stats reads, written
//! only by the daemon.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Mutex;

use factory_core::admission::Peaks;
use factory_core::event::{Event, Fields};
use factory_core::fleet::JobClass;
use factory_core::prune::Lead;
use serde_json::Value;

use crate::clock;
use crate::needs::{CI_JOB_END, STACK_END};

/// Whether an event's field names `want`. A repo or slug of digits is stored as a number, so
/// what each prints is compared.
fn named(event: &Fields, field: &str, want: &str) -> bool {
    match event.get(field) {
        Some(Value::String(text)) => text == want,
        Some(other) => format!("{other}") == want,
        None => false,
    }
}

/// Where a lead stands in the ledger: how many starts it has, and whether the latest of its
/// starts and ends is a start, and whether the latest event of its starts, ends and settlements
/// is an end, and whether that end left its branch pending. A lead with no events owes nothing, since an end without a start
/// reads as a lead that never began. A start with `outcome=error` began no lead, so it is no
/// start here: counting it would leave the lead it shares a slug with owing an end it already
/// has, or a run its settlement no longer matches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Standing {
    pub starts: usize,
    pub owes: bool,
    /// Whether the latest of its starts, ends and settlements is an end.
    pub last_is_end: bool,
    /// Whether that end says `pending=branch`.
    pub pended: bool,
}

fn standing_in(path: &std::path::Path, repo: &str, slug: &str) -> io::Result<Standing> {
    let mut standing = Standing {
        starts: 0,
        owes: false,
        last_is_end: false,
        pended: false,
    };
    for event in lead_events(path, repo, slug)? {
        match event["type"].as_str() {
            Some("lead-start") if !named(&event, "outcome", "error") => {
                standing.starts += 1;
                standing.owes = true;
                standing.last_is_end = false;
                standing.pended = false;
            }
            Some("lead-end") => {
                standing.owes = false;
                standing.last_is_end = true;
                standing.pended = named(&event, "pending", "branch");
            }
            // One that names an earlier run leaves the latest run's standing as it is.
            Some("lead-settled") if settles(&event, standing.starts, standing.starts) => {
                standing.last_is_end = false;
                standing.pended = false;
            }
            _ => {}
        }
    }
    Ok(standing)
}

/// The events of the lead `slug` of `repo`, oldest first; none when there is no ledger yet.
fn lead_events(path: &std::path::Path, repo: &str, slug: &str) -> io::Result<Vec<Fields>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    Ok(text
        .lines()
        .filter_map(|line| match serde_json::from_str::<Value>(line) {
            Ok(Value::Object(event)) => Some(event),
            _ => None,
        })
        .filter(|event| named(event, "repo", repo) && named(event, "slug", slug))
        .collect())
}

/// The field `key` of `event` as [`named`] matches it: a string, or any other value as JSON
/// shows it.
fn field_text(event: &Fields, key: &str) -> Option<String> {
    event.get(key).map(|value| match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    })
}

/// Whether the `lead-settled` `event`, logged during the `latest`th run, settles the end of the
/// `run`th: the run it names, or the latest one for one that names none, as before it was named.
fn settles(event: &Fields, latest: usize, run: usize) -> bool {
    if event.contains_key("run") {
        named(event, "run", &run.to_string())
    } else {
        latest == run
    }
}

/// How the end of the `run`th run of a lead stands: whether it said `pending=branch`, and
/// whether a `lead-settled` has settled it since.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct RunEnd {
    pended: bool,
    settled: bool,
}

fn run_end_in(path: &std::path::Path, repo: &str, slug: &str, run: usize) -> io::Result<RunEnd> {
    let (mut starts, mut end) = (0, RunEnd::default());
    for event in lead_events(path, repo, slug)? {
        match event["type"].as_str() {
            Some("lead-start") if !named(&event, "outcome", "error") => starts += 1,
            Some("lead-end") if starts == run => {
                end = RunEnd {
                    pended: named(&event, "pending", "branch"),
                    settled: false,
                };
            }
            Some("lead-settled") if settles(&event, starts, run) => end.settled = true,
            _ => {}
        }
    }
    Ok(end)
}

/// Opens the ledger for appending, creating it.
fn open_file(path: &std::path::Path) -> io::Result<File> {
    File::options().create(true).append(true).open(path)
}

/// Stamps `event` and writes it as one line, opening the ledger first if it isn't open: one
/// that could not be opened before may be openable now.
fn write_line(
    file: &mut Option<File>,
    path: &std::path::Path,
    event: &Event,
) -> io::Result<Fields> {
    if file.is_none() {
        *file = Some(open_file(path)?);
    }
    let Some(file) = file.as_mut() else {
        return Err(io::Error::other("the ledger is not open"));
    };
    let landed = event.stamped(clock::now());
    let mut line = Value::Object(landed.clone()).to_string();
    line.push('\n');
    file.write_all(line.as_bytes())?;
    Ok(landed)
}

/// The ledger's file. Each event is stamped and written as one line under one lock, so lines
/// never interleave. A ledger that can't be opened fails each write, not the daemon: the lab
/// goes on without its events (#62), and `factory log` says why it can't log.
pub struct Ledger {
    pub path: PathBuf,
    file: Mutex<Option<File>>,
}

impl Ledger {
    /// Where the lead `slug` of `repo` stands: whether it still owes the ledger its `lead-end`,
    /// and which run of that slug the latest start is.
    pub fn standing(&self, repo: &str, slug: &str) -> io::Result<Standing> {
        standing_in(&self.path, repo, slug)
    }

    /// Where the lead `slug` of `repo` stands, handed to `then` under the lock every append
    /// takes: what `then` records of it, no start or end logged beside it can contradict.
    pub fn with_standing<T>(
        &self,
        repo: &str,
        slug: &str,
        then: impl FnOnce(Standing) -> T,
    ) -> io::Result<T> {
        let _file = self
            .file
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(then(standing_in(&self.path, repo, slug)?))
    }

    /// Appends the `lead-start` of the lead `slug` of `repo` and says which run of that slug it
    /// is. The run is counted, and `keep` called, under the same lock as the write, so a start
    /// logged beside it cannot take its number and a settlement of an earlier run, which holds
    /// that lock too, cannot fall between what `keep` records and the start it records.
    pub fn append_start(
        &self,
        repo: &str,
        slug: &str,
        event: &Event,
        keep: impl FnOnce(),
    ) -> io::Result<usize> {
        let mut file = self
            .file
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let run = standing_in(&self.path, repo, slug)?.starts + 1;
        keep();
        write_line(&mut file, &self.path, event)?;
        Ok(run)
    }

    /// Appends the `lead-end` of the lead `slug` of `repo`, the run whose start was the
    /// `run`th, unless the ledger already holds an end for it, whoever wrote it, or the lead has
    /// been started again since. The check, the write and `settled`, called once the run has its
    /// end, share the lock every append takes, so an event logged in between cannot slip past.
    /// `settled` is handed where the run stands once it has its end: the end that was kept, which
    /// is not `event` when the ledger already held one. Says whether `event` was written.
    pub fn append_end(
        &self,
        repo: &str,
        slug: &str,
        run: usize,
        event: &Event,
        settled: impl FnOnce(Standing),
    ) -> io::Result<bool> {
        let mut file = self
            .file
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let standing = standing_in(&self.path, repo, slug)?;
        if standing.starts != run {
            return Ok(false);
        }
        let written = standing.owes;
        let kept = if standing.owes {
            let landed = write_line(&mut file, &self.path, event)?;
            Standing {
                owes: false,
                last_is_end: true,
                pended: named(&landed, "pending", "branch"),
                ..standing
            }
        } else {
            standing
        };
        settled(kept);
        Ok(written)
    }

    /// Appends the `lead-settled` of the lead `slug` of `repo`, which names the run it settles,
    /// for the end of the run whose start was the `run`th, though the lead was started again
    /// since, unless that end left nothing pending or the ledger already holds a settlement of it.
    /// The check, the write and `settled`, called once the end is settled, share the lock every
    /// append takes, so a daemon that stops between the write and `settled` writes nothing twice.
    pub fn append_settled(
        &self,
        repo: &str,
        slug: &str,
        run: usize,
        event: &Event,
        settled: impl FnOnce(),
    ) -> io::Result<()> {
        let mut file = self
            .file
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let end = run_end_in(&self.path, repo, slug, run)?;
        if end.pended && !end.settled {
            write_line(&mut file, &self.path, event)?;
        }
        settled();
        Ok(())
    }

    /// The latest `lead-start` of the lead `slug` of `repo` that started it, as it landed.
    pub fn last_start(&self, repo: &str, slug: &str) -> io::Result<Option<Fields>> {
        Ok(lead_events(&self.path, repo, slug)?
            .into_iter()
            .rfind(|event| {
                event.get("type").and_then(Value::as_str) == Some("lead-start")
                    && !named(event, "outcome", "error")
            }))
    }

    /// The peaks, in MB, the `lead-end`s of `repo` recorded, oldest first: what its leads were
    /// measured to use (#224). An end with no peak, as one whose scope was gone, is left out.
    pub fn lead_peaks(&self, repo: &str) -> io::Result<Vec<u64>> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        Ok(text
            .lines()
            // Most lines are no lead's end: only those that may be are parsed.
            .filter(|line| line.contains("\"lead-end\"") && line.contains("\"peak_mb\""))
            .filter_map(|line| match serde_json::from_str::<Value>(line) {
                Ok(Value::Object(event)) => Some(event),
                _ => None,
            })
            .filter(|event| {
                event.get("type").and_then(Value::as_str) == Some("lead-end")
                    && named(event, "repo", repo)
            })
            .filter_map(|event| event.get("peak_mb").and_then(Value::as_u64))
            .collect())
    }

    /// The peaks, in MB, every measured claim left, oldest first (#226): each `lead-end`'s by its
    /// repo, each `stack-end`'s by its project, each `ci-job-end`'s by its repo and class. An
    /// event with no peak, or a class the factory doesn't know, is left out.
    pub fn peaks(&self) -> io::Result<Peaks> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Peaks::default()),
            Err(e) => return Err(e),
        };
        let mut peaks = Peaks::default();
        // Most lines measure nothing: only those that may are parsed.
        for event in text
            .lines()
            .filter(|line| line.contains("\"peak_mb\""))
            .filter_map(|line| match serde_json::from_str::<Value>(line) {
                Ok(Value::Object(event)) => Some(event),
                _ => None,
            })
        {
            let text = |key: &str| field_text(&event, key);
            let Some(peak) = event.get("peak_mb").and_then(Value::as_u64) else {
                continue;
            };
            match event.get("type").and_then(Value::as_str) {
                Some("lead-end") => {
                    if let Some(repo) = text("repo") {
                        peaks.leads.entry(repo).or_default().push(peak);
                    }
                }
                Some(STACK_END) => {
                    if let Some(project) = text("project") {
                        peaks.stacks.entry(project).or_default().push(peak);
                    }
                }
                Some(CI_JOB_END) => {
                    let class = text("class").and_then(|word| JobClass::from_word(&word));
                    if let (Some(repo), Some(class)) = (text("repo"), class) {
                        peaks.ci.entry((repo, class)).or_default().push(peak);
                    }
                }
                _ => {}
            }
        }
        Ok(peaks)
    }

    /// Where each lead the ledger knows stands, by its repo and slug: open once started (a start
    /// with `outcome=error` began nothing), closed at its end until started again. An end that
    /// says `kept=workspace` was judged not to be closed at all, as for a PR still open, so its
    /// lead stays open. An end
    /// whose time can't be read leaves the lead unknown, so nothing is pruned for it early.
    pub fn leads(&self) -> io::Result<HashMap<(String, String), Lead>> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(HashMap::new()),
            Err(e) => return Err(e),
        };
        let mut leads = HashMap::new();
        for event in text
            .lines()
            // Most lines are no lead's start or end: only those that may be are parsed.
            .filter(|line| line.contains("\"lead-start\"") || line.contains("\"lead-end\""))
            .filter_map(|line| match serde_json::from_str::<Value>(line) {
                Ok(Value::Object(event)) => Some(event),
                _ => None,
            })
        {
            let text = |key: &str| field_text(&event, key);
            let (Some(repo), Some(slug)) = (text("repo"), text("slug")) else {
                continue;
            };
            match event.get("type").and_then(Value::as_str) {
                Some("lead-start") if !named(&event, "outcome", "error") => {
                    leads.insert((repo, slug), Lead::Open);
                }
                Some("lead-end") if named(&event, "kept", "workspace") => {
                    leads.insert((repo, slug), Lead::Open);
                }
                Some("lead-end") => {
                    let at = event
                        .get("ts")
                        .and_then(Value::as_str)
                        .and_then(|ts| ts.parse::<jiff::Timestamp>().ok());
                    match at {
                        Some(at) => {
                            let at_ms = at.as_millisecond();
                            leads.insert((repo, slug), Lead::Closed { at_ms });
                        }
                        None => {
                            leads.remove(&(repo, slug));
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(leads)
    }

    /// The latest `review` event of `label` (in `repo`, when one is named) as it landed.
    pub fn last_review(&self, repo: Option<&str>, label: &str) -> io::Result<Option<Fields>> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        Ok(text
            .lines()
            .filter_map(|line| match serde_json::from_str::<Value>(line) {
                Ok(Value::Object(event)) => Some(event),
                _ => None,
            })
            .rfind(|event| {
                event.get("type").and_then(Value::as_str) == Some("review")
                    && named(event, "label", label)
                    && repo.is_none_or(|repo| named(event, "repo", repo))
            }))
    }

    /// The ledger at `path`; one that can't be opened yet is said once on stderr and tried
    /// again on each write.
    pub fn open(path: PathBuf) -> Ledger {
        let file = match open_file(&path) {
            Ok(file) => Some(file),
            Err(e) => {
                eprintln!(
                    "factory: cannot open {}: {e}; check FACTORY_STATE and XDG_STATE_HOME",
                    path.display()
                );
                None
            }
        };
        Ledger {
            path,
            file: Mutex::new(file),
        }
    }

    pub fn append(&self, event: &Event) -> io::Result<Fields> {
        let mut file = self
            .file
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        write_line(&mut file, &self.path, event)
    }

    /// Appends `event` unless the ledger holds an event of its type with the same values of
    /// `keys`, read and written under the one lock, so of two callers racing only one lands
    /// it. `Ok(Err(found))` is the event already there.
    pub fn append_once(
        &self,
        event: &Event,
        keys: &[String],
    ) -> io::Result<Result<Fields, Fields>> {
        let mut file = self
            .file
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e),
        };
        let fields = event.fields();
        let found = text
            .lines()
            .filter_map(|line| match serde_json::from_str::<Value>(line) {
                Ok(Value::Object(found)) => Some(found),
                _ => None,
            })
            .find(|found| {
                found.get("type").and_then(Value::as_str) == Some(event.kind())
                    && keys.iter().all(|key| {
                        fields
                            .get(key)
                            .is_some_and(|want| found.get(key) == Some(want))
                    })
            });
        match found {
            Some(found) => Ok(Err(found)),
            None => write_line(&mut file, &self.path, event).map(Ok),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn escalation(label: &str) -> Event {
        let pairs = ["repo=repo", "prefix=t1", &format!("label={label}")];
        Event::from_args("escalation", &pairs, None).unwrap()
    }

    #[test]
    fn an_event_logged_once_by_its_fields_lands_once_however_many_callers_race() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(dir.path().join("events.jsonl"));
        let keys = ["repo".to_owned(), "prefix".to_owned()];
        // Two reviews of one prefix escalating at once: no command can time that.
        let landed = crate::seed::race(8, |at| {
            ledger.append_once(&escalation(&format!("t1-r{at}")), &keys)
        })
        .into_iter()
        .filter(|landed| matches!(landed, Ok(Ok(_))))
        .count();

        assert_eq!(landed, 1);
        let text = std::fs::read_to_string(&ledger.path).unwrap();
        assert_eq!(text.lines().count(), 1, "{text}");
        // Another prefix is another event.
        let other = Event::from_args("escalation", &["repo=repo", "prefix=t2"], None).unwrap();
        assert!(matches!(ledger.append_once(&other, &keys), Ok(Ok(_))));
        // The one already there is what a repeat gets back.
        let again = ledger.append_once(&escalation("t1-r3"), &keys).unwrap();
        assert_eq!(again.unwrap_err()["prefix"], "t1");
    }
}
