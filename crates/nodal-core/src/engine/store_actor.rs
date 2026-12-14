//! Dedicated store actor owning the writable SQLite WAL connection behind a bounded channel.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use rusqlite::{Connection, Transaction};

use crate::engine::sharded::EngineMetrics;
use crate::store::{Store, row};
use crate::{Error, Result};

/// Default bounded mailbox capacity for the store actor.
pub const DEFAULT_MAILBOX: usize = 256;

type StoreTask = Box<dyn FnOnce(&mut Store) + Send + 'static>;

enum StoreCmd {
    Exec(StoreTask),
    Shutdown(SyncSender<()>),
}

struct StoreActorInner {
    path: PathBuf,
    tx: SyncSender<StoreCmd>,
    metrics: Arc<EngineMetrics>,
    closed: AtomicBool,
    join: Mutex<Option<JoinHandle<()>>>,
}

/// Cloneable handle to the background [`Store`] actor with bounded backpressure.
#[derive(Clone)]
pub struct StoreHandle {
    inner: Arc<StoreActorInner>,
}

impl std::fmt::Debug for StoreHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoreHandle")
            .field("path", &self.inner.path)
            .field("closed", &self.inner.closed.load(Ordering::Acquire))
            .finish()
    }
}

impl StoreHandle {
    /// Spawn a dedicated store actor thread owning a writable [`Store`] at `path`.
    ///
    /// # Errors
    /// Propagates any error from opening or migrating the registry.
    pub fn spawn(
        path: impl Into<PathBuf>,
        mailbox_capacity: usize,
        metrics: Arc<EngineMetrics>,
    ) -> Result<Self> {
        let path = path.into();
        let store = Store::open(&path)?;
        let cap = mailbox_capacity.max(1);
        let (tx, rx) = mpsc::sync_channel::<StoreCmd>(cap);
        let worker_metrics = Arc::clone(&metrics);
        let join = std::thread::Builder::new()
            .name(String::from("nodal-store"))
            .spawn(move || run_actor(store, &rx, &worker_metrics))
            .map_err(Error::io(&path))?;

        Ok(Self {
            inner: Arc::new(StoreActorInner {
                path,
                tx,
                metrics,
                closed: AtomicBool::new(false),
                join: Mutex::new(Some(join)),
            }),
        })
    }

    /// Path of the SQLite registry owned by this actor.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.inner.path
    }

    /// Execute a read-only closure against the actor's cached SQLite [`Connection`].
    ///
    /// # Errors
    /// Propagates query errors or returns [`Error::Io`] if the actor has shut down.
    pub fn query<T: Send + 'static>(
        &self,
        op: impl FnOnce(&Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.mutate(move |store| op(store.conn()))
    }

    /// Execute a closure with exclusive mutable ownership of the actor's [`Store`].
    ///
    /// # Errors
    /// Propagates closure errors or returns [`Error::Io`] if the actor has shut down.
    pub fn mutate<T: Send + 'static>(
        &self,
        op: impl FnOnce(&mut Store) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (reply_tx, reply_rx) = mpsc::sync_channel::<Result<T>>(1);
        let task: StoreTask = Box::new(move |store| {
            let outcome = op(store);
            drop(reply_tx.send(outcome));
        });
        self.send_cmd(StoreCmd::Exec(task))?;
        reply_rx.recv().map_err(|_| closed_error(&self.inner.path))?
    }

    /// Run `op` inside an `IMMEDIATE` write transaction and commit atomically on `Ok`.
    ///
    /// # Errors
    /// Propagates transaction, closure, or commit errors.
    pub fn with_tx<T: Send + 'static>(
        &self,
        op: impl FnOnce(&Transaction<'_>) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.mutate(move |store| {
            let tx = store.transaction()?;
            let value = op(&tx)?;
            tx.commit().map_err(row::store_error(store.conn()))?;
            Ok(value)
        })
    }

    /// Drain all queued commands, shut down the actor thread, and join it cleanly.
    pub fn shutdown(&self) {
        if self.inner.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        if self.inner.tx.send(StoreCmd::Shutdown(ack_tx)).is_ok() {
            let _ = ack_rx.recv();
        }
        if let Some(handle) =
            self.inner.join.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()
        {
            drop(handle.join());
        }
    }

    fn send_cmd(&self, cmd: StoreCmd) -> Result<()> {
        if self.inner.closed.load(Ordering::Acquire) {
            return Err(closed_error(&self.inner.path));
        }
        self.inner.metrics.inc_store_submitted();
        match self.inner.tx.try_send(cmd) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(cmd)) => {
                self.inner.metrics.inc_backpressure();
                self.inner.tx.send(cmd).map_err(|_| closed_error(&self.inner.path))
            }
            Err(TrySendError::Disconnected(_)) => Err(closed_error(&self.inner.path)),
        }
    }
}

impl Drop for StoreActorInner {
    fn drop(&mut self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            let (ack_tx, ack_rx) = mpsc::sync_channel(1);
            if self.tx.send(StoreCmd::Shutdown(ack_tx)).is_ok() {
                let _ = ack_rx.recv();
            }
        }
        if let Some(handle) = self.join.get_mut().ok().and_then(Option::take) {
            drop(handle.join());
        }
    }
}

fn run_actor(mut store: Store, rx: &mpsc::Receiver<StoreCmd>, metrics: &EngineMetrics) {
    while let Ok(cmd) = rx.recv() {
        match cmd {
            StoreCmd::Exec(task) => {
                task(&mut store);
                metrics.inc_store_completed();
            }
            StoreCmd::Shutdown(ack) => {
                let _ = ack.send(());
                break;
            }
        }
    }
}

fn closed_error(path: &Path) -> Error {
    Error::io(path)(std::io::Error::new(
        std::io::ErrorKind::BrokenPipe,
        "store actor has shut down",
    ))
}
