//! What `devlab each` makes of its command and items, and when it gives up waiting.

use std::time::Duration;

/// What stands for the item in a command's words.
const PLACE: &str = "{}";
/// The longest an item's name is in its log's name.
const SLUG_CHARS: usize = 60;
/// How long the items that wait still have to take what the last one gave back.
const HAND_OVER: Duration = Duration::from_secs(5);

/// The command for one item: each `{}` in its words is the item, which comes last when there is
/// none.
pub fn command_for(command: &[String], item: &str) -> Vec<String> {
    let mut words: Vec<String> = command.iter().map(|w| w.replace(PLACE, item)).collect();
    if !command.iter().any(|w| w.contains(PLACE)) {
        words.push(item.to_owned());
    }
    words
}

/// The log of item `n` (from 1) of `of`: `03-flows-login.yaml.log`. The end of a long item is
/// kept, where paths differ.
pub fn log_name(n: usize, of: usize, item: &str) -> String {
    let mut slug = String::new();
    for c in item.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_') {
            slug.push(c);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = &slug[slug.len().saturating_sub(SLUG_CHARS)..];
    let slug = slug.trim_matches(['-', '.']);
    let width = of.to_string().len();
    let dash = if slug.is_empty() { "" } else { "-" };
    format!("{n:0width$}{dash}{slug}.log")
}

/// How many items run at once when `--jobs` doesn't say: as many as `devices` serve, `per_item`
/// each, within `cap`; never none.
pub fn default_jobs(devices: u32, per_item: u32, cap: Option<u32>) -> u32 {
    let devices = cap.map_or(devices, |cap| devices.min(cap));
    (devices / per_item.max(1)).max(1)
}

/// When the run gives up on its waiting items, on a clock that starts with it: `wait` after the
/// first of them began to wait (`waiting_since`) and after the last lease of the run ended
/// (`held_until`). None while an item holds a lease, for its end serves the next.
pub fn gives_up_at(
    waiting_since: Option<Duration>,
    holding: bool,
    held_until: Option<Duration>,
    wait: Duration,
) -> Option<Duration> {
    let waited = waiting_since.filter(|_| !holding)?.saturating_add(wait);
    Some(held_until.map_or(waited, |at| {
        waited.max(at.saturating_add(wait.max(HAND_OVER)))
    }))
}

/// The line an item ends with: `ok` or its exit code, its seconds, its device, the item, its log.
pub fn item_line(exit: u8, seconds: Option<u64>, model: &str, item: &str, log: &str) -> String {
    let how = if exit == 0 {
        "ok".to_owned()
    } else {
        format!("exit {exit}")
    };
    let seconds = seconds.map_or_else(|| "-".to_owned(), |s| format!("{s}s"));
    let item: String = item
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    format!("{how:<8}  {seconds:>5}  {model}  {item}  {log}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_owned()).collect()
    }

    #[test]
    fn an_item_takes_every_place_or_comes_last() {
        assert_eq!(
            command_for(&words(&["sh", "-c", "run {} > {}.txt"]), "a b"),
            words(&["sh", "-c", "run a b > a b.txt"])
        );
        assert_eq!(
            command_for(&words(&["maestro", "test"]), "a.yaml"),
            words(&["maestro", "test", "a.yaml"])
        );
    }

    #[test]
    fn a_log_is_named_by_its_place_and_its_item() {
        assert_eq!(
            log_name(3, 12, "flows/log in.yaml"),
            "03-flows-log-in.yaml.log"
        );
        assert_eq!(log_name(1, 6, "../é"), "1.log");
        let long = "x".repeat(300) + "/end";
        let name = log_name(1, 1, &long);
        assert!(name.len() < 80 && name.ends_with("-end.log"), "{name}");
    }

    #[test]
    fn as_many_items_run_as_the_devices_serve() {
        assert_eq!(default_jobs(3, 1, None), 3);
        assert_eq!(default_jobs(3, 2, None), 1);
        assert_eq!(default_jobs(3, 1, Some(2)), 2);
        assert_eq!(default_jobs(0, 1, None), 1);
        assert_eq!(default_jobs(4, 0, None), 4);
    }

    #[test]
    fn a_wait_counts_only_while_no_item_holds_a_lease() {
        let s = Duration::from_secs;
        assert_eq!(gives_up_at(None, false, None, s(60)), None);
        assert_eq!(gives_up_at(Some(s(2)), true, None, s(60)), None);
        assert_eq!(gives_up_at(Some(s(2)), false, None, s(60)), Some(s(62)));
        assert_eq!(
            gives_up_at(Some(s(2)), false, Some(s(500)), s(60)),
            Some(s(560))
        );
        // No wait at all still leaves the time to take what was just given back.
        assert_eq!(gives_up_at(Some(s(2)), false, None, s(0)), Some(s(2)));
        assert_eq!(
            gives_up_at(Some(s(2)), false, Some(s(30)), s(0)),
            Some(s(35))
        );
    }

    #[test]
    fn an_item_ends_with_one_line() {
        assert_eq!(
            item_line(0, Some(12), "SM M346B", "a.yaml", "/l/1.log"),
            "ok          12s  SM M346B  a.yaml  /l/1.log"
        );
        assert_eq!(
            item_line(75, None, "-", "a\nb", "/l/1.log"),
            "exit 75       -  -  a b  /l/1.log"
        );
    }
}
