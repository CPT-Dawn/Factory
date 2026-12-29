//! The tie between `devlab each` and the `devlab run` of one of its items: a socket the run gets as
//! its stdin. The run says over it where it stands; `each` says over it to stop. It ends with
//! `each`, however `each` ends, and the run then stops as on SIGTERM.

use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;

use serde::{Deserialize, Serialize};
use signal_hook::consts::SIGTERM;

use super::wire::Lease;

/// Set for an item's `devlab run`, and not for its command.
pub const MARK: &str = "DEVLAB_EACH";

/// Where an item's run stands, a JSON line each.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Said {
    /// It waits in the queue: why.
    Waiting(String),
    /// Its devices are its own, and are being readied.
    Settling,
    Granted {
        lease: i64,
        models: Vec<String>,
    },
}

impl Said {
    pub fn granted(lease: &Lease) -> Said {
        Said::Granted {
            lease: lease.id,
            models: lease.devices.iter().map(|d| d.model.clone()).collect(),
        }
    }
}

/// The run's end of the tie.
pub struct Link(UnixStream);

impl Link {
    /// The tie this process was started with, if it runs an item. Its stdin is `/dev/null` from
    /// here on, so nothing it starts holds the tie.
    pub fn take() -> Option<Link> {
        std::env::var_os(MARK)?;
        let stdin = std::io::stdin().as_fd().try_clone_to_owned().ok()?;
        let link = UnixStream::from(stdin);
        // A stdin that is no socket is no tie: the mark came from somewhere else.
        link.local_addr().ok()?;
        rustix::stdio::dup2_stdin(File::open("/dev/null").ok()?).ok()?;
        Some(Link(link))
    }

    /// Says where the run stands; an `each` that is gone doesn't hear it.
    pub fn say(&self, said: &Said) {
        if let Ok(mut line) = serde_json::to_string(said) {
            line.push('\n');
            let _ = (&self.0).write_all(line.as_bytes());
        }
    }

    /// Hands `stop` each signal `each` passes on, and SIGTERM once `each` is gone, on a thread of
    /// its own.
    pub fn on_stop(&self, mut stop: impl FnMut(i32) + Send + 'static) {
        let Ok(from) = self.0.try_clone() else { return };
        std::thread::spawn(move || {
            for line in BufReader::new(from).lines().map_while(Result::ok) {
                stop(line.trim().parse().unwrap_or(SIGTERM));
            }
            stop(SIGTERM);
        });
    }
}

/// Tells an item's run to stop as on `signal`.
pub fn stop(mut run: &UnixStream, signal: i32) {
    let _ = run.write_all(format!("{signal}\n").as_bytes());
}
