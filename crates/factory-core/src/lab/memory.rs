//! The host's memory as a grant counts it (#84): what `/proc/meminfo` calls available, less
//! the **CI headroom**, what the CI runners' systemd slice may still grow by before it reaches
//! its `memory.max`. A grant made on memory the runners take back moments later froze the PC.
//! While the watched CI is known, the headroom is cut to its **CI booking**, what its jobs queued
//! or running book (#176): idle CI holds nothing against stacks and leads.

/// What a cgroup holds and can't give back, in whole MB, from its `memory.stat`: its anonymous and
/// shared memory. Its page cache is left out, as the kernel drops that when memory runs short and
/// `MemAvailable` counts it free: `memory.current` and `memory.peak` count it, and showed three
/// times what a CI job needs. None when the text has no `anon` line.
pub fn held_mb(memory_stat: &str) -> Option<i64> {
    let bytes = |name: &str| -> Option<i64> {
        memory_stat
            .lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix(' '))?
            .trim()
            .parse()
            .ok()
    };
    let held = bytes("anon")?.saturating_add(bytes("shmem").unwrap_or(0));
    Some(held / (1024 * 1024))
}

/// How far, in MB, a cgroup v2 slice that holds `held_mb` ([`held_mb`]) may still grow: its
/// `memory.max` (bytes; `max` for no limit) less that. None when either is unread: the slice
/// doesn't exist, which counts as no headroom. A slice with no limit gives no number to set
/// aside, and one past its limit has none left: both are 0.
pub fn ci_headroom_mb(max: Option<&str>, held_mb: Option<i64>) -> Option<i64> {
    let (max, held_mb) = (max?.trim(), held_mb?);
    if max == "max" {
        return Some(0);
    }
    let max: i64 = max.parse().ok()?;
    Some((max / (1024 * 1024) - held_mb).max(0))
}

/// A cgroup's `memory.peak` (bytes) in whole MB, rounded up; none when it doesn't read as a
/// number.
pub fn peak_mb(memory_peak: &str) -> Option<u64> {
    let bytes: u64 = memory_peak.trim().parse().ok()?;
    Some(bytes.div_ceil(1024 * 1024))
}

/// What the watched CI says for the host's memory, as the daemon's CI watcher last saw it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CiWatch {
    /// What its jobs queued or running book, in MB ([`crate::fleet::Ci::ci_booked_mb_by`]);
    /// none while it isn't known.
    pub booked_mb: Option<i64>,
    /// Whether self-hosted runners are watched ([`crate::fleet::Ci::self_hosted_watched`]).
    pub self_hosted: bool,
}

impl CiWatch {
    /// The CI booking a grant counts, in MB, with the machine config's CI slice `ci_slice`: what
    /// the watched CI books (none while it isn't known); or 0 when no slice is named and no
    /// self-hosted runner is watched: no CI runs here to book anything. Self-hosted runners
    /// watched with no slice still book their jobs: their memory is taken all the same, though
    /// nothing guards or bounds it.
    pub fn booking(self, ci_slice: &str) -> Option<i64> {
        if ci_slice.is_empty() && !self.self_hosted {
            Some(0)
        } else {
            self.booked_mb
        }
    }
}

/// The host's memory for a grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Memory {
    /// `MemAvailable`, in MB.
    pub available_mb: i64,
    /// The CI slice's headroom, in MB, cut to the CI booking once [`Memory::with_ci_booked`]
    /// has it; none when the slice doesn't exist.
    pub ci_headroom_mb: Option<i64>,
    /// What the CI slice holds already ([`held_mb`]), in MB: gone from `available_mb`, so the
    /// booking counts only what comes on top of it.
    pub ci_held_mb: i64,
}

impl Memory {
    /// The headroom set aside for CI, in MB: 0 without a slice.
    pub fn headroom_mb(self) -> i64 {
        self.ci_headroom_mb.unwrap_or(0).max(0)
    }

