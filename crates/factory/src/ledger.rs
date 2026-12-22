//! The append-only event ledger, `<state>/events.jsonl`: the file factory-stats reads, written
//! only by the daemon.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Seek, SeekFrom, Write};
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

/// The event on `line`; none when it isn't a JSON object.
fn object(line: &str) -> Option<Fields> {
    match serde_json::from_str(line) {
        Ok(Value::Object(event)) => Some(event),
        _ => None,
    }
}

/// Adds what the claim that ended on `line` was measured at to `peaks`, if one did.
fn measured(line: &str, peaks: &mut Peaks) {
    let Some(event) = object(line) else {
        return;
    };
    let text = |key: &str| field_text(&event, key);
    let mb = |key: &str| event.get(key).and_then(Value::as_u64);
    match event.get("type").and_then(Value::as_str) {
        Some(STACK_END) => {
            if let (Some(project), Some(peak)) = (text("project"), mb("peak_mb")) {
                peaks.stacks.entry(project).or_default().push(peak);
            }
        }
        Some(CI_JOB_END) => {
            let class = text("class").and_then(|word| JobClass::from_word(&word));
            if let (Some(repo), Some(class), Some(held)) = (text("repo"), class, mb("held_mb")) {
                peaks.ci.entry((repo, class)).or_default().push(held);
            }
        }
        _ => {}
    }
}

/// The ledger's file. Each event is stamped and written as one line under one lock, so lines
/// never interleave. A ledger that can't be opened fails each write, not the daemon: the lab
/// goes on without its events (#62), and `factory log` says why it can't log.
pub struct Ledger {
    pub path: PathBuf,
    file: Mutex<Option<File>>,
}

impl Ledger {
    /// Adds to `peaks` what each measured claim past byte `from` left, in MB, oldest first
    /// (#226): each `stack-end`'s peak by its project, and what each `ci-job-end`'s job held by
    /// its repo and class. Gives where the last whole line ends, to read on from. An event with no
    /// such number, or a class the factory doesn't know, is left out, and so are a `lead-end`'s,
    /// which only the retired lead layer wrote (ADR 0008), and the `peak_mb` of an earlier
    /// `ci-job-end`, which counted the job's page cache.
    pub fn peaks_past(&self, from: u64, peaks: &mut Peaks) -> io::Result<u64> {
        let mut file = File::open(&self.path)?;
        file.seek(SeekFrom::Start(from))?;
        let mut reader = BufReader::new(file);
        let (mut at, mut bytes) = (from, Vec::new());
        loop {
            bytes.clear();
            let read = reader.read_until(b'\n', &mut bytes)?;
            // A line still being written is read once it is whole.
            if !bytes.ends_with(b"\n") {
                return Ok(at);
            }
            at += u64::try_from(read).unwrap_or(u64::MAX);
            let Ok(line) = std::str::from_utf8(&bytes) else {
                continue;
            };
            // Most lines measure nothing: only those that may are parsed.
            if line.contains("\"peak_mb\"") || line.contains("\"held_mb\"") {
                measured(line, peaks);
            }
        }
    }

    /// The latest `review` event of `label` (in `repo`, when one is named) that `ends` takes,
    /// as it landed.
    pub fn last_review(
        &self,
        repo: Option<&str>,
        label: &str,
        ends: impl Fn(&Fields) -> bool,
    ) -> io::Result<Option<Fields>> {
        let mut last = None;
        for line in self.lines()? {
            let line = line?;
            // Few lines are a review's: only those that may be are parsed.
            let event = line.contains("\"review\"").then(|| object(&line)).flatten();
            last = event
                .filter(|event| {
                    event.get("type").and_then(Value::as_str) == Some("review")
                        && named(event, "label", label)
                        && repo.is_none_or(|repo| named(event, "repo", repo))
                        && ends(event)
                })
                .or(last);
        }
        Ok(last)
    }

    /// The ledger's lines, one in memory at a time, and none while it isn't there. It runs to tens
    /// of megabytes and is read again after each event, on whichever thread asks: read whole, the
    /// allocator would keep that much in the arena of each.
    fn lines(&self) -> io::Result<impl Iterator<Item = io::Result<String>>> {
        let file = match File::open(&self.path) {
            Ok(file) => Some(file),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        Ok(file
            .into_iter()
            .flat_map(|file| BufReader::new(file).lines()))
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
        let fields = event.fields();
        for line in self.lines()? {
            let line = line?;
            // Only the lines that may be of its type are parsed: every writer waits meanwhile.
            let Some(found) = line.contains(event.kind()).then(|| object(&line)).flatten() else {
                continue;
            };
            let same = found.get("type").and_then(Value::as_str) == Some(event.kind())
                && keys.iter().all(|key| {
                    fields
                        .get(key)
                        .is_some_and(|want| found.get(key) == Some(want))
                });
            if same {
                return Ok(Err(found));
            }
        }
        write_line(&mut file, &self.path, event).map(Ok)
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
