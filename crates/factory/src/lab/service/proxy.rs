//! Each lease's adb server proxy (#187). A command run in a lease that holds devices finds the
//! adb server on `ANDROID_ADB_SERVER_PORT` here, on 127.0.0.1, so an adb run by its full path
//! (the SDK's, Gradle's ddmlib, Maestro's dadb) passes the lab as devlab's own `adb` does. Each
//! connection's first request says which device it is for: one a waiter took from the lease is
//! refused with why, `host:kill` too (every lease shares the server), and the rest go on to the
//! real server unchanged. While a connection for a device lasts, its lease uses the device; once
//! it closes, the lease used it until then. A connection that names no device by its serial
//! (`transport-any`, a transport id) counts for each device of its lease, and so does one that
//! has yet to say; once a waiter took one of the lease's devices, such a connection is refused,
//! since the server may pick that device. The listener starts on the lease's first command and
//! cuts what is open on it when the lease ends, then refuses every request for a while, so no
//! adb server starts on its port (#214). Its port is kept in the store, so a daemon that starts while the lease's command runs listens there again before it answers
//! anything ([`Lab::rebind_adb_proxies`]): the command's adb finds the proxy, not a port where
//! it would start an adb server of its own (#200). The connections live in memory and die with
//! the daemon.

use std::collections::{BTreeMap, HashMap};
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

use factory_adapters::adb::{AdbServer, AdbSocket};
use factory_core::exit::Exit;
use factory_core::lab::adb_request::{self, Target};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::{AbortHandle, JoinSet};

use super::super::activity;
use super::{Answer, Lab, Lease, lock_ignoring_poison, reclaimed_why, store};
use crate::daemon::ACCEPT_PAUSE;
use crate::lab::wire::AdbPort;
use crate::protocol::ErrorBody;

/// How long an ended lease's proxy port stays bound, refusing every request: as long as a Gradle
/// daemon the lease's command started may idle before it stops.
const ENDED_HOLD: Duration = Duration::from_secs(3 * 60 * 60);

/// Why a proxy refuses `host:kill`.
const KILL_REFUSED: &str =
    "adb kill-server is refused in a devlab lease: every lease shares the adb server";

/// The proxies the daemon runs, and the connections open on them.
#[derive(Default)]
pub struct Proxies {
    /// Each lease's listener, by lease: its port, and the task that accepts on it.
    listeners: HashMap<i64, (u16, AbortHandle)>,
    /// Each open connection, by a number of its own: its lease, and what it uses.
    sessions: BTreeMap<u64, (i64, Uses)>,
    next: u64,
}

/// What an open connection uses of its lease's devices.
#[derive(Debug, Clone)]
enum Uses {
    /// Each one: it names none by its serial, or hasn't said yet.
    All,
    Device(String),
}

impl Uses {
    fn covers(&self, serial: &str) -> bool {
        match self {
            Uses::All => true,
            Uses::Device(s) => s == serial,
        }
    }
}

impl Lab {
    /// Lease `lease`'s adb proxy, started now if it isn't running; none when the lease is gone. A
    /// lease that holds no device by now gets one too: what a waiter took from it is refused there.
    /// One that starts listens on the port the lease's proxy had, when it can, so a command an
    /// earlier daemon gave it reaches it; its port is in the store before any caller has it.
    pub(super) async fn adb_proxy(self: &Arc<Self>, lease: i64) -> Answer<Option<AdbPort>> {
        let server = AdbSocket.port();
        let held = self.lease_now(lease).await?;
        if held.is_none() {
            return Ok(None);
        }
        let _starting = self.proxy_start.lock().await;
        if let Some((port, _)) = lock_ignoring_poison(&self.proxies).listeners.get(&lease) {
            return Ok(Some(AdbPort {
                port: *port,
                server,
            }));
        }
        let cannot = |e: std::io::Error| ErrorBody {
            code: Exit::Precondition.code(),
            message: format!("cannot listen for lease {lease}'s adb on 127.0.0.1: {e}; retry"),
        };
        let lab = Arc::clone(self);
        let had =
            tokio::task::spawn_blocking(move || lab.write(|c, _| store::adb_proxy_port(c, lease)))
                .await
                .unwrap_or_else(|e| Err(super::failed(&e)))?;
        let listener = match had {
            Some(port) => match TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await {
                Ok(listener) => listener,
                Err(_) => TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
                    .await
                    .map_err(cannot)?,
            },
            None => TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
                .await
                .map_err(cannot)?,
        };
        let port = listener.local_addr().map_err(cannot)?.port();
        if had != Some(port) {
            let lab = Arc::clone(self);
            tokio::task::spawn_blocking(move || {
                lab.write(|c, _| store::keep_adb_proxy(c, lease, port))
            })
            .await
            .unwrap_or_else(|e| Err(super::failed(&e)))?;
        }
        self.listen(lease, port, listener);
        Ok(Some(AdbPort { port, server }))
    }

