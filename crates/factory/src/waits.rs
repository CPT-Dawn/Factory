//! The wait registry: who waits on what, for `factory status`.
//!
//! Each blocking `factory wait` the daemon holds is registered while it waits, and kept in the
//! database too: a daemon that starts puts back every wait the last one held, and the CLI that
//! lost its daemon picks its wait up again by id. A wait no CLI picks up within
//! [`UNCLAIMED_GRACE`] is forgotten.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use factory_core::status;
use factory_core::wait::{Wait, WaitId, WaitOn, Waits};

use crate::output::Failure;
use crate::store::{Store, WaitRow};

/// How long a wait the last daemon held stays registered for its CLI to come back for it.
const UNCLAIMED_GRACE: Duration = Duration::from_secs(60);

pub struct Registry {
    store: Mutex<Store>,
    inner: Mutex<Inner>,
    /// Set once the daemon stops: the waits it holds stay in the database for the next one.
    stopping: AtomicBool,
}

#[derive(Default)]
struct Inner {
    waits: Waits,
    /// The registered waits the database keeps, by their row.
    rows: BTreeMap<i64, WaitId>,
    /// The rows the last daemon held that no CLI has come back for yet.
    unclaimed: BTreeSet<i64>,
}

impl Registry {
    /// The registry, with the blocking waits the last daemon held put back until their CLIs
    /// come back for them.
    pub fn new(store: Store) -> Result<Arc<Registry>, Failure> {
        let kept = store.waits().map_err(|e| {
            Failure::precondition(format!(
                "cannot read the waits from the database: {e}; check FACTORY_STATE"
            ))
        })?;
        let mut inner = Inner::default();
        for row in &kept {
            let id = inner.waits.register(Wait {
                waiter: row.waiter.clone(),
                on: row.on.clone(),
            });
            inner.rows.insert(row.id, id);
        }
        inner.unclaimed = inner.rows.keys().copied().collect();
        Ok(Arc::new(Registry {
            store: Mutex::new(store),
            inner: Mutex::new(inner),
            stopping: AtomicBool::new(false),
        }))
    }

    /// Every registered wait, oldest first.
    pub fn registered(&self) -> Vec<status::Wait> {
        self.lock()
            .waits
            .all()
            .map(|wait| {
                let (kind, on) = wait.on.parts();
                status::Wait {
                    pane: wait.waiter.clone(),
                    kind: kind.to_owned(),
                    on,
                }
            })
            .collect()
    }

    /// Registers a blocking wait and keeps it in the database, so a CLI that loses this daemon
    /// picks it up from the next by the row id [`Registered::row`] gives. `row`'s id is ignored.
    pub fn hold(self: &Arc<Self>, row: &WaitRow) -> Result<Registered, Failure> {
        let kept = self.store().add_wait(row).map_err(|e| {
            Failure::precondition(format!(
                "cannot keep the wait in the database: {e}; check FACTORY_STATE, then retry"
            ))
        })?;
        let mut inner = self.lock();
        let id = inner.waits.register(Wait {
            waiter: row.waiter.clone(),
            on: row.on.clone(),
        });
        inner.rows.insert(kept, id);
        drop(inner);
        Ok(Registered {
            registry: Arc::clone(self),
            id,
            row: kept,
            answered: false,
        })
    }

    /// Picks up the wait the last daemon held as `row`, for the CLI that comes back for it; none
    /// when no daemon holds it for anyone: answered, forgotten, or picked up already.
    pub fn resume(self: &Arc<Self>, row: i64) -> Option<(Registered, WaitRow)> {
        let id = {
            let mut inner = self.lock();
            if !inner.unclaimed.remove(&row) {
                return None;
            }
            *inner.rows.get(&row)?
        };
        let registered = Registered {
            registry: Arc::clone(self),
            id,
            row,
            answered: false,
        };
        let kept = match self.store().waits() {
            Ok(waits) => waits.into_iter().find(|kept| kept.id == row),
            Err(e) => {
                eprintln!("factory: cannot read wait #{row} from the database: {e}");
                None
            }
        };
        // Dropping the guard forgets a row the database no longer has.
        kept.map(|kept| (registered, kept))
    }

    /// Forgets the waits the last daemon held that no CLI came back for in [`UNCLAIMED_GRACE`].
    pub async fn forget_unclaimed(self: Arc<Self>) {
        tokio::time::sleep(UNCLAIMED_GRACE).await;
        let rows: Vec<i64> = std::mem::take(&mut self.lock().unclaimed)
            .into_iter()
            .collect();
        for row in rows {
            let id = self.lock().rows.get(&row).copied();
            if let Some(id) = id {
                drop(Registered {
                    registry: Arc::clone(&self),
                    id,
                    row,
                    answered: false,
                });
            }
        }
    }

    /// The daemon is stopping: the waits it holds stay in the database for the next one.
    pub fn stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn store(&self) -> MutexGuard<'_, Store> {
        self.store
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// A registered wait, cleared when it is dropped: answered, timed out or abandoned. The database
/// forgets it too, unless the daemon is stopping.
pub struct Registered {
    registry: Arc<Registry>,
    id: WaitId,
    row: i64,
    /// Its CLI has the answer, so the next daemon has nothing to resume, stopping or not.
    answered: bool,
}

impl Registered {
    /// The database's id of a blocking wait, by which its CLI resumes it.
    pub fn row(&self) -> i64 {
        self.row
    }

    /// Its CLI has the answer: the database forgets it even as the daemon stops.
    pub fn answered(&mut self) {
        self.answered = true;
    }

    /// Points the wait at `on` instead, as when the pull request it named is found.
    pub fn retarget(&self, on: WaitOn) {
        if let Err(e) = self.registry.store().retarget_wait(self.row, &on) {
            eprintln!(
                "factory: cannot update wait #{} in the database: {e}",
                self.row
            );
        }
        self.registry.lock().waits.retarget(self.id, on);
    }
}

impl Drop for Registered {
    fn drop(&mut self) {
        {
            let mut inner = self.registry.lock();
            inner.waits.clear(self.id);
            inner.rows.remove(&self.row);
            inner.unclaimed.remove(&self.row);
        }
        let row = self.row;
        if (self.answered || !self.registry.stopping.load(Ordering::SeqCst))
            && let Err(e) = self.registry.store().remove_wait(row)
        {
            eprintln!("factory: cannot forget wait #{row} in the database: {e}");
        }
    }
}
