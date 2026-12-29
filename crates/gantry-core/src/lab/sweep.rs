//! The stack sweep's count of the changes to the lab it has to look at: a look reads the store
//! as it is when it begins, so it has seen every change asked for by then. The lab is checking
//! its stacks while a change is left that no finished look has seen, and a wake for a change
//! the last look saw asks for no look of its own.

use std::time::Duration;

/// How soon the sweep looks again after the store failed a look.
pub const RETRY_AFTER_FAILED_READ: Duration = Duration::from_secs(1);

/// How many changes the sweep was asked to look at, and how many of them its last finished
/// look had seen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sweeps {
    asked: u64,
    done: u64,
}

impl Sweeps {
    /// A change to the lab, committed to the store, that the sweep is to look at.
    pub fn ask(&mut self) {
        self.asked = self.asked.wrapping_add(1);
    }

    /// A look begins: what it will have seen once it is over.
    #[must_use]
    pub fn begin(&self) -> u64 {
        self.asked
    }

    /// The look that began at `seen` is over.
    pub fn end(&mut self, seen: u64) {
        self.done = self.done.max(seen);
    }

    /// The look that began at `seen` is over, having read the store (`looked`) or not: how long
    /// until the next, given the period `every`. A look the store failed saw no change, so the
    /// changes asked for by then are all still to look at, and soon, since the wakes that asked
    /// for them are spent (or, still queued, ask for a look at once).
    #[must_use]
    pub fn over(&mut self, seen: u64, looked: bool, every: Duration) -> Duration {
        if looked {
            self.end(seen);
            every
        } else {
            every.min(RETRY_AFTER_FAILED_READ)
        }
    }

    /// Whether a change is left that no finished look has seen: one more look is due, and what
    /// it finds of the stacks may differ from the last.
    #[must_use]
    pub fn checking(&self) -> bool {
        self.done < self.asked
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_change_asked_before_a_look_began_is_seen_by_it() {
        let mut sweeps = Sweeps::default();
        sweeps.ask();
        let seen = sweeps.begin();
        assert!(sweeps.checking());
        sweeps.end(seen);
        // The change's wake may still be queued: it asks for no look of its own.
        assert!(!sweeps.checking());
    }

    #[test]
    fn a_change_asked_during_a_look_asks_for_the_next() {
        let mut sweeps = Sweeps::default();
        let seen = sweeps.begin();
        sweeps.ask();
        sweeps.end(seen);
        assert!(sweeps.checking());
        let seen = sweeps.begin();
        sweeps.end(seen);
        assert!(!sweeps.checking());
    }

    #[test]
    fn a_look_the_store_failed_leaves_its_changes_for_a_look_within_a_second() {
        let mut sweeps = Sweeps::default();
        sweeps.ask();
        let seen = sweeps.begin();
        let wait = sweeps.over(seen, false, Duration::from_secs(120));
        assert_eq!(wait, Duration::from_secs(1));
        // The change's wake, still queued, asks for a look at once.
        assert!(sweeps.checking());
    }

    #[test]
    fn a_failed_look_never_waits_longer_than_a_good_one() {
        let mut sweeps = Sweeps::default();
        let seen = sweeps.begin();
        let wait = sweeps.over(seen, false, Duration::from_millis(100));
        assert_eq!(wait, Duration::from_millis(100));
    }

    #[test]
    fn a_look_that_read_the_store_waits_the_whole_period() {
        let mut sweeps = Sweeps::default();
        sweeps.ask();
        let seen = sweeps.begin();
        let wait = sweeps.over(seen, true, Duration::from_secs(120));
        assert_eq!(wait, Duration::from_secs(120));
        assert!(!sweeps.checking());
    }

    #[test]
    fn a_look_that_ends_late_takes_back_nothing_a_later_one_saw() {
        let mut sweeps = Sweeps::default();
        sweeps.ask();
        let early = sweeps.begin();
        sweeps.ask();
        let late = sweeps.begin();
        sweeps.end(late);
        sweeps.end(early);
        assert!(!sweeps.checking());
    }
}