    /// Accepts on `listener`, port `port`, as lease `lease`'s adb proxy.
    fn listen(self: &Arc<Self>, lease: i64, port: u16, listener: TcpListener) {
        let task = tokio::spawn(accept(Arc::clone(self), lease, port, listener));
        lock_ignoring_poison(&self.proxies)
            .listeners
            .insert(lease, (port, task.abort_handle()));
    }

    /// Listens again on the port each live lease's adb proxy had under an earlier daemon, before
    /// this one answers anything (#200). A port it can't have now is said on stderr and kept:
    /// the lease's next command tries it again before it takes a new one.
    pub async fn rebind_adb_proxies(self: &Arc<Self>) {
        let lab = Arc::clone(self);
        let kept = tokio::task::spawn_blocking(move || lab.write(|c, _| store::adb_proxies(c)))
            .await
            .unwrap_or_else(|e| Err(super::failed(&e)));
        let kept = match kept {
            Ok(kept) => kept,
            Err(e) => {
                eprintln!(
                    "factory: lab: cannot read the adb proxy ports to listen on again: {}",
                    e.message
                );
                return;
            }
        };
        for (lease, port) in kept {
            match TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await {
                Ok(listener) => self.listen(lease, port, listener),
                Err(e) => eprintln!(
                    "factory: lab: cannot listen again on 127.0.0.1:{port} for lease {lease}'s adb: {e}; its running command's adb finds no proxy there until a command of the lease asks again"
                ),
            }
        }
    }

    /// The devices the proxies' open connections use now, as `(lease, serial)`; `leases` are the
    /// leases with what they hold.
    pub(super) fn proxied(&self, leases: &[Lease]) -> Vec<(i64, String)> {
        let proxies = lock_ignoring_poison(&self.proxies);
        let mut used: Vec<(i64, String)> = Vec::new();
        for (id, uses) in proxies.sessions.values() {
            let Some(lease) = leases.iter().find(|l| l.id == *id) else {
                continue;
            };
            for d in lease.devices.iter().filter(|d| uses.covers(&d.serial)) {
                let pair = (lease.id, d.serial.clone());
                if !used.contains(&pair) {
                    used.push(pair);
                }
            }
        }
        used
    }

    /// Lease `lease` as the store has it now; none once it ended.
    async fn lease_now(self: &Arc<Self>, lease: i64) -> Answer<Option<Lease>> {
        let lab = Arc::clone(self);
        tokio::task::spawn_blocking(move || lab.read(|c| store::lease(c, lease)))
            .await
            .unwrap_or_else(|e| Err(super::failed(&e)))
    }

    /// A connection opened on lease `lease`'s proxy: until it says otherwise, it uses each of the
    /// lease's devices.
    fn open_session(&self, lease: i64) -> u64 {
        let mut proxies = lock_ignoring_poison(&self.proxies);
        let id = proxies.next;
        proxies.next += 1;
        proxies.sessions.insert(id, (lease, Uses::All));
        id
    }

