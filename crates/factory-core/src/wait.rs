//! The wait registry: who waits on what.
//!
//! A wait is registered when it starts and cleared when it ends, so `factory status` shows what
//! each blocking `factory wait` waits on.

use std::collections::BTreeMap;
use std::fmt;

/// What a wait is on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WaitOn {
    /// A pull request's checks, by `<owner>/<repo>#<number>`.
    Ci(String),
    /// A review, by its label.
    Review(String),
    /// A lab lease, by its id.
    Lease(i64),
    /// The Claude plan's window, until a session may dispatch again.
    Claude,
}

impl fmt::Display for WaitOn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WaitOn::Ci(pr) => write!(f, "ci {pr}"),
            WaitOn::Review(label) => write!(f, "review {label}"),
            WaitOn::Lease(id) => write!(f, "lease {id}"),
            WaitOn::Claude => f.write_str("claude quota"),
        }
    }
}

impl WaitOn {
    /// Its kind and what it is on, as a wait is stored and listed: `("ci", "acme/shop#12")`.
    pub fn parts(&self) -> (&'static str, String) {
        match self {
            WaitOn::Ci(pr) => ("ci", pr.clone()),
            WaitOn::Review(label) => ("review", label.clone()),
            WaitOn::Lease(id) => ("lease", id.to_string()),
            WaitOn::Claude => ("claude", "quota".to_owned()),
        }
    }

    /// The wait [`WaitOn::parts`] gave `kind` and `target`; none for parts it never gives, such as
    /// the `lead` and `room` waits of the retired lead layer (ADR 0008).
    pub fn from_parts(kind: &str, target: &str) -> Option<WaitOn> {
        match kind {
            "ci" => Some(WaitOn::Ci(target.to_owned())),
            "review" => Some(WaitOn::Review(target.to_owned())),
            "lease" => target.parse().ok().map(WaitOn::Lease),
            "claude" => Some(WaitOn::Claude),
            _ => None,
        }
    }
}

/// One registered wait.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wait {
    /// The herdr pane the wait was registered from; none outside herdr.
    pub waiter: Option<String>,
    pub on: WaitOn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct WaitId(u64);

/// Every registered wait. Ids are never reused.
#[derive(Clone, Debug, Default)]
pub struct Waits {
    next: u64,
    waits: BTreeMap<WaitId, Wait>,
}

impl Waits {
    pub fn register(&mut self, wait: Wait) -> WaitId {
        let id = WaitId(self.next);
        self.next += 1;
        self.waits.insert(id, wait);
        id
    }

    /// Points the wait `id` at `on` instead, as when the pull request a wait named is found.
    pub fn retarget(&mut self, id: WaitId, on: WaitOn) {
        if let Some(wait) = self.waits.get_mut(&id) {
            wait.on = on;
        }
    }

    pub fn clear(&mut self, id: WaitId) {
        self.waits.remove(&id);
    }

    /// Every registered wait, oldest first.
    pub fn all(&self) -> impl Iterator<Item = &Wait> {
        self.waits.values()
    }
}

/// Waits until a process has exited: `watch` waits on it and says whether it saw it exit. While
/// it can't watch, `gone` says, after a pause of its own, whether the process is gone, and the
/// watch is tried again: a process is never taken for gone because it couldn't be watched.
pub fn until_exit(mut watch: impl FnMut() -> bool, mut gone: impl FnMut() -> bool) {
    while !watch() && !gone() {}
}
