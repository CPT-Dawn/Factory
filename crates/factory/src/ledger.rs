//! The append-only event ledger, `<state>/events.jsonl`: the file factory-stats reads, written
//! only by the daemon.

use std::fs::File;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Mutex;

use factory_core::admission::Peaks;
use factory_core::event::{Event, Fields};
use factory_core::fleet::JobClass;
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

/// The field `key` of `event` as [`named`] matches it: a string, or any other value as JSON
/// shows it.
fn field_text(event: &Fields, key: &str) -> Option<String> {
    event.get(key).map(|value| match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    })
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
    /// The peaks, in MB, every measured claim left, oldest first (#226): each `stack-end`'s by its
    /// project, each `ci-job-end`'s by its repo and class. An event with no peak, or a class the
    /// factory doesn't know, is left out, and so is a `lead-end`'s, which only the retired lead
    /// layer wrote (ADR 0008).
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

    /// The latest `review` event of `label` (in `repo`, when one is named) that `ends` takes,
    /// as it landed.
    pub fn last_review(
        &self,
        repo: Option<&str>,
        label: &str,
        ends: impl Fn(&Fields) -> bool,
    ) -> io::Result<Option<Fields>> {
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
                    && ends(event)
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