    /// What connection `id` of lease `lease` asks for as its first request: why it is refused,
    /// else none, and the connection uses what the request names, so long as the lease holds it.
    /// Decided under the store's lock, so no reclaim comes between the answer and the use.
    fn admit(&self, lease: i64, id: u64, target: &Target) -> Answer<Option<String>> {
        let forget = |id| {
            lock_ignoring_poison(&self.proxies).sessions.remove(&id);
        };
        match target {
            Target::Kill => {
                forget(id);
                Ok(Some(KILL_REFUSED.to_owned()))
            }
            Target::Host => {
                forget(id);
                Ok(None)
            }
            // The server may pick a device a waiter took from the lease.
            Target::Any => self.write(|c, _| {
                let taken = store::lease(c, lease)?.and_then(|held| {
                    let first = held.reclaimed.first()?.serial.clone();
                    reclaimed_why(&held, &first)
                });
                if taken.is_some() {
                    lock_ignoring_poison(&self.proxies).sessions.remove(&id);
                }
                Ok(taken)
            }),
            Target::Device(serial) => self.write(|c, _| {
                let held = store::lease(c, lease)?;
                let mut proxies = lock_ignoring_poison(&self.proxies);
                let Some(held) = held else {
                    proxies.sessions.remove(&id);
                    return Ok(None);
                };
                if let Some(why) = reclaimed_why(&held, serial) {
                    proxies.sessions.remove(&id);
                    return Ok(Some(why));
                }
                if held.devices.iter().any(|d| d.serial == *serial) {
                    proxies
                        .sessions
                        .insert(id, (lease, Uses::Device(serial.clone())));
                } else {
                    // A device the lease never held is not the lab's to refuse, nor its use.
                    proxies.sessions.remove(&id);
                }
                Ok(None)
            }),
        }
    }

    /// Connection `id` closed: its lease used what it used until now, and the keeper looks
    /// again. Recorded before the connection is forgotten, so no look finds neither.
    fn end_session(&self, id: u64) {
        let ended = self.write(|c, now| {
            let mut proxies = lock_ignoring_poison(&self.proxies);
            let Some((lease, uses)) = proxies.sessions.get(&id).cloned() else {
                return Ok(false);
            };
            if let Some(held) = store::lease(c, lease)? {
                for d in held.devices.iter().filter(|d| uses.covers(&d.serial)) {
                    activity::adb_used(c, lease, &d.serial, now)?;
                }
            }
            proxies.sessions.remove(&id);
            Ok(true)
        });
        if ended.unwrap_or_else(|_| {
            lock_ignoring_poison(&self.proxies).sessions.remove(&id);
            true
        }) {
            self.notify_waiters();
        }
    }
}

/// Accepts on lease `lease`'s proxy until the lease ends; then each connection still open on it
/// closes, and the listener refuses every request for [`ENDED_HOLD`] more, so adb run by
/// something the lease's command left behind fails rather than forks an adb server on the port
/// (#214).
async fn accept(lab: Arc<Lab>, lease: i64, port: u16, listener: TcpListener) {
    let mut changed = lab.changed.subscribe();
    let mut open = JoinSet::new();
    let mut look = true;
    loop {
        // A store that can't be read now ends nothing.
        if look && matches!(lab.lease_now(lease).await, Ok(None)) {
            break;
        }
        look = false;
        tokio::select! {
            accepted = listener.accept() => {
                let Ok((client, _)) = accepted else {
                    tokio::time::sleep(ACCEPT_PAUSE).await;
                    continue;
                };
                let id = lab.open_session(lease);
                open.spawn(proxy(Arc::clone(&lab), lease, id, client));
            }
            seen = changed.changed() => {
                if seen.is_err() {
                    break;
                }
                look = true;
            }
            Some(_) = open.join_next(), if !open.is_empty() => {}
        }
    }
    {
        let mut proxies = lock_ignoring_poison(&lab.proxies);
        if proxies
            .listeners
            .get(&lease)
            .is_some_and(|(p, _)| *p == port)
        {
            proxies.listeners.remove(&lease);
        }
    }
    drop(lab);
    open.abort_all();
    hold(lease, listener).await;
}

