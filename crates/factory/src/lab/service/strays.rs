//! Stray adb servers (#214): an adb server of the daemon's user on a port other than the lab's
//! own claims every phone's USB interface, so the lab's server sees none. adb forks one when it
//! is run with `ANDROID_ADB_SERVER_PORT` at a port nothing answers on, such as a lease's adb proxy
//! port while no daemon listens there, and it outlives what ran it. The daemon looks for them as
//! it starts, before it listens again on its leases' proxy ports, and every [`LOOK_EVERY`] after:
//! each is asked to stop with adb's own `host:kill`, and named in the daemon's log and the ledger.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::os::unix::fs::MetadataExt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use factory_adapters::adb::{AdbServer, AdbSocket};
use factory_adapters::procfs::ProcFs;
use factory_core::event::Fields;
use factory_core::hook::Processes;
use factory_core::lab::adb_servers::{self, Stray};
use serde_json::json;

use super::Lab;
use crate::paths;

/// The ledger's event for a stray adb server.
const STRAY: &str = "lab-adb-stray";
/// How often the daemon looks for stray adb servers after its first look.
const LOOK_EVERY: Duration = Duration::from_secs(60);
/// How long a stray asked to stop has to answer, and then to let go of its port.
const STOP_TIMEOUT: Duration = Duration::from_secs(2);

impl Lab {
    /// Stops each stray adb server running now, and says so; returns once each has let go of its
    /// port or [`STOP_TIMEOUT`] has passed.
    pub async fn stop_stray_adb_servers(self: &Arc<Self>) {
        let lab = Arc::clone(self);
        let _ = tokio::task::spawn_blocking(move || lab.stop_strays()).await;
    }

    /// Looks for stray adb servers every [`LOOK_EVERY`], beside the daemon.
    pub fn watch_adb_servers(self: &Arc<Self>) {
        let lab = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(LOOK_EVERY).await;
                lab.stop_stray_adb_servers().await;
            }
        });
    }

    fn stop_strays(&self) {
        // The test build looks only at the process table a test gave it: a real adb server on
        // this machine is no test's to stop.
        let Some(root) = paths::adb_server_procs() else {
            return;
        };
        let Ok(me) = std::fs::metadata("/proc/self").map(|m| m.uid()) else {
            return;
        };
        let ours = AdbSocket.port();
        let found = adb_servers::strays(&ProcFs::at(root).all(), me, ours);
        let mut stopped = Vec::new();
        for stray in found {
            let said = match ask_to_stop(stray.port) {
                Ok(()) => {
                    stopped.push(stray.port);
                    format!(
                        "factory: lab: stopped a stray adb server on port {} (pid {}): it can hold every phone's USB away from the lab's server on port {ours} (#214)",
                        stray.port, stray.pid
                    )
                }
                Err(e) => format!(
                    "factory: lab: found a stray adb server on port {} (pid {}) that holds every phone's USB away from the lab's server on port {ours}, and cannot stop it: {e}; run adb -P {} kill-server (#214)",
                    stray.port, stray.pid, stray.port
                ),
            };
            eprintln!("{said}");
            self.log(STRAY, fields(&stray, stopped.contains(&stray.port)));
        }
        let by = Instant::now() + STOP_TIMEOUT;
        while Instant::now() < by && stopped.iter().any(|port| answers(*port)) {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

fn fields(stray: &Stray, stopped: bool) -> Fields {
    let mut fields = Fields::new();
    fields.insert("port".to_owned(), json!(stray.port));
    fields.insert(
        "stopped".to_owned(),
        json!(if stopped { "yes" } else { "no" }),
    );
    fields
}

fn local(port: u16) -> SocketAddr {
    SocketAddr::from((Ipv4Addr::LOCALHOST, port))
}

/// Whether anything still listens on `port`.
fn answers(port: u16) -> bool {
    TcpStream::connect_timeout(&local(port), Duration::from_millis(200)).is_ok()
}

/// Asks the adb server on `port` to stop, as `adb -P <port> kill-server` does.
fn ask_to_stop(port: u16) -> std::io::Result<()> {
    let mut server = TcpStream::connect_timeout(&local(port), STOP_TIMEOUT)?;
    server.set_read_timeout(Some(STOP_TIMEOUT))?;
    server.set_write_timeout(Some(STOP_TIMEOUT))?;
    server.write_all(b"0009host:kill")?;
    let mut answer = [0u8; 4];
    server.read_exact(&mut answer)?;
    if &answer == b"OKAY" {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "it answered {}",
            String::from_utf8_lossy(&answer)
        )))
    }
}
