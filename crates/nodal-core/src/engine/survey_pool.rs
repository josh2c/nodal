//! Lock-free scoped parallel fan-out and persistent per-worker Actor pool for Git/FS surveys.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use crate::engine::sharded::EngineMetrics;
use crate::{Error, Result};

/// Maximum parallel Git/filesystem survey workers spawned on one machine.
pub const MAX_SURVEY_WORKERS: usize = 12;

/// Default worker count scaled to available CPU parallelism, capped at [`MAX_SURVEY_WORKERS`].
#[must_use]
pub fn default_workers() -> usize {
    std::thread::available_parallelism()
        .map_or(4, std::num::NonZeroUsize::get)
        .clamp(2, MAX_SURVEY_WORKERS)
}

/// Map `items` in parallel across up to `max_workers` scoped threads using a lock-free
/// atomic work-claiming index, returning outputs in exact input order.
///
/// Short-circuits cleanly on empty or single-element slices with zero thread spawns.
pub fn parallel_map<T, R, F>(items: &[T], max_workers: usize, f: F) -> Vec<R>
where
    T: Sync,
    R: Send,
    F: Fn(&T) -> R + Send + Sync,
{
    if items.len() <= 1 || max_workers <= 1 {
        return items.iter().map(&f).collect();
    }
    let worker_count = items.len().min(max_workers);
    let next = AtomicUsize::new(0);
    let next_ref = &next;
    let f_ref = &f;

    let mut indexed: Vec<(usize, R)> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..worker_count)
            .map(|_| {
                scope.spawn(move || {
                    let mut local = Vec::new();
                    loop {
                        let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                        if idx >= items.len() {
                            break;
                        }
                        local.push((idx, f_ref(&items[idx])));
                    }
                    local
                })
            })
            .collect();
        let mut all = Vec::with_capacity(items.len());
        for handle in handles {
            if let Ok(part) = handle.join() {
                all.extend(part);
            }
        }
        all
    });
    indexed.sort_unstable_by_key(|(idx, _)| *idx);
    indexed.into_iter().map(|(_, value)| value).collect()
}

type Job = Box<dyn FnOnce() + Send + 'static>;

enum PoolMsg {
    Run(Job),
    Shutdown,
}

struct SurveyPoolInner {
    senders: Box<[SyncSender<PoolMsg>]>,
    next: AtomicUsize,
    metrics: Arc<EngineMetrics>,
    closed: AtomicBool,
    handles: Mutex<Vec<JoinHandle<()>>>,
}

/// Persistent lock-free-dispatched worker pool where each worker owns a bounded mailbox.
#[derive(Clone)]
pub struct SurveyPool {
    inner: Arc<SurveyPoolInner>,
}

impl std::fmt::Debug for SurveyPool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SurveyPool")
            .field("workers", &self.inner.senders.len())
            .field("closed", &self.inner.closed.load(Ordering::Acquire))
            .finish()
    }
}

impl SurveyPool {
    /// Spawn `workers` persistent threads, each owning a bounded mailbox of `per_worker_cap`.
    ///
    /// # Errors
    /// [`Error::Io`] if spawning any worker thread fails.
    pub fn spawn(
        workers: usize,
        queue_capacity: usize,
        metrics: Arc<EngineMetrics>,
    ) -> Result<Self> {
        let workers = workers.max(1);
        let per_worker = (queue_capacity / workers).max(4);
        let mut senders = Vec::with_capacity(workers);
        let mut handles = Vec::with_capacity(workers);
        for index in 0..workers {
            let (tx, rx) = mpsc::sync_channel::<PoolMsg>(per_worker);
            let metrics_clone = Arc::clone(&metrics);
            let handle = std::thread::Builder::new()
                .name(format!("nodal-survey-{index}"))
                .spawn(move || run_worker(&rx, &metrics_clone))
                .map_err(Error::io("nodal-survey"))?;
            senders.push(tx);
            handles.push(handle);
        }
        Ok(Self {
            inner: Arc::new(SurveyPoolInner {
                senders: senders.into_boxed_slice(),
                next: AtomicUsize::new(0),
                metrics,
                closed: AtomicBool::new(false),
                handles: Mutex::new(handles),
            }),
        })
    }

