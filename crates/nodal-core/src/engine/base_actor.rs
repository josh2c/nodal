//! Single-flight actor coalescing concurrent cold base builds without duplicate work.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use crate::engine::sharded::EngineMetrics;
use crate::model::{Base, Platform, ProjectId, WorkspaceFp};
use crate::{Error, Result};

/// Bounded mailbox capacity for base build coordination.
pub const DEFAULT_MAILBOX: usize = 128;

/// Cache key uniquely identifying one warm base.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BaseKey {
    /// Owning project ID.
    pub project_id: ProjectId,
    /// Workspace fingerprint digest.
    pub fingerprint: WorkspaceFp,
    /// Target host platform triple.
    pub platform: Platform,
}

type BuildOutcome = std::result::Result<Base, String>;

enum BaseCmd {
    Acquire { key: BaseKey, reply: SyncSender<FlightDecision> },
    Finish { key: BaseKey, outcome: Box<BuildOutcome> },
    Shutdown(SyncSender<()>),
}

enum FlightDecision {
    Leader,
    Follower(Receiver<BuildOutcome>),
}

struct BaseCoordInner {
    tx: SyncSender<BaseCmd>,
    metrics: Arc<EngineMetrics>,
    closed: AtomicBool,
    join: Mutex<Option<JoinHandle<()>>>,
}

/// Cloneable handle to the single-flight base build coordinator actor.
#[derive(Clone)]
pub struct BaseHandle {
    inner: Arc<BaseCoordInner>,
}

impl std::fmt::Debug for BaseHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BaseHandle")
            .field("closed", &self.inner.closed.load(Ordering::Acquire))
            .finish()
    }
}

/// Guard ensuring followers are always woken even if the leader errors or panics.
struct LeaderGuard {
    handle: BaseHandle,
    key: BaseKey,
    completed: bool,
}

impl LeaderGuard {
    fn complete(mut self, outcome: BuildOutcome) {
        self.completed = true;
        let _ = self
            .handle
            .inner
            .tx
            .send(BaseCmd::Finish { key: self.key.clone(), outcome: Box::new(outcome) });
    }
}

impl Drop for LeaderGuard {
    fn drop(&mut self) {
        if !self.completed {
            let err = Err(String::from("base build leader aborted before completing"));
            let _ = self
                .handle
                .inner
                .tx
                .send(BaseCmd::Finish { key: self.key.clone(), outcome: Box::new(err) });
        }
    }
}

impl BaseHandle {
    /// Spawn the single-flight base coordinator actor thread.
    ///
    /// # Errors
    /// [`Error::Io`] if spawning the coordinator thread fails.
    pub fn spawn(mailbox_capacity: usize, metrics: Arc<EngineMetrics>) -> Result<Self> {
        let (tx, rx) = mpsc::sync_channel::<BaseCmd>(mailbox_capacity.max(1));
        let worker_metrics = Arc::clone(&metrics);
        let join = std::thread::Builder::new()
            .name(String::from("nodal-base-coord"))
            .spawn(move || run_coord(&rx, &worker_metrics))
            .map_err(Error::io("nodal-base-coord"))?;
        Ok(Self {
            inner: Arc::new(BaseCoordInner {
                tx,
                metrics,
                closed: AtomicBool::new(false),
                join: Mutex::new(Some(join)),
            }),
        })
    }

    /// Execute `build` at most once among concurrent callers sharing `key`.
    ///
    /// Followers block without spinning until the leader finishes and receive the same [`Base`].
    ///
    /// # Errors
    /// Propagates any error returned by `build`, or returns [`Error::Io`] if the actor closed.
    pub fn single_flight(
        &self,
        key: BaseKey,
        build: impl FnOnce() -> Result<Base>,
    ) -> Result<Base> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.send_cmd(BaseCmd::Acquire { key: key.clone(), reply: reply_tx })?;
        match reply_rx.recv().map_err(|_| closed_error())? {
            FlightDecision::Leader => {
                let guard = LeaderGuard { handle: self.clone(), key, completed: false };
                match build() {
                    Ok(base) => {
                        guard.complete(Ok(base.clone()));
                        Ok(base)
                    }
                    Err(error) => {
                        guard.complete(Err(error.to_string()));
                        Err(error)
                    }
                }
            }
            FlightDecision::Follower(wait_rx) => {
                match wait_rx.recv().map_err(|_| closed_error())? {
                    Ok(base) => Ok(base),
                    Err(message) => Err(Error::io("base-build")(std::io::Error::other(message))),
                }
            }
        }
    }

    /// Gracefully shut down the coordinator actor and join its thread.
    pub fn shutdown(&self) {
        if self.inner.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        if self.inner.tx.send(BaseCmd::Shutdown(ack_tx)).is_ok() {
            let _ = ack_rx.recv();
        }
        if let Some(handle) =
            self.inner.join.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()
        {
            drop(handle.join());
        }
    }

    fn send_cmd(&self, cmd: BaseCmd) -> Result<()> {
        if self.inner.closed.load(Ordering::Acquire) {
            return Err(closed_error());
        }
        match self.inner.tx.try_send(cmd) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(cmd)) => {
                self.inner.metrics.inc_backpressure();
                self.inner.tx.send(cmd).map_err(|_| closed_error())
            }
            Err(TrySendError::Disconnected(_)) => Err(closed_error()),
        }
    }
}

impl Drop for BaseCoordInner {
    fn drop(&mut self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            let (ack_tx, ack_rx) = mpsc::sync_channel(1);
            if self.tx.send(BaseCmd::Shutdown(ack_tx)).is_ok() {
                let _ = ack_rx.recv();
            }
        }
        if let Some(handle) = self.join.get_mut().ok().and_then(Option::take) {
            drop(handle.join());
        }
    }
}

fn run_coord(rx: &Receiver<BaseCmd>, metrics: &EngineMetrics) {
    let mut in_flight: HashMap<BaseKey, Vec<SyncSender<BuildOutcome>>> = HashMap::new();
    while let Ok(cmd) = rx.recv() {
        match cmd {
            BaseCmd::Acquire { key, reply } => {
                if let Some(waiters) = in_flight.get_mut(&key) {
                    let (wait_tx, wait_rx) = mpsc::sync_channel(1);
                    waiters.push(wait_tx);
                    metrics.inc_base_coalesced();
                    let _ = reply.send(FlightDecision::Follower(wait_rx));
                } else {
                    in_flight.insert(key, Vec::new());
                    metrics.inc_base_started();
                    let _ = reply.send(FlightDecision::Leader);
                }
            }
            BaseCmd::Finish { key, outcome } => {
                if let Some(waiters) = in_flight.remove(&key) {
                    for waiter in waiters {
                        let _ = waiter.send((*outcome).clone());
                    }
                }
            }
            BaseCmd::Shutdown(ack) => {
                let err = Err(String::from("base coordinator shut down"));
                for (_, waiters) in in_flight.drain() {
                    for waiter in waiters {
                        let _ = waiter.send(err.clone());
                    }
                }
                let _ = ack.send(());
                break;
            }
        }
    }
}

fn closed_error() -> Error {
    Error::io("nodal-base-coord")(std::io::Error::new(
        std::io::ErrorKind::BrokenPipe,
        "base coordinator actor has shut down",
    ))
}