    /// The memory with CI's part as the CI booking `ci_booked_mb` ([`CiWatch::booking`]) under
    /// the machine config's CI slice `ci_slice`: with a slice named, its headroom cut to the
    /// booking ([`Memory::with_ci_booked`]); with none, the booking itself, which no slice
    /// bounds, and nothing while it isn't known.
    #[must_use]
    pub fn with_ci(self, ci_slice: &str, ci_booked_mb: Option<i64>) -> Memory {
        if ci_slice.is_empty() {
            Memory {
                ci_headroom_mb: ci_booked_mb.filter(|mb| *mb > 0),
                ..self
            }
        } else {
            self.with_ci_booked(ci_booked_mb)
        }
    }

    /// The memory with CI's part cut to what the watched CI books (`ci_booked_mb`, from
    /// [`crate::fleet::Ci::ci_booked_mb`]) past what its slice holds already: never more than the
    /// slice may still grow by, and the slice's whole headroom while what CI runs isn't known
    /// (none). Without a slice it is still none (#176).
    #[must_use]
    pub fn with_ci_booked(self, ci_booked_mb: Option<i64>) -> Memory {
        Memory {
            ci_headroom_mb: self.ci_headroom_mb.map(|headroom| {
                ci_booked_mb.map_or(headroom, |booked| {
                    headroom.min(booked.saturating_sub(self.ci_held_mb).max(0))
                })
            }),
            ..self
        }
    }

    /// What a grant may use, in MB: available memory less CI's headroom.
    pub fn free_mb(self) -> i64 {
        self.available_mb - self.headroom_mb()
    }
}

/// Where systemd keeps the slice `slice` in the cgroup tree, relative to the manager that owns
/// it: a slice nests in the slice each dash of its name names, so `a-b-c.slice` is
/// `a.slice/a-b.slice/a-b-c.slice` (systemd.slice(5)). A unit that isn't a slice is the
/// manager's direct child.
pub fn slice_path(slice: &str) -> String {
    let Some(stem) = slice
        .strip_suffix(".slice")
        .filter(|s| !s.is_empty() && *s != "-")
    else {
        return slice.to_owned();
    };
    let mut parents = Vec::new();
    let mut name = String::new();
    for part in stem.split('-') {
        if !name.is_empty() {
            name.push('-');
        }
        name.push_str(part);
        parents.push(format!("{name}.slice"));
    }
    parents.join("/")
}

/// A process's cgroup v2 directory, relative to the cgroup root, from its `/proc/<pid>/cgroup`:
/// the path on the unified hierarchy's `0::` line. None without that line, or at the root.
pub fn unified_cgroup(proc_cgroup: &str) -> Option<&str> {
    proc_cgroup
        .lines()
        .find_map(|line| line.strip_prefix("0::"))
        .map(|path| path.trim_start_matches('/'))
        .filter(|path| !path.is_empty())
}

/// MB as GB with one decimal: `12.3`.
pub fn gb(mb: i64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let gb = mb as f64 / 1024.0;
    format!("{gb:.1}")
}

