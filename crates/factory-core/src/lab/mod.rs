//! The lab's pure rules: devlab's stack-slot planner, kept apart from the store and the tools.
//!
//! - [`args`] reads the options of devlab's `run` and `acquire`.
//! - [`config`] reads the machine config and a project's `devlab.json`, and sets the per-owner cap.
//! - [`queue`] is the FIFO queue in which an owner at its cap steps aside.
//! - [`slots`] lays out a slot's ports, its Supabase config and its environment.
//! - [`grant`] decides, from one picture of the board, whether a request is served now.
//! - [`devices`] reads adb's device lists and plans which phones and emulators a request gets.
//! - [`each`] is what `devlab each` makes of its command and items.
//! - [`emulator`] is the life of an emulator the daemon boots.
//! - [`run`] says how a `devlab run` ended.
//! - [`shell`] asks a device several things in one `adb shell`.
//! - [`idle`] says which idle emulators and stacks to stop, and when to look again.
//! - [`reserve`] sets slots aside for a lead's implementers.
//! - [`ready`] says whether a phone can run unattended, and what to tell the owner.
//! - [`events`] builds the lab's events in the stats ledger.
//! - [`usb`] finds a phone with USB debugging off on the USB bus.
//! - [`adb_request`] reads which device a connection to the adb server is for.
//! - [`adb_servers`] finds the adb servers running beside the lab's own.

pub mod adb_request;
pub mod adb_servers;
pub mod args;
pub mod config;
pub mod devices;
pub mod each;
pub mod emulator;
pub mod events;
pub mod grant;
pub mod idle;
pub mod memory;
pub mod queue;
pub mod ready;
pub mod reserve;
pub mod room;
pub mod run;
pub mod shell;
pub mod slots;
pub mod sweep;
pub mod usb;

/// `Math.round` as devlab's TypeScript did it: halves round up.
pub fn js_round(x: f64) -> i64 {
    (x + 0.5).floor() as i64
}

/// A number as JavaScript prints it, for the few numbers devlab's text echoes back.
pub fn js_number(x: f64) -> String {
    if x.fract() == 0.0 && x.abs() < 1e15 {
        format!("{x:.0}")
    } else {
        format!("{x}")
    }
}

/// How long ago `then` was, as devlab's status says it: `3m`, or `1.5h` from an hour on.
pub fn ago(now: i64, then: i64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let m = js_round((now - then) as f64 / 60.0);
    if m < 60 {
        format!("{m}m")
    } else {
        #[allow(clippy::cast_precision_loss)]
        let tenths = js_round(m as f64 / 6.0);
        #[allow(clippy::cast_precision_loss)]
        let hours = tenths as f64 / 10.0;
        format!("{}h", js_number(hours))
    }
}

/// The last component of a path, as Node's `path.basename` gives it: `/a/wt/` is `wt`.
pub fn base_name(path: &str) -> &str {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::ago;

    #[test]
    fn ages_read_in_minutes_then_tenths_of_hours() {
        assert_eq!(ago(1000, 1000), "0m");
        assert_eq!(ago(1000 + 89, 1000), "1m");
        assert_eq!(ago(3600 * 2 + 1000, 1000), "2h");
        assert_eq!(ago(5400 + 1000, 1000), "1.5h");
    }
}
