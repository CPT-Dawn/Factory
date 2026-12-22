//! What GitHub still lets the owner's token ask: its REST calls an hour, and the time it asked for
//! before the next call. Every program signed in as the owner spends the same budget, so the
//! daemon learns it from GitHub's own answers and never counts its calls.

use serde::{Deserialize, Serialize};

/// The share of the hour's calls below which the daemon keeps what is left for the waits on CI:
/// one in five, 1,000 of the usual 5,000. A wait that polls every 30 seconds makes 480 calls an
/// hour, so that is two of them for a whole hour in which every answer changed.
const RESERVE: u32 = 5;

/// How many times longer the daemon leaves between the reads no wait needs, on the reserve.
pub const SLOWER: i64 = 6;

/// The least and the most time without a call after a refusal that names no time.
const BACKOFF_MS: i64 = 60_000;
const BACKOFF_MOST_MS: i64 = 3_600_000;

/// GitHub's latest word on what may still be asked, times in milliseconds since the epoch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Budget {
    /// The calls an hour GitHub allows; none before it said so.
    pub limit: Option<u32>,
    pub remaining: Option<u32>,
    /// When the hour ends and the whole limit is back.
    pub resets: Option<i64>,
    /// When GitHub said so.
    pub seen: Option<i64>,
    /// Why nothing may be asked for a while; one that is over stays until GitHub answers again.
    pub hold: Option<Hold>,
}

/// A time in which the daemon asks GitHub nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hold {
    pub why: Limit,
    /// When the first refusal of the row came.
    pub since: i64,
    pub until: i64,
    /// How many refusals in a row named no time.
    pub untimed: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Limit {
    /// The hour's calls are used up.
    Primary,
    /// Too many calls at once, whatever the hour has left.
    Secondary,
}

/// What one answer of GitHub's says of its limits.
#[derive(Clone, Copy, Debug, Default)]
pub struct Said<'a> {
    /// None when only gh's error is known.
    pub status: Option<u16>,
    /// `x-ratelimit-limit`, `-remaining` and `-reset`, the last in seconds since the epoch.
    pub limit: Option<u32>,
    pub remaining: Option<u32>,
    pub reset: Option<i64>,
    /// `retry-after`, in seconds.
    pub retry_after: Option<i64>,
    /// The message of a refusal.
    pub message: &'a str,
}

/// Whether gh's error is one of GitHub's rate limits.
pub fn is_limit(error: &str) -> bool {
    error.to_ascii_lowercase().contains("rate limit")
}

impl Budget {
    /// Takes in what GitHub said at `now`.
    pub fn heard(&mut self, said: &Said, now: i64) {
        if said.remaining.is_some() {
            self.limit = said.limit.or(self.limit);
            self.remaining = said.remaining;
            self.resets = said
                .reset
                .map(|secs| secs.saturating_mul(1000))
                .or(self.resets);
            self.seen = Some(now);
        }
        let retry_after = said
            .retry_after
            .filter(|_| matches!(said.status, Some(403 | 429)));
        let spent = said.remaining == Some(0);
        let by_hour = spent
            || (is_limit(said.message) && !said.message.to_ascii_lowercase().contains("secondary"));
        let limited =
            by_hour || retry_after.is_some() || said.status == Some(429) || is_limit(said.message);
        if !limited {
            // The answer to a call made before the hold began does not end it, nor does no answer.
            if said.status.is_some() && self.held(now).is_none() {
                self.hold = None;
            }
            return;
        }
        let why = if by_hour {
            Limit::Primary
        } else {
            Limit::Secondary
        };
        let before = self.hold;
        let named = match (retry_after, why) {
            (Some(secs), _) => Some(now.saturating_add(secs.max(1).saturating_mul(1000))),
            (None, Limit::Primary) => self.resets.filter(|resets| *resets > now),
            (None, Limit::Secondary) => None,
        };
        // One that names no time tells nothing new while a hold stands: it answers a call made
        // before the hold began.
        if named.is_none() && self.held(now).is_some() {
            return;
        }
        let untimed = match named {
            Some(_) => 0,
            None => before.map_or(0, |hold| hold.untimed).saturating_add(1),
        };
        let until = named.unwrap_or_else(|| {
            let wait = BACKOFF_MS << (untimed - 1).min(6);
            now.saturating_add(wait.min(BACKOFF_MOST_MS))
        });
        self.hold = Some(Hold {
            why,
            since: before.map_or(now, |hold| hold.since),
            until,
            untimed,
        });
    }

    /// The hold that stands at `now`.
    pub fn held(&self, now: i64) -> Option<Hold> {
        self.hold.filter(|hold| hold.until > now)
    }

    /// Whether the calls left at `now` are the reserve of the waits on CI.
    pub fn low(&self, now: i64) -> bool {
        let (Some(limit), Some(remaining), Some(resets)) =
            (self.limit, self.remaining, self.resets)
        else {
            return false;
        };
        resets > now && remaining < limit / RESERVE
    }

    /// The budget as `factory status` shows it at `now`, in a zone `utc_offset` seconds east of
    /// UTC.
    pub fn shown(&self, now: i64, utc_offset: i32) -> Shown {
        let held = self.held(now);
        let state = match held.map(|hold| hold.why) {
            Some(Limit::Primary) => State::UsedUp,
            Some(Limit::Secondary) => State::SlowedDown,
            None if self.low(now) => State::Low,
            None => State::Ok,
        };
        let until = held
            .map(|hold| hold.until)
            .or(self.resets)
            .filter(|at| *at > now);
        Shown {
            state,
            limit: self.limit,
            remaining: self.remaining,
            resets: self.resets,
            seen: self.seen,
            held_until: held.map(|hold| hold.until),
            until: until.map(|at| local_minute(at, utc_offset)),
        }
    }
}

/// `04:08`: the first whole minute at or after `at`, so nobody comes back too soon.
pub fn local_minute(at: i64, utc_offset: i32) -> String {
    let minutes = (at + i64::from(utc_offset) * 1000 + 59_999).div_euclid(60_000);
    format!(
        "{:02}:{:02}",
        minutes.div_euclid(60).rem_euclid(24),
        minutes.rem_euclid(60)
    )
}

/// The budget in `factory status --json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shown {
    pub state: State,
    pub limit: Option<u32>,
    pub remaining: Option<u32>,
    pub resets: Option<i64>,
    pub seen: Option<i64>,
    /// Until when the daemon asks nothing.
    pub held_until: Option<i64>,
    /// The end of the hold, or else of the hour, as local time.
    pub until: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    #[default]
    Ok,
    /// On the reserve.
    Low,
    /// GitHub's hourly limit is used up.
    UsedUp,
    /// GitHub's secondary limit.
    SlowedDown,
}

impl Shown {
    /// The row of the status screen; none while there is budget enough.
    pub fn row(&self) -> Option<String> {
        let until = self.until.as_deref().unwrap_or("later");
        match self.state {
            State::Ok => None,
            State::Low => Some(format!(
                "github: {} of {} calls left until {until}",
                self.remaining.unwrap_or_default(),
                self.limit.unwrap_or_default()
            )),
            State::UsedUp => Some(format!("github: limit used up, no calls until {until}")),
            State::SlowedDown => Some(format!(
                "github: asked to slow down, no calls until {until}"
            )),
        }
    }
}
