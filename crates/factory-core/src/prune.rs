//! The prune's rules: what counts as an agent's loose log, when working state is old enough to
//! go, and when the daily pass is due. The daemon walks the folders and removes; this decides.

/// How many days nothing in a folder may change before it goes, unless the config says otherwise.
pub const KEEP_DAYS: u32 = 30;

const DAY_MS: i64 = 86_400_000;

/// How often a pass runs: once a day.
pub const PERIOD_MS: i64 = DAY_MS;

/// Whether `name`, a file beside a herdr worktree, is a log an agent left there: a push log
/// (`push*.log`, `*-push.log`), a CI wait (`ci*.wait`, `*-ci.wait`) or a check log (`chk-*.log`).
pub fn is_loose_log(name: &str) -> bool {
    let stem = |suffix: &str| name.strip_suffix(suffix).filter(|stem| !stem.is_empty());
    let named =
        |stem: &str, word: &str| stem.starts_with(word) || stem.ends_with(&format!("-{word}"));
    stem(".log").is_some_and(|stem| named(stem, "push") || stem.starts_with("chk-"))
        || stem(".wait").is_some_and(|stem| named(stem, "ci"))
}

/// Whether something last changed at `newest_ms` has gone unchanged for `keep_days` by `now_ms`.
pub fn is_stale(newest_ms: i64, now_ms: i64, keep_days: u32) -> bool {
    now_ms.saturating_sub(newest_ms) >= i64::from(keep_days).saturating_mul(DAY_MS)
}

/// How many days the notes of a closed lead outlive its close, however recently they changed.
pub const CLOSED_LEAD_KEEP_DAYS: u32 = 14;

/// Where a lead stands in the ledger, for the prune of its notes folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lead {
    /// Started and not ended since, or ended without being closed (`kept=workspace`).
    Open,
    /// Ended at `at_ms` (ms since the epoch), and not started again since.
    Closed { at_ms: i64 },
}

/// What the prune does with a lead's notes folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotesRule {
    /// The lead is open: its notes stay whatever their age.
    Keep,
    /// The lead closed [`CLOSED_LEAD_KEEP_DAYS`] ago or more: its notes go.
    Go,
    /// No lead the ledger knows, or one closed more recently: the folder goes once unchanged for
    /// the days every working folder is kept.
    ByAge,
}

/// What becomes at `now_ms` of the notes of the lead standing `lead`, none for a folder no lead
/// in the ledger is named for.
pub fn notes_rule(lead: Option<Lead>, now_ms: i64) -> NotesRule {
    match lead {
        Some(Lead::Open) => NotesRule::Keep,
        Some(Lead::Closed { at_ms }) if is_stale(at_ms, now_ms, CLOSED_LEAD_KEEP_DAYS) => {
            NotesRule::Go
        }
        _ => NotesRule::ByAge,
    }
}

/// Whether a pass is due at `now_ms`: none ran yet, or the last began a day ago or more. A last
/// pass the clock now puts in the future (a clock stepped back) is not due again until a day
/// after that.
pub fn is_due(last_ms: Option<i64>, now_ms: i64) -> bool {
    last_ms.is_none_or(|last| now_ms.saturating_sub(last) >= PERIOD_MS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agents_push_ci_and_check_logs_are_loose_logs_and_nothing_else_is() {
        for name in [
            "push.log",
            "push599.log",
            "push-t1277.log",
            "push.s7r.log",
            "t697-push.log",
            "ci.wait",
            "ci-t3.wait",
            "t1220-ci.wait",
            "chk-lint.log",
        ] {
            assert!(is_loose_log(name), "{name}");
        }
        for name in [
            "build.log",
            "pushy.txt",
            "push.log.md",
            "notes.md",
            "lead.wait",
            "chk-lint.txt",
            ".log",
            ".wait",
            "mypush.log",
            "t1-scripts.log",
        ] {
            assert!(!is_loose_log(name), "{name}");
        }
    }

    #[test]
    fn thirty_days_unchanged_is_stale_and_a_moment_less_is_not() {
        let now = 100 * DAY_MS;
        assert!(is_stale(now - 30 * DAY_MS, now, 30));
        assert!(!is_stale(now - 30 * DAY_MS + 1, now, 30));
        assert!(!is_stale(now + DAY_MS, now, 30));
    }

    #[test]
    fn an_open_leads_notes_stay_and_a_closed_ones_go_14_days_after_its_close() {
        let now = 100 * DAY_MS;
        assert_eq!(notes_rule(Some(Lead::Open), now), NotesRule::Keep);
        let closed = |days: i64| {
            Some(Lead::Closed {
                at_ms: now - days * DAY_MS,
            })
        };
        assert_eq!(notes_rule(closed(14), now), NotesRule::Go);
        assert_eq!(notes_rule(closed(13), now), NotesRule::ByAge);
        assert_eq!(notes_rule(None, now), NotesRule::ByAge);
    }

    #[test]
    fn a_pass_is_due_once_a_day() {
        assert!(is_due(None, 0));
        assert!(!is_due(Some(0), DAY_MS - 1));
        assert!(is_due(Some(0), DAY_MS));
        assert!(!is_due(Some(DAY_MS), 0));
    }
}