/// Refuses each request on ended lease `lease`'s listener until [`ENDED_HOLD`] has passed.
async fn hold(lease: i64, listener: TcpListener) {
    let why = format!(
        "devlab lease {lease} has ended: its adb proxy passes nothing on; run adb in a lease"
    );
    let until = tokio::time::Instant::now() + ENDED_HOLD;
    let mut open = JoinSet::new();
    loop {
        tokio::select! {
            () = tokio::time::sleep_until(until) => break,
            accepted = listener.accept() => {
                let Ok((client, _)) = accepted else {
                    tokio::time::sleep(ACCEPT_PAUSE).await;
                    continue;
                };
                open.spawn(refuse(client, why.clone()));
            }
            Some(_) = open.join_next(), if !open.is_empty() => {}
        }
    }
}

/// Answers the first request on `client` with adb's `FAIL` and `why`.
async fn refuse(mut client: TcpStream, why: String) {
    if first_request(&mut client).await.is_some() {
        let _ = client.write_all(&adb_request::fail(&why)).await;
    }
}

/// The first request on `client`: its 4-byte head, and the body the head gives the length of,
/// empty when the head is not adb's. None when the client closes before it is whole.
async fn first_request(client: &mut TcpStream) -> Option<([u8; 4], Vec<u8>)> {
    let mut head = [0u8; 4];
    client.read_exact(&mut head).await.ok()?;
    let mut body = vec![0u8; adb_request::length(head).unwrap_or(0)];
    client.read_exact(&mut body).await.ok()?;
    Some((head, body))
}

/// Forgets connection `id` when its task ends however it ends, cut with its lease included.
struct Open {
    lab: Arc<Lab>,
    id: u64,
}

impl Drop for Open {
    fn drop(&mut self) {
        lock_ignoring_poison(&self.lab.proxies)
            .sessions
            .remove(&self.id);
    }
}

/// One connection of lease `lease`'s command, `id`: its first request is refused, or sent on to
/// the adb server with all that follows, both ways, until either side closes.
async fn proxy(lab: Arc<Lab>, lease: i64, id: u64, mut client: TcpStream) {
    let open = Open {
        lab: Arc::clone(&lab),
        id,
    };
    let Some((head, body)) = first_request(&mut client).await else {
        return;
    };
    let target = match adb_request::length(head) {
        Some(_) => adb_request::target(&String::from_utf8_lossy(&body)),
        // Not adb's protocol: the server answers it as it would.
        None => Target::Host,
    };
    let admitting = Arc::clone(&lab);
    let refused = tokio::task::spawn_blocking(move || admitting.admit(lease, id, &target))
        .await
        .unwrap_or_else(|e| Err(super::failed(&e)));
    let refused = match refused {
        Ok(refused) => refused,
        Err(body) => Some(body.message),
    };
    if let Some(why) = refused {
        let _ = client.write_all(&adb_request::fail(&why)).await;
        return;
    }
    let port = AdbSocket.port();
    let connected = tokio::task::spawn_blocking(|| {
        let server = AdbSocket.connect()?;
        server.set_nonblocking(true)?;
        TcpStream::from_std(server)
    })
    .await
    .unwrap_or_else(|e| Err(std::io::Error::other(e)));
    let mut server = match connected {
        Ok(server) => server,
        Err(e) => {
            let why = format!(
                "devlab's adb proxy cannot reach the adb server on port {port}: {e}; retry in a moment"
            );
            let _ = client.write_all(&adb_request::fail(&why)).await;
            return;
        }
    };
    if server.write_all(&head).await.is_ok() && server.write_all(&body).await.is_ok() {
        let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
    }
    drop((client, server));
    let _ = tokio::task::spawn_blocking(move || lab.end_session(id)).await;
    drop(open);
}
