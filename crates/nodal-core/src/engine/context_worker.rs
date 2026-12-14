//! Background coalescing worker compiling `WORKUNIT.md` memories off the caller's critical path.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use crate::context::{self, Report};
use crate::engine::sharded::EngineMetrics;
use crate::engine::store_actor::StoreHandle;
use crate::model::{Project, ProjectId};
use crate::{Error, Result};

/// Bounded mailbox capacity for background context compilation.
pub const DEFAULT_MAILBOX: usize = 64;

type Reply = SyncSender<Result<Report>>;

enum ContextCmd {
    Compile { project: Project, ack: Option<Reply> },
    Flush(SyncSender<()>),
    Shutdown(SyncSender<()>),
}

struct ContextWorkerInner {
    tx: SyncSender<ContextCmd>,
    metrics: Arc<EngineMetrics>,
    closed: AtomicBool,
    join: Mutex<Option<JoinHandle<()>>>,
}

/// Cloneable handle to the coalescing background context-compilation actor.
#[derive(Clone)]
pub struct ContextHandle {
    inner: Arc<ContextWorkerInner>,
}

impl std::fmt::Debug for ContextHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContextHandle")
            .field("closed", &self.inner.closed.load(Ordering::Acquire))
            .finish()
    }
}

impl ContextHandle {
    /// Spawn the background context-compilation worker backed by `store`.
    ///
    /// # Errors
    /// [`Error::Io`] if spawning the worker thread fails.
    pub fn spawn(
        store: StoreHandle,
        mailbox_capacity: usize,
        metrics: Arc<EngineMetrics>,
    ) -> Result<Self> {
        let (tx, rx) = mpsc::sync_channel::<ContextCmd>(mailbox_capacity.max(1));
        let worker_metrics = Arc::clone(&metrics);
        let join = std::thread::Builder::new()
            .name(String::from("nodal-context"))
            .spawn(move || run_worker(&store, &rx, &worker_metrics))
            .map_err(Error::io("nodal-context"))?;
        Ok(Self {
            inner: Arc::new(ContextWorkerInner {
                tx,
                metrics,
                closed: AtomicBool::new(false),
                join: Mutex::new(Some(join)),
            }),
        })
    }

    /// Enqueue a background context compile for `project` (coalesced with pending requests).
    ///
    /// # Errors
    /// [`Error::Io`] if the worker has shut down.
    pub fn schedule(&self, project: Project) -> Result<()> {
        self.send_cmd(ContextCmd::Compile { project, ack: None })
    }

    /// Compile `project`'s context memories (coalescing duplicate queued requests) and wait.
    ///
    /// # Errors
    /// Propagates compile errors or returns [`Error::Io`] if the worker has shut down.
    pub fn compile_now(&self, project: Project) -> Result<Report> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.send_cmd(ContextCmd::Compile { project, ack: Some(reply_tx) })?;
        reply_rx.recv().map_err(|_| closed_error())?
    }

    /// Wait until all previously scheduled context compiles have finished.
    ///
    /// # Errors
    /// [`Error::Io`] if the worker has shut down.
    pub fn flush(&self) -> Result<()> {
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        self.send_cmd(ContextCmd::Flush(ack_tx))?;
        ack_rx.recv().map_err(|_| closed_error())
    }

    /// Drain all queued compiles and shut down the worker thread cleanly.
    pub fn shutdown(&self) {
        if self.inner.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        if self.inner.tx.send(ContextCmd::Shutdown(ack_tx)).is_ok() {
            let _ = ack_rx.recv();
        }
        if let Some(handle) =
            self.inner.join.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()
        {
            drop(handle.join());
        }
    }

    fn send_cmd(&self, cmd: ContextCmd) -> Result<()> {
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

impl Drop for ContextWorkerInner {
    fn drop(&mut self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            let (ack_tx, ack_rx) = mpsc::sync_channel(1);
            if self.tx.send(ContextCmd::Shutdown(ack_tx)).is_ok() {
                let _ = ack_rx.recv();
            }
        }
        if let Some(handle) = self.join.get_mut().ok().and_then(Option::take) {
            drop(handle.join());
        }
    }
}

fn run_worker(store: &StoreHandle, rx: &Receiver<ContextCmd>, metrics: &EngineMetrics) {
    let mut deferred: Vec<ContextCmd> = Vec::new();
    loop {
        let next = if deferred.is_empty() {
            let Ok(cmd) = rx.recv() else { break };
            cmd
        } else {
            deferred.remove(0)
        };
        match next {
            ContextCmd::Compile { project, ack } => {
                let mut waiters: Vec<Reply> = ack.into_iter().collect();
                let coalesced = drain_same_project(project.id, rx, &mut deferred, &mut waiters);
                if coalesced > 0 {
                    metrics.add_context_coalesced(coalesced);
                }
                let result = execute_compile(store, &project);
                notify_waiters(waiters, result);
            }
            ContextCmd::Flush(ack) => {
                let _ = ack.send(());
            }
            ContextCmd::Shutdown(ack) => {
                let _ = ack.send(());
                break;
            }
        }
    }
}

fn drain_same_project(
    project_id: ProjectId,
    rx: &Receiver<ContextCmd>,
    deferred: &mut Vec<ContextCmd>,
    waiters: &mut Vec<Reply>,
) -> u64 {
    let mut coalesced = 0_u64;
    while let Ok(pending) = rx.try_recv() {
        match pending {
            ContextCmd::Compile { project, ack } if project.id == project_id => {
                coalesced += 1;
                if let Some(reply) = ack {
                    waiters.push(reply);
                }
            }
            other => deferred.push(other),
        }
    }
    coalesced
}

fn execute_compile(store: &StoreHandle, project: &Project) -> Result<Report> {
    let project_owned = project.clone();
    let state =
        store.query(move |conn| context::survey::read_project_state(conn, &project_owned))?;
    let surveyed = context::survey::survey_state(&state);
    let mut report = context::compile(project, &surveyed);
    report.notes.extend(surveyed.iter().flat_map(|subject| {
        subject
            .notes
            .iter()
            .map(|cause| crate::output::Notice::about(subject.unit.slug.to_string(), cause))
    }));
    Ok(report)
}

fn notify_waiters(waiters: Vec<Reply>, result: Result<Report>) {
    match result {
        Ok(report) => {
            for waiter in waiters {
                drop(waiter.send(Ok(report.clone())));
            }
        }
        Err(error) => {
            let message = error.to_string();
            for waiter in waiters {
                drop(waiter.send(Err(Error::io("context-compile")(std::io::Error::other(
                    message.clone(),
                )))));
            }
        }
    }
}

fn closed_error() -> Error {
    Error::io("nodal-context")(std::io::Error::new(
        std::io::ErrorKind::BrokenPipe,
        "context worker has shut down",
    ))
}