/// What a wait for memory adds when CI's headroom took part of the free memory it names:
/// empty when it took none, so the reason reads as it always did.
pub fn after_ci(headroom_mb: i64) -> String {
    if headroom_mb > 0 {
        format!(": too little memory after CI's headroom ({headroom_mb} MB)")
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: i64 = 1024 * 1024 * 1024;

    #[test]
    fn a_memory_peak_reads_in_whole_mb_rounded_up() {
        assert_eq!(peak_mb("1073741824\n"), Some(1024));
        assert_eq!(peak_mb("1073741825\n"), Some(1025));
        assert_eq!(peak_mb("1"), Some(1));
        assert_eq!(peak_mb("0"), Some(0));
        assert_eq!(peak_mb(""), None);
        assert_eq!(peak_mb("max"), None);
    }

    #[test]
    fn headroom_is_the_slice_limit_less_what_it_uses() {
        let max = format!("{}\n", 8 * GIB);
        assert_eq!(ci_headroom_mb(Some(&max), Some(3 * 1024)), Some(5 * 1024));
    }

    #[test]
    fn a_cgroup_holds_its_anonymous_and_shared_memory_but_not_its_page_cache() {
        let stat = format!(
            "anon {}\nfile {}\nkernel 4096\nshmem {}\nanon_thp 0\ninactive_file {}\n",
            2 * GIB,
            7 * GIB,
            GIB,
            6 * GIB
        );
        assert_eq!(held_mb(&stat), Some(3 * 1024));
        assert_eq!(held_mb("anon 1048576\n"), Some(1));
        assert_eq!(held_mb("file 1048576\nanon_thp 0\n"), None);
        assert_eq!(held_mb(""), None);
    }

    #[test]
    fn the_booking_counts_only_what_comes_on_top_of_what_ci_holds() {
        let host = Memory {
            available_mb: 20 * 1024,
            ci_headroom_mb: Some(15 * 1024),
            ci_held_mb: 6 * 1024,
        };
        // An 8 GB job that holds 6 GB already takes 2 GB more: the 6 are gone from what is available.
        assert_eq!(host.with_ci_booked(Some(8 * 1024)).headroom_mb(), 2 * 1024);
        assert_eq!(host.with_ci_booked(Some(4 * 1024)).headroom_mb(), 0);
        assert_eq!(
            host.with_ci_booked(Some(40 * 1024)).headroom_mb(),
            15 * 1024
        );
        assert_eq!(host.with_ci_booked(None).headroom_mb(), 15 * 1024);
    }

    #[test]
    fn a_missing_slice_has_none_and_an_unlimited_or_full_one_has_zero() {
        assert_eq!(ci_headroom_mb(None, None), None);
        assert_eq!(ci_headroom_mb(Some("max\n"), None), None);
        assert_eq!(ci_headroom_mb(Some("max\n"), Some(1)), Some(0));
        assert_eq!(ci_headroom_mb(Some("1048576"), Some(9)), Some(0));
    }

    #[test]
    fn ci_books_nothing_with_no_slice_and_no_self_hosted_runner_and_what_it_says_otherwise() {
        let idle = CiWatch {
            booked_mb: Some(8192),
            self_hosted: false,
        };
        assert_eq!(idle.booking(""), Some(0));
        assert_eq!(idle.booking("ci.slice"), Some(8192));
        let watched = CiWatch {
            self_hosted: true,
            ..idle
        };
        assert_eq!(watched.booking(""), Some(8192));
        assert_eq!(watched.booking("ci.slice"), Some(8192));
        let unknown = CiWatch {
            booked_mb: None,
            self_hosted: true,
        };
        assert_eq!(unknown.booking(""), None);
        assert_eq!(unknown.booking("ci.slice"), None);
    }

    #[test]
    fn with_no_slice_cis_part_is_the_booking_itself() {
        let host = Memory {
            available_mb: 20 * 1024,
            ..Memory::default()
        };
        assert_eq!(host.with_ci("", Some(8192)).headroom_mb(), 8192);
        assert_eq!(host.with_ci("", Some(0)).ci_headroom_mb, None);
        assert_eq!(host.with_ci("", None).ci_headroom_mb, None);
        let sliced = Memory {
            ci_headroom_mb: Some(4096),
            ..host
        };
        assert_eq!(sliced.with_ci("ci.slice", Some(8192)).headroom_mb(), 4096);
        assert_eq!(sliced.with_ci("ci.slice", None).headroom_mb(), 4096);
    }

    #[test]
    fn free_memory_is_what_is_available_after_ci() {
        let m = Memory {
            available_mb: 12 * 1024,
            ci_headroom_mb: Some(2048),
            ..Memory::default()
        };
        assert_eq!(m.free_mb(), 10 * 1024);
        let none = Memory {
            available_mb: 12 * 1024,
            ..Memory::default()
        };
        assert_eq!(none.free_mb(), 12 * 1024);
    }

    #[test]
    fn a_slice_nests_in_the_slices_its_dashes_name() {
        for (slice, path) in [
            ("runners-ci.slice", "runners.slice/runners-ci.slice"),
            ("a-b-c.slice", "a.slice/a-b.slice/a-b-c.slice"),
            ("ci.slice", "ci.slice"),
            ("-.slice", "-.slice"),
            ("runner.service", "runner.service"),
        ] {
            assert_eq!(slice_path(slice), path, "{slice}");
        }
    }

    #[test]
    fn a_wait_names_cis_headroom_only_when_there_is_some() {
        assert_eq!(after_ci(0), "");
        assert_eq!(
            after_ci(2048),
            ": too little memory after CI's headroom (2048 MB)"
        );
    }
}