    /// Number of background worker threads in this pool.
    #[must_use]
    pub fn workers(&self) -> usize {
        self.inner.senders.len()
    }

    /// Submit one task via lock-free atomic round-robin dispatch and await its result.
    ///
    /// # Errors
    /// [`Error::Io`] if the pool has shut down before accepting or completing the job.
    pub fn execute<R: Send + 'static>(
        &self,
        job: impl FnOnce() -> R + Send + 'static,
    ) -> Result<R> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let boxed: Job = Box::new(move || {
            drop(reply_tx.send(job()));
        });
        self.submit(boxed)?;
        reply_rx.recv().map_err(|_| closed_error())
    }

    /// Execute `items` concurrently on the pool, preserving input order.
    ///
    /// # Errors
    /// [`Error::Io`] if the pool shuts down before all items complete.
    pub fn map_ordered<T, R, F>(&self, items: Vec<T>, f: F) -> Result<Vec<R>>
    where
        T: Send + 'static,
        R: Send + 'static,
        F: Fn(T) -> R + Send + Sync + 'static,
    {
        if items.len() <= 1 {
            return Ok(items.into_iter().map(f).collect());
        }
        let shared_f = Arc::new(f);
        let mut receivers = Vec::with_capacity(items.len());
        for item in items {
            let (reply_tx, reply_rx) = mpsc::sync_channel(1);
            let fn_ref = Arc::clone(&shared_f);
            let job: Job = Box::new(move || {
                drop(reply_tx.send(fn_ref(item)));
            });
            self.submit(job)?;
            receivers.push(reply_rx);
        }
        let mut results = Vec::with_capacity(receivers.len());
        for rx in receivers {
            results.push(rx.recv().map_err(|_| closed_error())?);
        }
        Ok(results)
    }

    /// Send shutdown to every worker mailbox, drain queued jobs, and join all threads.
    pub fn shutdown(&self) {
        if self.inner.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        for sender in &self.inner.senders {
            drop(sender.send(PoolMsg::Shutdown));
        }
        let handles: Vec<JoinHandle<()>> = std::mem::take(
            &mut *self.inner.handles.lock().unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        for handle in handles {
            drop(handle.join());
        }
    }

    fn submit(&self, job: Job) -> Result<()> {
        if self.inner.closed.load(Ordering::Acquire) {
            return Err(closed_error());
        }
        let idx = self.inner.next.fetch_add(1, Ordering::Relaxed) % self.inner.senders.len();
        let sender = &self.inner.senders[idx];
        match sender.try_send(PoolMsg::Run(job)) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(msg)) => {
                self.inner.metrics.inc_backpressure();
                sender.send(msg).map_err(|_| closed_error())
            }
            Err(TrySendError::Disconnected(_)) => Err(closed_error()),
        }
    }
}

impl Drop for SurveyPoolInner {
    fn drop(&mut self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            for sender in &self.senders {
                drop(sender.send(PoolMsg::Shutdown));
            }
        }
        if let Ok(handles) = self.handles.get_mut() {
            for handle in std::mem::take(handles) {
                drop(handle.join());
            }
        }
    }
}

fn run_worker(rx: &Receiver<PoolMsg>, metrics: &EngineMetrics) {
    while let Ok(msg) = rx.recv() {
        match msg {
            PoolMsg::Run(job) => {
                job();
                metrics.add_survey_tasks(1);
            }
            PoolMsg::Shutdown => break,
        }
    }
}

fn closed_error() -> Error {
    Error::io("nodal-survey")(std::io::Error::new(
        std::io::ErrorKind::BrokenPipe,
        "survey worker pool has shut down",
    ))
}
