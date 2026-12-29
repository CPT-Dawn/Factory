//! The prune's rules: what counts as an agent's loose log, when working state is old enough to
//! go, and when the daily pass is due. The daemon walks the folders and removes; this decides.

/// How many days nothing in a folder may change before it goes, unless the config says otherwise.
pub const KEEP_DAYS: u32 = 30;

/// How many days a big file in notes or scratch may go unchanged before it goes, unless the
/// config says otherwise.
pub const BIG_FILE_DAYS: u32 = 7;

/// The least the config can set [`BIG_FILE_DAYS`] to.
pub const LEAST_BIG_FILE_DAYS: u32 = 2;

/// How many days a finished worktree or branch may go unused before it goes.
pub const BRANCH_DAYS: u32 = 1;

/// How many days a completed CI job stays in the daemon's database, for `factory stats jobs`. Each
/// repo's latest few stay however old they are.
pub const CI_JOB_DAYS: i64 = 180;

/// The bytes a file must be larger than to count as big.
const BIG_FILE_BYTES: u64 = 1_000_000;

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

/// Whether a file `name` of `bytes` goes by the big-file rule: a build, recording or screenshot
/// larger than 1 MB, or a phone's logcat of any size. Any other log stays with its entry, since
/// a retro reads it.
pub fn is_big_file(name: &str, bytes: u64) -> bool {
    const ENDINGS: [&str; 4] = [".apk", ".aab", ".mp4", ".png"];
    name == "device-logcat.txt"
        || bytes > BIG_FILE_BYTES && ENDINGS.iter().any(|ending| name.ends_with(ending))
}

/// Whether something last changed at `newest_ms` has gone unchanged for `keep_days` by `now_ms`.
pub fn is_stale(newest_ms: i64, now_ms: i64, keep_days: u32) -> bool {
    now_ms.saturating_sub(newest_ms) >= i64::from(keep_days).saturating_mul(DAY_MS)
}

/// Whether a pass is due at `now_ms`: none ran yet, or the last began a day ago or more. A last
/// pass the clock now puts in the future (a clock stepped back) is not due again until a day
/// after that.
pub fn is_due(last_ms: Option<i64>, now_ms: i64) -> bool {
    last_ms.is_none_or(|last| now_ms.saturating_sub(last) >= PERIOD_MS)
}

/// When a completed CI job must have ended, at `now_ms`, to stay.
pub fn ci_job_cutoff(now_ms: i64) -> i64 {
    now_ms.saturating_sub(CI_JOB_DAYS * DAY_MS)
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
    fn a_big_file_is_a_large_build_or_any_logcat_and_no_other_log() {
        assert!(is_big_file("app.apk", BIG_FILE_BYTES + 1));
        assert!(!is_big_file("app.apk", BIG_FILE_BYTES));
        for log in ["run.log", "run.jsonl", "run.txt"] {
            assert!(!is_big_file(log, BIG_FILE_BYTES + 1), "{log}");
        }
        assert!(!is_big_file("factory.db", BIG_FILE_BYTES + 1));
        assert!(!is_big_file("log", BIG_FILE_BYTES + 1));
        assert!(is_big_file("device-logcat.txt", 0));
    }

    #[test]
    fn a_pass_is_due_once_a_day() {
        assert!(is_due(None, 0));
        assert!(!is_due(Some(0), DAY_MS - 1));
        assert!(is_due(Some(0), DAY_MS));
        assert!(!is_due(Some(DAY_MS), 0));
    }
}
